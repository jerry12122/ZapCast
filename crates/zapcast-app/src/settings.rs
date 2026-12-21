//! Persistent settings (§2.1, §12.1, §12.13).
use crate::window_geom::WindowGeom;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use zapcast_core::nic::NicChoice;
use zapcast_core::pairing::{PinMode, TrustStore};
use zapcast_core::update::Channel;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Mode {
    #[default]
    Publisher,
    Viewer,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub device_id: String,
    pub device_name: String,
    pub mode: Mode,
    /// Ask before showing a new cast (default off).
    pub confirm_required: bool,
    pub pin_mode: PinMode,
    pub fixed_pin: String,
    pub nic: NicChoice,
    pub show_cursor: bool,
    /// Present without waiting for vsync (may tear; default off). Needs a restart.
    pub allow_tearing: bool,
    /// Keep the screen on while the viewer waits (default on).
    pub keep_awake_standby: bool,
    pub show_stats: bool,
    /// "zh-TW", "en" or "zh-CN"; None follows the system language.
    pub language: Option<String>,
    pub allow_hardware_encoding: bool,
    /// Enable hardware video decoding (D3D11VA on Windows).
    pub allow_hardware_decoding: bool,
    pub airplay_enabled: bool,
    pub uxplay_path: Option<PathBuf>,
    /// Viewer: receive Miracast / Wi-Fi Display (Windows). Default off.
    pub miracast_enabled: bool,
    /// Viewer side: publishers that paired with our PIN.
    pub trusted_publishers: TrustStore,
    /// Publisher side: keys for viewers we paired with.
    pub paired_viewers: TrustStore,
    /// Shown once before the first whole-screen cast (§12.9).
    pub screen_notice_seen: bool,
    /// Viewer: let phones and browsers cast in over WebRTC (default off).
    pub web_receive_enabled: bool,
    /// "light" or "dark"; None follows the system.
    pub appearance: Option<String>,
    /// The first-run checklist was closed with "start using"; it then only opens from settings.
    pub setup_seen: bool,
    /// Viewer: closing the window minimizes it and keeps receiving.
    pub keep_receiver_resident: bool,
    /// If the last mode was Viewer, start minimized. Ignored until the first-run checklist is done.
    pub receiver_start_minimized: bool,
    /// Windows: launch ZapCast at logon.
    pub receiver_autostart: bool,
    /// Last outer position and inner size; validated against monitors on start.
    pub window: Option<WindowGeom>,
    /// The one-time hint after the first close-to-minimize has been shown.
    pub resident_close_hint_seen: bool,
    /// Check GitHub for a newer signed manifest (default on).
    pub auto_check_updates: bool,
    /// Windows: install a downloaded MSI after 10 minutes idle (default on).
    pub idle_auto_install: bool,
    /// `stable` or `prerelease`. Pre-1.0 builds default to the test channel.
    pub update_channel: Channel,
    /// Unix seconds of the last finished update check.
    pub last_update_check: Option<u64>,
}

impl Default for Settings {
    fn default() -> Self {
        let host = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "ZapCast".into());
        Settings {
            device_id: zapcast_core::pairing::random_nonce(),
            // "ZapCast" in the name keeps it apart from a TV's built-in AirPlay in the iPhone list (§12.15).
            device_name: if host == "ZapCast" { host } else { format!("{host} ZapCast") },
            mode: Mode::Publisher,
            confirm_required: false,
            pin_mode: PinMode::Off,
            fixed_pin: zapcast_core::pairing::random_pin(),
            nic: NicChoice::Auto,
            show_cursor: true,
            allow_tearing: false,
            keep_awake_standby: true,
            show_stats: false,
            language: None,
            allow_hardware_encoding: true,
            allow_hardware_decoding: true,
            airplay_enabled: true,
            uxplay_path: None,
            miracast_enabled: false,
            trusted_publishers: TrustStore::default(),
            paired_viewers: TrustStore::default(),
            screen_notice_seen: false,
            web_receive_enabled: false,
            appearance: None,
            setup_seen: false,
            keep_receiver_resident: false,
            receiver_start_minimized: false,
            receiver_autostart: false,
            window: None,
            resident_close_hint_seen: false,
            auto_check_updates: true,
            idle_auto_install: true,
            update_channel: default_update_channel(),
            last_update_check: None,
        }
    }
}

/// Pre-1.0 releases are GitHub pre-releases, so new installs follow that channel.
pub fn default_update_channel() -> Channel {
    let major = env!("CARGO_PKG_VERSION")
        .split('.')
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    if major < 1 {
        Channel::Prerelease
    } else {
        Channel::Stable
    }
}

