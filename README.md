<p align="center">
  <img src="assets/zapcast-256.png" alt="ZapCast 標誌" width="112">
</p>

<h1 align="center">ZapCast</h1>

<p align="center"><b>同一個區網，按一下就投影。不用帳號、不用雲端、不用輸入 IP。</b></p>

<p align="center">
  <a href="https://github.com/jerry12122/ZapCast/releases/latest"><img alt="最新版本" src="https://img.shields.io/github/v/release/jerry12122/ZapCast?include_prereleases&label=%E6%9C%80%E6%96%B0%E7%89%88%E6%9C%AC&color=5B67D8"></a>
  <a href="https://github.com/jerry12122/ZapCast/releases"><img alt="下載次數" src="https://img.shields.io/github/downloads/jerry12122/ZapCast/total?label=%E4%B8%8B%E8%BC%89&color=3FB27F"></a>
  <img alt="平台" src="https://img.shields.io/badge/%E5%B9%B3%E5%8F%B0-Windows%20%7C%20macOS%20%7C%20Linux-6E7781">
  <a href="https://github.com/jerry12122/ZapCast/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/jerry12122/ZapCast/actions/workflows/ci.yml/badge.svg?branch=develop"></a>
  <img alt="Rust" src="https://img.shields.io/badge/Rust-stable-DEA584?logo=rust&logoColor=white">
  <img alt="授權" src="https://img.shields.io/badge/%E6%8E%88%E6%AC%8A-MIT%20%2F%20Apache--2.0-5B67D8">
</p>

<p align="center">
  <a href="#-特性">特性</a> ·
  <a href="#-下載">下載</a> ·
  <a href="#-開始使用">開始使用</a> ·
  <a href="#-快捷鍵">快捷鍵</a> ·
  <a href="#-airplayuxplay">AirPlay</a> ·
  <a href="#-從原始碼編譯">從原始碼編譯</a> ·
  <a href="#-文件">文件</a>
</p>

<p align="center">
  <img src="assets/screenshots/picker.png" alt="ZapCast 投影頁：左邊是同一個網路上找到的接收裝置，右邊是可以投影的螢幕和視窗，下方是「投影到 客廳電視」按鈕。" width="820">
</p>

ZapCast 是一個用 Rust 寫的桌面程式，同一個程式可以「投影」也可以「接收」。兩台電腦都開著 ZapCast，接收端會自動出現在投影端的清單裡，選好要分享的螢幕或視窗，按一下就開始。只在區網內傳畫面和聲音，不能遙控對方。

會議室的電腦切到「接收」，誰要報告就從自己的筆電投上去，下一個人投上來時會自動接手。沒裝 ZapCast 的手機和平板也能用瀏覽器看投影，或用瀏覽器把螢幕、手機鏡頭投過來；iPhone、iPad、Mac 則可以用 AirPlay 投到接收端。

> [!NOTE]
> ZapCast 還在 alpha 階段，版本是 0.2.0。Windows 是主要平台；macOS 和 Linux 版在 CI 上建置和測試，還沒在實機上投影過。各平台測到哪裡見 [docs/ALPHA.md](docs/ALPHA.md) 和 [docs/CAPTURE.md](docs/CAPTURE.md)。

## ✨ 特性

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="assets/demos/cast.svg" alt="動畫：選接收裝置和要投影的畫面，按下投影後顯示延遲、碼率等即時數據。">
      <br><b>投影</b>：選接收裝置、選螢幕或視窗，按一下就開始，可以一起傳電腦的聲音。延遲、碼率、用了哪個編碼器都即時看得到。
    </td>
    <td width="50%" valign="top">
      <img src="assets/demos/receive.svg" alt="動畫：接收端待機中，有電腦投過來後全螢幕播放，另一台電腦投過來時自動接手。">
      <br><b>接收</b>：待機畫面顯示名稱和 IP。新的投影會接手舊的，被擠掉的那台會看到是誰接手；iPhone 的 AirPlay 也走同一套規則。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="assets/demos/browser.svg" alt="動畫：電腦打開分享到瀏覽器，手機掃 QR 碼後在瀏覽器裡看到投影畫面。">
      <br><b>分享到瀏覽器</b>：沒裝 ZapCast 的手機、平板或電腦掃 QR 碼，用瀏覽器就能看，最多 4 個同時看。有人在看時才會擷取和編碼。
    </td>
    <td width="50%" valign="top">
      <img src="assets/demos/phone.svg" alt="動畫：手機掃接收端畫面上的 QR 碼，選鏡頭後按開始，大螢幕顯示手機鏡頭的畫面。">
      <br><b>從手機投過來</b>：手機掃接收端的 QR 碼就能投鏡頭，電腦的瀏覽器可以投螢幕。麥克風預設關閉。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="assets/screenshots/standby-pin-dark.png" alt="深色模式的接收待機畫面，中間顯示 4 位數配對 PIN。">
      <br><b>PIN 配對</b>：PIN 可以關閉、固定或每次隨機。配對過的電腦不用再輸入，信任清單隨時可以撤銷。
    </td>
    <td width="50%" valign="top">
      <img src="assets/screenshots/settings.png" alt="設定頁的「接收」分頁：先問我、PIN 配對和接收 AirPlay。">
      <br><b>設定</b>：一般、接收、信任的裝置、網路、進階五個分頁。介面有繁體中文、簡體中文和英文，也有深色模式。
    </td>
  </tr>
