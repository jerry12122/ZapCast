//! Linux on Wayland: programs may not read the screen themselves, so ZapCast asks the
//! xdg-desktop-portal ScreenCast interface. The desktop (GNOME, KDE, …) shows its own
//! dialog where the user picks a screen or window; that choice is the permission.
//! The portal then hands over a PipeWire node that `pipewire_video` reads.
//!
//! Source choice is persisted with `PersistMode::ExplicitlyRevoked`. The portal's
//! restore token lives in its own file under the user config directory so the next
//! cast can skip the picker until the user revokes sharing.
use super::super::*;
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, Session};
use futures_lite::future::block_on;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub struct Portal;

/// Keeps the portal connection open and closes the session (and the desktop's "sharing" indicator) when dropped.
struct OpenSession {
    /// Held so the D-Bus connection stays open for the lifetime of the capture.
    _proxy: Screencast,
    session: Option<Session<Screencast>>,
}

impl Drop for OpenSession {
    fn drop(&mut self) {
        if let Some(s) = self.session.take() {
            let _ = block_on(s.close());
        }
    }
}

fn is_cancel(e: &ashpd::Error) -> bool {
    matches!(e, ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled))
}

const CANCELLED: &str = "已取消選擇要投影的畫面";
const TOKEN_FILE: &str = "wayland-restore-token";
/// Restore tokens are opaque portal strings; anything larger is treated as corrupt.
const MAX_TOKEN_LEN: usize = 8192;

fn is_cancel_error(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.downcast_ref::<ashpd::Error>().is_some_and(is_cancel) || c.to_string() == CANCELLED)
}

/// `$XDG_CONFIG_HOME/zapcast/wayland-restore-token`, else `$HOME/.config/zapcast/wayland-restore-token`.
fn restore_token_path() -> PathBuf {
    restore_token_path_from(std::env::var_os("XDG_CONFIG_HOME").as_deref(), std::env::var_os("HOME").as_deref())
}

fn restore_token_path_from(xdg_config_home: Option<&std::ffi::OsStr>, home: Option<&std::ffi::OsStr>) -> PathBuf {
    let base = xdg_config_home
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.filter(|p| !p.is_empty()).map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("zapcast").join(TOKEN_FILE)
}

fn token_is_plausible(token: &str) -> bool {
    !token.is_empty() && token.len() <= MAX_TOKEN_LEN && !token.chars().any(|c| c.is_control())
}

/// Load a previously saved restore token. Missing files yield `None`. Corrupt
/// contents (empty, invalid UTF-8, control characters, oversized) are deleted.
fn load_restore_token(path: &Path) -> Option<String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            log::warn!("portal-pipewire: could not read restore token {}: {e}", path.display());
            return None;
        }
    };
    let parsed = std::str::from_utf8(&bytes).ok().map(str::trim).filter(|t| token_is_plausible(t)).map(str::to_owned);
    if parsed.is_none() {
        log::warn!("portal-pipewire: restore token file {} is corrupt; clearing it", path.display());
        clear_restore_token(path);
    }
    parsed
}

fn save_restore_token(path: &Path, token: &str) -> std::io::Result<()> {
    ensure_plausible_token(token)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(token.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    std::fs::rename(&tmp, path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

fn ensure_plausible_token(token: &str) -> std::io::Result<()> {
    if token_is_plausible(token) {
        Ok(())
    } else {
        Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "restore token is empty or corrupt"))
    }
}

fn clear_restore_token(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => log::warn!("portal-pipewire: could not clear restore token {}: {e}", path.display()),
    }
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(tmp);
}

fn persist_returned_token(path: &Path, token: Option<&str>) {
    let Some(token) = token.map(str::trim).filter(|t| !t.is_empty()) else { return };
    if !token_is_plausible(token) {
        log::warn!("portal-pipewire: portal returned an unusable restore token; not saving it");
        return;
    }
    if let Err(e) = save_restore_token(path, token) {
        log::warn!("portal-pipewire: could not save restore token: {e}");
    }
}

