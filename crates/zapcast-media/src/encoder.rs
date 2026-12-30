//! Video encoder: tries each candidate of the fallback chain until one opens (§12.6).
//!
//! # GPU path (Windows)
//!
//! `open_with_gpu` keeps a D3D11 pipeline when a hardware encoder is selected.
//! GPU frames are converted BGRA→NV12 on the Video Processor, then either:
//! - submitted as FFmpeg `AV_PIX_FMT_D3D11` hardware frames, or
//! - read back as NV12 (skipping BGRA readback and swscale).
//!
//! If the capture adapter and the encoder live on different GPUs, D3D11 hardware
//! frames are skipped and the log records the NV12 readback path.
use crate::{CapturedFrame, GpuPathStatus, VideoFrame};
use ff::format::Pixel;
use ff::software::scaling;
use ffmpeg_next as ff;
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
    /// Current GPU path status, reported in logs and publisher stats.
    pub gpu_status: GpuPathStatus,
    #[cfg(windows)]
    gpu: Option<GpuEncodeState>,
    #[cfg(target_os = "linux")]
    vaapi: Option<crate::vaapi::VaapiHwContext>,
}

#[cfg(windows)]
struct GpuEncodeState {
    pipeline: crate::d3d11::GpuPipeline,
    hw: Option<crate::d3d11::D3d11HwContext>,
    nv12: ff::frame::Video,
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
            // Left to itself it announces four reference frames for HEVC. Amlogic TV chips can
            // hang with more than one (known from Moonlight), and others hold pictures back.
            set("dpb_size", "1");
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
        Vendor::Apple => {
            set("realtime", "1");
            set("allow_sw", "0");
            set("prio_speed", "1");
        }
        Vendor::Vaapi => {
            set("rc_mode", "CBR");
            set("low_power", "0");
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
            (Vendor::Nvidia, _) | (Vendor::Intel, _) | (Vendor::Apple, _) | (Vendor::Vaapi, _) => {
                Some("baseline")
            }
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

#[cfg_attr(not(windows), allow(dead_code))]
fn open_one(
    c: &EncoderCandidate,
    cfg: &EncoderConfig,
    browser: bool,
) -> Result<(ff::encoder::Video, Pixel), String> {
    open_one_with_hw(c, cfg, browser, None)
}

fn open_one_with_hw(
    c: &EncoderCandidate,
    cfg: &EncoderConfig,
    browser: bool,
    hw: Option<(*mut ff::ffi::AVBufferRef, *mut ff::ffi::AVBufferRef)>,
) -> Result<(ff::encoder::Video, Pixel), String> {
    let codec = ff::encoder::find_by_name(c.ffmpeg_name).ok_or("not built into this FFmpeg")?;
    let formats: Vec<Pixel> = codec
        .video()
        .ok()
        .and_then(|v| v.formats().map(|f| f.collect()))
        .unwrap_or_default();
    let pix = if hw.is_some() && c.vendor == Vendor::Vaapi {
        Pixel::VAAPI
    } else if hw.is_some() {
        Pixel::D3D11
    } else if formats.is_empty() || formats.contains(&Pixel::NV12) {
        Pixel::NV12
    } else if formats.contains(&Pixel::YUV420P) {
        Pixel::YUV420P
    } else {
        formats[0]
    };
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
        // What swscale and the D3D11 Video Processor produce here. Unsaid, a phone or
        // browser guesses BT.709 for HD and shows shifted colours.
        (*p).colorspace = ff::ffi::AVColorSpace::AVCOL_SPC_SMPTE170M;
        (*p).color_range = ff::ffi::AVColorRange::AVCOL_RANGE_MPEG;
        if let Some((device_ref, frames_ref)) = hw {
            (*p).hw_device_ctx = ff::ffi::av_buffer_ref(device_ref);
            (*p).hw_frames_ctx = ff::ffi::av_buffer_ref(frames_ref);
        }
    }
    let opened = e
        .open_with(options(c, cfg, browser))
        .map_err(|e| e.to_string())?;
    Ok((opened, pix))
}

fn new_frame(fmt: Pixel, w: u32, h: u32) -> ff::frame::Video {
    ff::frame::Video::new(fmt, w, h)
}

fn cpu_pixel(pix: Pixel) -> Pixel {
    if pix == Pixel::D3D11 || pix == Pixel::VAAPI {
        Pixel::NV12
    } else {
        pix
    }
}

impl VideoEncoder {
    /// Open the first encoder that works. `allow_hardware=false` forces software.
    pub fn open(
        cfg: EncoderConfig,
        viewer_hevc: bool,
        allow_hardware: bool,
    ) -> anyhow::Result<Self> {
        Self::open_with_gpu(cfg, viewer_hevc, allow_hardware, false, None)
    }

