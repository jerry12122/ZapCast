//! Screen and window capture behind one backend trait.
//!
//! | OS | Backend | Picker |
//! |---|---|---|
//! | Windows 10 1903+ | DXGI Desktop Duplication for monitors, WGC fallback and windows (`windows.rs`) | ZapCast lists screens and windows |
//! | macOS 12.3+ | ScreenCaptureKit (`macos.rs`) | ZapCast lists screens and windows |
//! | Linux, Wayland | xdg-desktop-portal ScreenCast + PipeWire (`linux/portal.rs`) | the desktop's own dialog |
//! | Linux, X11 | MIT-SHM `GetImage`; windows prefer Composite pixmaps (`linux/x11.rs`) | ZapCast lists screens and windows |
//!
//! Backends hand [`CapturedFrame`]s to the encoder. Non-Windows platforms always
//! deliver CPU BGRA frames. On Windows, `gpu_frames` asks DXGI and WGC to keep
//! D3D11 textures when a hardware encoder can use them. Cursor overlay events
//! travel beside those frames.
//! Every OS also offers a moving test pattern for checks without a desktop.
use crate::{CapturedFrame, VideoFrame};
use crossbeam_channel::Sender;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use zapcast_core::cursor::CursorUpdate;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::{screen_access as macos_screen_access, MACOS_PERMISSION_HINT};
#[cfg(windows)]
mod windows;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SourceKind {
    /// A whole screen, by its position in the backend's list.
    Monitor { index: usize },
    /// One window. `id` is the backend's own window handle (HWND on Windows,
    /// CGWindowID on macOS, the X11 window id on Linux).
    Window { id: u64, pid: u32 },
    /// The OS shows its own dialog and the user picks a screen or window there
    /// (Wayland: the portal). ZapCast can't list sources itself.
    SystemPicker,
    TestPattern,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceInfo {
    pub kind: SourceKind,
    pub label: String,
    pub refresh_hz: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct CaptureOptions {
    pub cursor: bool,
    /// When true, DXGI monitor capture leaves the pointer out of the frame and
    /// emits [`CaptureEvent::Cursor`] instead. Other backends still bake the cursor.
    pub cursor_overlay: bool,
    pub max_fps: u32,
    /// Request GPU frames when possible. Non-Windows backends ignore this and
    /// always deliver CPU frames. TestPattern always delivers CPU frames.
    pub gpu_frames: bool,
}

#[derive(Debug)]
pub enum CaptureEvent {
    Frame(CapturedFrame),
    /// Pointer position and shape for the overlay channel. Only DXGI emits this.
    Cursor(CursorUpdate),
    /// The window was closed, the screen went away, or the user stopped the
    /// share from the OS (§12.4).
    Ended,
}

/// How the user chooses what to cast on this system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picker {
    /// ZapCast lists screens and windows itself.
    Enumerate,
    /// Only the OS dialog can choose (Wayland portal).
    SystemDialog,
}

/// One capture implementation. Backends push frames into `tx` from their own
/// threads until `stop` is set or the receiver is gone.
pub trait CaptureBackend: Send + Sync {
    /// Short id for logs: "wgc", "screencapturekit", "portal-pipewire", "x11-shm", "none".
    fn name(&self) -> &'static str;
    fn picker(&self) -> Picker;
    fn list(&self) -> Vec<SourceInfo>;
    /// Start capturing. May block while the OS asks the user (permission prompt,
    /// portal dialog); returns an error if the user cancels or access is denied.
    fn start(&self, kind: &SourceKind, opts: CaptureOptions, tx: Sender<CaptureEvent>, stop: Arc<AtomicBool>) -> anyhow::Result<()>;
}

pub struct CaptureHandle {
    stop: Arc<AtomicBool>,
}

impl CaptureHandle {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The capture backend for this computer.
pub fn backend() -> &'static dyn CaptureBackend {
    #[cfg(windows)]
    {
        &windows::Wgc
    }
    #[cfg(target_os = "macos")]
    {
        &macos::ScreenCaptureKit
    }
    #[cfg(target_os = "linux")]
    {
        linux::backend()
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        &Unsupported
    }
}

pub fn list_sources() -> Vec<SourceInfo> {
    let mut v = backend().list();
    v.push(SourceInfo { kind: SourceKind::TestPattern, label: "測試畫面（彩條）".into(), refresh_hz: 60 });
    v
}

pub fn start(kind: &SourceKind, opts: CaptureOptions, tx: Sender<CaptureEvent>) -> anyhow::Result<CaptureHandle> {
    let stop = Arc::new(AtomicBool::new(false));
    match kind {
        SourceKind::TestPattern => test_pattern(1280, 720, opts.max_fps.clamp(1, 120), tx, stop.clone()),
        other => backend().start(other, opts, tx, stop.clone())?,
    }
    Ok(CaptureHandle { stop })
}

/// Backend for systems without screen capture.
#[allow(dead_code)]
pub(crate) struct Unsupported;

impl CaptureBackend for Unsupported {
    fn name(&self) -> &'static str {
        "none"
    }
    fn picker(&self) -> Picker {
        Picker::Enumerate
    }
    fn list(&self) -> Vec<SourceInfo> {
        Vec::new()
    }
    fn start(&self, _: &SourceKind, _: CaptureOptions, _: Sender<CaptureEvent>, _: Arc<AtomicBool>) -> anyhow::Result<()> {
        anyhow::bail!("screen capture is not available on this system")
    }
}

