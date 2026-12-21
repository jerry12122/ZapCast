//! Encoder fallback chain (§4.2, §12.6): HEVC hardware → H.264 hardware → H.264 software.
//! Names are FFmpeg encoder names; the media crate tries them in order and records why
//! each one failed instead of stopping with an error.
//!
//! The candidate list is platform-specific:
//! - Windows: NVENC → AMF → QSV → Media Foundation → software
//! - macOS: VideoToolbox → software
//! - Linux: NVENC → VA-API → software
use crate::proto::VideoCodec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    Nvidia,
    Amd,
    Intel,
    /// Windows Media Foundation: picks whatever hardware MFT the driver ships.
    MediaFoundation,
    /// Apple VideoToolbox (`*_videotoolbox`).
    Apple,
    /// VA-API (`*_vaapi`) on Linux.
    Vaapi,
    Software,
}

/// Whether an opened encoder can change bitrate without being reopened.
///
/// Only classify an encoder as [`BitrateCapability::Seamless`] when FFmpeg is
/// known to re-read `AVCodecContext.bit_rate` after `avcodec_open2`. AMF and
/// Media Foundation copy rate-control settings at open and ignore later writes,
/// so they must be reopened or ABR bitrate drops never take effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitrateCapability {
    /// FFmpeg re-reads bitrate / VBV on later frames (NVENC).
    Seamless,
    /// Bitrate is applied by reopening the encoder.
    RequiresReopen,
}

impl BitrateCapability {
    /// Short label for logs and diagnostics.
    pub fn log_label(self) -> &'static str {
        match self {
            BitrateCapability::Seamless => "seamless",
            BitrateCapability::RequiresReopen => "reopen",
        }
    }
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

    /// Runtime bitrate-change support for this encoder.
    ///
    /// NVENC is the only encoder in the Windows slim FFmpeg build that re-reads
    /// bitrate after open. AMF (`h264_amf` / `hevc_amf`) and Media Foundation
    /// (`*_mf`) keep the values from `avcodec_open2`. QSV is not in that build;
    /// it is classified with the other reopen encoders. Software fallbacks
    /// (`libx264`, `libopenh264`) also reopen. VideoToolbox and VA-API reopen.
    pub fn bitrate_capability(&self) -> BitrateCapability {
        match self.vendor {
            Vendor::Nvidia => BitrateCapability::Seamless,
            Vendor::Amd
            | Vendor::Intel
            | Vendor::MediaFoundation
            | Vendor::Apple
            | Vendor::Vaapi
            | Vendor::Software => BitrateCapability::RequiresReopen,
        }
    }

    /// Shown in the publisher stats line.
    pub fn label(&self) -> String {
        let v = match self.vendor {
            Vendor::Nvidia => "NVENC",
            Vendor::Amd => "AMF",
            Vendor::Intel => "Quick Sync",
            Vendor::MediaFoundation => "Media Foundation",
            Vendor::Apple => "VideoToolbox",
            Vendor::Vaapi => "VA-API",
            Vendor::Software => "軟體編碼",
        };
        format!("{} {}", v, self.codec.cap_name().to_uppercase())
    }
}

const fn c(ffmpeg_name: &'static str, codec: VideoCodec, vendor: Vendor) -> EncoderCandidate {
    EncoderCandidate {
        ffmpeg_name,
        codec,
        vendor,
    }
}

#[cfg(windows)]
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

#[cfg(target_os = "macos")]
pub const ALL: &[EncoderCandidate] = &[
    c("hevc_videotoolbox", VideoCodec::Hevc, Vendor::Apple),
    c("h264_videotoolbox", VideoCodec::H264, Vendor::Apple),
    c("libx264", VideoCodec::H264, Vendor::Software),
    c("libopenh264", VideoCodec::H264, Vendor::Software),
];

