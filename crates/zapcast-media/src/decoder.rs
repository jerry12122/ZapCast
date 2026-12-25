//! Video decoder: native casts decode as soon as frames arrive. Browser casts can
//! carry B-frames, so that path emits pictures in presentation order.
//!
//! Software decoding is the baseline on every platform. On Windows the decoder can
//! also open FFmpeg D3D11VA for H.264 and HEVC, then copy the GPU surface back to
//! system memory and convert it to RGBA for the egui texture. If hardware decode
//! is unavailable at start, or a later frame cannot be transferred (driver reset,
//! HEVC 4:4:4, 10-bit, …), the decoder falls back to software and asks for a keyframe.
//!
//! Hardware decode does not start until a complete keyframe arrives (H.264:
//! SPS + PPS + IDR). Leading P-frames or parameter-set-only packets are skipped
//! so a single `AVERROR_INVALIDDATA` cannot kick D3D11VA back to software.
//!
//! Pipeline on Windows with D3D11VA:
//! D3D11VA → GPU NV12/P010 surface → `av_hwframe_transfer_data` → CPU YUV → swscale RGBA.

use crate::bitstream::{DecodeGate, GateAction};
use crate::VideoFrame;
use ff::format::Pixel;
use ff::software::scaling;
use ffmpeg_next as ff;
use zapcast_core::proto::VideoCodec;

/// Active decoder mode, shown in the viewer stats overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecoderMode {
    /// Slice-threaded FFmpeg software decoder.
    Software,
    /// D3D11VA hardware decoder (Windows).
    #[cfg(windows)]
    D3D11VA,
}

impl std::fmt::Display for DecoderMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecoderMode::Software => write!(f, "軟體"),
            #[cfg(windows)]
            DecoderMode::D3D11VA => write!(f, "D3D11VA"),
        }
    }
}

impl DecoderMode {
    /// Short name for the stats overlay.
    pub fn short_name(&self) -> &'static str {
        match self {
            DecoderMode::Software => "SW",
            #[cfg(windows)]
            DecoderMode::D3D11VA => "D3D11VA",
        }
    }
}

/// Decoder configuration.
#[derive(Debug, Clone)]
pub struct DecoderConfig {
    /// Try D3D11VA on Windows when the FFmpeg build and GPU support it.
    pub allow_hardware: bool,
    /// Emit pictures in presentation order.
    ///
    /// Native ZapCast encoders never emit B-frames, so this stays off for the
    /// lowest latency. Browser WebRTC encoders may emit B-frames; showing those
    /// pictures in decode order makes the picture jump backward every few frames.
    pub allow_reorder: bool,
}

impl Default for DecoderConfig {
    fn default() -> Self {
        DecoderConfig {
            allow_hardware: true,
            allow_reorder: false,
        }
    }
}

/// Pictures to hold before emitting a reordered frame. Two B-frames between
/// reference frames is the common browser pattern.
const REORDER_HOLD: usize = 2;

/// Video decoder with optional D3D11VA acceleration and software fallback.
pub struct VideoDecoder {
    inner: DecoderInner,
    scaler: Option<Scaler>,
    rgba: ff::frame::Video,
    /// CPU frame that receives a transferred hardware surface (Windows only).
    #[cfg(windows)]
    sw_frame: ff::frame::Video,
    pub codec: VideoCodec,
    pub mode: DecoderMode,
    /// Why hardware decoding was skipped or abandoned, if it was.
    pub hw_skip_reason: Option<String>,
    /// Set after a mid-stream hardware failure; the viewer should request a keyframe.
    need_keyframe: bool,
    /// Decode, but do not hand the picture out. Set while newer packets already wait:
    /// copying and converting a picture nobody will see is what keeps a viewer behind.
    pub skip_output: bool,
    allow_reorder: bool,
    reorder: Vec<VideoFrame>,
    /// Holds SPS/PPS (and VPS) and refuses to start until a complete keyframe arrives.
    gate: DecodeGate,
}

enum DecoderInner {
    Software(SoftwareDecoder),
    #[cfg(windows)]
    Hardware(HardwareDecoder),
}

struct SoftwareDecoder {
    dec: ff::decoder::Video,
    frame: ff::frame::Video,
}

#[cfg(windows)]
struct HardwareDecoder {
    dec: ff::decoder::Video,
    frame: ff::frame::Video,
    hw_device_ctx: *mut ff::ffi::AVBufferRef,
}

