//! macOS 12.3+: ScreenCaptureKit for screens and windows. Frames arrive as BGRA
//! `CVPixelBuffer`s and are copied to CPU memory for the encoder.
//!
//! macOS asks the user once for "Screen & System Audio Recording" access. Until it is
//! granted the source list holds one placeholder screen, and starting it opens the
//! permission prompt and returns [`MACOS_PERMISSION_HINT`].
use super::*;
use screencapturekit::cv::CVPixelBufferLockFlags;
use screencapturekit::prelude::*;
use std::sync::Mutex;

/// Shown when screen recording access is missing.
pub(crate) const MACOS_PERMISSION_HINT: &str = "ZapCast 需要「螢幕與系統錄音」權限：請到 系統設定 → 隱私權與安全性 → 螢幕與系統錄音 打開 ZapCast，然後重新開啟 ZapCast。";

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayPixelsWide(display: u32) -> usize;
    fn CGDisplayCopyDisplayMode(display: u32) -> *mut std::ffi::c_void;
    fn CGDisplayModeGetPixelWidth(mode: *mut std::ffi::c_void) -> usize;
    fn CGDisplayModeRelease(mode: *mut std::ffi::c_void);
}

/// Pixels per point on a display (2 on Retina), from its current display mode.
fn pixel_scale(display: u32) -> f64 {
    unsafe {
        let points = CGDisplayPixelsWide(display);
        let mode = CGDisplayCopyDisplayMode(display);
        if mode.is_null() || points == 0 {
            return 1.0;
        }
        let pixels = CGDisplayModeGetPixelWidth(mode);
        CGDisplayModeRelease(mode);
        (pixels as f64 / points as f64).max(1.0)
    }
}

/// Whether ZapCast may record the screen. With `ask`, macOS shows its prompt the
/// first time (later it only answers; the user changes it in System Settings).
pub(crate) fn screen_access(ask: bool) -> bool {
    unsafe { CGPreflightScreenCaptureAccess() || (ask && CGRequestScreenCaptureAccess()) }
}

pub struct ScreenCaptureKit;

fn err(e: impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("{e}")
}

