//! Windows Virtual Display Driver (IddCx) detection and virtual-monitor lifetime.
//!
//! Creating or removing a display talks to the driver named pipe and may reload
//! the adapter, so callers must run these functions off the UI thread.
//! Non-Windows builds report the driver as unsupported.

use std::path::{Path, PathBuf};
use zapcast_core::vdd::{CleanupAction, DisplayMode, MonitorIdentity, SessionMachine, SessionMarker};
#[cfg(windows)]
use zapcast_core::vdd::{self, DEFAULT_SETTINGS_PATH};

/// Whether this computer can create a virtual monitor right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriverStatus {
    /// Not Windows.
    Unsupported,
    /// Driver pipe / settings are missing. Show the one-time install guide.
    Missing,
    /// Pipe answered or the settings file is present.
    Ready { settings_path: PathBuf },
}

/// A virtual monitor ZapCast is holding for an extend-mode cast.
pub struct VirtualDisplayGuard {
    machine: SessionMachine,
    marker_path: PathBuf,
    settings_path: PathBuf,
    /// Capture-list index of the virtual monitor (`SourceKind::Monitor`).
    pub monitor_index: usize,
    pub mode: DisplayMode,
    pub refresh_hz: u32,
    released: bool,
}

impl VirtualDisplayGuard {
    /// Restore the previous display count. Safe to call more than once.
    pub fn release(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let action = self.machine.request_cleanup();
        apply_cleanup(action, &self.settings_path);
        let _ = std::fs::remove_file(&self.marker_path);
        self.machine.cleanup_finished();
    }
}

impl Drop for VirtualDisplayGuard {
    fn drop(&mut self) {
        self.release();
    }
}

/// Detect the Virtual Display Driver. Does not create a monitor.
pub fn detect() -> DriverStatus {
    #[cfg(windows)]
    {
        windows_detect()
    }
    #[cfg(not(windows))]
    {
        DriverStatus::Unsupported
    }
}

/// If the last process died while holding a virtual display, restore the count.
pub fn recover_leftover(marker_path: &Path) {
    let Ok(text) = std::fs::read_to_string(marker_path) else { return };
    let Some(marker) = SessionMarker::from_json(&text) else {
        let _ = std::fs::remove_file(marker_path);
        return;
    };
    let action = SessionMachine::recover(Some(marker));
    if let DriverStatus::Ready { settings_path } = detect() {
        apply_cleanup(action, &settings_path);
    }
    let _ = std::fs::remove_file(marker_path);
}

/// Create (or reuse) a virtual monitor matching `want`, wait until capture can
/// see it, and return a guard that removes it on Drop.
pub fn create_extended_display(want: DisplayMode, marker_path: &Path) -> anyhow::Result<VirtualDisplayGuard> {
    #[cfg(windows)]
    {
        windows_create(want.sanitized(), marker_path)
    }
    #[cfg(not(windows))]
    {
        let _ = (want, marker_path);
        anyhow::bail!("virtual displays are only available on Windows")
    }
}

/// Identities of the monitors the capture backend currently lists, in the same order.
pub fn list_monitor_identities() -> Vec<MonitorIdentity> {
    #[cfg(windows)]
    {
        windows_list_monitors()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

fn apply_cleanup(action: CleanupAction, settings_path: &Path) {
    match action {
        CleanupAction::None => {}
        CleanupAction::RestoreCount(count) => {
            if let Err(e) = set_display_count(settings_path, count) {
                log::warn!("virtual display cleanup failed: {e}");
            }
        }
    }
}

fn set_display_count(settings_path: &Path, count: u32) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        windows_set_display_count(settings_path, count)
    }
    #[cfg(not(windows))]
    {
        let _ = (settings_path, count);
        Ok(())
    }
}

#[cfg(windows)]
fn write_marker(path: &Path, marker: &SessionMarker) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, marker.to_json());
}

