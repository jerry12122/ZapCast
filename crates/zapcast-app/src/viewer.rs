//! Viewer engine (§2.3, §5): advertises itself, accepts native casts, AirPlay and
//! Miracast, and lets the session manager decide who is on screen.
use crate::i18n::{t, tf};
use crossbeam_channel::{bounded, unbounded, Receiver, Sender, RecvTimeoutError};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zapcast_airplay::{AirPlayCodec, AirPlayEvent, AirPlayVideo, Supervisor, UxPlayConfig};
use zapcast_miracast::{
    DisconnectReason, MiracastConfig, MiracastEvent, PairingMode, Supervisor as MiracastSupervisor,
};
use zapcast_core::clock::{sample, ClockSync};
use zapcast_core::crypto::{pubkey_from_hex, pubkey_to_hex, KeyPair, SessionCrypto};
use zapcast_core::cursor::{bgra_to_rgba, CursorShape, CursorUpdate};
use zapcast_core::diagnose::UdpWatch;
use zapcast_core::keyframe::KeyframeGate;
use zapcast_core::nic::NicChoice;
use zapcast_core::pairing::{self, PinMode, TrustStore};
use zapcast_core::proto::{
    authenticated_peer_minor, compat, media_encryption_enabled, Compat, ErrorCode, Message,
    VideoCodec, PROTO_MAJOR, PROTO_MINOR,
};
use zapcast_core::session::{Action, DisplayState, MediaKind, Protocol, SessionManager, Source};
use zapcast_core::{now_us, DEFAULT_SIGNAL_PORT};
use zapcast_media::audio::{AudioPlayer, OpusDecoder};
use zapcast_media::decoder::{DecoderConfig, VideoDecoder};
use zapcast_media::VideoFrame;
use zapcast_net::discovery::{Advert, Advertiser};
use zapcast_net::signaling::{Conn, SignalError};
use zapcast_net::udp::MediaReceiver;
use zapcast_web::{CastMode, CastState, IncomingCast, IngestEvent, SendServer};

#[derive(Debug, Clone)]
pub struct ViewerConfig {
    pub device_id: String,
    pub name: String,
    pub confirm_required: bool,
    pub pin_mode: PinMode,
    pub fixed_pin: String,
    pub nic: NicChoice,
    pub trusted: TrustStore,
    /// UxPlay binary; None turns AirPlay off.
    pub uxplay: Option<std::path::PathBuf>,
    /// Start the Miracast receiver (Windows). Off on other platforms even if set.
    pub miracast: bool,
    pub advertise: bool,
    pub play_audio: bool,
    /// Take casts and phone cameras from browsers (docs/plan/web-receiver.md §11–§12).
    pub web_receive: bool,
    /// Enable hardware video decoding (D3D11VA on Windows).
    pub allow_hardware_decoding: bool,
}

/// What the standby screen shows for casting from a browser.
#[derive(Debug, Clone, Default)]
pub struct WebReceiveInfo {
    /// Guide links (plain http, with the token) per network address; the QR uses the first.
    pub urls: Vec<String>,
    /// Code to type when the page is opened without the link.
    pub code: String,
}

/// Cursor bitmap ready for the egui canvas. Pixels are RGBA.
#[derive(Debug, Clone)]
pub struct OverlayCursor {
    pub x: i32,
    pub y: i32,
    pub visible: bool,
    pub shape_id: u64,
    pub width: u32,
    pub height: u32,
    pub hotspot_x: u32,
    pub hotspot_y: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct ViewerStats {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    pub kbps: u32,
    pub loss_pct: f32,
    pub latency_ms: Option<f32>,
    pub drift_ms: Option<f32>,
    /// Decoder mode: "SW" for software, "D3D11VA" for hardware.
    pub decoder_mode: String,
    /// Reason hardware decoding was skipped, if applicable.
    pub decoder_hw_skip: Option<String>,
}

#[derive(Default)]
pub struct ViewerShared {
    pub display: Option<DisplayState>,
    pub active: Option<Source>,
    pub pending_confirm: Option<Source>,
    /// Latest decoded picture and a counter that changes with each new one.
    pub frame: Option<VideoFrame>,
    pub frame_seq: u64,
    /// Pointer drawn on top of the video when the overlay channel is active.
    pub cursor: Option<OverlayCursor>,
    pub cursor_seq: u64,
    /// Source name shown briefly when a cast starts (§2.3).
    pub overlay: Option<(String, Instant)>,
    pub stats: ViewerStats,
    pub listen: Vec<SocketAddr>,
    /// PIN to show on the standby screen in random mode while someone pairs.
    pub pairing_pin: Option<String>,
    pub airplay_pin: Option<String>,
    pub airplay_status: String,
    pub airplay_meta: (Option<String>, Option<String>),
    /// True when UxPlay draws the mirror in a window of its own instead of ZapCast.
    pub airplay_external: bool,
    /// System-generated Miracast PIN, shown while a sender is pairing.
    pub miracast_pin: Option<String>,
    pub miracast_status: String,
    /// True when Miracast pictures stay in the Windows pipeline instead of ZapCast.
    pub miracast_hosted: bool,
    /// Set when a new publisher paired: the UI saves `trusted`.
    pub trusted: TrustStore,
    pub trust_changed: bool,
    pub notice: Option<String>,
    pub web: Option<WebReceiveInfo>,
    /// TCP StartOk went out but no UDP media arrived within a short window.
    pub udp_blocked: bool,
}

/// Newer packets are already waiting, so showing this one would only add delay.
/// A viewer that never catches up still gets ten pictures a second.
fn skip_stale(backlog: usize, shown_at: Instant) -> bool {
    backlog > 0 && shown_at.elapsed() < Duration::from_millis(100)
}

/// Store the newest picture after cropping odd edges and capping a huge screen frame.
/// The UI uploads whatever size lands here, so a stable screen cast keeps one texture.
fn publish_picture(shared: &Mutex<ViewerShared>, mut picture: VideoFrame, latency_ms: Option<f32>) {
    let Some(prepared) = crate::present::prepare_rgba(picture.width, picture.height, &picture.data)
    else {
        return;
    };
    if let Some(data) = prepared.data {
        picture.width = prepared.width;
        picture.height = prepared.height;
        picture.stride = prepared.width as usize * 4;
        picture.data = data;
    }
    let mut s = shared.lock().unwrap();
    s.stats.width = picture.width;
    s.stats.height = picture.height;
    if let Some(lat) = latency_ms {
        s.stats.latency_ms = Some(lat);
    }
    s.frame = Some(picture);
    s.frame_seq += 1;
}

enum ConnCmd {
    Present,
    Reject(String),
    Preempt(String),
}

struct Inner {
    cfg: Mutex<ViewerConfig>,
    manager: Mutex<SessionManager>,
    shared: Arc<Mutex<ViewerShared>>,
    conns: Mutex<HashMap<u64, Sender<ConnCmd>>>,
    next_id: AtomicU64,
    airplay: Mutex<Option<Supervisor>>,
    airplay_source: Mutex<Option<u64>>,
    /// UxPlay did not start; the event loop tries again.
    airplay_down: AtomicBool,
    miracast: Mutex<Option<MiracastSupervisor>>,
    miracast_source: Mutex<Option<u64>>,
    /// AirPlay restarts (`taskkill`, wait, spawn) are queued here so the UI
    /// thread and the session threads never wait on uxplay-windows.
    airplay_kick: Sender<()>,
    advert: Mutex<Option<Advertiser>>,
    audio: Mutex<Option<AudioPlayer>>,
    ips: Mutex<HashSet<IpAddr>>,
    web: Mutex<Option<Arc<SendServer>>>,
    stop: AtomicBool,
}

pub struct Viewer {
    inner: Arc<Inner>,
    pub shared: Arc<Mutex<ViewerShared>>,
}

impl Viewer {
    pub fn start(cfg: ViewerConfig) -> anyhow::Result<Self> {
        let shared = Arc::new(Mutex::new(ViewerShared {
            trusted: cfg.trusted.clone(),
            display: Some(DisplayState::Idle),
            ..Default::default()
        }));
        let (airplay_kick, kick_rx) = unbounded();
        let inner = Arc::new(Inner {
            manager: Mutex::new(SessionManager::new(cfg.confirm_required)),
            cfg: Mutex::new(cfg),
            shared: shared.clone(),
            conns: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            airplay: Mutex::new(None),
            airplay_source: Mutex::new(None),
            airplay_down: AtomicBool::new(false),
            miracast: Mutex::new(None),
            miracast_source: Mutex::new(None),
            airplay_kick,
            advert: Mutex::new(None),
            audio: Mutex::new(None),
            ips: Mutex::new(HashSet::new()),
            web: Mutex::new(None),
            stop: AtomicBool::new(false),
        });
        inner.bind()?;
        inner.start_web();
        let i2 = inner.clone();
        std::thread::Builder::new()
            .name("viewer-nic-watch".into())
            .spawn(move || i2.watch_interfaces())?;
        let kick_inner = inner.clone();
        std::thread::Builder::new()
            .name("airplay-kick".into())
            .spawn(move || kick_inner.airplay_kick_loop(kick_rx))?;
        inner.start_airplay();
        inner.start_miracast();
        Ok(Viewer { inner, shared })
    }

