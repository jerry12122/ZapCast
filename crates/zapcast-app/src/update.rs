//! Background update checks, Windows MSI download/install, and rollback.
//!
//! The UI thread never waits on the network: a worker fetches the signed
//! manifest after 30 seconds, then every 24 hours. Private-repo 404s stay quiet.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use zapcast_core::update::{classify_http_status, classify_io_error, Channel, Manifest, UpdateError};
use zapcast_core::update_flow::{
    check_for_update_builtin, cleanup_old_msis, download_verified, idle_auto_install_ready,
    install_allowed, msi_filename, previous_msi_path, scheduled_check_due, verified_platform_asset,
    BootDecision, BootHealth, CheckSchedule, SessionActivity, UpdateFetcher, CHECK_INTERVAL,
    FIRST_CHECK_DELAY,
};

/// Directory for downloaded MSIs and boot health.
pub fn updates_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(|| crate::settings::config_dir());
    base.join("ZapCast").join("updates")
}

/// HTTPS GET that refuses redirects off the GitHub allowlist.
pub struct HttpFetcher;

impl UpdateFetcher for HttpFetcher {
    fn get(&mut self, url: &str, max_bytes: u64) -> Result<Vec<u8>, UpdateError> {
        fetch_https(url, max_bytes)
    }
}

