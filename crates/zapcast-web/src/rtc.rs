//! WebRTC with str0m (plan §3, §11): a send-only broadcaster for browsers that watch
//! (WHEP), and a receive-only ingest for browsers that cast or stream a camera (WHIP).
//! Each browser gets its own `Rtc`, UDP socket and thread.
use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::{Frequency, KeyframeRequestKind, MediaKind, MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::rtp::{Extension, ExtensionMap};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use zapcast_core::now_us;

/// Give up on a browser that never finishes connecting.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// ICE `Disconnected` often recovers on a phone. Tearing the cast down at once
/// drops the picture and looks like a flash.
const DISCONNECT_GRACE: Duration = Duration::from_secs(5);
/// How often the per-browser thread looks for new media to send.
const MEDIA_POLL: Duration = Duration::from_millis(4);

fn init_crypto() {
    str0m::crypto::from_feature_flags().install_process_default();
}

/// The standard header extensions minus video orientation, so browsers turn phone
/// pictures upright themselves instead of tagging them (plan §12).
fn extensions() -> ExtensionMap {
    let mut e = ExtensionMap::empty();
    e.set(1, Extension::AudioLevel);
    e.set(2, Extension::AbsoluteSendTime);
    e.set(3, Extension::TransportSequenceNumber);
    e.set(4, Extension::RtpMid);
    e.set(10, Extension::RtpStreamId);
    e.set(11, Extension::RepairedRtpStreamId);
    e
}

fn new_rtc() -> Rtc {
    init_crypto();
    RtcConfig::new().clear_codecs().enable_h264(true).enable_opus(true, false).set_extension_map(extensions()).build(Instant::now())
}

/// Bind a UDP socket on the address the browser reached us on and answer its offer.
fn answer(rtc: &mut Rtc, offer_sdp: &str, local_ip: IpAddr) -> anyhow::Result<(UdpSocket, String)> {
    let socket = UdpSocket::bind(SocketAddr::new(local_ip, 0))?;
    let addr = socket.local_addr()?;
    rtc.add_local_candidate(Candidate::host(addr, "udp")?);
    let offer = SdpOffer::from_sdp_string(offer_sdp).map_err(|e| anyhow::anyhow!("bad offer: {e}"))?;
    let answer = rtc.sdp_api().accept_offer(offer)?;
    Ok((socket, answer.to_sdp_string()))
}

/// Drives one `Rtc` over its UDP socket.
struct Driver {
    rtc: Rtc,
    socket: UdpSocket,
    local: SocketAddr,
    buf: Vec<u8>,
}

impl Driver {
    fn new(rtc: Rtc, socket: UdpSocket) -> anyhow::Result<Self> {
        let local = socket.local_addr()?;
        Ok(Driver { rtc, socket, local, buf: vec![0; 2000] })
    }

    /// Send what is queued and collect events; returns when str0m next wants time.
    fn poll(&mut self, events: &mut Vec<Event>) -> anyhow::Result<Instant> {
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(t) => return Ok(t),
                Output::Transmit(t) => {
                    let _ = self.socket.send_to(&t.contents, t.destination);
                }
                Output::Event(e) => events.push(e),
            }
        }
    }

    /// Wait for a packet until `until`, but no longer than `max`.
    fn wait(&mut self, until: Instant, max: Duration) -> anyhow::Result<()> {
        let now = Instant::now();
        let d = until.saturating_duration_since(now).min(max);
        if d.is_zero() {
            self.rtc.handle_input(Input::Timeout(now))?;
            return Ok(());
        }
        self.socket.set_read_timeout(Some(d))?;
        self.buf.resize(2000, 0);
        match self.socket.recv_from(&mut self.buf) {
            Ok((n, source)) => {
                let contents = match self.buf[..n].try_into() {
                    Ok(c) => c,
                    Err(_) => return Ok(()), // not a packet str0m knows
                };
                let r = Receive { proto: Protocol::Udp, source, destination: self.local, contents };
                self.rtc.handle_input(Input::Receive(Instant::now(), r))?;
            }
            // ConnectionReset shows up on Windows after an ICMP "port unreachable".
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::ConnectionReset) => {
                self.rtc.handle_input(Input::Timeout(Instant::now()))?;
            }
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }
}

