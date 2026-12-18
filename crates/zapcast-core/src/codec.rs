//! Encoder fallback chain (§4.2, §12.6): HEVC hardware → H.264 hardware → H.264 software.
//! Names are FFmpeg encoder names; the media crate tries them in order and records why
//! each one failed instead of stopping with an error.
use crate::proto::VideoCodec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    Nvidia,
    Amd,
    Intel,
    /// Windows Media Foundation: picks whatever hardware MFT the driver ships.
    MediaFoundation,
    Software,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderCandidate {
    pub ffmpeg_name: &'static str,
    pub codec: VideoCodec,
    pub vendor: Vendor,
}

impl EncoderCandidate {
    pub fn is_hardware(&self) -> bool {
        self.vendor != Vendor::Software
    }
    /// Shown in the publisher stats line.
    pub fn label(&self) -> String {
        let v = match self.vendor {
            Vendor::Nvidia => "NVENC",
            Vendor::Amd => "AMF",
            Vendor::Intel => "Quick Sync",
            Vendor::MediaFoundation => "Media Foundation",
            Vendor::Software => "軟體編碼",
        };
        format!("{} {}", v, self.codec.cap_name().to_uppercase())
    }
}

const fn c(ffmpeg_name: &'static str, codec: VideoCodec, vendor: Vendor) -> EncoderCandidate {
    EncoderCandidate { ffmpeg_name, codec, vendor }
}

pub const ALL: &[EncoderCandidate] = &[
    c("hevc_nvenc", VideoCodec::Hevc, Vendor::Nvidia),
    c("hevc_amf", VideoCodec::Hevc, Vendor::Amd),
    c("hevc_qsv", VideoCodec::Hevc, Vendor::Intel),
    c("hevc_mf", VideoCodec::Hevc, Vendor::MediaFoundation),
    c("h264_nvenc", VideoCodec::H264, Vendor::Nvidia),
    c("h264_amf", VideoCodec::H264, Vendor::Amd),
    c("h264_qsv", VideoCodec::H264, Vendor::Intel),
    c("h264_mf", VideoCodec::H264, Vendor::MediaFoundation),
    c("libx264", VideoCodec::H264, Vendor::Software),
    c("libopenh264", VideoCodec::H264, Vendor::Software),
];

/// Ordered candidates allowed by the viewer's caps and the user's setting.
pub fn chain(viewer_supports_hevc: bool, allow_hardware: bool) -> Vec<EncoderCandidate> {
    ALL.iter()
        .copied()
        .filter(|e| viewer_supports_hevc || e.codec == VideoCodec::H264)
        .filter(|e| allow_hardware || !e.is_hardware())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hevc_hw_first_software_last() {
        let ch = chain(true, true);
        assert_eq!(ch[0].ffmpeg_name, "hevc_nvenc");
        assert!(ch.iter().position(|e| e.codec == VideoCodec::H264).unwrap() > 3);
        assert!(!ch.last().unwrap().is_hardware());
        // every vendor is covered for both codecs
        for v in [Vendor::Nvidia, Vendor::Amd, Vendor::Intel] {
            assert_eq!(ch.iter().filter(|e| e.vendor == v).count(), 2);
        }
    }

    #[test]
    fn h264_only_viewer_and_software_only() {
        assert!(chain(false, true).iter().all(|e| e.codec == VideoCodec::H264));
        let sw = chain(true, false);
        assert!(sw.iter().all(|e| !e.is_hardware()));
        assert_eq!(sw.len(), 2);
    }
}
