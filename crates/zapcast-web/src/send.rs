//! The Viewer's "cast from a browser" server (plan §11, §12): a send page for screen
//! or camera and a WHIP endpoint over self-signed https, plus a plain-http guide page
//! that explains the certificate warning before the browser shows it.
use crate::access::Access;
use crate::http::{serve, Request, Response};
use crate::pages;
use crate::rtc::{Ingest, IngestCloser};
use crate::watch::{denied, host};
use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};
use serde_json::json;
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CastMode {
    Screen,
    Camera,
}

/// Where a browser's cast stands; the send page polls it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CastState {
    /// Waiting for the Viewer to take it (or for someone to confirm).
    Waiting,
    Live,
    Rejected(String),
    Ended(String),
}

impl CastState {
    fn json(&self) -> serde_json::Value {
        match self {
            CastState::Waiting => json!({"state": "waiting"}),
            CastState::Live => json!({"state": "live"}),
            CastState::Rejected(r) => json!({"state": "rejected", "reason": r}),
            CastState::Ended(r) => json!({"state": "ended", "reason": r}),
        }
    }

    pub fn is_over(&self) -> bool {
        matches!(self, CastState::Rejected(_) | CastState::Ended(_))
    }
}

/// A browser that started casting; the app decides whether to show it.
pub struct IncomingCast {
    pub id: u64,
    /// The name the browser gave (its device name), cleaned up.
    pub name: String,
    pub mode: CastMode,
    pub ip: IpAddr,
    /// Whether the browser sends sound (camera microphone or tab audio).
    pub audio: bool,
    pub ingest: Ingest,
    pub state: Arc<Mutex<CastState>>,
}

struct Entry {
    state: Arc<Mutex<CastState>>,
    closer: IngestCloser,
    created: Instant,
}

type Casts = Arc<Mutex<HashMap<u64, Entry>>>;

pub struct SendServer {
    pub access: Arc<Access>,
    pub incoming: Receiver<IncomingCast>,
    http_port: u16,
    https_port: u16,
    casts: Casts,
    stop: Arc<AtomicBool>,
}

impl SendServer {
    /// `code` is the code people type when they open the page without the QR link
    /// (the Viewer's fixed PIN, or None for a random one). `cert_dir` keeps the
    /// self-signed certificate, made for `ips`.
    pub fn start(name: &str, code: Option<String>, cert_dir: &Path, ips: &[IpAddr], http_port: u16, https_port: u16) -> anyhow::Result<Self> {
        let (cert, key) = crate::tls::load_or_create(cert_dir, ips)?;
        let tls = crate::tls::server_config(cert, key)?;
        let https = crate::bind_tcp(https_port)?;
        let http = crate::bind_tcp(http_port)?;
        let (http_port, https_port) = (http.local_addr()?.port(), https.local_addr()?.port());
        let access = Arc::new(Access::new(code));
        let casts: Casts = Arc::new(Mutex::new(HashMap::new()));
        let (tx, rx) = bounded::<IncomingCast>(4);
        let stop = Arc::new(AtomicBool::new(false));
        let next = Arc::new(AtomicU64::new(1));

        let (a, c, n) = (access.clone(), casts.clone(), name.to_string());
        let handler = Arc::new(move |req: Request| route_https(&req, &a, &c, &tx, &next, &n));
        let s = stop.clone();
        std::thread::Builder::new().name("web-send-https".into()).spawn(move || serve(https, Some(tls), handler, s))?;

        let n = name.to_string();
        let guide = Arc::new(move |req: Request| route_guide(&req, https_port, &n));
        let s = stop.clone();
        std::thread::Builder::new().name("web-send-http".into()).spawn(move || serve(http, None, guide, s))?;

        Ok(SendServer { access, incoming: rx, http_port, https_port, casts, stop })
    }

    /// The link for the QR code: the plain-http guide, which leads on to the https page.
    pub fn guide_url(&self, ip: IpAddr) -> String {
        format!("http://{}/?k={}", host(ip, self.http_port), self.access.token())
    }

    /// The https send page itself.
    pub fn send_url(&self, ip: IpAddr) -> String {
        format!("https://{}/send", host(ip, self.https_port))
    }

    pub fn ports(&self) -> (u16, u16) {
        (self.http_port, self.https_port)
    }

    /// Stop every browser cast.
    pub fn close_all(&self) {
        for (_, e) in self.casts.lock().unwrap().drain() {
            e.closer.close();
            let mut s = e.state.lock().unwrap();
            if !s.is_over() {
                *s = CastState::Ended("closed".into());
            }
        }
    }
}

impl Drop for SendServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.close_all();
    }
}

/// Keep what a browser calls itself short and printable.
pub fn clean_name(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).take(40).collect();
    s.trim().to_string()
}

