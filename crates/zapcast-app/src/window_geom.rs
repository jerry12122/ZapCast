//! Saved window rectangle vs. currently connected monitors.
//!
//! Positions are outer top-left; sizes are inner width/height, matching eframe.

use serde::{Deserialize, Serialize};

pub const DEFAULT_W: f32 = 960.0;
pub const DEFAULT_H: f32 = 600.0;
pub const MIN_W: f32 = 760.0;
pub const MIN_H: f32 = 520.0;
/// Keep at least this much of the title bar on a monitor so the window can be dragged back.
const VISIBLE_W: f32 = 80.0;
const VISIBLE_H: f32 = 40.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowGeom {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl MonitorRect {
    pub fn from_xywh(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    fn right(self) -> f32 {
        self.x + self.w
    }
    fn bottom(self) -> f32 {
        self.y + self.h
    }

    fn contains_point(self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
}

impl WindowGeom {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn default_centered(monitors: &[MonitorRect]) -> Self {
        let size = sanitize_size(DEFAULT_W, DEFAULT_H, monitors);
        center_on(primary_monitor(monitors), size.0, size.1)
    }

    fn right(self) -> f32 {
        self.x + self.w
    }
    fn bottom(self) -> f32 {
        self.y + self.h
    }
}

fn finite(v: f32) -> bool {
    v.is_finite()
}

fn sanitize_size(w: f32, h: f32, monitors: &[MonitorRect]) -> (f32, f32) {
    let mut w = if finite(w) && w > 0.0 { w } else { DEFAULT_W };
    let mut h = if finite(h) && h > 0.0 { h } else { DEFAULT_H };
    w = w.max(MIN_W);
    h = h.max(MIN_H);
    if let Some(m) = largest_monitor(monitors) {
        w = w.min(m.w.max(MIN_W));
        h = h.min(m.h.max(MIN_H));
    }
    (w, h)
}

fn largest_monitor(monitors: &[MonitorRect]) -> Option<MonitorRect> {
    monitors.iter().copied().max_by(|a, b| {
        (a.w * a.h)
            .partial_cmp(&(b.w * b.h))
            .unwrap_or(std::cmp::Ordering::Equal)
    })
}

fn primary_monitor(monitors: &[MonitorRect]) -> Option<MonitorRect> {
    monitors
        .first()
        .copied()
        .or_else(|| largest_monitor(monitors))
}

fn center_on(monitor: Option<MonitorRect>, w: f32, h: f32) -> WindowGeom {
    match monitor {
        Some(m) => WindowGeom {
            x: m.x + ((m.w - w) * 0.5).max(0.0),
            y: m.y + ((m.h - h) * 0.5).max(0.0),
            w,
            h,
        },
        None => WindowGeom {
            x: 80.0,
            y: 80.0,
            w,
            h,
        },
    }
}

fn overlap_area(g: WindowGeom, m: MonitorRect) -> f32 {
    let x0 = g.x.max(m.x);
    let y0 = g.y.max(m.y);
    let x1 = g.right().min(m.right());
    let y1 = g.bottom().min(m.bottom());
    (x1 - x0).max(0.0) * (y1 - y0).max(0.0)
}

fn title_visible(g: WindowGeom, m: MonitorRect) -> bool {
    let x0 = g.x.max(m.x);
    let y0 = g.y.max(m.y);
    let x1 = g.right().min(m.right());
    let y1 = (g.y + VISIBLE_H).min(m.bottom());
    (x1 - x0) >= VISIBLE_W.min(g.w) && (y1 - y0) >= VISIBLE_H.min(g.h)
}

fn best_monitor(g: WindowGeom, monitors: &[MonitorRect]) -> Option<MonitorRect> {
    monitors
        .iter()
        .copied()
        .filter(|m| overlap_area(g, *m) > 0.0)
        .max_by(|a, b| {
            overlap_area(g, *a)
                .partial_cmp(&overlap_area(g, *b))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

fn clamp_to_monitor(mut g: WindowGeom, m: MonitorRect) -> WindowGeom {
    g.w = g.w.min(m.w.max(MIN_W)).max(MIN_W.min(m.w));
    g.h = g.h.min(m.h.max(MIN_H)).max(MIN_H.min(m.h));
    if g.w > m.w {
        g.x = m.x;
    } else {
        g.x = g.x.clamp(m.x, m.right() - g.w);
    }
    if g.h > m.h {
        g.y = m.y;
    } else {
        // Keep the title bar reachable even if the rest hangs off the bottom.
        let max_y = m.bottom() - VISIBLE_H.min(g.h);
        g.y = g.y.clamp(m.y, max_y.max(m.y));
        if g.y + g.h > m.bottom() && g.h <= m.h {
            g.y = (m.bottom() - g.h).max(m.y);
        }
    }
    g
}

/// Place `saved` onto the connected monitors.
///
/// Off-screen or unplugged-monitor rectangles reset to a centered default.
/// Partially visible windows are clamped so the title bar stays reachable.
pub fn recover(saved: Option<WindowGeom>, monitors: &[MonitorRect]) -> WindowGeom {
    let Some(saved) = saved.filter(|g| finite(g.x) && finite(g.y) && finite(g.w) && finite(g.h))
    else {
        return WindowGeom::default_centered(monitors);
    };
    let (w, h) = sanitize_size(saved.w, saved.h, monitors);
    let g = WindowGeom {
        x: saved.x,
        y: saved.y,
        w,
        h,
    };
    if monitors.is_empty() {
        return g;
    }
    match best_monitor(g, monitors) {
        Some(m) if title_visible(g, m) || overlap_area(g, m) >= VISIBLE_W * VISIBLE_H => {
            clamp_to_monitor(g, m)
        }
        _ => WindowGeom::default_centered(monitors),
    }
}

/// True when the rectangle's title bar sits on at least one monitor.
pub fn is_reachable(g: WindowGeom, monitors: &[MonitorRect]) -> bool {
    monitors
        .iter()
        .any(|m| title_visible(g, *m) || m.contains_point(g.x + 8.0, g.y + 8.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primary() -> MonitorRect {
        MonitorRect::from_xywh(0.0, 0.0, 1920.0, 1080.0)
    }
    fn secondary() -> MonitorRect {
        MonitorRect::from_xywh(1920.0, 0.0, 1920.0, 1080.0)
    }

    #[test]
    fn missing_or_invalid_geom_centers_on_primary() {
        let m = [primary()];
        let g = recover(None, &m);
        assert_eq!(g.w, DEFAULT_W);
        assert_eq!(g.h, DEFAULT_H);
        assert!(is_reachable(g, &m));
        let bad = recover(Some(WindowGeom::new(f32::NAN, 0.0, 960.0, 600.0)), &m);
        assert!(is_reachable(bad, &m));
    }

    #[test]
    fn on_screen_window_is_kept() {
        let m = [primary()];
        let saved = WindowGeom::new(120.0, 80.0, 1000.0, 700.0);
        let g = recover(Some(saved), &m);
        assert_eq!(g, saved);
    }

    #[test]
    fn unplugged_secondary_monitor_resets_to_primary() {
        let saved = WindowGeom::new(2100.0, 100.0, 960.0, 600.0);
        let g = recover(Some(saved), &[primary()]);
        assert!(g.x + g.w <= 1920.0 + 1.0);
        assert!(g.x >= 0.0);
        assert!(is_reachable(g, &[primary()]));
        assert_ne!((g.x, g.y), (saved.x, saved.y));
    }

    #[test]
    fn still_connected_secondary_keeps_the_window() {
        let saved = WindowGeom::new(2100.0, 100.0, 960.0, 600.0);
        let g = recover(Some(saved), &[primary(), secondary()]);
        assert_eq!(g.x, saved.x);
        assert_eq!(g.y, saved.y);
    }

    #[test]
    fn partially_off_screen_is_clamped() {
        let m = [primary()];
        let saved = WindowGeom::new(1800.0, 1000.0, 960.0, 600.0);
        let g = recover(Some(saved), &m);
        assert!(is_reachable(g, &m));
        assert!(g.x >= 0.0 && g.y >= 0.0);
        assert!(g.x + 80.0 <= 1920.0);
        assert!(g.y + 40.0 <= 1080.0);
    }

    #[test]
    fn tiny_or_huge_sizes_are_sanitized() {
        let m = [primary()];
        let tiny = recover(Some(WindowGeom::new(10.0, 10.0, 10.0, 10.0)), &m);
        assert!(tiny.w >= MIN_W && tiny.h >= MIN_H);
        let huge = recover(Some(WindowGeom::new(0.0, 0.0, 8000.0, 8000.0)), &m);
        assert!(huge.w <= 1920.0 && huge.h <= 1080.0);
    }

    #[test]
    fn fully_off_screen_negative_coords_reset() {
        let m = [primary()];
        let g = recover(Some(WindowGeom::new(-4000.0, -3000.0, 960.0, 600.0)), &m);
        assert!(is_reachable(g, &m));
        assert!(g.x >= 0.0 && g.y >= 0.0);
    }
}
