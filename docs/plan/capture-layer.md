# 跨平台擷取層 — 規劃

> 狀態：第一版已在 PR #22 合進 develop（2026-12-18）；Windows 後續補上 DXGI、游標 overlay、D3D11 零拷貝與 WASAPI Process Loopback。跟〈延伸桌面與 macOS／Linux 投出去〉（`extended-desktop-and-cast-out.md`）一起看。現行行為以 [`../CAPTURE.md`](../CAPTURE.md) 為準。
>
> **進度（0.2.0）**
> - 已做：`CaptureBackend` trait；Windows（其後改為螢幕 DXGI、失敗退回 WGC，視窗仍 WGC）、macOS ScreenCaptureKit、Linux portal＋PipeWire 與 X11；測試彩條；三個平台都錄系統正在播的聲音。Windows 在硬體編碼且游標不畫進畫面時，可走 D3D11 零拷貝到 NV12。視窗投影可走 WASAPI Process Loopback（Windows 10 2004 以上）。
> - 已做：Wayland `persist_mode` 記住選擇；PipeWire 在只有 DMA-BUF 時會 mmap 後再轉 BGRA（記憶體緩衝仍是預設路徑）；X11 視窗優先走 Composite pixmap；macOS VideoToolbox、Linux NVENC／VA-API 編碼鏈，失敗退回軟體。
> - 未做／待實機：macOS／Linux GPU 零拷貝、真實 Mac 與 Wayland 桌面的投影實測。下面 §1 保留規劃當時的舊況，方便對照。

## 1. 規劃當時的樣子（#22 之前）

`zapcast-media/src/capture.rs` 已經有一層很薄的抽象，但只有 Windows 一個實作：

- 對外只有 `list_sources()`、`start(kind, opts, tx)`，事件從 `Sender<CaptureEvent>` 送出（`Frame(VideoFrame)` 或 `Ended`）。
- `SourceKind` 寫死 Windows 的概念：`Window { hwnd, pid }`。
- Windows 用 `windows-capture`（Windows.Graphics.Capture），每張畫面複製成 CPU 上的 BGRA 給編碼器。
- 其他系統只有測試彩條；`platform::list()` 回空清單，`platform::start()` 回錯誤。
- 聲音：`audio.rs` 在 Windows 錄預設輸出的 loopback；**其他系統錄的是預設麥克風**，不是電腦播放的聲音。這點要跟擷取層一起修。

編碼器（`encoder.rs`）只吃 BGRA，自己用 swscale 轉成 NV12／YUV420P，再走硬體鏈（NVENC、AMF、QSV、Media Foundation）或軟體 x264。

## 2. 目標

1. 一個 trait，三個平台各一個實作，App 和 publisher 不用知道是哪個系統。
2. 第一版維持 CPU BGRA 路徑，編碼器一行不用改；之後再開 GPU 零複製。
3. 把「要不要授權、使用者選了什麼」這種各系統差很多的流程收進同一個介面。
4. 聲音擷取一起抽象，三個平台都錄「電腦正在播放的聲音」。

## 3. 介面草案

```rust
/// 跨平台的來源識別。各後端自己決定 id 的內容，外面只拿來比對與還原。
pub struct SourceId(pub String);

pub enum SourceClass { Monitor, Window, TestPattern }

pub struct SourceInfo {
    pub id: SourceId,
    pub class: SourceClass,
    pub label: String,        // 「螢幕 1（2560×1440）」、「Chrome — YouTube」
    pub app: Option<String>,  // 視窗所屬程式，用來分組（對應 UI 重設計的分類）
    pub size: (u32, u32),
    pub refresh_hz: u32,
    pub thumbnail: Option<VideoFrame>, // 選擇畫面用的小圖，後端做得到才給
}

pub enum Picker {
    /// 程式可以自己列出來源（Windows、macOS、Linux X11）
    Enumerate,
    /// 只能由系統對話框讓使用者挑（Linux Wayland 的 portal、macOS 的系統挑選器）
    SystemDialog,
}

pub struct CaptureOptions { pub cursor: bool, pub max_fps: u32, pub audio: bool }

pub enum CaptureEvent {
    Frame(VideoFrame),          // 第一版：CPU BGRA
    Resized { width: u32, height: u32 },
    Ended,                      // 視窗關掉、螢幕拔掉、使用者在系統列按停止
    PermissionLost,             // 授權被收回
}

pub trait CaptureBackend: Send + Sync {
    fn name(&self) -> &'static str;        // "wgc" / "screencapturekit" / "portal-pipewire" / "x11"
    fn picker(&self) -> Picker;
    fn permission(&self) -> Permission;     // Granted / NotDetermined / Denied
    fn request_permission(&self) -> anyhow::Result<Permission>;
    fn list(&self) -> anyhow::Result<Vec<SourceInfo>>;
    /// Picker::SystemDialog 時 id 可以是 None，由系統對話框決定
    fn start(&self, id: Option<&SourceId>, opts: CaptureOptions, tx: Sender<CaptureEvent>)
        -> anyhow::Result<CaptureSession>;
}

pub fn backend() -> Box<dyn CaptureBackend>;   // 依系統（Linux 再依 Wayland／X11）選
```

