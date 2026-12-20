//! Signed update manifests (`update/stable.json`, `update/prerelease.json`).
//!
//! The app fetches a static JSON file from `raw.githubusercontent.com`, checks
//! the minisign signature with one of two built-in public keys, then compares
//! the three-part version. Download URLs must be HTTPS on the GitHub allowlist.
//! A later step hashes the installer and compares it with the manifest SHA-256.
//!
//! Until the GitHub repo is public, a missing manifest (HTTP 404) and a machine
//! that is offline are silent skips: the check failed, and the UI shows nothing.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use minisign_verify::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::installer_version::installer_version;
use crate::proto::PROTO_MAJOR;

/// GitHub owner/repo used in built-in manifest and release URLs.
pub const UPDATE_REPO: &str = "jerry12122/ZapCast";

/// Hosts the manifest, notes, and installer URLs may use. HTTPS only.
pub const ALLOWED_HTTPS_HOSTS: &[&str] = &[
    "raw.githubusercontent.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Primary minisign public key (base64 payload of `minisign.pub`).
///
/// Tests inject their own keys through [`verify_minisign`]. Replace this
/// constant when the release signing key is generated; the secret key never
/// belongs in the app.
pub const PRIMARY_PUBLIC_KEY: &str = "RWTnX+jlOjW0XoNrSyWyU37yTcYwvEYHtfidvNdmo/s+CqQ9/vYShfZK";

/// Backup minisign public key, used if the primary key is rotated or lost.
pub const BACKUP_PUBLIC_KEY: &str = "RWQlEsqaTz3PXqmhpgC5mWF6qUfEAHnDt7NSES2U1s+bDUYwdrx1NoTS";

/// Built-in verification keys: primary first, then the rotation/backup key.
pub const BUILTIN_PUBLIC_KEYS: &[&str] = &[PRIMARY_PUBLIC_KEY, BACKUP_PUBLIC_KEY];

/// Asset id of the Windows per-user MSI (the file auto-update installs).
pub const ASSET_WINDOWS_X64_MSI: &str = "windows-x64-msi";
/// Asset id of the Linux x64 tarball.
pub const ASSET_LINUX_X64_TAR: &str = "linux-x64-tar";
/// Asset id of the macOS arm64 tarball.
pub const ASSET_MACOS_ARM64: &str = "macos-arm64";

/// Update channel. Pre-1.0 GitHub releases are pre-releases, so the test
/// channel reads `prerelease.json`; stable reads `stable.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    Prerelease,
}

impl Channel {
    /// File name of this channel's manifest (`stable.json` / `prerelease.json`).
    pub fn manifest_filename(self) -> &'static str {
        match self {
            Channel::Stable => "stable.json",
            Channel::Prerelease => "prerelease.json",
        }
    }

    /// File name of the detached minisign signature next to the manifest.
    pub fn signature_filename(self) -> &'static str {
        match self {
            Channel::Stable => "stable.json.minisig",
            Channel::Prerelease => "prerelease.json.minisig",
        }
    }

    /// HTTPS URL of the manifest on the repo's `main` branch.
    pub fn manifest_url(self) -> String {
        format!(
            "https://raw.githubusercontent.com/{UPDATE_REPO}/main/update/{}",
            self.manifest_filename()
        )
    }

    /// HTTPS URL of the detached signature on the repo's `main` branch.
    pub fn signature_url(self) -> String {
        format!(
            "https://raw.githubusercontent.com/{UPDATE_REPO}/main/update/{}",
            self.signature_filename()
        )
    }
}

/// One downloadable artifact in the manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub url: String,
    pub sha256: String,
    /// Byte length. Present for the Windows MSI; optional for other assets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Oldest OS this artifact supports, e.g. `10.0` for Windows 10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_os: Option<String>,
    /// Installer kind, e.g. `msi` for the Windows package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installer: Option<String>,
}

/// Contents of `update/{stable,prerelease}.json`. Field order matches the
/// generator so a round-trip stays readable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    pub published: String,
    pub notes_url: String,
    pub min_proto: u32,
    pub assets: BTreeMap<String, Asset>,
}

