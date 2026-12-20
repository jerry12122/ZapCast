//! AirPlay adapter (§5.2, §8, §12.12, §12.13).
//!
//! UxPlay is GPL-3.0, so ZapCast never links it: it runs `uxplay` as a child process,
//! passes options on the command line, and reads its log to learn when an iPhone
//! connects or leaves. Preempting an AirPlay session means restarting the process,
//! which drops the iPhone's connection.
//!
//! The sync change the spec asks for (video never waits for audio) maps to UxPlay's
//! `-vsync no`; H.265 is requested with `-h265` plus a requested size above 1080 lines,
//! and 60 fps with `-fps 60`.
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UxPlayConfig {
    pub binary: PathBuf,
    pub name: String,
    /// Same 4-digit PIN as the native protocol, or None when PIN is off.
    pub pin: Option<String>,
    /// UxPlay's `-reg` file of paired clients, shown in the trust list.
    pub register_file: Option<PathBuf>,
    pub fps: u32,
    pub h265: bool,
    /// Disable timestamp sync for mirroring: show video as soon as it's decoded.
    pub video_first: bool,
    pub extra_args: Vec<String>,
}

impl UxPlayConfig {
    pub fn new(binary: impl Into<PathBuf>, name: impl Into<String>) -> Self {
        UxPlayConfig {
            binary: binary.into(),
            name: name.into(),
            pin: None,
            register_file: None,
            fps: 60,
            h265: true,
            video_first: true,
            extra_args: Vec::new(),
        }
    }

    pub fn args(&self) -> Vec<String> {
        let mut a = vec!["-n".to_string(), self.name.clone(), "-nh".to_string()];
        if let Some(pin) = &self.pin {
            a.push("-pin".into());
            a.push(pin.clone());
            if let Some(reg) = &self.register_file {
                a.push("-reg".into());
                a.push(reg.display().to_string());
            }
        }
        a.push("-fps".into());
        a.push(self.fps.to_string());
        if self.h265 {
            a.push("-h265".into());
            a.push("-s".into());
            a.push("3840x2160".into());
        }
        if self.video_first {
            a.push("-vsync".into());
            a.push("no".into());
        }
        a.extend(self.extra_args.iter().cloned());
        a
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AirPlayEvent {
    /// A client connected; `name` is the device name when UxPlay logged it.
    ClientConnected { name: Option<String> },
    MirrorStarted,
    AudioOnlyStarted,
    /// Track metadata for the standby screen in audio-only mode.
    Metadata { title: Option<String>, artist: Option<String> },
    ClientDisconnected,
    ProcessExited { code: Option<i32> },
    Log(String),
}

/// Map one UxPlay log line to an event. UxPlay's wording changes between versions, so
/// matching is loose and anything unknown is passed through as `Log`.
pub fn parse_line(line: &str) -> AirPlayEvent {
    let l = line.trim();
    let low = l.to_lowercase();
    let after = |key: &str| -> Option<String> {
        let i = low.find(key)?;
        let v = l[i + key.len()..].trim().trim_matches(|c| c == '"' || c == '\'' || c == ':').trim().to_string();
        (!v.is_empty()).then_some(v)
    };
    if low.contains("open connections: 0") || low.contains("connection closed") || low.contains("client disconnected") || low.contains("teardown") {
        AirPlayEvent::ClientDisconnected
    } else if low.contains("client identified as") || low.contains("connection request from") || low.contains("accepted ipv4 client") || low.contains("accepted ipv6 client") {
        AirPlayEvent::ClientConnected { name: after("client identified as").or_else(|| after("connection request from")) }
    } else if low.contains("mirror") && (low.contains("start") || low.contains("begin")) {
        AirPlayEvent::MirrorStarted
    } else if (low.contains("audio") || low.contains("alac") || low.contains("aac")) && low.contains("start") && !low.contains("mirror") {
        AirPlayEvent::AudioOnlyStarted
    } else if low.starts_with("title:") || low.contains("title:") {
        AirPlayEvent::Metadata { title: after("title:"), artist: None }
    } else if low.starts_with("artist:") || low.contains("artist:") {
        AirPlayEvent::Metadata { title: None, artist: after("artist:") }
    } else {
        AirPlayEvent::Log(l.to_string())
    }
}

/// Runs and restarts the UxPlay process.
pub struct Supervisor {
    cfg: UxPlayConfig,
    child: Arc<Mutex<Option<Child>>>,
    tx: Sender<AirPlayEvent>,
    rx: Receiver<AirPlayEvent>,
}

impl Supervisor {
    pub fn new(cfg: UxPlayConfig) -> Self {
        let (tx, rx) = unbounded();
        Supervisor { cfg, child: Arc::new(Mutex::new(None)), tx, rx }
    }

    pub fn events(&self) -> Receiver<AirPlayEvent> {
        self.rx.clone()
    }

    pub fn config(&self) -> &UxPlayConfig {
        &self.cfg
    }

    pub fn start(&self) -> std::io::Result<()> {
        self.stop();
        // uxplay-windows 2.0 is a Qt tray app: it reads options from arguments.txt and
        // ignores (or mishandles) the classic UxPlay command line ZapCast would pass.
        if classify_binary(&self.cfg.binary) == UxPlayKind::WindowsStandalone {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "uxplay-windows.exe does not accept UxPlay command-line options",
            ));
        }
        let mut cmd = Command::new(&self.cfg.binary);
        cmd.args(self.cfg.args()).stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null());
        if let Some(dir) = self.cfg.binary.parent() {
            cmd.current_dir(dir);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn()?;
        for stream in [child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>)].into_iter().flatten() {
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    let ev = parse_line(&line);
                    if let AirPlayEvent::Log(l) = &ev {
                        log::debug!("uxplay: {l}");
                    }
                    if tx.send(ev).is_err() {
                        break;
                    }
                }
            });
        }
        *self.child.lock().unwrap() = Some(child);
        let child = self.child.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let mut g = child.lock().unwrap();
            let Some(c) = g.as_mut() else { break };
            if let Ok(Some(status)) = c.try_wait() {
                *g = None;
                let _ = tx.send(AirPlayEvent::ProcessExited { code: status.code() });
                break;
            }
        });
        Ok(())
    }

    /// Drop the current iPhone (used for preemption) by restarting UxPlay.
    pub fn kick(&self) -> std::io::Result<()> {
        self.start()
    }

    pub fn stop(&self) {
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    pub fn is_running(&self) -> bool {
        self.child.lock().unwrap().is_some()
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.stop();
    }
}

