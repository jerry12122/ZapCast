//! The Publisher's "share to browsers" server (plan §3): a watch page and a WHEP
//! endpoint, plain http on the local network.
use crate::access::{Access, Denied};
use crate::http::{serve, Request, Response};
use crate::pages;
use crate::rtc::{AddError, Broadcaster};
use serde_json::json;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub struct WatchServer {
    pub access: Arc<Access>,
    pub broadcaster: Arc<Broadcaster>,
    port: u16,
    stop: Arc<AtomicBool>,
}

impl WatchServer {
    /// `name` is shown on the page (this computer's name).
    pub fn start(name: &str, port: u16, max_watchers: usize) -> anyhow::Result<Self> {
        let listener = crate::bind_tcp(port)?;
        let port = listener.local_addr()?.port();
        let access = Arc::new(Access::new(None));
        let broadcaster = Arc::new(Broadcaster::new(max_watchers));
        let stop = Arc::new(AtomicBool::new(false));
        let (a, b, n) = (access.clone(), broadcaster.clone(), name.to_string());
        let handler = Arc::new(move |req: Request| route(&req, &a, &b, &n));
        let s2 = stop.clone();
        std::thread::Builder::new().name("web-watch-http".into()).spawn(move || serve(listener, None, handler, s2))?;
        Ok(WatchServer { access, broadcaster, port, stop })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Link with the token, for the QR code.
    pub fn url(&self, ip: IpAddr) -> String {
        format!("http://{}/?k={}", host(ip, self.port), self.access.token())
    }

    /// Link without the token: the page then asks for the code.
    pub fn plain_url(&self, ip: IpAddr) -> String {
        format!("http://{}/", host(ip, self.port))
    }
}

impl Drop for WatchServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.broadcaster.close_all();
    }
}

pub(crate) fn host(ip: IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V4(v) => format!("{v}:{port}"),
        IpAddr::V6(v) => format!("[{v}]:{port}"),
    }
}

pub(crate) fn denied(d: Denied) -> Response {
    match d {
        Denied::Wrong => Response::json(401, &json!({"error": "wrong"})),
        Denied::Locked(s) => Response::json(429, &json!({"error": "locked", "secs": s})),
    }
}

fn route(req: &Request, access: &Access, b: &Broadcaster, name: &str) -> Response {
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") | ("GET", "/watch") => Response::html(pages::render(pages::WATCH_HTML, &[("name", name)])),
        ("POST", "/check") => match access.check(req.peer.ip(), &req.key()) {
            Ok(()) => Response::json(200, &json!({"ok": true})),
            Err(d) => denied(d),
        },
        ("POST", "/whep") => {
            if let Err(d) = access.check(req.peer.ip(), &req.key()) {
                return denied(d);
            }
            let Ok(offer) = std::str::from_utf8(&req.body) else { return Response::text(400, "offer must be text") };
            match b.add(offer, req.local.ip(), req.peer.ip()) {
                Ok((id, answer)) => Response::new(201, "application/sdp", answer).with_header("Location", &format!("/whep/{id}")),
                Err(AddError::Full) => Response::json(503, &json!({"error": "full"})),
                Err(AddError::Other(e)) => {
                    log::warn!("web: WHEP offer from {} failed: {e}", req.peer);
                    Response::json(400, &json!({"error": "offer"}))
                }
            }
        }
        ("DELETE", p) if p.starts_with("/whep/") => {
            if let Err(d) = access.check(req.peer.ip(), &req.key()) {
                return denied(d);
            }
            match p["/whep/".len()..].parse::<u64>() {
                Ok(id) if b.remove(id) => Response::new(200, "text/plain", ""),
                _ => Response::text(404, "no such viewer"),
            }
        }
        ("GET", _) => Response::text(404, "not found"),
        _ => Response::text(405, "method not allowed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    fn call(port: u16, raw: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(raw.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn page_and_keys() {
        let w = WatchServer::start("Jerry <PC>", 0, 2).unwrap();
        let page = call(w.port(), "GET /?k=x HTTP/1.1\r\n\r\n");
        assert!(page.starts_with("HTTP/1.1 200"));
        assert!(page.contains("Jerry &lt;PC&gt;"));
        let bad = call(w.port(), "POST /whep?k=nope HTTP/1.1\r\nContent-Length: 3\r\n\r\nv=0");
        assert!(bad.starts_with("HTTP/1.1 401"), "{bad}");
        let req = format!("POST /check HTTP/1.1\r\nAuthorization: Bearer {}\r\n\r\n", w.access.code());
        assert!(call(w.port(), &req).starts_with("HTTP/1.1 200"));
        let junk = format!("POST /whep?k={} HTTP/1.1\r\nContent-Length: 3\r\n\r\nv=0", w.access.token());
        assert!(call(w.port(), &junk).starts_with("HTTP/1.1 400"));
        assert!(w.url("192.168.1.9".parse().unwrap()).starts_with("http://192.168.1.9:"));
    }
}
