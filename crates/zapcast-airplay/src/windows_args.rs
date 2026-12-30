//! uxplay-windows 2.0 reads UxPlay options from `arguments.txt` instead of argv.
//!
//! The released build (2.0.0.1736) splits that file on every space and does not know
//! quotes: a device name with a space makes it exit at once. So ZapCast's options go
//! into UxPlay's own startup file, which does support quotes (`UXPLAYRC`), and
//! `arguments.txt` only keeps the extra options the person put there.

use crate::UxPlayConfig;
use std::path::{Path, PathBuf};

/// Options ZapCast owns. Anything else in the file is kept.
const MANAGED_FLAGS: &[&str] = &["-nh", "-h265"];
const MANAGED_VALUES: &[&str] = &["-n", "-pin", "-reg", "-fps", "-s", "-vsync"];

/// Where uxplay-windows looks for arguments and session logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandalonePaths {
    pub user_arguments: PathBuf,
    pub machine_arguments: PathBuf,
    /// Primary session-log folder. `sessionlog.cpp` writes here before Qt has an
    /// organization name: `GenericDataLocation/uxplay-windows/logs`, which on
    /// Windows is `%LOCALAPPDATA%\uxplay-windows\logs`.
    pub log_dir: PathBuf,
    /// Primary folder first, then the `leapbtw` layouts a later Qt path lookup
    /// could use. Connection status reads whichever folder actually has the log.
    pub log_dirs: Vec<PathBuf>,
}

impl StandalonePaths {
    pub fn from_env() -> Option<Self> {
        Self::from_roots(
            env_path(&["APPDATA", "AppData"]).as_deref(),
            env_path(&["ProgramData", "PROGRAMDATA"]).as_deref(),
            env_path(&["LOCALAPPDATA", "LocalAppData"]).as_deref(),
        )
    }

    pub fn from_roots(
        appdata: Option<&Path>,
        program_data: Option<&Path>,
        local_app_data: Option<&Path>,
    ) -> Option<Self> {
        let user_arguments = appdata?
            .join("leapbtw")
            .join("uxplay-windows")
            .join("arguments.txt");
        let machine_root = program_data
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        let log_dirs = session_log_dirs(appdata, local_app_data);
        let log_dir = log_dirs.first()?.clone();
        Some(StandalonePaths {
            user_arguments,
            machine_arguments: machine_root.join("uxplay-windows").join("arguments.txt"),
            log_dir,
            log_dirs,
        })
    }

    /// True when the machine-wide file exists. uxplay-windows then ignores the user file.
    pub fn machine_overrides_user(&self) -> bool {
        self.machine_arguments.is_file()
    }
}

fn env_path(keys: &[&str]) -> Option<PathBuf> {
    keys.iter()
        .find_map(|k| std::env::var_os(k).map(PathBuf::from))
}

/// Session-log folders to search, most likely first.
///
/// `leapbtw/uxplay-windows` `sessionlog.cpp` starts the log before
/// `QApplication` and before `setOrganizationName("leapbtw")`, and it asks for
/// `QStandardPaths::GenericDataLocation`. On Windows that is
/// `%LOCALAPPDATA%`, so the live files are
/// `%LOCALAPPDATA%\uxplay-windows\logs\uxplay-<utc>-<pid>-<id>.log`.
/// `AppDataLocation` (`%APPDATA%\leapbtw\uxplay-windows`) is the arguments
/// file, not the session log. The other folders are fallbacks.
pub fn session_log_dirs(appdata: Option<&Path>, local_app_data: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push = |path: PathBuf| {
        if !dirs.iter().any(|seen| seen == &path) {
            dirs.push(path);
        }
    };
    if let Some(local) = local_app_data {
        push(local.join("uxplay-windows").join("logs"));
        push(local.join("leapbtw").join("uxplay-windows").join("logs"));
    }
    if let Some(roaming) = appdata {
        push(roaming.join("leapbtw").join("uxplay-windows").join("logs"));
        push(roaming.join("uxplay-windows").join("logs"));
    }
    dirs
}