fn select_options(cursor: CursorMode, types: SourceType, restore_token: Option<&str>) -> SelectSourcesOptions {
    let types = if types.is_empty() { SourceType::MONITOR } else { types };
    let mut options = SelectSourcesOptions::default()
        .set_cursor_mode(cursor)
        .set_sources(types)
        .set_multiple(false)
        .set_persist_mode(PersistMode::ExplicitlyRevoked);
    if let Some(token) = restore_token {
        options = options.set_restore_token(token);
    }
    options
}

async fn start_session(
    proxy: &Screencast,
    cursor: CursorMode,
    types: SourceType,
    restore_token: Option<&str>,
) -> anyhow::Result<(Session<Screencast>, u32, OwnedFd, Option<String>)> {
    let session = proxy.create_session(Default::default()).await?;
    let started = async {
        proxy.select_sources(&session, select_options(cursor, types, restore_token)).await?.response().map_err(|e| {
            if is_cancel(&e) {
                anyhow::anyhow!(CANCELLED)
            } else {
                e.into()
            }
        })?;
        let streams = match proxy.start(&session, None, Default::default()).await?.response() {
            Ok(s) => s,
            Err(e) if is_cancel(&e) => anyhow::bail!(CANCELLED),
            Err(e) => return Err(e.into()),
        };
        let node = streams.streams().first().map(|s| s.pipe_wire_node_id()).ok_or_else(|| anyhow::anyhow!("沒有選到畫面"))?;
        let fd = proxy.open_pipe_wire_remote(&session, Default::default()).await?;
        let new_token = streams.restore_token().map(str::to_owned);
        Ok::<_, anyhow::Error>((node, fd, new_token))
    }
    .await;
    match started {
        Ok((node, fd, new_token)) => Ok((session, node, fd, new_token)),
        Err(e) => {
            let _ = session.close().await;
            Err(e)
        }
    }
}

async fn open_portal(opts: CaptureOptions) -> anyhow::Result<(OpenSession, u32, OwnedFd)> {
    let proxy = Screencast::new().await.map_err(|e| anyhow::anyhow!("沒有螢幕分享服務（xdg-desktop-portal）：{e}"))?;
    let modes = proxy.available_cursor_modes().await.unwrap_or(CursorMode::HIDDEN);
    let cursor = if opts.cursor && modes.contains(CursorMode::EMBEDDED) { CursorMode::EMBEDDED } else { CursorMode::HIDDEN };
    let types = proxy.available_source_types().await.unwrap_or(SourceType::MONITOR);
    let types = types & (SourceType::MONITOR | SourceType::WINDOW);

    let path = restore_token_path();
    let saved = load_restore_token(&path);
    let first = start_session(&proxy, cursor, types, saved.as_deref()).await;
    let (session, node, fd, new_token) = match first {
        Ok(v) => v,
        Err(e) if saved.is_some() && !is_cancel_error(&e) => {
            log::warn!("portal-pipewire: stored restore token was rejected ({e}); clearing it and asking again");
            clear_restore_token(&path);
            start_session(&proxy, cursor, types, None).await?
        }
        Err(e) => return Err(e),
    };
    persist_returned_token(&path, new_token.as_deref());
    Ok((OpenSession { _proxy: proxy, session: Some(session) }, node, fd))
}