pub fn config_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("ZapCast")
}

impl Settings {
    pub fn path() -> PathBuf {
        config_dir().join("settings.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let p = Self::path();
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(p, s);
        }
    }

    /// The PIN AirPlay and the native protocol share, when PIN is on (§12.13).
    pub fn effective_fixed_pin(&self) -> Option<String> {
        (self.pin_mode == PinMode::Fixed && zapcast_core::pairing::is_valid_pin(&self.fixed_pin)).then(|| self.fixed_pin.clone())
    }

    /// Start minimized only after the first-run checklist, and only in Viewer mode.
    pub fn start_receiver_minimized(&self) -> bool {
        self.setup_seen && self.mode == Mode::Viewer && self.receiver_start_minimized
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_json_roundtrip_and_defaults_for_missing_fields() {
        let s = Settings::default();
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&j).unwrap(), s);
        let partial: Settings = serde_json::from_str("{\"device_name\":\"A\"}").unwrap();
        assert_eq!(partial.device_name, "A");
        assert!(partial.keep_awake_standby);
        assert!(!partial.confirm_required);
        assert!(!partial.miracast_enabled);
        assert_eq!(partial.pin_mode, PinMode::Off);
        // People upgrading from a version without the checklist see it once.
        assert!(!partial.setup_seen);
        assert!(!partial.keep_receiver_resident);
        assert!(!partial.receiver_start_minimized);
        assert!(!partial.receiver_autostart);
        assert!(partial.window.is_none());
        assert!(!partial.resident_close_hint_seen);
        assert!(!partial.screen_notice_seen);
        assert!(partial.auto_check_updates);
        assert!(partial.idle_auto_install);
        assert_eq!(partial.update_channel, default_update_channel());
        assert!(partial.last_update_check.is_none());
    }

    #[test]
    fn last_mode_and_window_roundtrip() {
        let s = Settings {
            mode: Mode::Viewer,
            keep_receiver_resident: true,
            receiver_start_minimized: true,
            screen_notice_seen: true,
            setup_seen: true,
            window: Some(crate::window_geom::WindowGeom::new(40.0, 50.0, 960.0, 600.0)),
            ..Settings::default()
        };
        let j = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&j).unwrap();
        assert_eq!(back.mode, Mode::Viewer);
        assert!(back.keep_receiver_resident);
        assert!(back.receiver_start_minimized);
        assert!(back.screen_notice_seen);
        assert_eq!(back.window, s.window);
    }

    #[test]
    fn old_settings_json_without_new_fields_still_loads() {
        let s = Settings { device_name: "客廳 ZapCast".into(), mode: Mode::Viewer, confirm_required: true, screen_notice_seen: true, setup_seen: true, web_receive_enabled: true, appearance: Some("dark".into()), ..Settings::default() };
        let mut v = serde_json::to_value(&s).unwrap();
        let obj = v.as_object_mut().unwrap();
        for k in ["keep_receiver_resident", "receiver_start_minimized", "receiver_autostart", "window", "resident_close_hint_seen", "auto_check_updates", "idle_auto_install", "update_channel", "last_update_check", "miracast_enabled"] {
            obj.remove(k);
        }
        let loaded: Settings = serde_json::from_value(v).unwrap();
        assert_eq!(loaded.device_name, "客廳 ZapCast");
        assert_eq!(loaded.mode, Mode::Viewer);
        assert!(loaded.confirm_required);
        assert!(loaded.screen_notice_seen);
        assert!(loaded.setup_seen);
        assert!(loaded.web_receive_enabled);
        assert_eq!(loaded.appearance.as_deref(), Some("dark"));
        assert!(!loaded.keep_receiver_resident);
        assert!(!loaded.receiver_start_minimized);
        assert!(!loaded.receiver_autostart);
        assert!(loaded.window.is_none());
        assert!(!loaded.resident_close_hint_seen);
        assert!(loaded.auto_check_updates);
        assert!(loaded.idle_auto_install);
        assert_eq!(loaded.update_channel, default_update_channel());
        assert!(loaded.last_update_check.is_none());
    }

    #[test]
    fn start_minimized_waits_for_the_first_run_checklist() {
        let mut s = Settings { mode: Mode::Viewer, receiver_start_minimized: true, setup_seen: false, ..Settings::default() };
        assert!(!s.start_receiver_minimized());
        s.setup_seen = true;
        assert!(s.start_receiver_minimized());
        s.mode = Mode::Publisher;
        assert!(!s.start_receiver_minimized());
    }
}
