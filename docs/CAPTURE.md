# 畫面和系統聲音擷取

Windows、macOS、Linux 共用一個擷取介面（`crates/zapcast-media/src/capture/`、`loopback.rs`）。每個平台都交出 BGRA 畫面（Windows 在硬體編碼可用時可留在 D3D11 texture）和 48 kHz 立體聲 10 ms 音訊。

| 平台 | 畫面 | 怎麼選來源 | 系統聲音 |
|---|---|---|---|
| Windows 10 1903+ | 整個螢幕用 DXGI Desktop Duplication，失敗則退回 Windows.Graphics.Capture；視窗用 WGC | ZapCast 列出螢幕和視窗 | WASAPI loopback（預設輸出） |
| macOS 12.3+ | ScreenCaptureKit | ZapCast 列出螢幕和視窗 | ScreenCaptureKit 系統聲音（macOS 13+），不含 ZapCast 自己的聲音 |
| Linux Wayland | xdg-desktop-portal ScreenCast + PipeWire（記憶體緩衝優先，只有 DMA-BUF 時 mmap） | 桌面自己的系統對話框 | 預設輸出的 monitor（`@DEFAULT_MONITOR@`，PulseAudio 和 PipeWire 都適用） |
| Linux X11 | MIT-SHM `GetImage`（RandR 列螢幕）；視窗優先 Composite pixmap | ZapCast 列出螢幕和視窗 | 同上 |

系統聲音一律錄「電腦正在播的聲音」，不會再錄麥克風（之前 Mac 和 Linux 錄的是預設輸入裝置）。

Linux 預設看 `WAYLAND_DISPLAY` 選 Wayland，否則用 X11；可以用環境變數 `ZAPCAST_CAPTURE=portal` 或 `ZAPCAST_CAPTURE=x11` 強制指定。

## 在 Mac 上建置

要 Xcode 26（macOS 26 SDK），因為 screencapturekit 的 Metal 橋接程式用到新 API；執行時只要 macOS 12.3 以上。FFmpeg 用 Homebrew 的 `ffmpeg@8`（`ffmpeg-next` 8 還不支援 Homebrew 目前的 FFmpeg）。

## 權限

- **macOS**：第一次投影時系統會問「螢幕與系統錄音」權限。允許後要重新開啟 ZapCast。還沒允許時來源清單只顯示一個「需要螢幕錄製權限」的螢幕。沒有簽章的版本每次更新後可能要重新允許。
- **Linux Wayland**：每次開始投影都會跳出桌面的分享對話框（還沒記住上次的選擇）。
- **Windows、Linux X11**：不需要權限。

## 測過什麼

- **Linux（雲端機器，CI 每次跑）**：`ci/capture-linux-test.sh` 在 Xvfb 上擷取 X11 螢幕；在 PulseAudio 播一段音，確認錄到的是輸出的聲音而不是（設成靜音的）麥克風；在 PipeWire 開一個測試畫面來源，確認收得到畫面（Wayland 對話框選完之後交給 ZapCast 的就是這種來源）。
- **macOS**：CI 在 macOS 14 上編譯和跑單元測試，**沒有在真的 Mac 上投影過**。
- **沒測過、要靠實機**：Wayland 的系統對話框本身（GNOME、KDE）、真實桌面上的 X11 視窗擷取、Mac 的畫面和系統聲音、Windows 實機（行為和之前一樣）。

## 已知限制

- X11 視窗優先用 Composite `NameWindowPixmap`，被上層視窗蓋住時仍拍目標視窗自己的內容；沒有 Composite 時退回讀 window drawable。
- PipeWire 預設走可對應的記憶體緩衝；合成器只給 DMA-BUF 時會 mmap 再轉成 BGRA。平鋪／非線性 modifier 的 DMA-BUF 仍可能失敗。PipeWire 的裁切資訊先忽略。
- 編碼：macOS 走 VideoToolbox，Linux 走 NVENC 再 VA-API，失敗退回軟體 `libx264`。
- Windows 在硬體編碼可用、且 DXGI 沒有把游標畫進畫面時，擷取 texture 可留在 GPU 上轉成 NV12 再編碼。軟體編碼、測試圖樣、`allow_hardware = false`，以及 DXGI 把游標畫進畫面時，仍走 CPU 路徑。
