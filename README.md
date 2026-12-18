<p align="center">
  <img src="assets/zapcast-256.png" alt="ZapCast" width="128">
</p>

<h1 align="center">ZapCast</h1>

<p align="center">同一個區網裡，把畫面投到另一台電腦，或接收別人投過來的畫面。</p>

<p align="center">
  <a href="LICENSE-MIT"><img alt="授權" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue"></a>
  <a href="https://github.com/jerry12122/ZapCast/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/jerry12122/ZapCast/actions/workflows/ci.yml/badge.svg?branch=develop"></a>
  <img alt="Rust" src="https://img.shields.io/badge/rust-stable-orange">
  <img alt="平台" src="https://img.shields.io/badge/platform-Windows%2010%2B%20x64-lightgrey">
  <br>
  <a href="https://github.com/jerry12122/ZapCast/releases/latest"><img alt="最新版本" src="https://img.shields.io/github/v/release/jerry12122/ZapCast?include_prereleases"></a>
  <a href="https://github.com/jerry12122/ZapCast/releases"><img alt="下載次數" src="https://img.shields.io/github/downloads/jerry12122/ZapCast/total"></a>
</p>

ZapCast 是一個桌面程式，可以「投出去」也可以「接收」。兩台電腦都開著 ZapCast，接收端會自動出現在投影端的清單裡，不用輸入 IP、不用帳號、不經過雲端。只傳畫面和聲音，不能遙控對方。例如會議室的電腦切到「接收」，你的筆電選它、選要分享的螢幕或單一視窗，按一下就開始；別人再投上去時，會自動接手。接收端也能收 iPhone、iPad、Mac 的 AirPlay（透過另外安裝的 UxPlay）。

目前是 **alpha 版**，只有 Windows。這一版的狀態與已知問題見 [docs/ALPHA.md](docs/ALPHA.md)。

## 目錄

