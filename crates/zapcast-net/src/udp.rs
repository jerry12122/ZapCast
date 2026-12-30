//! UDP media sender and receiver with optional AEAD encryption.
use crossbeam_channel::{bounded, Receiver, Sender};
use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zapcast_core::crypto::{ReplayWindow, SessionCrypto};
use zapcast_core::packet::{
    Frame, Header, LossWindow, Packetizer, Reassembler, StreamKind, FLAG_ENCRYPTED, HEADER_LEN,
};

fn tune(sock: &UdpSocket, send: bool) {
    let s = socket2::SockRef::from(sock);
    if send {
        let _ = s.set_send_buffer_size(4 << 20);
    } else {
        let _ = s.set_recv_buffer_size(8 << 20);
    }
}

pub struct MediaSender {
    sock: UdpSocket,
    dest: SocketAddr,
    video: Packetizer,
    audio: Packetizer,
    cursor: Packetizer,
    crypto: Option<SessionCrypto>,
    pub bytes_sent: u64,
    /// Pacing: sending a whole keyframe at once overflows Wi-Fi and hotspot
    /// queues, so packets beyond a small burst are spread at this rate.
    pace_bps: u64,
    window_start: std::time::Instant,
    window_bytes: u64,
}

/// Packets sent back to back before pacing kicks in.
const BURST_BYTES: u64 = 64 * 1200;

impl MediaSender {
    pub fn new(bind_ip: IpAddr, dest: SocketAddr, session_id: u32) -> std::io::Result<Self> {
        let sock = UdpSocket::bind((bind_ip, 0))?;
        tune(&sock, true);
        Ok(MediaSender {
            sock,
            dest,
            video: Packetizer::new(session_id),
            audio: Packetizer::new(session_id),
            cursor: Packetizer::new(session_id),
            crypto: None,
            bytes_sent: 0,
            pace_bps: 0,
            window_start: std::time::Instant::now(),
            window_bytes: 0,
        })
    }

    /// Create a sender with AEAD encryption enabled.
    pub fn new_encrypted(
        bind_ip: IpAddr,
        dest: SocketAddr,
        session_id: u32,
        crypto: SessionCrypto,
    ) -> std::io::Result<Self> {
        let mut s = Self::new(bind_ip, dest, session_id)?;
        s.set_crypto(crypto);
        Ok(s)
    }

    /// Attach the session key and switch packetizers to the encrypted MTU.
    pub fn set_crypto(&mut self, crypto: SessionCrypto) {
        self.video.set_encrypted(true);
        self.audio.set_encrypted(true);
        self.cursor.set_encrypted(true);
        self.crypto = Some(crypto);
    }

    pub fn is_encrypted(&self) -> bool {
        self.crypto.is_some()
    }

    /// Spread video at `kbps` (0 turns pacing off). Callers pass a few times the
    /// encoder bitrate so a keyframe goes out quickly but not in one burst.
    pub fn set_pace_kbps(&mut self, kbps: u32) {
        self.pace_bps = kbps as u64 * 1000;
    }

    fn pace(&mut self, bytes: usize) {
        if self.pace_bps == 0 {
            return;
        }
        let now = std::time::Instant::now();
        let drained = (now.duration_since(self.window_start).as_secs_f64() * self.pace_bps as f64
            / 8.0) as u64;
        if drained >= self.window_bytes {
            self.window_start = now;
            self.window_bytes = 0;
        }
        self.window_bytes += bytes as u64;
        if self.window_bytes > BURST_BYTES {
            let due = (self.window_bytes - BURST_BYTES) as f64 * 8.0 / self.pace_bps as f64;
            let ahead = due - now.duration_since(self.window_start).as_secs_f64();
            if ahead > 0.0005 {
                std::thread::sleep(Duration::from_secs_f64(ahead.min(0.05)));
            }
        }
    }

