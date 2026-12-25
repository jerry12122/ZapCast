//! Windows: DXGI Desktop Duplication for a whole monitor, with Windows.Graphics.Capture
//! as the fallback and for windows. When `gpu_frames` is set and the cursor is not
//! baked into the desktop image, frames stay on the GPU as D3D11 textures; otherwise
//! they are copied to CPU memory. Cursor overlay events travel beside those frames.
//! No permission needed.
use super::*;
use crate::cursor_shape::blend_cursor;
use crate::dxgi::{DxgiCapture, DxgiError};
use std::time::Instant;
use windows_capture::capture::{Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;
use zapcast_core::cursor::{CursorPosition, CursorUpdate};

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
                v.push(SourceInfo {
                    kind: SourceKind::Monitor { index: i },
                    label: format!("螢幕 {}（{}x{} {}Hz）", i + 1, w, h, hz),
                    refresh_hz: hz,
                });
            }
        }
        if let Ok(ws) = Window::enumerate() {
            let me = std::process::id();
            for w in ws {
                let title = w.title().unwrap_or_default();
                let pid = w.process_id().unwrap_or(0);
                if title.trim().is_empty() || pid == me || !w.is_valid() || is_cloaked(&w) {
                    continue;
                }
                let proc_name = w.process_name().unwrap_or_default();
                v.push(SourceInfo {
                    kind: SourceKind::Window {
                        id: w.as_raw_hwnd() as usize as u64,
                        pid,
                    },
                    label: format!("視窗：{title}（{proc_name}）"),
                    refresh_hz: 60,
                });
            }
        }
        v
    }

    fn start(
        &self,
        kind: &SourceKind,
        opts: CaptureOptions,
        tx: Sender<CaptureEvent>,
        stop: Arc<AtomicBool>,
    ) -> anyhow::Result<()> {
        match kind {
            SourceKind::Monitor { index } => {
                if start_dxgi(*index, opts, tx.clone(), stop.clone()).is_ok() {
                    return Ok(());
                }
                log::warn!("DXGI Desktop Duplication unavailable for monitor {index}; falling back to Windows.Graphics.Capture");
                if opts.cursor_overlay {
                    hide_overlay(&tx);
                }
                start_wgc(kind, bake_opts(opts), tx, stop)
            }
            SourceKind::Window { .. } => start_wgc(kind, bake_opts(opts), tx, stop),
            SourceKind::SystemPicker => {
                anyhow::bail!("Windows lists its sources; there is no system picker")
            }
            SourceKind::TestPattern => unreachable!(),
        }
    }
}

/// Suspended store apps and system pickers keep "visible" windows that Windows does not
/// draw. Casting one would only show a blank picture.
fn is_cloaked(w: &Window) -> bool {
    use ::windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    let mut cloaked = 0u32;
    let hwnd = ::windows::Win32::Foundation::HWND(w.as_raw_hwnd());
    unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4) }.is_ok() && cloaked != 0
}

/// WGC always bakes the cursor when the user asked to show it. Overlay is DXGI-only.
fn bake_opts(opts: CaptureOptions) -> CaptureOptions {
    CaptureOptions {
        cursor: opts.cursor || opts.cursor_overlay,
        cursor_overlay: false,
        max_fps: opts.max_fps,
        gpu_frames: opts.gpu_frames,
    }
}

fn hide_overlay(tx: &Sender<CaptureEvent>) {
    let _ = tx.try_send(CaptureEvent::Cursor(CursorUpdate {
        pts_us: zapcast_core::now_us(),
        position: CursorPosition {
            x: 0,
            y: 0,
            visible: false,
        },
        shape: None,
    }));
}

fn monitor_hmonitor(index: usize) -> anyhow::Result<usize> {
    // Same order as `list()`: `Monitor::enumerate()`, not DXGI adapter order.
    // Pass the handle as usize so the capture thread can take it (`HMONITOR` is not `Send`).
    let m = Monitor::from_index(index + 1)
        .or_else(|_| Monitor::primary())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(m.as_raw_hmonitor() as usize)
}

fn start_dxgi(
    index: usize,
    opts: CaptureOptions,
    tx: Sender<CaptureEvent>,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let hmonitor = monitor_hmonitor(index)?;
    // Duplicate on the capture thread and wait for the result so start() can fall back to WGC.
    let (ready_tx, ready_rx) = crossbeam_channel::bounded(1);
    std::thread::Builder::new()
        .name("dxgi-capture".into())
        .spawn(move || match DxgiCapture::new(hmonitor) {
            Ok(cap) => {
                let _ = ready_tx.send(Ok(()));
                dxgi_loop(index, cap, opts, tx, stop);
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e.to_string()));
            }
        })?;
    match ready_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => anyhow::bail!("{e}"),
        Err(_) => anyhow::bail!("DXGI Desktop Duplication did not start"),
    }
}

fn cursor_has_full_shape(update: &CursorUpdate) -> bool {
    update.shape.as_ref().is_some_and(|s| !s.is_reference())
}