    pub fn answer_confirm(&self, id: u64, accept: bool) {
        self.inner.shared.lock().unwrap().pending_confirm = None;
        let pending_miracast = self
            .inner
            .manager
            .lock()
            .unwrap()
            .state()
            .clone();
        let acts = self.inner.manager.lock().unwrap().answer(id, accept);
        if matches!(pending_miracast, zapcast_core::session::State::Pending { request, .. } if request.protocol == Protocol::Miracast && request.id == id)
        {
            if let Some(m) = self.inner.miracast.lock().unwrap().as_ref() {
                m.answer(accept);
            }
        }
        self.inner.apply(acts);
    }

    /// Settings that can change without restarting the viewer.
    pub fn update(&self, confirm_required: bool, trusted: TrustStore) {
        self.inner.manager.lock().unwrap().confirm_required = confirm_required;
        let mut c = self.inner.cfg.lock().unwrap();
        c.confirm_required = confirm_required;
        c.trusted = trusted.clone();
        self.inner.shared.lock().unwrap().trusted = trusted;
    }

    /// Stop showing the current cast; the sender is told this side ended it.
    pub fn end_active(&self) {
        let active = self.inner.manager.lock().unwrap().active().cloned();
        if let Some(src) = active {
            match src.protocol {
                Protocol::Native | Protocol::Web => self
                    .inner
                    .send_conn(src.id, ConnCmd::Reject(t("對方結束了接收").into())),
                Protocol::AirPlay => self.inner.kick_airplay(),
                Protocol::Miracast => self.inner.kick_miracast(),
            }
        }
    }

    pub fn listen_addrs(&self) -> Vec<SocketAddr> {
        self.shared.lock().unwrap().listen.clone()
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::Relaxed);
        if let Some(a) = self.inner.airplay.lock().unwrap().take() {
            a.stop();
        }
        if let Some(m) = self.inner.miracast.lock().unwrap().take() {
            m.stop();
        }
        for (_, tx) in self.inner.conns.lock().unwrap().drain() {
            let _ = tx.send(ConnCmd::Reject("viewer closed".into()));
        }
        self.inner.advert.lock().unwrap().take();
        if let Some(w) = self.inner.web.lock().unwrap().take() {
            w.close_all();
        }
    }
}

impl Inner {
    fn bind(self: &Arc<Self>) -> anyhow::Result<()> {
        let cfg = self.cfg.lock().unwrap().clone();
        let ifaces = zapcast_net::selected_interfaces(&cfg.nic);
        let ips: Vec<IpAddr> = if ifaces.is_empty() {
            vec![IpAddr::from([127, 0, 0, 1])]
        } else {
            ifaces.iter().map(|i| i.ip).collect()
        };
        // Publish the IP set before any accept loop starts: a loop whose IP isn't
        // in the set exits at once, which left multi-adapter hosts unreachable.
        *self.ips.lock().unwrap() = ips.iter().copied().collect();
        let mut listen = Vec::new();
        let mut port = DEFAULT_SIGNAL_PORT;
        for ip in &ips {
            let l = zapcast_net::signaling::listen(*ip, port)?;
            port = l.local_addr()?.port();
            listen.push(l.local_addr()?);
            let me = self.clone();
            std::thread::Builder::new()
                .name("viewer-accept".into())
                .spawn(move || me.accept_loop(l))?;
        }
        self.shared.lock().unwrap().listen = listen.clone();
        if cfg.advertise {
            let bound: Vec<IpAddr> = listen.iter().map(|a| a.ip()).collect();
            let mut adv = Advertiser::with_bound(ifaces, bound)?;
            adv.publish(&self.advert(port))?;
            *self.advert.lock().unwrap() = Some(adv);
        }
        Ok(())
    }

    fn advert(&self, port: u16) -> Advert {
        let cfg = self.cfg.lock().unwrap();
        let busy_by = self
            .manager
            .lock()
            .unwrap()
            .active()
            .map(|s| s.name.clone());
        Advert {
            device_id: cfg.device_id.clone(),
            name: cfg.name.clone(),
            port,
            caps: crate::local_caps(),
            busy_by,
            pin_required: cfg.pin_mode != PinMode::Off,
            airplay: cfg.uxplay.is_some(),
            display: Some(zapcast_core::vdd::format_disp_txt(zapcast_media::vdd::local_display_mode())),
        }
    }

    fn republish(&self) {
        let port = self
            .shared
            .lock()
            .unwrap()
            .listen
            .first()
            .map(|a| a.port())
            .unwrap_or(DEFAULT_SIGNAL_PORT);
        let ad = self.advert(port);
        if let Some(a) = self.advert.lock().unwrap().as_mut() {
            let _ = a.publish(&ad);
        }
    }

