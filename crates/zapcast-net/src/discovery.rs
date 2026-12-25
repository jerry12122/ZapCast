//! mDNS: viewers advertise `_zapcast._tcp`, publishers browse for them (§4.1).
use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use zapcast_core::nic::{self, Iface};
use zapcast_core::proto::PROTO_MAJOR;
use zapcast_core::SERVICE_TYPE;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advert {
    pub device_id: String,
    pub name: String,
    pub port: u16,
    pub caps: Vec<String>,
    pub busy_by: Option<String>,
    pub pin_required: bool,
    pub airplay: bool,
    /// Receiver desktop size as `1920x1080@60`, when the viewer advertised it.
    pub display: Option<String>,
}

impl Advert {
    pub fn txt(&self) -> Vec<(String, String)> {
        let mut v = vec![
            ("name".into(), self.name.clone()),
            ("id".into(), self.device_id.clone()),
            ("proto".into(), PROTO_MAJOR.to_string()),
            ("caps".into(), self.caps.join(",")),
            ("state".into(), if self.busy_by.is_some() { "busy" } else { "idle" }.into()),
            ("pin".into(), if self.pin_required { "1" } else { "0" }.into()),
            ("airplay".into(), if self.airplay { "1" } else { "0" }.into()),
        ];
        if let Some(d) = &self.display {
            v.push(("disp".into(), d.clone()));
        }
        if let Some(b) = &self.busy_by {
            v.push(("busy_by".into(), b.clone()));
        }
        v
    }
}

fn restrict(daemon: &ServiceDaemon, ifaces: &[Iface]) {
    if ifaces.is_empty() {
        return;
    }
    let _ = daemon.disable_interface(IfKind::All);
    for i in ifaces {
        let _ = daemon.enable_interface(IfKind::Addr(i.ip));
    }
}

/// Addresses the Viewer may put in mDNS: only IPs the TCP/UDP sockets actually
/// bound, minus VPN / virtual / IPv6 link-local / stale entries.
///
/// `bound` is the set of IPs the signaling listeners (and therefore media) are
/// on. An empty `bound` slice means "use every advertisable iface" for callers
/// that have not bound yet; the Viewer always passes the live listen set.
pub fn filter_advertised_addrs(ifaces: &[Iface], bound: &[IpAddr]) -> Vec<IpAddr> {
    let bound_set: HashSet<IpAddr> = bound.iter().copied().collect();
    let mut out = Vec::new();
    for iface in ifaces {
        if !bound.is_empty() && !bound_set.contains(&iface.ip) {
            continue; // unbound or stale
        }
        if !nic::advertisable(iface) {
            continue;
        }
        if !out.contains(&iface.ip) {
            out.push(iface.ip);
        }
    }
    // Local fallback: Viewer binds 127.0.0.1 when no LAN adapter is selected.
    if out.is_empty() {
        for ip in bound {
            if ip.is_loopback() && !out.contains(ip) {
                out.push(*ip);
            }
        }
    }
    out.sort();
    out
}

fn our_subnets() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let all = if_addrs::get_if_addrs().unwrap_or_default().into_iter();
    all.filter_map(|i| match i.addr {
        if_addrs::IfAddr::V4(a) => Some((a.ip, a.netmask)),
        _ => None,
    })
    .collect()
}

/// A viewer with several network cards announces them all, and publishers connect to the
/// first. Put the ones on a network we share in front. An address we own ourselves is not
/// the viewer's: every PC with a mobile hotspot has the same 192.168.137.1.
fn sort_reachable_first(addrs: &mut [IpAddr], ours: &[(Ipv4Addr, Ipv4Addr)]) {
    addrs.sort_by_key(|a| {
        let IpAddr::V4(a) = a else { return (true, *a) };
        let same = |(ip, mask): &(Ipv4Addr, Ipv4Addr)| ip.to_bits() & mask.to_bits() == a.to_bits() & mask.to_bits();
        let shared = ours.iter().any(same) && !ours.iter().any(|(ip, _)| ip == a);
        (!shared, IpAddr::V4(*a))
    });
}

/// Viewer side: publishes the service and updates its TXT record on state changes.
pub struct Advertiser {
    daemon: ServiceDaemon,
    fullname: Option<String>,
    ifaces: Vec<Iface>,
    bound: Vec<IpAddr>,
}

impl Advertiser {
    pub fn new(ifaces: Vec<Iface>) -> anyhow::Result<Self> {
        Self::with_bound(ifaces, Vec::new())
    }

