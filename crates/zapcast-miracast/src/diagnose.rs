//! Hardware and OS support probe. Safe to run on every platform.

use serde::Serialize;

/// Result of looking at this computer's Miracast receive support.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Probe {
    /// `windows`, `linux`, `macos`, or the `std::env::consts::OS` value.
    pub platform: String,
    /// This build includes a Miracast backend that can start.
    pub backend_available: bool,
    /// Wi-Fi Direct / Miracast receive looks possible.
    pub wifi_direct: Option<bool>,
    /// Driver reports wireless display / Miracast receive.
    pub miracast_receive: Option<bool>,
    /// Optional Windows "Wireless Display" feature, when we could tell.
    pub wireless_display_feature: Option<bool>,
    /// Listening / policy status from the OS, when known.
    pub listening_status: Option<String>,
    /// Wi-Fi adapter status from the OS, when known.
    pub wifi_status: Option<String>,
    /// Why receive cannot start, if it cannot.
    pub reason: Option<String>,
    /// Extra lines for the diagnostic zip (never includes a PIN).
    pub notes: Vec<String>,
}

impl Probe {
    pub fn unsupported(reason: impl Into<String>) -> Self {
        Probe {
            platform: std::env::consts::OS.into(),
            backend_available: false,
            wifi_direct: None,
            miracast_receive: None,
            wireless_display_feature: None,
            listening_status: None,
            wifi_status: None,
            reason: Some(reason.into()),
            notes: Vec::new(),
        }
    }

    pub fn can_receive(&self) -> bool {
        self.backend_available && self.reason.is_none() && self.miracast_receive != Some(false)
    }
}

/// Parsed `netsh wlan show drivers` output. Works on English and Chinese Windows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DriverReport {
    pub wireless_display: Option<bool>,
    pub wifi_direct: Option<bool>,
    pub raw_hits: Vec<String>,
}

/// Pull wireless-display and Wi-Fi Direct flags out of `netsh wlan show drivers`.
pub fn parse_netsh_wlan_drivers(text: &str) -> DriverReport {
    let mut report = DriverReport::default();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let low = trimmed.to_lowercase();
        if is_wireless_display_line(&low) {
            report.wireless_display = parse_yes_no(trimmed);
            report.raw_hits.push(trimmed.to_string());
        } else if is_wifi_direct_line(&low) {
            report.wifi_direct = parse_yes_no(trimmed);
            report.raw_hits.push(trimmed.to_string());
        }
    }
    report
}

fn is_wireless_display_line(low: &str) -> bool {
    low.contains("wireless display")
        || low.contains("無線顯示")
        || low.contains("无线显示")
        || low.contains("支援無線顯示")
        || low.contains("支持无线显示")
}

fn is_wifi_direct_line(low: &str) -> bool {
    (low.contains("wi-fi direct") || low.contains("wifi direct") || low.contains("wifi-direct"))
        && (low.contains("support") || low.contains("支援") || low.contains("支持"))
}

fn parse_yes_no(line: &str) -> Option<bool> {
    // netsh prints "Label: Yes (...)" — take the first colon so a later
    // "Wi-Fi Driver: No" does not override the adapter-level answer.
    let value = line.split_once(':').map(|(_, v)| v.trim()).unwrap_or(line).to_lowercase();
    if value.starts_with("yes") || value.starts_with("是") {
        return Some(true);
    }
    if value.starts_with("no") || value.starts_with("否") || value.contains("not supported") {
        return Some(false);
    }
    None
}

/// Probe this computer. Non-Windows builds always report that receive is unavailable.
pub fn probe() -> Probe {
    #[cfg(windows)]
    {
        crate::windows::probe()
    }
    #[cfg(not(windows))]
    {
        Probe::unsupported("Miracast receive is only available on Windows")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_english_netsh_wireless_display_yes() {
        let text = "\
Interface name: Wi-Fi
    Driver: Intel Wi-Fi
    Wireless Display Supported: Yes (Graphics Driver: Yes, Wi-Fi Driver: Yes)
    Wi-Fi Direct Device Supported: Yes
";
        let r = parse_netsh_wlan_drivers(text);
        assert_eq!(r.wireless_display, Some(true));
        assert_eq!(r.wifi_direct, Some(true));
    }

    #[test]
    fn parses_english_netsh_wireless_display_no() {
        let text = "    Wireless Display Supported: No (Graphics Driver: Yes, Wi-Fi Driver: No)\n";
        let r = parse_netsh_wlan_drivers(text);
        assert_eq!(r.wireless_display, Some(false));
    }

    #[test]
    fn parses_traditional_and_simplified_chinese() {
        let tw = "    支援的無線顯示器: 是 (顯示卡驅動程式: 是, Wi-Fi 驅動程式: 是)\n";
        let cn = "    支持的无线显示器: 否\n";
        assert_eq!(parse_netsh_wlan_drivers(tw).wireless_display, Some(true));
        assert_eq!(parse_netsh_wlan_drivers(cn).wireless_display, Some(false));
    }

    #[test]
    fn non_windows_probe_is_unsupported() {
        if cfg!(windows) {
            return;
        }
        let p = probe();
        assert!(!p.backend_available);
        assert!(!p.can_receive());
        assert!(p.reason.as_deref().unwrap().contains("Windows"));
    }
}
