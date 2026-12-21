//! H.264 / HEVC access-unit inspection and parameter-set cache.
//!
//! D3D11VA (and some other hardware decoders) return `AVERROR_INVALIDDATA` when
//! the first packets are P-frames, parameter-set-only NALs, or an IDR that
//! arrived without SPS/PPS. The current decoder treated that as a hardware
//! failure and permanently fell back to software. This module:
//!
//! - recognises Annex B and length-prefixed (AVCC/HVCC) access units
//! - caches VPS/SPS/PPS as they arrive
//! - refuses to start decoding until a complete keyframe (params + IDR) is ready
//! - prepends cached parameter sets after a reset or source switch

use std::borrow::Cow;
use zapcast_core::proto::VideoCodec;

const ANNEX_B: [u8; 4] = [0, 0, 0, 1];

/// Cached parameter sets, each stored as a complete Annex B NAL (`00 00 00 01` + payload).
#[derive(Debug, Default, Clone)]
pub struct ParamCache {
    vps: Option<Vec<u8>>,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

impl ParamCache {
    pub fn has_h264(&self) -> bool {
        self.sps.is_some() && self.pps.is_some()
    }

    pub fn has_hevc(&self) -> bool {
        self.vps.is_some() && self.sps.is_some() && self.pps.is_some()
    }

    pub fn ready_for(&self, codec: VideoCodec) -> bool {
        match codec {
            VideoCodec::H264 => self.has_h264(),
            VideoCodec::Hevc => self.has_hevc(),
        }
    }

    fn store(&mut self, codec: VideoCodec, nal: &[u8]) {
        let annex = annex_b_nal(nal);
        match codec {
            VideoCodec::H264 => match nal_type_h264(nal) {
                7 => self.sps = Some(annex),
                8 => self.pps = Some(annex),
                _ => {}
            },
            VideoCodec::Hevc => match nal_type_hevc(nal) {
                32 => self.vps = Some(annex),
                33 => self.sps = Some(annex),
                34 => self.pps = Some(annex),
                _ => {}
            },
        }
    }

    fn prepend_missing(&self, codec: VideoCodec, nals: &[Nal<'_>], au: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        match codec {
            VideoCodec::H264 => {
                if !nals.iter().any(|n| nal_type_h264(n.payload) == 7) {
                    if let Some(sps) = &self.sps {
                        out.extend_from_slice(sps);
                    }
                }
                if !nals.iter().any(|n| nal_type_h264(n.payload) == 8) {
                    if let Some(pps) = &self.pps {
                        out.extend_from_slice(pps);
                    }
                }
            }
            VideoCodec::Hevc => {
                if !nals.iter().any(|n| nal_type_hevc(n.payload) == 32) {
                    if let Some(vps) = &self.vps {
                        out.extend_from_slice(vps);
                    }
                }
                if !nals.iter().any(|n| nal_type_hevc(n.payload) == 33) {
                    if let Some(sps) = &self.sps {
                        out.extend_from_slice(sps);
                    }
                }
                if !nals.iter().any(|n| nal_type_hevc(n.payload) == 34) {
                    if let Some(pps) = &self.pps {
                        out.extend_from_slice(pps);
                    }
                }
            }
        }
        if looks_like_annex_b(au) {
            out.extend_from_slice(au);
        } else {
            for nal in nals {
                out.extend_from_slice(&ANNEX_B);
                out.extend_from_slice(nal.payload);
            }
        }
        out
    }
}

/// What the decoder should do with one access unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateAction<'a> {
    /// Not enough information to start (or restart) hardware decode.
    Skip,
    /// Feed this access unit. `data` is Annex B and may have cached params prepended.
    Feed(Cow<'a, [u8]>),
}

/// Waits for a complete keyframe, then keeps parameter sets for later IDRs.
#[derive(Debug, Default, Clone)]
pub struct DecodeGate {
    cache: ParamCache,
    started: bool,
}

impl DecodeGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// After a decoder reset or source switch, wait for the next complete keyframe
    /// and prepend cached SPS/PPS (and VPS) when the IDR arrives without them.
    pub fn reset_for_new_stream(&mut self) {
        self.started = false;
    }

    pub fn started(&self) -> bool {
        self.started
    }

    pub fn cache(&self) -> &ParamCache {
        &self.cache
    }