#[cfg(windows)]
impl Drop for HardwareDecoder {
    fn drop(&mut self) {
        if !self.hw_device_ctx.is_null() {
            unsafe {
                ff::ffi::av_buffer_unref(&mut self.hw_device_ctx);
            }
        }
    }
}

#[cfg(windows)]
unsafe impl Send for HardwareDecoder {}

/// True when this FFmpeg build exposes D3D11VA for both H.264 and HEVC.
pub fn ffmpeg_has_d3d11va() -> bool {
    crate::init();
    codec_supports_d3d11va(ff::codec::Id::H264) && codec_supports_d3d11va(ff::codec::Id::HEVC)
}

fn codec_id(codec: VideoCodec) -> ff::codec::Id {
    match codec {
        VideoCodec::Hevc => ff::codec::Id::HEVC,
        VideoCodec::H264 => ff::codec::Id::H264,
    }
}

fn codec_supports_d3d11va(id: ff::codec::Id) -> bool {
    let Some(codec) = ff::decoder::find(id) else {
        return false;
    };
    unsafe {
        let hw_type = ff::ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA;
        let mut i = 0;
        loop {
            let cfg = ff::ffi::avcodec_get_hw_config(codec.as_ptr(), i);
            if cfg.is_null() {
                return false;
            }
            if (*cfg).device_type == hw_type {
                return true;
            }
            i += 1;
        }
    }
}

impl VideoDecoder {
    /// Open a decoder. Hardware is tried first when `config.allow_hardware` is set.
    pub fn with_config(codec: VideoCodec, config: &DecoderConfig) -> anyhow::Result<Self> {
        crate::init();

        #[cfg(windows)]
        if config.allow_hardware {
            match Self::try_hardware(codec, config.allow_reorder) {
                Ok(decoder) => return Ok(decoder),
                Err(reason) => {
                    log::info!("decoder: D3D11VA unavailable for {codec:?}: {reason}");
                    let mut sw = Self::software(codec, config.allow_reorder)?;
                    sw.hw_skip_reason = Some(reason);
                    return Ok(sw);
                }
            }
        }

        #[cfg(not(windows))]
        {
            let _ = config;
            if config.allow_hardware {
                log::info!(
                    "decoder: D3D11VA is Windows-only; using software decoder for {codec:?}"
                );
            }
        }

        let mut sw = Self::software(codec, config.allow_reorder)?;
        if !config.allow_hardware {
            sw.hw_skip_reason = Some("hardware decoding disabled in settings".into());
        } else {
            #[cfg(not(windows))]
            {
                sw.hw_skip_reason = Some("D3D11VA is only available on Windows".into());
            }
        }
        Ok(sw)
    }

    /// Software-only decoder. Kept for tests and callers that do not want hardware.
    pub fn new(codec: VideoCodec) -> anyhow::Result<Self> {
        crate::init();
        Self::software(codec, false)
    }

    /// True once after a mid-stream hardware failure. The caller should request a keyframe.
    pub fn take_need_keyframe(&mut self) -> bool {
        std::mem::take(&mut self.need_keyframe)
    }

    /// Drop decode state after a source switch or codec change, keeping cached
    /// parameter sets so the next IDR can be prefixed with SPS/PPS.
    pub fn reset_stream(&mut self) {
        self.gate.reset_for_new_stream();
        self.need_keyframe = true;
        self.reorder.clear();
        self.scaler = None;
    }

    fn software(codec: VideoCodec, allow_reorder: bool) -> anyhow::Result<Self> {
        let c = ff::decoder::find(codec_id(codec))
            .ok_or_else(|| anyhow::anyhow!("no decoder for {codec:?}"))?;
        let mut ctx = ff::codec::context::Context::new_with_codec(c);
        unsafe {
            let p = ctx.as_mut_ptr();
            // LOW_DELAY asks the decoder to hand pictures out immediately. Browser
            // streams can contain B-frames, which must leave in presentation order.
            if !allow_reorder {
                (*p).flags |= ff::ffi::AV_CODEC_FLAG_LOW_DELAY as i32;
            }
            (*p).flags2 |= ff::ffi::AV_CODEC_FLAG2_FAST as i32;
            // Frame threading adds a frame of delay per thread; slice threading doesn't.
            (*p).thread_type = ff::ffi::FF_THREAD_SLICE as i32;
            (*p).thread_count = 0;
        }
        let dec = ctx.decoder().video()?;
        log::info!("decoder: using software decoder for {codec:?}");
        Ok(VideoDecoder {
            inner: DecoderInner::Software(SoftwareDecoder {
                dec,
                frame: ff::frame::Video::empty(),
            }),
            scaler: None,
            rgba: ff::frame::Video::empty(),
            #[cfg(windows)]
            sw_frame: ff::frame::Video::empty(),
            codec,
            mode: DecoderMode::Software,
            hw_skip_reason: None,
            need_keyframe: false,
            allow_reorder,
            skip_output: false,
            reorder: Vec::new(),
            gate: DecodeGate::new(),
        })
    }

