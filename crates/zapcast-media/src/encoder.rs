//! Video encoder: tries each candidate of the fallback chain until one opens (§12.6).
use crate::VideoFrame;
use ffmpeg_next as ff;
use ff::format::Pixel;
use ff::software::scaling;
use zapcast_core::codec::{chain, BitrateCapability, EncoderCandidate, Vendor};
use zapcast_core::proto::VideoCodec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderConfig {
    /// Input (captured) size.
    pub src_width: u32,
    pub src_height: u32,
    /// Encoded size; differs from the source after an ABR resolution cut.
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
}

#[derive(Debug, Clone)]
pub struct EncodedPacket {
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub pts_us: u64,
}

/// Result of a bitrate change attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitrateChangeResult {
    /// No change needed (bitrate already at requested value).
    NoOp,
    /// Bitrate changed in place; the encoder was not reopened.
    Seamless,
    /// Encoder was reopened to apply the new bitrate.
    Reopened,
}

pub struct VideoEncoder {
    enc: ff::encoder::Video,
    scaler: scaling::Context,
    pix: Pixel,
    pub candidate: EncoderCandidate,
    pub cfg: EncoderConfig,
    /// Why earlier candidates were skipped, for the log and the stats line.
    pub skipped: Vec<(String, String)>,
    force_key: bool,
    /// Constrained baseline H.264 for browsers (zapcast-web).
    browser: bool,
    src: ff::frame::Video,
    dst: ff::frame::Video,
}

fn options(c: &EncoderCandidate, cfg: &EncoderConfig, browser: bool) -> ff::Dictionary<'static> {
    let mut d = ff::Dictionary::new();
    let mut set = |k: &str, v: &str| d.set(k, v);
    match c.vendor {
        Vendor::Nvidia => {
            set("preset", "p1");
            set("tune", "ull");
            set("rc", "cbr");
            set("zerolatency", "1");
            set("delay", "0");
            set("forced-idr", "1");
            set("intra-refresh", "1");
        }
        Vendor::Amd => {
            set("usage", "ultralowlatency");
            set("quality", "speed");
            set("rc", "cbr");
            set("header_insertion_mode", "idr");
        }
        Vendor::Intel => {
            set("preset", "veryfast");
            set("async_depth", "1");
            set("look_ahead", "0");
            set("low_delay_brc", "1");
            set("forced_idr", "1");
        }
        Vendor::MediaFoundation => {
            set("hw_encoding", "1");
            set("rate_control", "cbr");
            set("scenario", "display_remoting");
        }
        Vendor::Software => {
            if c.ffmpeg_name == "libx264" {
                set("preset", "veryfast");
                set("tune", "zerolatency");
                set("forced-idr", "1");
            } else {
                set("allow_skip_frames", "0");
            }
        }
    }
    if browser {
        // Every browser decodes constrained baseline, including Firefox's OpenH264.
        let profile = match (c.vendor, c.ffmpeg_name) {
            (Vendor::Nvidia, _) | (Vendor::Intel, _) => Some("baseline"),
            (Vendor::Amd, _) => Some("constrained_baseline"),
            (Vendor::Software, "libx264") => Some("baseline"),
            (Vendor::Software, _) => Some("constrained_baseline"),
            (Vendor::MediaFoundation, _) => None,
        };
        if let Some(p) = profile {
            set("profile", p);
        }
    }
    let _ = cfg;
    d
}

fn open_one(c: &EncoderCandidate, cfg: &EncoderConfig, browser: bool) -> Result<(ff::encoder::Video, Pixel), String> {
    let codec = ff::encoder::find_by_name(c.ffmpeg_name).ok_or("not built into this FFmpeg")?;
    let formats: Vec<Pixel> = codec.video().ok().and_then(|v| v.formats().map(|f| f.collect())).unwrap_or_default();
    let pix = if formats.is_empty() || formats.contains(&Pixel::NV12) { Pixel::NV12 } else if formats.contains(&Pixel::YUV420P) { Pixel::YUV420P } else { formats[0] };
    let ctx = ff::codec::context::Context::new_with_codec(codec);
    let mut e = ctx.encoder().video().map_err(|e| e.to_string())?;
    e.set_width(cfg.width);
    e.set_height(cfg.height);
    e.set_format(pix);
    e.set_time_base((1, 1_000_000));
    e.set_frame_rate(Some((cfg.fps as i32, 1)));
    e.set_bit_rate(cfg.bitrate_kbps as usize * 1000);
    e.set_max_bit_rate(cfg.bitrate_kbps as usize * 1000);
    e.set_max_b_frames(0);
    // Recovery uses forced keyframes (§4.2, §12.5); a keyframe every 2 s is the
    // safety net when a request is lost or an encoder ignores it.
    e.set_gop(cfg.fps.max(1) * 2);
    unsafe {
        let p = e.as_mut_ptr();
        // One-frame VBV (§4.2).
        (*p).rc_buffer_size = (cfg.bitrate_kbps as i64 * 1000 / cfg.fps.max(1) as i64) as i32;
        (*p).flags |= ff::ffi::AV_CODEC_FLAG_LOW_DELAY as i32;
    }
    let opened = e.open_with(options(c, cfg, browser)).map_err(|e| e.to_string())?;
    Ok((opened, pix))
}

