//! A tiny HTTP/1.1 server for the web pages and the WHEP/WHIP endpoints. One request
//! per connection, private-network peers only, optional TLS.
use crate::access::is_private;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
    pub peer: SocketAddr,
    /// The address the browser reached us on; WebRTC binds its UDP socket there.
    pub local: SocketAddr,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(|s| s.as_str())
    }

    /// The access key from `?k=` or the `Authorization: Bearer` header.
    pub fn key(&self) -> String {
        if let Some(k) = self.query.get("k") {
            return k.clone();
        }
        self.header("authorization").and_then(|a| a.strip_prefix("Bearer ")).unwrap_or("").to_string()
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn new(status: u16, content_type: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Response { status, content_type, headers: Vec::new(), body: body.into() }
    }
    pub fn html(body: impl Into<Vec<u8>>) -> Self {
        Self::new(200, "text/html; charset=utf-8", body)
    }
    pub fn json(status: u16, v: &serde_json::Value) -> Self {
        Self::new(status, "application/json", v.to_string())
    }
    pub fn text(status: u16, body: &str) -> Self {
        Self::new(status, "text/plain; charset=utf-8", body.to_string())
    }
    pub fn with_header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

pub type Handler = Arc<dyn Fn(Request) -> Response + Send + Sync>;

/// Accept connections until `stop` is set. With `tls`, every connection is HTTPS.
pub fn serve(listener: TcpListener, tls: Option<Arc<rustls::ServerConfig>>, handler: Handler, stop: Arc<AtomicBool>) {
    let _ = listener.set_nonblocking(true);
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((s, peer)) => {
                if !is_private(peer.ip()) {
                    log::warn!("web: refused {peer}: not on a private network");
                    continue;
                }
                let (tls, handler) = (tls.clone(), handler.clone());
                std::thread::Builder::new()
                    .name("web-http".into())
                    .spawn(move || {
                        if let Err(e) = connection(s, peer, tls, handler) {
                            log::debug!("web: {peer}: {e}");
                        }
                    })
                    .ok();
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn connection(s: TcpStream, peer: SocketAddr, tls: Option<Arc<rustls::ServerConfig>>, handler: Handler) -> anyhow::Result<()> {
    s.set_nonblocking(false)?;
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    s.set_write_timeout(Some(Duration::from_secs(10)))?;
    let local = s.local_addr()?;
    match tls {
        Some(cfg) => {
            let conn = rustls::ServerConnection::new(cfg)?;
            let mut stream = rustls::StreamOwned::new(conn, s);
            exchange(&mut stream, peer, local, &handler)?;
            stream.conn.send_close_notify();
            let _ = stream.flush();
            Ok(())
        }
        None => {
            let mut s = s;
            exchange(&mut s, peer, local, &handler)
        }
    }
}

fn exchange<S: Read + Write>(s: &mut S, peer: SocketAddr, local: SocketAddr, handler: &Handler) -> anyhow::Result<()> {
    let resp = match read_request(s, peer, local) {
        Ok(req) => handler(req),
        Err(ReadError::TooBig) => Response::text(413, "too large"),
        Err(ReadError::Bad(m)) => Response::text(400, &m),
        Err(ReadError::Io(e)) => return Err(e.into()),
    };
    write_response(s, &resp)
}

#[derive(Debug)]
pub enum ReadError {
    Io(std::io::Error),
    Bad(String),
    TooBig,
}

impl From<std::io::Error> for ReadError {
    fn from(e: std::io::Error) -> Self {
        ReadError::Io(e)
    }
}

pub fn read_request<S: Read>(s: &mut S, peer: SocketAddr, local: SocketAddr) -> Result<Request, ReadError> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(p) = find(&buf, b"\r\n\r\n") {
            break p;
        }
        if buf.len() > MAX_HEAD {
            return Err(ReadError::TooBig);
        }
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Err(ReadError::Bad("connection closed".into()));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..head_end]).map_err(|_| ReadError::Bad("bad header".into()))?;
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split(' ');
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return Err(ReadError::Bad("bad request line".into()));
    };
    let mut headers = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    if len > MAX_BODY {
        return Err(ReadError::TooBig);
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < len {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Err(ReadError::Bad("body cut short".into()));
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(len);
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p, parse_query(q)),
        None => (target, HashMap::new()),
    };
    Ok(Request { method: method.to_string(), path: path.to_string(), query, headers, body, peer, local })
}

fn write_response<S: Write>(s: &mut S, r: &Response) -> anyhow::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n",
        r.status,
        reason(r.status),
        r.content_type,
        r.body.len()
    );
    for (k, v) in &r.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes())?;
    s.write_all(&r.body)?;
    s.flush()?;
    Ok(())
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

pub fn parse_query(q: &str) -> HashMap<String, String> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect()
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn addr() -> SocketAddr {
        "192.168.1.2:5000".parse().unwrap()
    }

    #[test]
    fn parses_post_with_body() {
        let raw = b"POST /whep?k=abc%20d HTTP/1.1\r\nHost: x\r\nContent-Type: application/sdp\r\nContent-Length: 5\r\n\r\nv=0\r\n";
        let r = read_request(&mut Cursor::new(&raw[..]), addr(), addr()).unwrap();
        assert_eq!(r.method, "POST");
        assert_eq!(r.path, "/whep");
        assert_eq!(r.query.get("k").unwrap(), "abc d");
        assert_eq!(r.key(), "abc d");
        assert_eq!(r.header("Content-Type"), Some("application/sdp"));
        assert_eq!(r.body, b"v=0\r\n");
    }

    #[test]
    fn bearer_key() {
        let raw = b"DELETE /whep/3 HTTP/1.1\r\nAuthorization: Bearer 1234\r\n\r\n";
        let r = read_request(&mut Cursor::new(&raw[..]), addr(), addr()).unwrap();
        assert_eq!(r.key(), "1234");
        assert!(r.body.is_empty());
    }

    #[test]
    fn refuses_big_body() {
        let raw = format!("POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_BODY + 1);
        assert!(matches!(read_request(&mut Cursor::new(raw.as_bytes()), addr(), addr()), Err(ReadError::TooBig)));
    }

    #[test]
    fn percent() {
        assert_eq!(percent_decode("a%2Fb+c%"), "a/b c%");
        assert_eq!(percent_decode("%e4%bd%a0"), "你");
    }

    #[test]
    fn response_bytes() {
        let mut out = Vec::new();
        write_response(&mut out, &Response::text(404, "no").with_header("Location", "/x")).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.starts_with("HTTP/1.1 404 Not Found\r\n"));
        assert!(s.contains("Content-Length: 2\r\n"));
        assert!(s.contains("Location: /x\r\n"));
        assert!(s.ends_with("\r\n\r\nno"));
    }
}