impl CaptureBackend for Portal {
    fn name(&self) -> &'static str {
        "portal-pipewire"
    }

    fn picker(&self) -> Picker {
        Picker::SystemDialog
    }

    fn list(&self) -> Vec<SourceInfo> {
        vec![SourceInfo { kind: SourceKind::SystemPicker, label: "選擇螢幕或視窗（系統對話框）".into(), refresh_hz: 60 }]
    }

    fn start(&self, kind: &SourceKind, opts: CaptureOptions, tx: Sender<CaptureEvent>, stop: Arc<AtomicBool>) -> anyhow::Result<()> {
        anyhow::ensure!(matches!(kind, SourceKind::SystemPicker), "on Wayland the desktop's dialog chooses what to cast");
        let (open, node, fd) = block_on(open_portal(opts))?;
        super::pipewire_video::spawn(Some(fd), Some(node), opts, tx, stop, Box::new(open))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct Scratch {
        dir: PathBuf,
        path: PathBuf,
    }

    impl Scratch {
        fn new() -> Self {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            let dir = std::env::temp_dir().join(format!("zapcast-portal-token-{}-{n}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(TOKEN_FILE);
            Self { dir, path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn load_missing_token_returns_none() {
        let s = Scratch::new();
        assert_eq!(load_restore_token(&s.path), None);
    }

    #[test]
    fn save_then_load_round_trips() {
        let s = Scratch::new();
        save_restore_token(&s.path, "restore-abc").unwrap();
        assert_eq!(load_restore_token(&s.path).as_deref(), Some("restore-abc"));
        save_restore_token(&s.path, "restore-xyz").unwrap();
        assert_eq!(load_restore_token(&s.path).as_deref(), Some("restore-xyz"));
    }

    #[test]
    fn save_sets_owner_only_permissions() {
        let s = Scratch::new();
        save_restore_token(&s.path, "secret-token").unwrap();
        let mode = std::fs::metadata(&s.path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn clear_removes_saved_token() {
        let s = Scratch::new();
        save_restore_token(&s.path, "restore-abc").unwrap();
        clear_restore_token(&s.path);
        assert!(!s.path.exists());
        assert_eq!(load_restore_token(&s.path), None);
        clear_restore_token(&s.path); // missing file is fine
    }

    #[test]
    fn load_trims_surrounding_whitespace() {
        let s = Scratch::new();
        std::fs::write(&s.path, "  restore-abc\n").unwrap();
        assert_eq!(load_restore_token(&s.path).as_deref(), Some("restore-abc"));
    }

    #[test]
    fn corrupt_empty_file_is_cleared() {
        let s = Scratch::new();
        std::fs::write(&s.path, b"").unwrap();
        assert_eq!(load_restore_token(&s.path), None);
        assert!(!s.path.exists());
    }

    #[test]
    fn corrupt_whitespace_file_is_cleared() {
        let s = Scratch::new();
        std::fs::write(&s.path, b"  \n\t  ").unwrap();
        assert_eq!(load_restore_token(&s.path), None);
        assert!(!s.path.exists());
    }

    #[test]
    fn corrupt_invalid_utf8_is_cleared() {
        let s = Scratch::new();
        std::fs::write(&s.path, [0xff, 0xfe, 0xfd]).unwrap();
        assert_eq!(load_restore_token(&s.path), None);
        assert!(!s.path.exists());
    }

    #[test]
    fn corrupt_control_characters_are_cleared() {
        let s = Scratch::new();
        std::fs::write(&s.path, b"restore\0token").unwrap();
        assert_eq!(load_restore_token(&s.path), None);
        assert!(!s.path.exists());
    }

    #[test]
    fn save_rejects_corrupt_token() {
        let s = Scratch::new();
        assert!(save_restore_token(&s.path, "").is_err());
        assert!(save_restore_token(&s.path, "bad\ntoken").is_err());
        assert!(!s.path.exists());
    }

    #[test]
    fn token_path_prefers_xdg_config_home() {
        let p = restore_token_path_from(Some(std::ffi::OsStr::new("/xdg/config")), Some(std::ffi::OsStr::new("/home/me")));
        assert_eq!(p, PathBuf::from("/xdg/config/zapcast/wayland-restore-token"));
        let p = restore_token_path_from(None, Some(std::ffi::OsStr::new("/home/me")));
        assert_eq!(p, PathBuf::from("/home/me/.config/zapcast/wayland-restore-token"));
    }
}