fn new_frame(fmt: Pixel, w: u32, h: u32) -> ff::frame::Video {
    ff::frame::Video::new(fmt, w, h)
}

impl VideoEncoder {
    /// Open the first encoder that works. `allow_hardware=false` forces software.
    pub fn open(cfg: EncoderConfig, viewer_hevc: bool, allow_hardware: bool) -> anyhow::Result<Self> {
        Self::open_chain(cfg, viewer_hevc, allow_hardware, false)
    }

    /// H.264 constrained baseline for WebRTC in browsers (docs/plan/web-receiver.md §4).
    pub fn open_for_browser(cfg: EncoderConfig, allow_hardware: bool) -> anyhow::Result<Self> {
        Self::open_chain(cfg, false, allow_hardware, true)
    }

    fn open_chain(cfg: EncoderConfig, viewer_hevc: bool, allow_hardware: bool, browser: bool) -> anyhow::Result<Self> {
        crate::init();
        let mut skipped = Vec::new();
        for c in chain(viewer_hevc, allow_hardware) {
            match Self::open_with(c, cfg, browser) {
                Ok(mut me) => {
                    me.skipped = skipped;
                    log::info!(
                        "encoder: using {} ({}x{} @{} {} kbps); bitrate change: {}",
                        c.ffmpeg_name,
                        cfg.width,
                        cfg.height,
                        cfg.fps,
                        cfg.bitrate_kbps,
                        c.bitrate_capability().log_label()
                    );
                    return Ok(me);
                }
                Err(e) => {
                    log::info!("encoder: {} unavailable: {e}", c.ffmpeg_name);
                    skipped.push((c.ffmpeg_name.to_string(), e));
                }
            }
        }
        anyhow::bail!("沒有可用的視訊編碼器：{skipped:?}")
    }

    pub fn open_candidate(c: EncoderCandidate, cfg: EncoderConfig) -> Result<Self, String> {
        Self::open_with(c, cfg, false)
    }

    fn open_with(c: EncoderCandidate, cfg: EncoderConfig, browser: bool) -> Result<Self, String> {
        let (enc, pix) = open_one(&c, &cfg, browser)?;
        let scaler = scaling::Context::get(Pixel::BGRA, cfg.src_width, cfg.src_height, pix, cfg.width, cfg.height, scaling::Flags::FAST_BILINEAR).map_err(|e| e.to_string())?;
        // Test one frame: some hardware encoders open fine and fail on the first frame
        // when the driver or GPU is missing.
        let mut me = VideoEncoder {
            enc,
            scaler,
            pix,
            candidate: c,
            cfg,
            skipped: vec![],
            force_key: true,
            browser,
            src: new_frame(Pixel::BGRA, cfg.src_width, cfg.src_height),
            dst: new_frame(pix, cfg.width, cfg.height),
        };
        let blank = VideoFrame { width: cfg.src_width, height: cfg.src_height, stride: cfg.src_width as usize * 4, data: vec![0; cfg.src_width as usize * cfg.src_height as usize * 4], pts_us: 0 };
        me.encode(&blank).map_err(|e| format!("first frame failed: {e}"))?;
        // Restart cleanly so the probe frame never reaches the viewer.
        let (enc, _) = open_one(&c, &cfg, browser)?;
        me.enc = enc;
        me.force_key = true;
        Ok(me)
    }

    /// Open the same encoder again with new settings (size change), keeping the
    /// browser profile when this one has it.
    pub fn reopen(&self, cfg: EncoderConfig) -> Result<Self, String> {
        Self::open_with(self.candidate, cfg, self.browser)
    }

    pub fn codec(&self) -> VideoCodec {
        self.candidate.codec
    }

    pub fn request_keyframe(&mut self) {
        self.force_key = true;
    }

