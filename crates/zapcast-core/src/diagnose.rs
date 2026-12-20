//! Connection-failure classification and UDP-blocked detection (§12.8).
//!
//! The UI maps these variants to Traditional Chinese (and i18n) explanations.
//! Classification itself stays platform-neutral so it can be unit-tested anywhere.
use std::io;
use std::time::{Duration, Instant};

/// How long to wait after `StartOk` for the first UDP media packet.
pub const UDP_WAIT: Duration = Duration::from_millis(2500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectIssue {
    /// SYN timed out or no reply: Windows Firewall / a router often drops the packets.
    FirewallOrTimeout,
    /// Connection refused, host/network unreachable, or the two PCs are on different subnets.
    UnreachableOrSubnet,
    /// Protocol major versions differ; the user must update both sides.
    VersionMismatch { major: u16, minor: u16 },
    /// PIN pairing failed or the viewer refused the proof.
    PairingRejected,
    /// The user cancelled the PIN prompt.
    PairingCancelled,
    /// The viewer declined the cast (confirm dialog or explicit reject).
    ReceiverDeclined,
}

/// Classify a TCP connect / handshake I/O error.
pub fn classify_io_error(err: &io::Error) -> ConnectIssue {
    match err.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => ConnectIssue::FirewallOrTimeout,
        io::ErrorKind::ConnectionRefused
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::HostUnreachable
        | io::ErrorKind::NetworkUnreachable
        | io::ErrorKind::NetworkDown
        | io::ErrorKind::AddrNotAvailable
        | io::ErrorKind::NotFound => ConnectIssue::UnreachableOrSubnet,
        _ => classify_io_message(&err.to_string()),
    }
}

/// Fallback for OS messages whose `ErrorKind` is `Other` / `Uncategorized`
/// (common with raw Winsock codes).
pub fn classify_io_message(msg: &str) -> ConnectIssue {
    let m = msg.to_ascii_lowercase();
    // 10060 WSAETIMEDOUT
    if m.contains("timed out") || m.contains("timeout") || m.contains("10060") || m.contains("wsaetimedout") {
        return ConnectIssue::FirewallOrTimeout;
    }
    // 10061 refused, 10051 net unreachable, 10065 host unreachable, 11001 host not found
    if m.contains("refused")
        || m.contains("unreachable")
        || m.contains("no route")
        || m.contains("not known")
        || m.contains("10061")
        || m.contains("10051")
        || m.contains("10065")
        || m.contains("11001")
        || m.contains("wsaeconnrefused")
        || m.contains("wsaenetunreach")
        || m.contains("wsaehostunreach")
    {
        return ConnectIssue::UnreachableOrSubnet;
    }
    ConnectIssue::UnreachableOrSubnet
}

/// Classify a pairing / handshake outcome that is not an I/O error.
pub fn classify_pairing(wrong_pin: bool, cancelled: bool) -> ConnectIssue {
    if cancelled {
        ConnectIssue::PairingCancelled
    } else if wrong_pin {
        ConnectIssue::PairingRejected
    } else {
        ConnectIssue::PairingRejected
    }
}

/// Watches for the first UDP media packet after TCP `StartOk`.
#[derive(Debug, Clone)]
pub struct UdpWatch {
    started: Instant,
    window: Duration,
    saw_media: bool,
}

impl UdpWatch {
    pub fn start(now: Instant) -> Self {
        Self::start_with(now, UDP_WAIT)
    }

    pub fn start_with(now: Instant, window: Duration) -> Self {
        UdpWatch { started: now, window, saw_media: false }
    }

    pub fn on_media(&mut self) {
        self.saw_media = true;
    }

    pub fn saw_media(&self) -> bool {
        self.saw_media
    }

    /// True once `window` has elapsed with no media. Stays false after a packet arrives.
    pub fn udp_blocked(&self, now: Instant) -> bool {
        !self.saw_media && now.saturating_duration_since(self.started) >= self.window
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};

    #[test]
    fn timeouts_look_like_firewall() {
        assert_eq!(classify_io_error(&Error::from(ErrorKind::TimedOut)), ConnectIssue::FirewallOrTimeout);
        assert_eq!(classify_io_error(&Error::from(ErrorKind::WouldBlock)), ConnectIssue::FirewallOrTimeout);
        assert_eq!(classify_io_message("connection timed out (os error 10060)"), ConnectIssue::FirewallOrTimeout);
        assert_eq!(classify_io_message("WSAETIMEDOUT"), ConnectIssue::FirewallOrTimeout);
    }

    #[test]
    fn refused_and_unreachable_look_like_wrong_subnet() {
        assert_eq!(classify_io_error(&Error::from(ErrorKind::ConnectionRefused)), ConnectIssue::UnreachableOrSubnet);
        assert_eq!(classify_io_error(&Error::from(ErrorKind::HostUnreachable)), ConnectIssue::UnreachableOrSubnet);
        assert_eq!(classify_io_error(&Error::from(ErrorKind::NetworkUnreachable)), ConnectIssue::UnreachableOrSubnet);
        assert_eq!(classify_io_message("No route to host (os error 10065)"), ConnectIssue::UnreachableOrSubnet);
        assert_eq!(classify_io_message("connection refused (os error 10061)"), ConnectIssue::UnreachableOrSubnet);
    }

    #[test]
    fn pairing_outcomes() {
        assert_eq!(classify_pairing(true, false), ConnectIssue::PairingRejected);
        assert_eq!(classify_pairing(false, true), ConnectIssue::PairingCancelled);
        assert_eq!(
            ConnectIssue::VersionMismatch { major: 2, minor: 0 },
            ConnectIssue::VersionMismatch { major: 2, minor: 0 }
        );
        assert_eq!(ConnectIssue::ReceiverDeclined, ConnectIssue::ReceiverDeclined);
    }

    #[test]
    fn udp_watch_fires_only_when_no_media_arrives() {
        let t0 = Instant::now();
        let mut w = UdpWatch::start_with(t0, Duration::from_millis(2500));
        assert!(!w.udp_blocked(t0 + Duration::from_millis(2499)));
        assert!(w.udp_blocked(t0 + Duration::from_millis(2500)));
        w.on_media();
        assert!(w.saw_media());
        assert!(!w.udp_blocked(t0 + Duration::from_secs(10)));
    }

    #[test]
    fn udp_watch_stays_quiet_if_media_arrives_in_time() {
        let t0 = Instant::now();
        let mut w = UdpWatch::start(t0);
        w.on_media();
        assert!(!w.udp_blocked(t0 + UDP_WAIT + Duration::from_secs(1)));
    }
}
