//! "Share to browsers" (docs/plan/web-receiver.md §3–§6): the Publisher captures a
//! source and streams it over WebRTC to browsers on the same network. Capture and
//! encoding run only while at least one browser is watching.
use crate::i18n::t;
use crossbeam_channel::bounded;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zapcast_core::now_us;
use zapcast_media::audio::{start_capture, AudioChunk, OpusEncoder};
use zapcast_media::capture::{self, CaptureEvent, CaptureOptions, SourceKind};
use zapcast_media::encoder::{EncoderConfig, VideoEncoder};
use zapcast_web::{WatchServer, WatcherInfo};

/// Browsers decode a capped stream more smoothly than a full-rate desktop one.
const MAX_KBPS: u32 = 12_000;
/// Stop capturing this long after the last browser left.
const IDLE_STOP: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct WebShareRequest {
    pub device_name: String,
    pub source: SourceKind,
    pub source_label: String,
    pub refresh_hz: u32,
    pub audio: bool,
    pub cursor: bool,
    pub allow_hardware: bool,
    pub port: u16,
}

#[derive(Debug, Clone, Default)]
pub struct WebShareStatus {
    /// True while capturing and encoding (someone is watching).
    pub streaming: bool,
    pub encoder: String,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    /// Last problem, shown under the share card.
    pub error: Option<String>,
}

pub struct WebShare {
    server: Arc<WatchServer>,
    stop: Arc<AtomicBool>,
    pub status: Arc<Mutex<WebShareStatus>>,
    pub source_label: String,
}

impl WebShare {
    pub fn start(req: WebShareRequest) -> anyhow::Result<Self> {
        let server = Arc::new(WatchServer::start(&req.device_name, req.port, zapcast_web::MAX_WATCHERS)?);
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(WebShareStatus::default()));
        let (srv, st, sp, label) = (server.clone(), status.clone(), stop.clone(), req.source_label.clone());
        std::thread::Builder::new().name("web-share".into()).spawn(move || {
            while !sp.load(Ordering::Relaxed) {
                if srv.broadcaster.connected() == 0 {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                let r = stream(&req, &srv, &sp, &st);
                let mut g = st.lock().unwrap();
                g.streaming = false;
                g.fps = 0.0;
                if let Err(e) = r {
                    log::warn!("web share: {e}");
                    g.error = Some(e.to_string());
                    drop(g);
                    // Don't spin on a source that keeps failing.
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
        })?;
        Ok(WebShare { server, stop, status, source_label: label })
    }

    /// Links for each of this computer's network addresses, with the access token.
    pub fn urls(&self) -> Vec<String> {
        local_ips().into_iter().map(|ip| self.server.url(ip)).collect()
    }

    /// The code to type when the page is opened without the token.
    pub fn code(&self) -> String {
        self.server.access.code().to_string()
    }

    pub fn watchers(&self) -> Vec<WatcherInfo> {
        self.server.broadcaster.watchers()
    }

    pub fn kick(&self, id: u64) {
        self.server.broadcaster.remove(id);
    }
}

impl Drop for WebShare {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.server.broadcaster.close_all();
    }
}

/// Non-loopback IPv4 addresses browsers on the network can reach.
pub fn local_ips() -> Vec<IpAddr> {
    let mut v: Vec<IpAddr> = zapcast_net::interfaces().into_iter().filter(|i| !i.is_loopback).map(|i| i.ip).collect();
    v.sort();
    v.dedup();
    if v.is_empty() {
        v.push(IpAddr::from([127, 0, 0, 1]));
    }
    v
}

/// One capture-and-encode run, until nobody watches, the source ends or we stop.
fn stream(req: &WebShareRequest, srv: &WatchServer, stop: &AtomicBool, st: &Mutex<WebShareStatus>) -> anyhow::Result<()> {
    let b = &srv.broadcaster;
    let fps = req.refresh_hz.clamp(30, 60);
    let (ctx, crx) = bounded::<CaptureEvent>(4);
    let want_gpu = req.allow_hardware && !matches!(req.source, SourceKind::TestPattern);
    let cap = capture::start(&req.source, CaptureOptions { cursor: req.cursor, cursor_overlay: false, max_fps: fps, gpu_frames: want_gpu }, ctx)?;
    let first = loop {
        match crx.recv_timeout(Duration::from_secs(5)) {
            Ok(CaptureEvent::Frame(f)) => break f,
            Ok(CaptureEvent::Cursor(_)) => {}
            Ok(CaptureEvent::Ended) => anyhow::bail!("{}", t("要投的畫面已經關閉")),
            Err(_) => anyhow::bail!("{}", t("擷取不到畫面")),
        }
    };
    let (w, h) = ((first.width() & !1).max(2), (first.height() & !1).max(2));
    let kbps = zapcast_core::abr::start_kbps(w, h, fps).min(MAX_KBPS);
    let mut cfg = EncoderConfig { src_width: first.width(), src_height: first.height(), width: w, height: h, fps, bitrate_kbps: kbps };
    let mut enc = open_browser_encoder(cfg, req.allow_hardware, &first)?;
    log::info!("web share: capture/encode path {}", enc.gpu_status);
    {
        let mut g = st.lock().unwrap();
        g.streaming = true;
        g.error = None;
        g.encoder = enc.candidate.label();
        g.width = w;
        g.height = h;
    }
    let running = Arc::new(AtomicBool::new(true));
    let _audio = if req.audio { start_audio(srv, running.clone()) } else { None };

    let mut pending = Some(first);
    let mut last_frame: Option<zapcast_media::CapturedFrame> = None;
    let mut last_sent = Instant::now();
    let mut idle_since: Option<Instant> = None;
    let mut frames = 0u32;
    let mut fps_at = Instant::now();
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        if b.connected() == 0 {
            let since = *idle_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= IDLE_STOP {
                break Ok(());
            }
        } else {
            idle_since = None;
        }
        let mut want_key = b.take_keyframe_request();
        let frame = match pending.take() {
            Some(f) => f,
            None => match crx.recv_timeout(Duration::from_millis(100)) {
                Ok(CaptureEvent::Frame(f)) => f,
                Ok(CaptureEvent::Cursor(_)) => continue,
                Ok(CaptureEvent::Ended) => break Err(anyhow::anyhow!("{}", t("要投的視窗已經關閉"))),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => match last_frame.clone() {
                    // A still screen sends no frames; resend the last one so new
                    // browsers get a picture and lost packets heal.
                    Some(mut f) if want_key || last_sent.elapsed() >= Duration::from_secs(1) => {
                        want_key = true;
                        f.set_pts_us(now_us());
                        f
                    }
                    _ => {
                        if want_key {
                            // Keep the request for the next frame.
                            enc.request_keyframe();
                        }
                        continue;
                    }
                },
                Err(_) => break Err(anyhow::anyhow!("{}", t("擷取已停止"))),
            },
        };
        if (frame.width(), frame.height()) != (cfg.src_width, cfg.src_height) {
            cfg.src_width = frame.width();
            cfg.src_height = frame.height();
            cfg.width = (frame.width() & !1).max(2);
            cfg.height = (frame.height() & !1).max(2);
            cfg.bitrate_kbps = zapcast_core::abr::start_kbps(cfg.width, cfg.height, fps).min(MAX_KBPS);
            enc = match enc.reopen(cfg) {
                Ok(e) => e,
                Err(e) => {
                    log::warn!("web share: reopen failed: {e}; trying the full chain");
                    open_browser_encoder(cfg, req.allow_hardware, &frame)?
                }
            };
            want_key = true;
            let mut g = st.lock().unwrap();
            g.width = cfg.width;
            g.height = cfg.height;
        }
        if want_key {
            enc.request_keyframe();
        }
        last_sent = Instant::now();
        match enc.encode_captured(frame.clone()) {
            Ok(pkts) => {
                for p in pkts {
                    b.send_video(&p.data, p.keyframe, p.pts_us);
                }
            }
            Err(e) => log::warn!("web share encode: {e}"),
        }
        last_frame = Some(frame);
        frames += 1;
        if fps_at.elapsed() >= Duration::from_secs(1) {
            st.lock().unwrap().fps = frames as f32 / fps_at.elapsed().as_secs_f32();
            frames = 0;
            fps_at = Instant::now();
        }
    };
    running.store(false, Ordering::Relaxed);
    cap.stop();
    result
}