#[cfg(windows)]
fn read_settings(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[cfg(windows)]
fn settings_path_from_registry() -> PathBuf {
    if let Some(dir) = windows_vdd_path() {
        return PathBuf::from(dir).join("vdd_settings.xml");
    }
    PathBuf::from(DEFAULT_SETTINGS_PATH)
}

#[cfg(windows)]
fn windows_detect() -> DriverStatus {
    let settings_path = settings_path_from_registry();
    if pipe_ping().is_ok() || settings_path.is_file() || settings_path.parent().is_some_and(|d| d.is_dir()) {
        DriverStatus::Ready { settings_path }
    } else {
        DriverStatus::Missing
    }
}

#[cfg(windows)]
fn windows_create(want: DisplayMode, marker_path: &Path) -> anyhow::Result<VirtualDisplayGuard> {
    let settings_path = match detect() {
        DriverStatus::Ready { settings_path } => settings_path,
        DriverStatus::Missing => anyhow::bail!("Virtual Display Driver is not installed"),
        DriverStatus::Unsupported => anyhow::bail!("virtual displays are only available on Windows"),
    };
    let before = windows_list_monitors();
    let xml = read_settings(&settings_path);
    let parsed = vdd::parse_settings(&xml);
    let previous_count = parsed.display_count;
    let reuse = before.iter().any(|m| m.virtual_display);
    let added = !reuse;
    let active_count = if added { previous_count.saturating_add(1).max(1) } else { previous_count.max(1) };

    let mut machine = SessionMachine::default();
    machine.begin_create(previous_count, added);
    if let Some(marker) = machine.marker() {
        write_marker(marker_path, &marker);
    }

    let mode = vdd::pick_display_mode(want, &parsed.resolutions);
    if let Err(e) = try_write_settings(&settings_path, &xml, active_count, want) {
        log::warn!("could not update {}: {e}", settings_path.display());
    }
    // Count 0 is coerced to 1 by the driver on load, so the smallest live count is 1.
    if let Err(e) = windows_set_display_count(&settings_path, active_count.max(1)) {
        apply_cleanup(machine.create_failed(), &settings_path);
        let _ = std::fs::remove_file(marker_path);
        return Err(e);
    }
    let _ = pipe_command(&vdd::pipe_hardware_cursor(true));

    let monitor_index = wait_for_virtual_monitor(&before, want)?;
    apply_mode(monitor_index, want).ok();
    machine.create_succeeded();
    if let Some(marker) = machine.marker() {
        write_marker(marker_path, &marker);
    }
    Ok(VirtualDisplayGuard {
        machine,
        marker_path: marker_path.to_path_buf(),
        settings_path,
        monitor_index,
        mode,
        refresh_hz: want.refresh_hz,
        released: false,
    })
}

#[cfg(windows)]
fn try_write_settings(path: &Path, xml: &str, count: u32, mode: DisplayMode) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let updated = vdd::update_settings(xml, count, mode);
    std::fs::write(path, updated)?;
    Ok(())
}

