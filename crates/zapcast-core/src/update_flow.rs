//! Update check schedule, install guards, MSI retention, rollback, and the
//! verify-then-download pipeline.
//!
//! Verification order (plan §4, plus the URL allowlist first):
//! 1. every URL is HTTPS on the GitHub allowlist
//! 2. Ed25519 minisign signature with the built-in primary or backup key
//! 3. the manifest version is newer than this build
//! 4. after download, SHA-256 matches the manifest
//!
//! A private repo (HTTP 404) and an offline machine are silent skips.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::proto::{compat, Compat, PROTO_MAJOR, PROTO_MINOR};
use crate::update::{
    asset_for_current_platform, check_url, is_newer_version, load_verified_manifest, parse_version,
    verify_sha256, Channel, Manifest, UpdateError, BUILTIN_PUBLIC_KEYS,
};

/// Wait this long after launch before the first background check.
pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
/// Subsequent automatic checks.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// Receiver / idle desktop must sit unused this long before auto-install.
pub const IDLE_INSTALL_AFTER: Duration = Duration::from_secs(10 * 60);
/// Consecutive failed starts of a newly installed version before offering rollback.
pub const ROLLBACK_AFTER_FAILURES: u32 = 2;
/// Largest installer we will keep in memory / on disk.
pub const MAX_ASSET_BYTES: u64 = 200 * 1024 * 1024;
/// Manifest and signature files stay small.
pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

/// HTTP GET used by the pipeline. Tests inject a map; the app uses HTTPS.
pub trait UpdateFetcher {
    fn get(&mut self, url: &str, max_bytes: u64) -> Result<Vec<u8>, UpdateError>;
}

/// Outcome of a signed-manifest check. Silent skips never reach the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    SilentSkip,
    UpToDate,
    Available(Manifest),
}

/// Session flags the installer must honour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionActivity {
    /// Publisher is connecting or casting.
    pub casting: bool,
    /// Viewer has an incoming connection (pending confirm, PIN, or live cast).
    pub receiving: bool,
}

impl SessionActivity {
    pub fn busy(self) -> bool {
        self.casting || self.receiving
    }
}

/// When the next automatic check should run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckSchedule {
    pub auto_check: bool,
    /// Seconds since process start.
    pub uptime_secs: u64,
    /// Seconds since the last finished check, if any.
    pub secs_since_last_check: Option<u64>,
    pub check_in_flight: bool,
}

/// True when a background check is due. Manual checks ignore this.
pub fn scheduled_check_due(s: CheckSchedule) -> bool {
    if !s.auto_check || s.check_in_flight {
        return false;
    }
    match s.secs_since_last_check {
        None => s.uptime_secs >= FIRST_CHECK_DELAY.as_secs(),
        Some(elapsed) => elapsed >= CHECK_INTERVAL.as_secs(),
    }
}

/// Installing (manual or idle) is forbidden while a cast or receive session is live.
pub fn install_allowed(activity: SessionActivity) -> bool {
    !activity.busy()
}

/// Idle auto-install: Windows, setting on, MSI ready, not busy, idle long enough.
pub fn idle_auto_install_ready(
    windows: bool,
    idle_auto_install: bool,
    update_ready: bool,
    activity: SessionActivity,
    idle_for: Duration,
) -> bool {
    windows
        && idle_auto_install
        && update_ready
        && install_allowed(activity)
        && idle_for >= IDLE_INSTALL_AFTER
}

/// Peer advertised a newer protocol major that this build cannot speak.
pub fn peer_newer_incompatible(local_major: u16, peer_major: u16) -> bool {
    peer_major > local_major
        && compat((local_major, PROTO_MINOR), (peer_major, 0)) == Compat::Incompatible
}

/// Same check against this build's [`PROTO_MAJOR`].
pub fn peer_newer_than_us(peer_major: u16) -> bool {
    peer_newer_incompatible(PROTO_MAJOR, peer_major)
}