fn ice_disconnected(e: &Event) -> bool {
    matches!(e, Event::IceConnectionStateChange(IceConnectionState::Disconnected))
}

fn ice_connected(e: &Event) -> bool {
    matches!(
        e,
        Event::IceConnectionStateChange(IceConnectionState::Connected | IceConnectionState::Completed)
    )
}

/// True when a broken access unit should be discarded. A non-contiguous non-keyframe
/// paints garbage and looks like a flash; a keyframe can restart the decoder.
pub fn accept_video_unit(contiguous: bool, keyframe: bool) -> bool {
    contiguous || keyframe
}

/// Pick the H.264 payload type a browser can always decode: packetization mode 1,
/// constrained baseline first.
fn pick_h264<'a>(params: impl Iterator<Item = &'a str0m::format::PayloadParams>) -> Option<Pt> {
    params
        .filter(|p| p.spec().codec == Codec::H264 && p.spec().format.packetization_mode == Some(1))
        .max_by_key(|p| match p.spec().format.profile_level_id.map(|v| v >> 8) {
            Some(0x42e0) => 3,
            Some(0x4200) => 2,
            Some(0x4d00) => 1,
            _ => 0,
        })
        .map(|p| p.pt())
}

fn pick_opus<'a>(mut params: impl Iterator<Item = &'a str0m::format::PayloadParams>) -> Option<Pt> {
    params.find(|p| p.spec().codec == Codec::Opus).map(|p| p.pt())
}

// ---------------------------------------------------------------------------------
// Broadcaster: one encoded stream to many browsers.

#[derive(Clone)]
enum Media {
    Video { data: Arc<[u8]>, pts_us: u64 },
    Audio { data: Arc<[u8]>, pts_us: u64 },
}

struct PeerFlags {
    closed: AtomicBool,
    connected: AtomicBool,
}

struct Peer {
    id: u64,
    ip: IpAddr,
    since: Instant,
    tx: Sender<Media>,
    /// Drop video for this browser until the next keyframe.
    need_key: AtomicBool,
    flags: Arc<PeerFlags>,
}

/// A browser watching the cast, for the viewer list in the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatcherInfo {
    pub id: u64,
    pub ip: IpAddr,
    pub connected: bool,
    pub since: Instant,
}

pub struct Broadcaster {
    peers: Mutex<Vec<Arc<Peer>>>,
    max: usize,
    next_id: AtomicU64,
    key_wanted: Arc<AtomicBool>,
}

#[derive(Debug)]
pub enum AddError {
    Full,
    Other(anyhow::Error),
}

impl std::fmt::Display for AddError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AddError::Full => write!(f, "too many browsers watching"),
            AddError::Other(e) => write!(f, "{e}"),
        }
    }
}

impl Broadcaster {
    pub fn new(max: usize) -> Self {
        Broadcaster { peers: Mutex::new(Vec::new()), max, next_id: AtomicU64::new(1), key_wanted: Arc::new(AtomicBool::new(false)) }
    }