    /// Change bitrate for the next frames (§12.10).
    ///
    /// NVENC re-reads `AVCodecContext.bit_rate` (and the matching VBV fields) on
    /// later frames, so the live context is updated in place. AMF and Media
    /// Foundation copy the rate-control settings at `avcodec_open2` and ignore
    /// later writes, so those encoders — and the software fallbacks — are
    /// reopened. Writing the context and hoping is not enough: a silent no-op
    /// would leave ABR unable to drop the bitrate.
    pub fn set_bitrate(&mut self, kbps: u32) -> anyhow::Result<BitrateChangeResult> {
        if kbps == self.cfg.bitrate_kbps {
            return Ok(BitrateChangeResult::NoOp);
        }
        let old_kbps = self.cfg.bitrate_kbps;
        self.cfg.bitrate_kbps = kbps;
        match self.candidate.bitrate_capability() {
            BitrateCapability::Seamless => {
                self.apply_bitrate_inplace(kbps);
                log::info!(
                    "encoder: {} seamless bitrate change {} → {} kbps",
                    self.candidate.ffmpeg_name,
                    old_kbps,
                    kbps
                );
                Ok(BitrateChangeResult::Seamless)
            }
            BitrateCapability::RequiresReopen => self.reopen_for_bitrate(old_kbps, kbps),
        }
    }

    /// Apply bitrate, max rate, and one-frame VBV on the live context.
    fn apply_bitrate_inplace(&mut self, kbps: u32) {
        unsafe {
            let p = self.enc.as_mut_ptr();
            (*p).bit_rate = kbps as i64 * 1000;
            (*p).rc_max_rate = kbps as i64 * 1000;
            (*p).rc_buffer_size = (kbps as i64 * 1000 / self.cfg.fps.max(1) as i64) as i32;
        }
    }

    fn reopen_for_bitrate(&mut self, old_kbps: u32, new_kbps: u32) -> anyhow::Result<BitrateChangeResult> {
        log::info!(
            "encoder: {} reopening for bitrate change {} → {} kbps ({})",
            self.candidate.ffmpeg_name,
            old_kbps,
            new_kbps,
            self.candidate.bitrate_capability().log_label()
        );
        let (enc, _) = open_one(&self.candidate, &self.cfg, self.browser).map_err(anyhow::Error::msg)?;
        self.enc = enc;
        self.force_key = true;
        Ok(BitrateChangeResult::Reopened)
    }

    /// Whether this encoder applies ABR bitrate steps without reopening.
    pub fn supports_seamless_bitrate(&self) -> bool {
        self.candidate.bitrate_capability() == BitrateCapability::Seamless
    }

    /// Bitrate-change classification for logs and diagnostics.
    pub fn bitrate_capability(&self) -> BitrateCapability {
        self.candidate.bitrate_capability()
    }

    pub fn encode(&mut self, f: &VideoFrame) -> anyhow::Result<Vec<EncodedPacket>> {
        anyhow::ensure!(f.width == self.cfg.src_width && f.height == self.cfg.src_height, "frame size changed");
        let stride = self.src.stride(0);
        let row = f.width as usize * 4;
        {
            let dst = self.src.data_mut(0);
            for y in 0..f.height as usize {
                dst[y * stride..y * stride + row].copy_from_slice(&f.data[y * f.stride..y * f.stride + row]);
            }
        }
        self.scaler.run(&self.src, &mut self.dst)?;
        self.dst.set_pts(Some(f.pts_us as i64));
        if std::mem::take(&mut self.force_key) {
            self.dst.set_kind(ff::picture::Type::I);
        } else {
            self.dst.set_kind(ff::picture::Type::None);
        }
        self.enc.send_frame(&self.dst)?;
        let mut out = Vec::new();
        let mut pkt = ff::Packet::empty();
        while self.enc.receive_packet(&mut pkt).is_ok() {
            if let Some(d) = pkt.data() {
                out.push(EncodedPacket { data: d.to_vec(), keyframe: pkt.is_key(), pts_us: pkt.pts().unwrap_or(f.pts_us as i64) as u64 });
            }
        }
        let _ = self.pix;
        Ok(out)
    }
}

/// Encoders this FFmpeg build knows about (for the diagnostics page).
pub fn available_encoders() -> Vec<&'static str> {
    crate::init();
    zapcast_core::codec::ALL.iter().filter(|c| ff::encoder::find_by_name(c.ffmpeg_name).is_some()).map(|c| c.ffmpeg_name).collect()
}