/// Fill a BGRA buffer with color bars and a moving square; frame `n` decides the position.
pub fn draw_pattern(w: u32, h: u32, n: u64, out: &mut [u8]) {
    const BARS: [[u8; 3]; 7] = [[255, 255, 255], [0, 255, 255], [255, 255, 0], [0, 255, 0], [255, 0, 255], [0, 0, 255], [255, 0, 0]];
    let (w, h) = (w as usize, h as usize);
    let sq = h / 6;
    let sx = (n as usize * 8) % (w - sq).max(1);
    let sy = h / 2 - sq / 2;
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            let c = if x >= sx && x < sx + sq && y >= sy && y < sy + sq { [0, 0, 0] } else { BARS[x * 7 / w] };
            out[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
}

/// Copy rows of `bytes_per_pixel`-wide pixels into a tight BGRA buffer.
/// `rgb_order` swaps R and B (RGBx/RGBA sources); alpha is forced to 255.
#[allow(dead_code)]
pub(crate) fn to_bgra(src: &[u8], width: usize, height: usize, src_stride: usize, rgb_order: bool) -> Option<Vec<u8>> {
    let row = width * 4;
    if width == 0 || height == 0 || src_stride < row || src.len() < src_stride * (height - 1) + row {
        return None;
    }
    let mut out = vec![0u8; row * height];
    for y in 0..height {
        let s = &src[y * src_stride..y * src_stride + row];
        let d = &mut out[y * row..(y + 1) * row];
        if rgb_order {
            for (dp, sp) in d.chunks_exact_mut(4).zip(s.chunks_exact(4)) {
                dp.copy_from_slice(&[sp[2], sp[1], sp[0], 255]);
            }
        } else {
            d.copy_from_slice(s);
            d.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
        }
    }
    Some(out)
}

/// Send a frame unless the encoder is still busy with earlier ones: dropping keeps
/// latency low (same rule as the Windows backend). Returns false once the receiver is gone.
#[allow(dead_code)]
pub(crate) fn offer(tx: &Sender<CaptureEvent>, f: VideoFrame) -> bool {
    match tx.try_send(CaptureEvent::Frame(CapturedFrame::Cpu(f))) {
        Ok(()) | Err(crossbeam_channel::TrySendError::Full(_)) => true,
        Err(crossbeam_channel::TrySendError::Disconnected(_)) => false,
    }
}

fn test_pattern(w: u32, h: u32, fps: u32, tx: Sender<CaptureEvent>, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("test-pattern".into())
        .spawn(move || {
            let period = Duration::from_micros(1_000_000 / fps as u64);
            let mut next = std::time::Instant::now();
            let mut n = 0u64;
            while !stop.load(Ordering::Relaxed) {
                let mut data = vec![0u8; (w * h * 4) as usize];
                draw_pattern(w, h, n, &mut data);
                let f = VideoFrame { width: w, height: h, stride: w as usize * 4, data, pts_us: zapcast_core::now_us() };
                if tx.try_send(CaptureEvent::Frame(CapturedFrame::Cpu(f))).is_err() && tx.is_empty() {
                    break; // receiver gone
                }
                n += 1;
                next += period;
                if let Some(d) = next.checked_duration_since(std::time::Instant::now()) {
                    std::thread::sleep(d);
                }
            }
        })
        .expect("spawn test pattern");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_bgra_drops_padding_and_swaps_rgb() {
        // 2x2, stride 12 (4 bytes padding per row), RGBx.
        let src = [1, 2, 3, 0, 4, 5, 6, 0, 9, 9, 9, 9, 7, 8, 9, 0, 10, 11, 12, 0, 9, 9, 9, 9];
        let out = to_bgra(&src, 2, 2, 12, true).unwrap();
        assert_eq!(out, [3, 2, 1, 255, 6, 5, 4, 255, 9, 8, 7, 255, 12, 11, 10, 255]);
        let out = to_bgra(&src, 2, 2, 12, false).unwrap();
        assert_eq!(out, [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]);
        assert!(to_bgra(&src[..15], 2, 2, 12, false).is_none(), "short buffer");
    }

    #[test]
    fn test_pattern_is_always_listed_and_starts() {
        assert!(list_sources().iter().any(|s| s.kind == SourceKind::TestPattern));
        let (tx, rx) = crossbeam_channel::bounded(2);
        let h = start(&SourceKind::TestPattern, CaptureOptions { cursor: false, cursor_overlay: false, max_fps: 30, gpu_frames: false }, tx).unwrap();
        match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
            CaptureEvent::Frame(f) => {
                let f = f.to_cpu().unwrap();
                assert_eq!((f.width, f.height, f.data.len()), (1280, 720, 1280 * 720 * 4));
            }
            CaptureEvent::Cursor(_) => panic!("cursor"),
            CaptureEvent::Ended => panic!("ended"),
        }
        drop(h);
    }

    #[test]
    fn backend_has_a_name() {
        assert!(!backend().name().is_empty());
    }
}
