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
//!
//! On Windows, uxplay-windows 2.0 is a tray app: ZapCast writes a UxPlay startup file
//! and starts that executable with no UxPlay command line, and takes the pictures from
//! it through a named pipe so they show in ZapCast's own window. Classic `uxplay`
//! binaries still get options on argv and open their own window.
mod video_pipe;
mod windows_args;

pub use video_pipe::{AirPlayCodec, AirPlayVideo};

pub use windows_args::{
    apply_config, machine_arguments_override, merge_arguments, session_log_dirs, tasklist_reports_image,
    StandalonePaths,
};

use crossbeam_channel::{unbounded, Receiver, Sender};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
    /// Name of the pipes that carry the pictures to ZapCast; None shows UxPlay's window.
    pub video_pipe: Option<String>,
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
            video_pipe: None,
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
        if let Some(base) = &self.video_pipe {
            for v in ["-vp", &video_pipe::parser_option(base), "-vd", "identity", "-vs", "fakesink"] {
                a.push(v.to_string());
            }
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
    // ASCII only: `to_lowercase` can change the length, and `after` indexes the original.
    let low = l.to_ascii_lowercase();
    let after = |key: &str| -> Option<String> {
        let i = low.find(key)?;
        let v = l[i + key.len()..].trim().trim_matches(|c| c == '"' || c == '\'' || c == ':').trim().to_string();
        (!v.is_empty()).then_some(v)
    };
    if low.contains("open connections: 0") || low.contains("connection closed") || low.contains("client disconnected") || low.contains("teardown") || low.contains("lost connection with client") {
        AirPlayEvent::ClientDisconnected
    } else if low.contains("client identified as user-agent") {
        // The AirPlay version, not the device name.
        AirPlayEvent::Log(l.to_string())
    } else if low.contains("connection request from") {
        AirPlayEvent::ClientConnected { name: after("connection request from").map(|v| request_name(&v)) }
    } else if low.contains("client identified as") || low.contains("accepted ipv4 client") || low.contains("accepted ipv6 client") {
        AirPlayEvent::ClientConnected { name: after("client identified as") }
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

/// "Ann's iPhone (iPhone15,2) with deviceID = AA:BB:…" → "Ann's iPhone".
fn request_name(rest: &str) -> String {
    let name = rest.split(" with deviceID").next().unwrap_or(rest).trim();
    match name.rfind(" (") {
        Some(i) if name.ends_with(')') && i > 0 => name[..i].trim().to_string(),
        _ => name.to_string(),
    }
}

/// An iPhone opens short extra connections while it mirrors. Only the last one
/// closing means it left.
#[derive(Default)]
struct Connections(u32);

impl Connections {
    fn filter(&mut self, line: &str, ev: AirPlayEvent) -> AirPlayEvent {
        let low = line.to_ascii_lowercase();
        if low.contains("accepted ipv") {
            self.0 += 1;
        } else if low.contains("connection closed on socket") {
            self.0 = self.0.saturating_sub(1);
            if self.0 > 0 {
                return AirPlayEvent::Log(line.trim().to_string());
            }
        } else if low.contains("lost connection with client") {
            self.0 = 0;
        }
        ev
    }
}

/// Runs and restarts the UxPlay process.
pub struct Supervisor {
    cfg: UxPlayConfig,
    child: Arc<Mutex<Option<Child>>>,
    tx: Sender<AirPlayEvent>,
    rx: Receiver<AirPlayEvent>,
    /// Generation of the session-log tail; bumped on every start/stop so an old
    /// tail cannot keep reading after a restart.
    log_gen: Arc<AtomicU64>,
    /// Start and stop both run `taskkill` and wait. Serialize them so a kick
    /// cannot overlap a mode-switch shutdown.
    start_lock: Mutex<()>,
    video: Receiver<AirPlayVideo>,
    #[cfg(windows)]
    _pipes: Option<video_pipe::PipeServer>,
    /// The last thing UxPlay printed, to explain why it quit.
    last_line: Arc<Mutex<String>>,
}

impl Supervisor {
    pub fn new(#[allow(unused_mut)] mut cfg: UxPlayConfig) -> Self {
        let (tx, rx) = unbounded();
        #[allow(unused_variables)]
        let (video_tx, video) = unbounded();
        #[cfg(windows)]
        let pipes = (classify_binary(&cfg.binary) == UxPlayKind::WindowsStandalone)
            .then(|| {
                static NEXT: AtomicU64 = AtomicU64::new(0);
                let base = format!("zapcast-airplay-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
                match video_pipe::PipeServer::start(&base, video_tx) {
                    Ok(p) => {
                        cfg.video_pipe = Some(base);
                        Some(p)
                    }
                    Err(e) => {
                        log::warn!("AirPlay pictures stay in UxPlay's window: {e}");
                        None
                    }
                }
            })
            .flatten();
        Supervisor {
            cfg,
            child: Arc::new(Mutex::new(None)),
            tx,
            rx,
            log_gen: Arc::new(AtomicU64::new(0)),
            start_lock: Mutex::new(()),
            video,
            #[cfg(windows)]
            _pipes: pipes,
            last_line: Default::default(),
        }
    }

    pub fn events(&self) -> Receiver<AirPlayEvent> {
        self.rx.clone()
    }

    /// Mirror pictures, when [`Self::shows_video_in_zapcast`].
    pub fn video(&self) -> Receiver<AirPlayVideo> {
        self.video.clone()
    }

    /// False when UxPlay draws the mirror in a window of its own.
    pub fn shows_video_in_zapcast(&self) -> bool {
        self.cfg.video_pipe.is_some()
    }

    /// The last line UxPlay printed.
    pub fn last_line(&self) -> String {
        self.last_line.lock().unwrap().clone()
    }

    pub fn config(&self) -> &UxPlayConfig {
        &self.cfg
    }

    pub fn start(&self) -> std::io::Result<()> {
        let _guard = self.start_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.stop_locked();
        let standalone = classify_binary(&self.cfg.binary) == UxPlayKind::WindowsStandalone;
        let paths = if standalone {
            let applied = windows_args::apply_config(&self.cfg)?;
            if applied.machine_override {
                log::warn!(
                    "uxplay-windows is reading {}; ZapCast wrote {} but the machine-wide file wins",
                    applied.paths.machine_arguments.display(),
                    applied.written.path.display()
                );
            }
            // A leftover tray instance would swallow this launch and keep the old arguments.
            // uxplay-windows is single-instance: the new process then exits 0 at once.
            stop_standalone_instances()?;
            Some(applied.paths)
        } else {
            None
        };
        let mut child = spawn_uxplay(&self.cfg, standalone)?;
        if standalone {
            if let Err(err) = wait_until_alive(&mut child) {
                // The launch lost a race with a tray that had not finished exiting.
                // Kill that instance and start once more before reporting failure.
                if standalone_running() {
                    log::warn!("uxplay-windows exited while another tray instance was still running; retrying");
                    let _ = child.wait();
                    stop_standalone_instances()?;
                    child = spawn_uxplay(&self.cfg, true)?;
                    wait_until_alive(&mut child).map_err(|retry| start_failure(retry, paths.as_ref()))?;
                } else {
                    return Err(start_failure(err, paths.as_ref()));
                }
            }
        }
        let pid = child.id();
        {
            let connections = Arc::new(Mutex::new(Connections::default()));
            for stream in [child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>)].into_iter().flatten() {
                let (tx, connections, last) = (self.tx.clone(), connections.clone(), self.last_line.clone());
                std::thread::spawn(move || {
                    // Not `lines()`: Windows error texts are not always UTF-8.
                    for line in BufReader::new(stream).split(b'\n').map_while(Result::ok) {
                        let line = String::from_utf8_lossy(&line);
                        if !line.trim().is_empty() {
                            *last.lock().unwrap() = line.trim().to_string();
                            emit_line(&tx, &line, &mut connections.lock().unwrap());
                        }
                    }
                });
            }
        }
        if let Some(paths) = paths {
            let gen = self.log_gen.fetch_add(1, Ordering::Relaxed) + 1;
            spawn_log_tail(paths.log_dirs, pid, self.tx.clone(), self.log_gen.clone(), gen);
        }
        *self.child.lock().unwrap() = Some(child);
        let child = self.child.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(500));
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
        // The killed process cannot report that its client is gone.
        let _ = self.tx.send(AirPlayEvent::ClientDisconnected);
        self.start()
    }

    pub fn stop(&self) {
        let _guard = self.start_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.stop_locked();
    }

    fn stop_locked(&self) {
        self.log_gen.fetch_add(1, Ordering::Relaxed);
        if let Some(mut c) = self.child.lock().unwrap().take() {
            kill_child(&mut c, classify_binary(&self.cfg.binary) == UxPlayKind::WindowsStandalone);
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

fn emit_line(tx: &Sender<AirPlayEvent>, line: &str, connections: &mut Connections) {
    let ev = connections.filter(line, parse_line(line));
    if let AirPlayEvent::Log(l) = &ev {
        log::debug!("uxplay: {l}");
    } else {
        log::debug!("uxplay: {line} -> {ev:?}");
    }
    let _ = tx.send(ev);
}

fn spawn_uxplay(cfg: &UxPlayConfig, standalone: bool) -> std::io::Result<Child> {
    let mut cmd = Command::new(&cfg.binary);
    if !standalone {
        cmd.args(cfg.args());
    }
    // Newer uxplay-windows builds move their output to a session log, which is tailed too.
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null());
    if standalone {
        if let Some(paths) = StandalonePaths::from_env() {
            cmd.env("UXPLAYRC", windows_args::startup_path(&paths.user_arguments));
        }
    }
    if let Some(dir) = cfg.binary.parent() {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if !standalone {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
    }
    let child = cmd.spawn().map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", cfg.binary.display())))?;
    log::info!("started UxPlay {:?} (uxplay-windows: {standalone}, pid {})", cfg.binary, child.id());
    #[cfg(windows)]
    end_with_zapcast(&child);
    Ok(child)
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A console tool that must not flash a black window over the receiver.
#[cfg(windows)]
fn quiet(program: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new(program);
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

/// Windows ends UxPlay when ZapCast goes away, even in a crash. Left alone it would
/// stay in the iPhone's list with nobody showing the picture.
#[cfg(windows)]
fn end_with_zapcast(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::*;
    static JOB: OnceLock<Option<usize>> = OnceLock::new();
    let job = JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(None, None).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, std::ptr::from_ref(&info).cast(), std::mem::size_of_val(&info) as u32).ok()?;
        Some(job.0 as usize)
    });
    if let Some(job) = job {
        if let Err(e) = unsafe { AssignProcessToJobObject(HANDLE(*job as _), HANDLE(child.as_raw_handle())) } {
            log::warn!("UxPlay is not tied to ZapCast: {e}");
        }
    }
}

fn wait_until_alive(child: &mut Child) -> std::io::Result<()> {
    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            return Err(std::io::Error::new(std::io::ErrorKind::Other, format!("uxplay-windows exited immediately ({status})")));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

fn start_failure(err: std::io::Error, paths: Option<&StandalonePaths>) -> std::io::Error {
    let Some(paths) = paths else { return err };
    let Some(log) = windows_args::newest_session_log(&paths.log_dirs) else { return err };
    let Some(tail) = windows_args::log_tail(&log, 1500) else { return err };
    std::io::Error::new(err.kind(), format!("{err}; {}", tail))
}

fn kill_child(child: &mut Child, tree: bool) {
    #[cfg(windows)]
    if tree {
        let _ = quiet("taskkill").args(["/F", "/T", "/PID", &child.id().to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    let _ = tree;
    let _ = child.kill();
    let _ = child.wait();
}

/// End any uxplay-windows tray already running in this session so a restart
/// picks up the arguments.txt ZapCast just wrote.
fn stop_standalone_instances() -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let _ = quiet("taskkill").args(["/F", "/T", "/IM", "uxplay-windows.exe"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if !standalone_running() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if standalone_running() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "uxplay-windows is still running after taskkill",
            ));
        }
    }
    Ok(())
}

/// True when this session still has `uxplay-windows.exe`.
fn standalone_running() -> bool {
    #[cfg(windows)]
    {
        let Ok(output) = quiet("tasklist")
            .args(["/FI", "IMAGENAME eq uxplay-windows.exe", "/NH"])
            .output()
        else {
            // A failed probe must not look like "already gone": spawning now
            // would hit the single-instance lock and the new process would exit.
            return true;
        };
        windows_args::tasklist_reports_image(&output.stdout, "uxplay-windows.exe")
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn spawn_log_tail(log_dirs: Vec<PathBuf>, pid: u32, tx: Sender<AirPlayEvent>, gen: Arc<AtomicU64>, expect: u64) {
    std::thread::spawn(move || {
        let mut file: Option<std::fs::File> = None;
        let mut pending = String::new();
        let mut connections = Connections::default();
        while gen.load(Ordering::Relaxed) == expect {
            if file.is_none() {
                if let Some(path) = windows_args::find_log_for_pid_in(&log_dirs, pid) {
                    file = std::fs::File::open(path).ok();
                }
            }
            if let Some(f) = file.as_mut() {
                let mut buf = [0u8; 4096];
                match f.read(&mut buf) {
                    Ok(0) => {}
                    Ok(n) => {
                        pending.push_str(&String::from_utf8_lossy(&buf[..n]));
                        while let Some(i) = pending.find('\n') {
                            let line = pending[..i].trim_end_matches('\r').to_string();
                            pending.replace_range(..=i, "");
                            if !line.is_empty() {
                                emit_line(&tx, &line, &mut connections);
                            }
                        }
                    }
                    Err(_) => {
                        let _ = f.seek(SeekFrom::End(0));
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    });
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

    pub fn is_windows_standalone(&self) -> bool {
        self.kind == UxPlayKind::WindowsStandalone
    }
}

/// How the first-run checklist and settings should treat AirPlay on this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AirPlaySupport {
    /// The person turned AirPlay off.
    Off,
    /// AirPlay is on, but neither `uxplay` nor `uxplay-windows` was found.
    Missing,
    /// Classic CLI UxPlay; ZapCast starts it with command-line options.
    Cli,
    /// uxplay-windows 2.0; ZapCast writes `arguments.txt` and starts the tray app.
    WindowsStandalone,
}

impl AirPlaySupport {
    pub fn is_ready(self) -> bool {
        matches!(self, AirPlaySupport::Cli | AirPlaySupport::WindowsStandalone)
    }
}

pub fn airplay_support(airplay_enabled: bool, install: Option<&UxPlayInstall>) -> AirPlaySupport {
    if !airplay_enabled {
        return AirPlaySupport::Off;
    }
    match install.map(|i| i.kind) {
        Some(UxPlayKind::Cli) => AirPlaySupport::Cli,
        Some(UxPlayKind::WindowsStandalone) => AirPlaySupport::WindowsStandalone,
        None => AirPlaySupport::Missing,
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
/// A CLI copy still wins when both are installed, so existing command-line setups keep working.
pub fn find_install() -> Option<UxPlayInstall> {
    find_install_in(&current_search_roots())
}

/// Any AirPlay receiver ZapCast can start: CLI `uxplay` or uxplay-windows 2.0.
pub fn find_uxplay() -> Option<PathBuf> {
    find_install().map(|i| i.path)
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

    /// Lines captured from uxplay-windows 2.0.0.1736 (UxPlay 1.73.6).
    #[test]
    fn a_real_session_gives_the_device_name_and_one_disconnect() {
        let mut c = Connections::default();
        let mut run = |l: &str| c.filter(l, parse_line(l));
        run("Accepted IPv4 client on socket 12868, port 7101");
        assert_eq!(
            run("connection request from Jerry 的 iPhone (iPhone15,2) with deviceID = AA:BB:CC:DD:EE:01"),
            AirPlayEvent::ClientConnected { name: Some("Jerry 的 iPhone".into()) }
        );
        assert!(matches!(run("Client identified as User-Agent: AirPlay/775.3.1"), AirPlayEvent::Log(_)));
        assert_eq!(run("raop_rtp_mirror starting mirroring"), AirPlayEvent::MirrorStarted);
        run("Accepted IPv4 client on socket 12900, port 7101");
        assert!(matches!(run("Connection closed on socket 12900"), AirPlayEvent::Log(_)));
        assert_eq!(run("Connection closed on socket 12868"), AirPlayEvent::ClientDisconnected);
        assert_eq!(run("*** ERROR lost connection with client (network problem?)"), AirPlayEvent::ClientDisconnected);
        assert_eq!(parse_line("connection request from İpek’in iPad’i (iPad13,4) with deviceID = 1"), AirPlayEvent::ClientConnected { name: Some("İpek’in iPad’i".into()) });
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
    fn standalone_is_ready_support() {
        let tray = UxPlayInstall { path: PathBuf::from("uxplay-windows.exe"), kind: UxPlayKind::WindowsStandalone };
        let cli = UxPlayInstall { path: PathBuf::from("uxplay.exe"), kind: UxPlayKind::Cli };
        assert_eq!(airplay_support(true, Some(&tray)), AirPlaySupport::WindowsStandalone);
        assert!(airplay_support(true, Some(&tray)).is_ready());
        assert_eq!(airplay_support(true, Some(&cli)), AirPlaySupport::Cli);
        assert_eq!(airplay_support(true, None), AirPlaySupport::Missing);
        assert_eq!(airplay_support(false, Some(&tray)), AirPlaySupport::Off);
        assert!(!airplay_support(true, None).is_ready());
    }

    #[cfg(unix)]
    #[test]
    fn standalone_start_writes_arguments_and_stays_running() {
        let root = temp_root("tray-start");
        let exe = root.join("uxplay-windows");
        write_sleeper(&exe);
        let appdata = root.join("Roaming");
        let local = root.join("Local");
        let program_data = root.join("ProgramData");
        let _guard = EnvGuard::set(&[
            ("APPDATA", appdata.as_os_str()),
            ("LOCALAPPDATA", local.as_os_str()),
            ("ProgramData", program_data.as_os_str()),
        ]);
        let mut cfg = UxPlayConfig::new(&exe, "客廳電視 ZapCast");
        cfg.pin = Some("1357".into());
        let s = Supervisor::new(cfg);
        s.start().expect("tray app should start");
        assert!(s.is_running());
        let args = std::fs::read_to_string(appdata.join("leapbtw").join("uxplay-windows").join("zapcast.uxplayrc")).unwrap();
        assert!(args.contains(r#"n "客廳電視 ZapCast""#), "{args}");
        assert!(args.contains(r#"pin "1357""#), "{args}");
        s.stop();
        assert!(!s.is_running());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn standalone_immediate_exit_is_reported_as_start_failure() {
        let root = temp_root("tray-exit");
        let exe = root.join("uxplay-windows");
        std::fs::write(&exe, "#!/bin/sh\nexit 1\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mut perm = std::fs::metadata(&exe).unwrap().permissions();
        perm.set_mode(0o755);
        std::fs::set_permissions(&exe, perm).unwrap();
        let appdata = root.join("Roaming");
        let local = root.join("Local");
        let program_data = root.join("ProgramData");
        let log_dir = local.join("uxplay-windows").join("logs");
        std::fs::create_dir_all(&log_dir).unwrap();
        std::fs::write(log_dir.join("uxplay-20261221-010203-000-1-abcd.log"), b"SELF-TEST ERROR: missing dnssd.dll\n").unwrap();
        let _guard = EnvGuard::set(&[
            ("APPDATA", appdata.as_os_str()),
            ("LOCALAPPDATA", local.as_os_str()),
            ("ProgramData", program_data.as_os_str()),
        ]);
        let s = Supervisor::new(UxPlayConfig::new(&exe, "Desk"));
        let err = s.start().expect_err("an immediate exit must fail the start");
        let message = err.to_string();
        assert!(message.contains("exited immediately"), "{message}");
        assert!(message.contains("missing dnssd.dll"), "{message}");
        assert!(!s.is_running());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    fn write_sleeper(path: &Path) {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(path, "#!/bin/sh\nexec sleep 30\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mut perm = std::fs::metadata(path).unwrap().permissions();
        perm.set_mode(0o755);
        std::fs::set_permissions(path, perm).unwrap();
    }

    #[cfg(unix)]
    struct EnvGuard {
        prev: Vec<(String, Option<std::ffi::OsString>)>,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    #[cfg(unix)]
    impl EnvGuard {
        fn set(pairs: &[(&str, &std::ffi::OsStr)]) -> Self {
            static LOCK: Mutex<()> = Mutex::new(());
            let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut prev = Vec::new();
            for (k, v) in pairs {
                prev.push(((*k).to_string(), std::env::var_os(k)));
                std::env::set_var(k, v);
            }
            EnvGuard { prev, _lock: lock }
        }
    }

    #[cfg(unix)]
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (k, v) in self.prev.drain(..) {
                match v {
                    Some(val) => std::env::set_var(&k, val),
                    None => std::env::remove_var(&k),
                }
            }
        }
    }
}