/// Send a cursor update. A full bitmap that does not fit is kept in `pending`
/// so a later loop can retry; position-only updates may be dropped.
fn offer_cursor(
    tx: &Sender<CaptureEvent>,
    pending: &mut Option<CursorUpdate>,
    update: CursorUpdate,
) -> bool {
    if let Some(prev) = pending.take() {
        match tx.try_send(CaptureEvent::Cursor(prev)) {
            Ok(()) => {}
            Err(crossbeam_channel::TrySendError::Full(CaptureEvent::Cursor(u))) => {
                *pending = Some(u);
                if cursor_has_full_shape(&update) {
                    *pending = Some(update);
                }
                return true;
            }
            Err(crossbeam_channel::TrySendError::Full(_)) => {}
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => return false,
        }
    }
    match tx.try_send(CaptureEvent::Cursor(update)) {
        Ok(()) => true,
        Err(crossbeam_channel::TrySendError::Full(CaptureEvent::Cursor(u))) => {
            if cursor_has_full_shape(&u) {
                *pending = Some(u);
            }
            true
        }
        Err(crossbeam_channel::TrySendError::Full(_)) => true,
        Err(crossbeam_channel::TrySendError::Disconnected(_)) => false,
    }
}

fn offer_captured(tx: &Sender<CaptureEvent>, f: CapturedFrame) -> bool {
    match tx.try_send(CaptureEvent::Frame(f)) {
        Ok(()) | Err(crossbeam_channel::TrySendError::Full(_)) => true,
        Err(crossbeam_channel::TrySendError::Disconnected(_)) => false,
    }
}

/// When the next frame may be taken, so that a 170 Hz screen does not send 170 a second.
struct Pace {
    interval: Duration,
    due: Instant,
}

impl Pace {
    fn new(fps: u32, now: Instant) -> Self {
        Pace { interval: Duration::from_secs(1) / fps, due: now }
    }

    /// Call after each frame. One may follow early, so a screen no faster than the limit
    /// never waits, even when its frames are not quite even.
    fn took(&mut self, now: Instant) {
        self.due = (self.due + self.interval).max(now);
    }

    fn wait(&self, now: Instant) -> Duration {
        self.due.saturating_duration_since(now)
    }
}

fn dxgi_loop(
    index: usize,
    mut cap: DxgiCapture,
    opts: CaptureOptions,
    tx: Sender<CaptureEvent>,
    stop: Arc<AtomicBool>,
) {
    let fps = opts.max_fps.clamp(1, 240);
    let timeout_ms = (1000 / fps).max(1);
    let want_pointer = opts.cursor || opts.cursor_overlay;
    let overlay = opts.cursor_overlay && opts.cursor;
    // Baking the pointer needs CPU pixels. Overlay (or cursor off) can stay on the GPU.
    let bake = opts.cursor && !overlay;
    let want_gpu = opts.gpu_frames && !bake;
    if opts.gpu_frames && bake {
        log::info!("DXGI: baking the cursor into the frame; using the CPU capture path");
    } else if want_gpu {
        log::info!("DXGI: keeping desktop textures on the GPU");
    }
    let mut lost = 0u32;
    let mut pending_cursor: Option<CursorUpdate> = None;
    let mut pace = Pace::new(fps, Instant::now());
    while !stop.load(Ordering::Relaxed) {
        // Nothing is missed meanwhile: Windows then hands over the screen as it is by now.
        std::thread::sleep(pace.wait(Instant::now()));
        match cap.acquire_captured_frame(timeout_ms, want_pointer, want_gpu) {
            Ok((mut frame, cursor)) => {
                lost = 0;
                pace.took(Instant::now());
                if let Some(cur) = cursor {
                    if overlay {
                        let update = CursorUpdate {
                            pts_us: frame.pts_us(),
                            position: cur.position,
                            shape: cur.shape,
                        };
                        if !offer_cursor(&tx, &mut pending_cursor, update) {
                            return;
                        }
                    } else if bake && cur.position.visible {
                        if let (CapturedFrame::Cpu(cpu), Some(shape)) = (&mut frame, cap.last_shape()) {
                            blend_cursor(
                                cpu,
                                &shape.pixels,
                                shape.width,
                                shape.height,
                                shape.hotspot_x,
                                shape.hotspot_y,
                                cur.position.x,
                                cur.position.y,
                            );
                        }
                    }
                }
                if !offer_captured(&tx, frame) {
                    return;
                }
            }
            Err(DxgiError::Timeout) => {
                if overlay {
                    if let Some(cur) = cap.overlay_keepalive() {
                        let update = CursorUpdate {
                            pts_us: zapcast_core::now_us(),
                            position: cur.position,
                            shape: cur.shape,
                        };
                        if !offer_cursor(&tx, &mut pending_cursor, update) {
                            return;
                        }
                    } else if let Some(update) = pending_cursor.take() {
                        if !offer_cursor(&tx, &mut pending_cursor, update) {
                            return;
                        }
                    }
                }
            }
            Err(DxgiError::AccessLost)
            | Err(DxgiError::Other(_))
            | Err(DxgiError::InitFailed(_)) => {
                lost += 1;
                log::info!("DXGI duplication lost ({lost}); reacquiring");
                std::thread::sleep(Duration::from_millis(50));
                if cap.reacquire().is_err() || lost >= 8 {
                    log::warn!("DXGI Desktop Duplication stayed lost; falling back to Windows.Graphics.Capture");
                    fallback_wgc(index, opts, tx, stop);
                    return;
                }
            }
        }
    }
}

