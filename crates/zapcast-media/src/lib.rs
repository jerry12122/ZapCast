//! ZapCast media: screen/window capture, FFmpeg video encode with a hardware chain
//! (Windows: NVENC / AMF / Quick Sync / Media Foundation; macOS: VideoToolbox;
//! Linux: NVENC / VA-API) and software fallback, decoding, Opus audio, and
//! audio capture/playback with audio-follows-video sync.
//!
//! # Windows D3D11 GPU path
//!
//! On Windows, capture can keep D3D11 textures from DXGI Desktop Duplication
//! (full-monitor) or Windows.Graphics.Capture (windows and DXGI fallback).
//! When a compatible hardware encoder is active, a D3D11 Video Processor converts
//! BGRA to NV12 (and scales for ABR) on the GPU. The encoder then either:
//!
//! 1. Consumes the NV12 texture through FFmpeg `AV_PIX_FMT_D3D11` hardware frames, or
//! 2. Reads the smaller NV12 surface back and skips CPU `swscale`.
//!
//! Hybrid-GPU laptops often capture on the iGPU while NVENC lives on the dGPU.
//! In that case D3D11 hardware frames are skipped and the path falls back to GPU
//! NV12 readback, with the chosen adapter and path written to the log.
//!
//! Software encoders, the test pattern, `allow_hardware = false`, missing Video
//! Processor support, and non-Windows platforms stay on the existing CPU path.

pub mod audio;
pub mod bitstream;
pub mod capture;
pub mod cursor_shape;
#[cfg(windows)]
pub mod d3d11;
pub mod decoder;
#[cfg(windows)]
pub mod dxgi;
pub mod encoder;
pub mod gpu_path;
/// Virtual Display Driver detection and extend-mode monitor lifetime (Windows).
pub mod vdd;
mod loopback;
#[cfg(windows)]
mod process_loopback;
#[cfg(target_os = "linux")]
mod vaapi;

/// One BGRA (capture) or RGBA (decoded) picture in CPU memory.
#[derive(Clone)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    /// Bytes per row.
    pub stride: usize,
    pub data: Vec<u8>,
    /// Capture time on the publisher's monotonic clock (µs).
    pub pts_us: u64,
}

impl std::fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "VideoFrame({}x{} pts={})",
            self.width, self.height, self.pts_us
        )
    }
}

/// A D3D11 GPU texture owned by the capture/encode pipeline.
#[cfg(windows)]
#[derive(Clone)]
pub struct GpuFrame {
    pub texture: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    pub device: windows::Win32::Graphics::Direct3D11::ID3D11Device,
    pub context: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    pub width: u32,
    pub height: u32,
    pub pts_us: u64,
}

#[cfg(windows)]
impl std::fmt::Debug for GpuFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "GpuFrame({}x{} pts={})",
            self.width, self.height, self.pts_us
        )
    }
}

// Capture runs on the capture thread; encode runs on the publisher thread.
// The D3D11 immediate context is protected with ID3D11Multithread before frames
// are sent across that boundary.
#[cfg(windows)]
unsafe impl Send for GpuFrame {}

/// A captured frame that may live in CPU or GPU memory.
#[derive(Debug, Clone)]
pub enum CapturedFrame {
    /// CPU memory frame (BGRA). Used for software encoders, test patterns, and fallback.
    Cpu(VideoFrame),
    /// GPU texture frame (D3D11, BGRA). Used for the Windows hardware path.
    #[cfg(windows)]
    Gpu(GpuFrame),
}

impl From<VideoFrame> for CapturedFrame {
    fn from(f: VideoFrame) -> Self {
        CapturedFrame::Cpu(f)
    }
}

impl CapturedFrame {
    pub fn width(&self) -> u32 {
        match self {
            CapturedFrame::Cpu(f) => f.width,
            #[cfg(windows)]
            CapturedFrame::Gpu(f) => f.width,
        }
    }

    pub fn height(&self) -> u32 {
        match self {
            CapturedFrame::Cpu(f) => f.height,
            #[cfg(windows)]
            CapturedFrame::Gpu(f) => f.height,
        }
    }

    pub fn pts_us(&self) -> u64 {
        match self {
            CapturedFrame::Cpu(f) => f.pts_us,
            #[cfg(windows)]
            CapturedFrame::Gpu(f) => f.pts_us,
        }
    }

    pub fn set_pts_us(&mut self, pts_us: u64) {
        match self {
            CapturedFrame::Cpu(f) => f.pts_us = pts_us,
            #[cfg(windows)]
            CapturedFrame::Gpu(f) => f.pts_us = pts_us,
        }
    }

    /// Convert to a CPU frame if needed. GPU frames perform a D3D11 staging readback.
    pub fn to_cpu(self) -> anyhow::Result<VideoFrame> {
        match self {
            CapturedFrame::Cpu(f) => Ok(f),
            #[cfg(windows)]
            CapturedFrame::Gpu(f) => d3d11::gpu_frame_to_cpu(&f),
        }
    }

    pub fn is_gpu(&self) -> bool {
        match self {
            CapturedFrame::Cpu(_) => false,
            #[cfg(windows)]
            CapturedFrame::Gpu(_) => true,
        }
    }
}

/// Describes whether the GPU path is active, and why it fell back if not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuPathStatus {
    /// GPU path is active. `detail` names the encode variant (D3D11 hw frames or NV12 readback).
    Active { detail: String },
    /// Fell back to the CPU BGRA + swscale path.
    Fallback(String),
}

impl GpuPathStatus {
    pub fn is_active(&self) -> bool {
        matches!(self, GpuPathStatus::Active { .. })
    }
}

impl std::fmt::Display for GpuPathStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GpuPathStatus::Active { detail } => write!(f, "GPU: {detail}"),
            GpuPathStatus::Fallback(reason) => write!(f, "CPU fallback: {reason}"),
        }
    }
}

/// Initialise FFmpeg once and keep its logging quiet.
pub fn init() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = ffmpeg_next::init();
        ffmpeg_next::util::log::set_level(ffmpeg_next::util::log::Level::Error);
    });
}

/// Packaging smoke test: the FFmpeg we ship has every codec ZapCast needs.
pub fn self_check() -> Result<(), String> {
    init();
    use ffmpeg_next::codec::{decoder, encoder, Id};
    for (id, name) in [(Id::H264, "H.264"), (Id::HEVC, "HEVC"), (Id::OPUS, "Opus")] {
        if decoder::find(id).is_none() {
            return Err(format!("no {name} decoder"));
        }
    }
    if encoder::find_by_name("libopus").is_none() {
        return Err("no libopus encoder".into());
    }
    if crate::encoder::available_encoders().is_empty() {
        return Err("no video encoder".into());
    }
    // Packaged Windows builds ship the slim FFmpeg. Without the D3D11VA hwaccels the
    // viewer would compile, start, and then silently decode in software.
    #[cfg(windows)]
    if !crate::decoder::ffmpeg_has_d3d11va() {
        return Err("FFmpeg is missing D3D11VA hardware decoding for H.264/HEVC".into());
    }
    Ok(())
}
