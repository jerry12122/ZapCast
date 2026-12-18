//! Visual style: dark, rounded, one accent colour.
use eframe::egui::{self, Color32, CornerRadius, FontId, Margin, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2};

pub const BG: Color32 = Color32::from_rgb(11, 13, 18);
pub const SURFACE: Color32 = Color32::from_rgb(20, 24, 33);
pub const SURFACE2: Color32 = Color32::from_rgb(28, 33, 46);
pub const BORDER: Color32 = Color32::from_rgb(38, 44, 58);
pub const TEXT: Color32 = Color32::from_rgb(232, 235, 242);
pub const MUTED: Color32 = Color32::from_rgb(138, 147, 166);
pub const ACCENT: Color32 = Color32::from_rgb(91, 140, 255);
pub const ACCENT2: Color32 = Color32::from_rgb(139, 92, 246);
pub const OK: Color32 = Color32::from_rgb(43, 217, 143);
pub const WARN: Color32 = Color32::from_rgb(255, 181, 71);
pub const DANGER: Color32 = Color32::from_rgb(255, 92, 108);

pub fn apply(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    let v = &mut style.visuals;
    *v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.extreme_bg_color = Color32::from_rgb(15, 18, 25);
    v.faint_bg_color = SURFACE2;
    v.window_stroke = Stroke::new(1.0_f32, BORDER);
    v.window_corner_radius = CornerRadius::same(16);
    v.menu_corner_radius = CornerRadius::same(12);
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = ACCENT.linear_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.hyperlink_color = ACCENT;
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = CornerRadius::same(10);
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, MUTED);
    v.widgets.inactive.bg_fill = SURFACE2;
    v.widgets.inactive.weak_bg_fill = SURFACE2;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.hovered.bg_fill = Color32::from_rgb(36, 42, 58);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(36, 42, 58);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT.linear_multiply(0.6));
    v.widgets.open.weak_bg_fill = SURFACE;
    v.widgets.open.bg_fill = SURFACE;
    v.widgets.active.bg_fill = ACCENT.linear_multiply(0.5);
    v.widgets.active.weak_bg_fill = ACCENT.linear_multiply(0.5);
    style.spacing.item_spacing = Vec2::new(10.0, 10.0);
    style.spacing.button_padding = Vec2::new(14.0, 8.0);
    style.spacing.interact_size.y = 32.0;
    style.spacing.window_margin = Margin::same(20);
    use egui::TextStyle::*;
    style.text_styles = [
        (Heading, FontId::proportional(24.0)),
        (Body, FontId::proportional(15.0)),
        (Button, FontId::proportional(15.0)),
        (Small, FontId::proportional(12.5)),
        (Monospace, FontId::monospace(13.5)),
    ]
    .into();
    ctx.set_style(style);
}

pub fn card() -> egui::Frame {
    egui::Frame::new().fill(SURFACE).stroke(Stroke::new(1.0_f32, BORDER)).corner_radius(CornerRadius::same(16)).inner_margin(Margin::same(18))
}

pub fn section_title(ui: &mut Ui, title: &str, hint: &str) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(title).size(17.0).strong());
        if !hint.is_empty() {
            ui.label(egui::RichText::new(hint).size(13.0).color(MUTED));
        }
    });
}

/// A selectable row: icon bubble, title, subtitle and an optional status pill.
pub fn tile(ui: &mut Ui, selected: bool, icon: &str, title: &str, subtitle: &str, pill: Option<(&str, Color32)>) -> Response {
    let h = if subtitle.is_empty() { 52.0 } else { 62.0 };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::click());
    // Clip to the tile so long window titles never spill outside it.
    let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let fill = if selected { ACCENT.linear_multiply(0.16) } else if resp.hovered() { SURFACE2 } else { Color32::from_rgb(17, 21, 29) };
    let stroke = if selected { Stroke::new(1.5_f32, ACCENT) } else { Stroke::new(1.0_f32, BORDER) };
    p.rect(rect, CornerRadius::same(12), fill, stroke, egui::StrokeKind::Inside);
    let c = Pos2::new(rect.left() + 32.0, rect.center().y);
    p.circle_filled(c, 18.0, if selected { ACCENT } else { SURFACE2 });
    p.text(c, egui::Align2::CENTER_CENTER, icon, FontId::proportional(17.0), TEXT);
    let x = rect.left() + 62.0;
    let pill_w = pill.map(|(t, _)| p.layout_no_wrap(t.to_string(), FontId::proportional(12.0), TEXT).size().x + 44.0).unwrap_or(0.0);
    let max_w = (rect.right() - x - 12.0 - pill_w).max(40.0);
    let title = elide(&p, title, 15.5, max_w);
    let subtitle = elide(&p, subtitle, 12.5, max_w);
    if subtitle.is_empty() {
        p.text(Pos2::new(x, rect.center().y), egui::Align2::LEFT_CENTER, title, FontId::proportional(15.5), TEXT);
    } else {
        p.text(Pos2::new(x, rect.center().y - 9.0), egui::Align2::LEFT_CENTER, title, FontId::proportional(15.5), TEXT);
        p.text(Pos2::new(x, rect.center().y + 11.0), egui::Align2::LEFT_CENTER, subtitle, FontId::proportional(12.5), MUTED);
    }
    if let Some((t, col)) = pill {
        let galley = p.layout_no_wrap(t.to_string(), FontId::proportional(12.0), col);
        let r = Rect::from_min_size(Pos2::new(rect.right() - galley.size().x - 34.0, rect.center().y - 12.0), Vec2::new(galley.size().x + 20.0, 24.0));
        p.rect_filled(r, CornerRadius::same(12), col.linear_multiply(0.15));
        p.galley(Pos2::new(r.left() + 10.0, r.center().y - galley.size().y / 2.0), galley, col);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Shorten `text` with an ellipsis so it fits in `max_w` points.
fn elide(p: &egui::Painter, text: &str, size: f32, max_w: f32) -> String {
    let width = |t: &str| p.layout_no_wrap(t.to_string(), FontId::proportional(size), TEXT).size().x;
    if width(text) <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let t: String = chars[..mid].iter().collect::<String>() + "…";
        if width(&t) <= max_w { lo = mid } else { hi = mid - 1 }
    }
    chars[..lo].iter().collect::<String>() + "…"
}

