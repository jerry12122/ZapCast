//! ZapCast app library: settings, the Publisher and Viewer engines, and the UI.
pub mod power;
pub mod publisher;
pub mod settings;
pub mod theme;
pub mod i18n;
pub mod ui;
pub mod uxplay_setup;
pub mod viewer;

/// Capabilities this build offers in `hello` / TXT (§4.1).
pub fn local_caps() -> Vec<String> {
    vec!["hevc".into(), "h264".into(), "opus".into()]
}
