//! UDP media packets: a small fixed header, fragmentation of encoded frames, and
//! reassembly with loss accounting (§4.3). Lost frames are not retransmitted.
use std::collections::BTreeMap;

pub const MAGIC: u16 = 0x5A43; // "ZC"
pub const WIRE_VERSION: u8 = 1;
pub const HEADER_LEN: usize = 32;
/// AEAD tag length (ChaCha20-Poly1305).
pub const AEAD_TAG_LEN: usize = 16;
/// Payload bytes per UDP packet for unencrypted streams; keeps packets under a 1500-byte Ethernet MTU with room for IP/UDP and VPN overhead.
pub const MAX_PAYLOAD: usize = 1200;
/// Payload bytes per UDP packet for encrypted streams; accounts for the 16-byte AEAD tag.
pub const MAX_PAYLOAD_ENCRYPTED: usize = MAX_PAYLOAD - AEAD_TAG_LEN;

pub const FLAG_KEYFRAME: u8 = 1;
/// Set on packets whose payload is ChaCha20-Poly1305 ciphertext || tag.
pub const FLAG_ENCRYPTED: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum StreamKind {
    Video = 1,
    Audio = 2,
    /// Cursor overlay updates. Ignored by peers that do not advertise `cursor-overlay`.
    Cursor = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub kind: StreamKind,
    pub session_id: u32,
    pub packet_seq: u32,
    pub frame_id: u32,
    pub pts_us: u64,
    pub frag_idx: u16,
    pub frag_count: u16,
    pub flags: u8,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PacketError {
    #[error("packet too short")]
    Short,
    #[error("bad magic or version")]
    BadMagic,
    #[error("unknown stream kind {0}")]
    Kind(u8),
    #[error("bad fragment index")]
    Frag,
}

impl Header {
    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&MAGIC.to_be_bytes());
        out.push(WIRE_VERSION);
        out.push(self.kind as u8);
        out.extend_from_slice(&self.session_id.to_be_bytes());
        out.extend_from_slice(&self.packet_seq.to_be_bytes());
        out.extend_from_slice(&self.frame_id.to_be_bytes());
        out.extend_from_slice(&self.pts_us.to_be_bytes());
        out.extend_from_slice(&self.frag_idx.to_be_bytes());
        out.extend_from_slice(&self.frag_count.to_be_bytes());
        out.push(self.flags);
        out.extend_from_slice(&[0, 0, 0]);
    }

    pub fn parse(buf: &[u8]) -> Result<(Header, &[u8]), PacketError> {
        if buf.len() < HEADER_LEN {
            return Err(PacketError::Short);
        }
        let be16 = |i: usize| u16::from_be_bytes([buf[i], buf[i + 1]]);
        let be32 = |i: usize| u32::from_be_bytes(buf[i..i + 4].try_into().unwrap());
        if be16(0) != MAGIC || buf[2] != WIRE_VERSION {
            return Err(PacketError::BadMagic);
        }
        let kind = match buf[3] {
            1 => StreamKind::Video,
            2 => StreamKind::Audio,
            3 => StreamKind::Cursor,
            k => return Err(PacketError::Kind(k)),
        };
        let h = Header {
            kind,
            session_id: be32(4),
            packet_seq: be32(8),
            frame_id: be32(12),
            pts_us: u64::from_be_bytes(buf[16..24].try_into().unwrap()),
            frag_idx: be16(24),
            frag_count: be16(26),
            flags: buf[28],
        };
        if h.frag_count == 0 || h.frag_idx >= h.frag_count {
            return Err(PacketError::Frag);
        }
        Ok((h, &buf[HEADER_LEN..]))
    }
}

/// Splits frames into packets and numbers them.
#[derive(Debug, Default)]
pub struct Packetizer {
    pub session_id: u32,
    next_seq: u32,
    next_frame: u32,
    encrypted: bool,
}

impl Packetizer {
    pub fn new(session_id: u32) -> Self {
        Packetizer { session_id, next_seq: 0, next_frame: 0, encrypted: false }
    }