/// How a found AirPlay binary can be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UxPlayKind {
    /// Classic `uxplay` / `uxplay.exe` that accepts command-line options.
    Cli,
    /// uxplay-windows 2.0 Qt tray app. Options live in `arguments.txt`.
    WindowsStandalone,
}

/// An AirPlay receiver binary found on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UxPlayInstall {
    pub path: PathBuf,
    pub kind: UxPlayKind,
}

impl UxPlayInstall {
    pub fn from_path(path: PathBuf) -> Self {
        let kind = classify_binary(&path);
        UxPlayInstall { path, kind }
    }

    pub fn accepts_cli_args(&self) -> bool {
        self.kind == UxPlayKind::Cli
    }
}

/// Classify by file name. `uxplay-windows.exe` is the 2.0 tray app; anything else
/// named like UxPlay is treated as the CLI that ZapCast can start with options.
pub fn classify_binary(path: &Path) -> UxPlayKind {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    if name == "uxplay-windows.exe" || name == "uxplay-windows" {
        UxPlayKind::WindowsStandalone
    } else {
        UxPlayKind::Cli
    }
}

/// Folders searched for UxPlay. Tests fill this in; production uses [`current_search_roots`].
#[derive(Clone, Debug)]
pub struct SearchRoots {
    pub near_exe: Vec<PathBuf>,
    pub path_dirs: Vec<PathBuf>,
    pub well_known: Vec<PathBuf>,
    pub windows_dirs: Vec<PathBuf>,
    pub cli_name: &'static str,
    pub standalone_name: Option<&'static str>,
}

/// Look for a CLI `uxplay` first, then (on Windows) the 2.0 `uxplay-windows.exe` tray app.
/// CLI copies win even when a tray app is also installed, so ZapCast can still pass PIN
/// and other options.
pub fn find_install() -> Option<UxPlayInstall> {
    find_install_in(&current_search_roots())
}

/// CLI binary ZapCast can start with command-line options. The 2.0 tray app is omitted.
pub fn find_uxplay() -> Option<PathBuf> {
    find_install().filter(UxPlayInstall::accepts_cli_args).map(|i| i.path)
}

