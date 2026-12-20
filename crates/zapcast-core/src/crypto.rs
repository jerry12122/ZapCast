//! UDP media stream encryption (AEAD with X25519 key exchange).
//!
//! Security design:
//! - **Key exchange**: ephemeral X25519 during TCP signaling
//! - **Key derivation**: HKDF-SHA256 over the DH secret, bound to `session_id`
//!   and, when paired, the PIN pairing key so a passive TCP eavesdropper cannot
//!   recover the media key
//! - **AEAD**: ChaCha20-Poly1305; payload encrypted, 32-byte header as AAD
//! - **Nonce**: `session_id || stream_kind || direction || 0 || packet_seq`
//!   Video, audio and cursor packetizers number independently, so the stream kind is
//!   part of the nonce. Sequence numbers never wrap within a session in practice
//!   (2^32 packets); a new session always draws a new key.
//! - **Replay**: per-stream sliding window rejects duplicate sequence numbers
//!
//! The 16-byte tag is appended to the payload. Encrypted packetizers shrink
//! `MAX_PAYLOAD` by that tag so packets stay inside the same MTU budget.

use chacha20poly1305::{
    aead::{AeadInPlace, KeyInit},
    ChaCha20Poly1305, Nonce, Tag,
};
use hkdf::Hkdf;
use rand::rngs::OsRng;
use sha2::Sha256;
use x25519_dalek::{EphemeralSecret, PublicKey};

use crate::packet::{StreamKind, FLAG_ENCRYPTED, HEADER_LEN};

/// AEAD tag length for ChaCha20-Poly1305.
pub const TAG_LEN: usize = 16;

/// Context string for HKDF, binding the key to this protocol version.
const HKDF_INFO: &[u8] = b"zapcast-media-v1";

/// Sliding replay window size in packets.
pub const REPLAY_WINDOW: u32 = 128;

/// Direction byte in the nonce, so a reflected packet cannot reuse a nonce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Direction {
    /// Publisher → Viewer
    Send = 0,
    /// Viewer → Publisher (reserved)
    Recv = 1,
}

/// Ephemeral X25519 key pair for one session.
pub struct KeyPair {
    secret: EphemeralSecret,
    public: PublicKey,
}

impl KeyPair {
    pub fn generate() -> Self {
        let secret = EphemeralSecret::random_from_rng(OsRng);
        let public = PublicKey::from(&secret);
        KeyPair { secret, public }
    }

    pub fn public_bytes(&self) -> [u8; 32] {
        *self.public.as_bytes()
    }

    /// Diffie-Hellman. Rejects a non-contributory (low-order) peer key.
    pub fn diffie_hellman(self, peer_public: &[u8; 32]) -> Result<[u8; 32], KeyExchangeError> {
        let peer = PublicKey::from(*peer_public);
        let shared = self.secret.diffie_hellman(&peer);
        if !shared.was_contributory() {
            return Err(KeyExchangeError::WeakPeerKey);
        }
        Ok(*shared.as_bytes())
    }
}

/// Encode a 32-byte public key as lowercase hex (64 chars).
pub fn pubkey_to_hex(pk: &[u8; 32]) -> String {
    hex::encode(pk)
}

/// Decode a 64-char hex public key.
pub fn pubkey_from_hex(s: &str) -> Option<[u8; 32]> {
    let v = hex::decode(s.trim()).ok()?;
    v.try_into().ok()
}

/// Per-session encryption/decryption context.
#[derive(Clone)]
pub struct SessionCrypto {
    cipher: ChaCha20Poly1305,
    session_id: u32,
}

impl SessionCrypto {
    /// Derive a session key from the DH shared secret.
    ///
    /// When `pairing_key` is present it is mixed into the HKDF salt so that
    /// only paired peers can decrypt, even if the TCP handshake was observed.
    pub fn derive(dh_secret: &[u8; 32], session_id: u32, pairing_key: Option<&[u8; 32]>) -> Self {
        let mut salt = [0u8; 64];
        salt[..32].copy_from_slice(dh_secret);
        if let Some(pk) = pairing_key {
            salt[32..].copy_from_slice(pk);
        }
        let hk = Hkdf::<Sha256>::new(Some(&salt), HKDF_INFO);
        let mut key = [0u8; 32];
        hk.expand(&session_id.to_be_bytes(), &mut key)
            .expect("32 bytes is valid output length");
        let cipher = ChaCha20Poly1305::new_from_slice(&key).expect("32-byte key");
        SessionCrypto { cipher, session_id }
    }