- `CaptureSession` 沿用現在 `CaptureHandle` 的做法（drop 就停），另外可回報實際選到的來源，讓 UI 顯示「正在投：…」。
- 測試彩條變成一個獨立後端，任何系統都能用，單元測試與 CI 繼續靠它。
- 現在的 `SourceKind::Window { hwnd, pid }` 搬進 Windows 後端內部，`SourceId` 存成字串（例如 `win:hwnd=…`、`mon:2`）。

## 4. 三個後端

### 4.1 Windows（已搬家；其後又補了 DXGI 與零拷貝）

- 程式碼在 `capture/windows.rs`。整個螢幕優先 DXGI Desktop Duplication，失敗退回 Windows.Graphics.Capture；視窗用 WGC。
- 不用授權；Windows 11 可關掉黃色擷取框（`DrawBorderSettings`）。
- 聲音：整機 WASAPI loopback；投單一視窗且系統夠新時改 Process Loopback。
- D3D11 材質在硬體編碼可用、游標走 overlay 或關閉時，可留在 GPU 上轉 NV12 再編碼（零拷貝已做，不是「之後」）。

### 4.2 macOS：ScreenCaptureKit

- 需要 macOS 12.3 以上；同時錄聲音需要 macOS 13 以上。
- Rust 端用社群的 `screencapturekit` crate（MIT／Apache 授權）包 `SCShareableContent`、`SCStream`。
- 來源：`SCShareableContent` 可列出螢幕、視窗、程式，所以 `Picker::Enumerate`；macOS 14 起也可以用系統挑選器（`SCContentSharingPicker`），之後可選。
- 畫面格式：要求 `kCVPixelFormatType_32BGRA`，第一版從 `CVPixelBuffer` 複製成 `VideoFrame`。之後改要 NV12，直接交給 VideoToolbox 硬體編碼（FFmpeg 的 `h264_videotoolbox`／`hevc_videotoolbox`）。
- 聲音：`SCStream` 同時給系統聲音，可以排除自己這個程式的聲音，避免回授。
- 授權：「螢幕與系統錄音」。第一次要求時系統會跳出提示，使用者要到「系統設定 → 隱私權與安全性」打開，通常要重開程式才生效。授權會跟著程式簽章走，所以**沒有正式簽章時每次重編都可能要重新授權**，這要寫進 macOS 的打包規劃。
- 打包：`Info.plist` 要有用途說明；簽章與公證另見 `PACKAGING.md`。

### 4.3 Linux：xdg-desktop-portal ＋ PipeWire

