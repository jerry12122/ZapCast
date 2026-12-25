# ZapCast 0.2.0

給實機測試的版本。版本號改為一般的 `主.次.修訂`，不再帶 `-alpha.N`。Windows 10 1903 以上、x64 為主；macOS、Linux 可建置與擷取，實機投影仍待測。

## 有什麼

- 「投影 / 接收」雙模式，mDNS 自動發現，也可直接輸入 IP。介面為 v6（原排法 Linear 風）：自訂標題列、淺色／深色／跟隨系統、設定改為獨立頁。
- 投整個螢幕或單一視窗，可一起傳系統聲音。Windows 10 2004 以上、投單一視窗時，優先用 WASAPI Process Loopback 只錄該程式的聲音；失敗或系統過舊則退回整機 loopback。視窗縮放會即時重設串流，視窗關掉會通知接收端。
- macOS（ScreenCaptureKit）與 Linux（Wayland portal + PipeWire，或 X11）也能列出來源並投影；系統聲音錄的是電腦正在播的聲音。細節見 `CAPTURE.md`。
- 編碼器依序嘗試：Windows 為 NVIDIA NVENC → AMD AMF → Intel QSV → Media Foundation → 軟體；macOS 為 VideoToolbox → 軟體；Linux 為 NVENC → VA-API → 軟體。Windows 發行包用的精簡 FFmpeg 不含 QSV，Intel 機器會走到 Media Foundation。接收端能解 H.265 時優先用 H.265。投影中可以在畫面上看到實際用了哪個、跳過的原因。
- Windows 整個螢幕優先 DXGI Desktop Duplication，失敗則退回 Windows Graphics Capture；視窗仍用 WGC。硬體編碼可用、且游標走 overlay（或關閉游標）時，DXGI / WGC 的 D3D11 texture 可留在 GPU 上轉成 NV12 再編碼。
- 兩邊都支援 `cursor-overlay` 且投整個螢幕時，游標走獨立 UDP 通道，由接收端疊在 letterbox 畫面上。
- **D3D11VA 硬體解碼**（Windows）：接收端可用顯示卡解 H.264/HEVC。啟動時會等到完整關鍵幀（H.264 為 SPS+PPS+IDR）才送進硬解；不完整開頭封包只會略過並要關鍵幀，不會因為第一包 `Invalid data` 就整段退回軟體。真正的硬體失敗（例如 GPU surface 讀不回來）才降回軟體解碼。設定「接收」頁可關。統計 overlay 顯示 D3D11VA 或 SW。
- UDP 自家協議。雙方都是 0.2.0 時，媒體（影像、音訊、游標）以 `enc-v1` 加密：signaling 上做臨時 X25519，payload 用 ChaCha20-Poly1305；PIN 配對過的連線會把配對金鑰混進媒體金鑰。舊版沒有 `enc-v1` 的對端仍走明文。丟包時要關鍵幀、依丟包調碼率（45/30/20/12/8 Mbps，地板還丟就降解析度）。
- 新的投影會擠掉舊的，舊的那台會收到「誰投過來了」。接收端可設定先問再接受。
- PIN：關閉 / 固定 / 每次隨機；配對過的電腦免再輸入，信任清單可撤銷。PIN 也會傳給 AirPlay。
- 音訊跟著畫面走（±0.5% 速率微調，差太多直接重對）、時鐘同步、延遲與碼率統計。
- AirPlay：接收端啟動 UxPlay 子程序（預設帶 `-vsync no`，畫面不等音訊），進同一個搶佔邏輯；iPhone 純音樂時待機畫面顯示曲名。
- Miracast（Windows，預設關）：接收端用系統 `MiracastReceiver` 聽 Wi-Fi Display 連線，進同一個搶佔邏輯。網卡要支援 Wi-Fi Direct。PIN 由 Windows 產生。
- **分享到瀏覽器**：投影端可開 WebRTC 觀看頁（預設埠 47810），同一區網最多 4 個瀏覽器；有人在看才擷取與編碼。接收端可選擇允許手機／瀏覽器投過來（WHIP，投屏與鏡頭走自簽 HTTPS）。細節見 `plan/web-receiver.md`。
- **自動去黑邊**：手機或瀏覽器投過來的畫面有黑邊時自動放大，全黑畫面不會觸發。接收端按 B 開關。
- **Android TV**：可收 ZapCast 投影，也能讓手機掃 QR 碼用瀏覽器投過來。實機測試的現況見 `TV_TESTING.md`。
- 網卡自動選擇（有線優先，略過 VPN 和虛擬網卡）、網路變更自動重新綁定、待機時螢幕不睡。接收端可常駐、單一執行個體、還原視窗位置。
- 設定 → 一般 →「匯出診斷資訊」會打包記錄、版本、網卡與編碼器，並拿掉 PIN、配對金鑰與網頁代碼。