#[cfg(windows)]
fn wait_for_virtual_monitor(before: &[MonitorIdentity], want: DisplayMode) -> anyhow::Result<usize> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        let after = windows_list_monitors();
        if let Some(index) = vdd::pick_virtual_monitor(before, &after) {
            return Ok(index);
        }
        // Fallback: a new monitor whose size matches the requested mode.
        if after.len() > before.len() {
            if let Some(m) = after.iter().rev().find(|m| !before.iter().any(|b| b.key == m.key)) {
                return Ok(m.index);
            }
        }
        if std::time::Instant::now() > deadline {
            anyhow::bail!(
                "virtual display did not appear (wanted {}x{}@{})",
                want.width,
                want.height,
                want.refresh_hz
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[cfg(windows)]
fn windows_set_display_count(settings_path: &Path, count: u32) -> anyhow::Result<()> {
    let xml = read_settings(settings_path);
    if !xml.is_empty() {
        let parsed = vdd::parse_settings(&xml);
        let mode = parsed.resolutions.first().copied().unwrap_or(DisplayMode::FALLBACK);
        let _ = try_write_settings(settings_path, &xml, count.max(1), mode);
    }
    pipe_command(&vdd::pipe_set_display_count(count.max(1)))?;
    Ok(())
}

#[cfg(windows)]
fn pipe_ping() -> anyhow::Result<()> {
    let reply = pipe_command(vdd::pipe_ping())?;
    if reply.to_ascii_uppercase().contains("PONG") || reply.is_empty() {
        Ok(())
    } else {
        anyhow::bail!("unexpected VDD ping reply: {reply}")
    }
}

#[cfg(windows)]
fn pipe_command(cmd: &str) -> anyhow::Result<String> {
    use std::io::{Read, Write};
    use std::time::Duration;
    let (tx, rx) = crossbeam_channel::bounded(1);
    let cmd = cmd.to_string();
    std::thread::Builder::new().name("vdd-pipe".into()).spawn(move || {
        let result = (|| -> anyhow::Result<String> {
            let mut file = std::fs::OpenOptions::new().read(true).write(true).open(vdd::PIPE_PATH)?;
            file.write_all(&vdd::encode_pipe_command(&cmd))?;
            file.flush()?;
            let mut buf = vec![0u8; 512];
            let mut out = Vec::new();
            loop {
                match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => out.extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => break,
                    Err(e) => return Err(e.into()),
                }
            }
            if out.len() >= 2 && out.len() % 2 == 0 && out.iter().skip(1).step_by(2).all(|&b| b == 0) {
                let units: Vec<u16> = out.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                Ok(String::from_utf16_lossy(&units).trim_end_matches('\0').to_string())
            } else {
                Ok(String::from_utf8_lossy(&out).trim_end_matches('\0').to_string())
            }
        })();
        let _ = tx.send(result);
    })?;
    match rx.recv_timeout(Duration::from_secs(8)) {
        Ok(r) => r,
        Err(_) => anyhow::bail!("Virtual Display Driver pipe timed out"),
    }
}

#[cfg(windows)]
fn windows_vdd_path() -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let key: Vec<u16> = format!("{}\0", vdd::VDDPATH_REG_KEY).encode_utf16().collect();
    let value: Vec<u16> = format!("{}\0", vdd::VDDPATH_REG_VALUE).encode_utf16().collect();
    let mut buf = [0u16; 260];
    let mut size = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        )
    };
    if status.is_err() {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..len]);
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

#[cfg(windows)]
fn windows_list_monitors() -> Vec<MonitorIdentity> {
    use windows_capture::monitor::Monitor;
    let Ok(ms) = Monitor::enumerate() else { return Vec::new() };
    ms.iter()
        .enumerate()
        .map(|(i, m)| {
            let device = m.device_name().unwrap_or_default();
            let name = m.name().unwrap_or_default();
            let device_string = m.device_string().unwrap_or_default();
            let (adapter, monitor) = display_strings(&device);
            let virtual_display = vdd::is_virtual_display_name(&[&device, &name, &device_string, &adapter, &monitor]);
            MonitorIdentity { index: i, key: if device.is_empty() { format!("idx-{i}") } else { device }, virtual_display }
        })
        .collect()
}