    /// Inspect `data`, update the parameter-set cache, and decide whether the
    /// decoder should see this access unit.
    pub fn prepare<'a>(&mut self, codec: VideoCodec, data: &'a [u8]) -> GateAction<'a> {
        if data.is_empty() {
            return GateAction::Skip;
        }
        let nals = split_nals(data);
        if nals.is_empty() {
            return GateAction::Skip;
        }
        for nal in &nals {
            self.cache.store(codec, nal.payload);
        }
        let has_idr = nals.iter().any(|n| is_idr(codec, n.payload));
        if !self.started {
            if has_idr && self.cache.ready_for(codec) {
                self.started = true;
                return GateAction::Feed(self.feed_bytes(codec, &nals, data));
            }
            return GateAction::Skip;
        }
        if has_idr {
            return GateAction::Feed(self.feed_bytes(codec, &nals, data));
        }
        // After start, P-frames still need Annex B. Convert AVCC if needed.
        if looks_like_annex_b(data) {
            GateAction::Feed(Cow::Borrowed(data))
        } else {
            GateAction::Feed(Cow::Owned(to_annex_b(&nals)))
        }
    }

    fn feed_bytes<'a>(&self, codec: VideoCodec, nals: &[Nal<'_>], data: &'a [u8]) -> Cow<'a, [u8]> {
        let missing = match codec {
            VideoCodec::H264 => {
                !nals.iter().any(|n| nal_type_h264(n.payload) == 7)
                    || !nals.iter().any(|n| nal_type_h264(n.payload) == 8)
            }
            VideoCodec::Hevc => {
                !nals.iter().any(|n| nal_type_hevc(n.payload) == 32)
                    || !nals.iter().any(|n| nal_type_hevc(n.payload) == 33)
                    || !nals.iter().any(|n| nal_type_hevc(n.payload) == 34)
            }
        };
        if missing || !looks_like_annex_b(data) {
            Cow::Owned(self.cache.prepend_missing(codec, nals, data))
        } else {
            Cow::Borrowed(data)
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Nal<'a> {
    payload: &'a [u8],
}

fn nal_type_h264(nal: &[u8]) -> u8 {
    nal.first().copied().unwrap_or(0) & 0x1f
}

fn nal_type_hevc(nal: &[u8]) -> u8 {
    nal.first().map(|b| (b >> 1) & 0x3f).unwrap_or(0)
}

fn is_idr(codec: VideoCodec, nal: &[u8]) -> bool {
    match codec {
        VideoCodec::H264 => nal_type_h264(nal) == 5,
        VideoCodec::Hevc => matches!(nal_type_hevc(nal), 19 | 20),
    }
}

fn annex_b_nal(nal: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(4 + nal.len());
    v.extend_from_slice(&ANNEX_B);
    v.extend_from_slice(nal);
    v
}

fn to_annex_b(nals: &[Nal<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nals {
        out.extend_from_slice(&ANNEX_B);
        out.extend_from_slice(nal.payload);
    }
    out
}

/// True when `data` contains an Annex B start code.
pub fn looks_like_annex_b(data: &[u8]) -> bool {
    find_start_code(data, 0).is_some()
}

fn find_start_code(data: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                return Some((i, 3));
            }
            if i + 4 <= data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                return Some((i, 4));
            }
        }
        i += 1;
    }
    None
}

fn split_nals(data: &[u8]) -> Vec<Nal<'_>> {
    if looks_like_annex_b(data) {
        split_annex_b(data)
    } else {
        split_length_prefixed(data).unwrap_or_default()
    }
}

fn split_annex_b(data: &[u8]) -> Vec<Nal<'_>> {
    let mut nals = Vec::new();
    let Some((mut start, mut sc)) = find_start_code(data, 0) else {
        return nals;
    };
    loop {
        let payload_at = start + sc;
        match find_start_code(data, payload_at) {
            Some((next, next_sc)) => {
                if payload_at < next {
                    nals.push(Nal {
                        payload: &data[payload_at..next],
                    });
                }
                start = next;
                sc = next_sc;
            }
            None => {
                if payload_at < data.len() {
                    nals.push(Nal {
                        payload: &data[payload_at..],
                    });
                }
                break;
            }
        }
    }
    nals
}

fn split_length_prefixed(data: &[u8]) -> Option<Vec<Nal<'_>>> {
    let mut nals = Vec::new();
    let mut i = 0;
    while i + 4 <= data.len() {
        let len = u32::from_be_bytes(data[i..i + 4].try_into().ok()?) as usize;
        i += 4;
        if len == 0 || i + len > data.len() {
            return None;
        }
        nals.push(Nal {
            payload: &data[i..i + len],
        });
        i += len;
    }
    if i != data.len() || nals.is_empty() {
        None
    } else {
        Some(nals)
    }
}