    /// Diagnostics probe: same chain as [`Self::open`], but the log must not
    /// claim that capture delivered CPU frames when no capture is running.
    pub fn open_probe(
        cfg: EncoderConfig,
        viewer_hevc: bool,
        allow_hardware: bool,
    ) -> anyhow::Result<Self> {
        Self::open_with_gpu_flags(cfg, viewer_hevc, allow_hardware, false, None, true)
    }

    /// H.264 constrained baseline for WebRTC in browsers (docs/plan/web-receiver.md §4).
    pub fn open_for_browser(cfg: EncoderConfig, allow_hardware: bool) -> anyhow::Result<Self> {
        Self::open_with_gpu(cfg, false, allow_hardware, true, None)
    }

    /// Open an encoder, attaching a Windows GPU pipeline when one is available.
    pub fn open_with_gpu(
        cfg: EncoderConfig,
        viewer_hevc: bool,
        allow_hardware: bool,
        browser: bool,
        #[cfg(windows)] pipeline: Option<crate::d3d11::GpuPipeline>,
        #[cfg(not(windows))] _pipeline: Option<()>,
    ) -> anyhow::Result<Self> {
        Self::open_with_gpu_flags(
            cfg,
            viewer_hevc,
            allow_hardware,
            browser,
            #[cfg(windows)]
            pipeline,
            #[cfg(not(windows))]
            _pipeline,
            false,
        )
    }