</table>

<sub>動圖是簡化重畫的介面示意，截圖由介面程式碼產生，裝置名稱、IP 和數據都是示範資料。</sub>

還有這些：

- **自動找到裝置**：用 mDNS 找同一個網路上的接收端，找不到時可以直接輸入 IP。會略過 VPN 和虛擬網卡，有線優先，網路變動時自動重新綁定。
- **接收端可以先問我**：有人投過來時先跳出確認，接受了才播放。
- **硬體編碼優先**：Windows 依序試 NVIDIA NVENC、AMD AMF、Windows Media Foundation。接收端能解 H.265 時優先用 H.265。
- **跟著網路調畫質**：自家 UDP 協定，依丟包調整碼率，碼率降到最低還在丟包就降解析度；丟包時重新要關鍵幀。
- **AirPlay**：接收端可以同時收 iPhone、iPad、Mac 的螢幕鏡像（透過另外安裝的 UxPlay）。
- **Miracast**（Windows，預設關）：接收端可用系統 Miracast 收 Windows 筆電或 Android 手機的投影，走同一套搶佔規則。
- **自動去黑邊**：手機的畫面比例和螢幕不同時，把黑邊放大到畫面外；整個畫面變暗時不會亂放大。接收端按 B 開關，Android TV 按上／下鍵（Amlogic 晶片預設關）。
- **深色模式**：可以跟著系統切換，也可以固定淺色或深色。

## 📦 下載

