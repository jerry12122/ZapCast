//! Receiver settings shared by every platform.

/// How incoming Miracast connections are authorized.
///
/// Windows generates the PIN itself (`MiracastReceiverConnectionCreatedEventArgs.Pin`).
/// ZapCast cannot reuse its 4-digit AirPlay / native PIN; when pairing is on we ask
/// the system to display a PIN and show whatever Windows returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingMode {
    /// Accept connections without a PIN.
    Open,
    /// Show a system-generated PIN that the sender must type.
    PinDisplay,
}

impl PairingMode {
    /// Map the viewer's PIN switch: Off stays open; Fixed and Random both display a PIN.
    pub fn from_pin_enabled(pin_on: bool) -> Self {
        if pin_on {
            PairingMode::PinDisplay
        } else {
            PairingMode::Open
        }
    }
}

/// Settings applied when the receiver starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MiracastConfig {
    /// Name shown in the sender's "Connect" / cast list.
    pub name: String,
    pub pairing: PairingMode,
}

impl MiracastConfig {
    pub fn new(name: impl Into<String>) -> Self {
        MiracastConfig { name: name.into(), pairing: PairingMode::Open }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_switch_maps_to_pairing_mode() {
        assert_eq!(PairingMode::from_pin_enabled(false), PairingMode::Open);
        assert_eq!(PairingMode::from_pin_enabled(true), PairingMode::PinDisplay);
    }
}
