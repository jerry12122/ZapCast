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
use std::path::PathBuf;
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
        let mut cmd = Command::new(&self.cfg.binary);
        cmd.args(self.cfg.args()).stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null());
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

/// Look for `uxplay` next to the ZapCast executable, then on PATH, then where
/// Homebrew and Linux packages put programs (an app opened from Finder or a desktop
/// menu may not have those folders on its PATH).
pub fn find_uxplay() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "uxplay.exe" } else { "uxplay" };
    if let Ok(me) = std::env::current_exe() {
        for dir in [me.parent().map(|p| p.join("uxplay")), me.parent().map(|p| p.to_path_buf())].into_iter().flatten() {
            let p = dir.join(exe);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let on_path = std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).map(|d| d.join(exe)).find(|p| p.is_file()));
    on_path.or_else(|| well_known_dirs().iter().map(|d| PathBuf::from(d).join(exe)).find(|p| p.is_file()))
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
}