/// Why an update check or download was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UpdateError {
    /// Manifest or release asset is missing. Private repos return 404 without a token.
    #[error("update manifest was not found")]
    NotFound,
    /// No usable network path (DNS, unreachable, connection refused).
    #[error("network is unavailable")]
    NetworkUnavailable,
    /// The machine reports no network.
    #[error("offline")]
    Offline,
    #[error("minisign signature is missing or invalid")]
    InvalidSignature,
    #[error("URL is not HTTPS on the GitHub allowlist: {0}")]
    DisallowedUrl(String),
    #[error("SHA-256 does not match the manifest")]
    ChecksumMismatch,
    #[error("invalid update manifest: {0}")]
    InvalidManifest(String),
    #[error("invalid version: {0}")]
    InvalidVersion(String),
    #[error("HTTP {0}")]
    HttpStatus(u16),
    #[error("{0}")]
    Other(String),
}

impl UpdateError {
    /// Private-repo 404, offline, and network-unavailable checks stay quiet.
    pub fn silent_skip(&self) -> bool {
        matches!(
            self,
            UpdateError::NotFound | UpdateError::NetworkUnavailable | UpdateError::Offline
        )
    }
}

/// Map an HTTP status from the manifest or asset fetch onto [`UpdateError`].
/// Success (`2xx`) is `Ok(())`. `401`/`403`/`404` are treated as not found so a
/// still-private repo does not surface an error.
pub fn classify_http_status(status: u16) -> Result<(), UpdateError> {
    match status {
        200..=299 => Ok(()),
        401 | 403 | 404 => Err(UpdateError::NotFound),
        other => Err(UpdateError::HttpStatus(other)),
    }
}

/// Map a fetch I/O error onto a silent-skip or hard failure.
pub fn classify_io_error(err: &io::Error) -> UpdateError {
    match err.kind() {
        io::ErrorKind::NetworkDown => UpdateError::Offline,
        io::ErrorKind::NetworkUnreachable
        | io::ErrorKind::HostUnreachable
        | io::ErrorKind::ConnectionRefused
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::TimedOut
        | io::ErrorKind::AddrNotAvailable
        | io::ErrorKind::NotConnected => UpdateError::NetworkUnavailable,
        io::ErrorKind::NotFound => UpdateError::NotFound,
        _ => classify_io_message(&err.to_string()),
    }
}

fn classify_io_message(message: &str) -> UpdateError {
    let m = message.to_ascii_lowercase();
    if m.contains("network is unreachable")
        || m.contains("network unreachable")
        || m.contains("no route to host")
        || m.contains("offline")
    {
        return UpdateError::Offline;
    }
    if m.contains("failed to lookup")
        || m.contains("name or service not known")
        || m.contains("nodename nor servname")
        || m.contains("temporary failure in name resolution")
        || m.contains("dns")
        || m.contains("timed out")
        || m.contains("connection refused")
        || m.contains("connection reset")
    {
        return UpdateError::NetworkUnavailable;
    }
    if m.contains("404") || m.contains("not found") {
        return UpdateError::NotFound;
    }
    UpdateError::Other(message.to_string())
}

/// Parse a minisign public key from a base64 payload or a full `.pub` file.
pub fn parse_public_key(key: &str) -> Result<PublicKey, UpdateError> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return Err(UpdateError::InvalidSignature);
    }
    if trimmed.contains('\n') {
        PublicKey::decode(trimmed).map_err(|_| UpdateError::InvalidSignature)
    } else {
        PublicKey::from_base64(trimmed).map_err(|_| UpdateError::InvalidSignature)
    }
}

/// Verify `signature_text` (a `.minisig` file) over `message` with any of `keys`.
///
/// Pre-hashed minisign signatures only (`allow_legacy = false`). A match on the
/// primary or the backup key succeeds; anything else is [`UpdateError::InvalidSignature`].
pub fn verify_minisign(
    message: &[u8],
    signature_text: &str,
    keys: &[&str],
) -> Result<(), UpdateError> {
    let signature = Signature::decode(signature_text).map_err(|_| UpdateError::InvalidSignature)?;
    let mut parsed_any = false;
    for key in keys {
        let Ok(public) = parse_public_key(key) else {
            continue;
        };
        parsed_any = true;
        if public.verify(message, &signature, false).is_ok() {
            return Ok(());
        }
    }
    if !parsed_any {
        return Err(UpdateError::InvalidSignature);
    }
    Err(UpdateError::InvalidSignature)
}

/// Verify with the two built-in production keys.
pub fn verify_minisign_builtin(message: &[u8], signature_text: &str) -> Result<(), UpdateError> {
    verify_minisign(message, signature_text, BUILTIN_PUBLIC_KEYS)
}