- [功能](#功能)
- [下載與安裝](#下載與安裝)
- [開始使用](#開始使用)
- [AirPlay（UxPlay）](#airplayuxplay)
- [命令列參數](#命令列參數)
- [解除安裝](#解除安裝)
- [從原始碼編譯](#從原始碼編譯)
- [文件](#文件)
- [Code signing policy](#code-signing-policy)
- [隱私](#隱私)
- [授權](#授權)

## 功能

- 投整個螢幕或單一視窗，可以一起傳系統聲音；視窗縮放、關閉都會即時反映到接收端。
- 硬體編碼優先，依序試 NVIDIA NVENC、AMD AMF、Intel QSV、Windows Media Foundation，都不行才用軟體編碼。
- 自家 UDP 協定，會依網路狀況自動調整畫質；丟包時重新要關鍵幀。
- 新的投影會接手舊的，被擠掉的那台會看到是誰接手。接收端也可以設成「先問我」。
- PIN 可關閉、固定或每次隨機；配對過的電腦不用再輸入，信任清單可以撤銷。
- 自動選網卡（有線優先、略過 VPN 和虛擬網卡），網路變動時自動重新綁定。

## 下載與安裝

到 [Releases](https://github.com/jerry12122/ZapCast/releases) 下載最新版本，兩種擇一：

- `ZapCast-<版本>-windows-x64.msi`：安裝到目前使用者的資料夾，不需要系統管理員權限，會建立開始功能表捷徑。
- `ZapCast-<版本>-windows-x64.zip`：免安裝，解壓後執行 `zapcast.exe`。

需求：Windows 10 1903 以上、x64。

第一次啟動時 Windows 會詢問防火牆，**私人網路要允許**，否則找不到其他裝置。目前的檔案還沒有程式碼簽章，Windows SmartScreen 可能會擋，按「其他資訊」再按「仍要執行」即可。

## 開始使用

1. 兩台電腦都開 ZapCast，連在同一個區網。
2. 要顯示畫面的那台切到「接收」，畫面會顯示它的名稱和 IP。
3. 另一台留在「投出去」，左邊選接收裝置（找不到時可以直接輸入 IP），右邊選螢幕或視窗，按「投屏」開始。
4. 接收端雙擊畫面或按 F11 切換全螢幕，Esc 離開。

## AirPlay（UxPlay）

接收端可以同時接收 iPhone、iPad、Mac 的 AirPlay。這要靠 [UxPlay](https://github.com/FDH2/UxPlay)，它是 GPL-3.0 的獨立程式，ZapCast 只負責啟動它，不包在安裝包裡。

1. 安裝 UxPlay 和它需要的 GStreamer。
2. 把 `uxplay.exe` 放在 `zapcast.exe` 同一個資料夾，或加到 PATH。
3. 在設定裡勾選「接收 AirPlay」。

如果電視本身已經支援 AirPlay，可以關掉這個選項，iPhone 的清單就只會看到電視那一台。

## 命令列參數

| 參數 | 用途 |
|---|---|
| `--check` | 只檢查執行所需的 DLL 都在，成功回傳 0，失敗回傳 2 並印出原因。打包測試用 |

記錄檔會寫在 `%APPDATA%\ZapCast\zapcast.log`，可以用環境變數 `RUST_LOG`（例如 `RUST_LOG=debug`）調整詳細程度。

## 解除安裝

- MSI 安裝：到「設定 > 應用程式 > 已安裝的應用程式」找 ZapCast 解除安裝。
- zip 版本：直接刪除資料夾。

設定與記錄檔在 `%APPDATA%\ZapCast`，解除安裝不會自動刪除，不需要的話可以手動刪掉這個資料夾。ZapCast 不會修改其他系統設定。

## 從原始碼編譯

### 需要的東西

- Rust stable（`rustup` 安裝即可）
- Windows：FFmpeg shared build（設定 `FFMPEG_DIR`）與 LLVM（設定 `LIBCLANG_PATH`）。CI 使用自己編的 LGPL 精簡版 FFmpeg，做法見 [.github/workflows/ci.yml](.github/workflows/ci.yml)。
- Linux（目前只用來跑測試）：`libavcodec-dev` 等 FFmpeg 開發套件、`libasound2-dev`、`clang`。

### 建置與測試

```
cargo test --workspace
cargo run -p zapcast-app
```

安裝包的做法見 [docs/PACKAGING.md](docs/PACKAGING.md)。

### 專案結構

| crate | 內容 |
|---|---|
| `zapcast-core` | 協定、分包、接手規則、畫質調整、時鐘同步、音訊對齊、PIN、網卡選擇。不依賴平台 |
| `zapcast-net` | mDNS、TCP 信令、UDP 媒體。不依賴平台 |
| `zapcast-media` | 擷取（Windows Graphics Capture）、FFmpeg 編解碼、Opus、音訊輸入輸出 |
| `zapcast-airplay` | UxPlay 子程序管理（和 GPL 程式隔開） |
| `zapcast-app` | 投影端與接收端引擎、egui 介面 |

## 文件

- [docs/SPEC.md](docs/SPEC.md)：完整規格
- [docs/ALPHA.md](docs/ALPHA.md)：這一版的狀態與限制
- [docs/PACKAGING.md](docs/PACKAGING.md)：安裝包與多平台編譯
- [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md)：第三方元件
- [docs/signing/SIGNPATH.md](docs/signing/SIGNPATH.md)：免費程式碼簽章的準備清單

## Code signing policy

Windows 版本的程式碼簽章政策、要簽的檔案、團隊角色與核准流程見 [docs/CODE_SIGNING_POLICY.md](docs/CODE_SIGNING_POLICY.md)。目前還在準備，發佈的檔案尚未簽章。

## 隱私

ZapCast 不會把任何資料傳到網際網路，只在區網內和你選的裝置溝通，沒有帳號、沒有雲端、沒有使用統計。設定與記錄檔只存在本機的 `%APPDATA%\ZapCast`。詳細內容見 [docs/PRIVACY.md](docs/PRIVACY.md)。

## 授權

ZapCast 以 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 授權，由你擇一。

隨附的 FFmpeg DLL 是 LGPL 版本；UxPlay 是 GPL-3.0，不隨附。第三方元件見 [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md)。