    fn open_with_gpu_flags(
        cfg: EncoderConfig,
        viewer_hevc: bool,
        allow_hardware: bool,
        browser: bool,
        #[cfg(windows)] pipeline: Option<crate::d3d11::GpuPipeline>,
        #[cfg(not(windows))] _pipeline: Option<()>,
        probe: bool,
    ) -> anyhow::Result<Self> {
        crate::init();
        let mut skipped = Vec::new();

        #[cfg(windows)]
        let gpu_ready = pipeline
            .as_ref()
            .map(|p| crate::d3d11::check_video_processor_support(&p.device).is_ok())
            .unwrap_or(false);
        #[cfg(not(windows))]
        let gpu_ready = false;

        for c in chain(viewer_hevc, allow_hardware) {
            let hardware = c.vendor != Vendor::Software;
            let status = crate::gpu_path::decide_gpu_path(crate::gpu_path::GpuPathRequest {
                windows: cfg!(windows),
                allow_hardware,
                test_pattern: false,
                hardware_encoder: hardware,
                capture_delivered_gpu: gpu_ready,
                video_processor_ok: gpu_ready,
                probe,
            });
            match Self::open_candidate_internal(
                c,
                cfg,
                browser,
                status,
                #[cfg(windows)]
                if hardware && gpu_ready {
                    pipeline.clone()
                } else {
                    None
                },
            ) {
                Ok(mut me) => {
                    me.skipped = skipped;
                    log::info!(
                        "encoder: using {} ({}x{} @{} {} kbps); {}; bitrate change: {}",
                        c.ffmpeg_name,
                        cfg.width,
                        cfg.height,
                        cfg.fps,
                        cfg.bitrate_kbps,
                        me.gpu_status,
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
        Self::open_candidate_with_gpu(c, cfg, false, None)
    }

    pub fn open_candidate_with_gpu(
        c: EncoderCandidate,
        cfg: EncoderConfig,
        browser: bool,
        #[cfg(windows)] pipeline: Option<crate::d3d11::GpuPipeline>,
        #[cfg(not(windows))] _pipeline: Option<()>,
    ) -> Result<Self, String> {
        let hardware = c.vendor != Vendor::Software;
        #[cfg(windows)]
        let gpu_ready = pipeline
            .as_ref()
            .map(|p| crate::d3d11::check_video_processor_support(&p.device).is_ok())
            .unwrap_or(false);
        #[cfg(not(windows))]
        let gpu_ready = false;
        let status = crate::gpu_path::decide_gpu_path(crate::gpu_path::GpuPathRequest {
            windows: cfg!(windows),
            allow_hardware: hardware,
            test_pattern: false,
            hardware_encoder: hardware,
            capture_delivered_gpu: gpu_ready,
            video_processor_ok: gpu_ready,
            probe: false,
        });
        Self::open_candidate_internal(
            c,
            cfg,
            browser,
            status,
            #[cfg(windows)]
            if hardware && gpu_ready {
                pipeline
            } else {
                None
            },
        )
    }

    fn open_candidate_internal(
        c: EncoderCandidate,
        cfg: EncoderConfig,
        browser: bool,
        mut gpu_status: GpuPathStatus,
        #[cfg(windows)] pipeline: Option<crate::d3d11::GpuPipeline>,
    ) -> Result<Self, String> {
        #[cfg(not(windows))]
        let _ = &mut gpu_status;
        #[cfg(windows)]
        let mut gpu = None;
        #[cfg(windows)]
        let mut hw_refs = None;
        #[cfg(target_os = "linux")]
        let mut hw_refs_linux: Option<(
            *mut ff::ffi::AVBufferRef,
            *mut ff::ffi::AVBufferRef,
        )> = None;
        #[cfg(windows)]
        if let Some(pipeline) = pipeline {
            let adapter = crate::d3d11::adapter_info(&pipeline.device).ok();
            if let Some(info) = &adapter {
                log::info!(
                    "encoder: capture adapter {} (vendor 0x{:04X})",
                    info.name,
                    info.vendor_id
                );
            }
            let same_gpu = adapter.as_ref().and_then(|info| {
                crate::gpu_path::d3d11_frames_compatible(c.vendor, info.vendor_id)
            });
            let try_hw = !matches!(same_gpu, Some(false));
            if matches!(same_gpu, Some(false)) {
                log::info!(
                    "encoder: capture adapter and {} are on different GPUs; using GPU NV12 readback",
                    c.ffmpeg_name
                );
            }
            if try_hw {
                match crate::d3d11::D3d11HwContext::new(&pipeline, cfg.width, cfg.height) {
                    Ok(hw) => {
                        hw_refs = Some((hw.device_ref(), hw.frames_ref()));
                        gpu_status = GpuPathStatus::Active {
                            detail: "D3D11 hardware frames".into(),
                        };
                        gpu = Some(GpuEncodeState {
                            pipeline,
                            hw: Some(hw),
                            nv12: new_frame(Pixel::NV12, cfg.width, cfg.height),
                        });
                    }
                    Err(e) => {
                        log::info!("encoder: D3D11 hardware frames unavailable ({e}); using GPU NV12 readback");
                        gpu_status = GpuPathStatus::Active {
                            detail: "GPU NV12 readback".into(),
                        };
                        gpu = Some(GpuEncodeState {
                            pipeline,
                            hw: None,
                            nv12: new_frame(Pixel::NV12, cfg.width, cfg.height),
                        });
                    }
                }
            } else {
                gpu_status = GpuPathStatus::Active {
                    detail: "GPU NV12 readback (hybrid GPU)".into(),
                };
                gpu = Some(GpuEncodeState {
                    pipeline,
                    hw: None,
                    nv12: new_frame(Pixel::NV12, cfg.width, cfg.height),
                });
            }
        }

        #[cfg(target_os = "linux")]
        let mut vaapi = None;
        #[cfg(target_os = "linux")]
        if c.vendor == Vendor::Vaapi {
            match crate::vaapi::VaapiHwContext::open(cfg.width, cfg.height) {
                Ok(hw) => {
                    hw_refs_linux = Some((hw.device_ref(), hw.frames_ref()));
                    vaapi = Some(hw);
                }
                Err(e) => return Err(e),
            }
            gpu_status = GpuPathStatus::Fallback("VA-API encode from CPU capture".into());
        }

        let opened = {
            #[cfg(windows)]
            {
                match open_one_with_hw(&c, &cfg, browser, hw_refs) {
                    Ok(v) => v,
                    Err(e) if hw_refs.is_some() => {
                        log::info!(
                            "encoder: {} rejected D3D11 frames ({e}); using GPU NV12 readback",
                            c.ffmpeg_name
                        );
                        gpu_status = GpuPathStatus::Active {
                            detail: "GPU NV12 readback".into(),
                        };
                        if let Some(g) = gpu.as_mut() {
                            g.hw = None;
                        }
                        open_one(&c, &cfg, browser)?
                    }
                    Err(e) => return Err(e),
                }
            }
            #[cfg(target_os = "linux")]
            {
                open_one_with_hw(&c, &cfg, browser, hw_refs_linux)?
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            {
                open_one(&c, &cfg, browser)?
            }
        };
        let (enc, pix) = opened;
        let cpu_fmt = cpu_pixel(pix);
        let scaler = scaling::Context::get(
            Pixel::BGRA,
            cfg.src_width,
            cfg.src_height,
            cpu_fmt,
            cfg.width,
            cfg.height,
            scaling::Flags::FAST_BILINEAR,
        )
        .map_err(|e| e.to_string())?;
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
            dst: new_frame(cpu_fmt, cfg.width, cfg.height),
            gpu_status,
            #[cfg(windows)]
            gpu,
            #[cfg(target_os = "linux")]
            vaapi,
        };
        let blank = VideoFrame {
            width: cfg.src_width,
            height: cfg.src_height,
            stride: cfg.src_width as usize * 4,
            data: vec![0; cfg.src_width as usize * cfg.src_height as usize * 4],
            pts_us: 0,
        };
        #[cfg(windows)]
        me.probe_first_frame(&blank)
            .map_err(|e| format!("first frame failed: {e}"))?;
        #[cfg(not(windows))]
        me.encode(&blank)
            .map_err(|e| format!("first frame failed: {e}"))?;
        // Restart cleanly so the probe frame never reaches the viewer.
        let hw_refs = me.hw_refs();
        let (enc, _) = open_one_with_hw(&c, &cfg, browser, hw_refs)?;
        me.enc = enc;
        me.force_key = true;
        Ok(me)
    }

    /// Open the same encoder again with new settings (size change), keeping the
    /// browser profile and GPU pipeline when this one has them.
    pub fn reopen(&self, cfg: EncoderConfig) -> Result<Self, String> {
        #[cfg(windows)]
        let pipeline = self.gpu_pipeline();
        #[cfg(not(windows))]
        let pipeline = None;
        Self::open_candidate_with_gpu(self.candidate, cfg, self.browser, pipeline)
    }

    /// Probe with the kind of frame the encoder was opened for. NVENC reads
    /// `hw_frames_ctx` from every frame once it is open for D3D11, so a CPU frame
    /// here crashes the process instead of returning an error.
    #[cfg(windows)]
    fn probe_first_frame(&mut self, blank: &VideoFrame) -> anyhow::Result<()> {
        let Some(pipeline) = self.gpu_pipeline() else {
            return self.encode(blank).map(|_| ());
        };
        let frame = crate::d3d11::gpu_frame_from_cpu(&pipeline, blank)?;
        let Err(e) = self.encode_gpu_frame(frame.clone()) else {
            return Ok(());
        };
        if self.gpu.as_ref().is_none_or(|g| g.hw.is_none()) {
            return Err(e);
        }
        log::info!(
            "encoder: {} failed on D3D11 frames ({e}); using GPU NV12 readback",
            self.candidate.ffmpeg_name
        );
        self.use_nv12_readback()?;
        self.encode_gpu_frame(frame).map(|_| ())
    }

    /// Stop submitting D3D11 frames and reopen the encoder for NV12 read back from the GPU.
    #[cfg(windows)]
    fn use_nv12_readback(&mut self) -> anyhow::Result<()> {
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.hw = None;
        }
        self.gpu_status = GpuPathStatus::Active {
            detail: "GPU NV12 readback".into(),
        };
        self.pix = Pixel::NV12;
        let (enc, _) =
            open_one(&self.candidate, &self.cfg, self.browser).map_err(anyhow::Error::msg)?;
        self.enc = enc;
        Ok(())
    }

    #[cfg(windows)]
    pub fn gpu_pipeline(&self) -> Option<crate::d3d11::GpuPipeline> {
        self.gpu.as_ref().map(|g| g.pipeline.clone())
    }

    fn hw_refs(&self) -> Option<(*mut ff::ffi::AVBufferRef, *mut ff::ffi::AVBufferRef)> {
        #[cfg(windows)]
        {
            if let Some(refs) = self
                .gpu
                .as_ref()
                .and_then(|g| g.hw.as_ref())
                .map(|hw| (hw.device_ref(), hw.frames_ref()))
            {
                return Some(refs);
            }
        }
        #[cfg(target_os = "linux")]
        {
            if let Some(hw) = &self.vaapi {
                return Some((hw.device_ref(), hw.frames_ref()));
            }
        }
        None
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
    /// reopened. GPU hardware-frame encoders keep their D3D11 frames context
    /// across that reopen.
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

    fn reopen_for_bitrate(
        &mut self,
        old_kbps: u32,
        new_kbps: u32,
    ) -> anyhow::Result<BitrateChangeResult> {
        log::info!(
            "encoder: {} reopening for bitrate change {} → {} kbps ({})",
            self.candidate.ffmpeg_name,
            old_kbps,
            new_kbps,
            self.candidate.bitrate_capability().log_label()
        );
        let hw_refs = self.hw_refs();
        let (enc, _) = open_one_with_hw(&self.candidate, &self.cfg, self.browser, hw_refs)
            .map_err(anyhow::Error::msg)?;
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
        anyhow::ensure!(
            f.width == self.cfg.src_width && f.height == self.cfg.src_height,
            "frame size changed"
        );
        let stride = self.src.stride(0);
        let row = f.width as usize * 4;
        {
            let dst = self.src.data_mut(0);
            for y in 0..f.height as usize {
                dst[y * stride..y * stride + row]
                    .copy_from_slice(&f.data[y * f.stride..y * f.stride + row]);
            }
        }
        self.scaler.run(&self.src, &mut self.dst)?;
        self.dst.set_pts(Some(f.pts_us as i64));
        if std::mem::take(&mut self.force_key) {
            self.dst.set_kind(ff::picture::Type::I);
        } else {
            self.dst.set_kind(ff::picture::Type::None);
        }
        #[cfg(target_os = "linux")]
        if let Some(va) = &self.vaapi {
            let hw = va.upload(&self.dst).map_err(anyhow::Error::msg)?;
            self.enc.send_frame(&hw)?;
        } else {
            self.enc.send_frame(&self.dst)?;
        }
        #[cfg(not(target_os = "linux"))]
        self.enc.send_frame(&self.dst)?;
        let mut out = Vec::new();
        let mut pkt = ff::Packet::empty();
        while self.enc.receive_packet(&mut pkt).is_ok() {
            if let Some(d) = pkt.data() {
                out.push(EncodedPacket {
                    data: d.to_vec(),
                    keyframe: pkt.is_key(),
                    pts_us: pkt.pts().unwrap_or(f.pts_us as i64) as u64,
                });
            }
        }
        let _ = self.pix;
        Ok(out)
    }

    /// Encode a captured frame on the GPU path when possible, otherwise CPU.
    pub fn encode_captured(&mut self, frame: CapturedFrame) -> anyhow::Result<Vec<EncodedPacket>> {
        match frame {
            CapturedFrame::Cpu(f) => {
                #[cfg(windows)]
                if self.gpu.is_some() || self.pix == Pixel::D3D11 {
                    self.fallback_to_cpu_encode()?;
                }
                self.encode(&f)
            }
            #[cfg(windows)]
            CapturedFrame::Gpu(f) => self.encode_gpu_frame(f),
        }
    }

    /// A CPU frame arrived after the encoder opened for GPU frames. Reopen on
    /// the NV12 path so a DXGI/WGC copy fallback can keep encoding.
    #[cfg(windows)]
    fn fallback_to_cpu_encode(&mut self) -> anyhow::Result<()> {
        log::warn!("encoder: CPU frame on the GPU path; falling back to CPU encode");
        self.gpu = None;
        self.gpu_status = GpuPathStatus::Fallback("CPU frame after GPU capture".into());
        if self.pix == Pixel::D3D11 {
            self.pix = Pixel::NV12;
            let (enc, _) =
                open_one(&self.candidate, &self.cfg, self.browser).map_err(anyhow::Error::msg)?;
            self.enc = enc;
            self.scaler = scaling::Context::get(
                Pixel::BGRA,
                self.cfg.src_width,
                self.cfg.src_height,
                Pixel::NV12,
                self.cfg.width,
                self.cfg.height,
                scaling::Flags::FAST_BILINEAR,
            )?;
            self.dst = new_frame(Pixel::NV12, self.cfg.width, self.cfg.height);
            self.force_key = true;
        }
        Ok(())
    }

    #[cfg(windows)]
    fn encode_gpu_frame(&mut self, frame: crate::GpuFrame) -> anyhow::Result<Vec<EncodedPacket>> {
        anyhow::ensure!(
            frame.width == self.cfg.src_width && frame.height == self.cfg.src_height,
            "frame size changed"
        );
        let Some(pipeline) = self.gpu.as_ref().map(|g| g.pipeline.clone()) else {
            return self.encode_gpu_as_cpu(&frame);
        };
        let nv12 = match pipeline.convert_to_nv12(
            &frame.texture,
            frame.width,
            frame.height,
            self.cfg.width,
            self.cfg.height,
        ) {
            Ok(t) => t,
            Err(e) => {
                log::warn!("encoder: Video Processor failed ({e}); falling back to CPU readback");
                self.gpu_status = GpuPathStatus::Fallback(format!("Video Processor failed: {e}"));
                self.gpu = None;
                return self.encode_gpu_as_cpu(&frame);
            }
        };
        let force_key = std::mem::take(&mut self.force_key);
        let use_hw = self.gpu.as_ref().and_then(|g| g.hw.as_ref()).is_some();
        if use_hw {
            let wrap = {
                let gpu = self.gpu.as_ref().unwrap();
                gpu.hw.as_ref().unwrap().wrap_nv12_texture(
                    &pipeline,
                    &nv12,
                    frame.pts_us,
                    force_key,
                )
            };
            match wrap {
                Ok(hw_frame) => return self.send_encoded_frame(&hw_frame, frame.pts_us),
                Err(e) => {
                    log::warn!(
                        "encoder: D3D11 submit failed ({e}); switching to GPU NV12 readback"
                    );
                    self.use_nv12_readback()?;
                    self.force_key = force_key;
                }
            }
        }
        let packed = crate::d3d11::read_nv12_texture(
            &pipeline.device,
            &pipeline.context,
            &nv12,
            self.cfg.width,
            self.cfg.height,
        )?;
        let nv12_frame = {
            let gpu = self.gpu.as_mut().unwrap();
            copy_nv12_into_frame(&mut gpu.nv12, &packed, self.cfg.width, self.cfg.height);
            gpu.nv12.set_pts(Some(frame.pts_us as i64));
            if force_key {
                gpu.nv12.set_kind(ff::picture::Type::I);
            } else {
                gpu.nv12.set_kind(ff::picture::Type::None);
            }
            gpu.nv12.clone()
        };
        self.send_encoded_frame(&nv12_frame, frame.pts_us)
    }

    /// Read a GPU frame back to BGRA and encode on the CPU path. If the encoder
    /// was opened for D3D11 hardware frames, reopen it for NV12 first.
    #[cfg(windows)]
    fn encode_gpu_as_cpu(&mut self, frame: &crate::GpuFrame) -> anyhow::Result<Vec<EncodedPacket>> {
        if self.pix == Pixel::D3D11 {
            self.pix = Pixel::NV12;
            let (enc, _) =
                open_one(&self.candidate, &self.cfg, self.browser).map_err(anyhow::Error::msg)?;
            self.enc = enc;
            self.scaler = scaling::Context::get(
                Pixel::BGRA,
                self.cfg.src_width,
                self.cfg.src_height,
                Pixel::NV12,
                self.cfg.width,
                self.cfg.height,
                scaling::Flags::FAST_BILINEAR,
            )?;
            self.dst = new_frame(Pixel::NV12, self.cfg.width, self.cfg.height);
            self.force_key = true;
        }
        let cpu = crate::d3d11::gpu_frame_to_cpu(frame)?;
        self.encode(&cpu)
    }

    #[cfg(windows)]
    fn send_encoded_frame(
        &mut self,
        frame: &ff::frame::Video,
        pts_us: u64,
    ) -> anyhow::Result<Vec<EncodedPacket>> {
        self.enc.send_frame(frame)?;
        let mut out = Vec::new();
        let mut pkt = ff::Packet::empty();
        while self.enc.receive_packet(&mut pkt).is_ok() {
            if let Some(d) = pkt.data() {
                out.push(EncodedPacket {
                    data: d.to_vec(),
                    keyframe: pkt.is_key(),
                    pts_us: pkt.pts().unwrap_or(pts_us as i64) as u64,
                });
            }
        }
        Ok(out)
    }
}

#[cfg(windows)]
fn copy_nv12_into_frame(dst: &mut ff::frame::Video, packed: &[u8], width: u32, height: u32) {
    let y_stride = dst.stride(0);
    let uv_stride = dst.stride(1);
    let w = width as usize;
    let h = height as usize;
    {
        let y = dst.data_mut(0);
        for row in 0..h {
            y[row * y_stride..row * y_stride + w].copy_from_slice(&packed[row * w..row * w + w]);
        }
    }
    let uv_off = w * h;
    let uv = dst.data_mut(1);
    for row in 0..(h / 2) {
        uv[row * uv_stride..row * uv_stride + w]
            .copy_from_slice(&packed[uv_off + row * w..uv_off + row * w + w]);
    }
}

/// Encoders this FFmpeg build knows about (for the diagnostics page).
pub fn available_encoders() -> Vec<&'static str> {
    crate::init();
    zapcast_core::codec::ALL
        .iter()
        .filter(|c| ff::encoder::find_by_name(c.ffmpeg_name).is_some())
        .map(|c| c.ffmpeg_name)
        .collect()
}