    /// Answer a browser's WHEP offer. Returns the browser's id and the SDP answer.
    pub fn add(&self, offer_sdp: &str, local_ip: IpAddr, peer_ip: IpAddr) -> Result<(u64, String), AddError> {
        self.prune();
        if self.peers.lock().unwrap().len() >= self.max {
            return Err(AddError::Full);
        }
        let mut rtc = new_rtc();
        let (socket, sdp) = answer(&mut rtc, offer_sdp, local_ip).map_err(AddError::Other)?;
        let driver = Driver::new(rtc, socket).map_err(AddError::Other)?;
        let (tx, rx) = bounded::<Media>(8);
        let flags = Arc::new(PeerFlags { closed: AtomicBool::new(false), connected: AtomicBool::new(false) });
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let peer = Arc::new(Peer { id, ip: peer_ip, since: Instant::now(), tx, need_key: AtomicBool::new(true), flags: flags.clone() });
        let key = self.key_wanted.clone();
        std::thread::Builder::new()
            .name("web-watch".into())
            .spawn(move || {
                if let Err(e) = run_sender(driver, rx, &flags, &key) {
                    log::info!("web watcher {id} ended: {e}");
                }
                flags.closed.store(true, Ordering::Relaxed);
            })
            .map_err(|e| AddError::Other(e.into()))?;
        self.peers.lock().unwrap().push(peer);
        self.key_wanted.store(true, Ordering::Relaxed);
        Ok((id, sdp))
    }

    /// Disconnect one browser. Returns false when there was no such browser.
    pub fn remove(&self, id: u64) -> bool {
        let mut peers = self.peers.lock().unwrap();
        let before = peers.len();
        peers.retain(|p| {
            if p.id == id {
                p.flags.closed.store(true, Ordering::Relaxed);
                false
            } else {
                true
            }
        });
        peers.len() != before
    }

    pub fn close_all(&self) {
        for p in self.peers.lock().unwrap().drain(..) {
            p.flags.closed.store(true, Ordering::Relaxed);
        }
    }

    fn prune(&self) {
        self.peers.lock().unwrap().retain(|p| !p.flags.closed.load(Ordering::Relaxed));
    }

    pub fn watchers(&self) -> Vec<WatcherInfo> {
        self.prune();
        self.peers
            .lock()
            .unwrap()
            .iter()
            .map(|p| WatcherInfo { id: p.id, ip: p.ip, connected: p.flags.connected.load(Ordering::Relaxed), since: p.since })
            .collect()
    }

    /// Browsers that finished connecting and are getting media.
    pub fn connected(&self) -> usize {
        self.peers.lock().unwrap().iter().filter(|p| p.flags.connected.load(Ordering::Relaxed) && !p.flags.closed.load(Ordering::Relaxed)).count()
    }

    /// True once after a browser joined, fell behind or asked for a keyframe.
    pub fn take_keyframe_request(&self) -> bool {
        self.key_wanted.swap(false, Ordering::Relaxed)
    }

    /// One encoded H.264 access unit in Annex B form.
    pub fn send_video(&self, data: &[u8], keyframe: bool, pts_us: u64) {
        let peers = self.peers.lock().unwrap();
        if peers.is_empty() {
            return;
        }
        let m = Media::Video { data: Arc::from(data), pts_us };
        for p in peers.iter() {
            if !p.flags.connected.load(Ordering::Relaxed) {
                continue;
            }
            if p.need_key.load(Ordering::Relaxed) {
                if !keyframe {
                    continue;
                }
                p.need_key.store(false, Ordering::Relaxed);
            }
            match p.tx.try_send(m.clone()) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    // This browser fell behind: skip to the next keyframe (plan §5).
                    p.need_key.store(true, Ordering::Relaxed);
                    self.key_wanted.store(true, Ordering::Relaxed);
                }
                Err(TrySendError::Disconnected(_)) => p.flags.closed.store(true, Ordering::Relaxed),
            }
        }
    }

    /// One Opus packet, 48 kHz.
    pub fn send_audio(&self, data: &[u8], pts_us: u64) {
        let peers = self.peers.lock().unwrap();
        if peers.is_empty() {
            return;
        }
        let m = Media::Audio { data: Arc::from(data), pts_us };
        for p in peers.iter().filter(|p| p.flags.connected.load(Ordering::Relaxed)) {
            let _ = p.tx.try_send(m.clone());
        }
    }
}