/// Big filled button in the accent gradient.
pub fn primary_button(ui: &mut Ui, text: &str, enabled: bool, color: Option<Color32>) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width().min(360.0), 50.0), if enabled { Sense::click() } else { Sense::hover() });
    let p = ui.painter();
    if enabled {
        match color {
            Some(c) => {
                p.rect_filled(rect, CornerRadius::same(14), if resp.hovered() { c } else { c.linear_multiply(0.9) });
            }
            None => gradient(p, rect, ACCENT, ACCENT2, 14.0, resp.hovered()),
        }
    } else {
        p.rect_filled(rect, CornerRadius::same(14), SURFACE2);
    }
    p.text(rect.center(), egui::Align2::CENTER_CENTER, text, FontId::proportional(17.0), if enabled { Color32::WHITE } else { MUTED });
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Horizontal gradient, approximated with rounded ends.
pub fn gradient(p: &egui::Painter, rect: Rect, a: Color32, b: Color32, r: f32, bright: bool) {
    let k = if bright { 1.0 } else { 0.9 };
    p.rect_filled(rect, CornerRadius::same(r as u8), a.linear_multiply(k));
    let inner = rect.shrink2(Vec2::new(r, 0.0));
    let mut m = egui::Mesh::default();
    let (a, b) = (a.linear_multiply(k), b.linear_multiply(k));
    m.colored_vertex(inner.left_top(), a);
    m.colored_vertex(inner.right_top(), b);
    m.colored_vertex(inner.right_bottom(), b);
    m.colored_vertex(inner.left_bottom(), a);
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    p.rect_filled(Rect::from_min_max(Pos2::new(inner.right() - 1.0, rect.top()), rect.right_bottom()), CornerRadius { nw: 0, sw: 0, ne: r as u8, se: r as u8 }, b);
    p.add(m);
}

/// Soft glow background for the standby screen.
pub fn standby_bg(p: &egui::Painter, rect: Rect) {
    p.rect_filled(rect, 0.0, BG);
    let c = rect.center() - Vec2::new(0.0, rect.height() * 0.08);
    for (i, col) in [(0, ACCENT2), (1, ACCENT)] {
        let r = rect.width().max(rect.height()) * (0.55 - i as f32 * 0.18);
        let mut m = egui::Mesh::default();
        let n = 64;
        m.colored_vertex(c, col.linear_multiply(0.10));
        for k in 0..=n {
            let a = k as f32 / n as f32 * std::f32::consts::TAU;
            m.colored_vertex(c + Vec2::new(a.cos() * r, a.sin() * r * 0.7), Color32::TRANSPARENT);
        }
        for k in 1..=n as u32 {
            m.add_triangle(0, k, k + 1);
        }
        p.add(m);
    }
}

pub fn chip(ui: &mut Ui, text: &str, col: Color32) {
    egui::Frame::new().fill(col.linear_multiply(0.14)).corner_radius(CornerRadius::same(20)).inner_margin(Margin::symmetric(12, 5)).show(ui, |ui| {
        ui.label(egui::RichText::new(text).size(13.0).color(col));
    });
}

/// Two-option segmented control; returns the new index if clicked.
pub fn segmented(ui: &mut Ui, options: &[&str], current: usize) -> Option<usize> {
    let mut out = None;
    egui::Frame::new().fill(SURFACE2).corner_radius(CornerRadius::same(12)).inner_margin(Margin::same(3)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.horizontal(|ui| {
            for (i, o) in options.iter().enumerate() {
                let sel = i == current;
                let b = egui::Button::new(egui::RichText::new(*o).size(14.5).color(if sel { Color32::WHITE } else { MUTED }))
                    .fill(if sel { ACCENT } else { Color32::TRANSPARENT })
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(10))
                    .min_size(Vec2::new(92.0, 30.0));
                if ui.add(b).clicked() && !sel {
                    out = Some(i);
                }
            }
        });
    });
    out
}
