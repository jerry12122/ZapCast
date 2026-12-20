//! Network interface selection (§12.1): auto prefers wired, then Wi-Fi, and skips VPN
//! and virtual adapters so discovery and media stay on the real LAN.
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case", tag = "mode", content = "name")]
pub enum NicChoice {
    #[default]
    Auto,
    /// One adapter by name.
    Single(String),
    /// The adapters the user ticked in settings, by name.
    Many(Vec<String>),
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Iface {
    pub name: String,
    pub ip: IpAddr,
    pub is_loopback: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum IfaceClass {
    Wired = 0,
    Wifi = 1,
    Other = 2,
    Virtual = 9,
}

const VIRTUAL_HINTS: &[&str] = &[
    "tailscale", "wireguard", "wg", "zerotier", "vpn", "tun", "tap", "virtual", "vethernet", "hyper-v",
    "vmware", "virtualbox", "vbox", "docker", "br-", "veth", "utun", "loopback", "npcap", "bluetooth",
];
const WIFI_HINTS: &[&str] = &["wi-fi", "wifi", "wlan", "wireless", "wlp", "802.11", "airport"];
const WIRED_HINTS: &[&str] = &["ethernet", "eth", "enp", "eno", "ens", "en0", "乙太網路", "以太网"];

fn in_cgnat(ip: &Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (64..128).contains(&o[1])
}

pub fn classify(iface: &Iface) -> IfaceClass {
    let n = iface.name.to_lowercase();
    if iface.is_loopback {
        return IfaceClass::Virtual;
    }
    match iface.ip {
        IpAddr::V4(v4) if in_cgnat(&v4) || v4.is_link_local() || v4.is_loopback() || v4.is_unspecified() || v4.is_multicast() => {
            return IfaceClass::Virtual
        }
        IpAddr::V6(v6) if v6.is_unicast_link_local() || v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() => {
            return IfaceClass::Virtual
        }
        IpAddr::V6(_) => return IfaceClass::Virtual, // IPv4-only for now
        _ => {}
    }
    let has = |hints: &[&str]| hints.iter().any(|h| {
        if *h == "wg" { n.starts_with("wg") } else { n.contains(h) }
    });
    if has(VIRTUAL_HINTS) {
        IfaceClass::Virtual
    } else if has(WIFI_HINTS) {
        IfaceClass::Wifi
    } else if has(WIRED_HINTS) {
        IfaceClass::Wired
    } else {
        IfaceClass::Other
    }
}

/// True when this address is safe to put in an mDNS A/AAAA record: a real LAN
/// IPv4 that is not VPN, virtual, link-local, loopback or otherwise unreachable.
pub fn advertisable(iface: &Iface) -> bool {
    iface.ip.is_ipv4() && classify(iface) != IfaceClass::Virtual
}

/// Interfaces to use for the given setting, best first.
pub fn select(ifaces: &[Iface], choice: &NicChoice) -> Vec<Iface> {
    match choice {
        NicChoice::Single(name) => ifaces.iter().filter(|i| &i.name == name && i.ip.is_ipv4()).cloned().collect(),
        NicChoice::Many(names) => ifaces.iter().filter(|i| names.contains(&i.name) && i.ip.is_ipv4()).cloned().collect(),
        NicChoice::All => ifaces.iter().filter(|i| !i.is_loopback && i.ip.is_ipv4()).cloned().collect(),
        // Every real adapter, best first. Picking only one broke the common
        // "PC shares a Wi-Fi hotspot while wired to the router" setup, where the
        // other device sits on the hotspot adapter (192.168.137.x on Windows).
        NicChoice::Auto => {
            let mut v: Vec<(IfaceClass, Iface)> = ifaces.iter().map(|i| (classify(i), i.clone())).filter(|(c, _)| *c != IfaceClass::Virtual).collect();
            v.sort_by_key(|(c, _)| *c);
            v.into_iter().map(|(_, i)| i).collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn i(name: &str, ip: &str) -> Iface {
        Iface { name: name.into(), ip: ip.parse().unwrap(), is_loopback: false }
    }

    #[test]
    fn auto_prefers_wired_and_skips_vpn() {
        let list = vec![
            i("Tailscale", "100.101.1.2"),
            i("Wi-Fi", "192.168.1.20"),
            i("Ethernet", "192.168.1.10"),
            i("vEthernet (WSL)", "172.20.0.1"),
            i("wg0", "10.8.0.2"),
        ];
        assert_eq!(select(&list, &NicChoice::Auto), vec![i("Ethernet", "192.168.1.10"), i("Wi-Fi", "192.168.1.20")]);
        let no_wire = vec![list[0].clone(), list[1].clone(), list[3].clone()];
        assert_eq!(select(&no_wire, &NicChoice::Auto), vec![i("Wi-Fi", "192.168.1.20")]);
    }

    #[test]
    fn auto_includes_windows_hotspot_adapter() {
        let list = vec![i("Ethernet", "192.168.1.10"), i("Local Area Connection* 10", "192.168.137.1")];
        assert_eq!(select(&list, &NicChoice::Auto).len(), 2);
        let many = NicChoice::Many(vec!["Local Area Connection* 10".into()]);
        assert_eq!(select(&list, &many), vec![i("Local Area Connection* 10", "192.168.137.1")]);
    }

    #[test]
    fn cgnat_range_is_virtual_even_with_plain_name() {
        assert_eq!(classify(&i("Local Area Connection", "100.64.0.1")), IfaceClass::Virtual);
        assert_eq!(classify(&i("Local Area Connection", "169.254.3.3")), IfaceClass::Virtual);
        assert_eq!(classify(&i("enp3s0", "10.0.0.5")), IfaceClass::Wired);
        assert_eq!(classify(&i("wlp2s0", "10.0.0.6")), IfaceClass::Wifi);
        let v6 = Iface { name: "Ethernet".into(), ip: "fe80::1".parse().unwrap(), is_loopback: false };
        assert_eq!(classify(&v6), IfaceClass::Virtual);
        assert!(!advertisable(&v6));
        assert!(advertisable(&i("Ethernet", "192.168.1.10")));
        assert!(!advertisable(&i("Tailscale", "100.101.1.2")));
        assert!(!advertisable(&i("Ethernet", "169.254.3.3")));
    }

    #[test]
    fn single_and_all() {
        let list = vec![i("Ethernet", "192.168.1.10"), i("Wi-Fi", "192.168.1.20")];
        assert_eq!(select(&list, &NicChoice::Single("Wi-Fi".into())).len(), 1);
        assert_eq!(select(&list, &NicChoice::All).len(), 2);
        let j = serde_json::to_string(&NicChoice::Single("Wi-Fi".into())).unwrap();
        assert_eq!(serde_json::from_str::<NicChoice>(&j).unwrap(), NicChoice::Single("Wi-Fi".into()));
    }
}