    /// `bound` is the set of IPs the Viewer TCP listeners actually opened.
    pub fn with_bound(ifaces: Vec<Iface>, bound: Vec<IpAddr>) -> anyhow::Result<Self> {
        let daemon = ServiceDaemon::new()?;
        restrict(&daemon, &ifaces);
        Ok(Advertiser { daemon, fullname: None, ifaces, bound })
    }

    /// Publish or re-publish (TXT changes take effect by re-registering).
    pub fn publish(&mut self, ad: &Advert) -> anyhow::Result<()> {
        let ips = filter_advertised_addrs(&self.ifaces, &self.bound);
        if ips.is_empty() {
            log::warn!("mDNS: no bound LAN address to advertise; skipping publish");
            self.withdraw();
            return Ok(());
        }
        let host = format!("zapcast-{}.local.", &ad.device_id[..ad.device_id.len().min(12)]);
        let instance = format!("{} ({})", ad.name, &ad.device_id[..ad.device_id.len().min(6)]);
        let txt = ad.txt();
        let props: Vec<(&str, &str)> = txt.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        // Never fall back to enable_addr_auto(): that would leak VPN, virtual and
        // unbound IPv6 link-local addresses the sockets are not listening on.
        let info = ServiceInfo::new(SERVICE_TYPE, &instance, &host, &ips[..], ad.port, &props[..])?;
        self.fullname = Some(info.get_fullname().to_string());
        self.daemon.register(info)?;
        Ok(())
    }

    pub fn withdraw(&mut self) {
        if let Some(f) = self.fullname.take() {
            let _ = self.daemon.unregister(&f);
        }
    }
}