/// True when `url` is HTTPS and the host is exactly one of [`ALLOWED_HTTPS_HOSTS`].
pub fn url_is_allowed(url: &str) -> bool {
    https_host(url)
        .map(|host| {
            ALLOWED_HTTPS_HOSTS
                .iter()
                .any(|allowed| host.eq_ignore_ascii_case(allowed))
        })
        .unwrap_or(false)
}

/// Reject `url` unless it is HTTPS on the allowlist.
pub fn check_url(url: &str) -> Result<(), UpdateError> {
    if url_is_allowed(url) {
        Ok(())
    } else {
        Err(UpdateError::DisallowedUrl(url.to_string()))
    }
}

/// Host of an `https://` URL, or `None` if the URL is not a strict HTTPS URL.
fn https_host(url: &str) -> Option<String> {
    if url
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return None;
    }
    let rest = url.strip_prefix("https://")?;
    if rest.is_empty() || rest.starts_with('/') {
        return None;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return None;
    }
    // Bracketed IPv6 is never on the allowlist.
    if authority.starts_with('[') {
        return None;
    }
    let host = if let Some((h, port)) = authority.rsplit_once(':') {
        if h.is_empty() || h.contains(':') {
            return None;
        }
        if port != "443" {
            return None;
        }
        h
    } else {
        authority
    };
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

/// `(major, minor, patch)` for a plain three-part version. Pre-release tags fail.
pub fn parse_version(version: &str) -> Result<(u16, u16, u16), UpdateError> {
    installer_version(version).map_err(UpdateError::InvalidVersion)
}

/// Compare two three-part versions. `Ordering::Greater` means `left` is newer.
pub fn compare_versions(left: &str, right: &str) -> Result<std::cmp::Ordering, UpdateError> {
    Ok(parse_version(left)?.cmp(&parse_version(right)?))
}

/// True when `candidate` is a strictly newer three-part version than `current`.
/// Channel (stable vs pre-release) is not part of the version string.
pub fn is_newer_version(candidate: &str, current: &str) -> Result<bool, UpdateError> {
    Ok(compare_versions(candidate, current)? == std::cmp::Ordering::Greater)
}

fn sha256_hex_of(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn normalize_sha256(expected: &str) -> Result<String, UpdateError> {
    let hex = expected.trim().to_ascii_lowercase();
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(UpdateError::InvalidManifest(format!(
            "SHA-256 must be 64 hex digits, got {expected:?}"
        )));
    }
    Ok(hex)
}

/// SHA-256 of `bytes` as lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    sha256_hex_of(bytes)
}

/// True when `bytes` hashes to `expected` (hex, case-insensitive).
pub fn sha256_matches(bytes: &[u8], expected: &str) -> Result<bool, UpdateError> {
    let want = normalize_sha256(expected)?;
    Ok(sha256_hex_of(bytes) == want)
}

/// Fail unless `bytes` hashes to `expected`.
pub fn verify_sha256(bytes: &[u8], expected: &str) -> Result<(), UpdateError> {
    if sha256_matches(bytes, expected)? {
        Ok(())
    } else {
        Err(UpdateError::ChecksumMismatch)
    }
}

/// SHA-256 of a file as lowercase hex.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Fail unless the file at `path` hashes to `expected`.
pub fn verify_sha256_file(path: &Path, expected: &str) -> Result<(), UpdateError> {
    let got = sha256_file(path).map_err(|e| UpdateError::Other(e.to_string()))?;
    let want = normalize_sha256(expected)?;
    if got == want {
        Ok(())
    } else {
        Err(UpdateError::ChecksumMismatch)
    }
}

fn looks_like_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..].iter().all(u8::is_ascii_digit)
}

