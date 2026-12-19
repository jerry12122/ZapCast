//! UDP media sender and receiver.
use crossbeam_channel::{bounded, Receiver, Sender};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zapcast_core::packet::{Frame, Header, LossWindow, Packetizer, Reassembler, StreamKind};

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
        Ok(MediaSender { sock, dest, video: Packetizer::new(session_id), audio: Packetizer::new(session_id), cursor: Packetizer::new(session_id), bytes_sent: 0, pace_bps: 0, window_start: std::time::Instant::now(), window_bytes: 0 })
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
        // Start a new window once the previous one has drained.
        let drained = (now.duration_since(self.window_start).as_secs_f64() * self.pace_bps as f64 / 8.0) as u64;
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

    pub fn send(&mut self, kind: StreamKind, pts_us: u64, keyframe: bool, data: &[u8]) -> std::io::Result<()> {
        let p = match kind {
            StreamKind::Video => &mut self.video,
            StreamKind::Audio => &mut self.audio,
            StreamKind::Cursor => &mut self.cursor,
        };
        let pkts = p.packetize(kind, pts_us, keyframe, data);
        for pkt in pkts {
            if kind == StreamKind::Video {
                self.pace(pkt.len());
            }
            match self.sock.send_to(&pkt, self.dest) {
                Ok(n) => self.bytes_sent += n as u64,
                // A full socket buffer drops this packet like the network would.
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
}

#[derive(Default)]
struct Shared {
    video: Reassembler,
    audio: Reassembler,
    cursor: Reassembler,
    bytes: u64,
}

pub struct MediaReceiver {
    pub port: u16,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    pub video_rx: Receiver<Frame>,
    pub audio_rx: Receiver<Frame>,
    pub cursor_rx: Receiver<Frame>,
}

impl MediaReceiver {
    pub fn bind(ip: IpAddr, session_id: u32) -> std::io::Result<Self> {
        let sock = UdpSocket::bind((ip, 0))?;
        tune(&sock, false);
        sock.set_read_timeout(Some(Duration::from_millis(200)))?;
        let port = sock.local_addr()?.port();
        let mut sh = Shared::default();
        sh.video.set_session(session_id);
        sh.audio.set_session(session_id);
        sh.cursor.set_session(session_id);
        let shared = Arc::new(Mutex::new(sh));
        let stop = Arc::new(AtomicBool::new(false));
        let (vtx, vrx): (Sender<Frame>, Receiver<Frame>) = bounded(8);
        let (atx, arx) = bounded(64);
        let (ctx, crx) = bounded(32);
        let (s2, st2) = (shared.clone(), stop.clone());
        std::thread::Builder::new().name("udp-recv".into()).spawn(move || {
            let mut buf = vec![0u8; 2048];
            while !st2.load(Ordering::Relaxed) {
                let n = match sock.recv(&mut buf) {
                    Ok(n) => n,
                    Err(_) => continue,
                };
                let Ok((h, payload)) = Header::parse(&buf[..n]) else { continue };
                let frame = {
                    let mut g = s2.lock().unwrap();
                    g.bytes += n as u64;
                    match h.kind {
                        StreamKind::Video => g.video.push(&h, payload),
                        StreamKind::Audio => g.audio.push(&h, payload),
                        StreamKind::Cursor => g.cursor.push(&h, payload),
                    }
                };
                if let Some(f) = frame {
                    let tx = match h.kind {
                        StreamKind::Video => &vtx,
                        StreamKind::Audio => &atx,
                        StreamKind::Cursor => &ctx,
                    };
                    // Never block the socket loop: if the consumer is slow, drop.
                    let _ = tx.try_send(f);
                }
            }
        })?;
        Ok(MediaReceiver { port, shared, stop, video_rx: vrx, audio_rx: arx, cursor_rx: crx })
    }

    /// Loss and throughput since the last call.
    pub fn take_stats(&self) -> RecvStats {
        let mut g = self.shared.lock().unwrap();
        let (frames_dropped, keyframe_lost) = g.video.take_dropped();
        RecvStats { video_loss: g.video.take_loss(), bytes: std::mem::take(&mut g.bytes), frames_dropped, keyframe_lost }
    }
}

impl Drop for MediaReceiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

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
    }
}