    /// Create a packetizer for encrypted streams (uses smaller payload chunks).
    pub fn new_encrypted(session_id: u32) -> Self {
        Packetizer { session_id, next_seq: 0, next_frame: 0, encrypted: true }
    }

    /// Set whether this packetizer produces encrypted packets.
    pub fn set_encrypted(&mut self, encrypted: bool) {
        self.encrypted = encrypted;
    }

    /// Whether encryption mode is enabled.
    pub fn is_encrypted(&self) -> bool {
        self.encrypted
    }

    /// Maximum payload size for the current mode.
    pub fn max_payload(&self) -> usize {
        if self.encrypted { MAX_PAYLOAD_ENCRYPTED } else { MAX_PAYLOAD }
    }

    /// Packetize a frame. Each returned packet has: header (32 bytes) + payload.
    /// For encrypted mode, the caller must encrypt the payload and append the tag.
    pub fn packetize(&mut self, kind: StreamKind, pts_us: u64, keyframe: bool, data: &[u8]) -> Vec<Vec<u8>> {
        let max_payload = self.max_payload();
        let chunks: Vec<&[u8]> = if data.is_empty() { vec![&[][..]] } else { data.chunks(max_payload).collect() };
        let frag_count = chunks.len().min(u16::MAX as usize) as u16;
        let frame_id = self.next_frame;
        self.next_frame = self.next_frame.wrapping_add(1);
        chunks
            .into_iter()
            .take(frag_count as usize)
            .enumerate()
            .map(|(i, c)| {
                let h = Header {
                    kind,
                    session_id: self.session_id,
                    packet_seq: self.next_seq,
                    frame_id,
                    pts_us,
                    frag_idx: i as u16,
                    frag_count,
                    flags: (if keyframe { FLAG_KEYFRAME } else { 0 }) | if self.encrypted { FLAG_ENCRYPTED } else { 0 },
                };
                self.next_seq = self.next_seq.wrapping_add(1);
                let reserve = HEADER_LEN + c.len() + if self.encrypted { AEAD_TAG_LEN } else { 0 };
                let mut out = Vec::with_capacity(reserve);
                h.write(&mut out);
                out.extend_from_slice(c);
                out
            })
            .collect()
    }

