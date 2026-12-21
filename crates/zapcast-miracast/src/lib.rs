//! Miracast receiver adapter.
//!
//! The public surface matches `zapcast-airplay`: start, stop, kick, and a channel of
//! events (connecting, connected, disconnected, device name). The state machine,
//! settings, `netsh` parser, and diagnostics compile and unit-test on Linux, macOS,
//! and Windows. The Windows backend talks to `Windows.Media.Miracast.MiracastReceiver`;
//! other platforms report that receive is unsupported.
//!
//! Windows generates the Miracast PIN. ZapCast's 4-digit PIN cannot be pushed into
//! the WinRT API, so pairing-on maps to PIN display and the standby screen shows
//! the PIN Windows returns.

mod config;
mod diagnose;
mod event;
mod state;
mod supervisor;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_frames;

pub use config::{MiracastConfig, PairingMode};
pub use diagnose::{parse_netsh_wlan_drivers, probe, DriverReport, Probe};
pub use event::{DisconnectReason, MiracastEvent, MiracastFrame};
pub use state::{apply as apply_event, is_session_active, Phase, Snapshot};
pub use supervisor::Supervisor;

/// True when this build can start a Miracast receiver (Windows with a working probe).
pub fn backend_supported() -> bool {
    probe().backend_available
}
