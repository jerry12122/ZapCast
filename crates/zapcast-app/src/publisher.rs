//! Publisher engine (§2.2, §4): one cast session from this PC to a viewer.
use crate::i18n::{t, tf};
use crossbeam_channel::{bounded, Sender};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zapcast_core::abr::{start_kbps, Abr, AbrDecision};
use zapcast_core::clock::{sample, ClockSync};
use zapcast_core::crypto::{pubkey_from_hex, pubkey_to_hex, KeyPair, SessionCrypto};
use zapcast_core::diagnose::{classify_io_error, ConnectIssue, UdpWatch};
use zapcast_core::layout::reduced_size;
use zapcast_core::packet::StreamKind;
use zapcast_core::pairing::{self, TrustStore};
use zapcast_core::proto::{
    authenticated_peer_minor, compat, media_encryption_enabled, Compat, ErrorCode, Message, PROTO_MAJOR,
    PROTO_MINOR,
};
use zapcast_core::now_us;
use zapcast_media::audio::{start_capture_with_config, AudioCaptureConfig, AudioChunk, OpusEncoder};
use zapcast_media::capture::{self, CaptureEvent, CaptureOptions, SourceKind};
use zapcast_media::encoder::{EncoderConfig, VideoEncoder};
use zapcast_net::signaling::{Conn, SignalError};
use zapcast_net::udp::MediaSender;

#[derive(Debug, Clone)]
pub struct CastRequest {
    pub device_id: String,
    pub device_name: String,
    /// Viewer's device id (from mDNS) or "ip:port" for manual targets; key for pairing trust.
    pub viewer_id: String,
    pub viewer_name: String,
    pub addr: SocketAddr,
    pub source: SourceKind,
    pub source_label: String,
    pub refresh_hz: u32,
    pub audio: bool,
    pub cursor: bool,
    pub allow_hardware: bool,
    pub trusted: TrustStore,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PubState {
    Connecting,
    WaitingPin,
    WaitingAccept,
    Casting,
    Ended(String),
}

#[derive(Debug, Clone, Default)]
pub struct PubStats {
    pub encoder: String,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    pub bitrate_kbps: u32,
    pub loss_pct: f32,
    pub rtt_ms: Option<f32>,
    pub recv_kbps: u32,
    pub skipped: Vec<(String, String)>,
    /// GPU path status (Windows) or the CPU fallback reason.
    pub gpu_path: String,
}

pub struct PubShared {
    pub state: PubState,
    pub stats: PubStats,
    /// Set while the viewer wants a PIN; the UI sends the PIN (or None to cancel).
    pub pin_reply: Option<Sender<Option<String>>>,
    pub pin_wrong: bool,
    /// A newly paired viewer's key for the UI to save: (viewer_id, name, key).
    pub new_trust: Option<(String, String, [u8; 32])>,
    /// True when a newer cast took this viewer away (§5.1).
    pub preempted_by: Option<String>,
    /// Non-zero while reconnecting after the link dropped mid-cast.
    pub reconnect_attempt: u32,
    /// The cast reached Casting at least once (only then do we auto-reconnect).
    pub was_casting: bool,
    /// TCP StartOk succeeded but the viewer reported no UDP media for a few seconds.
    pub udp_blocked: bool,
}

/// Reconnect tries after a dropped link, with these waits in between.
const RECONNECT_WAITS_S: &[u64] = &[1, 2, 3, 5, 5, 10];

pub struct CastSession {
    stop: Arc<AtomicBool>,
    pub shared: Arc<Mutex<PubShared>>,
    pub viewer_name: String,
    /// Held for extend-mode casts; Drop restores the previous virtual-display count.
    vdd: Option<zapcast_media::vdd::VirtualDisplayGuard>,
}

impl CastSession {
    pub fn start(req: CastRequest) -> Self {
        Self::start_with_display(req, None)
    }

