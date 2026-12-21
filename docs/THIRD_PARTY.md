# 第三方元件

| 元件 | 授權 | 用法 |
|---|---|---|
| FFmpeg（BtbN LGPL shared build） | LGPL-2.1+ | 動態連結 DLL，隨 zip 附上；可自行替換同版本 DLL |
| Opus（FFmpeg 內含） | BSD-3-Clause | 音訊編解碼 |
| OpenH264（FFmpeg 內含） | BSD-2-Clause | 沒有硬體編碼時的軟體 H.264 |
| UxPlay | GPL-3.0 | **不隨附**。使用者自行安裝，ZapCast 只以獨立子程序啟動，不連結其程式碼（規格 §8） |
| egui / eframe、mdns-sd、cpal、windows-capture 等 Rust crate | MIT / Apache-2.0 | 靜態連結 |
| screencapturekit、ashpd、pipewire、x11rb、libpulse-binding 等擷取用 Rust crate | MIT / Apache-2.0 | 靜態連結 |
| PipeWire、PulseAudio 用戶端程式庫（Linux 系統內建） | MIT / LGPL-2.1+ | 動態連結系統提供的版本，不隨附 |
| Virtual Display Driver（IddCx，MikeTheTech / VirtualDrivers） | MIT | **不隨附**。Windows 延伸桌面時由使用者自行安裝；ZapCast 透過 named pipe 與 `vdd_settings.xml` 建立／移除虛擬螢幕。官方下載：https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/latest 。安裝需要系統管理員（UAC）。ZapCast 對準 24.12 之後的 pipe 指令（`PING`、`SETDISPLAYCOUNT`、`HARDWARECURSOR`）。 |
| Windows Miracast Receiver（`Windows.Media.Miracast`） | 系統 API | Windows 內建。ZapCast 以 WinRT 呼叫，不另附 Miracast 堆疊。需要支援 Wi-Fi Direct 的網卡與驅動。 |

FFmpeg 原始碼：https://github.com/FFmpeg/FFmpeg ，建置腳本：https://github.com/BtbN/FFmpeg-Builds