impl Drop for Broadcaster {
    fn drop(&mut self) {
        self.close_all();
    }
}

fn run_sender(mut d: Driver, rx: Receiver<Media>, flags: &PeerFlags, key_wanted: &AtomicBool) -> anyhow::Result<()> {
    let start = Instant::now();
    let (mut vmid, mut amid): (Option<Mid>, Option<Mid>) = (None, None);
    let (mut vpt, mut apt): (Option<Pt>, Option<Pt>) = (None, None);
    let mut events = Vec::new();
    let mut disconnected_at: Option<Instant> = None;
    loop {
        if flags.closed.load(Ordering::Relaxed) {
            d.rtc.disconnect();
            return Ok(());
        }
        let next = d.poll(&mut events)?;
        for e in events.drain(..) {
            if ice_disconnected(&e) {
                disconnected_at.get_or_insert_with(Instant::now);
            }
            if ice_connected(&e) {
                disconnected_at = None;
            }
            match e {
                Event::Connected => {
                    flags.connected.store(true, Ordering::Relaxed);
                    key_wanted.store(true, Ordering::Relaxed);
                }
                Event::MediaAdded(m) => match m.kind {
                    MediaKind::Video => vmid = Some(m.mid),
                    MediaKind::Audio => amid = Some(m.mid),
                },
                Event::KeyframeRequest(_) => key_wanted.store(true, Ordering::Relaxed),
                _ => {}
            }
        }
        if !flags.connected.load(Ordering::Relaxed) && start.elapsed() > CONNECT_TIMEOUT {
            anyhow::bail!("browser never connected");
        }
        if disconnected_at.is_some_and(|t| t.elapsed() > DISCONNECT_GRACE) {
            anyhow::bail!("browser left");
        }
        while let Ok(m) = rx.try_recv() {
            let (mid, pt, data, time) = match m {
                Media::Video { data, pts_us } => {
                    let Some(mid) = vmid else { continue };
                    if vpt.is_none() {
                        vpt = d.rtc.writer(mid).and_then(|w| pick_h264(w.payload_params()));
                    }
                    let Some(pt) = vpt else { continue };
                    (mid, pt, data, MediaTime::from_90khz(pts_us * 9 / 100))
                }
                Media::Audio { data, pts_us } => {
                    let Some(mid) = amid else { continue };
                    if apt.is_none() {
                        apt = d.rtc.writer(mid).and_then(|w| pick_opus(w.payload_params()));
                    }
                    let Some(pt) = apt else { continue };
                    (mid, pt, data, MediaTime::new(pts_us * 48 / 1000, Frequency::FORTY_EIGHT_KHZ))
                }
            };
            if let Some(w) = d.rtc.writer(mid) {
                if let Err(e) = w.write(pt, Instant::now(), time, data) {
                    log::debug!("web watcher write: {e}");
                }
            }
        }
        // Writes queue packets; send them before sleeping.
        let next = next.min(d.poll(&mut events)?);
        d.wait(next, MEDIA_POLL)?;
    }
}

// ---------------------------------------------------------------------------------
// Ingest: one browser sending its screen or camera to us.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestEvent {
    Connected,
    /// H.264 access unit in Annex B form. `pts_us` is on `zapcast_core::now_us()`.
    /// `rtp_us` is the RTP presentation time, used to put B-frames back in order.
    Video { data: Vec<u8>, keyframe: bool, pts_us: u64, rtp_us: u64 },
    /// One Opus packet.
    Audio { data: Vec<u8>, pts_us: u64 },
    Closed,
}

struct IngestCtl {
    close: AtomicBool,
    key: AtomicBool,
}

pub struct Ingest {
    pub events: Receiver<IngestEvent>,
    ctl: Arc<IngestCtl>,
}