impl CaptureBackend for ScreenCaptureKit {
    fn name(&self) -> &'static str {
        "screencapturekit"
    }

    fn picker(&self) -> Picker {
        Picker::Enumerate
    }

    fn list(&self) -> Vec<SourceInfo> {
        // Listing without access would trigger the prompt; show one screen and ask on start.
        if !screen_access(false) {
            return vec![SourceInfo { kind: SourceKind::Monitor { index: 0 }, label: "螢幕 1（需要螢幕錄製權限）".into(), refresh_hz: 60 }];
        }
        let Ok(content) = SCShareableContent::get() else { return Vec::new() };
        let mut v = Vec::new();
        for (i, d) in content.displays().iter().enumerate() {
            v.push(SourceInfo { kind: SourceKind::Monitor { index: i }, label: format!("螢幕 {}（{}x{}）", i + 1, d.width(), d.height()), refresh_hz: 60 });
        }
        let me = std::process::id() as i32;
        for w in content.windows() {
            let app = w.owning_application();
            let pid = app.as_ref().map(|a| a.process_id()).unwrap_or(0);
            let title = w.title().unwrap_or_default();
            // Layer 0 is ordinary app windows; skip menus, the Dock and our own windows.
            if pid == me || w.window_layer() != 0 || !w.is_on_screen() || title.trim().is_empty() {
                continue;
            }
            let app_name = app.map(|a| a.application_name()).unwrap_or_default();
            v.push(SourceInfo { kind: SourceKind::Window { id: w.window_id() as u64, pid: pid.max(0) as u32 }, label: format!("視窗：{title}（{app_name}）"), refresh_hz: 60 });
        }
        v
    }

    fn start(&self, kind: &SourceKind, opts: CaptureOptions, tx: Sender<CaptureEvent>, stop: Arc<AtomicBool>) -> anyhow::Result<()> {
        anyhow::ensure!(screen_access(true), "{MACOS_PERMISSION_HINT}");
        let content = SCShareableContent::get().map_err(err)?;
        // Capture at the source's real pixel size (Retina screens are 2x their points).
        let (filter, w, h) = match kind {
            SourceKind::Monitor { index } => {
                let displays = content.displays();
                let d = displays.get(*index).or(displays.first()).ok_or_else(|| anyhow::anyhow!("找不到螢幕"))?;
                let scale = pixel_scale(d.display_id());
                let f = SCContentFilter::create().with_display(d).with_excluding_windows(&[]).build().map_err(err)?;
                (f, d.width() as f64 * scale, d.height() as f64 * scale)
            }
            SourceKind::Window { id, .. } => {
                let win = content.windows().into_iter().find(|w| w.window_id() as u64 == *id).ok_or_else(|| anyhow::anyhow!("window is gone"))?;
                let scale = pixel_scale(unsafe { CGMainDisplayID() });
                let size = win.frame().size;
                let f = SCContentFilter::create().with_window(&win).build().map_err(err)?;
                (f, size.width * scale, size.height * scale)
            }
            SourceKind::SystemPicker => anyhow::bail!("macOS lists its sources; there is no system picker"),
            SourceKind::TestPattern => unreachable!(),
        };
        let (w, h) = (w.round().max(2.0) as u32, h.round().max(2.0) as u32);
        let fps = opts.max_fps.clamp(1, 120);
        let config = SCStreamConfiguration::new()
            .with_width(w & !1)
            .with_height(h & !1)
            .with_pixel_format(PixelFormat::BGRA)
            .with_shows_cursor(opts.cursor)
            .with_minimum_frame_interval(&CMTime::new(1, fps as i32))
            .with_queue_depth(4);
        let ended = tx.clone();
        let mut stream = SCStream::new_with_delegate(
            &filter,
            &config,
            ErrorHandler::new(move |e| {
                log::warn!("screencapturekit: {e}");
                let _ = ended.try_send(CaptureEvent::Ended);
            }),
        )
        .map_err(err)?;
        let out = Frames { tx, stop: stop.clone(), gone: Mutex::new(false) };
        stream.add_output_handler(out, SCStreamOutputType::Screen).map_err(err)?;
        stream.start_capture().map_err(|e| anyhow::anyhow!("螢幕擷取失敗：{e}"))?;
        // ScreenCaptureKit calls back on its own queue; this thread only keeps the stream
        // alive until ZapCast stops it.
        std::thread::Builder::new().name("sck-capture".into()).spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = stream.stop_capture();
        })?;
        Ok(())
    }
}

struct Frames {
    tx: Sender<CaptureEvent>,
    stop: Arc<AtomicBool>,
    /// Set once the receiver is gone.
    gone: Mutex<bool>,
}

impl SCStreamOutputTrait for Frames {
    fn did_output_sample_buffer(&self, sample: CMSampleBuffer, of_type: SCStreamOutputType) {
        if !matches!(of_type, SCStreamOutputType::Screen) || self.stop.load(Ordering::Relaxed) {
            return;
        }
        // Idle frames (nothing changed on screen) carry no picture.
        let Some(pb) = sample.pixel_buffer() else { return };
        let Ok(guard) = pb.lock(CVPixelBufferLockFlags::READ_ONLY) else { return };
        let (w, h, stride) = (guard.width(), guard.height(), guard.bytes_per_row());
        let Some(src) = (unsafe { guard.as_slice() }) else { return };
        if w == 0 || h == 0 || src.len() < stride * (h - 1) + w * 4 {
            return;
        }
        let mut data = Vec::with_capacity(w * h * 4);
        for row in 0..h {
            data.extend_from_slice(&src[row * stride..row * stride + w * 4]);
        }
        drop(guard);
        let mut gone = self.gone.lock().unwrap();
        if *gone {
            return;
        }
        let f = VideoFrame { width: w as u32, height: h as u32, stride: w * 4, data, pts_us: zapcast_core::now_us() };
        if !offer(&self.tx, f) {
            *gone = true;
            self.stop.store(true, Ordering::Relaxed);
        }
    }
}
