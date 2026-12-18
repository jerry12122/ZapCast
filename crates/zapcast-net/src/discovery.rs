//! mDNS: viewers advertise `_zapcast._tcp`, publishers browse for them (§4.1).
use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use zapcast_core::nic::Iface;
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

/// Viewer side: publishes the service and updates its TXT record on state changes.
pub struct Advertiser {
    daemon: ServiceDaemon,
    fullname: Option<String>,
    ifaces: Vec<Iface>,
}

impl Advertiser {
    pub fn new(ifaces: Vec<Iface>) -> anyhow::Result<Self> {
        let daemon = ServiceDaemon::new()?;
        restrict(&daemon, &ifaces);
        Ok(Advertiser { daemon, fullname: None, ifaces })
    }

    /// Publish or re-publish (TXT changes take effect by re-registering).
    pub fn publish(&mut self, ad: &Advert) -> anyhow::Result<()> {
        let ips: Vec<IpAddr> = self.ifaces.iter().map(|i| i.ip).collect();
        let host = format!("zapcast-{}.local.", &ad.device_id[..ad.device_id.len().min(12)]);
        let instance = format!("{} ({})", ad.name, &ad.device_id[..ad.device_id.len().min(6)]);
        let txt = ad.txt();
        let props: Vec<(&str, &str)> = txt.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let info = if ips.is_empty() {
            ServiceInfo::new(SERVICE_TYPE, &instance, &host, "", ad.port, &props[..])?.enable_addr_auto()
        } else {
            ServiceInfo::new(SERVICE_TYPE, &instance, &host, &ips[..], ad.port, &props[..])?
        };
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
                        let mut addrs: Vec<IpAddr> = info.get_addresses().iter().map(|a| a.to_ip_addr()).filter(|a| a.is_ipv4()).collect();
                        addrs.sort();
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
        let ad = Advert { device_id: "abc".into(), name: "客廳".into(), port: 47800, caps: vec!["hevc".into(), "h264".into(), "opus".into()], busy_by: Some("Laptop".into()), pin_required: true, airplay: true };
        let txt = ad.txt();
        let get = |k: &str| txt.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
        let (back, proto) = parse_txt(get, 47800);
        assert_eq!(back, ad);
        assert_eq!(proto, PROTO_MAJOR);
    }
}