impl Ingest {
    /// Answer a browser's WHIP offer and start receiving. Returns the SDP answer too.
    pub fn start(offer_sdp: &str, local_ip: IpAddr) -> anyhow::Result<(Ingest, String)> {
        let mut rtc = new_rtc();
        let (socket, sdp) = answer(&mut rtc, offer_sdp, local_ip)?;
        let driver = Driver::new(rtc, socket)?;
        let (tx, rx) = bounded::<IngestEvent>(256);
        let ctl = Arc::new(IngestCtl { close: AtomicBool::new(false), key: AtomicBool::new(false) });
        let c2 = ctl.clone();
        std::thread::Builder::new().name("web-ingest".into()).spawn(move || {
            if let Err(e) = run_receiver(driver, &tx, &c2) {
                log::info!("web ingest ended: {e}");
            }
            let _ = tx.send_timeout(IngestEvent::Closed, Duration::from_millis(200));
        })?;
        Ok((Ingest { events: rx, ctl }, sdp))
    }

    /// Ask the browser for a fresh keyframe (a picture went bad).
    pub fn request_keyframe(&self) {
        self.ctl.key.store(true, Ordering::Relaxed);
    }

    pub fn close(&self) {
        self.ctl.close.store(true, Ordering::Relaxed);
    }

    pub fn is_closed(&self) -> bool {
        self.ctl.close.load(Ordering::Relaxed)
    }

    /// A handle that can close this ingest from elsewhere (the HTTP DELETE).
    pub fn closer(&self) -> IngestCloser {
        IngestCloser(self.ctl.clone())
    }
}

impl Drop for Ingest {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Clone)]
pub struct IngestCloser(Arc<IngestCtl>);

impl IngestCloser {
    pub fn close(&self) {
        self.0.close.store(true, Ordering::Relaxed);
    }
}

fn run_receiver(mut d: Driver, tx: &Sender<IngestEvent>, ctl: &IngestCtl) -> anyhow::Result<()> {
    let start = Instant::now();
    let mut connected = false;
    let mut vmid: Option<Mid> = None;
    let mut last_key_req = Instant::now() - Duration::from_secs(10);
    let mut events = Vec::new();
    let mut disconnected_at: Option<Instant> = None;
    loop {
        if ctl.close.load(Ordering::Relaxed) {
            d.rtc.disconnect();
            return Ok(());
        }
        let next = d.poll(&mut events)?;
        let mut want_key = ctl.key.swap(false, Ordering::Relaxed);
        for e in events.drain(..) {
            if ice_disconnected(&e) {
                disconnected_at.get_or_insert_with(Instant::now);
            }
            if ice_connected(&e) || matches!(e, Event::Connected) {
                disconnected_at = None;
            }
            match e {
                Event::Connected => {
                    connected = true;
                    let _ = tx.try_send(IngestEvent::Connected);
                }
                Event::MediaAdded(m) if m.kind == MediaKind::Video => vmid = Some(m.mid),
                Event::MediaData(m) => {
                    // Arrival time on our own clock; audio and video share it, so they stay in step.
                    let age = Instant::now().saturating_duration_since(m.network_time).as_micros() as u64;
                    let pts_us = now_us().saturating_sub(age);
                    let ev = if m.params.spec().codec == Codec::H264 {
                        if !m.contiguous {
                            want_key = true;
                        }
                        if !accept_video_unit(m.contiguous, m.is_keyframe()) {
                            continue;
                        }
                        IngestEvent::Video {
                            keyframe: m.is_keyframe(),
                            data: m.data.to_vec(),
                            pts_us,
                            rtp_us: m.time.as_micros(),
                        }
                    } else if m.params.spec().codec == Codec::Opus {
                        IngestEvent::Audio { data: m.data.to_vec(), pts_us }
                    } else {
                        continue;
                    };
                    let video = matches!(ev, IngestEvent::Video { .. });
                    if let Err(TrySendError::Full(_)) = tx.try_send(ev) {
                        // The app is behind; a keyframe gets it back on its feet.
                        want_key |= video;
                    }
                }
                _ => {}
            }
        }
        if want_key && last_key_req.elapsed() >= Duration::from_secs(1) {
            if let Some(mut w) = vmid.and_then(|mid| d.rtc.writer(mid)) {
                if w.request_keyframe(None, KeyframeRequestKind::Pli).is_ok() {
                    last_key_req = Instant::now();
                }
            }
        }
        if !connected && start.elapsed() > CONNECT_TIMEOUT {
            anyhow::bail!("browser never connected");
        }
        if disconnected_at.is_some_and(|t| t.elapsed() > DISCONNECT_GRACE) {
            anyhow::bail!("browser left");
        }
        d.wait(next, Duration::from_millis(50))?;
    }
}