    /// 12-byte nonce: `[session_id:4][kind:1][direction:1][0:2][packet_seq:4]`.
    fn nonce(&self, kind: StreamKind, dir: Direction, packet_seq: u32) -> Nonce {
        let mut n = [0u8; 12];
        n[0..4].copy_from_slice(&self.session_id.to_be_bytes());
        n[4] = kind as u8;
        n[5] = dir as u8;
        n[8..12].copy_from_slice(&packet_seq.to_be_bytes());
        Nonce::from(n)
    }

    /// Encrypt a full packet in place: header stays clear (AAD), payload becomes
    /// ciphertext || 16-byte tag. Sets `FLAG_ENCRYPTED` on the header first so
    /// the flag is covered by the AAD.
    pub fn encrypt_packet(&self, packet: &mut Vec<u8>) -> Result<(), EncryptError> {
        if packet.len() < HEADER_LEN {
            return Err(EncryptError::Encrypt);
        }
        packet[28] |= FLAG_ENCRYPTED;
        let header: [u8; HEADER_LEN] = packet[..HEADER_LEN].try_into().unwrap();
        let kind = stream_kind(header[3]).ok_or(EncryptError::Encrypt)?;
        let packet_seq = u32::from_be_bytes(header[8..12].try_into().unwrap());
        let nonce = self.nonce(kind, Direction::Send, packet_seq);
        let tag = self
            .cipher
            .encrypt_in_place_detached(&nonce, &header, &mut packet[HEADER_LEN..])
            .map_err(|_| EncryptError::Encrypt)?;
        packet.extend_from_slice(tag.as_slice());
        Ok(())
    }

    /// Decrypt a full packet in place. On success returns the plaintext payload
    /// length (packet length minus header and tag). Authentication covers the
    /// header, so a tampered header, payload, or tag is rejected.
    pub fn decrypt_packet(&self, packet: &mut [u8]) -> Result<usize, DecryptError> {
        if packet.len() < HEADER_LEN + TAG_LEN {
            return Err(DecryptError::TooShort);
        }
        let header: [u8; HEADER_LEN] = packet[..HEADER_LEN].try_into().unwrap();
        let kind = stream_kind(header[3]).ok_or(DecryptError::AuthFailed)?;
        let packet_seq = u32::from_be_bytes(header[8..12].try_into().unwrap());
        let nonce = self.nonce(kind, Direction::Send, packet_seq);
        let tag_at = packet.len() - TAG_LEN;
        let (payload, tag_bytes) = packet[HEADER_LEN..].split_at_mut(tag_at - HEADER_LEN);
        let tag = Tag::from_slice(tag_bytes);
        self.cipher
            .decrypt_in_place_detached(&nonce, &header, payload, tag)
            .map_err(|_| DecryptError::AuthFailed)?;
        Ok(payload.len())
    }

    /// Encrypt a payload `Vec` (header supplied separately). Used by unit tests.
    pub fn encrypt(
        &self,
        header: &[u8; HEADER_LEN],
        packet_seq: u32,
        payload: &mut Vec<u8>,
    ) -> Result<(), EncryptError> {
        let kind = stream_kind(header[3]).unwrap_or(StreamKind::Video);
        let nonce = self.nonce(kind, Direction::Send, packet_seq);
        let tag = self
            .cipher
            .encrypt_in_place_detached(&nonce, header, payload)
            .map_err(|_| EncryptError::Encrypt)?;
        payload.extend_from_slice(tag.as_slice());
        Ok(())
    }