impl Drop for Advertiser {
    fn drop(&mut self) {
        self.withdraw();
        let _ = self.daemon.shutdown();
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FoundViewer {
    pub fullname: String,
    pub advert: Advert,
    pub addrs: Vec<IpAddr>,
    pub proto_major: u16,
    pub last_seen: Instant,
}

/// Publisher side: keeps a live list of viewers on the LAN.
pub struct Browser {
    daemon: ServiceDaemon,
    found: Arc<Mutex<HashMap<String, FoundViewer>>>,
}

fn parse_txt(get: impl Fn(&str) -> Option<String>, port: u16) -> (Advert, u16) {
    let caps = get("caps").map(|c| c.split(',').filter(|s| !s.is_empty()).map(String::from).collect()).unwrap_or_default();
    let ad = Advert {
        device_id: get("id").unwrap_or_default(),
        name: get("name").unwrap_or_else(|| "?".into()),
        port,
        caps,
        busy_by: if get("state").as_deref() == Some("busy") { Some(get("busy_by").unwrap_or_default()) } else { None },
        pin_required: get("pin").as_deref() == Some("1"),
        airplay: get("airplay").as_deref() == Some("1"),
        display: get("disp").filter(|s| !s.is_empty()),
    };
    let proto = get("proto").and_then(|p| p.parse().ok()).unwrap_or(0);
    (ad, proto)
}

impl Browser {
    pub fn start(ifaces: Vec<Iface>, own_device_id: String) -> anyhow::Result<Self> {
        let daemon = ServiceDaemon::new()?;
        restrict(&daemon, &ifaces);
        let rx = daemon.browse(SERVICE_TYPE)?;
        let found: Arc<Mutex<HashMap<String, FoundViewer>>> = Default::default();
        let f2 = found.clone();
        std::thread::Builder::new().name("mdns-browse".into()).spawn(move || {
            while let Ok(ev) = rx.recv() {
                match ev {
                    ServiceEvent::ServiceResolved(info) => {
                        let (advert, proto_major) = parse_txt(|k| info.get_property_val_str(k).map(String::from), info.port);
                        if advert.device_id == own_device_id {
                            continue;
                        }
                        let mut addrs: Vec<IpAddr> = info
                            .get_addresses()
                            .iter()
                            .map(|a| a.to_ip_addr())
                            .filter(|a| match a {
                                IpAddr::V4(v4) => !v4.is_link_local() && !v4.is_loopback() && !v4.is_unspecified() && !v4.is_multicast(),
                                IpAddr::V6(_) => false,
                            })
                            .collect();
                        sort_reachable_first(&mut addrs, &our_subnets());
                        f2.lock().unwrap().insert(info.fullname.clone(), FoundViewer { fullname: info.fullname.clone(), advert, addrs, proto_major, last_seen: Instant::now() });
                    }
                    ServiceEvent::ServiceRemoved(_, fullname) => {
                        f2.lock().unwrap().remove(&fullname);
                    }
                    _ => {}
                }
            }
        })?;
        Ok(Browser { daemon, found })
    }

    pub fn snapshot(&self) -> Vec<FoundViewer> {
        let mut v: Vec<FoundViewer> = self.found.lock().unwrap().values().cloned().collect();
        v.sort_by(|a, b| a.advert.name.cmp(&b.advert.name));
        v
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.daemon.stop_browse(SERVICE_TYPE);
        let _ = self.daemon.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn txt_roundtrip() {
        let ad = Advert { device_id: "abc".into(), name: "客廳".into(), port: 47800, caps: vec!["hevc".into(), "h264".into(), "opus".into()], busy_by: Some("Laptop".into()), pin_required: true, airplay: true, display: Some("1920x1080@60".into()) };
        let txt = ad.txt();
        let get = |k: &str| txt.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
        let (back, proto) = parse_txt(get, 47800);
        assert_eq!(back, ad);
        assert_eq!(proto, PROTO_MAJOR);
    }

    fn iface(name: &str, ip: &str) -> Iface {
        Iface { name: name.into(), ip: ip.parse().unwrap(), is_loopback: ip.starts_with("127.") }
    }

    #[test]
    fn addresses_on_a_shared_network_come_first() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let v4 = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        let ours = [(v4("192.168.127.9"), v4("255.255.255.0")), (v4("192.168.137.1"), v4("255.255.255.0"))];
        let mut addrs = vec![ip("10.0.1.50"), ip("192.168.137.1"), ip("192.168.127.38")];
        sort_reachable_first(&mut addrs, &ours);
        assert_eq!(addrs, [ip("192.168.127.38"), ip("10.0.1.50"), ip("192.168.137.1")]);
    }

    #[test]
    fn mdns_advertises_only_bound_lan_addresses() {
        let ifaces = vec![
            iface("Ethernet", "192.168.1.10"),
            iface("Wi-Fi", "192.168.1.20"),
            iface("Tailscale", "100.101.1.2"),
            iface("vEthernet (WSL)", "172.20.0.1"),
            Iface { name: "Ethernet".into(), ip: "fe80::1".parse().unwrap(), is_loopback: false },
            iface("Ethernet", "169.254.9.9"),
        ];
        // Viewer bound Ethernet + Wi-Fi only.
        let bound = ["192.168.1.10".parse().unwrap(), "192.168.1.20".parse().unwrap()];
        assert_eq!(
            filter_advertised_addrs(&ifaces, &bound),
            vec!["192.168.1.10".parse::<IpAddr>().unwrap(), "192.168.1.20".parse().unwrap()]
        );
    }

    #[test]
    fn mdns_drops_unbound_stale_vpn_and_link_local() {
        let ifaces = vec![
            iface("Ethernet", "192.168.1.10"),
            iface("Wi-Fi", "10.0.0.8"), // listed but sockets did not bind it (stale)
            iface("wg0", "10.8.0.2"),
            Iface { name: "Wi-Fi".into(), ip: "fe80::abcd".parse().unwrap(), is_loopback: false },
        ];
        let bound = ["192.168.1.10".parse().unwrap(), "10.8.0.2".parse().unwrap()];
        assert_eq!(filter_advertised_addrs(&ifaces, &bound), vec!["192.168.1.10".parse::<IpAddr>().unwrap()]);
        // Nothing bound: still refuse VPN, virtual and link-local.
        let none: [IpAddr; 0] = [];
        let advertised = filter_advertised_addrs(&ifaces, &none);
        assert_eq!(advertised, vec!["10.0.0.8".parse::<IpAddr>().unwrap(), "192.168.1.10".parse().unwrap()]);
        assert!(!advertised.iter().any(|a| a.is_ipv6() || a.to_string().starts_with("10.8.")));
    }

    #[test]
    fn mdns_falls_back_to_bound_loopback_only() {
        let ifaces = vec![iface("lo", "127.0.0.1")];
        let bound = ["127.0.0.1".parse().unwrap()];
        assert_eq!(filter_advertised_addrs(&ifaces, &bound), vec!["127.0.0.1".parse::<IpAddr>().unwrap()]);
    }
}
