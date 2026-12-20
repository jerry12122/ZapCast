//! Signaling messages (§4.3) and protocol version compatibility (§12.8).
use serde::{Deserialize, Serialize};

pub const PROTO_MAJOR: u16 = 1;
pub const PROTO_MINOR: u16 = 1;

/// Capability name for media encryption (X25519 + ChaCha20-Poly1305).
pub const CAP_ENCRYPTION: &str = "enc-v1";

/// Capability name for the cursor overlay channel (§12.3).
/// When both sides advertise this, cursor data is sent separately from video.
pub const CAP_CURSOR_OVERLAY: &str = "cursor-overlay";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    Hevc,
    H264,
}

impl VideoCodec {
    pub fn cap_name(self) -> &'static str {
        match self {
            VideoCodec::Hevc => "hevc",
            VideoCodec::H264 => "h264",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Message {
    /// Publisher -> Viewer, first message. Capability negotiation.
    Hello {
        proto_major: u16,
        proto_minor: u16,
        device_id: String,
        name: String,
        caps: Vec<String>,
    },
    /// Viewer -> Publisher reply to hello.
    Welcome {
        proto_major: u16,
        proto_minor: u16,
        name: String,
        caps: Vec<String>,
        /// Present when the viewer requires PIN pairing and this publisher is not trusted yet.
        pair_nonce: Option<String>,
        /// Present when the publisher is already trusted: all later messages must carry a MAC.
        auth_nonce: Option<String>,
    },
    /// Publisher -> Viewer: proof that the user typed the right PIN.
    Pair {
        nonce: String,
        proof: String,
    },
    PairResult {
        ok: bool,
    },
    /// Publisher -> Viewer: start casting.
    Start {
        codec: VideoCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        audio: bool,
        /// UDP port the publisher sends from (informational).
        source_label: String,
    },
    /// Viewer -> Publisher: accepted, send media to this UDP port.
    /// If `enc_pubkey` is present, the viewer requests encryption and provides its X25519 public key.
    StartOk {
        udp_port: u16,
        session_id: u32,
        /// Viewer's ephemeral X25519 public key (hex, 64 chars) for media encryption.
        /// Present when both sides advertise "enc-v1" capability.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        enc_pubkey: Option<String>,
    },
    /// Publisher -> Viewer: encryption key exchange reply.
    /// Sent after StartOk when encryption is negotiated.
    EncryptionReady {
        /// Publisher's ephemeral X25519 public key (hex, 64 chars).
        pubkey: String,
    },
    /// Viewer -> Publisher: user rejected or pairing missing.
    Rejected {
        reason: String,
    },
    /// Publisher -> Viewer: stream parameters changed (resolution, fps, codec) without ending the session (§12.4).
    Reconfigure {
        codec: VideoCodec,
        width: u32,
        height: u32,
        fps: u32,
    },
    Stop,
    /// Viewer -> Publisher: another source took over (§5.1).
    Preempted {
        by: String,
    },
    /// Publisher -> Viewer: the window being cast was closed (§12.4).
    SourceEnded,
    KeyframeRequest,
    Ping {
        t1: u64,
    },
    Pong {
        t1: u64,
        t2: u64,
        t3: u64,
    },
    /// Viewer -> Publisher, about once per second (§12.10).
    Stats {
        loss_pct: f32,
        recv_kbps: u32,
        fps: f32,
    },
    Error {
        code: ErrorCode,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    VersionIncompatible,
    CodecUnsupported,
    AuthFailed,
    Busy,
    Internal,
}

/// Wire envelope: one JSON object per line. `mac` is set once a pairing key is in use (§4.3, §12.13).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub msg: Message,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub mac: Option<String>,
}

impl Envelope {
    pub fn plain(msg: Message) -> Self {
        Envelope { msg, mac: None }
    }
    pub fn to_line(&self) -> String {
        let mut s = serde_json::to_string(self).expect("serialize envelope");
        s.push('\n');
        s
    }
    pub fn from_line(line: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(line.trim_end())
    }
    /// Canonical bytes covered by the MAC.
    pub fn mac_input(msg: &Message) -> Vec<u8> {
        serde_json::to_vec(msg).expect("serialize message")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compat {
    /// Same version.
    Full,
    /// Same major, different minor: negotiate down via capabilities.
    Degraded,
    /// Different major: tell the user to update, don't try to connect.
    Incompatible,
}

pub fn compat(ours: (u16, u16), theirs: (u16, u16)) -> Compat {
    if ours.0 != theirs.0 {
        Compat::Incompatible
    } else if ours.1 != theirs.1 {
        Compat::Degraded
    } else {
        Compat::Full
    }
}

/// Pick the codec both sides support, HEVC first (§4.2, §12.6).
pub fn negotiate_codec(publisher_caps: &[String], viewer_caps: &[String]) -> Option<VideoCodec> {
    [VideoCodec::Hevc, VideoCodec::H264].into_iter().find(|c| {
        let n = c.cap_name();
        publisher_caps.iter().any(|x| x == n) && viewer_caps.iter().any(|x| x == n)
    })
}

/// Check if both sides support media encryption.
pub fn supports_encryption(publisher_caps: &[String], viewer_caps: &[String]) -> bool {
    publisher_caps.iter().any(|c| c == CAP_ENCRYPTION)
        && viewer_caps.iter().any(|c| c == CAP_ENCRYPTION)
}

/// Both sides advertise the cursor overlay channel (§12.3).
pub fn supports_cursor_overlay(publisher_caps: &[String], viewer_caps: &[String]) -> bool {
    publisher_caps.iter().any(|c| c == CAP_CURSOR_OVERLAY)
        && viewer_caps.iter().any(|c| c == CAP_CURSOR_OVERLAY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_roundtrip_uses_kebab_tags() {
        let e = Envelope::plain(Message::KeyframeRequest);
        let line = e.to_line();
        assert_eq!(line, "{\"msg\":{\"type\":\"keyframe-request\"}}\n");
        assert_eq!(Envelope::from_line(&line).unwrap(), e);
        let s = Envelope {
            msg: Message::Stats {
                loss_pct: 1.5,
                recv_kbps: 15000,
                fps: 60.0,
            },
            mac: Some("ab".into()),
        };
        assert_eq!(Envelope::from_line(&s.to_line()).unwrap(), s);
    }

    #[test]
    fn version_compat() {
        assert_eq!(compat((1, 0), (1, 0)), Compat::Full);
        assert_eq!(compat((1, 0), (1, 3)), Compat::Degraded);
        assert_eq!(compat((1, 0), (2, 0)), Compat::Incompatible);
    }

    #[test]
    fn codec_negotiation_prefers_hevc() {
        let all = vec!["hevc".to_string(), "h264".to_string(), "opus".to_string()];
        let h264 = vec!["h264".to_string()];
        assert_eq!(negotiate_codec(&all, &all), Some(VideoCodec::Hevc));
        assert_eq!(negotiate_codec(&all, &h264), Some(VideoCodec::H264));
        assert_eq!(negotiate_codec(&h264, &["hevc".to_string()]), None);
    }

    #[test]
    fn cursor_overlay_negotiation() {
        let with_cursor = vec![
            "hevc".to_string(),
            "h264".to_string(),
            CAP_CURSOR_OVERLAY.to_string(),
        ];
        let without_cursor = vec!["hevc".to_string(), "h264".to_string()];
        assert!(supports_cursor_overlay(&with_cursor, &with_cursor));
        assert!(!supports_cursor_overlay(&with_cursor, &without_cursor));
        assert!(!supports_cursor_overlay(&without_cursor, &with_cursor));
        assert!(!supports_cursor_overlay(&without_cursor, &without_cursor));
    }

    #[test]
    fn encryption_negotiation() {
        let with_enc = vec!["hevc".to_string(), CAP_ENCRYPTION.to_string()];
        let without_enc = vec!["hevc".to_string()];
        assert!(supports_encryption(&with_enc, &with_enc));
        assert!(!supports_encryption(&with_enc, &without_enc));
        assert!(!supports_encryption(&without_enc, &with_enc));
        assert!(!supports_encryption(&without_enc, &without_enc));
    }

    #[test]
    fn start_ok_with_encryption_serializes() {
        let msg = Message::StartOk {
            udp_port: 12345,
            session_id: 999,
            enc_pubkey: Some("abcd".into()),
        };
        let env = Envelope::plain(msg.clone());
        let line = env.to_line();
        assert!(line.contains("enc_pubkey"));
        assert!(line.contains("abcd"));
        let back = Envelope::from_line(&line).unwrap();
        assert_eq!(back.msg, msg);

        // Without enc_pubkey
        let msg_no_enc = Message::StartOk {
            udp_port: 1,
            session_id: 2,
            enc_pubkey: None,
        };
        let line2 = Envelope::plain(msg_no_enc).to_line();
        assert!(!line2.contains("enc_pubkey"));
    }

    #[test]
    fn encryption_ready_roundtrip() {
        let msg = Message::EncryptionReady {
            pubkey: "deadbeef".into(),
        };
        let env = Envelope::plain(msg.clone());
        let back = Envelope::from_line(&env.to_line()).unwrap();
        assert_eq!(back.msg, msg);
    }
}
