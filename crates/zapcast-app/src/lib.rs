//! ZapCast app library: settings, the Publisher and Viewer engines, and the UI.
pub mod autostart;
pub mod diagnostics;
pub mod extend;
pub mod i18n;
pub mod icons;
pub mod instance;
pub mod logs;
pub mod monitors;
pub mod power;
pub mod present;
pub mod runtime;
pub mod publisher;
pub mod settings;
pub mod settings_page;
pub mod setup_page;
pub mod theme;
pub mod ui;
pub mod update;
pub mod uxplay_setup;
pub mod viewer;
pub mod views;
pub mod web_share;
pub mod web_ui;
pub mod window_geom;

/// Capabilities this build offers in `hello` / TXT (§4.1).
pub fn local_caps() -> Vec<String> {
    use zapcast_core::proto::{CAP_CURSOR_OVERLAY, CAP_ENCRYPTION};
    vec![
        "hevc".into(),
        "h264".into(),
        "opus".into(),
        CAP_ENCRYPTION.into(),
        CAP_CURSOR_OVERLAY.into(),
    ]
}