    #[cfg(windows)]
    fn try_hardware(codec: VideoCodec, allow_reorder: bool) -> Result<Self, String> {
        use std::ptr;

        if !codec_supports_d3d11va(codec_id(codec)) {
            return Err(format!(
                "this FFmpeg build has no D3D11VA hwaccel for {codec:?}"
            ));
        }

        let c = ff::decoder::find(codec_id(codec))
            .ok_or_else(|| format!("no decoder for {codec:?}"))?;
        let mut hw_device_ctx: *mut ff::ffi::AVBufferRef = ptr::null_mut();
        let ret = unsafe {
            ff::ffi::av_hwdevice_ctx_create(
                &mut hw_device_ctx,
                ff::ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA,
                ptr::null(),
                ptr::null_mut(),
                0,
            )
        };
        if ret < 0 || hw_device_ctx.is_null() {
            return Err(format!(
                "failed to create D3D11VA device context (error {ret})"
            ));
        }

        let mut ctx = ff::codec::context::Context::new_with_codec(c);
        unsafe {
            let p = ctx.as_mut_ptr();
            if !allow_reorder {
                (*p).flags |= ff::ffi::AV_CODEC_FLAG_LOW_DELAY as i32;
            }
            (*p).flags2 |= ff::ffi::AV_CODEC_FLAG2_FAST as i32;
            (*p).thread_count = 1;
            (*p).hw_device_ctx = ff::ffi::av_buffer_ref(hw_device_ctx);
            (*p).get_format = Some(get_d3d11_format);
            if (*p).hw_device_ctx.is_null() {
                ff::ffi::av_buffer_unref(&mut hw_device_ctx);
                return Err("failed to reference hardware device context".into());
            }
        }

        let dec = match ctx.decoder().video() {
            Ok(dec) => dec,
            Err(e) => {
                unsafe { ff::ffi::av_buffer_unref(&mut hw_device_ctx) };
                return Err(format!("decoder open failed: {e}"));
            }
        };

        log::info!("decoder: using D3D11VA hardware decoder for {codec:?}");
        Ok(VideoDecoder {
            inner: DecoderInner::Hardware(HardwareDecoder {
                dec,
                frame: ff::frame::Video::empty(),
                hw_device_ctx,
            }),
            scaler: None,
            rgba: ff::frame::Video::empty(),
            sw_frame: ff::frame::Video::empty(),
            codec,
            mode: DecoderMode::D3D11VA,
            hw_skip_reason: None,
            need_keyframe: false,
            allow_reorder,
            skip_output: false,
            reorder: Vec::new(),
            gate: DecodeGate::new(),
        })
    }

    /// Decode one access unit; returns RGBA pictures ready to show.
    ///
    /// Incomplete start packets (P-frames, SPS/PPS without IDR) are skipped so a
    /// single bad access unit cannot kick D3D11VA back to software. Bitstream
    /// errors stay on the current decoder and ask for a keyframe. Only a real
    /// hardware failure (surface transfer, device lost) falls back to software.
    pub fn decode(&mut self, data: &[u8], pts_us: u64) -> anyhow::Result<Vec<VideoFrame>> {
        let prepared = match self.gate.prepare(self.codec, data) {
            GateAction::Skip => {
                if !self.gate.started() {
                    self.need_keyframe = true;
                }
                return Ok(Vec::new());
            }
            GateAction::Feed(bytes) => bytes,
        };
        match self.decode_inner(&prepared, pts_us) {
            Ok(frames) => Ok(self.emit_ready(frames, false)),
            Err(e) if is_bitstream_error(&e) => {
                log::debug!("decoder: skipped invalid access unit ({e}); waiting for a keyframe");
                self.gate.reset_for_new_stream();
                self.need_keyframe = true;
                Ok(Vec::new())
            }
            Err(e) if self.is_hardware() => {
                let reason = e.to_string();
                log::warn!(
                    "decoder: D3D11VA failed mid-stream ({reason}); falling back to software"
                );
                self.fallback_to_software(reason)?;
                self.need_keyframe = true;
                self.gate.reset_for_new_stream();
                match self.gate.prepare(self.codec, data) {
                    GateAction::Skip => Ok(Vec::new()),
                    GateAction::Feed(bytes) => {
                        match self.decode_inner(&bytes, pts_us) {
                            Ok(frames) => Ok(self.emit_ready(frames, false)),
                            Err(e) => {
                                log::debug!("decoder: software retry after fallback produced no picture: {e}");
                                Ok(Vec::new())
                            }
                        }
                    }
                }
            }
            Err(e) => Err(e),
        }
    }

