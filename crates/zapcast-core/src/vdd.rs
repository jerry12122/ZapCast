//! Virtual Display Driver (IddCx) control logic that does not need Windows.
//!
//! ZapCast talks to the MIT-licensed Virtual Display Driver
//! (https://github.com/VirtualDrivers/Virtual-Display-Driver). The driver has no
//! stable public API: runtime commands go over `\\.\pipe\MTTVirtualDisplayPipe`
//! as UTF-16LE, and persistent settings live in `vdd_settings.xml`. This module
//! owns the parts that can be unit-tested on any OS: XML parse/update, pipe
//! command encoding, virtual-monitor matching, extend-mode cursor policy, and
//! the create/cleanup state machine (including crash recovery).
//!
//! Protocol pin: named-pipe commands used here (`PING`, `SETDISPLAYCOUNT`,
//! `HARDWARECURSOR`) match driver releases 24.12 and later. A future driver
//! change should be checked against this pin before ZapCast starts sending
//! new commands.

use serde::{Deserialize, Serialize};

/// Default settings file written by the Virtual Display Driver installer.
pub const DEFAULT_SETTINGS_PATH: &str = r"C:\VirtualDisplayDriver\vdd_settings.xml";
/// Named pipe the driver listens on. One command per connection.
pub const PIPE_PATH: &str = r"\\.\pipe\MTTVirtualDisplayPipe";
/// Official signed releases (x64 / ARM64). Installing needs administrator rights.
pub const DOWNLOAD_URL: &str = "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/latest";
/// Project page, including the MIT license.
pub const PROJECT_URL: &str = "https://github.com/VirtualDrivers/Virtual-Display-Driver";
/// Registry value that can relocate the settings directory.
pub const VDDPATH_REG_KEY: &str = r"SOFTWARE\MikeTheTech\VirtualDisplayDriver";
pub const VDDPATH_REG_VALUE: &str = "VDDPATH";
/// Marker file name stored in ZapCast's config dir while a virtual display is held.
pub const SESSION_MARKER_NAME: &str = "vdd-session.json";

/// A resolution and refresh rate for the virtual monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
}

impl DisplayMode {
    pub const FALLBACK: Self = Self { width: 1920, height: 1080, refresh_hz: 60 };

    /// Even dimensions (encoder requirement) and a usable refresh rate.
    pub fn sanitized(self) -> Self {
        Self {
            width: self.width.max(640) & !1,
            height: self.height.max(480) & !1,
            refresh_hz: self.refresh_hz.clamp(30, 240),
        }
    }
}

/// Parsed subset of `vdd_settings.xml` that ZapCast reads and writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VddSettings {
    pub display_count: u32,
    pub resolutions: Vec<DisplayMode>,
    pub global_refresh_hz: Vec<u32>,
}

impl Default for VddSettings {
    fn default() -> Self {
        Self { display_count: 1, resolutions: vec![DisplayMode::FALLBACK], global_refresh_hz: vec![60] }
    }
}

/// Parse `vdd_settings.xml`. Unknown tags are ignored. A missing `<count>` is
/// treated as 1, matching the driver (count 0 is also coerced to 1 on load).
pub fn parse_settings(xml: &str) -> VddSettings {
    let display_count = first_tag_u32(xml, "count").unwrap_or(1).max(1);
    let mut resolutions = Vec::new();
    for block in split_blocks(xml, "resolution") {
        let width = first_tag_u32(block, "width").unwrap_or(0);
        let height = first_tag_u32(block, "height").unwrap_or(0);
        if width == 0 || height == 0 {
            continue;
        }
        let rates = tag_u32s(block, "refresh_rate");
        if rates.is_empty() {
            resolutions.push(DisplayMode { width, height, refresh_hz: 60 });
        } else {
            for refresh_hz in rates {
                resolutions.push(DisplayMode { width, height, refresh_hz });
            }
        }
    }
    let global_refresh_hz = tag_u32s(xml, "g_refresh_rate");
    VddSettings { display_count, resolutions, global_refresh_hz }
}

