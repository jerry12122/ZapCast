//! Enumerate connected monitor rectangles in physical pixels.

use crate::window_geom::MonitorRect;

pub fn list_physical() -> Vec<MonitorRect> {
    #[cfg(windows)]
    {
        windows_monitors()
    }
    #[cfg(not(windows))]
    {
        unix_monitors()
    }
}

pub fn to_points(monitors: &[MonitorRect], pixels_per_point: f32) -> Vec<MonitorRect> {
    let p = if pixels_per_point.is_finite() && pixels_per_point > 0.1 {
        pixels_per_point
    } else {
        1.0
    };
    monitors
        .iter()
        .map(|m| MonitorRect::from_xywh(m.x / p, m.y / p, m.w / p, m.h / p))
        .collect()
}

pub fn startup_scale() -> f32 {
    #[cfg(windows)]
    {
        windows_scale()
    }
    #[cfg(not(windows))]
    {
        1.0
    }
}

#[cfg(windows)]
fn windows_scale() -> f32 {
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    let dpi = unsafe { GetDpiForSystem() };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

#[cfg(windows)]
fn windows_monitors() -> Vec<MonitorRect> {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{LPARAM, RECT, TRUE};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };

    unsafe extern "system" fn callback(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let list = &mut *(data as *mut Vec<MonitorRect>);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..MONITORINFO::default()
        };
        if GetMonitorInfoW(monitor, &mut info) != 0 {
            let r = info.rcWork;
            let w = (r.right - r.left) as f32;
            let h = (r.bottom - r.top) as f32;
            if w > 0.0 && h > 0.0 {
                list.push(MonitorRect::from_xywh(r.left as f32, r.top as f32, w, h));
            }
        }
        TRUE
    }

    let mut list = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(callback),
            &mut list as *mut _ as LPARAM,
        );
    }
    list
}

#[cfg(not(windows))]
fn unix_monitors() -> Vec<MonitorRect> {
    parse_xrandr(&run_cmd("xrandr", &["--current"])).unwrap_or_default()
}

#[cfg(not(windows))]
fn run_cmd(bin: &str, args: &[&str]) -> String {
    std::process::Command::new(bin)
        .args(args)
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default()
}

/// Parse `HDMI-1 connected 1920x1080+0+0` lines from `xrandr --current`.
pub fn parse_xrandr(text: &str) -> Option<Vec<MonitorRect>> {
    let mut out = Vec::new();
    for line in text.lines() {
        if !line.contains(" connected") {
            continue;
        }
        if let Some(geom) = line
            .split_whitespace()
            .find(|t| t.contains('x') && t.contains('+'))
        {
            if let Some(r) = parse_xrandr_geom(geom) {
                out.push(r);
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn parse_xrandr_geom(token: &str) -> Option<MonitorRect> {
    let (wh, rest) = token.split_once('x')?;
    let w: f32 = wh.parse().ok()?;
    let (h_str, x, y) = split_signed_offsets(rest)?;
    let h: f32 = h_str.parse().ok()?;
    Some(MonitorRect::from_xywh(x, y, w, h))
}

fn split_signed_offsets(rest: &str) -> Option<(&str, f32, f32)> {
    let bytes = rest.as_bytes();
    let mut signs = Vec::new();
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'+' || *b == b'-' {
            signs.push(i);
        }
    }
    if signs.len() < 2 {
        return None;
    }
    let i = signs[signs.len() - 2];
    let j = signs[signs.len() - 1];
    let h = &rest[..i];
    let x: f32 = rest[i..j].parse().ok()?;
    let y: f32 = rest[j..].parse().ok()?;
    Some((h, x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xrandr_connected_outputs() {
        let text = "\
Screen 0: minimum 8 x 8, current 3840 x 1080, maximum 32767 x 32767
HDMI-1 connected primary 1920x1080+0+0 (normal left inverted right x axis y axis) 527mm x 296mm
DP-1 connected 1920x1080+1920+0 (normal left inverted right x axis y axis) 527mm x 296mm
VGA-1 disconnected (normal left inverted right x axis y axis)
";
        let m = parse_xrandr(text).unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(m[0], MonitorRect::from_xywh(0.0, 0.0, 1920.0, 1080.0));
        assert_eq!(m[1], MonitorRect::from_xywh(1920.0, 0.0, 1920.0, 1080.0));
    }

    #[test]
    fn points_conversion_divides_by_scale() {
        let m = [MonitorRect::from_xywh(0.0, 0.0, 1920.0, 1080.0)];
        let p = to_points(&m, 2.0);
        assert_eq!(p[0], MonitorRect::from_xywh(0.0, 0.0, 960.0, 540.0));
    }
}