/// True when `tasklist` output names `image`. The bytes are searched directly
/// because a Chinese Windows console writes the rest of the line in the OEM
/// code page, and `String::from_utf8` would then miss a process that is running.
pub fn tasklist_reports_image(stdout: &[u8], image: &str) -> bool {
    let needle = image.as_bytes();
    if needle.is_empty() || stdout.len() < needle.len() {
        return false;
    }
    stdout
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

/// True when `%ProgramData%\uxplay-windows\arguments.txt` is present.
pub fn machine_arguments_override() -> bool {
    StandalonePaths::from_env().is_some_and(|p| p.machine_overrides_user())
}

/// The arguments.txt body with ZapCast's options taken out: UxPlay reads this file
/// after the startup file, so an old name or PIN left here would win.
pub fn merge_arguments(existing: &str) -> String {
    let mut args = vec!["-nh".to_string()];
    args.extend(strip_managed(&split_command(existing)));
    join_command(&args)
}

/// UxPlay startup file: one option per line without its dash, values in quotes.
pub fn startup_file(args: &[String]) -> String {
    let mut out = String::new();
    let mut args = args.iter().peekable();
    while let Some(option) = args.next() {
        out.push_str(option.strip_prefix('-').unwrap_or(option));
        while let Some(value) = args.next_if(|a| !a.starts_with('-')) {
            let clean: String = value.chars().filter(|c| !c.is_control()).map(|c| if c == '"' { '\'' } else { c }).collect();
            out.push_str(&format!(" \"{clean}\""));
        }
        out.push('\n');
    }
    out
}

/// ZapCast's UxPlay startup file, next to `arguments.txt`.
pub fn startup_path(user_arguments: &Path) -> PathBuf {
    user_arguments.with_file_name("zapcast.uxplayrc")
}

/// Write the startup file and the merged user arguments file. Creates the folder if needed.
pub fn write_user_arguments(path: &Path, cfg: &UxPlayConfig) -> std::io::Result<WriteOutcome> {
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let merged = merge_arguments(&existing);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(startup_path(path), startup_file(&cfg.args()))?;
    std::fs::write(path, format!("{merged}\n"))?;
    Ok(WriteOutcome {
        path: path.to_path_buf(),
        contents: merged,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteOutcome {
    pub path: PathBuf,
    pub contents: String,
}

/// Apply ZapCast settings to the live uxplay-windows arguments file.
pub fn apply_config(cfg: &UxPlayConfig) -> std::io::Result<ApplyResult> {
    apply_config_at(cfg, StandalonePaths::from_env())
}

pub fn apply_config_at(
    cfg: &UxPlayConfig,
    paths: Option<StandalonePaths>,
) -> std::io::Result<ApplyResult> {
    let Some(paths) = paths else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "APPDATA is not set, cannot write uxplay-windows arguments.txt",
        ));
    };
    let written = write_user_arguments(&paths.user_arguments, cfg)?;
    Ok(ApplyResult {
        written,
        machine_override: paths.machine_overrides_user(),
        paths,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyResult {
    pub written: WriteOutcome,
    pub machine_override: bool,
    pub paths: StandalonePaths,
}

/// Split a command line the way `QProcess::splitCommand` does: whitespace
/// separates tokens, quotes keep spaces, backslash escapes the next character.
pub fn split_command(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut chars = input.chars().peekable();
    let mut in_quote = false;
    let mut saw_token = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                saw_token = true;
                if let Some(next) = chars.next() {
                    cur.push(next);
                } else {
                    cur.push('\\');
                }
            }
            '"' => {
                saw_token = true;
                in_quote = !in_quote;
            }
            c if c.is_whitespace() && !in_quote => {
                if saw_token {
                    args.push(std::mem::take(&mut cur));
                    saw_token = false;
                }
            }
            c => {
                saw_token = true;
                cur.push(c);
            }
        }
    }
    if saw_token {
        args.push(cur);
    }
    args
}

pub fn join_command(args: &[String]) -> String {
    args.iter()
        .map(|a| quote_arg(a))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote_arg(arg: &str) -> String {
    if arg.is_empty()
        || arg
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '\\')
    {
        let mut out = String::from("\"");
        for c in arg.chars() {
            if c == '"' || c == '\\' {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('"');
        out
    } else {
        arg.to_string()
    }
}

fn strip_managed(args: &[String]) -> Vec<String> {
    let mut kept = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if MANAGED_FLAGS.iter().any(|f| *f == arg) {
            i += 1;
            continue;
        }
        if MANAGED_VALUES.iter().any(|f| *f == arg) {
            i += 1;
            if i < args.len() && !args[i].starts_with('-') {
                i += 1;
            }
            continue;
        }
        kept.push(arg.clone());
        i += 1;
    }
    kept
}

/// Search every candidate log folder for this process id.
pub fn find_log_for_pid_in(log_dirs: &[PathBuf], pid: u32) -> Option<PathBuf> {
    let needle = format!("-{pid}-");
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for log_dir in log_dirs {
        let Ok(entries) = std::fs::read_dir(log_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !(name.starts_with("uxplay-") && name.ends_with(".log") && name.contains(&needle)) {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(t, _)| modified >= *t) {
                best = Some((modified, path));
            }
        }
    }
    best.map(|(_, path)| path)
}

/// Newest `uxplay-*.log` in the candidate folders, used when a launch fails
/// before ZapCast knows which process id wrote the file.
pub fn newest_session_log(log_dirs: &[PathBuf]) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for log_dir in log_dirs {
        let Ok(entries) = std::fs::read_dir(log_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !(name.starts_with("uxplay-") && name.ends_with(".log")) {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(t, _)| modified >= *t) {
                best = Some((modified, path));
            }
        }
    }
    best.map(|(_, path)| path)
}

/// Last part of a session log, collapsed to one line for the AirPlay status.
pub fn log_tail(path: &Path, max_bytes: usize) -> Option<String> {
    let data = std::fs::read(path).ok()?;
    let start = data.len().saturating_sub(max_bytes);
    let text = String::from_utf8_lossy(&data[start..]);
    let line = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" | ");
    (!line.is_empty()).then_some(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UxPlayConfig;

    fn cfg(name: &str, pin: Option<&str>) -> UxPlayConfig {
        let mut c = UxPlayConfig::new("uxplay-windows.exe", name);
        c.pin = pin.map(str::to_string);
        c.register_file =
            pin.map(|_| PathBuf::from(r"C:\Users\Ada\AppData\Roaming\ZapCast\uxplay-register.txt"));
        c
    }

    #[test]
    fn startup_file_quotes_names_and_paths() {
        let body = startup_file(&cfg("客廳 \"大\" 電視", Some("1234")).args());
        assert!(body.starts_with("n \"客廳 '大' 電視\"\nnh\n"), "{body}");
        assert!(body.contains("pin \"1234\"\n"), "{body}");
        assert!(body.contains("reg \"C:\\Users\\Ada\\AppData\\Roaming\\ZapCast\\uxplay-register.txt\"\n"), "{body}");
        assert!(body.contains("h265\ns \"3840x2160\"\n"), "{body}");
    }

    /// What earlier ZapCast versions wrote there makes the released uxplay-windows exit.
    #[test]
    fn arguments_file_keeps_only_the_persons_options() {
        let old = r#"-n "JERRY-FXG ZapCast" -nh -pin 0000 -reg old.txt -fps 60 -h265 -s 3840x2160 -vsync no -vs d3d11videosink -p 7100"#;
        assert_eq!(merge_arguments(old), "-nh -vs d3d11videosink -p 7100");
        assert_eq!(merge_arguments(""), "-nh");
    }

    #[test]
    fn writes_user_file_and_detects_programdata_override() {
        let root = std::env::temp_dir().join(format!(
            "zapcast-uxplay-args-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let appdata = root.join("Roaming");
        let program_data = root.join("ProgramData");
        let local = root.join("Local");
        let paths =
            StandalonePaths::from_roots(Some(&appdata), Some(&program_data), Some(&local)).unwrap();
        assert_eq!(
            paths.user_arguments,
            appdata
                .join("leapbtw")
                .join("uxplay-windows")
                .join("arguments.txt")
        );
        assert_eq!(
            paths.log_dir,
            local.join("uxplay-windows").join("logs"),
            "sessionlog.cpp uses GenericDataLocation, which is LocalAppData, before the leapbtw organization name exists"
        );
        assert!(paths
            .log_dirs
            .iter()
            .any(|dir| dir == &local.join("leapbtw").join("uxplay-windows").join("logs")));
        assert!(!paths.machine_overrides_user());

        let result =
            apply_config_at(&cfg("Office ZapCast", Some("2468")), Some(paths.clone())).unwrap();
        assert!(!result.machine_override);
        assert_eq!(std::fs::read_to_string(&paths.user_arguments).unwrap(), "-nh\n");
        let body = std::fs::read_to_string(startup_path(&paths.user_arguments)).unwrap();
        assert!(body.contains(r#"n "Office ZapCast""#), "{body}");
        assert!(body.contains(r#"pin "2468""#), "{body}");

        std::fs::create_dir_all(paths.machine_arguments.parent().unwrap()).unwrap();
        std::fs::write(&paths.machine_arguments, "-n machine -nh\n").unwrap();
        assert!(paths.machine_overrides_user());
        let again = apply_config_at(&cfg("Office ZapCast", None), Some(paths.clone())).unwrap();
        assert!(again.machine_override);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn split_and_join_round_trip_quoted_values() {
        let args = split_command(r#"-n "Living Room" -nh -vs d3d11videosink"#);
        assert_eq!(
            args,
            vec!["-n", "Living Room", "-nh", "-vs", "d3d11videosink"]
        );
        assert_eq!(
            join_command(&args),
            r#"-n "Living Room" -nh -vs d3d11videosink"#
        );
    }

    #[test]
    fn finds_session_log_by_pid() {
        let root = std::env::temp_dir().join(format!(
            "zapcast-uxplay-log-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("uxplay-20261220-150000-000-1111-abcd.log"),
            b"old",
        )
        .unwrap();
        std::fs::write(
            root.join("uxplay-20261220-150100-000-4242-ffff.log"),
            b"new",
        )
        .unwrap();
        std::fs::write(root.join("other.log"), b"no").unwrap();
        let found = find_log_for_pid_in(&[root.clone()], 4242).unwrap();
        assert!(found.ends_with("uxplay-20261220-150100-000-4242-ffff.log"));
        assert!(find_log_for_pid_in(&[root.clone()], 9999).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn session_log_dirs_prefer_local_app_data_without_leapbtw() {
        let local = Path::new(r"C:\Users\Ada\AppData\Local");
        let roaming = Path::new(r"C:\Users\Ada\AppData\Roaming");
        let dirs = session_log_dirs(Some(roaming), Some(local));
        assert_eq!(dirs[0], local.join("uxplay-windows").join("logs"));
        assert!(dirs.contains(&local.join("leapbtw").join("uxplay-windows").join("logs")));
        assert!(dirs.contains(&roaming.join("leapbtw").join("uxplay-windows").join("logs")));
    }

    #[test]
    fn tasklist_match_survives_a_non_utf8_console_line() {
        let mut raw = vec![0xD7, 0xCA, 0xD1, 0xB6, b'\r', b'\n'];
        raw.extend_from_slice(b"uxplay-windows.exe           4321 Console                    1     12,345 K\r\n");
        assert!(std::str::from_utf8(&raw).is_err());
        assert!(tasklist_reports_image(&raw, "uxplay-windows.exe"));
        assert!(!tasklist_reports_image(
            b"INFO: No tasks are running which match the specified criteria.\r\n",
            "uxplay-windows.exe"
        ));
    }

    #[test]
    fn finds_a_session_log_in_a_fallback_folder() {
        let root = std::env::temp_dir().join(format!(
            "zapcast-uxplay-log-fallback-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let primary = root.join("primary");
        let fallback = root.join("leapbtw").join("uxplay-windows").join("logs");
        std::fs::create_dir_all(&primary).unwrap();
        std::fs::create_dir_all(&fallback).unwrap();
        std::fs::write(
            fallback.join("uxplay-20261221-010203-000-7777-abcd.log"),
            b"Session started.\nAirPlay server started.\n",
        )
        .unwrap();
        let found = find_log_for_pid_in(&[primary, fallback.clone()], 7777).unwrap();
        assert!(found.starts_with(&fallback));
        let tail = log_tail(&found, 200).unwrap();
        assert!(tail.contains("AirPlay server started."), "{tail}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
