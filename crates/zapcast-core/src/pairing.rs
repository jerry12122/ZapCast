//! Unified 4-digit PIN access control (§4.3, §12.13).
//!
//! First connection: the viewer sends a random nonce; the publisher derives a shared key
//! from the PIN the user typed and proves it knows the key. Both sides remember the key,
//! so later connections skip the PIN and every signaling message carries an HMAC.
//! A 4-digit PIN only keeps casual neighbours out; it is not strong cryptography.
use hmac::{Hmac, Mac};
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::BTreeMap;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PinMode {
    /// No pairing (home default).
    #[default]
    Off,
    /// One PIN set in settings, shared with AirPlay (`uxplay -pin`).
    Fixed,
    /// New PIN shown on the standby screen for each connection (meeting rooms).
    Random,
}

pub fn random_pin() -> String {
    format!("{:04}", rand::thread_rng().gen_range(0..10_000))
}

pub fn random_nonce() -> String {
    let b: [u8; 16] = rand::thread_rng().gen();
    hex::encode(b)
}

pub fn is_valid_pin(pin: &str) -> bool {
    pin.len() == 4 && pin.bytes().all(|b| b.is_ascii_digit())
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = HmacSha256::new_from_slice(key).expect("any key length");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().into()
}

/// Shared key derived from the PIN, the viewer's nonce and the publisher's device id.
pub fn derive_key(pin: &str, nonce: &str, publisher_id: &str) -> [u8; 32] {
    hmac(pin.as_bytes(), &[b"zapcast-pair-v1", nonce.as_bytes(), publisher_id.as_bytes()])
}

pub fn proof(key: &[u8; 32], nonce: &str) -> String {
    hex::encode(hmac(key, &[b"proof", nonce.as_bytes()]))
}

pub fn verify_proof(pin: &str, nonce: &str, publisher_id: &str, proof_hex: &str) -> Option<[u8; 32]> {
    let key = derive_key(pin, nonce, publisher_id);
    if constant_eq(proof(&key, nonce).as_bytes(), proof_hex.as_bytes()) {
        Some(key)
    } else {
        None
    }
}

/// MAC over one signaling message, bound to this connection's nonce.
pub fn message_mac(key: &[u8; 32], conn_nonce: &str, body: &[u8]) -> String {
    hex::encode(hmac(key, &[b"msg", conn_nonce.as_bytes(), body]))
}

pub fn verify_message(key: &[u8; 32], conn_nonce: &str, body: &[u8], mac_hex: &str) -> bool {
    constant_eq(message_mac(key, conn_nonce, body).as_bytes(), mac_hex.as_bytes())
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedPeer {
    pub name: String,
    pub key_hex: String,
    pub paired_at_unix: u64,
}

/// Remembered peers, viewable and revocable in settings (§12.13).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustStore {
    pub peers: BTreeMap<String, TrustedPeer>,
}

impl TrustStore {
    pub fn key(&self, device_id: &str) -> Option<[u8; 32]> {
        let p = self.peers.get(device_id)?;
        let v = hex::decode(&p.key_hex).ok()?;
        v.try_into().ok()
    }
    pub fn insert(&mut self, device_id: &str, name: &str, key: &[u8; 32]) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        self.peers.insert(device_id.to_string(), TrustedPeer { name: name.to_string(), key_hex: hex::encode(key), paired_at_unix: now });
    }
    pub fn revoke(&mut self, device_id: &str) -> bool {
        self.peers.remove(device_id).is_some()
    }
    pub fn clear(&mut self) {
        self.peers.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn right_pin_pairs_wrong_pin_fails() {
        let nonce = random_nonce();
        let k = derive_key("1234", &nonce, "pub-1");
        let p = proof(&k, &nonce);
        assert_eq!(verify_proof("1234", &nonce, "pub-1", &p), Some(k));
        assert_eq!(verify_proof("1235", &nonce, "pub-1", &p), None);
        assert_eq!(verify_proof("1234", &nonce, "pub-2", &p), None);
    }

    #[test]
    fn message_mac_detects_tampering() {
        let k = derive_key("0000", "n", "p");
        let m = message_mac(&k, "conn", b"{\"type\":\"stop\"}");
        assert!(verify_message(&k, "conn", b"{\"type\":\"stop\"}", &m));
        assert!(!verify_message(&k, "conn", b"{\"type\":\"start\"}", &m));
        assert!(!verify_message(&k, "other", b"{\"type\":\"stop\"}", &m));
    }

    #[test]
    fn pins_and_trust_store() {
        for _ in 0..100 {
            assert!(is_valid_pin(&random_pin()));
        }
        assert!(!is_valid_pin("12a4"));
        assert!(!is_valid_pin("123"));
        let mut t = TrustStore::default();
        let k = [7u8; 32];
        t.insert("dev", "Laptop", &k);
        assert_eq!(t.key("dev"), Some(k));
        let json = serde_json::to_string(&t).unwrap();
        let back: TrustStore = serde_json::from_str(&json).unwrap();
        assert_eq!(back, t);
        assert!(t.revoke("dev"));
        assert_eq!(t.key("dev"), None);
    }
}