fn route_guide(req: &Request, https_port: u16, name: &str) -> Response {
    if req.method != "GET" {
        return Response::text(405, "method not allowed");
    }
    if req.path != "/" {
        return Response::new(302, "text/plain", "").with_header("Location", "/");
    }
    let mut link = format!("https://{}/send", host(req.local.ip(), https_port));
    if let Some(k) = req.query.get("k").filter(|k| k.chars().all(|c| c.is_ascii_alphanumeric())) {
        link.push_str("?k=");
        link.push_str(k);
    }
    Response::html(pages::render(pages::GUIDE_HTML, &[("name", name), ("https", &link)]))
}

fn route_https(req: &Request, access: &Access, casts: &Casts, tx: &Sender<IncomingCast>, next: &AtomicU64, name: &str) -> Response {
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") | ("GET", "/send") => Response::html(pages::render(pages::SEND_HTML, &[("name", name)])),
        ("POST", "/check") => match access.check(req.peer.ip(), &req.key()) {
            Ok(()) => Response::json(200, &json!({"ok": true})),
            Err(d) => denied(d),
        },
        ("POST", "/whip") => {
            if let Err(d) = access.check(req.peer.ip(), &req.key()) {
                return denied(d);
            }
            let Ok(offer) = std::str::from_utf8(&req.body) else { return Response::text(400, "offer must be text") };
            let mode = if req.query.get("mode").map(|m| m.as_str()) == Some("camera") { CastMode::Camera } else { CastMode::Screen };
            let audio = req.query.get("audio").map(|a| a.as_str()) == Some("1");
            let cname = clean_name(req.query.get("name").map(|s| s.as_str()).unwrap_or(""));
            let (ingest, answer) = match Ingest::start(offer, req.local.ip()) {
                Ok(v) => v,
                Err(e) => {
                    log::warn!("web: WHIP offer from {} failed: {e}", req.peer);
                    return Response::json(400, &json!({"error": "offer"}));
                }
            };
            let id = next.fetch_add(1, Ordering::Relaxed);
            let state = Arc::new(Mutex::new(CastState::Waiting));
            let closer = ingest.closer();
            let cast = IncomingCast { id, name: cname, mode, ip: req.peer.ip(), audio, ingest, state: state.clone() };
            match tx.try_send(cast) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                    closer.close();
                    return Response::json(503, &json!({"error": "busy"}));
                }
            }
            let mut map = casts.lock().unwrap();
            prune(&mut map);
            map.insert(id, Entry { state, closer, created: Instant::now() });
            Response::new(201, "application/sdp", answer).with_header("Location", &format!("/whip/{id}"))
        }
        ("GET", p) if p.starts_with("/whip/") && p.ends_with("/state") => {
            if let Err(d) = access.check(req.peer.ip(), &req.key()) {
                return denied(d);
            }
            let id = p["/whip/".len()..p.len() - "/state".len()].parse::<u64>().ok();
            if let Some(s) = req.query.get("stats") {
                log::debug!("browser cast sends {}", s.chars().filter(|c| !c.is_control()).take(300).collect::<String>());
            }
            match id.and_then(|id| casts.lock().unwrap().get(&id).map(|e| e.state.lock().unwrap().json())) {
                Some(v) => Response::json(200, &v),
                None => Response::json(404, &json!({"state": "ended", "reason": "gone"})),
            }
        }
        ("DELETE", p) if p.starts_with("/whip/") => {
            if let Err(d) = access.check(req.peer.ip(), &req.key()) {
                return denied(d);
            }
            let id = p["/whip/".len()..].parse::<u64>().ok();
            match id.and_then(|id| casts.lock().unwrap().remove(&id)) {
                Some(e) => {
                    e.closer.close();
                    let mut s = e.state.lock().unwrap();
                    if !s.is_over() {
                        *s = CastState::Ended("stopped".into());
                    }
                    Response::new(200, "text/plain", "")
                }
                None => Response::text(404, "no such cast"),
            }
        }
        ("GET", _) => Response::text(404, "not found"),
        _ => Response::text(405, "method not allowed"),
    }
}

/// Forget casts that ended a while ago.
fn prune(map: &mut HashMap<u64, Entry>) {
    map.retain(|_, e| !(e.state.lock().unwrap().is_over() && e.created.elapsed() > Duration::from_secs(120)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(clean_name("  Jerry's iPhone\n"), "Jerry's iPhone");
        assert_eq!(clean_name(&"x".repeat(100)).len(), 40);
    }

    #[test]
    fn state_json() {
        assert_eq!(CastState::Rejected("no".into()).json()["state"], "rejected");
        assert!(CastState::Ended("x".into()).is_over());
        assert!(!CastState::Live.is_over());
    }
}
