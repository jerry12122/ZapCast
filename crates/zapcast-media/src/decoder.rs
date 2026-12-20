//! Video decoder: frames are decoded as soon as they arrive, no reordering buffer.
//!
//! Software decoding is the baseline on every platform. On Windows the decoder can
//! also open FFmpeg D3D11VA for H.264 and HEVC, then copy the GPU surface back to
//! system memory and convert it to RGBA for the egui texture. If hardware decode
//! is unavailable at start, or a later frame cannot be transferred (driver reset,
//! HEVC 4:4:4, 10-bit, …), the decoder falls back to software and asks for a keyframe.
//!
//! Pipeline on Windows with D3D11VA:
//! D3D11VA → GPU NV12/P010 surface → `av_hwframe_transfer_data` → CPU YUV → swscale RGBA.

use crate::VideoFrame;
use ffmpeg_next as ff;
use ff::format::Pixel;
use ff::software::scaling;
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
}

impl Default for DecoderConfig {
    fn default() -> Self {
        DecoderConfig { allow_hardware: true }
    }
}

/// Video decoder with optional D3D11VA acceleration and software fallback.
pub struct VideoDecoder {
    inner: DecoderInner,
    scaler: Option<(scaling::Context, u32, u32, Pixel)>,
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
    let Some(codec) = ff::decoder::find(id) else { return false };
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
            match Self::try_hardware(codec) {
                Ok(decoder) => return Ok(decoder),
                Err(reason) => {
                    log::info!("decoder: D3D11VA unavailable for {codec:?}: {reason}");
                    let mut sw = Self::software(codec)?;
                    sw.hw_skip_reason = Some(reason);
                    return Ok(sw);
                }
            }
        }

        #[cfg(not(windows))]
        {
            let _ = config;
            if config.allow_hardware {
                log::info!("decoder: D3D11VA is Windows-only; using software decoder for {codec:?}");
            }
        }

        let mut sw = Self::software(codec)?;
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
        Self::software(codec)
    }

    /// True once after a mid-stream hardware failure. The caller should request a keyframe.
    pub fn take_need_keyframe(&mut self) -> bool {
        std::mem::take(&mut self.need_keyframe)
    }

    fn software(codec: VideoCodec) -> anyhow::Result<Self> {
        let c = ff::decoder::find(codec_id(codec)).ok_or_else(|| anyhow::anyhow!("no decoder for {codec:?}"))?;
        let mut ctx = ff::codec::context::Context::new_with_codec(c);
        unsafe {
            let p = ctx.as_mut_ptr();
            (*p).flags |= ff::ffi::AV_CODEC_FLAG_LOW_DELAY as i32;
            (*p).flags2 |= ff::ffi::AV_CODEC_FLAG2_FAST as i32;
            // Frame threading adds a frame of delay per thread; slice threading doesn't.
            (*p).thread_type = ff::ffi::FF_THREAD_SLICE as i32;
            (*p).thread_count = 0;
        }
        let dec = ctx.decoder().video()?;
        log::info!("decoder: using software decoder for {codec:?}");
        Ok(VideoDecoder {
            inner: DecoderInner::Software(SoftwareDecoder { dec, frame: ff::frame::Video::empty() }),
            scaler: None,
            rgba: ff::frame::Video::empty(),
            #[cfg(windows)]
            sw_frame: ff::frame::Video::empty(),
            codec,
            mode: DecoderMode::Software,
            hw_skip_reason: None,
            need_keyframe: false,
        })
    }

    #[cfg(windows)]
    fn try_hardware(codec: VideoCodec) -> Result<Self, String> {
        use std::ptr;

        if !codec_supports_d3d11va(codec_id(codec)) {
            return Err(format!("this FFmpeg build has no D3D11VA hwaccel for {codec:?}"));
        }

        let c = ff::decoder::find(codec_id(codec)).ok_or_else(|| format!("no decoder for {codec:?}"))?;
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
            return Err(format!("failed to create D3D11VA device context (error {ret})"));
        }

        let mut ctx = ff::codec::context::Context::new_with_codec(c);
        unsafe {
            let p = ctx.as_mut_ptr();
            (*p).flags |= ff::ffi::AV_CODEC_FLAG_LOW_DELAY as i32;
            (*p).flags2 |= ff::ffi::AV_CODEC_FLAG2_FAST as i32;
            (*p).thread_count = 1;
            (*p).hw_device_ctx = ff::ffi::av_buffer_ref(hw_device_ctx);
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
            inner: DecoderInner::Hardware(HardwareDecoder { dec, frame: ff::frame::Video::empty(), hw_device_ctx }),
            scaler: None,
            rgba: ff::frame::Video::empty(),
            sw_frame: ff::frame::Video::empty(),
            codec,
            mode: DecoderMode::D3D11VA,
            hw_skip_reason: None,
            need_keyframe: false,
        })
    }

    /// Decode one access unit; returns RGBA pictures ready to show.
    ///
    /// A hardware failure does not surface as `Err`: the decoder switches to software,
    /// sets [`Self::take_need_keyframe`], and retries this access unit in software.
    pub fn decode(&mut self, data: &[u8], pts_us: u64) -> anyhow::Result<Vec<VideoFrame>> {
        match self.decode_inner(data, pts_us) {
            Ok(frames) => Ok(frames),
            Err(e) if self.is_hardware() => {
                let reason = e.to_string();
                log::warn!("decoder: D3D11VA failed mid-stream ({reason}); falling back to software");
                self.fallback_to_software(reason)?;
                self.need_keyframe = true;
                // The software decoder needs a keyframe. Retrying this access unit is
                // useful when the failed packet already was one; otherwise it yields nothing.
                match self.decode_inner(data, pts_us) {
                    Ok(frames) => Ok(frames),
                    Err(e) => {
                        log::debug!("decoder: software retry after fallback produced no picture: {e}");
                        Ok(Vec::new())
                    }
                }
            }
            Err(e) => Err(e),
        }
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
        let sw = Self::software(self.codec)?;
        self.inner = sw.inner;
        self.mode = DecoderMode::Software;
        self.hw_skip_reason = Some(reason);
        self.scaler = None;
        self.rgba = ff::frame::Video::empty();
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
                    cpu_frames.push(clone_cpu_frame(&sw.frame));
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
    fn decode_hardware_packets(&mut self, pkt: &ff::Packet, cpu_frames: &mut Vec<ff::frame::Video>) -> anyhow::Result<()> {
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
                let fmt = hw.frame.format();
                if fmt == Pixel::D3D11 || fmt == Pixel::D3D11VA_VLD {
                    // Drop any previous transfer so FFmpeg reallocates for this size/format.
                    self.sw_frame = ff::frame::Video::empty();
                    let ret = unsafe { ff::ffi::av_hwframe_transfer_data(self.sw_frame.as_mut_ptr(), hw.frame.as_ptr(), 0) };
                    if ret < 0 {
                        anyhow::bail!("av_hwframe_transfer_data failed (error {ret})");
                    }
                    self.sw_frame.set_pts(hw.frame.pts());
                    clone_cpu_frame(&self.sw_frame)
                } else {
                    clone_cpu_frame(&hw.frame)
                }
            };
            cpu_frames.push(transferred);
        }
        Ok(())
    }

    fn convert_frame(&mut self, frame: &ff::frame::Video, pts_us: u64) -> anyhow::Result<VideoFrame> {
        let (w, h, fmt) = (frame.width(), frame.height(), frame.format());
        anyhow::ensure!(w > 0 && h > 0, "decoded frame has no size");
        if self.scaler.as_ref().map(|s| (s.1, s.2, s.3)) != Some((w, h, fmt)) {
            let sc = scaling::Context::get(fmt, w, h, Pixel::RGBA, w, h, scaling::Flags::FAST_BILINEAR)?;
            self.scaler = Some((sc, w, h, fmt));
            self.rgba = ff::frame::Video::new(Pixel::RGBA, w, h);
        }
        self.scaler.as_mut().unwrap().0.run(frame, &mut self.rgba)?;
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
            pts_us: frame.pts().unwrap_or(pts_us as i64) as u64,
        })
    }
}

