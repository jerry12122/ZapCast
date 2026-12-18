//! ZapCast media: screen/window capture, FFmpeg video encode with a hardware chain
//! (NVENC / AMF / Quick Sync / Media Foundation) and software fallback, decoding,
//! Opus audio, and audio capture/playback with audio-follows-video sync.

pub mod audio;
pub mod capture;
pub mod decoder;
pub mod encoder;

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