    pub fn start_with_display(req: CastRequest, vdd: Option<zapcast_media::vdd::VirtualDisplayGuard>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(PubShared { state: PubState::Connecting, stats: PubStats::default(), pin_reply: None, pin_wrong: false, new_trust: None, preempted_by: None, reconnect_attempt: 0, was_casting: false, udp_blocked: false }));
        let (s2, sh2) = (stop.clone(), shared.clone());
        let viewer_name = req.viewer_name.clone();
        std::thread::Builder::new()
            .name("publisher".into())
            .spawn(move || {
                let mut req = req;
                let mut attempt = 0usize;
                let reason = loop {
                    let res = run(req.clone(), s2.clone(), sh2.clone());
                    let lost = match &res {
                        Ok(r) => r == LINK_LOST,
                        // While reconnecting, any failure (refused, timeout) counts as still lost.
                        Err(_) => attempt > 0 || sh2.lock().unwrap().was_casting,
                    };
                    let reason = match res {
                        Ok(r) => r,
                        Err(e) => format!("{e}"),
                    };
                    if !lost || s2.load(Ordering::Relaxed) || attempt >= RECONNECT_WAITS_S.len() || sh2.lock().unwrap().preempted_by.is_some() {
                        break if lost && attempt > 0 { tf("{lost}，重試 {n} 次都沒連上", &[("lost", &t(LINK_LOST)), ("n", &attempt)]) } else if reason == LINK_LOST { t(LINK_LOST).to_string() } else { reason };
                    }
                    log::info!("link lost ({reason}); reconnect try {}", attempt + 1);
                    // A PIN paired during this cast: reuse the key instead of asking again.
                    if let Some((vid, name, key)) = sh2.lock().unwrap().new_trust.clone() {
                        req.trusted.insert(&vid, &name, &key);
                    }
                    {
                        let mut g = sh2.lock().unwrap();
                        g.state = PubState::Connecting;
                        g.reconnect_attempt = attempt as u32 + 1;
                        g.udp_blocked = false;
                    }
                    let until = Instant::now() + Duration::from_secs(RECONNECT_WAITS_S[attempt]);
                    while Instant::now() < until && !s2.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    attempt += 1;
                };
                log::info!("cast ended: {reason}");
                let mut g = sh2.lock().unwrap();
                g.state = PubState::Ended(reason);
                g.pin_reply = None;
            })
            .expect("spawn publisher");
        CastSession { stop, shared, viewer_name, vdd }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn state(&self) -> PubState {
        self.shared.lock().unwrap().state.clone()
    }