#[cfg(target_os = "linux")]
pub const ALL: &[EncoderCandidate] = &[
    c("hevc_nvenc", VideoCodec::Hevc, Vendor::Nvidia),
    c("hevc_vaapi", VideoCodec::Hevc, Vendor::Vaapi),
    c("h264_nvenc", VideoCodec::H264, Vendor::Nvidia),
    c("h264_vaapi", VideoCodec::H264, Vendor::Vaapi),
    c("libx264", VideoCodec::H264, Vendor::Software),
    c("libopenh264", VideoCodec::H264, Vendor::Software),
];

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub const ALL: &[EncoderCandidate] = &[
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

/// Preference order used by unit tests: hardware first, software last, HEVC
/// before H.264 when the viewer can take it.
pub fn hardware_preference_names() -> Vec<&'static str> {
    chain(true, true)
        .into_iter()
        .map(|e| e.ffmpeg_name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hevc_hw_first_software_last() {
        let ch = chain(true, true);
        assert!(!ch.is_empty());
        assert!(!ch.last().unwrap().is_hardware());
        assert!(ch.iter().any(|e| e.codec == VideoCodec::H264));
        #[cfg(windows)]
        {
            assert_eq!(ch[0].ffmpeg_name, "hevc_nvenc");
            assert!(ch.iter().position(|e| e.codec == VideoCodec::H264).unwrap() > 3);
            for v in [Vendor::Nvidia, Vendor::Amd, Vendor::Intel] {
                assert_eq!(ch.iter().filter(|e| e.vendor == v).count(), 2);
            }
        }
        #[cfg(target_os = "macos")]
        {
            assert_eq!(ch[0].ffmpeg_name, "hevc_videotoolbox");
            assert!(ch.iter().any(|e| e.ffmpeg_name == "h264_videotoolbox"));
            assert_eq!(ch.iter().filter(|e| e.vendor == Vendor::Apple).count(), 2);
        }
        #[cfg(target_os = "linux")]
        {
            assert_eq!(ch[0].ffmpeg_name, "hevc_nvenc");
            assert_eq!(ch[1].ffmpeg_name, "hevc_vaapi");
            assert!(ch.iter().any(|e| e.ffmpeg_name == "h264_nvenc"));
            assert!(ch.iter().any(|e| e.ffmpeg_name == "h264_vaapi"));
            assert_eq!(ch.iter().filter(|e| e.vendor == Vendor::Nvidia).count(), 2);
            assert_eq!(ch.iter().filter(|e| e.vendor == Vendor::Vaapi).count(), 2);
        }
        let names = hardware_preference_names();
        let first_sw = names
            .iter()
            .position(|n| *n == "libx264" || *n == "libopenh264")
            .unwrap();
        assert!(names[..first_sw].iter().all(|n| *n != "libx264"));
        assert_eq!(*names.last().unwrap(), "libopenh264");
    }

    #[test]
    fn h264_only_viewer_and_software_only() {
        assert!(chain(false, true)
            .iter()
            .all(|e| e.codec == VideoCodec::H264));
        let sw = chain(true, false);
        assert!(sw.iter().all(|e| !e.is_hardware()));
        assert_eq!(sw.len(), 2);
        #[cfg(target_os = "linux")]
        {
            let h264 = chain(false, true);
            assert_eq!(h264[0].ffmpeg_name, "h264_nvenc");
            assert_eq!(h264[1].ffmpeg_name, "h264_vaapi");
        }
        #[cfg(target_os = "macos")]
        {
            let h264 = chain(false, true);
            assert_eq!(h264[0].ffmpeg_name, "h264_videotoolbox");
        }
    }

    #[test]
    fn bitrate_capability_only_nvenc_is_seamless() {
        for e in ALL {
            let cap = e.bitrate_capability();
            if e.vendor == Vendor::Nvidia {
                assert_eq!(cap, BitrateCapability::Seamless, "{}", e.ffmpeg_name);
                assert_eq!(cap.log_label(), "seamless");
            } else {
                assert_eq!(cap, BitrateCapability::RequiresReopen, "{}", e.ffmpeg_name);
                assert_eq!(cap.log_label(), "reopen");
            }
        }
        #[cfg(windows)]
        {
            assert_eq!(
                ALL.iter()
                    .find(|e| e.ffmpeg_name == "h264_amf")
                    .unwrap()
                    .bitrate_capability(),
                BitrateCapability::RequiresReopen
            );
            assert_eq!(
                ALL.iter()
                    .find(|e| e.ffmpeg_name == "hevc_mf")
                    .unwrap()
                    .bitrate_capability(),
                BitrateCapability::RequiresReopen
            );
        }
        #[cfg(target_os = "linux")]
        {
            assert_eq!(
                ALL.iter()
                    .find(|e| e.ffmpeg_name == "h264_vaapi")
                    .unwrap()
                    .bitrate_capability(),
                BitrateCapability::RequiresReopen
            );
        }
        #[cfg(target_os = "macos")]
        {
            assert_eq!(
                ALL.iter()
                    .find(|e| e.ffmpeg_name == "h264_videotoolbox")
                    .unwrap()
                    .bitrate_capability(),
                BitrateCapability::RequiresReopen
            );
        }
    }
}