/// Rewrite count and make sure `mode` is listed. Other tags are left untouched.
pub fn update_settings(xml: &str, display_count: u32, mode: DisplayMode) -> String {
    let mode = mode.sanitized();
    let mut out = if xml.trim().is_empty() { default_settings_xml() } else { xml.to_string() };
    out = set_or_insert_count(&out, display_count);
    out = ensure_global_refresh(&out, mode.refresh_hz);
    ensure_resolution(&out, mode)
}

/// Minimal settings file used when the driver folder exists but the XML is missing.
pub fn default_settings_xml() -> String {
    "<?xml version='1.0' encoding='utf-8'?>\n\
     <vdd_settings>\n\
     \x20 <monitors>\n\
     \x20   <count>1</count>\n\
     \x20 </monitors>\n\
     \x20 <global>\n\
     \x20   <g_refresh_rate>60</g_refresh_rate>\n\
     \x20 </global>\n\
     \x20 <resolutions>\n\
     \x20   <resolution>\n\
     \x20     <width>1920</width>\n\
     \x20     <height>1080</height>\n\
     \x20     <refresh_rate>60</refresh_rate>\n\
     \x20   </resolution>\n\
     \x20 </resolutions>\n\
     </vdd_settings>\n"
        .into()
}

/// UTF-16LE bytes for a named-pipe command. The driver reads `wchar_t`.
pub fn encode_pipe_command(cmd: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(cmd.len() * 2);
    for unit in cmd.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

pub fn pipe_ping() -> &'static str {
    "PING"
}

pub fn pipe_set_display_count(count: u32) -> String {
    format!("SETDISPLAYCOUNT {count}")
}

pub fn pipe_hardware_cursor(on: bool) -> String {
    format!("HARDWARECURSOR {}", if on { "true" } else { "false" })
}

/// True when any of the Windows display / adapter / monitor strings belongs to
/// Virtual Display Driver (MttVDD / IddSampleDriver family).
pub fn is_virtual_display_name(parts: &[&str]) -> bool {
    parts.iter().any(|p| {
        let s = p.to_ascii_lowercase();
        s.contains("virtual display")
            || s.contains("mttvdd")
            || s.contains("iddsample")
            || s.contains("mikethetech")
            || s.contains("vdd by mtt")
            || (s.contains("vdd") && s.contains("monitor"))
    })
}

/// Pick the capture-list index of the virtual monitor created for this session.
/// `before` / `after` are identity strings (device name + adapter + monitor).
/// Prefer a newly appeared VDD monitor; otherwise any VDD monitor in `after`.
pub fn pick_virtual_monitor(before: &[MonitorIdentity], after: &[MonitorIdentity]) -> Option<usize> {
    let before_keys: Vec<&str> = before.iter().map(|m| m.key.as_str()).collect();
    after
        .iter()
        .find(|m| m.virtual_display && !before_keys.contains(&m.key.as_str()))
        .or_else(|| after.iter().find(|m| m.virtual_display))
        .map(|m| m.index)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorIdentity {
    pub index: usize,
    pub key: String,
    pub virtual_display: bool,
}

/// Extend mode must show the pointer: it lives on the virtual screen, so the
/// receiver is the only place the user can see it. Mirror mode keeps the setting.
pub fn cursor_for_cast(show_cursor: bool, extend: bool) -> bool {
    show_cursor || extend
}

/// Choose a mode the driver already lists, otherwise the requested sanitized mode.
pub fn pick_display_mode(want: DisplayMode, available: &[DisplayMode]) -> DisplayMode {
    let want = want.sanitized();
    if available.iter().any(|m| *m == want) {
        return want;
    }
    available
        .iter()
        .copied()
        .filter(|m| m.width == want.width && m.height == want.height)
        .min_by_key(|m| m.refresh_hz.abs_diff(want.refresh_hz))
        .or_else(|| {
            available.iter().copied().min_by_key(|m| {
                let dw = m.width.abs_diff(want.width) as u64;
                let dh = m.height.abs_diff(want.height) as u64;
                dw * dw + dh * dh
            })
        })
        .unwrap_or(want)
}

/// Parse mDNS `disp=1920x1080@60`.
pub fn parse_disp_txt(s: &str) -> Option<DisplayMode> {
    let (wh, hz) = s.split_once('@')?;
    let (w, h) = wh.split_once('x')?;
    Some(DisplayMode { width: w.parse().ok()?, height: h.parse().ok()?, refresh_hz: hz.parse().ok()? }.sanitized())
}

pub fn format_disp_txt(mode: DisplayMode) -> String {
    let m = mode.sanitized();
    format!("{}x{}@{}", m.width, m.height, m.refresh_hz)
}

/// Crash-recovery marker written while ZapCast holds a virtual display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMarker {
    pub previous_count: u32,
    pub active_count: u32,
    /// True when ZapCast incremented the driver's display count.
    pub added: bool,
}