#[cfg(test)]
mod tests {
    //! A second str0m instance plays the browser, over loopback.
    use super::*;
    use str0m::change::SdpAnswer;
    use str0m::media::Direction;

    /// SPS, PPS and an IDR slice; enough for packetizing and keyframe detection.
    fn idr() -> Vec<u8> {
        let mut v = vec![0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x1f, 0xda, 0x01, 0x40, 0x16, 0xe8];
        v.extend([0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80]);
        v.extend([0, 0, 0, 1, 0x65, 0x88, 0x84]);
        v.extend(std::iter::repeat_n(0xab, 3000));
        v
    }

    fn browser(dir: Direction) -> (Rtc, UdpSocket, Mid, Mid, str0m::change::SdpPendingOffer, String) {
        init_crypto();
        let mut rtc = RtcConfig::new().clear_codecs().enable_h264(true).enable_opus(true, false).build(Instant::now());
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        rtc.add_local_candidate(Candidate::host(socket.local_addr().unwrap(), "udp").unwrap());
        let mut api = rtc.sdp_api();
        let v = api.add_media(MediaKind::Video, dir, None, None, None);
        let a = api.add_media(MediaKind::Audio, dir, None, None, None);
        let (offer, pending) = api.apply().unwrap();
        (rtc, socket, v, a, pending, offer.to_sdp_string())
    }

    #[test]
    fn whep_broadcast_reaches_browser() {
        let b = Broadcaster::new(1);
        let (mut rtc, socket, _, _, pending, offer) = browser(Direction::RecvOnly);
        let (id, answer) = b.add(&offer, "127.0.0.1".parse().unwrap(), "127.0.0.1".parse().unwrap()).unwrap();
        assert!(matches!(b.add(&offer, "127.0.0.1".parse().unwrap(), "127.0.0.1".parse().unwrap()), Err(AddError::Full)));
        rtc.sdp_api().accept_answer(pending, SdpAnswer::from_sdp_string(&answer).unwrap()).unwrap();
        assert!(b.take_keyframe_request(), "a new watcher asks for a keyframe");

        let (got_tx, got_rx) = bounded::<(bool, bool)>(64);
        let done = Arc::new(AtomicBool::new(false));
        let d2 = done.clone();
        let t = std::thread::spawn(move || {
            let mut d = Driver::new(rtc, socket).unwrap();
            let mut ev = Vec::new();
            while !d2.load(Ordering::Relaxed) {
                let next = d.poll(&mut ev).unwrap();
                for e in ev.drain(..) {
                    if let Event::MediaData(m) = e {
                        let _ = got_tx.try_send((m.params.spec().codec == Codec::H264, m.is_keyframe()));
                    }
                }
                d.wait(next, Duration::from_millis(5)).unwrap();
            }
        });

        let start = Instant::now();
        let (mut video_key, mut audio) = (false, false);
        let mut pts = 0u64;
        while start.elapsed() < Duration::from_secs(15) && !(video_key && audio) {
            b.send_video(&idr(), true, pts);
            b.send_audio(&[0xfc, 0xff, 0xfe], pts);
            pts += 33_333;
            std::thread::sleep(Duration::from_millis(33));
            while let Ok((is_video, key)) = got_rx.try_recv() {
                video_key |= is_video && key;
                audio |= !is_video;
            }
        }
        assert!(video_key, "browser got a keyframe");
        assert!(audio, "browser got audio");
        assert_eq!(b.connected(), 1);
        assert_eq!(b.watchers()[0].id, id);
        assert!(b.remove(id));
        assert!(b.watchers().is_empty());
        done.store(true, Ordering::Relaxed);
        t.join().unwrap();
    }

