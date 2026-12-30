//! ZapCast core: everything that is pure logic and can be unit-tested on any OS.
//!
//! Spec references (ZapCast 規格 v1.2) are given per module.

pub mod abr;
pub mod audio_sync;
pub mod black_bars;
pub mod clock;
pub mod codec;
pub mod crypto;
pub mod cursor;
pub mod diagnose;
/// MSI / exe version: plain SemVer major.minor.patch (see the file's comment).
pub mod installer_version;
pub mod keyframe;
pub mod layout;
pub mod nic;
pub mod packet;
pub mod pairing;
pub mod proto;
pub mod session;
/// Signed update manifests, minisign verification, URL allowlist, and version checks.
pub mod update;
/// Update check schedule, install guards, MSI retention, rollback, and the verify-then-download pipeline.
pub mod update_flow;
/// Virtual Display Driver settings, pipe commands, and extend-mode session logic.
pub mod vdd;

/// mDNS service type for the native protocol (§4.1).
pub const SERVICE_TYPE: &str = "_zapcast._tcp.local.";
/// Default TCP signaling port.
pub const DEFAULT_SIGNAL_PORT: u16 = 47800;

/// Microseconds on a monotonic clock shared by video and audio capture (§4.2).
pub fn now_us() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}
