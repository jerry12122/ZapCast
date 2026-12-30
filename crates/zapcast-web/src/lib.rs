//! ZapCast in the browser (docs/plan/web-receiver.md).
//!
//! * [`WatchServer`]: the Publisher shares its cast with browsers on the same network
//!   (WHEP, plain http).
//! * [`SendServer`]: the Viewer takes a cast or a phone camera from a browser (WHIP,
//!   self-signed https because browsers only capture on secure pages).
//!
//! No FFmpeg here: the app encodes and decodes; this crate moves packets.
pub mod access;
pub mod http;
pub mod pages;
pub mod rtc;
pub mod send;
pub mod tls;
pub mod watch;

pub use access::Access;
pub use rtc::{Broadcaster, Ingest, IngestEvent, WatcherInfo};
pub use send::{CastMode, CastState, IncomingCast, SendServer};
pub use watch::WatchServer;

/// Default ports; the next free one is used when taken.
pub const WATCH_PORT: u16 = 47810;
pub const SEND_HTTP_PORT: u16 = 47811;
pub const SEND_HTTPS_PORT: u16 = 47812;
/// Browsers watching at the same time (plan §10).
pub const MAX_WATCHERS: usize = 4;

/// Bind `port` on every address, or any free port when it is taken.
pub(crate) fn bind_tcp(port: u16) -> anyhow::Result<std::net::TcpListener> {
    use std::net::{Ipv4Addr, TcpListener};
    // A receiver that restarts for a new setting races its own old listener.
    for _ in 0..10 {
        if let Ok(l) = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)) {
            return Ok(l);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Ok(TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))?)
}

/// QR code modules for `text`, row by row; `width` modules per side.
pub fn qr(text: &str) -> Option<(usize, Vec<bool>)> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let width = code.width();
    let dark = code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
    Some((width, dark))
}

#[cfg(test)]
mod tests {
    #[test]
    fn qr_is_square() {
        let (w, m) = super::qr("http://192.168.1.20:47810/?k=0123456789abcdef").unwrap();
        assert!(w >= 21);
        assert_eq!(m.len(), w * w);
        assert!(m.iter().any(|d| *d) && m.iter().any(|d| !*d));
    }
}