    /// Emit pictures still held for presentation order. Call after the last access unit.
    pub fn flush(&mut self) -> Vec<VideoFrame> {
        self.emit_ready(Vec::new(), true)
    }

    fn emit_ready(&mut self, incoming: Vec<VideoFrame>, flush: bool) -> Vec<VideoFrame> {
        if !self.allow_reorder {
            return incoming;
        }
        if let (Some(held), Some(next)) = (self.reorder.first(), incoming.first()) {
            if held.width != next.width || held.height != next.height {
                // A resolution or orientation change starts a new picture size.
                let mut ready = self.emit_ready(Vec::new(), true);
                ready.extend(self.emit_ready(incoming, flush));
                return ready;
            }
        }
        self.reorder.extend(incoming);
        self.reorder.sort_by_key(|f| f.pts_us);
        let hold = if flush { 0 } else { REORDER_HOLD };
        let mut out = Vec::new();
        while self.reorder.len() > hold {
            out.push(self.reorder.remove(0));
        }
        out
    }

    fn is_hardware(&self) -> bool {
        #[cfg(windows)]
        {
            matches!(self.inner, DecoderInner::Hardware(_))
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    fn fallback_to_software(&mut self, reason: String) -> anyhow::Result<()> {
        let sw = Self::software(self.codec, self.allow_reorder)?;
        self.inner = sw.inner;
        self.mode = DecoderMode::Software;
        self.hw_skip_reason = Some(reason);
        self.scaler = None;
        self.rgba = ff::frame::Video::empty();
        self.reorder.clear();
        self.gate.reset_for_new_stream();
        #[cfg(windows)]
        {
            self.sw_frame = ff::frame::Video::empty();
        }
        Ok(())
    }

    fn decode_inner(&mut self, data: &[u8], pts_us: u64) -> anyhow::Result<Vec<VideoFrame>> {
        let mut pkt = ff::Packet::copy(data);
        pkt.set_pts(Some(pts_us as i64));

        // Receive into a CPU frame first so conversion can borrow `self` mutably afterwards.
        let mut cpu_frames: Vec<ff::frame::Video> = Vec::new();
        match &mut self.inner {
            DecoderInner::Software(sw) => {
                sw.dec.send_packet(&pkt)?;
                while sw.dec.receive_frame(&mut sw.frame).is_ok() {
                    if self.skip_output {
                        continue;
                    }
                    cpu_frames.push(std::mem::replace(&mut sw.frame, ff::frame::Video::empty()));
                }
            }
            #[cfg(windows)]
            DecoderInner::Hardware(_) => {
                self.decode_hardware_packets(&pkt, &mut cpu_frames)?;
            }
        }

        let mut out = Vec::with_capacity(cpu_frames.len());
        for frame in &cpu_frames {
            out.push(self.convert_frame(frame, pts_us)?);
        }
        Ok(out)
    }

    #[cfg(windows)]
    fn decode_hardware_packets(
        &mut self,
        pkt: &ff::Packet,
        cpu_frames: &mut Vec<ff::frame::Video>,
    ) -> anyhow::Result<()> {
        {
            let DecoderInner::Hardware(hw) = &mut self.inner else {
                anyhow::bail!("hardware decoder is not active");
            };
            hw.dec.send_packet(pkt)?;
        }
        loop {
            let transferred = {
                let DecoderInner::Hardware(hw) = &mut self.inner else {
                    anyhow::bail!("hardware decoder is not active");
                };
                if hw.dec.receive_frame(&mut hw.frame).is_err() {
                    break;
                }
                if self.skip_output {
                    continue;
                }
                let fmt = hw.frame.format();
                if fmt == Pixel::D3D11 || fmt == Pixel::D3D11VA_VLD {
                    // Drop any previous transfer so FFmpeg reallocates for this size/format.
                    self.sw_frame = ff::frame::Video::empty();
                    let ret = unsafe {
                        ff::ffi::av_hwframe_transfer_data(
                            self.sw_frame.as_mut_ptr(),
                            hw.frame.as_ptr(),
                            0,
                        )
                    };
                    if ret < 0 {
                        anyhow::bail!("av_hwframe_transfer_data failed (error {ret})");
                    }
                    // Timestamp, and the colour matrix and range that conversion needs.
                    unsafe { ff::ffi::av_frame_copy_props(self.sw_frame.as_mut_ptr(), hw.frame.as_ptr()) };
                    std::mem::replace(&mut self.sw_frame, ff::frame::Video::empty())
                } else {
                    std::mem::replace(&mut hw.frame, ff::frame::Video::empty())
                }
            };
            cpu_frames.push(transferred);
        }
        Ok(())
    }

    fn convert_frame(
        &mut self,
        frame: &ff::frame::Video,
        pts_us: u64,
    ) -> anyhow::Result<VideoFrame> {
        let (w, h) = (frame.width(), frame.height());
        anyhow::ensure!(w > 0 && h > 0, "decoded frame has no size");
        let key = ScalerKey::of(frame);
        if self.scaler.as_ref().map(|s| &s.key) != Some(&key) {
            self.scaler = Some(Scaler::new(key)?);
            self.rgba = ff::frame::Video::new(Pixel::RGBA, w, h);
        }
        self.scaler.as_mut().unwrap().run(frame, &mut self.rgba)?;
        let stride = self.rgba.stride(0);
        let row = w as usize * 4;
        let src = self.rgba.data(0);
        let mut data = Vec::with_capacity(row * h as usize);
        for y in 0..h as usize {
            data.extend_from_slice(&src[y * stride..y * stride + row]);
        }
        Ok(VideoFrame {
            width: w,
            height: h,
            stride: row,
            data,
            pts_us: frame.pts().filter(|p| *p >= 0).unwrap_or(pts_us as i64) as u64,
        })
    }
}

#[derive(PartialEq)]
struct ScalerKey {
    width: u32,
    height: u32,
    format: ff::ffi::AVPixelFormat,
    /// `AVColorSpace` as a number; swscale's coefficient table uses the same values.
    matrix: i32,
    full_range: bool,
}

impl ScalerKey {
    fn of(f: &ff::frame::Video) -> Self {
        let p = unsafe { &*f.as_ptr() };
        ScalerKey {
            width: f.width(),
            height: f.height(),
            format: f.format().into(),
            matrix: p.colorspace as i32,
            full_range: p.color_range == ff::ffi::AVColorRange::AVCOL_RANGE_JPEG,
        }
    }
}

/// YUV to RGBA. `ffmpeg_next::software::scaling` always converts as BT.601 limited
/// range on one thread; phones and browsers send BT.709, and a 1440p picture needs
/// more than one thread to keep up with 60 fps.
struct Scaler {
    ctx: *mut ff::ffi::SwsContext,
    key: ScalerKey,
}

unsafe impl Send for Scaler {}

impl Scaler {
    fn new(key: ScalerKey) -> anyhow::Result<Self> {
        use ff::ffi::*;
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
        unsafe {
            let ctx = sws_alloc_context();
            anyhow::ensure!(!ctx.is_null(), "sws_alloc_context failed");
            let s = Scaler { ctx, key };
            for (name, value) in [
                (c"srcw", s.key.width as i64),
                (c"srch", s.key.height as i64),
                (c"src_format", s.key.format as i64),
                (c"dstw", s.key.width as i64),
                (c"dsth", s.key.height as i64),
                (c"dst_format", AVPixelFormat::AV_PIX_FMT_RGBA as i64),
                (c"sws_flags", scaling::Flags::FAST_BILINEAR.bits() as i64),
                (c"threads", threads as i64),
            ] {
                let ret = av_opt_set_int(ctx.cast(), name.as_ptr(), value, 0);
                anyhow::ensure!(ret >= 0, "swscale option {name:?} failed (error {ret})");
            }
            let ret = sws_init_context(ctx, std::ptr::null_mut(), std::ptr::null_mut());
            anyhow::ensure!(ret >= 0, "sws_init_context failed (error {ret})");
            let table = sws_getCoefficients(s.key.matrix);
            sws_setColorspaceDetails(ctx, table, s.key.full_range as i32, table, 1, 0, 1 << 16, 1 << 16);
            Ok(s)
        }
    }

    fn run(&mut self, src: &ff::frame::Video, dst: &mut ff::frame::Video) -> anyhow::Result<()> {
        let ret = unsafe { ff::ffi::sws_scale_frame(self.ctx, dst.as_mut_ptr(), src.as_ptr()) };
        anyhow::ensure!(ret >= 0, "sws_scale_frame failed (error {ret})");
        Ok(())
    }
}

impl Drop for Scaler {
    fn drop(&mut self) {
        unsafe { ff::ffi::sws_freeContext(self.ctx) };
    }
}

/// Pick D3D11 surfaces when the decoder offers them.
#[cfg(windows)]
unsafe extern "C" fn get_d3d11_format(
    _ctx: *mut ff::ffi::AVCodecContext,
    pix_fmts: *const ff::ffi::AVPixelFormat,
) -> ff::ffi::AVPixelFormat {
    let mut p = pix_fmts;
    unsafe {
        while *p != ff::ffi::AVPixelFormat::AV_PIX_FMT_NONE {
            if *p == ff::ffi::AVPixelFormat::AV_PIX_FMT_D3D11 {
                return *p;
            }
            p = p.add(1);
        }
        *pix_fmts
    }
}

/// Corrupt or incomplete access units must not tear down hardware decode.
fn is_bitstream_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        if let Some(ff::Error::InvalidData) = cause.downcast_ref::<ff::Error>() {
            return true;
        }
        let text = cause.to_string();
        text.contains("Invalid data") || text.contains("Invalid argument")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoder_config_defaults() {
        let cfg = DecoderConfig::default();
        assert!(cfg.allow_hardware);
    }

    #[test]
    fn decoder_mode_display() {
        assert_eq!(format!("{}", DecoderMode::Software), "軟體");
        assert_eq!(DecoderMode::Software.short_name(), "SW");
    }

    #[test]
    fn software_decoder_h264() {
        crate::init();
        let dec = VideoDecoder::new(VideoCodec::H264).expect("H.264 software decoder");
        assert_eq!(dec.mode, DecoderMode::Software);
        assert_eq!(dec.codec, VideoCodec::H264);
    }

    #[test]
    fn software_decoder_hevc() {
        crate::init();
        let dec = VideoDecoder::new(VideoCodec::Hevc).expect("HEVC software decoder");
        assert_eq!(dec.mode, DecoderMode::Software);
        assert_eq!(dec.codec, VideoCodec::Hevc);
    }

    #[test]
    fn decoder_with_config_fallback() {
        crate::init();
        let cfg = DecoderConfig {
            allow_hardware: true,
            allow_reorder: false,
        };
        let dec = VideoDecoder::with_config(VideoCodec::H264, &cfg).expect("decoder");
        #[cfg(not(windows))]
        {
            assert_eq!(dec.mode, DecoderMode::Software);
            assert!(dec.hw_skip_reason.is_some());
        }
        let _ = dec;
    }

    #[test]
    fn disabling_hardware_stays_on_software() {
        let cfg = DecoderConfig {
            allow_hardware: false,
            allow_reorder: false,
        };
        let dec = VideoDecoder::with_config(VideoCodec::H264, &cfg).expect("decoder");
        assert_eq!(dec.mode, DecoderMode::Software);
        assert_eq!(
            dec.hw_skip_reason.as_deref(),
            Some("hardware decoding disabled in settings")
        );
    }

    fn mean_luma(f: &crate::VideoFrame) -> u32 {
        let n = (f.width * f.height).max(1);
        f.data.chunks_exact(4).map(|p| p[0] as u32).sum::<u32>() / n
    }

    /// Encode a brightness ramp. `bframes > 0` produces High-profile pictures whose
    /// decode order differs from presentation order, the pattern a phone browser may send.
    fn encode_ramp(bframes: usize) -> Vec<(Vec<u8>, u64)> {
        crate::init();
        let (w, h) = (160u32, 90u32);
        let codec = ff::encoder::find(ff::codec::Id::H264).expect("h264 encoder");
        let ctx = ff::codec::context::Context::new_with_codec(codec);
        let mut enc = ctx.encoder().video().unwrap();
        enc.set_width(w);
        enc.set_height(h);
        enc.set_format(Pixel::YUV420P);
        enc.set_time_base((1, 30));
        enc.set_frame_rate(Some((30, 1)));
        enc.set_max_b_frames(bframes);
        enc.set_gop(30);
        let mut opts = ff::Dictionary::new();
        opts.set("preset", "ultrafast");
        if bframes > 0 {
            opts.set("bf", &bframes.to_string());
            opts.set("b-adapt", "0");
            opts.set("profile", "high");
        } else {
            opts.set("profile", "baseline");
        }
        let mut enc = enc.open_with(opts).expect("open encoder");
        let mut packets = Vec::new();
        let pull = |enc: &mut ff::encoder::Video, packets: &mut Vec<(Vec<u8>, u64)>| {
            let mut pkt = ff::Packet::empty();
            while enc.receive_packet(&mut pkt).is_ok() {
                let pts = pkt.pts().unwrap_or(0).max(0) as u64;
                packets.push((pkt.data().unwrap().to_vec(), pts));
            }
        };
        for n in 0..24u32 {
            let mut frame = ff::frame::Video::new(Pixel::YUV420P, w, h);
            frame.set_pts(Some(n as i64));
            let y = (n * 8) as u8;
            for plane in 0..3 {
                let stride = frame.stride(plane);
                let height = if plane == 0 {
                    h as usize
                } else {
                    (h as usize).div_ceil(2)
                };
                let fill = if plane == 0 { y } else { 128 };
                let data = frame.data_mut(plane);
                for row in 0..height {
                    data[row * stride..row * stride + stride].fill(fill);
                }
            }
            enc.send_frame(&frame).unwrap();
            pull(&mut enc, &mut packets);
        }
        enc.send_eof().unwrap();
        pull(&mut enc, &mut packets);
        packets
    }

    fn decode_shown(
        packets: &[(Vec<u8>, u64)],
        allow_reorder: bool,
        pts_of: impl Fn(usize, u64) -> u64,
    ) -> (Vec<u32>, Vec<u64>) {
        let cfg = DecoderConfig {
            allow_hardware: false,
            allow_reorder,
        };
        let mut dec = VideoDecoder::with_config(VideoCodec::H264, &cfg).unwrap();
        let mut luma = Vec::new();
        let mut pts = Vec::new();
        for (i, (data, enc_pts)) in packets.iter().enumerate() {
            for pic in dec.decode(data, pts_of(i, *enc_pts)).unwrap() {
                luma.push(mean_luma(&pic));
                pts.push(pic.pts_us);
            }
        }
        if allow_reorder {
            for pic in dec.flush() {
                luma.push(mean_luma(&pic));
                pts.push(pic.pts_us);
            }
        }
        (luma, pts)
    }

    fn never_goes_backward(xs: &[u32]) -> bool {
        xs.windows(2).all(|w| w[1] >= w[0]) && xs.last() > xs.first()
    }

    #[test]
    fn arrival_timestamps_must_not_drive_browser_reorder() {
        // The old ingest path stamped arrival order. Those timestamps follow decode
        // order, so sorting pictures by them puts a B-frame stream back out of order.
        let packets = encode_ramp(2);
        let decode_pts: Vec<u64> = packets.iter().map(|p| p.1).collect();
        assert!(
            decode_pts.windows(2).any(|w| w[1] < w[0]),
            "sample has no B-frame reordering: {decode_pts:?}"
        );
        let (luma, _) = decode_shown(&packets, true, |i, _| i as u64 * 33_333);
        assert!(
            !never_goes_backward(&luma),
            "arrival-order timestamps should not be treated as presentation time: {luma:?}"
        );
    }

    #[test]
    fn browser_b_frames_with_presentation_timestamps_stay_ordered() {
        let packets = encode_ramp(2);
        assert!(packets.len() >= 12, "encoder produced too few packets");
        let decode_pts: Vec<u64> = packets.iter().map(|p| p.1).collect();
        assert!(
            decode_pts.windows(2).any(|w| w[1] < w[0]),
            "sample has no B-frame reordering: {decode_pts:?}"
        );

        let (luma, pts) = decode_shown(&packets, true, |_, enc_pts| enc_pts * 33_333);
        assert!(luma.len() >= 16, "decoded only {} pictures", luma.len());
        assert!(
            never_goes_backward(&luma),
            "RTP presentation timestamps still jumped: {luma:?}"
        );
        assert!(pts.windows(2).all(|w| w[1] > w[0]), "output pts {pts:?}");
    }

    #[test]
    fn native_baseline_stream_stays_low_latency() {
        let packets = encode_ramp(0);
        let cfg = DecoderConfig {
            allow_hardware: false,
            allow_reorder: false,
        };
        let mut dec = VideoDecoder::with_config(VideoCodec::H264, &cfg).unwrap();
        let mut first_pic_at = None;
        let mut luma = Vec::new();
        for (i, (data, pts)) in packets.iter().enumerate() {
            let pics = dec.decode(data, pts * 33_333).unwrap();
            if first_pic_at.is_none() && !pics.is_empty() {
                first_pic_at = Some(i);
            }
            luma.extend(pics.iter().map(mean_luma));
        }
        assert_eq!(
            first_pic_at,
            Some(0),
            "native path should emit the first picture immediately"
        );
        assert!(never_goes_backward(&luma), "baseline ramp {luma:?}");
    }

    fn split_params_and_rest(packet: &[u8]) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        // Pull SPS, PPS and the remainder (IDR + slices) out of an Annex B keyframe.
        let mut sps = Vec::new();
        let mut pps = Vec::new();
        let mut rest = Vec::new();
        let starts: Vec<usize> = packet
            .windows(4)
            .enumerate()
            .filter(|(_, w)| *w == [0, 0, 0, 1] || (w[0] == 0 && w[1] == 0 && w[2] == 1))
            .map(|(i, _)| i)
            .collect();
        let mut marks = starts;
        marks.push(packet.len());
        for pair in marks.windows(2) {
            let nal = &packet[pair[0]..pair[1]];
            let payload = if nal.starts_with(&[0, 0, 0, 1]) {
                &nal[4..]
            } else if nal.starts_with(&[0, 0, 1]) {
                &nal[3..]
            } else {
                nal
            };
            match payload.first().map(|b| b & 0x1f) {
                Some(7) => sps.extend_from_slice(nal),
                Some(8) => pps.extend_from_slice(nal),
                _ => rest.extend_from_slice(nal),
            }
        }
        (sps, pps, rest)
    }