    pub fn send(
        &mut self,
        kind: StreamKind,
        pts_us: u64,
        keyframe: bool,
        data: &[u8],
    ) -> std::io::Result<()> {
        let p = match kind {
            StreamKind::Video => &mut self.video,
            StreamKind::Audio => &mut self.audio,
            StreamKind::Cursor => &mut self.cursor,
        };
        let mut pkts = p.packetize(kind, pts_us, keyframe, data);

        if let Some(crypto) = &self.crypto {
            for pkt in &mut pkts {
                if crypto.encrypt_packet(pkt).is_err() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "media encrypt failed",
                    ));
                }
            }
        }

        for pkt in pkts {
            if kind == StreamKind::Video {
                self.pace(pkt.len());
            }
            match self.sock.send_to(&pkt, self.dest) {
                Ok(n) => self.bytes_sent += n as u64,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RecvStats {
    pub video_loss: LossWindow,
    pub bytes: u64,
    pub frames_dropped: u32,
    pub keyframe_lost: bool,
    /// Packets dropped because AEAD authentication failed.
    pub decrypt_failures: u64,
    /// Packets dropped as replays after a successful authentication.
    pub replay_drops: u64,
}

#[derive(Default)]
struct Shared {
    video: Reassembler,
    audio: Reassembler,
    cursor: Reassembler,
    bytes: u64,
    decrypt_failures: u64,
    replay_drops: u64,
    video_replay: ReplayWindow,
    audio_replay: ReplayWindow,
    cursor_replay: ReplayWindow,
}

/// Cap on ciphertext held until `set_crypto`. A 1080p keyframe is well under this.
const PENDING_CRYPTO_PACKETS: usize = 512;

struct CryptoState {
    crypto: Option<SessionCrypto>,
    /// Ciphertext that arrived after `StartOk` but before the session key was attached.
    pending: VecDeque<Vec<u8>>,
}

pub struct MediaReceiver {
    pub port: u16,
    shared: Arc<Mutex<Shared>>,
    crypto: Arc<Mutex<CryptoState>>,
    /// When true, packets are held until `set_crypto` attaches the session key.
    require_crypto: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    packets: Arc<std::sync::atomic::AtomicU64>,
    video_tx: Sender<Frame>,
    audio_tx: Sender<Frame>,
    cursor_tx: Sender<Frame>,
    pub video_rx: Receiver<Frame>,
    pub audio_rx: Receiver<Frame>,
    pub cursor_rx: Receiver<Frame>,
}

impl MediaReceiver {
    pub fn bind(ip: IpAddr, session_id: u32) -> std::io::Result<Self> {
        Self::bind_inner(ip, session_id, None, false)
    }

    /// Bind a receiver with AEAD decryption enabled from the start.
    pub fn bind_encrypted(
        ip: IpAddr,
        session_id: u32,
        crypto: SessionCrypto,
    ) -> std::io::Result<Self> {
        Self::bind_inner(ip, session_id, Some(crypto), true)
    }

    /// Bind a receiver that will receive encrypted media after `set_crypto`.
    /// Packets that arrive before the session key is attached are held, never
    /// treated as plaintext, then decrypted once the key is installed.
    pub fn bind_awaiting_crypto(ip: IpAddr, session_id: u32) -> std::io::Result<Self> {
        Self::bind_inner(ip, session_id, None, true)
    }

    fn bind_inner(
        ip: IpAddr,
        session_id: u32,
        initial_crypto: Option<SessionCrypto>,
        require_crypto: bool,
    ) -> std::io::Result<Self> {
        let sock = UdpSocket::bind((ip, 0))?;
        tune(&sock, false);
        sock.set_read_timeout(Some(Duration::from_millis(200)))?;
        let port = sock.local_addr()?.port();
        let mut sh = Shared::default();
        sh.video.set_session(session_id);
        sh.audio.set_session(session_id);
        sh.cursor.set_session(session_id);
        let shared = Arc::new(Mutex::new(sh));
        let crypto = Arc::new(Mutex::new(CryptoState {
            crypto: initial_crypto,
            pending: VecDeque::new(),
        }));
        let require = Arc::new(AtomicBool::new(require_crypto));
        let stop = Arc::new(AtomicBool::new(false));
        let packets = Arc::new(std::sync::atomic::AtomicU64::new(0));
        // Dropping one video frame damages the picture until the next keyframe, so leave
        // room for a hiccup. The decoder catches up by not showing what is already old.
        let (vtx, vrx): (Sender<Frame>, Receiver<Frame>) = bounded(32);
        let (atx, arx) = bounded(64);
        let (ctx, crx) = bounded(32);
        let (s2, st2, cr2, req2, pk2, vtx2, atx2, ctx2) = (
            shared.clone(),
            stop.clone(),
            crypto.clone(),
            require.clone(),
            packets.clone(),
            vtx.clone(),
            atx.clone(),
            ctx.clone(),
        );
        std::thread::Builder::new()
            .name("udp-recv".into())
            .spawn(move || {
                let mut buf = vec![0u8; 2048];
                while !st2.load(Ordering::Relaxed) {
                    let n = match sock.recv(&mut buf) {
                        Ok(n) => n,
                        Err(_) => continue,
                    };
                    if n < HEADER_LEN {
                        continue;
                    }

                    let mut packet = buf[..n].to_vec();
                    let mut st = cr2.lock().unwrap();
                    if st.crypto.is_none() && req2.load(Ordering::Relaxed) {
                        // Hold ciphertext until the handshake installs the session key.
                        if st.pending.len() >= PENDING_CRYPTO_PACKETS {
                            st.pending.pop_front();
                        }
                        st.pending.push_back(packet);
                        continue;
                    }
                    let crypto_now = st.crypto.clone();
                    drop(st);
                    ingest_packet(
                        &mut packet,
                        crypto_now.as_ref(),
                        req2.load(Ordering::Relaxed),
                        &s2,
                        &pk2,
                        &vtx2,
                        &atx2,
                        &ctx2,
                    );
                }
            })?;
        Ok(MediaReceiver {
            port,
            shared,
            crypto,
            require_crypto: require,
            stop,
            packets,
            video_tx: vtx,
            audio_tx: atx,
            cursor_tx: ctx,
            video_rx: vrx,
            audio_rx: arx,
            cursor_rx: crx,
        })
    }

    /// Attach the session key after key exchange. Safe to call from the signaling thread
    /// while the receive loop is running. Held ciphertext is decrypted immediately so
    /// the first keyframe is not lost.
    pub fn set_crypto(&self, crypto: SessionCrypto) {
        let pending = {
            let mut st = self.crypto.lock().unwrap();
            st.crypto = Some(crypto.clone());
            std::mem::take(&mut st.pending)
        };
        self.require_crypto.store(true, Ordering::Relaxed);
        for mut packet in pending {
            ingest_packet(
                &mut packet,
                Some(&crypto),
                true,
                &self.shared,
                &self.packets,
                &self.video_tx,
                &self.audio_tx,
                &self.cursor_tx,
            );
        }
    }

    pub fn is_encrypted(&self) -> bool {
        self.crypto.lock().unwrap().crypto.is_some()
    }

    /// Parsed media packets received since bind. Used to detect a UDP black hole after StartOk.
    pub fn packets_received(&self) -> u64 {
        self.packets.load(Ordering::Relaxed)
    }

    /// Loss and throughput since the last call.
    pub fn take_stats(&self) -> RecvStats {
        let mut g = self.shared.lock().unwrap();
        let (frames_dropped, keyframe_lost) = g.video.take_dropped();
        RecvStats {
            video_loss: g.video.take_loss(),
            bytes: std::mem::take(&mut g.bytes),
            frames_dropped,
            keyframe_lost,
            decrypt_failures: std::mem::take(&mut g.decrypt_failures),
            replay_drops: std::mem::take(&mut g.replay_drops),
        }
    }
}

impl Drop for MediaReceiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn ingest_packet(
    packet: &mut [u8],
    crypto: Option<&SessionCrypto>,
    require_crypto: bool,
    shared: &Mutex<Shared>,
    packets: &std::sync::atomic::AtomicU64,
    video_tx: &Sender<Frame>,
    audio_tx: &Sender<Frame>,
    cursor_tx: &Sender<Frame>,
) {
    let n = packet.len();
    if n < HEADER_LEN {
        return;
    }
    let plain_len = if let Some(c) = crypto {
        if packet[28] & FLAG_ENCRYPTED == 0 {
            shared.lock().unwrap().decrypt_failures += 1;
            return;
        }
        match c.decrypt_packet(packet) {
            Ok(len) => len,
            Err(_) => {
                shared.lock().unwrap().decrypt_failures += 1;
                return;
            }
        }
    } else if require_crypto {
        return;
    } else {
        n - HEADER_LEN
    };

    let parse_len = HEADER_LEN + plain_len;
    let Ok((h, payload)) = Header::parse(&packet[..parse_len]) else {
        return;
    };
    packets.fetch_add(1, Ordering::Relaxed);

    let frame = {
        let mut g = shared.lock().unwrap();
        if h.flags & FLAG_ENCRYPTED != 0 {
            let window = match h.kind {
                StreamKind::Video => &mut g.video_replay,
                StreamKind::Audio => &mut g.audio_replay,
                StreamKind::Cursor => &mut g.cursor_replay,
            };
            if !window.accept(h.packet_seq) {
                g.replay_drops += 1;
                return;
            }
        }
        g.bytes += n as u64;
        match h.kind {
            StreamKind::Video => g.video.push(&h, payload),
            StreamKind::Audio => g.audio.push(&h, payload),
            StreamKind::Cursor => g.cursor.push(&h, payload),
        }
    };
    if let Some(f) = frame {
        let tx = match h.kind {
            StreamKind::Video => video_tx,
            StreamKind::Audio => audio_tx,
            StreamKind::Cursor => cursor_tx,
        };
        // Never block the socket loop: if the consumer is slow, drop.
        let _ = tx.try_send(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, UdpSocket};
    use zapcast_core::crypto::KeyPair;
    use zapcast_core::packet::Packetizer;

    fn session_pair(session_id: u32, pairing: Option<&[u8; 32]>) -> (SessionCrypto, SessionCrypto) {
        let pub_kp = KeyPair::generate();
        let view_kp = KeyPair::generate();
        let pub_pub = pub_kp.public_bytes();
        let view_pub = view_kp.public_bytes();
        let pub_shared = pub_kp.diffie_hellman(&view_pub).unwrap();
        let view_shared = view_kp.diffie_hellman(&pub_pub).unwrap();
        (
            SessionCrypto::derive(&pub_shared, session_id, pairing),
            SessionCrypto::derive(&view_shared, session_id, pairing),
        )
    }

    #[test]
    fn loopback_video_and_audio() {
        let lo: IpAddr = Ipv4Addr::LOCALHOST.into();
        let r = MediaReceiver::bind(lo, 9).unwrap();
        let mut s = MediaSender::new(lo, SocketAddr::new(lo, r.port), 9).unwrap();
        let big: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        s.send(StreamKind::Video, 1, true, &big).unwrap();
        s.send(StreamKind::Audio, 2, false, b"opus").unwrap();
        let cursor: Vec<u8> = (0..4000u32).map(|i| (i % 199) as u8).collect();
        s.send(StreamKind::Cursor, 3, false, &cursor).unwrap();
        let v = r.video_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(v.data, big);
        assert!(v.keyframe);
        let a = r.audio_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(a.data, b"opus");
        let c = r.cursor_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(c.data, cursor);
        let st = r.take_stats();
        assert_eq!(st.video_loss.loss_pct(), 0.0);
        assert!(st.bytes > 100_000);
        assert!(r.packets_received() >= 2);
    }

    #[test]
    fn packets_received_starts_at_zero() {
        let lo: IpAddr = Ipv4Addr::LOCALHOST.into();
        let r = MediaReceiver::bind(lo, 3).unwrap();
        assert_eq!(r.packets_received(), 0);
    }

    #[test]
    fn encrypted_loopback_video_and_audio() {
        let lo: IpAddr = Ipv4Addr::LOCALHOST.into();
        let session_id = 42u32;
        let (pub_crypto, view_crypto) = session_pair(session_id, None);

        let r = MediaReceiver::bind_encrypted(lo, session_id, view_crypto).unwrap();
        let mut s =
            MediaSender::new_encrypted(lo, SocketAddr::new(lo, r.port), session_id, pub_crypto)
                .unwrap();
        assert!(s.is_encrypted());

        let big: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
        s.send(StreamKind::Video, 100, true, &big).unwrap();
        s.send(StreamKind::Audio, 200, false, b"encrypted opus")
            .unwrap();
        let cursor: Vec<u8> = (0..4000u32).map(|i| (i % 199) as u8).collect();
        s.send(StreamKind::Cursor, 300, false, &cursor).unwrap();

        let v = r.video_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(v.data, big);
        assert!(v.keyframe);
        assert_eq!(v.pts_us, 100);

        let a = r.audio_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(a.data, b"encrypted opus");
        assert_eq!(a.pts_us, 200);

        let c = r.cursor_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(c.data, cursor);
        assert_eq!(c.pts_us, 300);

        let st = r.take_stats();
        assert_eq!(st.video_loss.loss_pct(), 0.0);
        assert_eq!(st.decrypt_failures, 0);
        assert_eq!(st.replay_drops, 0);
    }

    #[test]
    fn wrong_key_causes_decrypt_failures() {
        let lo: IpAddr = Ipv4Addr::LOCALHOST.into();
        let session_id = 99u32;
        let (send_crypto, _) = session_pair(session_id, None);
        let (_, recv_crypto) = session_pair(session_id, None);

        let r = MediaReceiver::bind_encrypted(lo, session_id, recv_crypto).unwrap();
        let mut s =
            MediaSender::new_encrypted(lo, SocketAddr::new(lo, r.port), session_id, send_crypto)
                .unwrap();

        s.send(StreamKind::Video, 1, true, b"test data").unwrap();
        std::thread::sleep(Duration::from_millis(150));

        let st = r.take_stats();
        assert!(st.decrypt_failures > 0, "expected decryption failures");
        assert!(
            r.video_rx.try_recv().is_err(),
            "no frame should be received"
        );
    }

    #[test]
    fn pairing_key_binds_encryption() {
        let lo: IpAddr = Ipv4Addr::LOCALHOST.into();
        let session_id = 77u32;
        let pairing_key = [0x42u8; 32];
        let (pub_crypto, view_crypto) = session_pair(session_id, Some(&pairing_key));

        let r = MediaReceiver::bind_encrypted(lo, session_id, view_crypto).unwrap();
        let mut s =
            MediaSender::new_encrypted(lo, SocketAddr::new(lo, r.port), session_id, pub_crypto)
                .unwrap();

        s.send(StreamKind::Video, 1, false, b"paired secret")
            .unwrap();
        let v = r.video_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(v.data, b"paired secret");
    }

    #[test]
    fn late_crypto_setup_via_set_crypto() {
        let lo: IpAddr = Ipv4Addr::LOCALHOST.into();
        let session_id = 55u32;
        let (pub_crypto, view_crypto) = session_pair(session_id, None);

        let r = MediaReceiver::bind_awaiting_crypto(lo, session_id).unwrap();
        assert!(!r.is_encrypted());

        // Ciphertext sent before the key is attached must not be accepted as plaintext.
        let mut early = MediaSender::new_encrypted(
            lo,
            SocketAddr::new(lo, r.port),
            session_id,
            pub_crypto.clone(),
        )
        .unwrap();
        early
            .send(StreamKind::Video, 1, true, b"too early")
            .unwrap();
        std::thread::sleep(Duration::from_millis(80));
        assert!(r.video_rx.try_recv().is_err());

        r.set_crypto(view_crypto);
        assert!(r.is_encrypted());

        // The held keyframe is decrypted as soon as the session key is installed.
        let held = r.video_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(held.data, b"too early");
        assert!(held.keyframe);

        // Same sender so packet_seq keeps increasing; a new sender would restart at 0
        // and the replay window would drop the packet.
        early
            .send(StreamKind::Video, 2, true, b"late crypto test")
            .unwrap();
        let v = r.video_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(v.data, b"late crypto test");
    }

    #[test]
    fn plaintext_is_not_held_as_awaiting_crypto() {
        let lo: IpAddr = Ipv4Addr::LOCALHOST.into();
        let session_id = 56u32;
        let (_pub_crypto, view_crypto) = session_pair(session_id, None);
        let r = MediaReceiver::bind_awaiting_crypto(lo, session_id).unwrap();
        let mut plain = MediaSender::new(lo, SocketAddr::new(lo, r.port), session_id).unwrap();
        plain
            .send(StreamKind::Video, 1, true, b"clear keyframe")
            .unwrap();
        std::thread::sleep(Duration::from_millis(80));
        r.set_crypto(view_crypto);
        std::thread::sleep(Duration::from_millis(80));
        assert!(
            r.video_rx.try_recv().is_err(),
            "plaintext must not be decoded after encryption is required"
        );
        assert!(r.take_stats().decrypt_failures >= 1);
    }

    #[test]
    fn replayed_packet_is_dropped() {
        let lo: IpAddr = Ipv4Addr::LOCALHOST.into();
        let session_id = 12u32;
        let (pub_crypto, view_crypto) = session_pair(session_id, None);
        let r = MediaReceiver::bind_encrypted(lo, session_id, view_crypto).unwrap();

        let mut packetizer = Packetizer::new_encrypted(session_id);
        let mut pkts = packetizer.packetize(StreamKind::Video, 1, true, b"once");
        pub_crypto.encrypt_packet(&mut pkts[0]).unwrap();

        let sock = UdpSocket::bind((lo, 0)).unwrap();
        let dest = SocketAddr::new(lo, r.port);
        sock.send_to(&pkts[0], dest).unwrap();
        let v = r.video_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(v.data, b"once");

        sock.send_to(&pkts[0], dest).unwrap();
        std::thread::sleep(Duration::from_millis(120));
        assert!(
            r.video_rx.try_recv().is_err(),
            "replay must not deliver a second frame"
        );
        let st = r.take_stats();
        assert!(st.replay_drops >= 1, "replay should be counted");
    }

    #[test]
    fn tampered_udp_packet_is_rejected() {
        let lo: IpAddr = Ipv4Addr::LOCALHOST.into();
        let session_id = 13u32;
        let (pub_crypto, view_crypto) = session_pair(session_id, None);
        let r = MediaReceiver::bind_encrypted(lo, session_id, view_crypto).unwrap();

        let mut packetizer = Packetizer::new_encrypted(session_id);
        let mut pkts = packetizer.packetize(StreamKind::Video, 1, true, b"tamper-me");
        pub_crypto.encrypt_packet(&mut pkts[0]).unwrap();
        pkts[0][HEADER_LEN] ^= 0xff;

        let sock = UdpSocket::bind((lo, 0)).unwrap();
        sock.send_to(&pkts[0], SocketAddr::new(lo, r.port)).unwrap();
        std::thread::sleep(Duration::from_millis(120));
        assert!(r.video_rx.try_recv().is_err());
        assert!(r.take_stats().decrypt_failures >= 1);
    }
}
