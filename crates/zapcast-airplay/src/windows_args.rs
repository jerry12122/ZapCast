//! uxplay-windows 2.0 reads UxPlay options from `arguments.txt` instead of argv.
//! ZapCast writes the device name, PIN and its usual quality flags into the
//! per-user file, and leaves any extra options the person already put there.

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
    pub log_dir: PathBuf,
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
        let log_root = local_app_data
            .map(Path::to_path_buf)
            .or_else(|| appdata.map(Path::to_path_buf))?;
        Some(StandalonePaths {
            user_arguments,
            machine_arguments: machine_root.join("uxplay-windows").join("arguments.txt"),
            log_dir: log_root.join("uxplay-windows").join("logs"),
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

/// True when `%ProgramData%\uxplay-windows\arguments.txt` is present.
pub fn machine_arguments_override() -> bool {
    StandalonePaths::from_env().is_some_and(|p| p.machine_overrides_user())
}

/// Merge ZapCast's options into an existing arguments.txt body.
pub fn merge_arguments(existing: &str, cfg: &UxPlayConfig) -> String {
    let kept = strip_managed(&split_command(existing));
    let mut args = cfg.args();
    args.extend(kept);
    join_command(&args)
}

/// Write the merged user arguments file. Creates the folder if needed.
pub fn write_user_arguments(path: &Path, cfg: &UxPlayConfig) -> std::io::Result<WriteOutcome> {
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let merged = merge_arguments(&existing, cfg);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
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

/// Newest session log whose name contains `-{pid}-`.
pub fn find_log_for_pid(log_dir: &Path, pid: u32) -> Option<PathBuf> {
    let needle = format!("-{pid}-");
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let entries = std::fs::read_dir(log_dir).ok()?;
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
    best.map(|(_, p)| p)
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
    fn quotes_device_names_that_contain_spaces() {
        let merged = merge_arguments("", &cfg("客廳電視 ZapCast", None));
        assert!(merged.contains(r#"-n "客廳電視 ZapCast""#), "{merged}");
        assert!(merged.contains("-nh"), "{merged}");
        assert!(!merged.contains("-pin"), "{merged}");
        let parsed = split_command(&merged);
        let n = parsed.iter().position(|a| a == "-n").unwrap();
        assert_eq!(parsed[n + 1], "客廳電視 ZapCast");
    }

    #[test]
    fn pin_on_writes_pin_and_register_file_pin_off_removes_them() {
        let on = merge_arguments(
            "-n old -nh -pin 0000 -reg old.txt -p 7000",
            &cfg("Desk", Some("1234")),
        );
        assert!(on.contains("-pin 1234"), "{on}");
        assert!(on.contains("uxplay-register.txt"), "{on}");
        assert!(!on.contains("-pin 0000"), "{on}");
        assert!(on.contains("-p 7000"), "{on}");

        let off = merge_arguments(&on, &cfg("Desk", None));
        assert!(!off.contains("-pin"), "{off}");
        assert!(!off.contains("-reg"), "{off}");
        assert!(off.contains("-p 7000"), "{off}");
    }

    #[test]
    fn keeps_custom_arguments_and_replaces_managed_ones() {
        let existing = r#"-n uxplay-windows -nh -vs d3d11videosink -fps 30 -p 7100"#;
        let merged = merge_arguments(existing, &cfg("Studio PC", Some("9876")));
        let parsed = split_command(&merged);
        assert_eq!(parsed.iter().filter(|a| *a == "-n").count(), 1);
        let fps = parsed.iter().position(|a| a == "-fps").unwrap();
        assert_eq!(parsed[fps + 1], "60");
        assert!(
            parsed
                .windows(2)
                .any(|w| w[0] == "-vs" && w[1] == "d3d11videosink"),
            "{merged}"
        );
        assert!(
            parsed.windows(2).any(|w| w[0] == "-p" && w[1] == "7100"),
            "{merged}"
        );
        assert!(!parsed.iter().any(|a| a == "uxplay-windows"), "{merged}");
        assert!(!parsed.iter().any(|a| a == "30"), "{merged}");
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
        assert!(!paths.machine_overrides_user());

        let result =
            apply_config_at(&cfg("Office ZapCast", Some("2468")), Some(paths.clone())).unwrap();
        assert!(!result.machine_override);
        let body = std::fs::read_to_string(&paths.user_arguments).unwrap();
        assert!(body.contains(r#"-n "Office ZapCast""#), "{body}");
        assert!(body.contains("-pin 2468"), "{body}");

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
        let found = find_log_for_pid(&root, 4242).unwrap();
        assert!(found.ends_with("uxplay-20261220-150100-000-4242-ffff.log"));
        assert!(find_log_for_pid(&root, 9999).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