/// Parse JSON and check versions, dates, hashes, and every URL.
pub fn parse_manifest(json: &str) -> Result<Manifest, UpdateError> {
    let manifest: Manifest =
        serde_json::from_str(json).map_err(|e| UpdateError::InvalidManifest(e.to_string()))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

/// Check a parsed manifest: version, notes URL, asset URLs, SHA-256 hex.
pub fn validate_manifest(manifest: &Manifest) -> Result<(), UpdateError> {
    parse_version(&manifest.version)?;
    if !looks_like_date(&manifest.published) {
        return Err(UpdateError::InvalidManifest(format!(
            "published must be YYYY-MM-DD, got {:?}",
            manifest.published
        )));
    }
    check_url(&manifest.notes_url)?;
    if manifest.min_proto == 0 {
        return Err(UpdateError::InvalidManifest(
            "min_proto must be at least 1".into(),
        ));
    }
    if manifest.assets.is_empty() {
        return Err(UpdateError::InvalidManifest(
            "assets must not be empty".into(),
        ));
    }
    for (id, asset) in &manifest.assets {
        if id.is_empty() {
            return Err(UpdateError::InvalidManifest("empty asset id".into()));
        }
        check_url(&asset.url)?;
        normalize_sha256(&asset.sha256)?;
        if let Some(min_os) = &asset.min_os {
            if min_os.is_empty() {
                return Err(UpdateError::InvalidManifest(format!(
                    "asset {id} has an empty min_os"
                )));
            }
        }
        if let Some(installer) = &asset.installer {
            if installer.is_empty() {
                return Err(UpdateError::InvalidManifest(format!(
                    "asset {id} has an empty installer"
                )));
            }
        }
    }
    Ok(())
}

/// Serialize a manifest as pretty JSON with a trailing newline (generator format).
pub fn manifest_to_json(manifest: &Manifest) -> Result<String, UpdateError> {
    let mut json = serde_json::to_string_pretty(manifest)
        .map_err(|e| UpdateError::InvalidManifest(e.to_string()))?;
    json.push('\n');
    Ok(json)
}

/// Verify the signature, then parse and validate the manifest.
pub fn load_verified_manifest(
    json: &[u8],
    signature_text: &str,
    keys: &[&str],
) -> Result<Manifest, UpdateError> {
    verify_minisign(json, signature_text, keys)?;
    let text = std::str::from_utf8(json)
        .map_err(|_| UpdateError::InvalidManifest("manifest is not UTF-8".into()))?;
    parse_manifest(text)
}

/// True when this build's protocol is older than the manifest's `min_proto`.
pub fn protocol_too_old(manifest: &Manifest) -> bool {
    u32::from(PROTO_MAJOR) < manifest.min_proto
}

/// Pick the asset for the OS this build is running on.
pub fn asset_for_current_platform(manifest: &Manifest) -> Option<&Asset> {
    let key = if cfg!(windows) {
        ASSET_WINDOWS_X64_MSI
    } else if cfg!(target_os = "macos") {
        ASSET_MACOS_ARM64
    } else {
        ASSET_LINUX_X64_TAR
    };
    manifest.assets.get(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const TEST_KEY_1: &str = "RWQO7SjhXstkJ4oVpQJw9EXLJFv319dtTvhUPsiuwaHQPkZMVbSnMQ7B";
    const TEST_KEY_2: &str = "RWR+mj37xg9WY0F/gyamOnMQqoDOZohT5hcW2ndlMhwpREtxSWci42hK";

    const TEST_MANIFEST: &str = "{\n  \"version\": \"0.2.1\",\n  \"published\": \"2026-12-20\",\n  \"notes_url\": \"https://github.com/jerry12122/ZapCast/releases/tag/v0.2.1\",\n  \"min_proto\": 1,\n  \"assets\": {\n    \"windows-x64-msi\": {\n      \"url\": \"https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/ZapCast-0.2.1-windows-x64.msi\",\n      \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n      \"size\": 7340032\n    },\n    \"linux-x64-tar\": {\n      \"url\": \"https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/ZapCast-0.2.1-linux-x64.tar.gz\",\n      \"sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\n    },\n    \"macos-arm64\": {\n      \"url\": \"https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/ZapCast-0.2.1-macos-arm64.tar.gz\",\n      \"sha256\": \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"\n    }\n  }\n}\n";

    const TEST_SIG_1: &str = "untrusted comment: signature from ZapCast test minisign key\nRUQO7SjhXstkJ4VNfUy9vNzf2FDt+IxjhufrzBYvAQWqCPE7qqWOX4y2PACwAsJ+nY0tLwXKgAtfu7bkmHe05xUGyu/C77SJiwc=\ntrusted comment: timestamp:1734700000\tfile:stable.json\tprehashed\ndxnfVj3dtRWT/svVhoxDqLm+haJwC1oqei8lEjnSq3bjgnT4Yf1hG5t7uQzspQ6CPGxM2ocd7Y5xj5JE+bH8Dg==\n";

    const TEST_SIG_2: &str = "untrusted comment: signature from ZapCast test minisign key\nRUR+mj37xg9WY6VPgsUVUGlyohcPZGwyyNPdQ7SEx5ykBepstGd/ya1uvt1i4PzAT1KOFaEbNkEhMSOKWgvZOGqjPp8xXXoQ/gg=\ntrusted comment: timestamp:1734700000\tfile:stable.json\tprehashed\nycQqjO/r/snb56SkGq6Z2I33zF13s3AZCP1wJ9FhGFRGX41RLLWvNmb1BrSbtBGYUoR4upXiT1hyruyujxQ3Aw==\n";

    #[test]
    fn builtin_public_keys_decode() {
        parse_public_key(PRIMARY_PUBLIC_KEY).unwrap();
        parse_public_key(BACKUP_PUBLIC_KEY).unwrap();
        assert_eq!(BUILTIN_PUBLIC_KEYS.len(), 2);
        parse_public_key(TEST_KEY_1).unwrap();
        parse_public_key(TEST_KEY_2).unwrap();
    }

    #[test]
    fn valid_signature_with_key_1() {
        verify_minisign(TEST_MANIFEST.as_bytes(), TEST_SIG_1, &[TEST_KEY_1]).unwrap();
        load_verified_manifest(TEST_MANIFEST.as_bytes(), TEST_SIG_1, &[TEST_KEY_1]).unwrap();
    }

    #[test]
    fn valid_signature_with_key_2() {
        verify_minisign(TEST_MANIFEST.as_bytes(), TEST_SIG_2, &[TEST_KEY_2]).unwrap();
        // Either built-in slot may match: try key 2 after a dummy first key.
        verify_minisign(
            TEST_MANIFEST.as_bytes(),
            TEST_SIG_2,
            &[TEST_KEY_1, TEST_KEY_2],
        )
        .unwrap();
        load_verified_manifest(TEST_MANIFEST.as_bytes(), TEST_SIG_2, &[TEST_KEY_2]).unwrap();
    }

    #[test]
    fn signature_from_the_other_key_is_rejected() {
        assert_eq!(
            verify_minisign(TEST_MANIFEST.as_bytes(), TEST_SIG_1, &[TEST_KEY_2]).unwrap_err(),
            UpdateError::InvalidSignature
        );
        assert_eq!(
            verify_minisign(TEST_MANIFEST.as_bytes(), TEST_SIG_2, &[TEST_KEY_1]).unwrap_err(),
            UpdateError::InvalidSignature
        );
    }

    #[test]
    fn tampered_manifest_is_rejected() {
        let mut tampered = TEST_MANIFEST.as_bytes().to_vec();
        tampered[10] ^= 0x01;
        assert_eq!(
            verify_minisign(&tampered, TEST_SIG_1, &[TEST_KEY_1]).unwrap_err(),
            UpdateError::InvalidSignature
        );
    }

    #[test]
    fn tampered_signature_is_rejected() {
        let tampered = TEST_SIG_1.replacen('R', "S", 1);
        assert_eq!(
            verify_minisign(TEST_MANIFEST.as_bytes(), &tampered, &[TEST_KEY_1]).unwrap_err(),
            UpdateError::InvalidSignature
        );
        assert_eq!(
            verify_minisign(TEST_MANIFEST.as_bytes(), "not a signature", &[TEST_KEY_1])
                .unwrap_err(),
            UpdateError::InvalidSignature
        );
    }

    #[test]
    fn production_keys_do_not_accept_test_signatures() {
        assert_eq!(
            verify_minisign_builtin(TEST_MANIFEST.as_bytes(), TEST_SIG_1).unwrap_err(),
            UpdateError::InvalidSignature
        );
    }

    #[test]
    fn allowlisted_https_urls_are_accepted() {
        for url in [
            "https://raw.githubusercontent.com/jerry12122/ZapCast/main/update/stable.json",
            "https://github.com/jerry12122/ZapCast/releases/tag/v0.2.1",
            "https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/ZapCast-0.2.1-windows-x64.msi",
            "https://objects.githubusercontent.com/github-production-release-asset/foo",
            "https://release-assets.githubusercontent.com/github-production-release-asset/foo",
            "https://GitHub.com/jerry12122/ZapCast/releases/tag/v0.2.1",
            "https://github.com:443/jerry12122/ZapCast/releases/tag/v0.2.1",
        ] {
            check_url(url).unwrap_or_else(|e| panic!("{url}: {e}"));
        }
    }

    #[test]
    fn disallowed_urls_are_rejected() {
        for url in [
            "http://github.com/jerry12122/ZapCast/releases/tag/v0.2.1",
            "https://evil.example/ZapCast.msi",
            "https://github.com.evil.example/releases/download/v0.2.1/x.msi",
            "https://evil.github.com/releases/download/v0.2.1/x.msi",
            "https://githubusercontent.com/foo",
            "https://raw.githubusercontent.com.attacker.test/update/stable.json",
            "https://github.com@evil.example/releases",
            "https://user:pass@github.com/jerry12122/ZapCast",
            "https://github.com:444/jerry12122/ZapCast",
            "ftp://github.com/jerry12122/ZapCast",
            "https://127.0.0.1/update/stable.json",
            "https://github.com./releases",
            "",
            "not a url",
        ] {
            assert!(
                matches!(check_url(url), Err(UpdateError::DisallowedUrl(_))),
                "{url} should be rejected"
            );
        }
    }

    #[test]
    fn sha256_match_and_mismatch() {
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(sha256_hex(b""), empty);
        verify_sha256(b"", empty).unwrap();
        verify_sha256(b"", &empty.to_ascii_uppercase()).unwrap();
        assert_eq!(
            verify_sha256(b"zapcast", empty).unwrap_err(),
            UpdateError::ChecksumMismatch
        );
        assert!(sha256_matches(b"", "not-a-hash").is_err());

        let dir = std::env::temp_dir().join(format!("zapcast-update-sha-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("blob.bin");
        {
            let mut f = File::create(&path).unwrap();
            f.write_all(b"zapcast-update").unwrap();
        }
        let digest = sha256_hex(b"zapcast-update");
        verify_sha256_file(&path, &digest).unwrap();
        assert_eq!(
            verify_sha256_file(&path, empty).unwrap_err(),
            UpdateError::ChecksumMismatch
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn semver_compares_three_numeric_parts() {
        assert!(is_newer_version("0.2.1", "0.2.0").unwrap());
        assert!(is_newer_version("0.3.0", "0.2.9").unwrap());
        assert!(is_newer_version("1.0.0", "0.9.9").unwrap());
        assert!(is_newer_version("0.2.10", "0.2.9").unwrap());
        assert!(!is_newer_version("0.2.0", "0.2.0").unwrap());
        assert!(!is_newer_version("0.2.0", "0.2.1").unwrap());
        assert_eq!(
            compare_versions("0.2.0", "0.2.0").unwrap(),
            std::cmp::Ordering::Equal
        );
        // Pre-1.0 builds already on disk: 0.1.0 (alpha MSI) and 0.1.102 (CI).
        assert!(is_newer_version("0.2.0", "0.1.0").unwrap());
        assert!(is_newer_version("0.2.0", "0.1.102").unwrap());
        for bad in ["0.2", "0.2.0-alpha.1", "v0.2.1", "01.2.0", ""] {
            assert!(parse_version(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn channels_point_at_their_own_manifest() {
        assert_eq!(Channel::Stable.manifest_filename(), "stable.json");
        assert_eq!(Channel::Prerelease.manifest_filename(), "prerelease.json");
        assert!(Channel::Stable
            .manifest_url()
            .ends_with("/update/stable.json"));
        assert!(Channel::Prerelease
            .manifest_url()
            .ends_with("/update/prerelease.json"));
        check_url(&Channel::Stable.manifest_url()).unwrap();
        check_url(&Channel::Prerelease.signature_url()).unwrap();
        // Channel is not encoded in the version: 0.2.1 on either channel is the same triple.
        assert!(!is_newer_version("0.2.1", "0.2.1").unwrap());
    }

    #[test]
    fn manifest_round_trip() {
        let parsed = parse_manifest(TEST_MANIFEST).unwrap();
        assert_eq!(parsed.version, "0.2.1");
        assert_eq!(parsed.min_proto, 1);
        assert_eq!(parsed.assets[ASSET_WINDOWS_X64_MSI].size, Some(7_340_032));
        let json = manifest_to_json(&parsed).unwrap();
        let again = parse_manifest(&json).unwrap();
        assert_eq!(parsed, again);
        // Optional installer / min_os fields survive a round-trip.
        let mut with_os = parsed.clone();
        with_os
            .assets
            .get_mut(ASSET_WINDOWS_X64_MSI)
            .unwrap()
            .min_os = Some("10.0".into());
        with_os
            .assets
            .get_mut(ASSET_WINDOWS_X64_MSI)
            .unwrap()
            .installer = Some("msi".into());
        let json = manifest_to_json(&with_os).unwrap();
        assert_eq!(parse_manifest(&json).unwrap(), with_os);
    }

    #[test]
    fn manifest_with_disallowed_url_is_rejected() {
        let bad = TEST_MANIFEST.replace(
            "https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/ZapCast-0.2.1-windows-x64.msi",
            "https://evil.example/ZapCast-0.2.1-windows-x64.msi",
        );
        assert!(matches!(
            parse_manifest(&bad),
            Err(UpdateError::DisallowedUrl(_))
        ));
        let http = TEST_MANIFEST.replace("https://github.com", "http://github.com");
        assert!(matches!(
            parse_manifest(&http),
            Err(UpdateError::DisallowedUrl(_))
        ));
    }

    #[test]
    fn silent_skip_for_private_repo_and_offline() {
        assert!(classify_http_status(200).is_ok());
        for status in [401, 403, 404] {
            let err = classify_http_status(status).unwrap_err();
            assert_eq!(err, UpdateError::NotFound);
            assert!(err.silent_skip(), "{status}");
        }
        assert!(!classify_http_status(500).unwrap_err().silent_skip());

        let offline = classify_io_error(&io::Error::from(io::ErrorKind::NetworkDown));
        assert_eq!(offline, UpdateError::Offline);
        assert!(offline.silent_skip());

        for kind in [
            io::ErrorKind::NetworkUnreachable,
            io::ErrorKind::HostUnreachable,
            io::ErrorKind::ConnectionRefused,
            io::ErrorKind::TimedOut,
        ] {
            let err = classify_io_error(&io::Error::from(kind));
            assert_eq!(err, UpdateError::NetworkUnavailable, "{kind:?}");
            assert!(err.silent_skip());
        }

        let dns = classify_io_error(&io::Error::other(
            "failed to lookup address information: Name or service not known",
        ));
        assert_eq!(dns, UpdateError::NetworkUnavailable);
        assert!(dns.silent_skip());

        assert!(!UpdateError::InvalidSignature.silent_skip());
        assert!(!UpdateError::ChecksumMismatch.silent_skip());
        assert!(!UpdateError::DisallowedUrl("https://evil.example".into()).silent_skip());
    }

    #[test]
    fn current_platform_asset_is_present_in_the_sample() {
        let manifest = parse_manifest(TEST_MANIFEST).unwrap();
        assert!(asset_for_current_platform(&manifest).is_some());
        assert!(!protocol_too_old(&manifest));
    }

    #[test]
    fn generator_schema_with_min_os_and_installer_parses() {
        let json = r#"{
  "version": "0.2.1",
  "published": "2026-12-20",
  "notes_url": "https://github.com/jerry12122/ZapCast/releases/tag/v0.2.1",
  "min_proto": 1,
  "assets": {
    "windows-x64-msi": {
      "url": "https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/ZapCast-0.2.1-windows-x64.msi",
      "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
      "size": 7340032,
      "min_os": "10.0.18362",
      "installer": "msi"
    },
    "linux-x64-tar": {
      "url": "https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/ZapCast-0.2.1-linux-x64.tar.gz",
      "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "installer": "tar"
    },
    "macos-arm64": {
      "url": "https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/ZapCast-0.2.1-macos-arm64.tar.gz",
      "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
      "min_os": "12.3",
      "installer": "tar"
    }
  }
}
"#;
        let manifest = parse_manifest(json).unwrap();
        let msi = &manifest.assets[ASSET_WINDOWS_X64_MSI];
        assert_eq!(msi.min_os.as_deref(), Some("10.0.18362"));
        assert_eq!(msi.installer.as_deref(), Some("msi"));
        assert_eq!(
            manifest.assets[ASSET_MACOS_ARM64].min_os.as_deref(),
            Some("12.3")
        );
        assert_eq!(
            parse_manifest(&manifest_to_json(&manifest).unwrap()).unwrap(),
            manifest
        );
    }
}