到 [Releases](https://github.com/jerry12122/ZapCast/releases) 下載，選自己平台的檔案：

| 檔案 | 平台 | 說明 |
|---|---|---|
| `ZapCast-<版本>-windows-x64.msi` | Windows | 安裝到目前使用者的資料夾，不需要系統管理員權限，會建立開始功能表捷徑 |
| `ZapCast-<版本>-windows-x64.zip` | Windows | 免安裝，解壓後執行 `zapcast.exe` |
| `ZapCast-<版本>-macos-arm64.tar.gz` | macOS（Apple 晶片） | 解壓後執行 `zapcast`，需要先裝 Homebrew 的 FFmpeg 8 |
| `ZapCast-<版本>-linux-x64.tar.gz` | Linux | 解壓後執行 `zapcast`，使用系統的 FFmpeg |

目前 Releases 上只有 0.1.0-alpha.1 的 Windows zip。MSI、macOS 和 Linux 的檔案會從下一個發布版本開始一起附上。

> [!IMPORTANT]
> 第一次啟動時 Windows 會詢問防火牆，**私人網路要允許**，否則找不到其他裝置。目前的檔案還沒有程式碼簽章，Windows SmartScreen 可能會擋，按「其他資訊」再按「仍要執行」即可。

## 💻 系統需求

| 平台 | 版本 | 另外需要 | 權限 |
|---|---|---|---|
| Windows | 10 1903 以上，x64 | 無，FFmpeg 已附在安裝包裡 | 不需要 |
| macOS | 12.3 以上，Apple 晶片 | `brew install ffmpeg@8`；傳系統聲音要 macOS 13 以上 | 第一次投影時允許「螢幕與系統錄音」，允許後重開 ZapCast |
| Linux | x64，Wayland 或 X11 | FFmpeg 6 以上的程式庫、PipeWire 或 PulseAudio | Wayland 每次開始投影都會跳出桌面的分享對話框 |

瀏覽器看投影用 WebRTC，Chrome、Edge、Firefox、Safari（含 iPhone）都可以。

## 🚀 開始使用

1. 兩台電腦都開 ZapCast，連在同一個區網。
2. 要顯示畫面的那台切到上方的「接收」，畫面會顯示它的名稱和 IP。
3. 另一台留在「投影」，左邊選接收裝置（找不到時按「輸入 IP 位址」），右邊選螢幕或視窗，按下方的「投影到 …」開始。
4. 接收端按右下角「全螢幕」、雙擊畫面或按 F11 切換全螢幕，Esc 離開。設定在右上角的齒輪。

**給沒裝 ZapCast 的裝置看**：在投影端按「分享到瀏覽器」，用手機掃畫面上的 QR 碼，或在瀏覽器打開顯示的網址。有人在看時才會擷取和編碼，沒人看就不佔資源。

**從手機投過來**：在接收端的「設定 > 接收」打開「允許手機或瀏覽器投影過來」，手機掃待機畫面的 QR 碼就能投鏡頭；電腦的瀏覽器可以投螢幕，多數手機瀏覽器不能分享螢幕。投螢幕和開鏡頭需要 HTTPS，第一次會看到自簽憑證的警告，頁面上有教學說明怎麼繼續。

## 🔑 快捷鍵

| 按鍵 | 作用 |
|---|---|
| <kbd>F11</kbd> | 接收端切換全螢幕 |
| 雙擊畫面 | 接收端切換全螢幕 |
| <kbd>Esc</kbd> | 離開全螢幕 |
| <kbd>Enter</kbd> | 輸入 PIN 後送出配對 |

## 🍎 AirPlay（UxPlay）

接收端可以同時接收 iPhone、iPad、Mac 的 AirPlay。這要靠 [UxPlay](https://github.com/FDH2/UxPlay)，它是 GPL-3.0 的獨立程式，ZapCast 只負責啟動它，不包在安裝包裡。

設定的「接收」分頁有安裝引導：

- **macOS**：一鍵用 Homebrew 安裝。
- **Linux**：一鍵用 apt、dnf 或 pacman 安裝。
- **Windows**：安裝 [uxplay-windows](https://github.com/leapbtw/uxplay-windows/releases/latest)（`uxplaywindows-installer.msi` 或免安裝 `uxplay-windows.zip`）。2.0 起不必另外裝 Apple Bonjour。若 SmartScreen 跳出警示，點「其他資訊」再點「仍要執行」；防火牆詢問時請允許。ZapCast 會在常見安裝路徑尋找 `uxplay-windows.exe`，寫入裝置名稱與 PIN 後自動啟動它。若本機另外放了可帶參數的 `uxplay.exe`，ZapCast 仍會優先用命令列啟動那一份。

裝好後在設定的「接收」分頁打開「接收 AirPlay」。如果電視本身已經支援 AirPlay，可以關掉這個選項，iPhone 的清單就只會看到電視那一台。

## 🔧 從原始碼編譯

需要的東西：

- Rust stable（用 `rustup` 安裝）
- **Windows**：FFmpeg shared build（設定 `FFMPEG_DIR`）與 LLVM（設定 `LIBCLANG_PATH`）。CI 使用自己編的 LGPL 精簡版 FFmpeg，做法見 [ci/build-ffmpeg-win.sh](ci/build-ffmpeg-win.sh) 和 [.github/workflows/ci.yml](.github/workflows/ci.yml)。
- **macOS**：Xcode 26（macOS 26 SDK）、`brew install ffmpeg@8`。
- **Linux**：`libavcodec-dev` 等 FFmpeg 開發套件、`libasound2-dev`、`libxkbcommon-dev`、`libwayland-dev`、`libpipewire-0.3-dev`、`libpulse-dev`、`clang`。完整清單見 CI 設定。

```
cargo test --workspace        # 跑全部測試
cargo run -p zapcast-app      # 開發版，直接啟動 ZapCast
cargo build --release         # 發布版：產生 target/release/zapcast(.exe)
```

Android / Android TV 應用在 [`apps/android/`](apps/android/)，是獨立的 Gradle 專案，建置方式見該目錄的 README。

安裝包的做法見 [docs/PACKAGING.md](docs/PACKAGING.md)。

| crate | 內容 |
|---|---|
| `zapcast-core` | 協定、分包、接手規則、畫質調整、時鐘同步、音訊對齊、PIN、網卡選擇。不依賴平台 |
| `zapcast-net` | mDNS、TCP 信令、UDP 媒體。不依賴平台 |
| `zapcast-media` | 各平台的畫面與系統聲音擷取、FFmpeg 編解碼、Opus、音訊輸入輸出 |
| `zapcast-web` | 給瀏覽器用的 HTTP/HTTPS 伺服器、WebRTC 觀看（WHEP）與投入（WHIP） |
| `zapcast-airplay` | UxPlay 子程序管理（和 GPL 程式隔開） |
| `zapcast-app` | 投影端與接收端引擎、egui 介面 |

## 📚 文件

| 文件 | 內容 |
|---|---|
| [docs/SPEC.md](docs/SPEC.md) | 完整規格 |
| [docs/ALPHA.md](docs/ALPHA.md) | alpha 版的狀態與已知限制 |
| [docs/CAPTURE.md](docs/CAPTURE.md) | 各平台的畫面和系統聲音擷取、權限、測過什麼 |
| [docs/PACKAGING.md](docs/PACKAGING.md) | 安裝包與多平台編譯 |
| [docs/plan/web-receiver.md](docs/plan/web-receiver.md) | 瀏覽器觀看與手機投影的設計 |
| [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md) | 第三方元件與授權 |
| [apps/android/README.md](apps/android/README.md) | Android / Android TV 應用建置與安裝 |
| [docs/TV_TESTING.md](docs/TV_TESTING.md) | Android TV 實機測試的現況、步驟與 log 對照 |

## 🧹 記錄檔與解除安裝

- **記錄檔**：Windows 在 `%APPDATA%\ZapCast\zapcast.log`，可以用環境變數 `RUST_LOG`（例如 `RUST_LOG=debug`）調整詳細程度。回報問題時附上最方便。
- **檢查安裝**：`zapcast --check` 只檢查執行所需的程式庫都在，成功回傳 0，失敗回傳 2 並印出原因。
- **解除安裝**：MSI 到「設定 > 應用程式 > 已安裝的應用程式」找 ZapCast；zip 和 tar.gz 直接刪掉資料夾。設定與記錄檔不會自動刪除，不需要的話可以手動刪掉 `%APPDATA%\ZapCast`。ZapCast 不會修改其他系統設定。

## 🔒 隱私與安全

- ZapCast 不會把任何資料傳到網際網路，只在區網內和你選的裝置溝通。沒有帳號、沒有雲端、沒有使用統計。
- 分享到瀏覽器和接收手機投影都預設關閉；Android TV 版是接收專用，預設開啟接收，可在設定關掉。開啟後只接受私有網段的連線，網址帶每次隨機產生的代碼，沒有代碼要輸入 PIN，錯 5 次鎖 60 秒。
- 電腦之間的 ZapCast 協定目前還沒有加密；瀏覽器那條路的媒體用 WebRTC 的 DTLS-SRTP 加密。

## 🧭 路線圖

- [x] Windows 投影與接收、硬體編碼、PIN 配對
- [x] AirPlay 接收（UxPlay）
- [x] macOS、Linux 的畫面與系統聲音擷取
- [x] 分享到瀏覽器、從瀏覽器投螢幕和手機鏡頭
- [ ] Windows、macOS、Linux 實機測試
- [ ] Linux AppImage、打包 FFmpeg 的 macOS .app
- [x] Miracast 接收（Windows `MiracastReceiver`，實機待測）
- [ ] 自動更新、延伸桌面
- [x] Android 手機投影端與 Android TV / Google TV 接收端（`apps/android/`）

## 🙏 致謝

| 專案 | 用途 |
|---|---|
| [FFmpeg](https://github.com/FFmpeg/FFmpeg) | 影像編解碼（LGPL 版本） |
| [UxPlay](https://github.com/FDH2/UxPlay) | AirPlay 接收（GPL-3.0，獨立程式，不隨附） |
| [egui / eframe](https://github.com/emilk/egui) | 介面 |
| [str0m](https://github.com/algesten/str0m) | 給瀏覽器用的 WebRTC |
| [mdns-sd](https://github.com/keepsimple1/mdns-sd) | 區網裝置探索 |

完整清單見 [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md)。

## 📄 授權

ZapCast 以 MIT 或 Apache-2.0 授權，由你擇一（見 [LICENSE-MIT](LICENSE-MIT) 與 [LICENSE-APACHE](LICENSE-APACHE)）。

隨附的 FFmpeg 程式庫是 LGPL 版本；UxPlay 是 GPL-3.0，不隨附。

---

<p align="center"><sub>ZapCast · 區網投影 · MIT OR Apache-2.0</sub></p>