fn fetch_https(url: &str, max_bytes: u64) -> Result<Vec<u8>, UpdateError> {
    zapcast_core::update::check_url(url)?;
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .user_agent(&format!("ZapCast/{}", env!("CARGO_PKG_VERSION")))
        .build();
    let mut current = url.to_string();
    for _ in 0..6 {
        zapcast_core::update::check_url(&current)?;
        match agent.get(&current).call() {
            Ok(resp) => {
                let status = resp.status();
                if (300..400).contains(&status) {
                    let location = resp
                        .header("Location")
                        .ok_or_else(|| UpdateError::Other("redirect without Location".into()))?;
                    current = resolve_redirect(&current, location)?;
                    continue;
                }
                classify_http_status(status)?;
                let mut reader = resp.into_reader();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 64 * 1024];
                loop {
                    let n = std::io::Read::read(&mut reader, &mut chunk)
                        .map_err(|e| classify_io_error(&e))?;
                    if n == 0 {
                        break;
                    }
                    if buf.len() as u64 + n as u64 > max_bytes {
                        return Err(UpdateError::Other("download exceeded size limit".into()));
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                return Ok(buf);
            }
            Err(ureq::Error::Status(code, resp)) => {
                if (300..400).contains(&code) {
                    let location = resp
                        .header("Location")
                        .ok_or_else(|| UpdateError::Other("redirect without Location".into()))?;
                    current = resolve_redirect(&current, location)?;
                    continue;
                }
                classify_http_status(code)?;
                return Err(UpdateError::HttpStatus(code));
            }
            Err(ureq::Error::Transport(t)) => {
                return Err(classify_io_error(&std::io::Error::other(t.to_string())));
            }
        }
    }
    Err(UpdateError::Other("too many redirects".into()))
}

fn resolve_redirect(current: &str, location: &str) -> Result<String, UpdateError> {
    let next = if location.starts_with("https://") {
        location.to_string()
    } else if location.starts_with('/') {
        let host = current
            .strip_prefix("https://")
            .and_then(|r| r.split('/').next())
            .ok_or_else(|| UpdateError::DisallowedUrl(location.to_string()))?;
        format!("https://{host}{location}")
    } else {
        return Err(UpdateError::DisallowedUrl(location.to_string()));
    };
    zapcast_core::update::check_url(&next)?;
    Ok(next)
}

/// Shared state between the worker and the UI.
#[derive(Debug, Clone)]
pub struct UpdateSnapshot {
    pub checking: bool,
    pub last_check_unix: Option<u64>,
    pub available: Option<Manifest>,
    pub downloaded_msi: Option<PathBuf>,
    pub last_error_quiet: bool,
}

impl Default for UpdateSnapshot {
    fn default() -> Self {
        Self {
            checking: false,
            last_check_unix: None,
            available: None,
            downloaded_msi: None,
            last_error_quiet: true,
        }
    }
}

enum WorkerCmd {
    CheckNow { channel: Channel },
    SetChannel(Channel),
    SetAutoCheck(bool),
}

/// Background checker. Dropping it stops the thread on the next wait.
pub struct UpdateWorker {
    cmd_tx: crossbeam_channel::Sender<WorkerCmd>,
    state: Arc<Mutex<UpdateSnapshot>>,
    started: Instant,
}

impl UpdateWorker {
    pub fn start(channel: Channel, last_check_unix: Option<u64>, auto_check: bool) -> Self {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let state = Arc::new(Mutex::new(UpdateSnapshot {
            last_check_unix,
            ..UpdateSnapshot::default()
        }));
        let state2 = state.clone();
        let _ = std::thread::Builder::new()
            .name("update-check".into())
            .spawn(move || worker_loop(cmd_rx, state2, channel, auto_check, last_check_unix));
        Self {
            cmd_tx,
            state,
            started: Instant::now(),
        }
    }

    pub fn snapshot(&self) -> UpdateSnapshot {
        self.state.lock().unwrap().clone()
    }

    pub fn started(&self) -> Instant {
        self.started
    }

    pub fn check_now(&self, channel: Channel) {
        let _ = self.cmd_tx.send(WorkerCmd::CheckNow { channel });
    }

    pub fn set_channel(&self, channel: Channel) {
        let _ = self.cmd_tx.send(WorkerCmd::SetChannel(channel));
    }

    pub fn set_auto_check(&self, on: bool) {
        let _ = self.cmd_tx.send(WorkerCmd::SetAutoCheck(on));
    }

    pub fn due(&self, auto_check: bool, last_check_unix: Option<u64>) -> bool {
        let snap = self.snapshot();
        scheduled_check_due(CheckSchedule {
            auto_check,
            uptime_secs: self.started.elapsed().as_secs(),
            secs_since_last_check: last_check_unix.and_then(secs_since_unix),
            check_in_flight: snap.checking,
        })
    }
}

fn secs_since_unix(ts: u64) -> Option<u64> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(now.saturating_sub(ts))
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn worker_loop(
    cmd_rx: crossbeam_channel::Receiver<WorkerCmd>,
    state: Arc<Mutex<UpdateSnapshot>>,
    mut channel: Channel,
    mut auto_check: bool,
    last_check_unix: Option<u64>,
) {
    let started = Instant::now();
    let mut last = last_check_unix;
    loop {
        let wait = next_wait(started, last, auto_check);
        match cmd_rx.recv_timeout(wait) {
            Ok(WorkerCmd::CheckNow { channel: ch }) => {
                channel = ch;
                run_check(&state, channel, &mut last);
            }
            Ok(WorkerCmd::SetChannel(ch)) => {
                channel = ch;
            }
            Ok(WorkerCmd::SetAutoCheck(on)) => {
                auto_check = on;
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                if scheduled_check_due(CheckSchedule {
                    auto_check,
                    uptime_secs: started.elapsed().as_secs(),
                    secs_since_last_check: last.and_then(secs_since_unix),
                    check_in_flight: state.lock().unwrap().checking,
                }) {
                    run_check(&state, channel, &mut last);
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn next_wait(started: Instant, last: Option<u64>, auto_check: bool) -> Duration {
    if !auto_check {
        return Duration::from_secs(60);
    }
    if last.is_none() {
        let up = started.elapsed();
        if up < FIRST_CHECK_DELAY {
            return FIRST_CHECK_DELAY - up;
        }
        return Duration::from_millis(200);
    }
    let elapsed = last.and_then(secs_since_unix).unwrap_or(0);
    if elapsed >= CHECK_INTERVAL.as_secs() {
        Duration::from_millis(200)
    } else {
        Duration::from_secs(CHECK_INTERVAL.as_secs() - elapsed).min(Duration::from_secs(60))
    }
}

fn run_check(state: &Arc<Mutex<UpdateSnapshot>>, channel: Channel, last: &mut Option<u64>) {
    {
        let mut g = state.lock().unwrap();
        g.checking = true;
    }
    let mut fetcher = HttpFetcher;
    let current = env!("CARGO_PKG_VERSION");
    let outcome = check_for_update_builtin(&mut fetcher, channel, current);
    let mut snap = UpdateSnapshot {
        checking: false,
        last_check_unix: Some(unix_now()),
        available: None,
        downloaded_msi: None,
        last_error_quiet: true,
    };
    match outcome {
        Ok(zapcast_core::update_flow::CheckOutcome::SilentSkip)
        | Ok(zapcast_core::update_flow::CheckOutcome::UpToDate) => {}
        Ok(zapcast_core::update_flow::CheckOutcome::Available(manifest)) => {
            snap.available = Some(manifest.clone());
            if cfg!(windows) {
                match download_windows_msi(&mut fetcher, &manifest) {
                    Ok(path) => snap.downloaded_msi = Some(path),
                    Err(e) if e.silent_skip() => {
                        snap.available = None;
                    }
                    Err(e) => {
                        log::warn!("update download rejected: {e}");
                        snap.available = None;
                    }
                }
            }
        }
        Err(e) if e.silent_skip() => {}
        Err(e) => {
            log::warn!("update check failed: {e}");
            snap.last_error_quiet = false;
        }
    }
    *last = snap.last_check_unix;
    *state.lock().unwrap() = snap;
}

fn download_windows_msi(
    fetcher: &mut impl UpdateFetcher,
    manifest: &Manifest,
) -> Result<PathBuf, UpdateError> {
    let asset = verified_platform_asset(manifest)?;
    let bytes = download_verified(fetcher, &asset.url, &asset.sha256, asset.size)?;
    let dir = updates_dir();
    std::fs::create_dir_all(&dir).map_err(|e| UpdateError::Other(e.to_string()))?;
    let dest = dir.join(msi_filename(&manifest.version));
    let part = dest.with_extension("msi.part");
    std::fs::write(&part, &bytes).map_err(|e| UpdateError::Other(e.to_string()))?;
    zapcast_core::update::verify_sha256_file(&part, &asset.sha256)?;
    std::fs::rename(&part, &dest).map_err(|e| UpdateError::Other(e.to_string()))?;
    let _ = cleanup_old_msis(&dir, Some(&manifest.version));
    Ok(dest)
}

/// True when a live cast or receive session is in progress.
pub fn activity_from_flags(casting: bool, receiving: bool) -> SessionActivity {
    SessionActivity { casting, receiving }
}

pub fn can_install(activity: SessionActivity) -> bool {
    install_allowed(activity)
}

pub fn should_idle_install(
    idle_auto_install: bool,
    update_ready: bool,
    activity: SessionActivity,
    idle_for: Duration,
) -> bool {
    idle_auto_install_ready(
        cfg!(windows),
        idle_auto_install,
        update_ready,
        activity,
        idle_for,
    )
}

/// Record boot health at launch. Returns whether the UI should offer rollback.
pub fn begin_boot() -> (BootHealth, BootDecision) {
    let dir = updates_dir();
    let _ = std::fs::create_dir_all(&dir);
    let mut health = BootHealth::load(&dir);
    let decision = health.on_process_start(env!("CARGO_PKG_VERSION"));
    let _ = health.save(&dir);
    (health, decision)
}

pub fn mark_boot_healthy(health: &mut BootHealth) {
    health.mark_healthy();
    let _ = health.save(&updates_dir());
}

pub fn previous_installer() -> Option<PathBuf> {
    previous_msi_path(&updates_dir(), env!("CARGO_PKG_VERSION"))
}

/// Remember the version we are installing so a failed start can roll back.
pub fn record_pending_install(new_version: &str) {
    let dir = updates_dir();
    let mut health = BootHealth::load(&dir);
    let previous = previous_msi_path(&dir, new_version)
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
    health.begin_installed_version(new_version, previous);
    let _ = health.save(&dir);
}

/// Launch `msiexec /i <msi> /qb` and restart ZapCast after it finishes.
/// The caller must exit so the running exe is not locked.
pub fn start_windows_install(msi: &Path) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("Windows installer is only used on Windows".into());
    }
    if !msi.is_file() {
        return Err(format!("installer not found: {}", msi.display()));
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let args = zapcast_core::update_flow::msiexec_args(msi);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x00000008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
        let cmdline = format!(
            "msiexec {} {} {} & start \"\" \"{}\"",
            args[0],
            quote_win(&args[1]),
            args[2],
            exe.display()
        );
        std::process::Command::new("cmd")
            .args(["/C", &cmdline])
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (args, exe);
        Err("Windows installer is only used on Windows".into())
    }
}

#[cfg(windows)]
fn quote_win(path: &str) -> String {
    format!("\"{}\"", path.replace('"', ""))
}

/// Open a URL in the system browser (Release notes).
pub fn open_release_page(url: &str) {
    if zapcast_core::update::check_url(url).is_err() {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

/// How long ago the last check was, for the settings page.
pub fn time_ago(secs: u64) -> String {
    use crate::i18n::{t, tf};
    match secs {
        0..60 => t("剛剛").to_string(),
        60..3600 => tf("{n} 分鐘前", &[("n", &(secs / 60))]),
        3600..86400 => tf("{n} 小時前", &[("n", &(secs / 3600))]),
        _ => tf("{n} 天前", &[("n", &(secs / 86400))]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zapcast_core::update::check_url;

    #[test]
    fn updates_dir_ends_with_zapcast_updates() {
        let dir = updates_dir();
        assert!(dir.ends_with("ZapCast/updates") || dir.ends_with("ZapCast\\updates"));
    }

    #[test]
    fn redirect_targets_must_stay_on_the_allowlist() {
        let next = resolve_redirect(
            "https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/ZapCast-0.2.1-windows-x64.msi",
            "https://objects.githubusercontent.com/github-production-release-asset/foo",
        )
        .unwrap();
        check_url(&next).unwrap();
        assert!(resolve_redirect(
            "https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/x.msi",
            "https://evil.example/x.msi",
        )
        .is_err());
        assert!(resolve_redirect(
            "https://github.com/jerry12122/ZapCast/releases/download/v0.2.1/x.msi",
            "http://github.com/x.msi",
        )
        .is_err());
    }

    #[test]
    fn time_ago_picks_the_unit() {
        assert!(time_ago(59) != time_ago(60) && time_ago(3599).contains("59") && time_ago(3600).contains('1') && time_ago(200_000).contains('2'));
    }
}