impl SessionMarker {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }

    pub fn from_json(s: &str) -> Option<Self> {
        serde_json::from_str(s).ok()
    }
}

/// What cleanup should do with the driver after a cast or a crash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupAction {
    /// Nothing held.
    None,
    /// Restore the display count that was active before this session.
    RestoreCount(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPhase {
    Idle,
    Creating,
    Active,
    Cleaning,
}

/// Tracks one extend-mode virtual display from create through Drop / crash recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMachine {
    pub phase: SessionPhase,
    pub previous_count: u32,
    pub active_count: u32,
    pub added: bool,
}

impl Default for SessionMachine {
    fn default() -> Self {
        Self { phase: SessionPhase::Idle, previous_count: 0, active_count: 0, added: false }
    }
}

impl SessionMachine {
    pub fn begin_create(&mut self, previous_count: u32, added: bool) {
        self.phase = SessionPhase::Creating;
        self.previous_count = previous_count;
        self.added = added;
        self.active_count = if added { previous_count.saturating_add(1).max(1) } else { previous_count.max(1) };
    }

    pub fn create_succeeded(&mut self) {
        if self.phase == SessionPhase::Creating {
            self.phase = SessionPhase::Active;
        }
    }

    pub fn create_failed(&mut self) -> CleanupAction {
        self.phase = SessionPhase::Cleaning;
        self.cleanup_action()
    }

    /// Cast ended, user stopped, or `Drop`.
    pub fn request_cleanup(&mut self) -> CleanupAction {
        if matches!(self.phase, SessionPhase::Idle) {
            return CleanupAction::None;
        }
        self.phase = SessionPhase::Cleaning;
        self.cleanup_action()
    }

    pub fn cleanup_finished(&mut self) {
        *self = Self::default();
    }

    pub fn marker(&self) -> Option<SessionMarker> {
        matches!(self.phase, SessionPhase::Creating | SessionPhase::Active | SessionPhase::Cleaning).then_some(SessionMarker {
            previous_count: self.previous_count,
            active_count: self.active_count,
            added: self.added,
        })
    }

    /// Next process start: a leftover marker means the last run died while holding a display.
    pub fn recover(marker: Option<SessionMarker>) -> CleanupAction {
        match marker {
            Some(m) if m.added => CleanupAction::RestoreCount(m.previous_count),
            Some(_) => CleanupAction::None,
            None => CleanupAction::None,
        }
    }

    fn cleanup_action(&self) -> CleanupAction {
        if self.added {
            CleanupAction::RestoreCount(self.previous_count)
        } else {
            CleanupAction::None
        }
    }
}

fn first_tag_u32(xml: &str, tag: &str) -> Option<u32> {
    tag_u32s(xml, tag).into_iter().next()
}

fn tag_u32s(xml: &str, tag: &str) -> Vec<u32> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(at) = rest.find(&open) {
        let after = &rest[at + open.len()..];
        let Some(end) = after.find(&close) else { break };
        if let Ok(n) = after[..end].trim().parse::<u32>() {
            out.push(n);
        }
        rest = &after[end + close.len()..];
    }
    out
}

fn split_blocks<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(at) = rest.find(&open) {
        let after = &rest[at + open.len()..];
        let Some(end) = after.find(&close) else { break };
        out.push(&after[..end]);
        rest = &after[end + close.len()..];
    }
    out
}

