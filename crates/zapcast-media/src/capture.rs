//! Screen and window capture. On Windows this uses Windows.Graphics.Capture for both
//! monitors and windows (frames are copied to CPU memory for the encoder; the zero-copy
//! GPU path is future work). Every OS also offers a moving test pattern for checks
//! without a desktop.
use crate::VideoFrame;
use crossbeam_channel::Sender;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SourceKind {
    Monitor { index: usize },
    Window { hwnd: isize, pid: u32 },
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
    pub max_fps: u32,
}

#[derive(Debug)]
pub enum CaptureEvent {
    Frame(VideoFrame),
    /// The window was closed or the capture item went away (§12.4).
    Ended,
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

pub fn list_sources() -> Vec<SourceInfo> {
    let mut v = platform::list();
    v.push(SourceInfo { kind: SourceKind::TestPattern, label: "測試畫面（彩條）".into(), refresh_hz: 60 });
    v
}

pub fn start(kind: &SourceKind, opts: CaptureOptions, tx: Sender<CaptureEvent>) -> anyhow::Result<CaptureHandle> {
    let stop = Arc::new(AtomicBool::new(false));
    match kind {
        SourceKind::TestPattern => test_pattern(1280, 720, opts.max_fps.clamp(1, 120), tx, stop.clone()),
        other => platform::start(other, opts, tx, stop.clone())?,
    }
    Ok(CaptureHandle { stop })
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
                if tx.try_send(CaptureEvent::Frame(f)).is_err() && tx.is_empty() {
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

#[cfg(windows)]
mod platform {
    use super::*;
    use windows_capture::capture::{Context, GraphicsCaptureApiHandler};
    use windows_capture::frame::Frame;
    use windows_capture::graphics_capture_api::InternalCaptureControl;
    use windows_capture::monitor::Monitor;
    use windows_capture::settings::{ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings, MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings};
    use windows_capture::window::Window;

    pub fn list() -> Vec<SourceInfo> {
        let mut v = Vec::new();
        if let Ok(ms) = Monitor::enumerate() {
            for (i, m) in ms.iter().enumerate() {
                let (w, h) = (m.width().unwrap_or(0), m.height().unwrap_or(0));
                let hz = m.refresh_rate().unwrap_or(60);
                v.push(SourceInfo { kind: SourceKind::Monitor { index: i }, label: format!("螢幕 {}（{}x{} {}Hz）", i + 1, w, h, hz), refresh_hz: hz });
            }
        }
        if let Ok(ws) = Window::enumerate() {
            let me = std::process::id();
            for w in ws {
                let title = w.title().unwrap_or_default();
                let pid = w.process_id().unwrap_or(0);
                if title.trim().is_empty() || pid == me || !w.is_valid() {
                    continue;
                }
                let proc_name = w.process_name().unwrap_or_default();
                v.push(SourceInfo { kind: SourceKind::Window { hwnd: w.as_raw_hwnd() as isize, pid }, label: format!("視窗：{title}（{proc_name}）"), refresh_hz: 60 });
            }
        }
        v
    }

    struct Handler {
        tx: Sender<CaptureEvent>,
        stop: Arc<AtomicBool>,
    }

    impl GraphicsCaptureApiHandler for Handler {
        type Flags = (Sender<CaptureEvent>, Arc<AtomicBool>);
        type Error = Box<dyn std::error::Error + Send + Sync>;

        fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
            Ok(Handler { tx: ctx.flags.0, stop: ctx.flags.1 })
        }

        fn on_frame_arrived(&mut self, frame: &mut Frame, control: InternalCaptureControl) -> Result<(), Self::Error> {
            if self.stop.load(Ordering::Relaxed) {
                control.stop();
                return Ok(());
            }
            if self.tx.is_full() {
                return Ok(()); // encoder busy: skip this frame rather than queue latency
            }
            let pts = zapcast_core::now_us();
            let (w, h) = (frame.width(), frame.height());
            let mut buf = frame.buffer()?;
            let data = buf.as_nopadding_buffer()?.to_vec();
            let _ = self.tx.try_send(CaptureEvent::Frame(VideoFrame { width: w, height: h, stride: w as usize * 4, data, pts_us: pts }));
            Ok(())
        }

        fn on_closed(&mut self) -> Result<(), Self::Error> {
            let _ = self.tx.send(CaptureEvent::Ended);
            Ok(())
        }
    }

    pub fn start(kind: &SourceKind, opts: CaptureOptions, tx: Sender<CaptureEvent>, stop: Arc<AtomicBool>) -> anyhow::Result<()> {
        let cursor = if opts.cursor { CursorCaptureSettings::WithCursor } else { CursorCaptureSettings::WithoutCursor };
        let interval = MinimumUpdateIntervalSettings::Custom(Duration::from_micros(1_000_000 / opts.max_fps.clamp(1, 240) as u64));
        let flags = (tx, stop);
        match kind {
            SourceKind::Monitor { index } => {
                let m = Monitor::from_index(index + 1).or_else(|_| Monitor::primary()).map_err(|e| anyhow::anyhow!("{e}"))?;
                let s = Settings::new(m, cursor, DrawBorderSettings::Default, SecondaryWindowSettings::Default, interval, DirtyRegionSettings::Default, ColorFormat::Bgra8, flags);
                Handler::start_free_threaded(s).map_err(|e| anyhow::anyhow!("capture start failed: {e}"))?;
            }
            SourceKind::Window { hwnd, .. } => {
                let w = Window::from_raw_hwnd(*hwnd as *mut std::ffi::c_void);
                anyhow::ensure!(w.is_valid(), "window is gone");
                let s = Settings::new(w, cursor, DrawBorderSettings::Default, SecondaryWindowSettings::Default, interval, DirtyRegionSettings::Default, ColorFormat::Bgra8, flags);
                Handler::start_free_threaded(s).map_err(|e| anyhow::anyhow!("capture start failed: {e}"))?;
            }
            SourceKind::TestPattern => unreachable!(),
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;
    pub fn list() -> Vec<SourceInfo> {
        Vec::new()
    }
    pub fn start(_: &SourceKind, _: CaptureOptions, _: Sender<CaptureEvent>, _: Arc<AtomicBool>) -> anyhow::Result<()> {
        anyhow::bail!("screen capture is only implemented on Windows in this version")
    }
}