    #[test]
    fn incomplete_start_does_not_fail_the_decoder() {
        let packets = encode_ramp(0);
        let cfg = DecoderConfig {
            allow_hardware: false,
            allow_reorder: false,
        };
        let mut dec = VideoDecoder::with_config(VideoCodec::H264, &cfg).unwrap();
        // A P-frame, a lone SPS, and garbage must not error or produce pictures.
        let p_frame = packets.iter().find(|(d, _)| {
            crate::bitstream::DecodeGate::new().prepare(VideoCodec::H264, d)
                == crate::bitstream::GateAction::Skip
                || d.windows(5)
                    .any(|w| w.starts_with(&[0, 0, 0, 1]) && (w[4] & 0x1f) == 1)
        });
        assert!(dec
            .decode(&[0x00, 0x00, 0x01, 0x41, 0x9a], 0)
            .unwrap()
            .is_empty());
        assert!(
            dec.take_need_keyframe(),
            "skipped start should ask for a keyframe"
        );
        assert!(dec.decode(&[0xff, 0x00], 1).unwrap().is_empty());
        let (sps, pps, idr) = split_params_and_rest(&packets[0].0);
        if !sps.is_empty() {
            assert!(
                dec.decode(&sps, 2).unwrap().is_empty(),
                "SPS alone is not a picture"
            );
        }
        if !pps.is_empty() {
            assert!(
                dec.decode(&pps, 3).unwrap().is_empty(),
                "PPS alone is not a picture"
            );
        }
        let mut pics = dec.decode(&idr, packets[0].1 * 33_333).unwrap();
        if pics.is_empty() {
            pics = dec.decode(&packets[0].0, packets[0].1 * 33_333).unwrap();
        }
        assert!(
            !pics.is_empty(),
            "complete keyframe after cached SPS/PPS should decode"
        );
        let _ = p_frame;
    }

    #[test]
    fn decoder_stays_alive_after_invalid_leading_packets() {
        let packets = encode_ramp(0);
        let mut dec = VideoDecoder::new(VideoCodec::H264).unwrap();
        for junk in [&[0u8; 0][..], &[0xff, 1, 2, 3], &[0, 0, 1, 0x41, 0x00]] {
            assert!(
                dec.decode(junk, 0).is_ok(),
                "junk must not surface as a decoder error"
            );
        }
        let mut shown = 0;
        for (data, pts) in &packets {
            shown += dec.decode(data, pts * 33_333).unwrap().len();
        }
        assert!(
            shown > 0,
            "decoder never recovered after junk leading packets"
        );
    }
}