fn set_or_insert_count(xml: &str, count: u32) -> String {
    if let Some(updated) = replace_first_tag(xml, "count", &count.to_string()) {
        return updated;
    }
    if let Some(at) = xml.find("<monitors>") {
        let insert_at = at + "<monitors>".len();
        let mut out = String::new();
        out.push_str(&xml[..insert_at]);
        out.push_str(&format!("\n    <count>{count}</count>"));
        out.push_str(&xml[insert_at..]);
        return out;
    }
    xml.to_string()
}

fn replace_first_tag(xml: &str, tag: &str, value: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    let mut out = String::new();
    out.push_str(&xml[..start]);
    out.push_str(value);
    out.push_str(&xml[end..]);
    Some(out)
}

fn ensure_global_refresh(xml: &str, hz: u32) -> String {
    if tag_u32s(xml, "g_refresh_rate").contains(&hz) {
        return xml.to_string();
    }
    if let Some(at) = xml.find("</global>") {
        let mut out = String::new();
        out.push_str(&xml[..at]);
        out.push_str(&format!("  <g_refresh_rate>{hz}</g_refresh_rate>\n  "));
        out.push_str(&xml[at..]);
        return out;
    }
    xml.to_string()
}

fn ensure_resolution(xml: &str, mode: DisplayMode) -> String {
    let parsed = parse_settings(xml);
    if parsed.resolutions.iter().any(|m| m.width == mode.width && m.height == mode.height && m.refresh_hz == mode.refresh_hz) {
        return xml.to_string();
    }
    let block = format!(
        "    <resolution>\n      <width>{}</width>\n      <height>{}</height>\n      <refresh_rate>{}</refresh_rate>\n    </resolution>\n  ",
        mode.width, mode.height, mode.refresh_hz
    );
    if let Some(at) = xml.find("</resolutions>") {
        let mut out = String::new();
        out.push_str(&xml[..at]);
        out.push_str(&block);
        out.push_str(&xml[at..]);
        return out;
    }
    xml.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version='1.0' encoding='utf-8'?>
<vdd_settings>
  <monitors>
    <count>1</count>
  </monitors>
  <global>
    <g_refresh_rate>60</g_refresh_rate>
    <g_refresh_rate>120</g_refresh_rate>
  </global>
  <resolutions>
    <resolution>
      <width>1920</width>
      <height>1080</height>
      <refresh_rate>60</refresh_rate>
    </resolution>
    <resolution>
      <width>2560</width>
      <height>1440</height>
      <refresh_rate>60</refresh_rate>
    </resolution>
  </resolutions>
</vdd_settings>
"#;

    #[test]
    fn parse_and_update_vdd_settings_xml() {
        let parsed = parse_settings(SAMPLE);
        assert_eq!(parsed.display_count, 1);
        assert!(parsed.resolutions.contains(&DisplayMode { width: 1920, height: 1080, refresh_hz: 60 }));
        assert!(parsed.resolutions.contains(&DisplayMode { width: 2560, height: 1440, refresh_hz: 60 }));
        assert_eq!(parsed.global_refresh_hz, vec![60, 120]);

        let updated = update_settings(SAMPLE, 2, DisplayMode { width: 1366, height: 768, refresh_hz: 60 });
        let again = parse_settings(&updated);
        assert_eq!(again.display_count, 2);
        assert!(again.resolutions.iter().any(|m| m.width == 1366 && m.height == 768 && m.refresh_hz == 60));
        // Original modes stay so a user who already configured the driver keeps them.
        assert!(updated.contains("<width>2560</width>"));
        assert!(updated.contains("<g_refresh_rate>120</g_refresh_rate>"));
    }

    #[test]
    fn parse_count_zero_as_one_like_the_driver() {
        let xml = SAMPLE.replace("<count>1</count>", "<count>0</count>");
        assert_eq!(parse_settings(&xml).display_count, 1);
    }

    #[test]
    fn pipe_commands_are_utf16le_and_pinned() {
        assert_eq!(encode_pipe_command("PING"), b"P\0I\0N\0G\0");
        assert_eq!(pipe_set_display_count(2), "SETDISPLAYCOUNT 2");
        assert_eq!(pipe_hardware_cursor(true), "HARDWARECURSOR true");
        let encoded = encode_pipe_command(&pipe_set_display_count(0));
        assert_eq!(encoded.len(), "SETDISPLAYCOUNT 0".len() * 2);
    }

    #[test]
    fn virtual_monitor_matching_prefers_the_new_vdd_output() {
        assert!(is_virtual_display_name(&["\\\\.\\DISPLAY3", "Virtual Display Driver", "VDD by MTT"]));
        assert!(is_virtual_display_name(&["MttVDD"]));
        assert!(!is_virtual_display_name(&["\\\\.\\DISPLAY1", "NVIDIA GeForce RTX 3060", "DELL U2720Q"]));

        let before = vec![
            MonitorIdentity { index: 0, key: "DISPLAY1".into(), virtual_display: false },
            MonitorIdentity { index: 1, key: "DISPLAY2".into(), virtual_display: true },
        ];
        let after = vec![
            MonitorIdentity { index: 0, key: "DISPLAY1".into(), virtual_display: false },
            MonitorIdentity { index: 1, key: "DISPLAY2".into(), virtual_display: true },
            MonitorIdentity { index: 2, key: "DISPLAY3".into(), virtual_display: true },
        ];
        assert_eq!(pick_virtual_monitor(&before, &after), Some(2));
        assert_eq!(pick_virtual_monitor(&before, &before), Some(1));
        assert_eq!(pick_virtual_monitor(&before[..1], &before[..1]), None);
    }

    #[test]
    fn extend_mode_always_shows_the_cursor() {
        assert!(cursor_for_cast(false, true));
        assert!(cursor_for_cast(true, true));
        assert!(cursor_for_cast(true, false));
        assert!(!cursor_for_cast(false, false));
    }

    #[test]
    fn cleanup_state_machine_restores_only_displays_we_added() {
        let mut s = SessionMachine::default();
        s.begin_create(1, true);
        assert_eq!(s.phase, SessionPhase::Creating);
        assert_eq!(s.active_count, 2);
        s.create_succeeded();
        assert_eq!(s.phase, SessionPhase::Active);
        assert_eq!(s.request_cleanup(), CleanupAction::RestoreCount(1));
        assert_eq!(s.phase, SessionPhase::Cleaning);
        s.cleanup_finished();
        assert_eq!(s.phase, SessionPhase::Idle);
        assert_eq!(s.request_cleanup(), CleanupAction::None);

        let mut reused = SessionMachine::default();
        reused.begin_create(1, false);
        reused.create_succeeded();
        assert_eq!(reused.request_cleanup(), CleanupAction::None);

        let leftover = SessionMarker { previous_count: 1, active_count: 2, added: true };
        assert_eq!(SessionMachine::recover(Some(leftover)), CleanupAction::RestoreCount(1));
        assert_eq!(SessionMachine::recover(None), CleanupAction::None);
        let reused_marker = SessionMarker { previous_count: 1, active_count: 1, added: false };
        assert_eq!(SessionMachine::recover(Some(reused_marker)), CleanupAction::None);
    }

    #[test]
    fn drop_during_create_still_asks_to_restore() {
        let mut s = SessionMachine::default();
        s.begin_create(0, true);
        assert_eq!(s.create_failed(), CleanupAction::RestoreCount(0));
    }

    #[test]
    fn disp_txt_roundtrip_and_mode_pick() {
        let mode = DisplayMode { width: 1920, height: 1080, refresh_hz: 60 };
        assert_eq!(parse_disp_txt(&format_disp_txt(mode)), Some(mode));
        assert!(parse_disp_txt("nope").is_none());
        let picked = pick_display_mode(
            DisplayMode { width: 1920, height: 1080, refresh_hz: 59 },
            &[DisplayMode { width: 1920, height: 1080, refresh_hz: 60 }, DisplayMode { width: 1280, height: 720, refresh_hz: 60 }],
        );
        assert_eq!(picked.refresh_hz, 60);
    }
}
