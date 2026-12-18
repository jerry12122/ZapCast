//! Who may use the web pages (plan §7): private networks only, a link token or a
//! short code, and a lockout after repeated wrong codes.
use rand::Rng;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Wrong codes allowed before a lockout.
pub const MAX_FAILS: u32 = 5;
/// How long a lockout lasts.
pub const LOCKOUT: Duration = Duration::from_secs(60);

/// True for addresses that stay inside a home or office network.
pub fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private(IpAddr::V4(v4));
            }
            let s = v6.segments();
            v6.is_loopback() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Denied {
    /// The key was wrong.
    Wrong,
    /// Too many wrong keys from this address; seconds left.
    Locked(u64),
}

/// Secrets for one server: a long token for links and QR codes, and a short code to type.
pub struct Access {
    token: String,
    code: String,
    fails: Mutex<HashMap<IpAddr, (u32, Option<Instant>)>>,
}

impl Access {
    /// `code` overrides the random 4-digit code (the viewer's fixed PIN, for example).
    pub fn new(code: Option<String>) -> Self {
        let mut r = rand::thread_rng();
        let token: String = (0..16).map(|_| format!("{:x}", r.gen_range(0..16u8))).collect();
        let code = code.filter(|c| !c.trim().is_empty()).unwrap_or_else(|| format!("{:04}", r.gen_range(0..10_000u32)));
        Access { token, code, fails: Mutex::new(HashMap::new()) }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    /// Check a token or code sent by `ip`.
    pub fn check(&self, ip: IpAddr, key: &str) -> Result<(), Denied> {
        self.check_at(ip, key, Instant::now())
    }

    fn check_at(&self, ip: IpAddr, key: &str, now: Instant) -> Result<(), Denied> {
        let mut fails = self.fails.lock().unwrap();
        let entry = fails.entry(ip).or_insert((0, None));
        if let Some(until) = entry.1 {
            if now < until {
                return Err(Denied::Locked((until - now).as_secs().max(1)));
            }
            *entry = (0, None);
        }
        let key = key.trim();
        if !key.is_empty() && (ct_eq(key, &self.token) || ct_eq(key, &self.code)) {
            *entry = (0, None);
            return Ok(());
        }
        entry.0 += 1;
        if entry.0 >= MAX_FAILS {
            entry.1 = Some(now + LOCKOUT);
            return Err(Denied::Locked(LOCKOUT.as_secs()));
        }
        Err(Denied::Wrong)
    }
}

/// Compare without stopping at the first difference.
fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_ranges() {
        for ip in ["127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.20", "169.254.3.4", "::1", "fd00::1", "fe80::1", "::ffff:192.168.0.2"] {
            assert!(is_private(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "1.1.1.1", "2001:4860::8888", "::ffff:8.8.8.8", "100.64.0.1"] {
            assert!(!is_private(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn token_and_code() {
        let a = Access::new(None);
        assert_eq!(a.token().len(), 16);
        assert_eq!(a.code().len(), 4);
        let ip: IpAddr = "192.168.1.5".parse().unwrap();
        assert_eq!(a.check(ip, a.token()), Ok(()));
        assert_eq!(a.check(ip, a.code()), Ok(()));
        assert_eq!(a.check(ip, ""), Err(Denied::Wrong));
        let fixed = Access::new(Some("246810".into()));
        assert_eq!(fixed.code(), "246810");
        assert_eq!(fixed.check(ip, "246810"), Ok(()));
    }

    #[test]
    fn lockout_after_five_wrong() {
        let a = Access::new(Some("1234".into()));
        let ip: IpAddr = "192.168.1.5".parse().unwrap();
        let other: IpAddr = "192.168.1.6".parse().unwrap();
        let t0 = Instant::now();
        for _ in 0..4 {
            assert_eq!(a.check_at(ip, "0000", t0), Err(Denied::Wrong));
        }
        assert_eq!(a.check_at(ip, "0000", t0), Err(Denied::Locked(60)));
        // Even the right code is refused while locked.
        assert!(matches!(a.check_at(ip, "1234", t0 + Duration::from_secs(10)), Err(Denied::Locked(_))));
        // Other addresses are not affected.
        assert_eq!(a.check_at(other, "1234", t0), Ok(()));
        // After the lockout the right code works again.
        assert_eq!(a.check_at(ip, "1234", t0 + LOCKOUT + Duration::from_secs(1)), Ok(()));
    }
}