fn fallback_wgc(
    index: usize,
    opts: CaptureOptions,
    tx: Sender<CaptureEvent>,
    stop: Arc<AtomicBool>,
) {
    if opts.cursor_overlay {
        hide_overlay(&tx);
    }
    if let Err(e) = start_wgc(
        &SourceKind::Monitor { index },
        bake_opts(opts),
        tx.clone(),
        stop,
    ) {
        log::warn!("WGC fallback failed: {e}");
        let _ = tx.send(CaptureEvent::Ended);
    }
}

fn start_wgc(
    kind: &SourceKind,
    opts: CaptureOptions,
    tx: Sender<CaptureEvent>,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let cursor = if opts.cursor {
        CursorCaptureSettings::WithCursor
    } else {
        CursorCaptureSettings::WithoutCursor
    };
    let interval = MinimumUpdateIntervalSettings::Custom(Duration::from_micros(
        1_000_000 / opts.max_fps.clamp(1, 240) as u64,
    ));
    let flags = (tx, stop, opts.gpu_frames);
    match kind {
        SourceKind::Monitor { index } => {
            let m = Monitor::from_index(index + 1)
                .or_else(|_| Monitor::primary())
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let s = Settings::new(
                m,
                cursor,
                DrawBorderSettings::Default,
                SecondaryWindowSettings::Default,
                interval,
                DirtyRegionSettings::Default,
                ColorFormat::Bgra8,
                flags,
            );
            Handler::start_free_threaded(s)
                .map_err(|e| anyhow::anyhow!("capture start failed: {e}"))?;
        }
        SourceKind::Window { id, .. } => {
            let w = Window::from_raw_hwnd(*id as usize as *mut std::ffi::c_void);
            anyhow::ensure!(w.is_valid(), "window is gone");
            let s = Settings::new(
                w,
                cursor,
                DrawBorderSettings::Default,
                SecondaryWindowSettings::Default,
                interval,
                DirtyRegionSettings::Default,
                ColorFormat::Bgra8,
                flags,
            );
            Handler::start_free_threaded(s)
                .map_err(|e| anyhow::anyhow!("capture start failed: {e}"))?;
        }
        SourceKind::SystemPicker => {
            anyhow::bail!("Windows lists its sources; there is no system picker")
        }
        SourceKind::TestPattern => unreachable!(),
    }
    Ok(())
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
        Ok(Handler {
            tx: ctx.flags.0,
            stop: ctx.flags.1,
            gpu_frames: ctx.flags.2,
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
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
        let _ = self.tx.try_send(CaptureEvent::Frame(CapturedFrame::Cpu(VideoFrame {
            width: w,
            height: h,
            stride: w as usize * 4,
            data,
            pts_us: pts,
        })));
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        let _ = self.tx.send(CaptureEvent::Ended);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames taken in ten seconds from a screen refreshing `hz` times a second, and the
    /// longest one was kept waiting.
    fn taken(hz: f64, fps: u32) -> (u32, Duration) {
        let t0 = Instant::now();
        let mut pace = Pace::new(fps, t0);
        let (mut now, mut seen, mut n, mut late) = (0.0f64, -1.0f64, 0, 0.0f64);
        while now < 10.0 {
            now += pace.wait(t0 + Duration::from_secs_f64(now)).as_secs_f64();
            // The newest refresh not taken yet, or else the next one.
            let tick = (now * hz + 1e-6).floor().max(seen + 1.0);
            now = now.max(tick / hz);
            late = late.max(now - tick / hz);
            seen = tick;
            pace.took(t0 + Duration::from_secs_f64(now));
            n += 1;
        }
        (n, Duration::from_secs_f64(late))
    }

    #[test]
    fn a_fast_screen_is_held_to_the_limit() {
        for hz in [75.0, 120.0, 144.0, 170.0, 240.0] {
            let (n, _) = taken(hz, 60);
            assert!((598..=603).contains(&n), "{hz} Hz gave {n} in 10 s");
        }
    }

    #[test]
    fn a_screen_within_the_limit_neither_loses_frames_nor_waits() {
        for hz in [30.0, 59.0, 59.94] {
            let (n, late) = taken(hz, 60);
            assert!((n as f64 - hz * 10.0).abs() <= 2.0, "{hz} Hz gave {n} in 10 s");
            assert!(late < Duration::from_millis(1), "{hz} Hz waited {late:?}");
        }
    }
}
