# ZapCast 0.1.0-alpha.2

第二個給實機測試的版本。Windows 10 1903 以上、x64。

## 有什麼

- 「投出去 / 接收」雙模式，mDNS 自動發現，也可直接輸入 IP。
- 投整個螢幕或單一視窗，可一起傳系統聲音；視窗縮放會即時重設串流，視窗關掉會通知接收端。
- 編碼器依序嘗試：NVIDIA NVENC → AMD AMF → Intel QSV → Windows Media Foundation → 軟體（OpenH264）。接收端能解 H.265 時優先用 H.265。投屏中可以在畫面上看到實際用了哪個、跳過的原因。
- **新：D3D11VA 硬體解碼**（Windows）：接收端可使用顯示卡硬體解碼 H.264/HEVC，大幅降低 CPU 負擔。高解析度、高 fps 時效果明顯。開啟時不支援、或播放中途傳輸失敗（驅動重置、硬體不支援的格式）會自動降回軟體解碼並要關鍵幀。可在設定「接收」頁開關。統計 overlay 會顯示目前的解碼模式（D3D11VA 或 SW）。
- UDP 自家協議、丟包時要關鍵幀、依丟包調碼率（45/30/20/12/8 Mbps，地板還丟就降解析度）。
- 新的投屏會擠掉舊的，舊的那台會收到「誰投過來了」。接收端可設定先問再接受。
- PIN：關閉 / 固定 / 每次隨機；配對過的電腦免再輸入，信任清單可撤銷。PIN 也會傳給 AirPlay。
- 音訊跟著畫面走（±0.5% 速率微調，差太多直接重對）、時鐘同步、延遲與碼率統計。
- AirPlay：接收端啟動 UxPlay 子程序，進同一個搶佔邏輯；iPhone 純音樂時待機畫面顯示曲名。
- 網卡自動選擇（有線優先，略過 VPN 和虛擬網卡）、網路變更自動重新綁定、待機時螢幕不睡。

## 驗證到哪裡

- **雲端 Linux 實際跑過**：核心邏輯 34 個測試、網路與媒體測試、端對端測試（同一台機器上 Publisher → Viewer 真的走 TCP/UDP，用測試彩條編碼、傳送、解碼；搶佔；PIN 錯、PIN 對、信任後免 PIN；先問後拒絕）。這些在 Linux 上用的是軟體編碼。
- **Windows 只有編譯和 CI 測試**：DXGI Desktop Duplication、WGC 退回、游標 overlay、系統聲音、NVENC/AMF/QSV/Media Foundation 硬編、全螢幕呈現、UxPlay 整合都**沒有在真的 Windows 桌面和顯示卡上跑過**，要靠這次實機測試。

## 和規格不同的地方（已知限制）

- 整個螢幕優先用 DXGI Desktop Duplication；工作階段切換、受保護畫面或 DuplicateOutput 失敗時退回 Windows Graphics Capture。視窗擷取仍用 WGC。硬體編碼可用、且游標走 overlay（或關閉游標）時，DXGI / WGC 的 D3D11 texture 可留在 GPU 上轉成 NV12 再編碼；把游標畫進畫面、軟體編碼、測試圖樣時仍走 CPU。
- 接收端支援 D3D11VA 硬體解碼（失敗時退回軟體解碼）；色彩轉換仍在 CPU 進行（swscale NV12→RGBA），還不是零拷貝顯示。
- 兩邊都支援 `cursor-overlay` 且投整個螢幕時，游標走獨立 UDP 通道，由接收端疊在 letterbox 畫面上。舊版對端、視窗投屏、Linux/macOS，以及 DXGI 退回 WGC 時，游標仍畫進畫面。
- 系統聲音是整機 loopback，還沒做單一程式的聲音擷取。
- 只有 NVENC 能不中斷地改碼率，其他編碼器改碼率時會重開一次。
- GOP 是 10 秒加強制關鍵幀，不是無限 GOP。
- AirPlay 畫面由 UxPlay 自己的視窗顯示，不在 ZapCast 視窗裡；需要使用者自己裝 UxPlay。
- 尚未簽章，Windows 可能會跳 SmartScreen 警告。
- Miracast、延伸桌面、macOS/Linux 版、加密、Android / Android TV 都在之後的階段。

## 測試時請留意

- 不同顯示卡上「編碼器」顯示的是哪個，以及跳過的原因。
- 統計 overlay（設定裡打開）的延遲、fps、丟包、**解碼模式**（D3D11VA 或 SW）。
- **D3D11VA 硬解測試**：在設定「接收」頁確認「使用顯示卡硬體解碼」是開的，觀察 1440p/4K 高 fps 時 CPU 佔用是否明顯降低。若有問題可關掉此選項比較。播放中若硬解失敗，畫面應在要到關鍵幀後恢復，統計列改顯示 SW。
- 記錄檔在 `%APPDATA%\ZapCast\zapcast.log`（上次執行在 `zapcast.prev.log`）。設定 → 一般 →「匯出診斷資訊」會打包記錄、版本、網卡與編碼器，並拿掉 PIN 與配對金鑰；回報問題時附上這個 zip 最方便。