    /// Decrypt a payload `Vec` (header supplied separately). Used by unit tests.
    pub fn decrypt(
        &self,
        header: &[u8; HEADER_LEN],
        packet_seq: u32,
        payload: &mut Vec<u8>,
    ) -> Result<(), DecryptError> {
        if payload.len() < TAG_LEN {
            return Err(DecryptError::TooShort);
        }
        let kind = stream_kind(header[3]).unwrap_or(StreamKind::Video);
        let nonce = self.nonce(kind, Direction::Send, packet_seq);
        let tag_at = payload.len() - TAG_LEN;
        let tag = Tag::clone_from_slice(&payload[tag_at..]);
        payload.truncate(tag_at);
        self.cipher
            .decrypt_in_place_detached(&nonce, header, payload, &tag)
            .map_err(|_| DecryptError::AuthFailed)?;
        let _ = packet_seq;
        Ok(())
    }

    /// In-place decrypt of `ciphertext || tag`. Returns the plaintext prefix.
    pub fn decrypt_in_place<'a>(
        &self,
        header: &[u8; HEADER_LEN],
        packet_seq: u32,
        ciphertext: &'a mut [u8],
    ) -> Result<&'a [u8], DecryptError> {
        if ciphertext.len() < TAG_LEN {
            return Err(DecryptError::TooShort);
        }
        let kind = stream_kind(header[3]).unwrap_or(StreamKind::Video);
        let nonce = self.nonce(kind, Direction::Send, packet_seq);
        let tag_at = ciphertext.len() - TAG_LEN;
        let (data, tag_bytes) = ciphertext.split_at_mut(tag_at);
        let tag = Tag::from_slice(tag_bytes);
        self.cipher
            .decrypt_in_place_detached(&nonce, header, data, tag)
            .map_err(|_| DecryptError::AuthFailed)?;
        Ok(data)
    }
}

fn stream_kind(b: u8) -> Option<StreamKind> {
    match b {
        1 => Some(StreamKind::Video),
        2 => Some(StreamKind::Audio),
        3 => Some(StreamKind::Cursor),
        _ => None,
    }
}

