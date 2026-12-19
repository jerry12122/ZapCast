//! Persistent settings (§2.1, §12.1, §12.13).
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use zapcast_core::nic::NicChoice;
use zapcast_core::pairing::{PinMode, TrustStore};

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
            trusted_publishers: TrustStore::default(),
            paired_viewers: TrustStore::default(),
            screen_notice_seen: false,
            web_receive_enabled: false,
            appearance: None,
            setup_seen: false,
        }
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
        assert_eq!(partial.pin_mode, PinMode::Off);
        // People upgrading from a version without the checklist see it once.
        assert!(!partial.setup_seen);
    }
}