    pub fn is_active(&self) -> bool {
        !matches!(self.state(), PubState::Ended(_))
    }
}

impl Drop for CastSession {
    fn drop(&mut self) {
        self.stop();
        // Restoring the virtual display talks to the driver pipe and may reload
        // the adapter. Do that off the UI thread; process-exit recovery still
        // runs from the leftover marker if this thread is killed.
        if let Some(mut guard) = self.vdd.take() {
            let _ = std::thread::Builder::new().name("vdd-cleanup".into()).spawn(move || {
                guard.release();
            });
        }
    }
}

const LINK_LOST: &str = "和對方的連線中斷";

fn set_state(sh: &Mutex<PubShared>, s: PubState) {
    let mut g = sh.lock().unwrap();
    if s == PubState::Casting {
        g.was_casting = true;
        g.reconnect_attempt = 0;
    }
    g.state = s;
}

fn is_timeout(e: &SignalError) -> bool {
    matches!(e, SignalError::Io(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
}

/// After `EncryptionReady`, wait until the viewer has installed the media key.
/// The viewer signals this with a ping (or another in-session message) once
/// `set_crypto` has run, so the first keyframe is not dropped.
fn wait_for_viewer_media_ready(conn: &mut Conn, stop: &AtomicBool) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if stop.load(Ordering::Relaxed) {
            let _ = conn.send(Message::Stop);
            anyhow::bail!("{}", t("已停止"));
        }
        if Instant::now() > deadline {
            anyhow::bail!("對方沒有完成媒體加密握手");
        }
        match conn.recv() {
            Ok(Message::Ping { t1 }) => {
                conn.send(Message::Pong { t1, t2: now_us(), t3: now_us() })?;
                return Ok(());
            }
            Ok(Message::Pong { .. } | Message::Stats { .. } | Message::KeyframeRequest) => return Ok(()),
            Ok(Message::Stop) => anyhow::bail!("{}", t("對方結束了投影")),
            Ok(Message::Rejected { reason }) | Ok(Message::Error { message: reason, .. }) => {
                anyhow::bail!("{}", tf("對方拒絕：{reason}", &[("reason", &reason)]));
            }
            Ok(Message::Preempted { by }) => anyhow::bail!("{}", tf("已被 {by} 搶佔", &[("by", &by)])),
            Ok(_) => {}
            Err(e) if is_timeout(&e) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

fn connect_fail_message(name: &str, err: &std::io::Error) -> String {
    log::info!("connect to {name} failed: {err}");
    match classify_io_error(err) {
        ConnectIssue::FirewallOrTimeout => tf(
            "防火牆或連線逾時，連不上 {name}。請確認兩台都允許 ZapCast 通過防火牆（私人網路），然後再試一次。",
            &[("name", &name)],
        ),
        _ => tf(
            "找不到 {name}，或兩台不在同一個網段。請確認同一區網與網卡選擇，或改為直接輸入對方 IP。",
            &[("name", &name)],
        ),
    }
}

fn handshake_fail_message(name: &str, err: &SignalError) -> String {
    match err {
        SignalError::Io(e) => connect_fail_message(name, e),
        SignalError::Closed => tf(
            "找不到 {name}，或兩台不在同一個網段。請確認同一區網與網卡選擇，或改為直接輸入對方 IP。",
            &[("name", &name)],
        ),
        other => {
            log::info!("handshake with {name} failed: {other}");
            tf(
                "找不到 {name}，或兩台不在同一個網段。請確認同一區網與網卡選擇，或改為直接輸入對方 IP。",
                &[("name", &name)],
            )
        }
    }
}

/// Ask the UI for a PIN; None means cancelled or stopped.
fn ask_pin(sh: &Mutex<PubShared>, stop: &AtomicBool, wrong: bool) -> Option<String> {
    let (tx, rx) = bounded(1);
    {
        let mut g = sh.lock().unwrap();
        g.state = PubState::WaitingPin;
        g.pin_reply = Some(tx);
        g.pin_wrong = wrong;
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    let out = loop {
        if stop.load(Ordering::Relaxed) || Instant::now() > deadline {
            break None;
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(v) => break v,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(_) => break None,
        }
    };
    sh.lock().unwrap().pin_reply = None;
    out
}

fn run(req: CastRequest, stop: Arc<AtomicBool>, sh: Arc<Mutex<PubShared>>) -> anyhow::Result<String> {
    let mut conn = Conn::connect(req.addr, Duration::from_secs(5)).map_err(|e| anyhow::anyhow!("{}", connect_fail_message(&req.viewer_name, &e)))?;
    conn.set_read_timeout(Some(Duration::from_secs(10)))?;
    conn.send(Message::Hello { proto_major: PROTO_MAJOR, proto_minor: PROTO_MINOR, device_id: req.device_id.clone(), name: req.device_name.clone(), caps: crate::local_caps() })?;
    let (caps, pair_nonce, auth_nonce, welcome_minor) = match conn.recv().map_err(|e| anyhow::anyhow!("{}", handshake_fail_message(&req.viewer_name, &e)))? {
        Message::Welcome { proto_major, proto_minor, caps, pair_nonce, auth_nonce, .. } => {
            if compat((PROTO_MAJOR, PROTO_MINOR), (proto_major, proto_minor)) == Compat::Incompatible {
                anyhow::bail!("{}", tf("版本不相容：對方是 v{major}.{minor}，請兩邊都更新到同一版", &[("major", &proto_major), ("minor", &proto_minor)]));
            }
            (caps, pair_nonce, auth_nonce, proto_minor)
        }
        Message::Error { code: ErrorCode::VersionIncompatible, message } => {
            log::info!("viewer version incompatible: {message}");
            anyhow::bail!("{}", t("版本不相容"));
        }
        Message::Error { message, .. } => anyhow::bail!("{}", tf("對方拒絕連線：{message}", &[("message", &message)])),
        other => anyhow::bail!("{}", tf("對方回應不正確：{other}", &[("other", &format!("{other:?}"))])),
    };
    // Pairing (§12.13). The pairing key, when present, is mixed into the media key.
    let mut pairing_key: Option<[u8; 32]> = None;
    if let Some(nonce) = pair_nonce {
        let pin = ask_pin(&sh, &stop, false).ok_or_else(|| anyhow::anyhow!("{}", t("已取消配對")))?;
        let key = pairing::derive_key(pin.trim(), &nonce, &req.device_id);
        conn.send(Message::Pair { nonce: nonce.clone(), proof: pairing::proof(&key, &nonce) })?;
        match conn.recv()? {
            Message::PairResult { ok: true } => {
                conn.set_auth(key, nonce);
                pairing_key = Some(key);
                sh.lock().unwrap().new_trust = Some((req.viewer_id.clone(), req.viewer_name.clone(), key));
            }
            _ => {
                sh.lock().unwrap().pin_wrong = true;
                anyhow::bail!("{}", t("配對被拒絕。請看接收端螢幕上的 PIN，再試一次。"));
            }
        }
    } else if let Some(nonce) = auth_nonce {
        let key = req.trusted.key(&req.viewer_id).ok_or_else(|| anyhow::anyhow!("{}", t("對方記得這台電腦，但這台沒有配對紀錄。請在對方的設定 →「信任的裝置」移除這台，再重新配對")))?;
        conn.set_auth(key, nonce);
        pairing_key = Some(key);
    }
    if stop.load(Ordering::Relaxed) {
        let _ = conn.send(Message::Stop);
        return Ok(t("已停止").into());
    }
    let viewer_hevc = caps.iter().any(|c| c == "hevc");
    let paired = pairing_key.is_some();

    // Capture first so we know the size.
    // 60 fps is plenty for mirroring and halves the load on Wi-Fi links.
    let fps = req.refresh_hz.clamp(30, 60);
    let overlay = req.cursor
        && matches!(req.source, SourceKind::Monitor { .. })
        && zapcast_core::proto::supports_cursor_overlay(&crate::local_caps(), &caps);
    let (ctx, crx) = bounded::<CaptureEvent>(16);
    let want_gpu = req.allow_hardware && !matches!(req.source, SourceKind::TestPattern);
    let cap = capture::start(&req.source, CaptureOptions { cursor: req.cursor, cursor_overlay: overlay, max_fps: fps, gpu_frames: want_gpu }, ctx)?;
    let mut first = loop {
        match crx.recv_timeout(Duration::from_secs(5)) {
            Ok(CaptureEvent::Frame(f)) => break f,
            Ok(CaptureEvent::Cursor(_)) => {}
            Ok(CaptureEvent::Ended) => anyhow::bail!("{}", t("要投的畫面已經關閉")),
            Err(_) => anyhow::bail!("{}", t("擷取不到畫面")),
        }
    };
    let (first_w, first_h) = (first.width(), first.height());
    let (sw, sh_px) = (first_w & !1, first_h & !1);
    let kbps = start_kbps(sw, sh_px, fps);
    let mut cfg = EncoderConfig { src_width: first_w, src_height: first_h, width: sw, height: sh_px, fps, bitrate_kbps: kbps };
    let mut enc = open_encoder(cfg, viewer_hevc, req.allow_hardware, &first)?;
    log::info!("publisher: capture/encode path {}", enc.gpu_status);
    {
        let mut g = sh.lock().unwrap();
        g.stats.encoder = enc.candidate.label();
        g.stats.skipped = enc.skipped.clone();
        g.stats.width = sw;
        g.stats.height = sh_px;
        g.stats.bitrate_kbps = kbps;
        g.stats.gpu_path = format!("{}", enc.gpu_status);
        g.state = PubState::WaitingAccept;
    }
    conn.send(Message::Start { codec: enc.codec(), width: sw, height: sh_px, fps, bitrate_kbps: kbps, audio: req.audio, source_label: req.source_label.clone(), proto_minor: Some(PROTO_MINOR) })?;
    conn.set_read_timeout(Some(Duration::from_millis(200)))?;
    let deadline = Instant::now() + Duration::from_secs(70);
    let mut last_ping = Instant::now();
    let (udp_port, session_id, viewer_enc_pubkey, startok_minor) = loop {
        if stop.load(Ordering::Relaxed) {
            let _ = conn.send(Message::Stop);
            return Ok(t("已停止").into());
        }
        if Instant::now() > deadline {
            anyhow::bail!("{}", t("對方沒有回應"));
        }
        // Keep the capture queue drained while the viewer decides, and start with the
        // newest picture: a still screen would not send another one to replace it.
        while let Ok(ev) = crx.try_recv() {
            if let CaptureEvent::Frame(f) = ev {
                first = f;
            }
        }
        // A heartbeat so the viewer's reader wakes up even if its read timeout
        // misbehaves, and so a dead viewer is noticed by the failed write.
        if last_ping.elapsed() >= Duration::from_secs(1) {
            conn.send(Message::Ping { t1: now_us() })?;
            last_ping = Instant::now();
        }
        match conn.recv() {
            Ok(Message::StartOk { udp_port, session_id, enc_pubkey, proto_minor }) => break (udp_port, session_id, enc_pubkey, proto_minor),
            Ok(Message::Rejected { reason }) => anyhow::bail!("{}", tf("對方拒絕：{reason}", &[("reason", &reason)])),
            Ok(Message::Preempted { by }) => {
                sh.lock().unwrap().preempted_by = Some(by.clone());
                return Ok(tf("已被 {by} 搶佔", &[("by", &by)]));
            }
            Ok(Message::Error { code, message }) => anyhow::bail!("{}", tf("對方錯誤 {code}：{message}", &[("code", &format!("{code:?}")), ("message", &message)])),
            Ok(Message::Ping { t1 }) => conn.send(Message::Pong { t1, t2: now_us(), t3: now_us() })?,
            Ok(_) => {}
            Err(e) if is_timeout(&e) => {}
            Err(e) => return Err(e.into()),
        }
    };
    let local_ip = conn.local_addr().map(|a| a.ip()).unwrap_or(IpAddr::from([0, 0, 0, 0]));

    // hello/welcome caps are unauthenticated. After pairing, StartOk is signed, so a
    // 1.1 peer must encrypt even if `enc-v1` was stripped from welcome.
    let peer_minor = authenticated_peer_minor(welcome_minor, startok_minor);
    let use_encryption = media_encryption_enabled(paired, PROTO_MINOR, peer_minor, &crate::local_caps(), &caps);

    // Key exchange for media encryption. If encryption is required, a missing
    // or invalid viewer key is fatal: do not fall back to a plaintext stream.
    let session_crypto: Option<SessionCrypto> = if use_encryption {
        let Some(viewer_pubkey_hex) = viewer_enc_pubkey else {
            anyhow::bail!("對方要求媒體加密，但沒有提供公鑰");
        };
        let Some(viewer_pubkey) = pubkey_from_hex(&viewer_pubkey_hex) else {
            anyhow::bail!("對方的媒體加密公鑰無效");
        };
        let our_keypair = KeyPair::generate();
        let our_pubkey_hex = pubkey_to_hex(&our_keypair.public_bytes());
        let shared_secret = our_keypair
            .diffie_hellman(&viewer_pubkey)
            .map_err(|e| anyhow::anyhow!("媒體金鑰交換失敗：{e}"))?;
        conn.send(Message::EncryptionReady { pubkey: our_pubkey_hex })?;
        // The viewer installs the session key, then pings. Wait for that so the
        // first encrypted keyframe is not sent before decryption is ready.
        wait_for_viewer_media_ready(&mut conn, &stop)?;
        Some(SessionCrypto::derive(&shared_secret, session_id, pairing_key.as_ref()))
    } else {
        None
    };

    let sender = Arc::new(Mutex::new(if let Some(crypto) = session_crypto {
        log::info!("media encryption enabled (ChaCha20-Poly1305)");
        MediaSender::new_encrypted(local_ip, SocketAddr::new(req.addr.ip(), udp_port), session_id, crypto)?
    } else {
        MediaSender::new(local_ip, SocketAddr::new(req.addr.ip(), udp_port), session_id)?
    }));
    sender.lock().unwrap().set_pace_kbps(pace_for(kbps));
    set_state(&sh, PubState::Casting);
    let mut udp_watch = UdpWatch::start(Instant::now());
    let mut udp_warned = false;

    // Control reader: everything the viewer says during the session.
    let keyframe = Arc::new(AtomicBool::new(true));
    let (ev_tx, ev_rx) = bounded::<Ctrl>(64);
    let mut writer = conn.writer()?;
    let running = Arc::new(AtomicBool::new(true));
    {
        let (keyframe, running, mut w2) = (keyframe.clone(), running.clone(), conn.writer()?);
        std::thread::Builder::new().name("publisher-ctrl".into()).spawn(move || {
            let mut last_heard = Instant::now();
            while running.load(Ordering::Relaxed) {
                match conn.recv() {
                    Ok(m) => {
                        last_heard = Instant::now();
                        match m {
                            Message::KeyframeRequest => keyframe.store(true, Ordering::Relaxed),
                            Message::Ping { t1 } => {
                                let _ = w2.send(Message::Pong { t1, t2: now_us(), t3: now_us() });
                            }
                            Message::Pong { t1, t2, t3 } => {
                                let _ = ev_tx.send(Ctrl::Clock(sample(t1, t2, t3, now_us())));
                            }
                            Message::Stats { loss_pct, recv_kbps, fps } => {
                                let _ = ev_tx.send(Ctrl::Stats(loss_pct, recv_kbps, fps));
                            }
                            Message::Preempted { by } => {
                                let _ = ev_tx.send(Ctrl::End(tf("已被 {by} 搶佔", &[("by", &by)]), Some(by)));
                                break;
                            }
                            Message::Rejected { reason } | Message::Error { message: reason, .. } => {
                                let _ = ev_tx.send(Ctrl::End(reason, None));
                                break;
                            }
                            Message::Stop => {
                                let _ = ev_tx.send(Ctrl::End(t("對方結束了投影").into(), None));
                                break;
                            }
                            _ => {}
                        }
                    }
                    Err(e) if is_timeout(&e) => {
                        if last_heard.elapsed() > Duration::from_secs(5) {
                            let _ = ev_tx.send(Ctrl::End(LINK_LOST.into(), None));
                            break;
                        }
                    }
                    Err(_) => {
                        let _ = ev_tx.send(Ctrl::End(LINK_LOST.into(), None));
                        break;
                    }
                }
            }
        })?;
    }

    // Audio (§2.2): system loopback → Opus → UDP.
    // For window captures, try per-process WASAPI loopback (Windows 10 2004+).
    let _audio = if req.audio {
        let (atx, arx) = bounded::<AudioChunk>(64);
        let audio_config = match &req.source {
            SourceKind::Window { id, pid } => {
                log::debug!("Window capture: requesting per-process audio for PID {pid}");
                AudioCaptureConfig { target_pid: Some(*pid), target_hwnd: Some(*id) }
            }
            _ => {
                log::debug!("Full monitor/test capture: using system-wide audio");
                AudioCaptureConfig::default()
            }
        };
        match start_capture_with_config(atx, audio_config) {
            Ok(capt) => {
                let (sender, running) = (sender.clone(), running.clone());
                std::thread::Builder::new().name("publisher-audio".into()).spawn(move || {
                    let Ok(mut opus) = OpusEncoder::new(128_000) else { return };
                    while running.load(Ordering::Relaxed) {
                        let Ok(c) = arx.recv_timeout(Duration::from_millis(200)) else { continue };
                        if let Ok(pkts) = opus.encode(&c) {
                            let mut s = sender.lock().unwrap();
                            for (i, p) in pkts.iter().enumerate() {
                                let _ = s.send(StreamKind::Audio, c.pts_us + i as u64 * 10_000, false, p);
                            }
                        }
                    }
                })?;
                Some(capt)
            }
            Err(e) => {
                log::warn!("audio capture unavailable: {e}");
                None
            }
        }
    } else {
        None
    };

    let mut abr = Abr::new(kbps, now_us() / 1000);
    let mut clock = ClockSync::default();
    let mut reduced = false;
    let mut src_size = (first_w, first_h);
    first.set_pts_us(now_us());
    let mut last_ping = Instant::now() - Duration::from_secs(5);
    let mut frames = 0u32;
    let mut fps_at = Instant::now();
    let mut pending: Option<zapcast_media::CapturedFrame> = Some(first);
    // Windows only delivers a captured frame when the screen changes. Keep the
    // last one so a still screen still answers keyframe requests and refreshes
    // the viewer, otherwise one lost packet freezes the picture until something moves.
    let mut last_frame: Option<zapcast_media::CapturedFrame> = None;
    let mut last_sent = Instant::now();
    let send_cursor = |update: &zapcast_core::cursor::CursorUpdate| {
        if overlay {
            if let Err(e) = sender.lock().unwrap().send(StreamKind::Cursor, update.pts_us, false, &update.to_bytes()) {
                log::debug!("cursor send: {e}");
            }
        }
    };
    let reason = 'main: loop {
        if stop.load(Ordering::Relaxed) {
            let _ = writer.send(Message::Stop);
            break t("已停止").to_string();
        }
        if !udp_warned && udp_watch.udp_blocked(Instant::now()) {
            udp_warned = true;
            sh.lock().unwrap().udp_blocked = true;
            log::warn!("TCP StartOk succeeded but the viewer reported no UDP media");
        }
        if last_ping.elapsed() >= Duration::from_secs(1) {
            last_ping = Instant::now();
            if writer.send(Message::Ping { t1: now_us() }).is_err() {
                break LINK_LOST.into();
            }
        }
        while let Ok(ev) = ev_rx.try_recv() {
            match ev {
                Ctrl::End(r, by) => {
                    sh.lock().unwrap().preempted_by = by;
                    break 'main r;
                }
                Ctrl::Clock(s) => {
                    clock.add(s);
                    sh.lock().unwrap().stats.rtt_ms = clock.rtt_us().map(|r| r as f32 / 1000.0);
                }
                Ctrl::Stats(loss, kbps, fps) => {
                    {
                        let mut g = sh.lock().unwrap();
                        g.stats.loss_pct = loss;
                        g.stats.recv_kbps = kbps;
                        if kbps > 0 || fps > 0.5 {
                            udp_watch.on_media();
                            g.udp_blocked = false;
                        }
                    }
                    match abr.on_report(loss, now_us() / 1000) {
                        AbrDecision::Keep => {}
                        AbrDecision::SetBitrate(k) => {
                            if let Err(e) = enc.set_bitrate(k) {
                                log::warn!("set bitrate: {e}");
                            }
                            sh.lock().unwrap().stats.bitrate_kbps = k;
                            sender.lock().unwrap().set_pace_kbps(pace_for(k));
                        }
                        d @ (AbrDecision::ReduceResolution | AbrDecision::RestoreResolution) => {
                            reduced = d == AbrDecision::ReduceResolution;
                            let (w, h) = if reduced { reduced_size(src_size.0 & !1, src_size.1 & !1) } else { (src_size.0 & !1, src_size.1 & !1) };
                            cfg.width = w & !1;
                            cfg.height = h & !1;
                            cfg.bitrate_kbps = abr.current_kbps();
                            enc = reopen(&enc, cfg)?;
                            let _ = writer.send(Message::Reconfigure { codec: enc.codec(), width: cfg.width, height: cfg.height, fps: cfg.fps });
                            keyframe.store(true, Ordering::Relaxed);
                            let mut g = sh.lock().unwrap();
                            g.stats.width = cfg.width;
                            g.stats.height = cfg.height;
                            g.stats.gpu_path = format!("{}", enc.gpu_status);
                        }
                    }
                }
            }
        }
        let frame = match pending.take() {
            Some(f) => f,
            None => match crx.recv_timeout(Duration::from_millis(100)) {
                Ok(CaptureEvent::Frame(mut f)) => {
                    // Encoding fell behind: send what is on the screen now, not the backlog.
                    while let Ok(ev) = crx.try_recv() {
                        match ev {
                            CaptureEvent::Frame(newer) => f = newer,
                            CaptureEvent::Cursor(update) => send_cursor(&update),
                            CaptureEvent::Ended => {
                                let _ = writer.send(Message::SourceEnded);
                                break 'main t("要投的視窗已經關閉").into();
                            }
                        }
                    }
                    f
                }
                Ok(CaptureEvent::Cursor(update)) => {
                    send_cursor(&update);
                    continue;
                }
                Ok(CaptureEvent::Ended) => {
                    let _ = writer.send(Message::SourceEnded);
                    break t("要投的視窗已經關閉").into();
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                    let want_key = keyframe.load(Ordering::Relaxed);
                    match last_frame.clone() {
                        Some(mut f) if want_key || last_sent.elapsed() >= Duration::from_secs(1) => {
                            if !want_key {
                                // Periodic refresh of a still screen: send it whole.
                                keyframe.store(true, Ordering::Relaxed);
                            }
                            f.set_pts_us(now_us());
                            f
                        }
                        _ => continue,
                    }
                }
                Err(_) => break t("擷取已停止").into(),
            },
        };
        // Window resized: keep the session, reconfigure the stream (§12.4).
        if (frame.width(), frame.height()) != src_size {
            src_size = (frame.width(), frame.height());
            let (w, h) = if reduced { reduced_size(src_size.0 & !1, src_size.1 & !1) } else { (src_size.0 & !1, src_size.1 & !1) };
            cfg.src_width = frame.width();
            cfg.src_height = frame.height();
            cfg.width = (w & !1).max(2);
            cfg.height = (h & !1).max(2);
            cfg.bitrate_kbps = abr.current_kbps();
            enc = reopen(&enc, cfg)?;
            let _ = writer.send(Message::Reconfigure { codec: enc.codec(), width: cfg.width, height: cfg.height, fps: cfg.fps });
            keyframe.store(true, Ordering::Relaxed);
            let mut g = sh.lock().unwrap();
            g.stats.width = cfg.width;
            g.stats.height = cfg.height;
            g.stats.gpu_path = format!("{}", enc.gpu_status);
        }
        if keyframe.swap(false, Ordering::Relaxed) {
            enc.request_keyframe();
        }
        last_sent = Instant::now();
        last_frame = Some(frame.clone());
        let encoded = enc.encode_captured(frame);
        match encoded {
            Ok(pkts) => {
                let mut s = sender.lock().unwrap();
                for p in pkts {
                    if let Err(e) = s.send(StreamKind::Video, p.pts_us, p.keyframe, &p.data) {
                        log::debug!("udp send: {e}");
                    }
                }
            }
            Err(e) => log::warn!("encode: {e}"),
        }
        frames += 1;
        if fps_at.elapsed() >= Duration::from_secs(1) {
            let mut g = sh.lock().unwrap();
            g.stats.fps = frames as f32 / fps_at.elapsed().as_secs_f32();
            frames = 0;
            fps_at = Instant::now();
        }
    };
    running.store(false, Ordering::Relaxed);
    cap.stop();
    writer.shutdown();
    Ok(reason)
}

/// Keyframes may go out at three times the stream bitrate, never below 20 Mbps.
fn pace_for(kbps: u32) -> u32 {
    (kbps.saturating_mul(3)).max(20_000)
}

enum Ctrl {
    Clock(zapcast_core::clock::Sample),
    Stats(f32, u32, f32),
    End(String, Option<String>),
}

fn open_encoder(cfg: EncoderConfig, viewer_hevc: bool, allow_hardware: bool, first: &zapcast_media::CapturedFrame) -> anyhow::Result<VideoEncoder> {
    #[cfg(windows)]
    {
        let pipeline = match first {
            zapcast_media::CapturedFrame::Gpu(f) => match zapcast_media::d3d11::GpuPipeline::from_frame(f) {
                Ok(p) => Some(p),
                Err(e) => {
                    log::warn!("publisher: GPU pipeline setup failed: {e}");
                    None
                }
            },
            zapcast_media::CapturedFrame::Cpu(_) => None,
        };
        VideoEncoder::open_with_gpu(cfg, viewer_hevc, allow_hardware, false, pipeline)
    }
    #[cfg(not(windows))]
    {
        let _ = first;
        VideoEncoder::open_with_gpu(cfg, viewer_hevc, allow_hardware, false, None)
    }
}

/// Reopen with the same encoder family that worked, falling back to the whole chain.
fn reopen(old: &VideoEncoder, cfg: EncoderConfig) -> anyhow::Result<VideoEncoder> {
    match old.reopen(cfg) {
        Ok(e) => Ok(e),
        Err(e) => {
            log::warn!("reopen {} failed: {e}; trying the full chain", old.candidate.ffmpeg_name);
            #[cfg(windows)]
            {
                VideoEncoder::open_with_gpu(cfg, old.codec() == zapcast_core::proto::VideoCodec::Hevc, true, false, old.gpu_pipeline())
            }
            #[cfg(not(windows))]
            {
                VideoEncoder::open(cfg, old.codec() == zapcast_core::proto::VideoCodec::Hevc, true)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};

    #[test]
    fn connect_errors_are_human_readable() {
        crate::i18n::set(crate::i18n::Lang::ZhTw);
        let timeout = connect_fail_message("客廳", &Error::from(ErrorKind::TimedOut));
        assert!(timeout.contains("防火牆"), "{timeout}");
        assert!(timeout.contains("客廳"), "{timeout}");
        assert!(!timeout.contains("os error"), "{timeout}");
        let refused = connect_fail_message("客廳", &Error::from(ErrorKind::ConnectionRefused));
        assert!(refused.contains("網段"), "{refused}");
        assert!(!refused.contains("os error"), "{refused}");
        let win = connect_fail_message("TV", &Error::other("connection timed out (os error 10060)"));
        assert!(win.contains("防火牆"), "{win}");
    }
}