#[cfg(windows)]
fn display_strings(device: &str) -> (String, String) {
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::{EnumDisplayDevicesW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP};
    if device.is_empty() {
        return (String::new(), String::new());
    }
    let mut adapter = DISPLAY_DEVICEW::default();
    adapter.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
    let mut i = 0u32;
    let wide_target: Vec<u16> = device.encode_utf16().chain(std::iter::once(0)).collect();
    loop {
        let ok = unsafe { EnumDisplayDevicesW(PCWSTR::null(), i, &mut adapter, 0) };
        if !ok.as_bool() {
            break;
        }
        let name = utf16_z(&adapter.DeviceName);
        if name.eq_ignore_ascii_case(device) || adapter.StateFlags.contains(DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) && name == device {
            let adapter_str = utf16_z(&adapter.DeviceString);
            let mut monitor = DISPLAY_DEVICEW::default();
            monitor.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
            let mon_ok = unsafe { EnumDisplayDevicesW(PCWSTR(wide_target.as_ptr()), 0, &mut monitor, 0) };
            let monitor_str = if mon_ok.as_bool() { utf16_z(&monitor.DeviceString) } else { String::new() };
            return (adapter_str, monitor_str);
        }
        i += 1;
        adapter = DISPLAY_DEVICEW::default();
        adapter.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
    }
    (String::new(), String::new())
}

#[cfg(windows)]
fn utf16_z(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

#[cfg(windows)]
fn apply_mode(index: usize, want: DisplayMode) -> anyhow::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_UPDATEREGISTRY, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
        ENUM_CURRENT_SETTINGS,
    };
    let monitors = windows_list_monitors();
    let Some(id) = monitors.iter().find(|m| m.index == index) else {
        anyhow::bail!("virtual monitor {index} disappeared");
    };
    let device: Vec<u16> = id.key.encode_utf16().chain(std::iter::once(0)).collect();
    let mut mode = DEVMODEW::default();
    mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    let ok = unsafe { EnumDisplaySettingsW(PCWSTR(device.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) };
    if !ok.as_bool() {
        anyhow::bail!("EnumDisplaySettings failed");
    }
    mode.dmPelsWidth = want.width;
    mode.dmPelsHeight = want.height;
    mode.dmDisplayFrequency = want.refresh_hz;
    mode.dmFields |= windows::Win32::Graphics::Gdi::DM_PELSWIDTH
        | windows::Win32::Graphics::Gdi::DM_PELSHEIGHT
        | windows::Win32::Graphics::Gdi::DM_DISPLAYFREQUENCY;
    let rc = unsafe { ChangeDisplaySettingsExW(PCWSTR(device.as_ptr()), Some(&mode), None, CDS_UPDATEREGISTRY, None) };
    if rc != DISP_CHANGE_SUCCESSFUL {
        anyhow::bail!("ChangeDisplaySettingsEx failed: {rc:?}");
    }
    Ok(())
}

/// Primary monitor size of this computer, used when advertising a receiver.
pub fn local_display_mode() -> DisplayMode {
    #[cfg(windows)]
    {
        windows_local_display_mode().unwrap_or(DisplayMode::FALLBACK)
    }
    #[cfg(not(windows))]
    {
        DisplayMode::FALLBACK
    }
}

#[cfg(windows)]
fn windows_local_display_mode() -> Option<DisplayMode> {
    use windows::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS};
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    let mut mode = DEVMODEW::default();
    mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    let ok = unsafe { EnumDisplaySettingsW(windows::core::PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut mode) };
    if ok.as_bool() && mode.dmPelsWidth > 0 && mode.dmPelsHeight > 0 {
        return Some(DisplayMode {
            width: mode.dmPelsWidth,
            height: mode.dmPelsHeight,
            refresh_hz: mode.dmDisplayFrequency.max(30),
        });
    }
    let w = unsafe { GetSystemMetrics(SM_CXSCREEN) } as u32;
    let h = unsafe { GetSystemMetrics(SM_CYSCREEN) } as u32;
    (w > 0 && h > 0).then_some(DisplayMode { width: w, height: h, refresh_hz: 60 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_is_unsupported_off_windows() {
        if !cfg!(windows) {
            assert_eq!(detect(), DriverStatus::Unsupported);
        }
    }

    #[test]
    fn recover_missing_marker_is_a_no_op() {
        recover_leftover(Path::new("/tmp/zapcast-missing-vdd-session.json"));
    }
}
