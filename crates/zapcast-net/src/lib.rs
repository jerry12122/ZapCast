//! ZapCast networking: mDNS discovery (§4.1), TCP signaling (§4.3), UDP media.
pub mod discovery;
pub mod signaling;
pub mod udp;

use zapcast_core::nic::{self, Iface, NicChoice};

/// The machine's IPv4 interfaces.
pub fn interfaces() -> Vec<Iface> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| i.ip().is_ipv4())
        .map(|i| Iface { is_loopback: i.is_loopback(), ip: i.ip(), name: i.name })
        .collect()
}

/// Interfaces to bind to for the user's setting (§12.1). Falls back to all
/// non-loopback interfaces when auto finds nothing it likes.
pub fn selected_interfaces(choice: &NicChoice) -> Vec<Iface> {
    let all = interfaces();
    let picked = nic::select(&all, choice);
    if picked.is_empty() && *choice == NicChoice::Auto {
        nic::select(&all, &NicChoice::All)
    } else {
        picked
    }
}
