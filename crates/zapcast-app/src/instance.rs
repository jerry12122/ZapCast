//! Single-instance guard: named mutex on Windows, flock on Unix.

use std::path::Path;

#[derive(Debug)]
pub enum AcquireError {
    AlreadyRunning,
    Io(String),
}

pub struct InstanceGuard {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
    #[cfg(unix)]
    _file: std::fs::File,
    #[cfg(not(any(windows, unix)))]
    _marker: (),
}

impl InstanceGuard {
    /// Take the process-wide ZapCast lock. `dir` holds the Unix lock file.
    pub fn acquire(dir: &Path) -> Result<Self, AcquireError> {
        #[cfg(windows)]
        {
            let _ = dir;
            acquire_mutex("Local\\ZapCast.SingleInstance")
        }
        #[cfg(unix)]
        {
            acquire_flock(&dir.join("zapcast.lock"))
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = dir;
            Ok(Self { _marker: () })
        }
    }

    /// Test helper: unique lock identity so parallel tests do not collide.
    #[cfg(test)]
    pub fn acquire_named(dir: &Path, name: &str) -> Result<Self, AcquireError> {
        #[cfg(windows)]
        {
            let _ = dir;
            acquire_mutex(&format!("Local\\ZapCast.Test.{name}"))
        }
        #[cfg(unix)]
        {
            acquire_flock(&dir.join(format!("{name}.lock")))
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (dir, name);
            Ok(Self { _marker: () })
        }
    }
}

#[cfg(windows)]
fn acquire_mutex(name: &str) -> Result<InstanceGuard, AcquireError> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 1, wide.as_ptr()) };
    if handle.is_null() {
        return Err(AcquireError::Io("CreateMutexW failed".into()));
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe { CloseHandle(handle) };
        return Err(AcquireError::AlreadyRunning);
    }
    Ok(InstanceGuard { handle })
}

#[cfg(windows)]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
    }
}

#[cfg(unix)]
fn acquire_flock(path: &Path) -> Result<InstanceGuard, AcquireError> {
    use std::os::unix::io::AsRawFd;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| AcquireError::Io(e.to_string()))?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)
        .map_err(|e| AcquireError::Io(e.to_string()))?;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        return Err(AcquireError::AlreadyRunning);
    }
    let _ = write_pid(&file);
    Ok(InstanceGuard { _file: file })
}

#[cfg(unix)]
fn write_pid(file: &std::fs::File) -> std::io::Result<()> {
    use std::io::{Seek, Write};
    let mut f = file;
    f.set_len(0)?;
    f.seek(std::io::SeekFrom::Start(0))?;
    write!(f, "{}", std::process::id())?;
    f.flush()
}

/// Ask the already-running copy to come forward, then tell the user.
pub fn notify_already_running() {
    focus_existing();
    let msg = crate::i18n::t("ZapCast 已經在執行。");
    #[cfg(windows)]
    {
        windows_message(msg);
    }
    #[cfg(not(windows))]
    {
        eprintln!("{msg}");
    }
}

fn focus_existing() {
    #[cfg(windows)]
    {
        windows_focus();
    }
}

#[cfg(windows)]
fn windows_focus() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };
    let title: Vec<u16> = "ZapCast".encode_utf16().chain(std::iter::once(0)).collect();
    for _ in 0..20 {
        let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
        if !hwnd.is_null() {
            unsafe {
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
            }
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[cfg(windows)]
fn windows_message(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};
    let t: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let c: Vec<u16> = "ZapCast".encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            t.as_ptr(),
            c.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir() -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "zapcast-lock-{}-{}",
            std::process::id(),
            zapcast_core::pairing::random_nonce()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn second_acquire_fails_until_first_is_dropped() {
        let dir = temp_dir();
        let name = format!("t{}", zapcast_core::pairing::random_nonce());
        let first = InstanceGuard::acquire_named(&dir, &name).expect("first lock");
        match InstanceGuard::acquire_named(&dir, &name) {
            Err(AcquireError::AlreadyRunning) => {}
            Err(e) => panic!("expected AlreadyRunning, got {e:?}"),
            Ok(_) => panic!("expected AlreadyRunning, second acquire succeeded"),
        }
        drop(first);
        InstanceGuard::acquire_named(&dir, &name).expect("lock after drop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn different_names_do_not_block_each_other() {
        let dir = temp_dir();
        let a = format!("a{}", zapcast_core::pairing::random_nonce());
        let b = format!("b{}", zapcast_core::pairing::random_nonce());
        let _ga = InstanceGuard::acquire_named(&dir, &a).unwrap();
        let _gb = InstanceGuard::acquire_named(&dir, &b).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
