//! Helps people get UxPlay (the AirPlay receiver ZapCast runs as a separate process).
//! macOS and Linux can install it from their package manager with one click; on Windows
//! the usual package is uxplay-windows, so we open its download page and show the steps.
use std::process::Command;
use std::sync::{Arc, Mutex};

/// UxPlay's official project page, which has the build guide for each platform.
pub const GUIDE_URL: &str = "https://github.com/FDH2/UxPlay";

/// Latest uxplay-windows installer and portable zip.
pub const WINDOWS_DOWNLOAD_URL: &str = "https://github.com/leapbtw/uxplay-windows/releases/latest";

#[derive(Clone, Debug, Default, PartialEq)]
pub enum InstallState {
    #[default]
    Idle,
    Running,
    Done(Result<(), String>),
}

/// The command that installs UxPlay on this machine, if there is a package manager for it.
pub fn install_command() -> Option<(String, Vec<String>)> {
    let has = |p: &str| find_program(p).is_some();
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    if cfg!(target_os = "macos") {
        if let Some(brew) = find_program("brew") {
            // Plain "brew" when it is on PATH; the full path when only Homebrew's own folder has it.
            let name = if which("brew") { "brew".to_string() } else { brew.display().to_string() };
            return Some((name, v(&["install", "uxplay"])));
        }
    }
    if cfg!(target_os = "linux") && has("pkexec") {
        if has("apt-get") {
            return Some(("pkexec".into(), v(&["apt-get", "install", "-y", "uxplay"])));
        }
        if has("dnf") {
            return Some(("pkexec".into(), v(&["dnf", "install", "-y", "uxplay"])));
        }
        if has("pacman") {
            return Some(("pkexec".into(), v(&["pacman", "-S", "--noconfirm", "uxplay"])));
        }
    }
    None
}

pub fn command_text(cmd: &(String, Vec<String>)) -> String {
    std::iter::once(cmd.0.clone()).chain(cmd.1.iter().cloned()).collect::<Vec<_>>().join(" ")
}

/// Run the install command in the background; the state moves to Done when it ends.
pub fn start_install(cmd: (String, Vec<String>), state: Arc<Mutex<InstallState>>, ctx: eframe::egui::Context) {
    *state.lock().unwrap() = InstallState::Running;
    std::thread::spawn(move || {
        let res = Command::new(&cmd.0).args(&cmd.1).output();
        let out = match res {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr);
                let last = err.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("").to_string();
                Err(if last.is_empty() { format!("exit {}", o.status) } else { last })
            }
            Err(e) => Err(e.to_string()),
        };
        *state.lock().unwrap() = InstallState::Done(out);
        ctx.request_repaint();
    });
}

fn which(prog: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|d| d.join(prog).is_file()))
        .unwrap_or(false)
}

/// A program on PATH or in the folders Homebrew and Linux packages use.
fn find_program(prog: &str) -> Option<std::path::PathBuf> {
    let on_path = std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).map(|d| d.join(prog)).find(|p| p.is_file()));
    on_path.or_else(|| zapcast_airplay::well_known_dirs().iter().map(|d| std::path::Path::new(d).join(prog)).find(|p| p.is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn command_text_joins_args() {
        let c = ("brew".to_string(), vec!["install".to_string(), "uxplay".to_string()]);
        assert_eq!(command_text(&c), "brew install uxplay");
    }
    #[test]
    fn windows_has_no_one_click_install() {
        if cfg!(windows) {
            assert!(install_command().is_none());
        }
    }

    #[test]
    fn windows_download_points_at_latest_release() {
        assert_eq!(WINDOWS_DOWNLOAD_URL, "https://github.com/leapbtw/uxplay-windows/releases/latest");
    }
}