/// Fetch, allowlist, verify, then compare versions. Does not download the installer.
pub fn check_for_update(
    fetcher: &mut impl UpdateFetcher,
    channel: Channel,
    current_version: &str,
    keys: &[&str],
) -> Result<CheckOutcome, UpdateError> {
    let manifest_url = channel.manifest_url();
    let signature_url = channel.signature_url();
    // 1. Domain allowlist on the URLs we are about to fetch.
    check_url(&manifest_url)?;
    check_url(&signature_url)?;

    let json = match fetcher.get(&manifest_url, MAX_MANIFEST_BYTES) {
        Ok(b) => b,
        Err(e) if e.silent_skip() => return Ok(CheckOutcome::SilentSkip),
        Err(e) => return Err(e),
    };
    let signature = match fetcher.get(&signature_url, MAX_MANIFEST_BYTES) {
        Ok(b) => b,
        Err(e) if e.silent_skip() => return Ok(CheckOutcome::SilentSkip),
        Err(e) => return Err(e),
    };
    let signature_text = std::str::from_utf8(&signature).map_err(|_| UpdateError::InvalidSignature)?;

    // 2. minisign, then parse (parse re-checks every URL on the allowlist).
    let manifest = load_verified_manifest(&json, signature_text, keys)?;

    // Allowlist again on notes + assets after the signed payload is trusted.
    check_url(&manifest.notes_url)?;
    for asset in manifest.assets.values() {
        check_url(&asset.url)?;
    }

    // 3. Version must be newer than this build.
    if is_newer_version(&manifest.version, current_version)? {
        Ok(CheckOutcome::Available(manifest))
    } else {
        Ok(CheckOutcome::UpToDate)
    }
}

/// Check with the two built-in production keys.
pub fn check_for_update_builtin(
    fetcher: &mut impl UpdateFetcher,
    channel: Channel,
    current_version: &str,
) -> Result<CheckOutcome, UpdateError> {
    check_for_update(fetcher, channel, current_version, BUILTIN_PUBLIC_KEYS)
}

/// Download `url` and keep the bytes only when SHA-256 matches `expected`.
pub fn download_verified(
    fetcher: &mut impl UpdateFetcher,
    url: &str,
    expected_sha256: &str,
    expected_size: Option<u64>,
) -> Result<Vec<u8>, UpdateError> {
    check_url(url)?;
    let cap = expected_size
        .unwrap_or(MAX_ASSET_BYTES)
        .min(MAX_ASSET_BYTES)
        .saturating_add(1);
    let bytes = fetcher.get(url, cap)?;
    if let Some(size) = expected_size {
        if bytes.len() as u64 != size {
            return Err(UpdateError::ChecksumMismatch);
        }
    }
    if bytes.len() as u64 > MAX_ASSET_BYTES {
        return Err(UpdateError::Other("installer is too large".into()));
    }
    verify_sha256(&bytes, expected_sha256)?;
    Ok(bytes)
}

/// File name for a downloaded Windows MSI of `version`.
pub fn msi_filename(version: &str) -> String {
    format!("ZapCast-{version}-windows-x64.msi")
}

/// Parse `ZapCast-X.Y.Z-windows-x64.msi`.
pub fn version_from_msi_filename(name: &str) -> Option<String> {
    let rest = name.strip_prefix("ZapCast-")?;
    let version = rest.strip_suffix("-windows-x64.msi")?;
    parse_version(version).ok()?;
    Some(version.to_string())
}