    /// Re-bind when the network changes (cable unplugged, Wi-Fi switched) (§12.1).
    fn watch_interfaces(self: Arc<Self>) {
        while !self.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(5));
            let nic = self.cfg.lock().unwrap().nic.clone();
            let now: HashSet<IpAddr> = zapcast_net::selected_interfaces(&nic)
                .iter()
                .map(|i| i.ip)
                .collect();
            let before = self.ips.lock().unwrap().clone();
            if !now.is_empty() && now != before {
                log::info!("network changed: {before:?} -> {now:?}");
                self.advert.lock().unwrap().take();
                *self.ips.lock().unwrap() = now; // accept loops on dropped IPs exit by themselves
                if let Err(e) = self.bind() {
                    self.shared.lock().unwrap().notice =
                        Some(tf("網路變更後重新綁定失敗：{e}", &[("e", &e)]));
                }
            }
        }
    }

    fn accept_loop(self: Arc<Self>, l: TcpListener) {
        let _ = l.set_nonblocking(true);
        let ip = l.local_addr().map(|a| a.ip()).ok();
        while !self.stop.load(Ordering::Relaxed) {
            if let Some(ip) = ip {
                if !self.ips.lock().unwrap().contains(&ip) {
                    break;
                }
            }
            match l.accept() {
                Ok((s, _)) => {
                    let _ = s.set_nonblocking(false);
                    let me = self.clone();
                    std::thread::Builder::new()
                        .name("viewer-conn".into())
                        .spawn(move || {
                            if let Ok(c) = Conn::new(s) {
                                if let Err(e) = me.clone().handle(c) {
                                    log::info!("connection ended: {e}");
                                }
                            }
                        })
                        .ok();
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    fn apply(&self, acts: Vec<Action>) {
        let mut changed = false;
        for a in acts {
            match a {
                Action::Preempt { old, by } => {
                    changed = true;
                    match old.protocol {
                        Protocol::Native | Protocol::Web => {
                            self.send_conn(old.id, ConnCmd::Preempt(by))
                        }
                        Protocol::AirPlay => self.kick_airplay(),
                        Protocol::Miracast => self.kick_miracast(),
                    }
                }
                Action::Present(src) => {
                    changed = true;
                    {
                        let mut s = self.shared.lock().unwrap();
                        s.overlay = Some((src.name.clone(), Instant::now()));
                        // Keep the last picture until the new source produces one.
                        // Clearing it drops the egui texture and flashes the standby screen.
                        s.cursor = None;
                        s.cursor_seq += 1;
                        s.stats = ViewerStats::default();
                        s.udp_blocked = false;
                    }
                    if let Some(p) = self.audio.lock().unwrap().as_ref() {
                        p.clear();
                    }
                    if matches!(src.protocol, Protocol::Native | Protocol::Web) {
                        self.send_conn(src.id, ConnCmd::Present);
                    }
                    if src.protocol == Protocol::Miracast {
                        if let Some(m) = self.miracast.lock().unwrap().as_ref() {
                            m.answer(true);
                        }
                    }
                }
                Action::AskConfirm(src) => self.shared.lock().unwrap().pending_confirm = Some(src),
                Action::Reject(src) => match src.protocol {
                    Protocol::Native | Protocol::Web => {
                        self.send_conn(src.id, ConnCmd::Reject(t("對方拒絕投影").into()))
                    }
                    Protocol::AirPlay => self.kick_airplay(),
                    Protocol::Miracast => {
                        if let Some(m) = self.miracast.lock().unwrap().as_ref() {
                            m.answer(false);
                        }
                        self.kick_miracast();
                    }
                },
                Action::ShowStandby => {
                    changed = true;
                    let mut s = self.shared.lock().unwrap();
                    s.frame = None;
                    s.cursor = None;
                    s.cursor_seq += 1;
                    s.airplay_meta = (None, None);
                    s.miracast_pin = None;
                    s.miracast_hosted = false;
                    s.udp_blocked = false;
                }
            }
        }
        {
            let m = self.manager.lock().unwrap();
            let mut s = self.shared.lock().unwrap();
            s.display = Some(m.display_state());
            s.active = m.active().cloned();
            if !matches!(m.state(), zapcast_core::session::State::Pending { .. }) {
                s.pending_confirm = None;
            }
        }
        if changed {
            self.republish();
        }
    }

    fn send_conn(&self, id: u64, cmd: ConnCmd) {
        if let Some(tx) = self.conns.lock().unwrap().get(&id) {
            let _ = tx.send(cmd);
        }
    }

    fn audio_player(&self) -> Option<AudioPlayer> {
        if !self.cfg.lock().unwrap().play_audio {
            return None;
        }
        let mut g = self.audio.lock().unwrap();
        if g.is_none() {
            match AudioPlayer::start() {
                Ok(p) => *g = Some(p),
                Err(e) => log::warn!("audio output unavailable: {e}"),
            }
        }
        g.clone()
    }

    /// Native protocol connection: handshake, pairing, then the session.
    fn handle(self: Arc<Self>, mut conn: Conn) -> Result<(), SignalError> {
        conn.set_read_timeout(Some(Duration::from_secs(10)))?;
        let Message::Hello {
            proto_major,
            proto_minor,
            device_id,
            name,
            caps,
        } = conn.recv()?
        else {
            return Err(SignalError::BadMessage("expected hello".into()));
        };
        if compat((PROTO_MAJOR, PROTO_MINOR), (proto_major, proto_minor)) == Compat::Incompatible {
            conn.send(Message::Error {
                code: ErrorCode::VersionIncompatible,
                message: format!("viewer speaks v{PROTO_MAJOR}, publisher v{proto_major}"),
            })?;
            return Ok(());
        }
        let cfg = self.cfg.lock().unwrap().clone();
        // Pairing / authentication (§12.13). Keep the pairing key for media-key binding.
        let mut pairing_key: Option<[u8; 32]> = None;
        if cfg.pin_mode != PinMode::Off {
            let known = if cfg.pin_mode == PinMode::Fixed {
                cfg.trusted.key(&device_id)
            } else {
                None
            };
            if let Some(key) = known {
                let nonce = pairing::random_nonce();
                conn.send(Message::Welcome {
                    proto_major: PROTO_MAJOR,
                    proto_minor: PROTO_MINOR,
                    name: cfg.name.clone(),
                    caps: crate::local_caps(),
                    pair_nonce: None,
                    auth_nonce: Some(nonce.clone()),
                })?;
                conn.set_auth(key, nonce);
                pairing_key = Some(key);
            } else {
                let pin = if cfg.pin_mode == PinMode::Random {
                    pairing::random_pin()
                } else {
                    cfg.fixed_pin.clone()
                };
                if cfg.pin_mode == PinMode::Random {
                    self.shared.lock().unwrap().pairing_pin = Some(pin.clone());
                }
                let nonce = pairing::random_nonce();
                conn.send(Message::Welcome {
                    proto_major: PROTO_MAJOR,
                    proto_minor: PROTO_MINOR,
                    name: cfg.name.clone(),
                    caps: crate::local_caps(),
                    pair_nonce: Some(nonce.clone()),
                    auth_nonce: None,
                })?;
                conn.set_read_timeout(Some(Duration::from_secs(120)))?;
                let res = conn.recv();
                self.shared.lock().unwrap().pairing_pin = None;
                let Message::Pair { proof, .. } = res? else {
                    return Err(SignalError::BadMessage("expected pair".into()));
                };
                match pairing::verify_proof(&pin, &nonce, &device_id, &proof) {
                    Some(key) => {
                        conn.send(Message::PairResult { ok: true })?;
                        conn.set_auth(key, nonce);
                        pairing_key = Some(key);
                        if cfg.pin_mode == PinMode::Fixed {
                            let mut s = self.shared.lock().unwrap();
                            s.trusted.insert(&device_id, &name, &key);
                            s.trust_changed = true;
                            self.cfg.lock().unwrap().trusted = s.trusted.clone();
                        }
                    }
                    None => {
                        conn.send(Message::PairResult { ok: false })?;
                        return Ok(());
                    }
                }
            }
        } else {
            conn.send(Message::Welcome {
                proto_major: PROTO_MAJOR,
                proto_minor: PROTO_MINOR,
                name: cfg.name.clone(),
                caps: crate::local_caps(),
                pair_nonce: None,
                auth_nonce: None,
            })?;
        }
        conn.set_read_timeout(Some(Duration::from_secs(30)))?;
        let (codec, audio, start_minor) = loop {
            match conn.recv()? {
                Message::Start {
                    codec,
                    audio,
                    proto_minor,
                    ..
                } => break (codec, audio, proto_minor),
                Message::Ping { t1 } => conn.send(Message::Pong {
                    t1,
                    t2: now_us(),
                    t3: now_us(),
                })?,
                Message::Stop => return Ok(()),
                other => log::debug!("ignored before start: {other:?}"),
            }
        };
        if !caps.iter().any(|c| c == codec.cap_name())
            && !crate::local_caps().iter().any(|c| c == codec.cap_name())
        {
            conn.send(Message::Error {
                code: ErrorCode::CodecUnsupported,
                message: format!("{codec:?}"),
            })?;
            return Ok(());
        }
        // hello caps are unauthenticated. After pairing, Start is signed, so a 1.1
        // publisher must encrypt even if `enc-v1` was stripped from hello.
        let peer_minor = authenticated_peer_minor(proto_minor, start_minor);
        let use_encryption = media_encryption_enabled(
            pairing_key.is_some(),
            PROTO_MINOR,
            peer_minor,
            &caps,
            &crate::local_caps(),
        );
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = bounded::<ConnCmd>(8);
        self.conns.lock().unwrap().insert(id, tx);
        let result = self.clone().session(
            conn,
            id,
            name,
            codec,
            audio,
            rx,
            use_encryption,
            pairing_key,
        );
        self.conns.lock().unwrap().remove(&id);
        let acts = self.manager.lock().unwrap().ended(id);
        self.apply(acts);
        result
    }

    fn session(
        self: Arc<Self>,
        mut conn: Conn,
        id: u64,
        name: String,
        codec: VideoCodec,
        audio: bool,
        rx: Receiver<ConnCmd>,
        use_encryption: bool,
        pairing_key: Option<[u8; 32]>,
    ) -> Result<(), SignalError> {
        let src = Source {
            id,
            protocol: Protocol::Native,
            kind: MediaKind::Mirror,
            name: name.clone(),
        };
        let acts = self.manager.lock().unwrap().request(src);
        self.apply(acts);
        // Wait for the decision (instant unless the user must confirm).
        conn.set_read_timeout(Some(Duration::from_millis(200)))?;
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match rx.try_recv() {
                Ok(ConnCmd::Present) => break,
                Ok(ConnCmd::Reject(r)) => {
                    conn.send(Message::Rejected { reason: r })?;
                    return Ok(());
                }
                Ok(ConnCmd::Preempt(by)) => {
                    conn.send(Message::Preempted { by })?;
                    return Ok(());
                }
                Err(_) => {}
            }
            if Instant::now() > deadline {
                conn.send(Message::Rejected {
                    reason: t("對方沒有回應").into(),
                })?;
                return Ok(());
            }
            match conn.recv() {
                Ok(Message::Stop) => return Ok(()),
                Ok(Message::Ping { t1 }) => conn.send(Message::Pong {
                    t1,
                    t2: now_us(),
                    t3: now_us(),
                })?,
                Ok(_) => {}
                Err(SignalError::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        let local_ip = conn_local_ip(&conn);
        let session_id: u32 = rand::random();
        // When encryption is negotiated, hold UDP until the session key is attached
        // so early ciphertext is never treated as plaintext, then decrypt it.
        let media = if use_encryption {
            MediaReceiver::bind_awaiting_crypto(local_ip, session_id)
        } else {
            MediaReceiver::bind(local_ip, session_id)
        }
        .map_err(SignalError::Io)?;

        let gate = Arc::new(Mutex::new(KeyframeGate::default()));
        let codec_now = Arc::new(Mutex::new(codec));
        let running = Arc::new(AtomicBool::new(true));
        let clock = Arc::new(Mutex::new(ClockSync::default()));
        let decoded = Arc::new(AtomicU64::new(0));
        let player = if audio { self.audio_player() } else { None };
        let allow_hw_decode = self.cfg.lock().unwrap().allow_hardware_decoding;
        // Start decode before the encryption handshake finishes so the first
        // keyframe can be shown as soon as the session key is installed.
        spawn_media_threads(
            &media,
            self.shared.clone(),
            gate.clone(),
            codec_now.clone(),
            running.clone(),
            clock.clone(),
            decoded.clone(),
            player.clone(),
            allow_hw_decode,
        );
        self.shared.lock().unwrap().stats.codec = codec.cap_name().to_uppercase();

        if use_encryption {
            let our_keypair = KeyPair::generate();
            let our_pubkey_hex = pubkey_to_hex(&our_keypair.public_bytes());
            conn.send(Message::StartOk {
                udp_port: media.port,
                session_id,
                enc_pubkey: Some(our_pubkey_hex),
                proto_minor: Some(PROTO_MINOR),
            })?;

            conn.set_read_timeout(Some(Duration::from_millis(500)))?;
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut attached = false;
            while Instant::now() < deadline {
                match conn.recv() {
                    Ok(Message::EncryptionReady { pubkey }) => {
                        let Some(pub_pubkey) = pubkey_from_hex(&pubkey) else {
                            running.store(false, Ordering::Relaxed);
                            conn.send(Message::Error {
                                code: ErrorCode::AuthFailed,
                                message: "invalid encryption public key".into(),
                            })?;
                            return Ok(());
                        };
                        let shared_secret = match our_keypair.diffie_hellman(&pub_pubkey) {
                            Ok(s) => s,
                            Err(_) => {
                                running.store(false, Ordering::Relaxed);
                                conn.send(Message::Error {
                                    code: ErrorCode::AuthFailed,
                                    message: "weak encryption public key".into(),
                                })?;
                                return Ok(());
                            }
                        };
                        let crypto =
                            SessionCrypto::derive(&shared_secret, session_id, pairing_key.as_ref());
                        media.set_crypto(crypto);
                        log::info!("media encryption enabled (ChaCha20-Poly1305)");
                        attached = true;
                        break;
                    }
                    Ok(Message::Stop) => {
                        running.store(false, Ordering::Relaxed);
                        return Ok(());
                    }
                    Ok(Message::Ping { t1 }) => conn.send(Message::Pong {
                        t1,
                        t2: now_us(),
                        t3: now_us(),
                    })?,
                    Ok(_) => {}
                    Err(SignalError::Io(e))
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(e) => {
                        running.store(false, Ordering::Relaxed);
                        return Err(e);
                    }
                }
            }
            if !attached {
                running.store(false, Ordering::Relaxed);
                conn.send(Message::Error {
                    code: ErrorCode::AuthFailed,
                    message: "media encryption handshake timed out".into(),
                })?;
                return Ok(());
            }
            // Tell the publisher the key is installed; it waits for this before
            // sending the first encrypted keyframe.
            conn.send(Message::Ping { t1: now_us() })?;
            conn.set_read_timeout(Some(Duration::from_millis(200)))?;
        } else {
            conn.send(Message::StartOk {
                udp_port: media.port,
                session_id,
                enc_pubkey: None,
                proto_minor: Some(PROTO_MINOR),
            })?;
        }
        let mut udp_watch = UdpWatch::start(Instant::now());
        let mut udp_warned = false;

        let mut last_stats = Instant::now();
        let mut last_ping = Instant::now() - Duration::from_secs(10);
        let mut last_heard = Instant::now();
        let mut frames_at = 0u64;
        let result = loop {
            if self.stop.load(Ordering::Relaxed) {
                break Ok(());
            }
            if let Ok(cmd) = rx.try_recv() {
                match cmd {
                    ConnCmd::Preempt(by) => {
                        let _ = conn.send(Message::Preempted { by });
                        break Ok(());
                    }
                    ConnCmd::Reject(r) => {
                        let _ = conn.send(Message::Rejected { reason: r });
                        break Ok(());
                    }
                    ConnCmd::Present => {}
                }
            }
            if !self.ips.lock().unwrap().contains(&local_ip) && !local_ip.is_loopback() {
                break Err(SignalError::BadMessage(
                    "network interface went away".into(),
                ));
            }
            let now = Instant::now();
            if media.packets_received() > 0 {
                udp_watch.on_media();
                if udp_warned {
                    udp_warned = false;
                    self.shared.lock().unwrap().udp_blocked = false;
                }
            } else if !udp_warned && udp_watch.udp_blocked(now) {
                udp_warned = true;
                let hint = t("TCP 已連上，但一直沒收到畫面資料。UDP 媒體流量可能被 Windows 防火牆或路由器擋住了。請在接收端允許 ZapCast 的 UDP，並確認兩台在同一個區網。");
                log::warn!("no UDP media after StartOk; possible firewall or router block");
                let mut s = self.shared.lock().unwrap();
                s.udp_blocked = true;
                s.notice = Some(hint.into());
            }
            if now.duration_since(last_ping) >= Duration::from_secs(2) {
                last_ping = now;
                conn.send(Message::Ping { t1: now_us() })?;
            }
            if now.duration_since(last_stats) >= Duration::from_secs(1) {
                let dt = now.duration_since(last_stats).as_secs_f32();
                last_stats = now;
                let st = media.take_stats();
                let total = decoded.load(Ordering::Relaxed);
                let fps = (total - frames_at) as f32 / dt;
                frames_at = total;
                let kbps = (st.bytes as f32 * 8.0 / 1000.0 / dt) as u32;
                let loss = st.video_loss.loss_pct();
                {
                    let mut g = gate.lock().unwrap();
                    if st.frames_dropped > 0 {
                        g.on_damage(now_us() / 1000);
                    }
                    if g.poll(now_us() / 1000, st.keyframe_lost) {
                        conn.send(Message::KeyframeRequest)?;
                    }
                }
                conn.send(Message::Stats {
                    loss_pct: loss,
                    recv_kbps: kbps,
                    fps,
                })?;
                let drift = player.as_ref().map(|p| p.drift_us() as f32 / 1000.0);
                let mut s = self.shared.lock().unwrap();
                s.stats.fps = fps;
                s.stats.kbps = kbps;
                s.stats.loss_pct = loss;
                s.stats.drift_ms = drift;
            } else {
                // KeyframeGate also fires between stats ticks when a picture stays broken.
                let mut g = gate.lock().unwrap();
                if g.poll(now_us() / 1000, false) {
                    drop(g);
                    conn.send(Message::KeyframeRequest)?;
                }
            }
            match conn.recv() {
                Ok(msg) => {
                    last_heard = Instant::now();
                    match msg {
                        Message::Stop | Message::SourceEnded => break Ok(()),
                        Message::Ping { t1 } => conn.send(Message::Pong {
                            t1,
                            t2: now_us(),
                            t3: now_us(),
                        })?,
                        Message::Pong { t1, t2, t3 } => {
                            let mut c = clock.lock().unwrap();
                            c.add(sample(t1, t2, t3, now_us()));
                            c.tick(2.0);
                        }
                        Message::Reconfigure { codec, .. } => {
                            *codec_now.lock().unwrap() = codec;
                            self.shared.lock().unwrap().stats.codec =
                                codec.cap_name().to_uppercase();
                        }
                        other => log::debug!("viewer ignored {other:?}"),
                    }
                }
                Err(SignalError::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    // Publisher pings every second; 5 s of silence means it slept or left (§12.7).
                    if last_heard.elapsed() > Duration::from_secs(5) {
                        break Err(SignalError::Closed);
                    }
                }
                Err(e) => break Err(e),
            }
        };
        running.store(false, Ordering::Relaxed);
        {
            let mut s = self.shared.lock().unwrap();
            s.cursor = None;
            s.cursor_seq += 1;
        }
        result
    }

    /// Serve the browser send page when turned on in settings.
    fn start_web(self: &Arc<Self>) {
        let cfg = self.cfg.lock().unwrap().clone();
        if !cfg.web_receive {
            return;
        }
        let ips: Vec<IpAddr> = self
            .ips
            .lock()
            .unwrap()
            .iter()
            .copied()
            .filter(|ip| !ip.is_unspecified())
            .collect();
        // A fixed PIN doubles as the browser code, so people only learn one number.
        let code = (cfg.pin_mode == PinMode::Fixed && !cfg.fixed_pin.trim().is_empty())
            .then(|| cfg.fixed_pin.trim().to_string());
        let dir = crate::settings::config_dir().join("web");
        match SendServer::start(
            &cfg.name,
            code,
            &dir,
            &ips,
            zapcast_web::SEND_HTTP_PORT,
            zapcast_web::SEND_HTTPS_PORT,
        ) {
            Ok(srv) => {
                let srv = Arc::new(srv);
                let mut sorted = ips.clone();
                sorted.sort_by_key(|ip| (ip.is_loopback(), *ip));
                let urls = sorted.iter().map(|ip| srv.guide_url(*ip)).collect();
                self.shared.lock().unwrap().web = Some(WebReceiveInfo {
                    urls,
                    code: srv.access.code().to_string(),
                });
                *self.web.lock().unwrap() = Some(srv.clone());
                let me = self.clone();
                std::thread::Builder::new()
                    .name("viewer-web".into())
                    .spawn(move || me.web_loop(srv))
                    .ok();
            }
            Err(e) => {
                log::warn!("web receive: {e}");
                self.shared.lock().unwrap().notice =
                    Some(tf("網頁投影無法啟動：{e}", &[("e", &e)]));
            }
        }
    }

    fn web_loop(self: Arc<Self>, srv: Arc<SendServer>) {
        while !self.stop.load(Ordering::Relaxed) {
            let Ok(cast) = srv.incoming.recv_timeout(Duration::from_millis(300)) else {
                continue;
            };
            let me = self.clone();
            std::thread::Builder::new()
                .name("viewer-web-cast".into())
                .spawn(move || me.handle_web(cast))
                .ok();
        }
    }

    /// One browser cast or camera: ask the session manager, then decode what it sends.
    fn handle_web(self: Arc<Self>, cast: IncomingCast) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let base = if cast.name.is_empty() {
            t("瀏覽器").to_string()
        } else {
            cast.name.clone()
        };
        let name = match cast.mode {
            CastMode::Camera => tf("{name} 的鏡頭", &[("name", &base)]),
            CastMode::Screen => base,
        };
        let (tx, rx) = bounded::<ConnCmd>(8);
        self.conns.lock().unwrap().insert(id, tx);
        let src = Source {
            id,
            protocol: Protocol::Web,
            kind: MediaKind::Mirror,
            name: name.clone(),
        };
        let acts = self.manager.lock().unwrap().request(src);
        self.apply(acts);
        let end = self.clone().web_session(&cast, &rx);
        {
            let mut s = cast.state.lock().unwrap();
            if !s.is_over() {
                *s = end;
            }
        }
        cast.ingest.close();
        self.conns.lock().unwrap().remove(&id);
        let acts = self.manager.lock().unwrap().ended(id);
        self.apply(acts);
    }

    /// Returns how the cast ended, for the browser.
    fn web_session(self: Arc<Self>, cast: &IncomingCast, rx: &Receiver<ConnCmd>) -> CastState {
        let ended = |r: &str| CastState::Ended(r.to_string());
        // Wait for the decision; drop media meanwhile.
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match rx.try_recv() {
                Ok(ConnCmd::Present) => break,
                Ok(ConnCmd::Reject(r)) => return CastState::Rejected(r),
                Ok(ConnCmd::Preempt(by)) => return ended(&tf("已被 {by} 搶佔", &[("by", &by)])),
                Err(_) => {}
            }
            if self.stop.load(Ordering::Relaxed) {
                return ended(t("接收端已關閉"));
            }
            if Instant::now() > deadline {
                return CastState::Rejected(t("對方沒有回應").into());
            }
            if cast.state.lock().unwrap().is_over() {
                return ended("");
            }
            if let Ok(IngestEvent::Closed) =
                cast.ingest.events.recv_timeout(Duration::from_millis(100))
            {
                return ended("");
            }
        }
        *cast.state.lock().unwrap() = CastState::Live;
        cast.ingest.request_keyframe();
        let player = if cast.audio {
            self.audio_player()
        } else {
            None
        };
        let allow_hw_decode = self.cfg.lock().unwrap().allow_hardware_decoding;
        let dec_cfg = DecoderConfig {
            allow_hardware: allow_hw_decode,
            allow_reorder: true,
        };
        let mut dec = match VideoDecoder::with_config(VideoCodec::H264, &dec_cfg) {
            Ok(d) => d,
            Err(e) => return ended(&e.to_string()),
        };
        {
            let mut s = self.shared.lock().unwrap();
            s.stats.decoder_mode = dec.mode.short_name().to_string();
            s.stats.decoder_hw_skip = dec.hw_skip_reason.clone();
        }
        let mut opus = if player.is_some() {
            OpusDecoder::new().ok()
        } else {
            None
        };
        self.shared.lock().unwrap().stats.codec = "H264 (WebRTC)".into();
        let (mut frames, mut bytes) = (0u32, 0usize);
        let mut tick = Instant::now();
        let mut waiting_key = true;
        let mut last_pts = None;
        loop {
            if let Ok(cmd) = rx.try_recv() {
                match cmd {
                    ConnCmd::Preempt(by) => return ended(&tf("已被 {by} 搶佔", &[("by", &by)])),
                    ConnCmd::Reject(r) => return CastState::Rejected(r),
                    ConnCmd::Present => {}
                }
            }
            if self.stop.load(Ordering::Relaxed) {
                return ended(t("接收端已關閉"));
            }
            if cast.state.lock().unwrap().is_over() {
                return ended("");
            }
            match cast.ingest.events.recv_timeout(Duration::from_millis(200)) {
                Ok(IngestEvent::Video {
                    data,
                    keyframe,
                    pts_us,
                    rtp_us,
                }) => {
                    bytes += data.len();
                    if waiting_key && !keyframe {
                        continue;
                    }
                    waiting_key = false;
                    // RTP time is presentation order. Arrival time stays on the picture for A/V sync.
                    match dec.decode(&data, rtp_us) {
                        Ok(pics) => {
                            if dec.take_need_keyframe() {
                                waiting_key = true;
                                cast.ingest.request_keyframe();
                                let mut s = self.shared.lock().unwrap();
                                s.stats.decoder_mode = dec.mode.short_name().to_string();
                                s.stats.decoder_hw_skip = dec.hw_skip_reason.clone();
                            }
                            if let Some(mut p) = crate::present::newest_in_order(
                                pics,
                                |pic| pic.pts_us,
                                &mut last_pts,
                            ) {
                                // Keep the decoder presentation time for ordering; arrival time is only for A/V sync.
                                let arrival = pts_us;
                                p.pts_us = arrival;
                                if let Some(pl) = &player {
                                    pl.video_shown(p.pts_us);
                                }
                                frames += 1;
                                publish_picture(&self.shared, p, None);
                            }
                        }
                        Err(e) => {
                            log::debug!("web decode error: {e}");
                            waiting_key = true;
                            cast.ingest.request_keyframe();
                        }
                    }
                }
                Ok(IngestEvent::Audio { data, pts_us }) => {
                    bytes += data.len();
                    if let (Some(pl), Some(d)) = (&player, opus.as_mut()) {
                        if let Ok(pcm) = d.decode(&data) {
                            pl.push(pts_us, pcm);
                        }
                    }
                }
                Ok(IngestEvent::Closed) => {
                    if let Some(mut p) = crate::present::newest_in_order(
                        dec.flush(),
                        |pic| pic.pts_us,
                        &mut last_pts,
                    ) {
                        p.pts_us = now_us();
                        let mut s = self.shared.lock().unwrap();
                        s.frame = Some(p);
                        s.frame_seq += 1;
                    }
                    return ended("");
                }
                Ok(IngestEvent::Connected) | Err(_) => {}
            }
            let dt = tick.elapsed();
            if dt >= Duration::from_secs(1) {
                let secs = dt.as_secs_f32();
                let drift = player.as_ref().map(|p| p.drift_us() as f32 / 1000.0);
                let mut s = self.shared.lock().unwrap();
                s.stats.fps = frames as f32 / secs;
                s.stats.kbps = (bytes as f32 * 8.0 / 1000.0 / secs) as u32;
                s.stats.drift_ms = drift;
                s.stats.latency_ms = None;
                s.stats.loss_pct = 0.0;
                frames = 0;
                bytes = 0;
                tick = Instant::now();
            }
        }
    }

    fn start_airplay(self: &Arc<Self>) {
        let cfg = self.cfg.lock().unwrap().clone();
        let Some(bin) = cfg.uxplay.clone() else {
            self.shared.lock().unwrap().airplay_status = t("AirPlay 未啟用").into();
            return;
        };
        let mut ux = UxPlayConfig::new(bin, cfg.name.clone());
        ux.register_file = Some(crate::settings::config_dir().join("uxplay-register.txt"));
        ux.pin = match cfg.pin_mode {
            PinMode::Off => None,
            PinMode::Fixed => Some(cfg.fixed_pin.clone()),
            PinMode::Random => Some(pairing::random_pin()),
        };
        self.shared.lock().unwrap().airplay_pin = if cfg.pin_mode == PinMode::Random {
            ux.pin.clone()
        } else {
            None
        };
        let sup = Supervisor::new(ux);
        let events = sup.events();
        self.shared.lock().unwrap().airplay_external = !sup.shows_video_in_zapcast();
        if sup.shows_video_in_zapcast() {
            let (me, video) = (self.clone(), sup.video());
            std::thread::Builder::new()
                .name("airplay-decode".into())
                .spawn(move || me.airplay_video_loop(video))
                .ok();
        }
        match sup.start() {
            Ok(()) => self.shared.lock().unwrap().airplay_status = t("AirPlay 等待連線").into(),
            Err(e) => {
                log::warn!("AirPlay start failed: {e}");
                self.shared.lock().unwrap().airplay_status =
                    tf("AirPlay 無法啟動：{e}", &[("e", &e)]);
                self.airplay_down.store(true, Ordering::Relaxed);
            }
        }
        *self.airplay.lock().unwrap() = Some(sup);
        let me = self.clone();
        std::thread::Builder::new()
            .name("airplay-events".into())
            .spawn(move || me.airplay_loop(events))
            .ok();
    }

    /// Decode AirPlay mirror pictures and show them while AirPlay is the active source.
    /// An iPhone sends a keyframe only when a mirror starts or turns, so decoding goes on
    /// even while the cast waits for the "accept?" answer.
    fn airplay_video_loop(self: Arc<Self>, video: Receiver<AirPlayVideo>) {
        let mut dec: Option<(AirPlayCodec, VideoDecoder)> = None;
        let mut ended_at: Option<Instant> = None;
        // The newest picture while the cast is not on screen yet. A phone showing a still
        // page sends nothing more, so this is what the user sees after "accept".
        let mut held: Option<VideoFrame> = None;
        let mut shown_at = Instant::now();
        let (mut frames, mut bytes) = (0u32, 0usize);
        let mut tick = Instant::now();
        while !self.stop.load(Ordering::Relaxed) {
            let showing = {
                let id = *self.airplay_source.lock().unwrap();
                id.is_some() && self.manager.lock().unwrap().active().map(|s| s.id) == id
            };
            if let Some(p) = held.take_if(|_| showing) {
                publish_picture(&self.shared, p, None);
            }
            match video.recv_timeout(Duration::from_millis(200)) {
                Ok(AirPlayVideo::Unit { codec, data }) => {
                    ended_at = None;
                    if dec.is_none() {
                        self.airplay_started(MediaKind::Mirror, &None);
                    }
                    if dec.as_ref().is_none_or(|(c, _)| *c != codec) {
                        let (vc, name) = match codec {
                            AirPlayCodec::H264 => (VideoCodec::H264, "H264 (AirPlay)"),
                            AirPlayCodec::H265 => (VideoCodec::Hevc, "H265 (AirPlay)"),
                        };
                        let cfg = DecoderConfig {
                            allow_hardware: self.cfg.lock().unwrap().allow_hardware_decoding,
                            allow_reorder: false,
                        };
                        match VideoDecoder::with_config(vc, &cfg) {
                            Ok(d) => dec = Some((codec, d)),
                            Err(e) => {
                                log::warn!("AirPlay decoder: {e}");
                                continue;
                            }
                        }
                        self.shared.lock().unwrap().stats.codec = name.into();
                    }
                    let Some((_, d)) = dec.as_mut() else { continue };
                    bytes += data.len();
                    d.skip_output = skip_stale(video.len(), shown_at);
                    let pics = d.decode(&data, now_us()).unwrap_or_else(|e| {
                        log::debug!("AirPlay decode: {e}");
                        vec![]
                    });
                    if let Some(p) = pics.into_iter().last() {
                        frames += 1;
                        shown_at = Instant::now();
                        if showing {
                            publish_picture(&self.shared, p, None);
                        } else {
                            held = Some(p);
                        }
                    }
                }
                Ok(AirPlayVideo::End) => {
                    dec = None;
                    held = None;
                    ended_at = Some(Instant::now());
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            // Normally the closed connection already said so; this covers a UxPlay whose
            // output ZapCast cannot read.
            if ended_at.is_some_and(|t| t.elapsed() > Duration::from_secs(1)) {
                ended_at = None;
                self.airplay_ended();
            }
            let dt = tick.elapsed();
            if showing && dt >= Duration::from_secs(1) {
                let mut s = self.shared.lock().unwrap();
                if let Some((c, d)) = &dec {
                    s.stats.codec = if *c == AirPlayCodec::H264 { "H264 (AirPlay)" } else { "H265 (AirPlay)" }.into();
                    s.stats.decoder_mode = d.mode.short_name().to_string();
                    s.stats.decoder_hw_skip = d.hw_skip_reason.clone();
                }
                s.stats.fps = frames as f32 / dt.as_secs_f32();
                s.stats.kbps = (bytes as f32 * 8.0 / 1000.0 / dt.as_secs_f32()) as u32;
                (frames, bytes, tick) = (0, 0, Instant::now());
            }
        }
    }

    fn kick_airplay(&self) {
        let _ = self.airplay_kick.send(());
    }

    fn airplay_kick_loop(&self, kick_rx: Receiver<()>) {
        while !self.stop.load(Ordering::Relaxed) {
            if kick_rx.recv_timeout(Duration::from_millis(200)).is_err() {
                continue;
            }
            // Collapse a burst of kicks into one restart.
            while kick_rx.try_recv().is_ok() {}
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            if let Some(a) = self.airplay.lock().unwrap().as_ref() {
                if let Err(e) = a.kick() {
                    log::warn!("AirPlay restart failed: {e}");
                    self.shared.lock().unwrap().airplay_status =
                        tf("AirPlay 無法啟動：{e}", &[("e", &e)]);
                    self.airplay_down.store(true, Ordering::Relaxed);
                }
            }
        }
    }

    fn airplay_loop(self: Arc<Self>, events: Receiver<AirPlayEvent>) {
        let mut client_name: Option<String> = None;
        let mut started = Instant::now();
        let mut quick_exits = 0u32;
        while !self.stop.load(Ordering::Relaxed) {
            let Ok(ev) = events.recv_timeout(Duration::from_millis(500)) else {
                // It never came up, so no exit event will bring it back.
                if self.airplay_down.swap(false, Ordering::Relaxed) {
                    quick_exits += 1;
                    self.airplay_restart(quick_exits);
                    started = Instant::now();
                }
                continue;
            };
            match ev {
                AirPlayEvent::ClientConnected { name } => client_name = name.or(client_name),
                AirPlayEvent::MirrorStarted => self.airplay_started(MediaKind::Mirror, &client_name),
                AirPlayEvent::AudioOnlyStarted => self.airplay_started(MediaKind::AudioOnly, &client_name),
                AirPlayEvent::Metadata { title, artist } => {
                    let mut s = self.shared.lock().unwrap();
                    if title.is_some() {
                        s.airplay_meta.0 = title;
                    }
                    if artist.is_some() {
                        s.airplay_meta.1 = artist;
                    }
                }
                AirPlayEvent::ClientDisconnected => {
                    self.airplay_ended();
                    client_name = None;
                }
                AirPlayEvent::ProcessExited { code } => {
                    self.airplay_ended();
                    client_name = None;
                    quick_exits = if started.elapsed() < Duration::from_secs(15) { quick_exits + 1 } else { 0 };
                    // UxPlay can crash when a phone drops off the network: come back at once,
                    // but slow down and say so when it cannot stay up.
                    let last = self.airplay.lock().unwrap().as_ref().map(|a| a.last_line()).unwrap_or_default();
                    log::warn!("UxPlay exited ({code:?}) after {:.1} s, quick exits in a row: {quick_exits}; last line: {last}", started.elapsed().as_secs_f32());
                    self.airplay_restart(quick_exits);
                    started = Instant::now();
                }
                AirPlayEvent::Log(_) => {}
            }
        }
    }

    /// AirPlay started sending. Called for every sign of it, so it only acts on news.
    fn airplay_started(&self, kind: MediaKind, name: &Option<String>) {
        let mut source = self.airplay_source.lock().unwrap();
        if let Some(id) = *source {
            // Mirroring sets up its sound as a second stream; that is not "music only".
            if kind == MediaKind::Mirror {
                drop(source);
                self.manager.lock().unwrap().set_kind(id, kind);
                self.shared.lock().unwrap().airplay_status = t("AirPlay 鏡像中").into();
                self.apply(vec![]);
            }
            return;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        *source = Some(id);
        drop(source);
        self.shared.lock().unwrap().airplay_status = match kind {
            MediaKind::Mirror => t("AirPlay 鏡像中"),
            MediaKind::AudioOnly => t("AirPlay 音樂播放中"),
        }
        .into();
        let name = name.clone().unwrap_or_else(|| "iPhone".into());
        let acts = self.manager.lock().unwrap().request(Source { id, protocol: Protocol::AirPlay, kind, name });
        self.apply(acts);
    }

    fn airplay_ended(&self) {
        let id = self.airplay_source.lock().unwrap().take();
        if let Some(id) = id {
            let acts = self.manager.lock().unwrap().ended(id);
            self.apply(acts);
        }
        self.shared.lock().unwrap().airplay_status = t("AirPlay 等待連線").into();
    }

    /// Start UxPlay again after a pause that grows with each quick failure.
    fn airplay_restart(&self, quick_exits: u32) {
        if quick_exits >= 2 {
            let why = self.airplay.lock().unwrap().as_ref().map(|a| a.last_line()).unwrap_or_default();
            self.shared.lock().unwrap().airplay_status = tf("AirPlay 無法啟動：{e}", &[("e", &why)]);
        }
        let wait = Instant::now() + Duration::from_millis(300u64 << quick_exits.min(6));
        while Instant::now() < wait {
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if let Some(a) = self.airplay.lock().unwrap().as_ref() {
            if !a.is_running() {
                if let Err(e) = a.start() {
                    log::warn!("AirPlay restart failed: {e}");
                    self.shared.lock().unwrap().airplay_status = tf("AirPlay 無法啟動：{e}", &[("e", &e)]);
                    self.airplay_down.store(true, Ordering::Relaxed);
                    return;
                }
                self.shared.lock().unwrap().airplay_status = t("AirPlay 等待連線").into();
            }
        }
    }

    fn start_miracast(self: &Arc<Self>) {
        let cfg = self.cfg.lock().unwrap().clone();
        if !cfg.miracast {
            self.shared.lock().unwrap().miracast_status = t("Miracast 未啟用").into();
            return;
        }
        let probe = zapcast_miracast::probe();
        if !probe.can_receive() {
            log::warn!("Miracast cannot receive here: {:?}", probe.reason);
            let reason = if cfg!(windows) {
                probe.reason.unwrap_or_else(|| t("這台電腦無法接收 Miracast").into())
            } else {
                t("這台電腦無法接收 Miracast").into()
            };
            self.shared.lock().unwrap().miracast_status = tf("Miracast 無法啟動：{e}", &[("e", &reason)]);
            return;
        }
        let pairing = PairingMode::from_pin_enabled(cfg.pin_mode != zapcast_core::pairing::PinMode::Off);
        let sup = MiracastSupervisor::new(MiracastConfig { name: cfg.name.clone(), pairing });
        let events = sup.events();
        match sup.start() {
            Ok(()) => self.shared.lock().unwrap().miracast_status = t("Miracast 等待連線").into(),
            Err(e) => {
                self.shared.lock().unwrap().miracast_status = tf("Miracast 無法啟動：{e}", &[("e", &e)]);
                return;
            }
        }
        *self.miracast.lock().unwrap() = Some(sup);
        let me = self.clone();
        std::thread::Builder::new()
            .name("miracast-events".into())
            .spawn(move || me.miracast_loop(events))
            .ok();
    }

    fn kick_miracast(&self) {
        if let Some(m) = self.miracast.lock().unwrap().as_ref() {
            m.kick();
        }
    }

    fn miracast_loop(self: Arc<Self>, events: crossbeam_channel::Receiver<MiracastEvent>) {
        let mut client_name: Option<String> = None;
        while !self.stop.load(Ordering::Relaxed) {
            let Ok(ev) = events.recv_timeout(Duration::from_millis(500)) else {
                continue;
            };
            match &ev {
                MiracastEvent::Frame(_) | MiracastEvent::Log(_) => {}
                // Not the whole event: it carries the PIN.
                MiracastEvent::ClientConnecting { name, .. } => log::debug!("miracast: {name:?} is connecting"),
                other => log::debug!("miracast: {other:?}"),
            }
            match ev {
                MiracastEvent::Listening => {
                    self.shared.lock().unwrap().miracast_status = t("Miracast 等待連線").into();
                }
                MiracastEvent::ClientConnecting { name, pin } => {
                    client_name = name.clone().or(client_name);
                    {
                        let mut s = self.shared.lock().unwrap();
                        s.miracast_pin = pin;
                        s.miracast_status = t("Miracast 正在連線").into();
                    }
                    let id = self
                        .miracast_source
                        .lock()
                        .unwrap()
                        .unwrap_or_else(|| self.next_id.fetch_add(1, Ordering::Relaxed));
                    *self.miracast_source.lock().unwrap() = Some(id);
                    let src = Source {
                        id,
                        protocol: Protocol::Miracast,
                        kind: MediaKind::Mirror,
                        name: client_name.clone().unwrap_or_else(|| t("Miracast 裝置").into()),
                    };
                    let acts = self.manager.lock().unwrap().request(src);
                    self.apply(acts);
                }
                MiracastEvent::ClientConnected { name } => {
                    client_name = name.or(client_name);
                    self.shared.lock().unwrap().miracast_status = t("Miracast 投影中").into();
                }
                MiracastEvent::MirrorStarted { hosted } => {
                    let mut s = self.shared.lock().unwrap();
                    s.miracast_hosted = hosted;
                    s.miracast_status = if hosted {
                        t("Miracast 由系統顯示畫面").into()
                    } else {
                        t("Miracast 投影中").into()
                    };
                    s.stats.codec = "H264 (Miracast)".into();
                }
                MiracastEvent::Frame(frame) => {
                    if frame.rgba.len() == (frame.width as usize) * (frame.height as usize) * 4 {
                        let picture = zapcast_media::VideoFrame {
                            width: frame.width,
                            height: frame.height,
                            stride: frame.width as usize * 4,
                            data: frame.rgba,
                            pts_us: zapcast_core::now_us(),
                        };
                        publish_picture(&self.shared, picture, None);
                        self.shared.lock().unwrap().miracast_hosted = false;
                    }
                }
                MiracastEvent::ClientDisconnected { reason } => {
                    if let Some(id) = self.miracast_source.lock().unwrap().take() {
                        let acts = self.manager.lock().unwrap().ended(id);
                        self.apply(acts);
                    }
                    client_name = None;
                    let mut s = self.shared.lock().unwrap();
                    s.miracast_pin = None;
                    s.miracast_hosted = false;
                    s.miracast_status = match reason {
                        DisconnectReason::Rejected => t("Miracast 連線已拒絕").into(),
                        _ => t("Miracast 等待連線").into(),
                    };
                }
                MiracastEvent::Stopped { error } => {
                    if let Some(id) = self.miracast_source.lock().unwrap().take() {
                        let acts = self.manager.lock().unwrap().ended(id);
                        self.apply(acts);
                    }
                    if let Some(e) = error {
                        self.shared.lock().unwrap().miracast_status = tf("Miracast 無法啟動：{e}", &[("e", &e)]);
                    }
                }
                MiracastEvent::Error { message } => {
                    self.shared.lock().unwrap().miracast_status = tf("Miracast 無法啟動：{e}", &[("e", &message)]);
                }
                MiracastEvent::Log(line) => log::debug!("miracast: {line}"),
            }
        }
    }
}

fn apply_cursor(
    shared: &Mutex<ViewerShared>,
    cached: &mut Option<CursorShape>,
    update: CursorUpdate,
) {
    if let Some(shape) = update.shape {
        if shape.is_reference() {
            if cached.as_ref().map(|c| c.shape_id) != Some(shape.shape_id) {
                // Wait for the full bitmap; keep the last drawn pointer.
                let mut s = shared.lock().unwrap();
                if let Some(cur) = s.cursor.as_mut() {
                    cur.x = update.position.x;
                    cur.y = update.position.y;
                    cur.visible = update.position.visible && !cur.rgba.is_empty();
                    s.cursor_seq += 1;
                }
                return;
            }
        } else {
            *cached = Some(shape);
        }
    }
    let mut s = shared.lock().unwrap();
    if !update.position.visible {
        s.cursor = Some(OverlayCursor {
            x: update.position.x,
            y: update.position.y,
            visible: false,
            shape_id: cached.as_ref().map(|c| c.shape_id).unwrap_or(0),
            width: 0,
            height: 0,
            hotspot_x: 0,
            hotspot_y: 0,
            rgba: Vec::new(),
        });
        s.cursor_seq += 1;
        return;
    }
    let Some(shape) = cached.as_ref() else { return };
    s.cursor = Some(OverlayCursor {
        x: update.position.x,
        y: update.position.y,
        visible: true,
        shape_id: shape.shape_id,
        width: shape.width,
        height: shape.height,
        hotspot_x: shape.hotspot_x,
        hotspot_y: shape.hotspot_y,
        rgba: bgra_to_rgba(&shape.pixels),
    });
    s.cursor_seq += 1;
}

fn conn_local_ip(conn: &Conn) -> IpAddr {
    conn.local_addr()
        .map(|a| a.ip())
        .unwrap_or(IpAddr::from([0, 0, 0, 0]))
}

fn spawn_media_threads(
    media: &MediaReceiver,
    shared: Arc<Mutex<ViewerShared>>,
    gate: Arc<Mutex<KeyframeGate>>,
    codec_now: Arc<Mutex<VideoCodec>>,
    running: Arc<AtomicBool>,
    clock: Arc<Mutex<ClockSync>>,
    decoded: Arc<AtomicU64>,
    player: Option<AudioPlayer>,
    allow_hw_decode: bool,
) {
    // Video decode thread.
    {
        let (vrx, shared, gate, codec_now, running, clock, decoded, player) = (
            media.video_rx.clone(),
            shared.clone(),
            gate,
            codec_now,
            running.clone(),
            clock,
            decoded,
            player.clone(),
        );
        std::thread::Builder::new()
            .name("viewer-decode".into())
            .spawn(move || {
                let mut cur = *codec_now.lock().unwrap();
                let dec_cfg = DecoderConfig {
                    allow_hardware: allow_hw_decode,
                    allow_reorder: false,
                };
                let mut dec = VideoDecoder::with_config(cur, &dec_cfg).ok();
                let mut last_pts = None;
                let mut waiting_key = true;
                let mut shown_at = Instant::now();
                // Report initial decoder mode.
                if let Some(d) = &dec {
                    let mut s = shared.lock().unwrap();
                    s.stats.decoder_mode = d.mode.short_name().to_string();
                    s.stats.decoder_hw_skip = d.hw_skip_reason.clone();
                }
                while running.load(Ordering::Relaxed) {
                    let Ok(f) = vrx.recv_timeout(Duration::from_millis(200)) else {
                        continue;
                    };
                    let want = *codec_now.lock().unwrap();
                    if want != cur || dec.is_none() {
                        cur = want;
                        last_pts = None;
                        waiting_key = true;
                        dec = VideoDecoder::with_config(cur, &dec_cfg).ok();
                        if let Some(d) = dec.as_mut() {
                            d.reset_stream();
                        }
                        // Report decoder mode change.
                        if let Some(d) = &dec {
                            let mut s = shared.lock().unwrap();
                            s.stats.decoder_mode = d.mode.short_name().to_string();
                            s.stats.decoder_hw_skip = d.hw_skip_reason.clone();
                        }
                    }
                    if waiting_key && !f.keyframe {
                        gate.lock().unwrap().request_now(now_us() / 1000);
                        continue;
                    }
                    waiting_key = false;
                    let Some(d) = dec.as_mut() else { continue };
                    d.skip_output = !f.keyframe && skip_stale(vrx.len(), shown_at);
                    match d.decode(&f.data, f.pts_us) {
                        Ok(pics) => {
                            if d.take_need_keyframe() {
                                // Incomplete start packets, or a hardware fallback, need a fresh keyframe.
                                waiting_key = true;
                                gate.lock().unwrap().request_now(now_us() / 1000);
                                let mut s = shared.lock().unwrap();
                                s.stats.decoder_mode = d.mode.short_name().to_string();
                                s.stats.decoder_hw_skip = d.hw_skip_reason.clone();
                            }
                            if f.keyframe && !pics.is_empty() {
                                gate.lock().unwrap().on_keyframe();
                            }
                            if let Some(p) = crate::present::newest_in_order(
                                pics,
                                |pic| pic.pts_us,
                                &mut last_pts,
                            ) {
                                let lat = clock
                                    .lock()
                                    .unwrap()
                                    .to_local(p.pts_us)
                                    .map(|l| (now_us() as i64 - l) as f32 / 1000.0);
                                if let Some(pl) = &player {
                                    pl.video_shown(p.pts_us);
                                }
                                decoded.fetch_add(1, Ordering::Relaxed);
                                shown_at = Instant::now();
                                publish_picture(&shared, p, lat);
                            }
                        }
                        Err(e) => {
                            log::debug!("decode error: {e}");
                            gate.lock().unwrap().on_damage(now_us() / 1000);
                        }
                    }
                }
            })
            .ok();
    }
    // Cursor overlay thread: independent of video so the pointer stays low-latency.
    {
        let (crx, shared, running) = (media.cursor_rx.clone(), shared, running.clone());
        std::thread::Builder::new()
            .name("viewer-cursor".into())
            .spawn(move || {
                let mut cached: Option<CursorShape> = None;
                while running.load(Ordering::Relaxed) {
                    let Ok(f) = crx.recv_timeout(Duration::from_millis(200)) else {
                        continue;
                    };
                    let Some(update) = CursorUpdate::from_bytes(&f.data) else {
                        continue;
                    };
                    apply_cursor(&shared, &mut cached, update);
                }
            })
            .ok();
    }
    // Audio decode thread.
    if let Some(pl) = player {
        let (arx, running) = (media.audio_rx.clone(), running);
        std::thread::Builder::new()
            .name("viewer-audio".into())
            .spawn(move || {
                let Ok(mut dec) = OpusDecoder::new() else {
                    return;
                };
                while running.load(Ordering::Relaxed) {
                    let Ok(f) = arx.recv_timeout(Duration::from_millis(200)) else {
                        continue;
                    };
                    if let Ok(pcm) = dec.decode(&f.data) {
                        pl.push(f.pts_us, pcm);
                    }
                }
            })
            .ok();
    }
}
