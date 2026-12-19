//! Windows: Windows.Graphics.Capture for monitors and windows. When `gpu_frames`
//! is set, frames stay on the GPU as D3D11 textures; otherwise they are copied to
//! CPU memory. A later DXGI Desktop Duplication backend can reuse
//! [`crate::d3d11::gpu_frame_from_texture`] for the same zero-copy path.
//! No permission needed.
use super::*;
use windows_capture::capture::{Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings, MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings};
use windows_capture::window::Window;

pub struct Wgc;

impl CaptureBackend for Wgc {
    fn name(&self) -> &'static str {
        "wgc"
    }

    fn picker(&self) -> Picker {
        Picker::Enumerate
    }

    fn list(&self) -> Vec<SourceInfo> {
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
                v.push(SourceInfo { kind: SourceKind::Window { id: w.as_raw_hwnd() as usize as u64, pid }, label: format!("視窗：{title}（{proc_name}）"), refresh_hz: 60 });
            }
        }
        v
    }

    fn start(&self, kind: &SourceKind, opts: CaptureOptions, tx: Sender<CaptureEvent>, stop: Arc<AtomicBool>) -> anyhow::Result<()> {
        let cursor = if opts.cursor { CursorCaptureSettings::WithCursor } else { CursorCaptureSettings::WithoutCursor };
        let interval = MinimumUpdateIntervalSettings::Custom(Duration::from_micros(1_000_000 / opts.max_fps.clamp(1, 240) as u64));
        let flags = (tx, stop, opts.gpu_frames);
        match kind {
            SourceKind::Monitor { index } => {
                let m = Monitor::from_index(index + 1).or_else(|_| Monitor::primary()).map_err(|e| anyhow::anyhow!("{e}"))?;
                let s = Settings::new(m, cursor, DrawBorderSettings::Default, SecondaryWindowSettings::Default, interval, DirtyRegionSettings::Default, ColorFormat::Bgra8, flags);
                Handler::start_free_threaded(s).map_err(|e| anyhow::anyhow!("capture start failed: {e}"))?;
            }
            SourceKind::Window { id, .. } => {
                let w = Window::from_raw_hwnd(*id as usize as *mut std::ffi::c_void);
                anyhow::ensure!(w.is_valid(), "window is gone");
                let s = Settings::new(w, cursor, DrawBorderSettings::Default, SecondaryWindowSettings::Default, interval, DirtyRegionSettings::Default, ColorFormat::Bgra8, flags);
                Handler::start_free_threaded(s).map_err(|e| anyhow::anyhow!("capture start failed: {e}"))?;
            }
            SourceKind::SystemPicker => anyhow::bail!("Windows lists its sources; there is no system picker"),
            SourceKind::TestPattern => unreachable!(),
        }
        Ok(())
    }
}

struct Handler {
    tx: Sender<CaptureEvent>,
    stop: Arc<AtomicBool>,
    gpu_frames: bool,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = (Sender<CaptureEvent>, Arc<AtomicBool>, bool);
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Handler { tx: ctx.flags.0, stop: ctx.flags.1, gpu_frames: ctx.flags.2 })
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
        if self.gpu_frames {
            let src = unsafe { frame.as_raw_texture() };
            match crate::d3d11::gpu_frame_from_texture(src, frame.width(), frame.height(), pts) {
                Ok(gpu) => {
                    let _ = self.tx.try_send(CaptureEvent::Frame(CapturedFrame::Gpu(gpu)));
                    return Ok(());
                }
                Err(e) => log::warn!("capture: GPU texture copy failed, falling back to CPU: {e}"),
            }
        }
        let (w, h) = (frame.width(), frame.height());
        let mut buf = frame.buffer()?;
        let data = buf.as_nopadding_buffer()?.to_vec();
        let _ = self.tx.try_send(CaptureEvent::Frame(CapturedFrame::Cpu(VideoFrame { width: w, height: h, stride: w as usize * 4, data, pts_us: pts })));
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        let _ = self.tx.send(CaptureEvent::Ended);
        Ok(())
    }
}