    #[test]
    fn whip_ingest_gets_browser_media() {
        let (mut rtc, socket, vmid, amid, pending, offer) = browser(Direction::SendOnly);
        let (ingest, answer) = Ingest::start(&offer, "127.0.0.1".parse().unwrap()).unwrap();
        assert!(!answer.contains("video-orientation"), "phones rotate pictures themselves");
        rtc.sdp_api().accept_answer(pending, SdpAnswer::from_sdp_string(&answer).unwrap()).unwrap();

        let done = Arc::new(AtomicBool::new(false));
        let d2 = done.clone();
        let t = std::thread::spawn(move || {
            let mut d = Driver::new(rtc, socket).unwrap();
            let mut ev = Vec::new();
            let mut connected = false;
            let mut n = 0u64;
            let mut last = Instant::now();
            while !d2.load(Ordering::Relaxed) {
                let next = d.poll(&mut ev).unwrap();
                connected |= ev.drain(..).any(|e| matches!(e, Event::Connected)); // Event's PartialEq ignores Connected
                if connected && last.elapsed() >= Duration::from_millis(33) {
                    last = Instant::now();
                    let vpt = d.rtc.writer(vmid).and_then(|w| pick_h264(w.payload_params())).unwrap();
                    d.rtc.writer(vmid).unwrap().write(vpt, Instant::now(), MediaTime::from_90khz(n * 3000), idr()).unwrap();
                    let apt = d.rtc.writer(amid).and_then(|w| pick_opus(w.payload_params())).unwrap();
                    d.rtc.writer(amid).unwrap().write(apt, Instant::now(), MediaTime::new(n * 1600, Frequency::FORTY_EIGHT_KHZ), vec![0xfc, 0xff, 0xfe]).unwrap();
                    n += 1;
                }
                let next = next.min(d.poll(&mut ev).unwrap());
                d.wait(next, Duration::from_millis(5)).unwrap();
            }
        });

        let start = Instant::now();
        let (mut connected, mut key, mut audio) = (false, false, false);
        while start.elapsed() < Duration::from_secs(15) && !(connected && key && audio) {
            match ingest.events.recv_timeout(Duration::from_millis(100)) {
                Ok(IngestEvent::Connected) => connected = true,
                Ok(IngestEvent::Video { keyframe, data, pts_us, rtp_us }) => {
                    assert!(data.starts_with(&[0, 0, 0, 1]), "Annex B out");
                    assert!(pts_us <= now_us());
                    let _ = rtp_us;
                    key |= keyframe;
                }
                Ok(IngestEvent::Audio { .. }) => audio = true,
                Ok(IngestEvent::Closed) => panic!("closed early"),
                Err(_) => {}
            }
        }
        done.store(true, Ordering::Relaxed);
        if let Err(e) = t.join() { std::panic::resume_unwind(e) }
        assert!(connected && key && audio, "connected {connected} keyframe {key} audio {audio}");
        ingest.close();
        assert!(!accept_video_unit(false, false), "a broken delta frame must not be decoded");
        assert!(accept_video_unit(false, true), "a keyframe can restart after a gap");
        assert!(accept_video_unit(true, false));
        let closed = (0..30).any(|_| matches!(ingest.events.recv_timeout(Duration::from_millis(100)), Ok(IngestEvent::Closed)));
        assert!(closed, "closing ends the ingest");
    }
}