pub fn find_install_in(roots: &SearchRoots) -> Option<UxPlayInstall> {
    if let Some(path) = find_named(roots, roots.cli_name) {
        return Some(UxPlayInstall { path, kind: UxPlayKind::Cli });
    }
    let name = roots.standalone_name?;
    find_named(roots, name).map(|path| UxPlayInstall { path, kind: UxPlayKind::WindowsStandalone })
}

fn find_named(roots: &SearchRoots, name: &str) -> Option<PathBuf> {
    search_dirs(roots).into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

fn search_dirs(roots: &SearchRoots) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for d in roots.near_exe.iter().chain(&roots.path_dirs).chain(&roots.well_known).chain(&roots.windows_dirs) {
        if !dirs.iter().any(|seen| seen == d) {
            dirs.push(d.clone());
        }
    }
    dirs
}

pub fn current_search_roots() -> SearchRoots {
    let mut near_exe = Vec::new();
    if let Ok(me) = std::env::current_exe() {
        if let Some(parent) = me.parent() {
            near_exe.push(parent.join("uxplay"));
            near_exe.push(parent.to_path_buf());
        }
    }
    let path_dirs = std::env::var_os("PATH").map(|paths| std::env::split_paths(&paths).collect()).unwrap_or_default();
    SearchRoots {
        near_exe,
        path_dirs,
        well_known: well_known_dirs().iter().map(PathBuf::from).collect(),
        windows_dirs: windows_uxplay_dirs(),
        cli_name: if cfg!(windows) { "uxplay.exe" } else { "uxplay" },
        standalone_name: cfg!(windows).then_some("uxplay-windows.exe"),
    }
}

/// Folders package managers install programs into, checked after PATH.
pub fn well_known_dirs() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &["/opt/homebrew/bin", "/usr/local/bin"]
    } else if cfg!(windows) {
        &[]
    } else {
        &["/usr/bin", "/usr/local/bin"]
    }
}

/// Common uxplay-windows install folders, built from the process environment.
pub fn windows_uxplay_dirs() -> Vec<PathBuf> {
    windows_uxplay_dirs_from(
        env_path(&["ProgramFiles", "PROGRAMFILES"]).as_deref(),
        env_path(&["ProgramFiles(x86)", "PROGRAMFILES(X86)"]).as_deref(),
        env_path(&["ProgramW6432", "PROGRAMW6432"]).as_deref(),
        env_path(&["LOCALAPPDATA", "LocalAppData"]).as_deref(),
    )
}

fn env_path(keys: &[&str]) -> Option<PathBuf> {
    keys.iter().find_map(|k| std::env::var_os(k).map(PathBuf::from))
}