    /// Return the current packet sequence number (for external tracking).
    pub fn current_seq(&self) -> u32 {
        self.next_seq
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub frame_id: u32,
    pub pts_us: u64,
    pub keyframe: bool,
    pub data: Vec<u8>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct LossWindow {
    pub expected: u64,
    pub received: u64,
}

impl LossWindow {
    pub fn loss_pct(&self) -> f32 {
        if self.expected == 0 {
            0.0
        } else {
            (self.expected.saturating_sub(self.received)) as f32 * 100.0 / self.expected as f32
        }
    }
}

struct Partial {
    pts_us: u64,
    keyframe: bool,
    frags: Vec<Option<Vec<u8>>>,
    have: usize,
}

/// Rebuilds frames from packets of one stream. Frames are delivered in order; when a newer
/// frame completes, older incomplete ones are dropped (no retransmission, §4.3).
#[derive(Default)]
pub struct Reassembler {
    session_id: Option<u32>,
    partial: BTreeMap<u32, Partial>,
    last_delivered: Option<u32>,
    highest_seq: Option<u32>,
    window: LossWindow,
    /// Frames dropped since the last call to `take_dropped`.
    dropped: u32,
    dropped_keyframe: bool,
}

fn seq_newer(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

impl Reassembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Only packets of this session are accepted; packets of an old session are ignored.
    pub fn set_session(&mut self, id: u32) {
        *self = Reassembler { session_id: Some(id), ..Default::default() };
    }

    pub fn push(&mut self, h: &Header, payload: &[u8]) -> Option<Frame> {
        if let Some(s) = self.session_id {
            if s != h.session_id {
                return None;
            }
        }
        // Loss accounting by packet sequence.
        match self.highest_seq {
            None => {
                self.highest_seq = Some(h.packet_seq);
                self.window.expected += 1;
            }
            Some(hi) if seq_newer(h.packet_seq, hi) => {
                self.window.expected += h.packet_seq.wrapping_sub(hi) as u64;
                self.highest_seq = Some(h.packet_seq);
            }
            _ => {}
        }
        self.window.received += 1;

        if let Some(last) = self.last_delivered {
            if !seq_newer(h.frame_id, last) {
                return None; // late packet of an already delivered or dropped frame
            }
        }
        let p = self.partial.entry(h.frame_id).or_insert_with(|| Partial {
            pts_us: h.pts_us,
            keyframe: h.flags & FLAG_KEYFRAME != 0,
            frags: vec![None; h.frag_count as usize],
            have: 0,
        });
        if p.frags.len() != h.frag_count as usize {
            return None;
        }
        let slot = &mut p.frags[h.frag_idx as usize];
        if slot.is_none() {
            *slot = Some(payload.to_vec());
            p.have += 1;
        }
        if p.have < p.frags.len() {
            // Bound memory: keep at most 8 frames in flight.
            while self.partial.len() > 8 {
                let oldest = *self.partial.keys().next().unwrap();
                self.drop_frame(oldest);
            }
            return None;
        }
        let done = self.partial.remove(&h.frame_id).unwrap();
        let older: Vec<u32> = self.partial.keys().copied().filter(|&id| seq_newer(h.frame_id, id)).collect();
        for id in older {
            self.drop_frame(id);
        }
        if let Some(last) = self.last_delivered {
            // Every frame between the last delivered one and this one is lost,
            // whether some of its packets arrived or none did.
            self.dropped += h.frame_id.wrapping_sub(last).saturating_sub(1);
        }
        self.last_delivered = Some(h.frame_id);
        let mut data = Vec::with_capacity(done.frags.iter().map(|f| f.as_ref().map_or(0, |v| v.len())).sum());
        for f in done.frags {
            data.extend_from_slice(&f.unwrap());
        }
        Some(Frame { frame_id: h.frame_id, pts_us: done.pts_us, keyframe: done.keyframe, data })
    }

    fn drop_frame(&mut self, id: u32) {
        if let Some(p) = self.partial.remove(&id) {
            if p.keyframe {
                self.dropped_keyframe = true;
            }
        }
    }

    /// Packet loss in the window since the last call, then resets the window.
    pub fn take_loss(&mut self) -> LossWindow {
        std::mem::take(&mut self.window)
    }

    /// (frames lost since last call, whether a keyframe was among them)
    pub fn take_dropped(&mut self) -> (u32, bool) {
        let r = (self.dropped, self.dropped_keyframe);
        self.dropped = 0;
        self.dropped_keyframe = false;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(r: &mut Reassembler, pkts: &[Vec<u8>]) -> Vec<Frame> {
        pkts.iter().filter_map(|p| {
            let (h, pl) = Header::parse(p).unwrap();
            r.push(&h, pl)
        }).collect()
    }

    #[test]
    fn cursor_kind_roundtrip() {
        let h = Header { kind: StreamKind::Cursor, session_id: 1, packet_seq: 2, frame_id: 3, pts_us: 4, frag_idx: 0, frag_count: 1, flags: 0 };
        let mut b = Vec::new();
        h.write(&mut b);
        let (h2, _) = Header::parse(&b).unwrap();
        assert_eq!(h2.kind, StreamKind::Cursor);
    }

    #[test]
    fn header_roundtrip() {
        let h = Header { kind: StreamKind::Audio, session_id: 7, packet_seq: 99, frame_id: 3, pts_us: 123456789, frag_idx: 1, frag_count: 2, flags: 1 };
        let mut b = Vec::new();
        h.write(&mut b);
        assert_eq!(b.len(), HEADER_LEN);
        b.extend_from_slice(b"xy");
        let (h2, pl) = Header::parse(&b).unwrap();
        assert_eq!(h2, h);
        assert_eq!(pl, b"xy");
        assert_eq!(Header::parse(&b[..10]), Err(PacketError::Short));
        b[0] = 0;
        assert_eq!(Header::parse(&b), Err(PacketError::BadMagic));
    }

    #[test]
    fn fragments_and_reassembles_out_of_order() {
        let mut p = Packetizer::new(5);
        let data: Vec<u8> = (0..5000u32).map(|i| i as u8).collect();
        let mut pkts = p.packetize(StreamKind::Video, 1000, true, &data);
        assert_eq!(pkts.len(), 5);
        pkts.reverse();
        let mut r = Reassembler::new();
        r.set_session(5);
        let frames = feed(&mut r, &pkts);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].data, data);
        assert!(frames[0].keyframe);
        assert_eq!(r.take_loss().loss_pct(), 0.0);
    }

    #[test]
    fn incomplete_frame_is_dropped_when_newer_completes() {
        let mut p = Packetizer::new(1);
        let f0 = p.packetize(StreamKind::Video, 0, true, &[1u8; 3000]);
        let f1 = p.packetize(StreamKind::Video, 16, false, &[2u8; 100]);
        let mut r = Reassembler::new();
        r.set_session(1);
        // lose one fragment of the keyframe
        let mut got = feed(&mut r, &f0[..2]);
        got.extend(feed(&mut r, &f1));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].frame_id, 1);
        let (_, kf) = r.take_dropped();
        assert!(kf, "losing a keyframe must be reported");
        let loss = r.take_loss();
        assert_eq!(loss.expected, 4);
        assert_eq!(loss.received, 3);
        assert!((loss.loss_pct() - 25.0).abs() < 0.01);
    }

    #[test]
    fn ignores_other_sessions_and_late_packets() {
        let mut a = Packetizer::new(1);
        let mut b = Packetizer::new(2);
        let mut r = Reassembler::new();
        r.set_session(2);
        assert!(feed(&mut r, &a.packetize(StreamKind::Video, 0, true, b"old")).is_empty());
        let f = b.packetize(StreamKind::Video, 0, true, b"new");
        assert_eq!(feed(&mut r, &f).len(), 1);
        // duplicate delivery of the same frame is ignored
        assert!(feed(&mut r, &f).is_empty());
    }

    #[test]
    fn empty_frame_roundtrips() {
        let mut p = Packetizer::new(0);
        let pk = p.packetize(StreamKind::Audio, 5, false, &[]);
        let mut r = Reassembler::new();
        let f = feed(&mut r, &pk);
        assert_eq!(f.len(), 1);
        assert!(f[0].data.is_empty());
    }

    #[test]
    fn encrypted_packetizer_uses_smaller_chunks() {
        let mut plain = Packetizer::new(1);
        let mut enc = Packetizer::new_encrypted(1);
        assert_eq!(plain.max_payload(), MAX_PAYLOAD);
        assert_eq!(enc.max_payload(), MAX_PAYLOAD_ENCRYPTED);
        assert_eq!(MAX_PAYLOAD - MAX_PAYLOAD_ENCRYPTED, AEAD_TAG_LEN);

        let data: Vec<u8> = (0..2500u32).map(|i| i as u8).collect();
        let plain_pkts = plain.packetize(StreamKind::Video, 0, true, &data);
        let enc_pkts = enc.packetize(StreamKind::Video, 0, true, &data);
        // Encrypted mode should produce more packets due to smaller payload size
        assert!(enc_pkts.len() >= plain_pkts.len());

        // Each packet should have room for the tag
        for pkt in &enc_pkts {
            let (_, payload) = Header::parse(pkt).unwrap();
            assert!(payload.len() <= MAX_PAYLOAD_ENCRYPTED);
        }
    }

    #[test]
    fn packetizer_set_encrypted() {
        let mut p = Packetizer::new(1);
        assert!(!p.is_encrypted());
        p.set_encrypted(true);
        assert!(p.is_encrypted());
        assert_eq!(p.max_payload(), MAX_PAYLOAD_ENCRYPTED);
    }
}
