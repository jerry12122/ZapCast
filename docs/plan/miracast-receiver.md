# Miracast 接收規劃（只規劃，未實作）

> 2026-12-18。狀態從 SPEC §5.3「第二期評估」改為「預計支援」。本文件只是規劃，標「待驗證」的地方要先做小實驗確認。
>
> 狀態（2026-12-21）：已實作 `zapcast-miracast`。Windows 走做法 A（`Windows.Media.Miracast.MiracastReceiver`）；Linux / macOS 可編譯並跑單元測試，啟動時回報不支援。設定「接收」分頁有「接收 Miracast」（預設關）。畫面若無法從 MediaSource 讀進 ZapCast，待機畫面會寫「畫面由 Windows 顯示」。Windows 實機與多張網卡仍待測。PIN 由 Windows 產生，不能沿用 ZapCast 的 4 位數 PIN。

## 1. 目標
讓 Windows 筆電、Android 手機等用系統內建的 Miracast（Windows「投影 / 連線」）直接投到 ZapCast 接收端，不必裝任何東西。和自家協議、AirPlay 一樣交給 Session Manager 管理，遵守同一套搶佔規則。

不追求自家協議的延遲：Miracast 的編碼和緩衝在發送端，ZapCast 只能做到不額外加延遲，預期 100 ms 上下。

## 2. Miracast 是什麼（實作會碰到的部分）
- 標準是 Wi-Fi Alliance 的 Wi-Fi Display（WFD）。
- **發現與連線：** 傳統走 Wi-Fi Direct（P2P），兩台裝置直接組一個 P2P 群組，不經過路由器。接收端要在 P2P 廣播裡帶 WFD 資訊。
- **控制：** RTSP（TCP 7236），雙方協商解析度、編碼、音訊格式。
- **媒體：** MPEG-TS over RTP/UDP，影像 H.264，音訊 LPCM 或 AAC。HDCP 是選配，我們不做（有些受保護內容會因此不能投，屬預期）。
- **MS-MICE：** 微軟的「Miracast over Infrastructure」擴充，讓 Windows 發送端在同一個區網直接用 TCP 連過來，不必建 P2P 群組。發現階段是否仍需要 Wi-Fi Direct 廣播：**待驗證**。

## 3. 做法選項

| 做法 | 平台 | 說明 | 授權 | 風險 |
|---|---|---|---|---|
| A. Windows `MiracastReceiver` API | Windows 10 2004 以後 | WinRT 的 `Windows.Media.Miracast` 命名空間，系統負責 Wi-Fi Direct、RTSP、解碼；我們拿到連線事件和畫面。Rust 用 `windows` crate 呼叫。 | 系統 API，無授權問題 | 要網卡驅動支援 Miracast 接收；API 文件少，要先做樣品確認拿得到畫面還是只能交給系統視窗呈現（**待驗證**） |
| B. 引導使用系統內建「無線顯示器」 | Windows 10/11 | 不實作，只在設定裡偵測並引導使用者啟用 Windows 選用功能「無線顯示器」，用系統的「投影到這部電腦」接收。 | 無 | 不在 ZapCast 視窗內，不受搶佔規則管理；體驗割裂 |
| C. 自己實作 RTSP + MPEG-TS 接收，搭配 MS-MICE | Windows、Linux | 我們自己寫 WFD 的 RTSP 協商和 MPEG-TS 解析，影像交給現有 FFmpeg 解碼。只走區網 TCP，不碰 Wi-Fi Direct。 | 自寫 | 只有 Windows 發送端支援 MS-MICE；Android 手機一般只走 Wi-Fi Direct，投不過來 |
| D. Linux：wpa_supplicant P2P + 自寫 RTSP 接收 | Linux | wpa_supplicant 管 Wi-Fi Direct 和 WFD 廣播，RTSP/MPEG-TS 同 C。可參考 MiracleCast 的做法。 | wpa_supplicant 為 BSD；MiracleCast 授權**待確認**，只參考不複製 | 要能控制網卡（通常需要 root 或 NetworkManager 讓出網卡）；網卡要支援 P2P GO |

**建議順序：**
1. 先花 1～2 天做 A 的樣品，確認在你的電腦和網卡上能不能收到、畫面能不能放進 ZapCast 視窗。
2. A 可行：Windows 走 A（約 1～2 週）。
3. A 不可行：Windows 先做 B 的引導（1～2 天），再評估 C。
4. Linux 走 D，排在 Windows 之後（約 3～4 週）。

## 4. 硬體與環境需求
- 接收端的 Wi-Fi 網卡和驅動要支援 Wi-Fi Direct 群組擁有者（P2P GO）與 Miracast；Windows 可用 `netsh wlan show drivers` 看「支援無線顯示器」那幾行。
- 你目前用桌機開 Wi-Fi 熱點、筆電連上的方式：同一張網卡同時當熱點和 Wi-Fi Direct，很多驅動不支援（**待驗證**）。MS-MICE（做法 C）在這種網路下比較有機會。
- 防火牆要開 TCP 7236（RTSP）、7250（MS-MICE），以及協商出來的 UDP 媒體埠。

## 5. 和現有架構的接法
- 新增 `zapcast-miracast` crate，介面比照 `zapcast-airplay`：啟動、停止、事件（有人連線、斷線、裝置名稱）。
- Session Manager 新增 Miracast 來源，搶佔、信任清單、PIN 規則和其他協議一致。Miracast 本身的 PIN 配對（WPS PIN）對應到現有 PIN 設定。
- 解碼與呈現沿用 `zapcast-media` 的 H.264 解碼和 viewer 呈現；做法 A 若只能由系統呈現，就改成在 ZapCast 視窗顯示「由系統視窗接收中」。
- 設定「接收」分頁加「接收 Miracast」開關，預設關閉；找不到支援的網卡時顯示原因。

## 6. 風險
- 網卡和驅動差異大，同一套程式在不同電腦上可能一台能用一台不行，實機測試成本高。
- Wi-Fi Direct 連線時，接收端的網卡可能暫時切頻道，影響同時進行的自家協議或 AirPlay 投屏。
- 延遲由發送端決定，無法達到自家協議的水準，要在介面上說清楚。
- HDCP 不支援，部分影片 App 會拒絕投屏。

## 7. 工時粗估
| 項目 | 工時 |
|---|---|
| A 的樣品與可行性確認 | 1～2 天 |
| Windows 正式實作（A） | 1～2 週 |
| 或：B 引導 + C 自寫接收 | 2～3 週 |
| Linux（D） | 3～4 週 |
| 實機測試（多台電腦、多張網卡、Windows 與 Android 發送端） | 1 週 |

## 8. 待決定
- 是否接受做法 B 那種「交給系統視窗」的體驗作為第一步。
- Android 手機投過來（只走 Wi-Fi Direct）是否必要；必要的話 Windows 也要能用 Wi-Fi Direct。
- Linux 版的優先順序。