/// Keep the newest MSI and one older MSI; delete anything else in `dir`.
///
/// `keep_current` is the MSI we just downloaded or are about to install.
/// Partial downloads (`*.part`) are always removed.
pub fn cleanup_old_msis(dir: &Path, keep_current: Option<&str>) -> io::Result<Vec<PathBuf>> {
    let mut kept = Vec::new();
    if !dir.is_dir() {
        return Ok(kept);
    }
    let mut msis: Vec<( (u16, u16, u16), PathBuf, String )> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".part") || name.ends_with(".tmp") {
            let _ = fs::remove_file(&path);
            continue;
        }
        if let Some(version) = version_from_msi_filename(&name) {
            if let Ok(triple) = parse_version(&version) {
                msis.push((triple, path, version));
            }
        }
    }
    msis.sort_by(|a, b| b.0.cmp(&a.0));

    let mut keep_versions: HashSet<String> = HashSet::new();
    if let Some(cur) = keep_current {
        keep_versions.insert(cur.to_string());
    } else if let Some((_, _, version)) = msis.first() {
        keep_versions.insert(version.clone());
    }
    // One older MSI: the highest version that is not the current keep.
    if let Some((_, _, older)) = msis.iter().find(|(_, _, v)| !keep_versions.contains(v)) {
        keep_versions.insert(older.clone());
    }

    for (_, path, version) in msis {
        if keep_versions.contains(&version) {
            kept.push(path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
    Ok(kept)
}

/// Path of the previous-version MSI kept for rollback, if it is still on disk.
pub fn previous_msi_path(dir: &Path, current_version: &str) -> Option<PathBuf> {
    let mut best: Option<((u16, u16, u16), PathBuf)> = None;
    let current = parse_version(current_version).ok()?;
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(version) = version_from_msi_filename(&name) else {
            continue;
        };
        let Ok(triple) = parse_version(&version) else {
            continue;
        };
        if triple < current {
            match &best {
                Some((best_triple, _)) if *best_triple >= triple => {}
                _ => best = Some((triple, entry.path())),
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Persisted health of the version we just installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootHealth {
    pub version: String,
    /// Previous start of this version never marked itself healthy.
    pub start_in_progress: bool,
    pub consecutive_failures: u32,
    /// File name of the MSI to roll back to.
    pub previous_msi: Option<String>,
    /// Next launch should run `--check` because we just installed this version.
    #[serde(default)]
    pub pending_verify: bool,
}

impl Default for BootHealth {
    fn default() -> Self {
        Self {
            version: String::new(),
            start_in_progress: false,
            consecutive_failures: 0,
            previous_msi: None,
            pending_verify: false,
        }
    }
}

/// What the UI should do after reading boot health at launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootDecision {
    Continue,
    OfferRollback { previous_msi: Option<String> },
}

impl BootHealth {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("boot.json")
    }

    pub fn load(dir: &Path) -> Self {
        fs::read_to_string(Self::path(dir))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let json = serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into());
        fs::write(Self::path(dir), json)
    }

    /// Record that we are about to run `version` after installing it.
    pub fn begin_installed_version(&mut self, version: &str, previous_msi: Option<String>) {
        self.version = version.to_string();
        self.start_in_progress = false;
        self.consecutive_failures = 0;
        self.previous_msi = previous_msi;
        self.pending_verify = true;
    }

    /// Call at process start. Two failed starts of the same version offer rollback.
    pub fn on_process_start(&mut self, current_version: &str) -> BootDecision {
        if self.version != current_version {
            // Fresh install we did not record, or a manual upgrade: start clean.
            if self.version.is_empty() {
                self.version = current_version.to_string();
            } else if self.version != current_version {
                self.version = current_version.to_string();
                self.consecutive_failures = 0;
                self.start_in_progress = false;
            }
        }
        if self.start_in_progress {
            self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        }
        self.start_in_progress = true;
        if self.consecutive_failures >= ROLLBACK_AFTER_FAILURES {
            BootDecision::OfferRollback {
                previous_msi: self.previous_msi.clone(),
            }
        } else {
            BootDecision::Continue
        }
    }

    /// Call once the UI (or `--check`) has started successfully.
    pub fn mark_healthy(&mut self) {
        self.start_in_progress = false;
        self.consecutive_failures = 0;
        self.pending_verify = false;
    }
}

/// Windows MSI install command: `msiexec /i <msi> /qb`.
pub fn msiexec_args(msi: &Path) -> Vec<String> {
    vec![
        "/i".into(),
        msi.to_string_lossy().into_owned(),
        "/qb".into(),
    ]
}

/// Platform asset from a verified newer manifest, after the URL allowlist.
pub fn verified_platform_asset(manifest: &Manifest) -> Result<&crate::update::Asset, UpdateError> {
    let asset = asset_for_current_platform(manifest).ok_or_else(|| {
        UpdateError::InvalidManifest("manifest has no asset for this platform".into())
    })?;
    check_url(&asset.url)?;
    Ok(asset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::sha256_hex;
    use std::collections::HashMap;

    struct MapFetcher {
        responses: HashMap<String, Result<Vec<u8>, UpdateError>>,
        seen: Vec<String>,
    }

    impl UpdateFetcher for MapFetcher {
        fn get(&mut self, url: &str, _max_bytes: u64) -> Result<Vec<u8>, UpdateError> {
            check_url(url)?;
            self.seen.push(url.to_string());
            self.responses
                .get(url)
                .cloned()
                .unwrap_or(Err(UpdateError::NotFound))
        }
    }

    const TEST_KEY_1: &str = "RWQO7SjhXstkJ4oVpQJw9EXLJFv319dtTvhUPsiuwaHQPkZMVbSnMQ7B";
    const TEST_MANIFEST: &str = "{\n  \"version\": \"0.2.1\",\n  \"published\": \"2026-12-20\",\n  \"notes_url\": \"https://github.com/jerry12122/ZapCast/releases/tag/v0.2.1\",\n  \"min_proto\": 1,\n  \"assets\": {\n    \"windows-x64-msi\": {\n      \"url\": \"https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/ZapCast-0.2.1-windows-x64.msi\",\n      \"sha256\": \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\n      \"size\": 7340032\n    },\n    \"linux-x64-tar\": {\n      \"url\": \"https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/ZapCast-0.2.1-linux-x64.tar.gz\",\n      \"sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\n    },\n    \"macos-arm64\": {\n      \"url\": \"https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/ZapCast-0.2.1-macos-arm64.tar.gz\",\n      \"sha256\": \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"\n    }\n  }\n}\n";
    const TEST_SIG_1: &str = "untrusted comment: signature from ZapCast test minisign key\nRUQO7SjhXstkJ4VNfUy9vNzf2FDt+IxjhufrzBYvAQWqCPE7qqWOX4y2PACwAsJ+nY0tLwXKgAtfu7bkmHe05xUGyu/C77SJiwc=\ntrusted comment: timestamp:1734700000\tfile:stable.json\tprehashed\ndxnfVj3dtRWT/svVhoxDqLm+haJwC1oqei8lEjnSq3bjgnT4Yf1hG5t7uQzspQ6CPGxM2ocd7Y5xj5JE+bH8Dg==\n";

    fn signed_fetcher() -> MapFetcher {
        let mut responses = HashMap::new();
        responses.insert(
            Channel::Prerelease.manifest_url(),
            Ok(TEST_MANIFEST.as_bytes().to_vec()),
        );
        responses.insert(
            Channel::Prerelease.signature_url(),
            Ok(TEST_SIG_1.as_bytes().to_vec()),
        );
        MapFetcher {
            responses,
            seen: Vec::new(),
        }
    }

    #[test]
    fn first_check_waits_thirty_seconds_then_every_day() {
        assert!(!scheduled_check_due(CheckSchedule {
            auto_check: true,
            uptime_secs: 29,
            secs_since_last_check: None,
            check_in_flight: false,
        }));
        assert!(scheduled_check_due(CheckSchedule {
            auto_check: true,
            uptime_secs: 30,
            secs_since_last_check: None,
            check_in_flight: false,
        }));
        assert!(!scheduled_check_due(CheckSchedule {
            auto_check: true,
            uptime_secs: 100,
            secs_since_last_check: Some(60),
            check_in_flight: false,
        }));
        assert!(scheduled_check_due(CheckSchedule {
            auto_check: true,
            uptime_secs: 90_000,
            secs_since_last_check: Some(CHECK_INTERVAL.as_secs()),
            check_in_flight: false,
        }));
        assert!(!scheduled_check_due(CheckSchedule {
            auto_check: false,
            uptime_secs: 120,
            secs_since_last_check: None,
            check_in_flight: false,
        }));
        assert!(!scheduled_check_due(CheckSchedule {
            auto_check: true,
            uptime_secs: 120,
            secs_since_last_check: None,
            check_in_flight: true,
        }));
    }

    #[test]
    fn casting_or_receiving_blocks_install() {
        assert!(install_allowed(SessionActivity {
            casting: false,
            receiving: false
        }));
        assert!(!install_allowed(SessionActivity {
            casting: true,
            receiving: false
        }));
        assert!(!install_allowed(SessionActivity {
            casting: false,
            receiving: true
        }));
        let idle = SessionActivity {
            casting: false,
            receiving: false,
        };
        assert!(!idle_auto_install_ready(
            true,
            true,
            true,
            idle,
            Duration::from_secs(9 * 60)
        ));
        assert!(idle_auto_install_ready(
            true,
            true,
            true,
            idle,
            IDLE_INSTALL_AFTER
        ));
        assert!(!idle_auto_install_ready(
            true,
            true,
            true,
            SessionActivity {
                casting: true,
                receiving: false
            },
            IDLE_INSTALL_AFTER
        ));
        assert!(!idle_auto_install_ready(
            true,
            true,
            true,
            SessionActivity {
                casting: false,
                receiving: true
            },
            IDLE_INSTALL_AFTER
        ));
        assert!(!idle_auto_install_ready(
            false,
            true,
            true,
            idle,
            IDLE_INSTALL_AFTER
        ));
        assert!(!idle_auto_install_ready(
            true,
            false,
            true,
            idle,
            IDLE_INSTALL_AFTER
        ));
    }

    #[test]
    fn newer_peer_protocol_is_incompatible() {
        assert!(peer_newer_incompatible(1, 2));
        assert!(peer_newer_than_us(2));
        assert!(!peer_newer_incompatible(1, 1));
        assert!(!peer_newer_incompatible(2, 1));
        assert!(!peer_newer_than_us(1));
        assert!(!peer_newer_than_us(0));
    }

    #[test]
    fn pipeline_allowlist_then_signature_then_version() {
        let mut fetcher = signed_fetcher();
        let outcome =
            check_for_update(&mut fetcher, Channel::Prerelease, "0.2.0", &[TEST_KEY_1]).unwrap();
        match outcome {
            CheckOutcome::Available(m) => assert_eq!(m.version, "0.2.1"),
            other => panic!("{other:?}"),
        }
        assert!(fetcher.seen.iter().all(|u| crate::update::url_is_allowed(u)));

        let mut fetcher = signed_fetcher();
        assert_eq!(
            check_for_update(&mut fetcher, Channel::Prerelease, "0.2.1", &[TEST_KEY_1]).unwrap(),
            CheckOutcome::UpToDate
        );
    }

    #[test]
    fn private_repo_404_is_a_silent_skip() {
        let mut fetcher = MapFetcher {
            responses: HashMap::new(),
            seen: Vec::new(),
        };
        assert_eq!(
            check_for_update(&mut fetcher, Channel::Stable, "0.2.0", &[TEST_KEY_1]).unwrap(),
            CheckOutcome::SilentSkip
        );
    }

    #[test]
    fn bad_signature_is_rejected_before_version_compare() {
        let mut fetcher = signed_fetcher();
        fetcher.responses.insert(
            Channel::Prerelease.signature_url(),
            Ok(b"not a signature".to_vec()),
        );
        assert_eq!(
            check_for_update(&mut fetcher, Channel::Prerelease, "0.2.0", &[TEST_KEY_1]).unwrap_err(),
            UpdateError::InvalidSignature
        );
    }

    #[test]
    fn download_requires_allowlist_and_sha256() {
        let payload = b"msi-bytes";
        let digest = sha256_hex(payload);
        let url = "https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/ZapCast-0.2.1-windows-x64.msi";
        let mut responses = HashMap::new();
        responses.insert(url.to_string(), Ok(payload.to_vec()));
        let mut fetcher = MapFetcher {
            responses,
            seen: Vec::new(),
        };
        let got = download_verified(&mut fetcher, url, &digest, Some(payload.len() as u64)).unwrap();
        assert_eq!(got, payload);

        assert!(matches!(
            download_verified(
                &mut fetcher,
                "https://evil.example/ZapCast.msi",
                &digest,
                None
            ),
            Err(UpdateError::DisallowedUrl(_))
        ));

        let mut fetcher = MapFetcher {
            responses: {
                let mut m = HashMap::new();
                m.insert(url.to_string(), Ok(b"tampered".to_vec()));
                m
            },
            seen: Vec::new(),
        };
        assert_eq!(
            download_verified(&mut fetcher, url, &digest, None).unwrap_err(),
            UpdateError::ChecksumMismatch
        );
    }

    #[test]
    fn cleanup_keeps_current_and_one_older_msi() {
        let dir = std::env::temp_dir().join(format!("zapcast-msi-clean-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for name in [
            "ZapCast-0.2.1-windows-x64.msi",
            "ZapCast-0.2.0-windows-x64.msi",
            "ZapCast-0.1.0-windows-x64.msi",
            "ZapCast-0.2.1-windows-x64.msi.part",
            "notes.txt",
        ] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        cleanup_old_msis(&dir, Some("0.2.1")).unwrap();
        assert!(dir.join("ZapCast-0.2.1-windows-x64.msi").is_file());
        assert!(dir.join("ZapCast-0.2.0-windows-x64.msi").is_file());
        assert!(!dir.join("ZapCast-0.1.0-windows-x64.msi").is_file());
        assert!(!dir.join("ZapCast-0.2.1-windows-x64.msi.part").is_file());
        assert!(dir.join("notes.txt").is_file());
        assert_eq!(
            previous_msi_path(&dir, "0.2.1").unwrap().file_name().unwrap(),
            "ZapCast-0.2.0-windows-x64.msi"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rollback_after_two_failed_starts() {
        let mut health = BootHealth::default();
        health.begin_installed_version("0.2.1", Some("ZapCast-0.2.0-windows-x64.msi".into()));
        assert_eq!(health.on_process_start("0.2.1"), BootDecision::Continue);
        // Crash: start_in_progress stays true.
        assert_eq!(health.on_process_start("0.2.1"), BootDecision::Continue);
        assert_eq!(health.consecutive_failures, 1);
        assert_eq!(
            health.on_process_start("0.2.1"),
            BootDecision::OfferRollback {
                previous_msi: Some("ZapCast-0.2.0-windows-x64.msi".into())
            }
        );
        health.mark_healthy();
        assert_eq!(health.consecutive_failures, 0);
        assert!(!health.start_in_progress);
        assert_eq!(health.on_process_start("0.2.1"), BootDecision::Continue);
    }

    #[test]
    fn msiexec_uses_quiet_basic_ui() {
        let args = msiexec_args(Path::new(r"C:\Users\me\AppData\Local\ZapCast\updates\ZapCast-0.2.1-windows-x64.msi"));
        assert_eq!(args[0], "/i");
        assert_eq!(args[2], "/qb");
        assert!(args[1].ends_with(".msi"));
    }
}