fn seq_newer(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

/// Per-stream sliding window that rejects replayed packet sequence numbers.
#[derive(Debug, Default, Clone)]
pub struct ReplayWindow {
    highest: Option<u32>,
    seen: u128,
}

impl ReplayWindow {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if `seq` is new and should be accepted. A duplicate or a
    /// sequence older than the window is rejected. Call only after AEAD success
    /// so a forged sequence cannot slide the window.
    pub fn accept(&mut self, seq: u32) -> bool {
        match self.highest {
            None => {
                self.highest = Some(seq);
                self.seen = 1;
                true
            }
            Some(hi) if seq_newer(seq, hi) => {
                let shift = seq.wrapping_sub(hi);
                self.seen = if shift >= REPLAY_WINDOW {
                    1
                } else {
                    (self.seen << shift) | 1
                };
                self.highest = Some(seq);
                true
            }
            Some(hi) => {
                let behind = hi.wrapping_sub(seq);
                if behind == 0 || behind >= REPLAY_WINDOW {
                    return false;
                }
                let bit = 1u128 << behind;
                if self.seen & bit != 0 {
                    return false;
                }
                self.seen |= bit;
                true
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyExchangeError {
    #[error("peer public key is not contributory")]
    WeakPeerKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EncryptError {
    #[error("encryption failed")]
    Encrypt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DecryptError {
    #[error("ciphertext too short")]
    TooShort,
    #[error("authentication failed (tampered or wrong key)")]
    AuthFailed,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::Header;

    fn dummy_header(kind: StreamKind, seq: u32) -> [u8; 32] {
        let h = Header {
            kind,
            session_id: 1,
            packet_seq: seq,
            frame_id: 0,
            pts_us: 0,
            frag_idx: 0,
            frag_count: 1,
            flags: 0,
        };
        let mut b = Vec::new();
        h.write(&mut b);
        b.try_into().unwrap()
    }

    fn pair_crypto(session_id: u32, pairing: Option<&[u8; 32]>) -> (SessionCrypto, SessionCrypto) {
        let alice = KeyPair::generate();
        let bob = KeyPair::generate();
        let alice_pub = alice.public_bytes();
        let bob_pub = bob.public_bytes();
        let a = alice.diffie_hellman(&bob_pub).unwrap();
        let b = bob.diffie_hellman(&alice_pub).unwrap();
        assert_eq!(a, b);
        (
            SessionCrypto::derive(&a, session_id, pairing),
            SessionCrypto::derive(&b, session_id, pairing),
        )
    }

    #[test]
    fn key_exchange_and_encrypt_decrypt_roundtrip() {
        let (alice, bob) = pair_crypto(12345, None);
        let packet_seq = 42u32;
        let header = dummy_header(StreamKind::Video, packet_seq);
        let plaintext = b"hello world, this is a test payload!".to_vec();
        let mut encrypted = plaintext.clone();
        alice.encrypt(&header, packet_seq, &mut encrypted).unwrap();
        assert_ne!(encrypted, plaintext);
        assert_eq!(encrypted.len(), plaintext.len() + TAG_LEN);
        let mut decrypted = encrypted.clone();
        bob.decrypt(&header, packet_seq, &mut decrypted).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn pairing_key_binds_derivation() {
        let alice = KeyPair::generate();
        let bob = KeyPair::generate();
        let shared = alice.diffie_hellman(&bob.public_bytes()).unwrap();
        let pairing_key = [7u8; 32];
        let with_key = SessionCrypto::derive(&shared, 1, Some(&pairing_key));
        let without_key = SessionCrypto::derive(&shared, 1, None);
        let header = dummy_header(StreamKind::Video, 0);
        let mut data = b"secret".to_vec();
        with_key.encrypt(&header, 0, &mut data).unwrap();
        let mut attempt = data.clone();
        assert!(without_key.decrypt(&header, 0, &mut attempt).is_err());
    }

    fn test_crypto(session_id: u32) -> SessionCrypto {
        let kp = KeyPair::generate();
        let pub_bytes = kp.public_bytes();
        let shared = kp.diffie_hellman(&pub_bytes).unwrap();
        SessionCrypto::derive(&shared, session_id, None)
    }

    #[test]
    fn tampered_header_fails() {
        let crypto = test_crypto(1);
        let header = dummy_header(StreamKind::Video, 5);
        let mut data = b"payload".to_vec();
        crypto.encrypt(&header, 5, &mut data).unwrap();
        let mut bad_header = header;
        bad_header[0] ^= 1;
        let mut attempt = data.clone();
        assert!(crypto.decrypt(&bad_header, 5, &mut attempt).is_err());
    }

    #[test]
    fn tampered_payload_fails() {
        let crypto = test_crypto(1);
        let header = dummy_header(StreamKind::Video, 0);
        let mut data = b"payload".to_vec();
        crypto.encrypt(&header, 0, &mut data).unwrap();
        data[0] ^= 1;
        assert!(crypto.decrypt(&header, 0, &mut data).is_err());
    }

    #[test]
    fn wrong_key_fails() {
        let a = test_crypto(1);
        let b = test_crypto(1);
        let header = dummy_header(StreamKind::Video, 0);
        let mut data = b"payload".to_vec();
        a.encrypt(&header, 0, &mut data).unwrap();
        assert!(b.decrypt(&header, 0, &mut data).is_err());
    }

    #[test]
    fn wrong_session_id_fails() {
        let kp = KeyPair::generate();
        let pub_bytes = kp.public_bytes();
        let shared = kp.diffie_hellman(&pub_bytes).unwrap();
        let crypto1 = SessionCrypto::derive(&shared, 1, None);
        let crypto2 = SessionCrypto::derive(&shared, 2, None);
        let header = dummy_header(StreamKind::Video, 0);
        let mut data = b"test".to_vec();
        crypto1.encrypt(&header, 0, &mut data).unwrap();
        assert!(crypto2.decrypt(&header, 0, &mut data).is_err());
    }

    #[test]
    fn decrypt_in_place_works() {
        let crypto = test_crypto(99);
        let header = dummy_header(StreamKind::Video, 7);
        let plaintext = b"in-place decryption test".to_vec();
        let mut buf = plaintext.clone();
        crypto.encrypt(&header, 7, &mut buf).unwrap();
        let decrypted = crypto.decrypt_in_place(&header, 7, &mut buf).unwrap();
        assert_eq!(decrypted, plaintext.as_slice());
    }

    #[test]
    fn empty_payload_roundtrip() {
        let crypto = test_crypto(1);
        let header = dummy_header(StreamKind::Audio, 0);
        let mut data = vec![];
        crypto.encrypt(&header, 0, &mut data).unwrap();
        assert_eq!(data.len(), TAG_LEN);
        let mut dec = data.clone();
        crypto.decrypt(&header, 0, &mut dec).unwrap();
        assert!(dec.is_empty());
    }

    #[test]
    fn nonce_uniqueness_across_seq_direction_and_kind() {
        let crypto = test_crypto(1);
        let n1 = crypto.nonce(StreamKind::Video, Direction::Send, 0);
        let n2 = crypto.nonce(StreamKind::Video, Direction::Send, 1);
        let n3 = crypto.nonce(StreamKind::Video, Direction::Recv, 0);
        let n4 = crypto.nonce(StreamKind::Audio, Direction::Send, 0);
        let n5 = crypto.nonce(StreamKind::Cursor, Direction::Send, 0);
        assert_ne!(n1, n2);
        assert_ne!(n1, n3);
        assert_ne!(n1, n4, "video and audio seq 0 must not share a nonce");
        assert_ne!(n1, n5, "video and cursor seq 0 must not share a nonce");
        assert_ne!(n4, n5, "audio and cursor seq 0 must not share a nonce");
    }

    #[test]
    fn encrypt_cursor_packet_roundtrip() {
        let crypto = test_crypto(4);
        let header = Header {
            kind: StreamKind::Cursor,
            session_id: 4,
            packet_seq: 1,
            frame_id: 1,
            pts_us: 50,
            frag_idx: 0,
            frag_count: 1,
            flags: 0,
        };
        let mut pkt = Vec::new();
        header.write(&mut pkt);
        pkt.extend_from_slice(b"cursor-bytes");
        crypto.encrypt_packet(&mut pkt).unwrap();
        let plain_len = crypto.decrypt_packet(&mut pkt).unwrap();
        assert_eq!(&pkt[HEADER_LEN..HEADER_LEN + plain_len], b"cursor-bytes");
    }

    #[test]
    fn encrypt_packet_roundtrip_and_sets_flag() {
        let crypto = test_crypto(3);
        let header = Header {
            kind: StreamKind::Video,
            session_id: 3,
            packet_seq: 9,
            frame_id: 1,
            pts_us: 100,
            frag_idx: 0,
            frag_count: 1,
            flags: 0,
        };
        let mut pkt = Vec::new();
        header.write(&mut pkt);
        pkt.extend_from_slice(b"frame-bytes");
        crypto.encrypt_packet(&mut pkt).unwrap();
        assert_eq!(pkt[28] & FLAG_ENCRYPTED, FLAG_ENCRYPTED);
        let plain_len = crypto.decrypt_packet(&mut pkt).unwrap();
        assert_eq!(&pkt[HEADER_LEN..HEADER_LEN + plain_len], b"frame-bytes");
        pkt[10] ^= 1;
        assert!(crypto.decrypt_packet(&mut pkt).is_err());
    }

    #[test]
    fn replay_window_rejects_duplicates_and_too_old() {
        let mut w = ReplayWindow::new();
        assert!(w.accept(0));
        assert!(!w.accept(0), "duplicate");
        assert!(w.accept(2));
        assert!(w.accept(1), "out of order inside the window");
        assert!(!w.accept(1), "replay of out-of-order packet");
        assert!(w.accept(200));
        assert!(!w.accept(2), "slid out of the window");
        assert!(!w.accept(200));
    }

    #[test]
    fn pubkey_hex_roundtrip() {
        let kp = KeyPair::generate();
        let hex = pubkey_to_hex(&kp.public_bytes());
        assert_eq!(hex.len(), 64);
        assert_eq!(pubkey_from_hex(&hex), Some(kp.public_bytes()));
        assert_eq!(pubkey_from_hex("zz"), None);
        assert_eq!(pubkey_from_hex("aa"), None);
    }

    #[test]
    fn all_zero_peer_key_is_rejected() {
        let kp = KeyPair::generate();
        assert_eq!(
            kp.diffie_hellman(&[0u8; 32]),
            Err(KeyExchangeError::WeakPeerKey)
        );
    }
}
