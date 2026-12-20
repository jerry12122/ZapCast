//! ZapCast media: screen/window capture, FFmpeg video encode with a hardware chain
//! (NVENC / AMF / Quick Sync / Media Foundation) and software fallback, decoding,
//! Opus audio, and audio capture/playback with audio-follows-video sync.

pub mod audio;
pub mod capture;
pub mod cursor_shape;
pub mod decoder;
#[cfg(windows)]
pub mod dxgi;
pub mod encoder;
mod loopback;
#[cfg(windows)]
mod process_loopback;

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
        write!(f, "VideoFrame({}x{} pts={})", self.width, self.height, self.pts_us)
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