- Wayland 上程式不能自己截螢幕，一定要走 portal 的 ScreenCast 介面，所以是 `Picker::SystemDialog`：按「投影」後系統（GNOME、KDE 等）跳出對話框讓使用者挑螢幕或視窗。
- Rust 端：`ashpd` crate 呼叫 portal，拿到 PipeWire 節點後用 `pipewire` crate 收畫面（兩者都是 MIT 授權）。
- 畫面格式：要求 BGRx／BGRA 的記憶體緩衝。部分桌面只給 DMA-BUF，第一版先要求記憶體緩衝，不行再做 DMA-BUF 映射；之後 DMA-BUF 可以直接交給 VA-API 編碼。
- 記住選擇：portal 的 `persist_mode` 會給一個還原 token，存進設定，下次投同一個來源不用再挑。
- 游標：portal 可選「把游標畫進畫面」或「另外給游標位置」；第一版選畫進畫面。
- 聲音：從 PipeWire 錄預設輸出裝置的 monitor（現在的程式錄到麥克風，要改）。
- X11 退路：還在用 X11 的桌面改用 X11 擷取（XShm），可以自己列出螢幕與視窗。可以考慮直接用 `xcap` crate（Apache 授權）。
- 授權：portal 對話框就是授權，不用另外設定。沒有裝 portal 的極簡桌面（部分視窗管理器）會失敗，要給清楚的錯誤訊息。

## 5. 怎麼接進現有編碼器

```
CaptureBackend ──VideoFrame(BGRA)──> publisher ──> VideoEncoder（swscale → NV12 → 硬體或 x264）
```

- 第一版：所有後端都輸出 BGRA `VideoFrame`，`publisher.rs` 與 `encoder.rs` 不用改，只把 `capture::start(...)` 換成 `backend().start(...)`。
- 視窗大小會變：收到 `Resized` 時重建編碼器的 scaler（現在是開始時固定大小）。
- 保留現在的丟幀策略：編碼器忙時直接丟這張，不排隊增加延遲。
- 編碼器鏈各平台補上：macOS 加 VideoToolbox；Linux 加 VA-API（NVIDIA 用 NVENC）。這兩條跟擷取層無關，但同一階段做才測得到。
- 第二版（零複製）：`CaptureEvent::Frame` 改成可以帶 GPU 材質（D3D11 texture／CVPixelBuffer／DMA-BUF），編碼器有對應的硬體上下文時直接吃，沒有就退回 CPU 複製。

## 6. 跟〈延伸桌面〉規劃的關係

- 那份規劃的第一步不碰擷取層：macOS 先用 AirPlay（包含延伸桌面），Linux 先用瀏覽器 WebRTC 投出去（網頁規劃 §11）。
- 擷取層是那份規劃第三步「原生 macOS／Linux 投影端」的地基。順序建議：
  1. **現在就可以做（不影響使用者）**：把 Windows 實作搬進 trait、測試彩條變後端、修 Linux／macOS 聲音錄到麥克風的問題。0.5–1 天。
  2. **原生投影端決定要做時**：先做 Linux（portal＋PipeWire，你若主要用 Linux 筆電，收益最大），再做 macOS（ScreenCaptureKit，會卡在簽章與授權）。
- Windows 延伸桌面 B（虛擬顯示器驅動）也走同一個 trait：虛擬螢幕建好後只是多一個 `Monitor` 來源，不用新程式碼。

## 7. 工作量（粗估）

| 項目 | 估計 |
|---|---|
| trait 與 Windows 搬家、測試彩條後端、單元測試 | 0.5–1 天 |
| 聲音擷取抽象＋修非 Windows 錄到麥克風 | 1 天（macOS／Linux 實際後端各自算在下面） |
| Linux portal＋PipeWire（含還原 token、X11 退路、系統聲音） | 4–6 天 |
| macOS ScreenCaptureKit（含授權引導、系統聲音） | 4–6 天 |
| 編碼器鏈補 VideoToolbox／VA-API | 各 1–2 天 |
| GPU 零複製（每個平台） | 各 3–5 天，之後再評估 |

〈延伸桌面〉§7 裡「原生 macOS 或 Linux 投影端每個平台 2–3 週」包含上面的擷取、編碼、權限與打包。

## 8. 待決定

- 第一步（trait 搬家＋修聲音）已在 #22 做完。Linux 已同時接 Wayland portal 與 X11 退路。
- macOS 擷取已接上；沒有正式簽章時，每次重編仍可能要重新給「螢幕與系統錄音」權限，實機測試會比較煩。
- Wayland 記住選擇、DMA-BUF 映射、X11 Composite 視窗擷取，以及 macOS／Linux 硬體編碼鏈已補上。下一步是 GPU 零拷貝與實機投影。
