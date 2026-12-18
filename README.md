# ZapCast（瞬投）

區網投屏桌面應用：同一個程式可以「投出去」或「接收」，mDNS 自動找到彼此，只投屏不控制。接收端也能收 iPhone / iPad / Mac 的 AirPlay（透過 UxPlay）。

規格見 [docs/SPEC.md](docs/SPEC.md)，這一版的狀態與限制見 [docs/ALPHA.md](docs/ALPHA.md)。

## 使用

1. 解壓 `ZapCast-<版本>-windows-x64.zip`，執行 `zapcast.exe`。第一次開會問防火牆，**私人網路要允許**。
2. 接收的電腦切到「接收」，畫面會顯示裝置名稱和 IP。
3. 投屏的電腦留在「投出去」，左邊選接收裝置（或輸入 IP），右邊選螢幕或視窗，按「投屏」。
4. 接收端雙擊畫面或按 F11 全螢幕，Esc 退出。

### iPhone 投屏（AirPlay）

需要 UxPlay（GPL-3.0，獨立程式，不包在 ZapCast 裡）。把 `uxplay.exe` 和它需要的 GStreamer 放好後，`uxplay.exe` 放在 `zapcast.exe` 同一個資料夾或加到 PATH，設定裡「接收 AirPlay」打勾即可。電視本身就有 AirPlay 的話可以關掉這項。

## 開發

```
cargo test --workspace
cargo run -p zapcast-app
```

Linux 需要 FFmpeg 開發套件（`libavcodec-dev` 等）、`libasound2-dev`、`clang`。Windows 需要 FFmpeg shared build（設 `FFMPEG_DIR`）與 LLVM（`LIBCLANG_PATH`），CI 用的是 BtbN 的 LGPL 版本，見 `.github/workflows/ci.yml`。

| crate | 內容 |
|---|---|
| `zapcast-core` | 協議、分包、搶佔、ABR、時鐘同步、音訊對齊、PIN、網卡選擇。平台中立 |
| `zapcast-net` | mDNS、TCP 信令、UDP 媒體。平台中立 |
| `zapcast-media` | 擷取（Windows Graphics Capture）、FFmpeg 編解碼、Opus、音訊進出 |
| `zapcast-airplay` | UxPlay 子程序管理（GPL 隔離） |
| `zapcast-app` | Publisher / Viewer 引擎與 egui 介面 |

## 授權

ZapCast 本身：MIT OR Apache-2.0。隨附的 FFmpeg DLL 為 LGPL 版本，第三方元件見 [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md)。