fn open_browser_encoder(cfg: EncoderConfig, allow_hardware: bool, first: &zapcast_media::CapturedFrame) -> anyhow::Result<VideoEncoder> {
    #[cfg(windows)]
    {
        let pipeline = match first {
            zapcast_media::CapturedFrame::Gpu(f) => match zapcast_media::d3d11::GpuPipeline::from_frame(f) {
                Ok(p) => Some(p),
                Err(e) => {
                    log::warn!("web share: GPU pipeline setup failed: {e}");
                    None
                }
            },
            zapcast_media::CapturedFrame::Cpu(_) => None,
        };
        VideoEncoder::open_with_gpu(cfg, false, allow_hardware, true, pipeline)
    }
    #[cfg(not(windows))]
    {
        let _ = first;
        VideoEncoder::open_with_gpu(cfg, false, allow_hardware, true, None)
    }
}

/// System sound → Opus → browsers.
fn start_audio(srv: &WatchServer, running: Arc<AtomicBool>) -> Option<zapcast_media::audio::AudioCapture> {
    let (atx, arx) = bounded::<AudioChunk>(64);
    let capt = match start_capture(atx) {
        Ok(c) => c,
        Err(e) => {
            log::warn!("web share: audio capture unavailable: {e}");
            return None;
        }
    };
    let b = srv.broadcaster.clone();
    std::thread::Builder::new()
        .name("web-share-audio".into())
        .spawn(move || {
            let Ok(mut opus) = OpusEncoder::new(128_000) else { return };
            while running.load(Ordering::Relaxed) {
                let Ok(c) = arx.recv_timeout(Duration::from_millis(200)) else { continue };
                if let Ok(pkts) = opus.encode(&c) {
                    for (i, p) in pkts.iter().enumerate() {
                        b.send_audio(p, c.pts_us + i as u64 * 10_000);
                    }
                }
            }
        })
        .ok()?;
    Some(capt)
}
