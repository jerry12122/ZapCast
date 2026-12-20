//! Optional Windows logon auto-start via HKCU Run. No extra crates.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryAction {
    None,
    Write,
    Delete,
}

/// Decide whether the Run value needs a write, a delete, or no change.
///
/// A moved exe (zip folder vs installer) changes `desired`, so an enabled
/// setting rewrites the stored command on the next launch.
pub fn registry_action(enabled: bool, stored: Option<&str>, desired: &str) -> RegistryAction {
    match (enabled, stored) {
        (true, Some(cur)) if cur == desired => RegistryAction::None,
        (true, _) => RegistryAction::Write,
        (false, Some(_)) => RegistryAction::Delete,
        (false, None) => RegistryAction::None,
    }
}

/// Apply the auto-start setting, writing the registry only when it differs.
pub fn sync(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_sync(enabled)
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Ok(())
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn is_enabled() -> bool {
    #[cfg(windows)]
    {
        windows_read().is_some()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
fn exe_command() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(format!("\"{}\"", exe.display()))
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn windows_sync(enabled: bool) -> Result<(), String> {
    let desired = if enabled {
        exe_command()?
    } else {
        String::new()
    };
    let stored = windows_read();
    match registry_action(enabled, stored.as_deref(), &desired) {
        RegistryAction::None => Ok(()),
        RegistryAction::Write => windows_write(&desired),
        RegistryAction::Delete => windows_delete(),
    }
}

#[cfg(windows)]
fn open_run_key(access: u32) -> Result<windows_sys::Win32::System::Registry::HKEY, String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{RegOpenKeyExW, HKEY_CURRENT_USER};
    let sub = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let mut key = std::ptr::null_mut();
    let open = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, access, &mut key) };
    if open != ERROR_SUCCESS {
        return Err(format!("RegOpenKeyExW {open}"));
    }
    Ok(key)
}

#[cfg(windows)]
fn windows_read() -> Option<String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegQueryValueExW, KEY_QUERY_VALUE, REG_SZ,
    };
    let key = open_run_key(KEY_QUERY_VALUE).ok()?;
    let name = wide("ZapCast");
    let mut ty = 0u32;
    let mut size = 0u32;
    let q = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null(),
            &mut ty,
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if q != ERROR_SUCCESS || ty != REG_SZ || size < 2 {
        unsafe { RegCloseKey(key) };
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let q = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut size,
        )
    };
    unsafe { RegCloseKey(key) };
    if q != ERROR_SUCCESS {
        return None;
    }
    let wide: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|c| *c != 0)
        .collect();
    Some(String::from_utf16_lossy(&wide))
}

#[cfg(windows)]
fn windows_write(cmd: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegSetValueExW, KEY_SET_VALUE, REG_SZ,
    };
    let key = open_run_key(KEY_SET_VALUE)?;
    let name = wide("ZapCast");
    let data = wide(cmd);
    let bytes = (data.len() * 2) as u32;
    let result = unsafe {
        RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            REG_SZ,
            data.as_ptr() as *const u8,
            bytes,
        )
    };
    unsafe { RegCloseKey(key) };
    if result != ERROR_SUCCESS {
        return Err(format!("registry write {result}"));
    }
    Ok(())
}

#[cfg(windows)]
fn windows_delete() -> Result<(), String> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{RegCloseKey, RegDeleteValueW, KEY_SET_VALUE};
    let key = open_run_key(KEY_SET_VALUE)?;
    let name = wide("ZapCast");
    let result = unsafe { RegDeleteValueW(key, name.as_ptr()) };
    unsafe { RegCloseKey(key) };
    if result != ERROR_SUCCESS && result != ERROR_FILE_NOT_FOUND {
        return Err(format!("registry delete {result}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_only_when_missing_or_path_changed() {
        let cmd = "\"C:\\ZapCast\\zapcast.exe\"";
        assert_eq!(registry_action(true, None, cmd), RegistryAction::Write);
        assert_eq!(registry_action(true, Some(cmd), cmd), RegistryAction::None);
        assert_eq!(
            registry_action(true, Some("\"D:\\old\\zapcast.exe\""), cmd),
            RegistryAction::Write
        );
    }

    #[test]
    fn deletes_only_when_a_run_value_is_present() {
        assert_eq!(registry_action(false, None, ""), RegistryAction::None);
        assert_eq!(
            registry_action(false, Some("\"C:\\ZapCast\\zapcast.exe\""), ""),
            RegistryAction::Delete
        );
    }
}