/// Build the uxplay-windows search list from explicit roots so unit tests do not
/// need a real Windows install.
pub fn windows_uxplay_dirs_from(
    program_files: Option<&Path>,
    program_files_x86: Option<&Path>,
    program_w6432: Option<&Path>,
    local_app_data: Option<&Path>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push = |p: PathBuf| {
        if !dirs.iter().any(|seen| seen == &p) {
            dirs.push(p);
        }
    };
    for root in [program_files, program_w6432, program_files_x86].into_iter().flatten() {
        push(root.join("uxplay-windows"));
    }
    if let Some(local) = local_app_data {
        push(local.join("Programs").join("uxplay-windows"));
        push(local.join("uxplay-windows"));
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_cover_spec_options() {
        let mut c = UxPlayConfig::new("uxplay", "客廳電視");
        c.pin = Some("1234".into());
        c.register_file = Some("reg.txt".into());
        let a = c.args().join(" ");
        assert!(a.starts_with("-n 客廳電視 -nh"));
        assert!(a.contains("-pin 1234 -reg reg.txt"));
        assert!(a.contains("-fps 60"));
        assert!(a.contains("-h265 -s 3840x2160"));
        assert!(a.contains("-vsync no"));
        c.pin = None;
        assert!(!c.args().contains(&"-reg".to_string()));
    }

    #[test]
    fn parses_common_lines() {
        assert_eq!(parse_line("Open connections: 0"), AirPlayEvent::ClientDisconnected);
        assert_eq!(parse_line("Client identified as \"Jerry's iPhone\""), AirPlayEvent::ClientConnected { name: Some("Jerry's iPhone".into()) });
        assert_eq!(parse_line("raop_rtp_mirror starting mirroring"), AirPlayEvent::MirrorStarted);
        assert_eq!(parse_line("Title: Song A"), AirPlayEvent::Metadata { title: Some("Song A".into()), artist: None });
        assert!(matches!(parse_line("random noise"), AirPlayEvent::Log(_)));
    }

    #[test]
    fn missing_binary_fails_to_start() {
        let s = Supervisor::new(UxPlayConfig::new("/nonexistent/uxplay", "x"));
        assert!(s.start().is_err());
        assert!(!s.is_running());
    }

    #[test]
    fn classifies_cli_and_windows_tray_binaries() {
        assert_eq!(classify_binary(Path::new("uxplay")), UxPlayKind::Cli);
        assert_eq!(classify_binary(Path::new("uxplay.exe")), UxPlayKind::Cli);
        assert_eq!(classify_binary(Path::new(r"C:\Tools\uxplay.exe")), UxPlayKind::Cli);
        assert_eq!(classify_binary(Path::new("uxplay-windows.exe")), UxPlayKind::WindowsStandalone);
        assert_eq!(classify_binary(Path::new("UxPlay-Windows.EXE")), UxPlayKind::WindowsStandalone);
        assert_eq!(classify_binary(Path::new("/opt/uxplay-windows")), UxPlayKind::WindowsStandalone);
    }

    #[test]
    fn windows_dirs_cover_msi_and_per_user_installs() {
        let dirs = windows_uxplay_dirs_from(
            Some(Path::new(r"C:\Program Files")),
            Some(Path::new(r"C:\Program Files (x86)")),
            Some(Path::new(r"C:\Program Files")),
            Some(Path::new(r"C:\Users\Ada\AppData\Local")),
        );
        assert_eq!(
            dirs,
            vec![
                PathBuf::from(r"C:\Program Files").join("uxplay-windows"),
                PathBuf::from(r"C:\Program Files (x86)").join("uxplay-windows"),
                PathBuf::from(r"C:\Users\Ada\AppData\Local").join("Programs").join("uxplay-windows"),
                PathBuf::from(r"C:\Users\Ada\AppData\Local").join("uxplay-windows"),
            ]
        );
    }

    fn touch(path: &Path) {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(path, b"").unwrap();
    }

    fn temp_root(label: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("zapcast-uxplay-{label}-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn windows_roots(cli_dir: PathBuf, tray_dir: PathBuf) -> SearchRoots {
        SearchRoots {
            near_exe: vec![],
            path_dirs: vec![],
            well_known: vec![],
            windows_dirs: vec![cli_dir, tray_dir],
            cli_name: "uxplay.exe",
            standalone_name: Some("uxplay-windows.exe"),
        }
    }

    #[test]
    fn finds_cli_uxplay_in_program_files() {
        let root = temp_root("pf");
        let pf = root.join("Program Files").join("uxplay-windows");
        touch(&pf.join("uxplay.exe"));
        let found = find_install_in(&windows_roots(pf.clone(), root.join("missing"))).unwrap();
        assert_eq!(found.kind, UxPlayKind::Cli);
        assert_eq!(found.path, pf.join("uxplay.exe"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn finds_tray_app_when_cli_is_absent() {
        let root = temp_root("tray");
        let local = root.join("AppData").join("Local").join("Programs").join("uxplay-windows");
        touch(&local.join("uxplay-windows.exe"));
        let found = find_install_in(&windows_roots(root.join("missing"), local.clone())).unwrap();
        assert_eq!(found.kind, UxPlayKind::WindowsStandalone);
        assert_eq!(found.path, local.join("uxplay-windows.exe"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prefers_cli_uxplay_over_tray_app() {
        let root = temp_root("prefer");
        let cli_dir = root.join("cli");
        let tray_dir = root.join("tray");
        touch(&cli_dir.join("uxplay.exe"));
        touch(&tray_dir.join("uxplay-windows.exe"));
        let found = find_install_in(&windows_roots(cli_dir.clone(), tray_dir)).unwrap();
        assert_eq!(found.kind, UxPlayKind::Cli);
        assert_eq!(found.path, cli_dir.join("uxplay.exe"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn standalone_binary_is_not_started_with_cli_args() {
        let root = temp_root("refuse");
        let exe = root.join("uxplay-windows.exe");
        touch(&exe);
        let s = Supervisor::new(UxPlayConfig::new(&exe, "x"));
        let err = s.start().unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert!(!s.is_running());
        let _ = std::fs::remove_dir_all(&root);
    }
}
