# ZapCast 發行說明

這是給實機測試的 alpha 版本。完整限制見同一個壓縮檔裡的 `ALPHA.md`。

## 下載與核對

發行頁會附上各平台產物，以及一份涵蓋全部檔案的 `SHA256SUMS.txt`：

- Windows：`ZapCast-<版本>-windows-x64.zip` 與 `ZapCast-<版本>-windows-x64.msi`
- Linux：`ZapCast-<版本>-linux-x64.tar.gz`
- macOS：`ZapCast-<版本>-macos-arm64.tar.gz`

核對雜湊：

```
sha256sum -c SHA256SUMS.txt
```

Windows PowerShell：

```
Get-FileHash .\ZapCast-<版本>-windows-x64.zip -Algorithm SHA256
```

## 安裝與 SmartScreen（Windows）

1. 下載 zip 或 MSI，並用 `SHA256SUMS.txt` 核對雜湊。
2. zip：解壓後執行 `zapcast.exe`。MSI：執行安裝程式（目前為目前使用者安裝、尚未簽章）。
3. 尚未簽章，Windows 可能跳出 SmartScreen。請按 **其他資訊 → 仍要執行**。
4. 第一次開會問防火牆，**私人網路要允許**（TCP 信令與 UDP 畫面都需要）。

Linux / macOS 請先安裝系統的 FFmpeg（套件內的 `zapcast` 啟動器會在缺少時說明）。

## 已知 alpha 限制

- Windows 硬體編碼可用時，擷取畫面可留在 GPU 上轉成 NV12 再編碼；軟體編碼與游標畫進畫面時仍走 CPU。
- 解碼是 FFmpeg 軟體解碼，高解析度時接收端 CPU 會比較吃重。
- AirPlay 需要自行安裝 UxPlay；畫面顯示在 ZapCast 視窗內。
- 尚未程式碼簽章。
- Miracast 和 Android TV 已經可以測試，不同網卡與電視晶片的相容性還在確認。

更完整的清單見 `ALPHA.md`。

## 回報問題時請附診斷資訊

1. 打開 ZapCast → 設定 → 一般。
2. 按 **匯出診斷資訊**。Windows 會寫到 `%APPDATA%\ZapCast\`，Linux / macOS 會寫到 `~/.config/ZapCast/`，檔名是 `ZapCast-diagnostics-*.zip`。
3. 或到 設定 → 進階 →「記錄檔」按 **打開資料夾**，附上 `zapcast.log` 與 `zapcast.prev.log`。

診斷檔會拿掉 PIN、配對金鑰、網頁代碼與權杖。請不要另外貼上 `settings.json`。

若畫面一直是黑的、但兩邊顯示已連線，多半是 UDP 被防火牆或路由器擋住：請在接收端允許 ZapCast，並確認兩台在同一個區網。