/// Copy a CPU frame so the decoder can reuse its receive buffer.
fn clone_cpu_frame(src: &ff::frame::Video) -> ff::frame::Video {
    let mut dst = ff::frame::Video::new(src.format(), src.width(), src.height());
    dst.set_pts(src.pts());
    let planes = src.planes();
    for i in 0..planes {
        let src_stride = src.stride(i);
        let dst_stride = dst.stride(i);
        let height = plane_height(src, i);
        let src_data = src.data(i);
        let dst_data = dst.data_mut(i);
        let row = src_stride.min(dst_stride);
        for y in 0..height {
            let src_off = y * src_stride;
            let dst_off = y * dst_stride;
            if src_off + row <= src_data.len() && dst_off + row <= dst_data.len() {
                dst_data[dst_off..dst_off + row].copy_from_slice(&src_data[src_off..src_off + row]);
            }
        }
    }
    dst
}

fn plane_height(frame: &ff::frame::Video, plane: usize) -> usize {
    let h = frame.height() as usize;
    match frame.format() {
        Pixel::NV12 | Pixel::NV21 | Pixel::P010LE | Pixel::P010BE => {
            if plane == 0 {
                h
            } else {
                h.div_ceil(2)
            }
        }
        Pixel::YUV420P | Pixel::YUVJ420P | Pixel::YUV420P10LE | Pixel::YUV420P10BE => {
            if plane == 0 {
                h
            } else {
                h.div_ceil(2)
            }
        }
        _ => h,
    }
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
        let cfg = DecoderConfig { allow_hardware: true };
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
        let cfg = DecoderConfig { allow_hardware: false };
        let dec = VideoDecoder::with_config(VideoCodec::H264, &cfg).expect("decoder");
        assert_eq!(dec.mode, DecoderMode::Software);
        assert_eq!(dec.hw_skip_reason.as_deref(), Some("hardware decoding disabled in settings"));
    }
}
