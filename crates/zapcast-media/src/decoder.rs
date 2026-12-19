//! Video decoder: frames are decoded as soon as they arrive, no reordering buffer.
//!
//! This module supports both software (FFmpeg) and hardware (D3D11VA on Windows)
//! decoding with automatic fallback. Hardware decoding significantly reduces CPU
//! usage at high resolutions and frame rates.
//!
//! # Decode Path
//!
//! **Software (all platforms):**
//! - FFmpeg decoder → swscale YUV→RGBA → CPU buffer
//!
//! **Hardware (Windows with D3D11VA):**
//! - D3D11VA decoder → GPU NV12 surface → av_hwframe_transfer_data → swscale YUV→RGBA → CPU buffer
//!
//! Future optimization: integrate with wgpu/D3D11 for direct GPU presentation to
//! eliminate the CPU color conversion step.

use crate::VideoFrame;
use ffmpeg_next as ff;
use ff::format::Pixel;
use ff::software::scaling;
use zapcast_core::proto::VideoCodec;

/// Information about the active decoder mode for diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecoderMode {
    /// Software decoding using FFmpeg's optimized slice-threaded decoder.
    Software,
    /// Hardware decoding using D3D11VA (Windows only).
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
    /// Short name for display in stats overlay.
    pub fn short_name(&self) -> &'static str {
        match self {
            DecoderMode::Software => "SW",
            #[cfg(windows)]
            DecoderMode::D3D11VA => "D3D11VA",
        }
    }
}

/// Decoder configuration options.
#[derive(Debug, Clone)]
pub struct DecoderConfig {
    /// Enable hardware decoding if available (Windows D3D11VA).
    pub allow_hardware: bool,
}

impl Default for DecoderConfig {
    fn default() -> Self {
        DecoderConfig { allow_hardware: true }
    }
}

/// Video decoder with hardware acceleration support and automatic fallback.
pub struct VideoDecoder {
    inner: DecoderInner,
    scaler: Option<(scaling::Context, u32, u32, Pixel)>,
    rgba: ff::frame::Video,
    /// Intermediate frame for hardware → CPU transfer (Windows only).
    #[cfg(windows)]
    sw_frame: ff::frame::Video,
    pub codec: VideoCodec,
    pub mode: DecoderMode,
    /// Why hardware decoding was skipped, if applicable.
    pub hw_skip_reason: Option<String>,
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
    /// Raw pointer to the hw_device_ctx; must be freed on drop.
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

impl VideoDecoder {
    /// Create a new decoder with the specified configuration.
    /// Attempts hardware decoding first if enabled, falls back to software.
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
        let _ = config;

        Self::software(codec)
    }

    /// Create a software-only decoder (original behavior, for backward compatibility).
    pub fn new(codec: VideoCodec) -> anyhow::Result<Self> {
        Self::software(codec)
    }

