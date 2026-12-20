//! Log rotation: keep the previous run so a crash log is not truncated away.
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

pub const LOG_NAME: &str = "zapcast.log";
pub const PREV_LOG_NAME: &str = "zapcast.prev.log";

pub fn log_path(dir: &Path) -> PathBuf {
    dir.join(LOG_NAME)
}

pub fn prev_log_path(dir: &Path) -> PathBuf {
    dir.join(PREV_LOG_NAME)
}

/// Move `zapcast.log` to `zapcast.prev.log` (replacing any older previous log)
/// and open a fresh current log. If rename fails (file still locked), copy then
/// truncate so startup still gets a writable file.
pub fn rotate_and_open(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    let current = log_path(dir);
    let prev = prev_log_path(dir);
    if current.exists() {
        let _ = fs::remove_file(&prev);
        if fs::rename(&current, &prev).is_err() {
            fs::copy(&current, &prev)?;
            // Truncate in place when the previous process still holds the handle.
            OpenOptions::new().write(true).truncate(true).open(&current)?;
        }
    }
    OpenOptions::new().create(true).write(true).truncate(true).open(&current)
}

/// Open the folder that holds the logs in the system file manager.
pub fn open_log_folder(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(windows)]
    {
        // explorer.exe returns immediately; a non-zero status is still a successful launch on some builds.
        std::process::Command::new("explorer").arg(dir).spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(dir).spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(dir).spawn()?;
        Ok(())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = dir;
        Err(io::Error::new(io::ErrorKind::Unsupported, "opening a folder is not supported on this OS"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp() -> PathBuf {
        let p = std::env::temp_dir().join(format!("zapcast-log-test-{}-{}", std::process::id(), zapcast_core::now_us()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn first_start_creates_current_log_without_previous() {
        let dir = tmp();
        {
            let mut f = rotate_and_open(&dir).unwrap();
            writeln!(f, "run-1").unwrap();
        }
        assert!(log_path(&dir).exists());
        assert!(!prev_log_path(&dir).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_start_preserves_previous_run() {
        let dir = tmp();
        {
            let mut f = rotate_and_open(&dir).unwrap();
            writeln!(f, "crash-session").unwrap();
        }
        {
            let mut f = rotate_and_open(&dir).unwrap();
            writeln!(f, "fresh-session").unwrap();
        }
        let prev = fs::read_to_string(prev_log_path(&dir)).unwrap();
        let cur = fs::read_to_string(log_path(&dir)).unwrap();
        assert!(prev.contains("crash-session"), "{prev}");
        assert!(cur.contains("fresh-session"), "{cur}");
        assert!(!cur.contains("crash-session"), "current log should be fresh: {cur}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn third_start_keeps_only_one_previous_log() {
        let dir = tmp();
        for line in ["one", "two", "three"] {
            let mut f = rotate_and_open(&dir).unwrap();
            writeln!(f, "{line}").unwrap();
        }
        let prev = fs::read_to_string(prev_log_path(&dir)).unwrap();
        let cur = fs::read_to_string(log_path(&dir)).unwrap();
        assert!(prev.contains("two"), "{prev}");
        assert!(!prev.contains("one"), "{prev}");
        assert!(cur.contains("three"), "{cur}");
        let _ = fs::remove_dir_all(&dir);
    }
}