## 驗證到哪裡

- **雲端 Linux 實際跑過**：核心、加密、網路與媒體測試，以及端對端測試（同一台機器上 Publisher → Viewer 真的走 TCP/UDP；搶佔；PIN；先問後拒絕；加密來回）。Linux 上畫面擷取與系統聲音有 CI 腳本，編碼走軟體路徑。
- **Windows / macOS 以編譯和 CI 為主**：DXGI、WGC、D3D11 零拷貝、D3D11VA、WASAPI process loopback、NVENC/AMF/QSV/Media Foundation、全螢幕呈現、UxPlay、真實桌面上的 Mac 擷取，都還沒在每一種實機組合上跑過，要靠這次測試。

## 和規格不同的地方（已知限制）

- 整個螢幕優先用 DXGI Desktop Duplication；工作階段切換、受保護畫面或 DuplicateOutput 失敗時退回 Windows Graphics Capture。視窗擷取仍用 WGC。把游標畫進畫面、軟體編碼、測試圖樣時仍走 CPU。
- 接收端支援 D3D11VA 硬體解碼（失敗時退回軟體解碼）；色彩轉換仍在 CPU 進行（GPU NV12 讀回後 swscale 成 RGBA），還不是零拷貝顯示。
- 舊版對端、視窗投屏、Linux/macOS，以及 DXGI 退回 WGC 時，游標仍畫進畫面。
- Process loopback 需要 Windows 10 2004（build 19041）以上。解析不到視窗 PID、啟動失敗，或未解析 PID 又持續靜音時，退回整機系統聲音。
- 只有 NVENC 能不中斷地改碼率；AMF、Media Foundation 與軟體編碼改碼率時會重開一次。Windows 精簡 FFmpeg 建置不含 QSV。
- GOP 是 10 秒加強制關鍵幀，不是無限 GOP。
- Signaling（TCP JSON）仍是明文。媒體加密擋的是 UDP 被動竊聽；沒開 PIN 時，能改寫區網 TCP 的人仍可能做中間人。瀏覽器觀看頁是 HTTP，網址代碼在同區網可被側錄；瀏覽器媒體本身走 WebRTC DTLS-SRTP。
- AirPlay 需要使用者自己裝 UxPlay，畫面顯示在 ZapCast 視窗內。畫面卡住時，要轉向或重新鏡像才會恢復。
- 投影來源卡片目前是示意圖，還沒有即時縮圖。
- Wayland 會盡量用上次的 portal restore token；權杖失效時仍會跳出系統分享對話框。X11 視窗優先走 Composite pixmap。
- 尚未簽章，Windows 可能會跳 SmartScreen 警告。
- Windows 投影頁可選「當作第二螢幕」：需自行安裝 Virtual Display Driver（MIT，安裝要 UAC）。結束投影或程式退出後應移除 ZapCast 建立的虛擬螢幕。Miracast 接收已接上 Windows `MiracastReceiver`，實機與網卡相容性待測；畫面若讀不進 ZapCast 視窗，會改由 Windows 顯示。Android / Android TV 桌面互通已另做。macOS／Linux 原生投影已能建置，實機延遲與權限流程待測。

## 測試時請留意

- 不同顯示卡上「編碼器」顯示的是哪個，以及跳過的原因。硬體編碼時統計或記錄是否走 GPU 路徑。
- 統計 overlay（設定裡打開）的延遲、fps、丟包、**解碼模式**（D3D11VA 或 SW）。
- **D3D11VA 硬解測試**：在設定「接收」頁確認「使用顯示卡硬體解碼」是開的，觀察 1440p/4K 高 fps 時 CPU 佔用是否明顯降低。若有問題可關掉此選項比較。播放中若硬解失敗，畫面應在要到關鍵幀後恢復，統計列改顯示 SW。
- **視窗投影聲音**：只開目標程式的聲音，確認接收端聽不到其他程式。工作管理員裡若該視窗掛在 ApplicationFrameHost，必要時看記錄是否退回系統 loopback。
- **加密**：兩台都是 0.2.0 時，記錄應出現 `media encryption enabled`。與更舊、沒有 `enc-v1` 的版本對連時，應仍能投（明文）。
- **瀏覽器**：投影端開「分享到瀏覽器」，手機掃 QR 碼應看得到畫面；接收端打開「允許手機或瀏覽器投影過來」後，可用瀏覽器投螢幕或手機鏡頭。
- 記錄檔在 `%APPDATA%\ZapCast\zapcast.log`（上次執行在 `zapcast.prev.log`）。回報問題時附上診斷 zip 最方便。