/// True when this access unit is a complete start: parameter sets plus an IDR,
/// counting both NALs inside `data` and anything already cached.
pub fn is_complete_keyframe(codec: VideoCodec, data: &[u8], cache: &ParamCache) -> bool {
    let nals = split_nals(data);
    if !nals.iter().any(|n| is_idr(codec, n.payload)) {
        return false;
    }
    let mut tmp = cache.clone();
    for nal in &nals {
        tmp.store(codec, nal.payload);
    }
    tmp.ready_for(codec)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h264_sps() -> Vec<u8> {
        vec![0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x1f]
    }
    fn h264_pps() -> Vec<u8> {
        vec![0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80]
    }
    fn h264_idr() -> Vec<u8> {
        vec![0, 0, 0, 1, 0x65, 0x88, 0x84, 0x00]
    }
    fn h264_p() -> Vec<u8> {
        vec![0, 0, 0, 1, 0x41, 0x9a, 0x00]
    }
    fn h264_key() -> Vec<u8> {
        let mut v = h264_sps();
        v.extend(h264_pps());
        v.extend(h264_idr());
        v
    }

    #[test]
    fn skips_p_frame_before_first_keyframe() {
        let mut g = DecodeGate::new();
        assert_eq!(g.prepare(VideoCodec::H264, &h264_p()), GateAction::Skip);
        assert!(!g.started());
    }

    #[test]
    fn skips_parameter_sets_until_idr() {
        let mut g = DecodeGate::new();
        assert_eq!(g.prepare(VideoCodec::H264, &h264_sps()), GateAction::Skip);
        assert_eq!(g.prepare(VideoCodec::H264, &h264_pps()), GateAction::Skip);
        assert!(!g.started());
        match g.prepare(VideoCodec::H264, &h264_idr()) {
            GateAction::Feed(data) => {
                assert!(
                    data.windows(5).any(|w| w == [0, 0, 0, 1, 0x67]),
                    "SPS prepended: {data:?}"
                );
                assert!(
                    data.windows(5).any(|w| w == [0, 0, 0, 1, 0x68]),
                    "PPS prepended"
                );
                assert!(data.windows(5).any(|w| w == [0, 0, 0, 1, 0x65]), "IDR kept");
            }
            GateAction::Skip => panic!("IDR after cached SPS/PPS should start decode"),
        }
        assert!(g.started());
    }

    #[test]
    fn complete_keyframe_passes_through() {
        let mut g = DecodeGate::new();
        let key = h264_key();
        match g.prepare(VideoCodec::H264, &key) {
            GateAction::Feed(data) => assert_eq!(&*data, key.as_slice()),
            GateAction::Skip => panic!("complete keyframe skipped"),
        }
    }

    #[test]
    fn reset_prepends_cached_parameter_sets() {
        let mut g = DecodeGate::new();
        assert!(matches!(
            g.prepare(VideoCodec::H264, &h264_key()),
            GateAction::Feed(_)
        ));
        g.reset_for_new_stream();
        assert!(!g.started());
        assert_eq!(g.prepare(VideoCodec::H264, &h264_p()), GateAction::Skip);
        match g.prepare(VideoCodec::H264, &h264_idr()) {
            GateAction::Feed(data) => {
                assert!(is_complete_keyframe(VideoCodec::H264, &data, g.cache()));
            }
            GateAction::Skip => panic!("reset should restart on IDR with cached params"),
        }
    }

    #[test]
    fn garbage_is_skipped() {
        let mut g = DecodeGate::new();
        assert_eq!(
            g.prepare(VideoCodec::H264, &[0xff, 0x00, 0x11]),
            GateAction::Skip
        );
        assert_eq!(g.prepare(VideoCodec::H264, &[]), GateAction::Skip);
    }

    #[test]
    fn avcc_keyframe_is_converted_to_annex_b() {
        let sps = [0x67, 0x42, 0xe0, 0x1f];
        let pps = [0x68, 0xce, 0x3c, 0x80];
        let idr = [0x65, 0x88, 0x84, 0x00];
        let mut au = Vec::new();
        for nal in [&sps[..], &pps[..], &idr[..]] {
            au.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            au.extend_from_slice(nal);
        }
        let mut g = DecodeGate::new();
        match g.prepare(VideoCodec::H264, &au) {
            GateAction::Feed(data) => {
                assert!(looks_like_annex_b(&data));
                assert!(is_complete_keyframe(
                    VideoCodec::H264,
                    &data,
                    &ParamCache::default()
                ));
            }
            GateAction::Skip => panic!("AVCC keyframe skipped"),
        }
    }

    #[test]
    fn hevc_needs_vps_sps_pps_and_idr() {
        let vps = [0, 0, 0, 1, 0x40, 0x01, 0x0c];
        let sps = [0, 0, 0, 1, 0x42, 0x01, 0x01];
        let pps = [0, 0, 0, 1, 0x44, 0x01, 0xc0];
        let idr = [0, 0, 0, 1, 0x26, 0x01, 0xaf];
        let mut g = DecodeGate::new();
        assert_eq!(g.prepare(VideoCodec::Hevc, &idr), GateAction::Skip);
        let _ = g.prepare(VideoCodec::Hevc, &vps);
        let _ = g.prepare(VideoCodec::Hevc, &sps);
        let _ = g.prepare(VideoCodec::Hevc, &pps);
        match g.prepare(VideoCodec::Hevc, &idr) {
            GateAction::Feed(data) => {
                assert!(data.windows(5).any(|w| w[4] == 0x40));
                assert!(data.windows(5).any(|w| w[4] == 0x26));
            }
            GateAction::Skip => panic!("HEVC IDR after params skipped"),
        }
    }
}