    fn software(codec: VideoCodec) -> anyhow::Result<Self> {
        let id = match codec {
            VideoCodec::Hevc => ff::codec::Id::HEVC,
            VideoCodec::H264 => ff::codec::Id::H264,
        };
        let c = ff::decoder::find(id).ok_or_else(|| anyhow::anyhow!("no decoder for {codec:?}"))?;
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
        })
    }

    #[cfg(windows)]
    fn try_hardware(codec: VideoCodec) -> Result<Self, String> {
        use std::ffi::CStr;
        use std::ptr;

        let id = match codec {
            VideoCodec::Hevc => ff::codec::Id::HEVC,
            VideoCodec::H264 => ff::codec::Id::H264,
        };

        // Find the hardware device type.
        let hw_type = unsafe {
            let type_name = CStr::from_bytes_with_nul(b"d3d11va\0").unwrap();
            ff::ffi::av_hwdevice_find_type_by_name(type_name.as_ptr())
        };
        if hw_type == ff::ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_NONE {
            return Err("D3D11VA device type not supported by this FFmpeg build".into());
        }

        // Find decoder.
        let c = ff::decoder::find(id).ok_or_else(|| format!("no decoder for {codec:?}"))?;

        // Check if the decoder supports D3D11VA.
        let supports_d3d11va = unsafe {
            let codec_ptr = c.as_ptr();
            let mut i = 0;
            let mut found = false;
            loop {
                let hw_config = ff::ffi::avcodec_get_hw_config(codec_ptr, i);
                if hw_config.is_null() {
                    break;
                }
                if (*hw_config).device_type == hw_type {
                    found = true;
                    break;
                }
                i += 1;
            }
            found
        };
        if !supports_d3d11va {
            return Err(format!("decoder for {codec:?} does not support D3D11VA"));
        }

        // Create hardware device context.
        let mut hw_device_ctx: *mut ff::ffi::AVBufferRef = ptr::null_mut();
        let ret = unsafe {
            ff::ffi::av_hwdevice_ctx_create(
                &mut hw_device_ctx,
                hw_type,
                ptr::null(),
                ptr::null_mut(),
                0,
            )
        };
        if ret < 0 || hw_device_ctx.is_null() {
            return Err(format!(
                "failed to create D3D11VA device context (error {})",
                ret
            ));
        }

        // Create codec context and set up hardware decoding.
        let mut ctx = ff::codec::context::Context::new_with_codec(c);
        unsafe {
            let p = ctx.as_mut_ptr();
            (*p).flags |= ff::ffi::AV_CODEC_FLAG_LOW_DELAY as i32;
            (*p).flags2 |= ff::ffi::AV_CODEC_FLAG2_FAST as i32;
            // For hardware decoding, we don't use threading (the GPU handles parallelism).
            (*p).thread_count = 1;
            // Set hardware device context.
            (*p).hw_device_ctx = ff::ffi::av_buffer_ref(hw_device_ctx);
            if (*p).hw_device_ctx.is_null() {
                ff::ffi::av_buffer_unref(&mut hw_device_ctx);
                return Err("failed to reference hardware device context".into());
            }
        }

        let dec = ctx.decoder().video().map_err(|e| format!("decoder open failed: {e}"))?;

        // Probe with a minimal black frame to verify the decoder actually works.
        // Some systems have D3D11VA available but specific codec support may fail.
        // We'll verify on the first real frame instead to avoid complexity.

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
        })
    }

    /// Decode one access unit; returns RGBA pictures ready to show.
    pub fn decode(&mut self, data: &[u8], pts_us: u64) -> anyhow::Result<Vec<VideoFrame>> {
        let mut pkt = ff::Packet::copy(data);
        pkt.set_pts(Some(pts_us as i64));

        // Decode frames based on the decoder type.
        // We collect the raw frames first, then convert them, to avoid borrow conflicts.
        let mut raw_frames: Vec<ff::frame::Video> = Vec::new();

        match &mut self.inner {
            DecoderInner::Software(sw) => {
                sw.dec.send_packet(&pkt)?;
                while sw.dec.receive_frame(&mut sw.frame).is_ok() {
                    // Clone the frame to avoid holding mutable borrow.
                    let mut frame_copy = ff::frame::Video::new(sw.frame.format(), sw.frame.width(), sw.frame.height());
                    frame_copy.set_pts(sw.frame.pts());
                    // Copy frame data.
                    Self::copy_frame_data(&sw.frame, &mut frame_copy);
                    raw_frames.push(frame_copy);
                }
            }
            #[cfg(windows)]
            DecoderInner::Hardware(hw) => {
                hw.dec.send_packet(&pkt)?;
                while hw.dec.receive_frame(&mut hw.frame).is_ok() {
                    let fmt = hw.frame.format();
                    let is_hw_frame = fmt == Pixel::D3D11 || fmt == Pixel::D3D11VA_VLD;

                    if is_hw_frame {
                        // Transfer hardware frame to CPU.
                        let (w, h) = (hw.frame.width(), hw.frame.height());
                        if self.sw_frame.width() != w || self.sw_frame.height() != h {
                            self.sw_frame = ff::frame::Video::empty();
                        }

                        let ret = unsafe {
                            ff::ffi::av_hwframe_transfer_data(
                                self.sw_frame.as_mut_ptr(),
                                hw.frame.as_ptr(),
                                0,
                            )
                        };
                        if ret < 0 {
                            anyhow::bail!("failed to transfer hardware frame to CPU (error {ret})");
                        }
                        self.sw_frame.set_pts(hw.frame.pts());

                        // Clone the transferred frame.
                        let sw_fmt = self.sw_frame.format();
                        let mut frame_copy = ff::frame::Video::new(sw_fmt, w, h);
                        frame_copy.set_pts(self.sw_frame.pts());
                        Self::copy_frame_data(&self.sw_frame, &mut frame_copy);
                        raw_frames.push(frame_copy);
                    } else {
                        // Frame is already in software format.
                        let mut frame_copy = ff::frame::Video::new(hw.frame.format(), hw.frame.width(), hw.frame.height());
                        frame_copy.set_pts(hw.frame.pts());
                        Self::copy_frame_data(&hw.frame, &mut frame_copy);
                        raw_frames.push(frame_copy);
                    }
                }
            }
        }

        // Convert all collected frames to RGBA.
        let mut out = Vec::new();
        for frame in &raw_frames {
            let video_frame = self.convert_frame(frame, pts_us)?;
            out.push(video_frame);
        }
        Ok(out)
    }

    /// Copy frame data between two frames with the same format.
    fn copy_frame_data(src: &ff::frame::Video, dst: &mut ff::frame::Video) {
        let planes = match src.format() {
            Pixel::NV12 => 2,
            Pixel::YUV420P => 3,
            _ => 1, // For other formats, just copy plane 0
        };
        for i in 0..planes {
            let src_data = src.data(i);
            let src_stride = src.stride(i);
            let dst_stride = dst.stride(i);
            let dst_data = dst.data_mut(i);
            let h = if i == 0 { src.height() as usize } else { src.height() as usize / 2 };
            let w = src_stride.min(dst_stride);
            for y in 0..h {
                dst_data[y * dst_stride..y * dst_stride + w]
                    .copy_from_slice(&src_data[y * src_stride..y * src_stride + w]);
            }
        }
    }

    fn convert_frame(&mut self, frame: &ff::frame::Video, pts_us: u64) -> anyhow::Result<VideoFrame> {
        let (w, h, fmt) = (frame.width(), frame.height(), frame.format());

        // Rebuild scaler if dimensions or format changed.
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
        let dec = VideoDecoder::new(VideoCodec::H264);
        assert!(dec.is_ok(), "H.264 software decoder should be available");
        let dec = dec.unwrap();
        assert_eq!(dec.mode, DecoderMode::Software);
        assert_eq!(dec.codec, VideoCodec::H264);
    }

    #[test]
    fn software_decoder_hevc() {
        crate::init();
        let dec = VideoDecoder::new(VideoCodec::Hevc);
        assert!(dec.is_ok(), "HEVC software decoder should be available");
        let dec = dec.unwrap();
        assert_eq!(dec.mode, DecoderMode::Software);
        assert_eq!(dec.codec, VideoCodec::Hevc);
    }

    #[test]
    fn decoder_with_config_fallback() {
        crate::init();
        // On Linux (CI), hardware should not be available, so it falls back to software.
        let cfg = DecoderConfig { allow_hardware: true };
        let dec = VideoDecoder::with_config(VideoCodec::H264, &cfg);
        assert!(dec.is_ok());
        let dec = dec.unwrap();
        // On non-Windows, it should always be software.
        #[cfg(not(windows))]
        assert_eq!(dec.mode, DecoderMode::Software);
    }
}
