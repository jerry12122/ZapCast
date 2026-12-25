//! Visual style (v6 "Linear" look): neutral greys, one indigo accent, light
//! and dark palettes that follow the system unless the user picks one.
use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Margin, Pos2, Rect, Response, Sense, Shadow, Stroke, Ui, Vec2};

/// Colours for one appearance. Pick with [`pal`].
#[derive(Debug, Clone, Copy)]
pub struct Pal {
    pub dark: bool,
    /// Window background.
    pub bg: Color32,
    /// Title bar background.
    pub bar: Color32,
    /// Cards.
    pub surface: Color32,
    /// Segmented-control track, icon bubbles, thumbnails.
    pub surface2: Color32,
    pub hover: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub accent: Color32,
    /// Fill behind a selected row.
    pub accent_soft: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub danger: Color32,
    /// Placeholder art inside thumbnails.
    pub art: Color32,
    pub art2: Color32,
}

pub const LIGHT: Pal = Pal {
    dark: false,
    bg: Color32::from_rgb(250, 250, 251),
    bar: Color32::from_rgb(244, 245, 247),
    surface: Color32::WHITE,
    surface2: Color32::from_rgb(237, 238, 241),
    hover: Color32::from_rgb(245, 246, 248),
    border: Color32::from_rgb(228, 229, 233),
    text: Color32::from_rgb(27, 28, 32),
    muted: Color32::from_rgb(107, 111, 118),
    faint: Color32::from_rgb(154, 158, 166),
    accent: Color32::from_rgb(94, 106, 210),
    accent_soft: Color32::from_rgb(238, 240, 252),
    ok: Color32::from_rgb(76, 183, 130),
    warn: Color32::from_rgb(231, 157, 53),
    danger: Color32::from_rgb(229, 72, 77),
    art: Color32::from_rgb(226, 227, 232),
    art2: Color32::from_rgb(173, 180, 236),
};

pub const DARK: Pal = Pal {
    dark: true,
    bg: Color32::from_rgb(18, 19, 22),
    bar: Color32::from_rgb(22, 23, 26),
    surface: Color32::from_rgb(26, 27, 31),
    surface2: Color32::from_rgb(36, 38, 43),
    hover: Color32::from_rgb(32, 34, 39),
    border: Color32::from_rgb(42, 44, 49),
    text: Color32::from_rgb(237, 238, 240),
    muted: Color32::from_rgb(154, 158, 166),
    faint: Color32::from_rgb(108, 112, 120),
    accent: Color32::from_rgb(124, 133, 236),
    accent_soft: Color32::from_rgb(37, 40, 72),
    ok: Color32::from_rgb(76, 183, 130),
    warn: Color32::from_rgb(235, 168, 72),
    danger: Color32::from_rgb(229, 72, 77),
    art: Color32::from_rgb(46, 48, 54),
    art2: Color32::from_rgb(84, 90, 160),
};

/// Palette for the appearance egui is drawing right now.
pub fn pal(ctx: &egui::Context) -> &'static Pal {
    if ctx.style().visuals.dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}

/// Bold text; falls back to the regular face when no bold font was found.
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

fn style_for(p: &Pal) -> egui::Style {
    let mut style = egui::Style::default();
    let v = &mut style.visuals;
    *v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = p.bg;
    v.window_fill = p.surface;
    v.extreme_bg_color = if p.dark { Color32::from_rgb(20, 21, 24) } else { Color32::WHITE };
    v.faint_bg_color = p.surface2;
    v.window_stroke = Stroke::new(1.0_f32, p.border);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(10);
    v.window_shadow = Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(if p.dark { 110 } else { 40 }) };
    v.popup_shadow = Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(if p.dark { 90 } else { 30 }) };
    v.override_text_color = Some(p.text);
    v.selection.bg_fill = p.accent.gamma_multiply(0.30);
    v.selection.stroke = Stroke::new(1.0_f32, p.accent);
    v.hyperlink_color = p.accent;
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = CornerRadius::same(8);
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.muted);
    v.widgets.inactive.bg_fill = p.surface;
    v.widgets.inactive.weak_bg_fill = p.surface;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text);
    v.widgets.hovered.bg_fill = p.hover;
    v.widgets.hovered.weak_bg_fill = p.hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.faint);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text);
    v.widgets.active.bg_fill = p.surface2;
    v.widgets.active.weak_bg_fill = p.surface2;
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, p.accent);
    v.widgets.open.bg_fill = p.surface;
    v.widgets.open.weak_bg_fill = p.surface;
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, p.accent);
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.interact_size.y = 30.0;
    style.spacing.window_margin = Margin::same(20);
    use egui::TextStyle::*;
    // Type scale: 12, 14, 20, 28 (plan §3).
    style.text_styles = [
        (Heading, bold(20.0)),
        (Body, regular(14.0)),
        (Button, regular(14.0)),
        (Small, regular(12.0)),
        (Monospace, FontId::monospace(13.0)),
    ]
    .into();
    style
}

/// Install both palettes and pick light, dark or the system's choice.
/// `appearance` is the setting: None follows the system, "light" or "dark".
pub fn apply(ctx: &egui::Context, appearance: Option<&str>) {
    ctx.set_style_of(egui::Theme::Light, style_for(&LIGHT));
    ctx.set_style_of(egui::Theme::Dark, style_for(&DARK));
    ctx.set_theme(match appearance {
        Some("light") => egui::ThemePreference::Light,
        Some("dark") => egui::ThemePreference::Dark,
        _ => egui::ThemePreference::System,
    });
}

/// Load fonts: a Latin UI face where we know one, then a CJK face whose
/// Traditional or Simplified glyphs match the UI language, regular and bold.
/// `simplified` picks the Simplified Chinese face inside .ttc collections.
pub fn install_fonts(ctx: &egui::Context, simplified: bool) {
    // (path, ttc index for Traditional, ttc index for Simplified)
    let cjk_regular: &[(&str, u32, u32)] = &[
        ("C:\\Windows\\Fonts\\msjh.ttc", 0, 0),
        ("C:\\Windows\\Fonts\\msyh.ttc", 0, 0),
        ("/System/Library/Fonts/PingFang.ttc", 0, 0),
        // Noto/Source Han collections: 0 JP, 1 KR, 2 SC, 3 TC, 4 HK.
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 3, 2),
        ("/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc", 3, 2),
        ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 3, 2),
        ("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc", 3, 2),
    ];
    let cjk_bold: &[(&str, u32, u32)] = &[
        ("C:\\Windows\\Fonts\\msjhbd.ttc", 0, 0),
        ("C:\\Windows\\Fonts\\msyhbd.ttc", 0, 0),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc", 3, 2),
        ("/usr/share/fonts/truetype/noto/NotoSansCJK-Bold.ttc", 3, 2),
        ("/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc", 3, 2),
        ("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Bold.ttc", 3, 2),
    ];
    // Simplified Chinese UI on Windows: put YaHei first.
    let mut regular = cjk_regular.to_vec();
    let mut bolds = cjk_bold.to_vec();
    if simplified {
        regular.swap(0, 1);
        bolds.swap(0, 1);
    }
    let latin_regular = ["C:\\Windows\\Fonts\\segoeui.ttf"];
    let latin_bold = ["C:\\Windows\\Fonts\\segoeuib.ttf"];

    let mut fonts = egui::FontDefinitions::default();
    let defaults = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut load = |key: &str, path: &str, index: u32| -> bool {
        match std::fs::read(path) {
            Ok(bytes) => {
                let mut fd = egui::FontData::from_owned(bytes);
                fd.index = index;
                fonts.font_data.insert(key.into(), fd.into());
                true
            }
            Err(_) => false,
        }
    };
    let mut prop: Vec<String> = Vec::new();
    let mut bold_fam: Vec<String> = Vec::new();
    let have_latin = latin_regular.iter().any(|p| load("latin", p, 0));
    if have_latin {
        prop.push("latin".into());
    }
    if latin_bold.iter().any(|p| load("latin-bold", p, 0)) {
        bold_fam.push("latin-bold".into());
    } else if have_latin {
        bold_fam.push("latin".into());
    }
    let have_cjk = regular.iter().any(|(p, tc, sc)| load("cjk", p, if simplified { *sc } else { *tc }));
    let have_cjk_bold = bolds.iter().any(|(p, tc, sc)| load("cjk-bold", p, if simplified { *sc } else { *tc }));
    if have_cjk_bold {
        bold_fam.push("cjk-bold".into());
    }
    if have_cjk {
        prop.push("cjk".into());
        bold_fam.push("cjk".into());
    } else {
        log::warn!("no CJK font found; Chinese text will not render");
    }
    prop.extend(defaults.iter().cloned());
    bold_fam.extend(defaults.iter().cloned());
    fonts.families.insert(FontFamily::Proportional, prop);
    fonts.families.insert(FontFamily::Name("bold".into()), bold_fam);
    if have_cjk {
        fonts.families.entry(FontFamily::Monospace).or_default().push("cjk".into());
    }
    ctx.set_fonts(fonts);
}

// ---------- Building blocks ----------

/// These widgets are painted by hand, so give each what egui's own have: a name
/// for screen readers and a ring when the keyboard is on it.
pub fn describe(ui: &Ui, resp: &Response, kind: egui::WidgetType, name: &str, selected: Option<bool>, radius: u8) {
    resp.widget_info(|| match selected {
        Some(on) => egui::WidgetInfo::selected(kind, ui.is_enabled(), on, name),
        None => egui::WidgetInfo::labeled(kind, ui.is_enabled(), name),
    });
    if resp.has_focus() {
        ui.painter().rect_stroke(resp.rect.expand(2.0), CornerRadius::same(radius + 2), Stroke::new(2.0_f32, pal(ui.ctx()).accent), egui::StrokeKind::Outside);
    }
}

/// White card with a hairline border.
pub fn card(p: &Pal) -> egui::Frame {
    egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0_f32, p.border)).corner_radius(CornerRadius::same(12)).inner_margin(Margin::same(18))
}

/// Card title with an optional muted hint after it.
pub fn section_title(ui: &mut Ui, title: &str, hint: &str) {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(title).font(bold(17.0)).color(p.text));
        if !hint.is_empty() {
            ui.label(egui::RichText::new(hint).size(13.0).color(p.muted));
        }
    });
}

/// Shorten `text` with an ellipsis so it fits in `max_w` points.
pub fn elide(painter: &egui::Painter, text: &str, font: &FontId, max_w: f32) -> String {
    let width = |t: &str| painter.layout_no_wrap(t.to_string(), font.clone(), Color32::WHITE).size().x;
    if width(text) <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let t: String = chars[..mid].iter().collect::<String>() + "…";
        if width(&t) <= max_w {
            lo = mid
        } else {
            hi = mid - 1
        }
    }
    chars[..lo].iter().collect::<String>() + "…"
}

/// Main call-to-action. `color` None uses the accent; Some(danger) for stop.
pub fn primary_button(ui: &mut Ui, text: &str, enabled: bool, color: Option<Color32>, width: f32) -> Response {
    let p = pal(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width.min(ui.available_width()), 44.0), if enabled { Sense::click() } else { Sense::hover() });
    let painter = ui.painter();
    let base = color.unwrap_or(p.accent);
    let (fill, fg) = if !enabled {
        (p.surface2, p.faint)
    } else if resp.is_pointer_button_down_on() {
        (base.gamma_multiply(0.85), Color32::WHITE)
    } else if resp.hovered() {
        (base.gamma_multiply(0.93), Color32::WHITE)
    } else {
        (base, Color32::WHITE)
    };
    painter.rect_filled(rect, CornerRadius::same(10), fill);
    let font = bold(16.0);
    let label = elide(painter, text, &font, rect.width() - 32.0);
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, label, font, fg);
    describe(ui, &resp, egui::WidgetType::Button, text, None, 10);
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Outlined button with an optional leading icon.
pub fn ghost_button(ui: &mut Ui, icon: Option<crate::icons::Icon>, text: &str) -> Response {
    let p = pal(ui.ctx());
    let font = regular(14.0);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, p.text);
    let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
    let w = galley.size().x + icon_w + 28.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::click());
    let painter = ui.painter();
    painter.rect(rect, CornerRadius::same(8), if resp.hovered() { p.hover } else { p.surface }, Stroke::new(1.0_f32, p.border), egui::StrokeKind::Inside);
    let mut x = rect.left() + 14.0;
    if let Some(i) = icon {
        crate::icons::paint(painter, i, Rect::from_center_size(Pos2::new(x + 8.0, rect.center().y), Vec2::splat(17.0)), p.text);
        x += icon_w;
    }
    painter.galley(Pos2::new(x, rect.center().y - galley.size().y / 2.0), galley, p.text);
    describe(ui, &resp, egui::WidgetType::Button, text, None, 8);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Square icon button (refresh, gear, window buttons). `name` is its tooltip.
pub fn icon_button(ui: &mut Ui, icon: crate::icons::Icon, name: &str, size: f32, outlined: bool, active: bool) -> Response {
    let p = pal(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let painter = ui.painter();
    let fill = if active {
        p.accent_soft
    } else if resp.hovered() {
        if outlined {
            p.hover
        } else {
            p.surface2
        }
    } else if outlined {
        p.surface
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if outlined { Stroke::new(1.0_f32, p.border) } else { Stroke::NONE };
    painter.rect(rect, CornerRadius::same(8), fill, stroke, egui::StrokeKind::Inside);
    let fg = if active { p.accent } else { p.text };
    crate::icons::paint(painter, icon, Rect::from_center_size(rect.center(), Vec2::splat(size * 0.58)), fg);
    describe(ui, &resp, egui::WidgetType::Button, name, None, 8);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(name)
}

/// Rounded pill with an optional status dot.
pub fn pill(ui: &mut Ui, text: &str, dot: Option<Color32>, size: f32) -> Response {
    let p = pal(ui.ctx());
    let font = regular(size);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, p.muted);
    let dot_w = if dot.is_some() { size * 1.1 } else { 0.0 };
    let pad = size;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + dot_w + pad * 2.0, size * 2.2), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same((rect.height() / 2.0) as u8), p.surface2);
    let mut x = rect.left() + pad;
    if let Some(c) = dot {
        painter.circle_filled(Pos2::new(x + size * 0.3, rect.center().y), size * 0.3, c);
        x += dot_w;
    }
    painter.galley(Pos2::new(x, rect.center().y - galley.size().y / 2.0), galley, p.muted);
    resp
}

/// Segmented control. `big` is the title-bar size. Returns the clicked index.
pub fn segmented(ui: &mut Ui, options: &[&str], current: Option<usize>, big: bool) -> Option<usize> {
    let p = pal(ui.ctx());
    let mut out = None;
    let (font_size, h, min_w) = if big { (15.0, 30.0, 66.0) } else { (13.5, 26.0, 52.0) };
    egui::Frame::new().fill(p.surface2).corner_radius(CornerRadius::same(if big { 10 } else { 9 })).inner_margin(Margin::same(3)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        // Lay segments out left to right even inside a right-to-left parent.
        let galleys: Vec<_> = options
            .iter()
            .enumerate()
            .map(|(i, o)| {
                let font = if Some(i) == current { bold(font_size) } else { regular(font_size) };
                ui.painter().layout_no_wrap(o.to_string(), font, p.text)
            })
            .collect();
        let widths: Vec<f32> = galleys.iter().map(|g| (g.size().x + 28.0).max(min_w)).collect();
        let total = widths.iter().sum::<f32>() + 2.0 * (widths.len().saturating_sub(1)) as f32;
        ui.allocate_ui_with_layout(Vec2::new(total, h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            for (i, galley) in galleys.into_iter().enumerate() {
                let sel = Some(i) == current;
                let w = widths[i];
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
                let painter = ui.painter();
                if sel {
                    painter.rect_filled(rect.translate(Vec2::new(0.0, 1.0)), CornerRadius::same(8), Color32::from_black_alpha(if p.dark { 60 } else { 14 }));
                    painter.rect_filled(rect, CornerRadius::same(8), if p.dark { p.bg } else { p.surface });
                } else if resp.hovered() {
                    painter.rect_filled(rect, CornerRadius::same(8), p.hover.gamma_multiply(0.5));
                }
                let color = if sel || resp.hovered() { p.text } else { p.muted };
                painter.galley(rect.center() - galley.size() / 2.0, galley, color);
                describe(ui, &resp, egui::WidgetType::RadioButton, options[i], Some(sel), 8);
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !sel {
                    out = Some(i);
                }
            }
        });
    });
    out
}

/// iOS-style switch, named after its settings row. Marks the response changed when flipped.
pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let p = pal(ui.ctx());
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(40.0, 22.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let painter = ui.painter();
    let off = if p.dark { p.border } else { Color32::from_rgb(220, 221, 226) };
    painter.rect_filled(rect, CornerRadius::same(11), if *on { p.accent } else { off });
    let x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t);
    painter.circle_filled(Pos2::new(x, rect.center().y), 8.5, Color32::WHITE);
    let name = ui.stack().iter().find_map(|s| s.tags().get_downcast::<String>(ROW)).cloned().unwrap_or_default();
    describe(ui, &resp, egui::WidgetType::Checkbox, &name, Some(*on), 11);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Checkbox with an accent box and a label.
pub fn checkbox(ui: &mut Ui, on: &mut bool, text: &str) -> Response {
    let p = pal(ui.ctx());
    let galley = ui.painter().layout_no_wrap(text.to_string(), regular(14.5), p.text);
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + 30.0, 24.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let painter = ui.painter();
    let b = Rect::from_min_size(Pos2::new(rect.left(), rect.center().y - 9.0), Vec2::splat(18.0));
    if *on {
        painter.rect_filled(b, CornerRadius::same(5), p.accent);
        crate::icons::paint_width(painter, crate::icons::Icon::Check, b.shrink(2.0), Color32::WHITE, 2.4);
    } else {
        painter.rect(b, CornerRadius::same(5), p.surface, Stroke::new(1.5_f32, p.faint), egui::StrokeKind::Inside);
    }
    painter.galley(Pos2::new(b.right() + 10.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
    describe(ui, &resp, egui::WidgetType::Checkbox, text, Some(*on), 5);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Inline link-looking text button.
pub fn link(ui: &mut Ui, text: &str) -> Response {
    let p = pal(ui.ctx());
    ui.add(egui::Label::new(egui::RichText::new(text).size(14.0).color(p.accent)).sense(Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Full-width info bar: coloured dot, message and an optional action button.
/// Returns true when the action was clicked.
pub fn info_bar(ui: &mut Ui, dot: Color32, text: &str, action: Option<&str>) -> bool {
    let p = pal(ui.ctx());
    let mut clicked = false;
    egui::Frame::new().fill(p.surface2).corner_radius(CornerRadius::same(10)).inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let font = regular(14.0);
        let btn_w = action.map_or(0.0, |a| ui.painter().layout_no_wrap(a.to_string(), font.clone(), p.text).size().x + 40.0);
        let galley = ui.painter().layout(text.to_string(), font, p.text, ui.available_width() - 20.0 - btn_w);
        let h = galley.size().y.max(if action.is_some() { 28.0 } else { 18.0 });
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::hover());
        ui.painter().circle_filled(Pos2::new(rect.left() + 6.0, rect.center().y), 4.5, dot);
        let at = Rect::from_min_size(Pos2::new(rect.left() + 20.0, rect.center().y - galley.size().y / 2.0), galley.size());
        ui.new_child(egui::UiBuilder::new().max_rect(at)).label(galley);
        if let Some(a) = action {
            let b = egui::Button::new(egui::RichText::new(a).size(14.0).color(Color32::WHITE)).fill(p.accent).stroke(Stroke::NONE).corner_radius(CornerRadius::same(8));
            let mut right = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::right_to_left(egui::Align::Center)));
            clicked = right.add(b).clicked();
        }
    });
    clicked
}

/// Small label above a value (the stat tiles while casting).
pub fn stat_tile(ui: &mut Ui, label: &str, value: &str, width: f32) {
    let p = pal(ui.ctx());
    egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0_f32, p.border)).corner_radius(CornerRadius::same(10)).inner_margin(Margin::symmetric(14, 12)).show(ui, |ui| {
        ui.set_width(width - 30.0);
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(egui::RichText::new(label).size(12.5).color(p.muted));
            ui.add(egui::Label::new(egui::RichText::new(value).font(bold(20.0)).color(p.text)).truncate());
        });
    });
}

/// Tag that tells a row's control what the row is called.
const ROW: &str = "row";

/// One settings row: title, grey description, control on the right, all centred
/// on the same line.
pub fn setting_row(ui: &mut Ui, title: &str, desc: &str, control: impl FnOnce(&mut Ui)) {
    let p = pal(ui.ctx());
    let right_w = 250.0_f32.min(ui.available_width() * 0.45);
    let text_w = ui.available_width() - right_w - 12.0;
    let layout = |text: &str, size: f32, color: Color32| ui.painter().layout(text.to_string(), regular(size), color, text_w);
    let title_g = layout(title, 14.5, p.text);
    let desc_g = (!desc.is_empty()).then(|| layout(desc, 12.5, p.muted));
    let text_h = title_g.size().y + desc_g.as_ref().map_or(0.0, |g| g.size().y + 2.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), (text_h + 14.0).max(44.0)), Sense::hover());
    let text = Rect::from_min_size(Pos2::new(rect.left(), rect.center().y - text_h / 2.0), Vec2::new(text_w, text_h));
    let mut left = ui.new_child(egui::UiBuilder::new().max_rect(text).layout(egui::Layout::top_down(egui::Align::Min)));
    left.spacing_mut().item_spacing.y = 2.0;
    left.label(title_g);
    if let Some(g) = desc_g {
        left.label(g);
    }
    let right = Rect::from_min_max(Pos2::new(rect.right() - right_w, rect.top()), rect.max);
    let stack = egui::UiStackInfo::new(egui::UiKind::GenericArea).with_tag_value(ROW, title.to_string());
    let mut right = ui.new_child(egui::UiBuilder::new().max_rect(right).layout(egui::Layout::right_to_left(egui::Align::Center)).ui_stack_info(stack));
    control(&mut right);
}

/// Rows inside one settings card, with dividers between them.
pub struct Group<'a> {
    pub ui: &'a mut Ui,
    first: bool,
}

impl Group<'_> {
    pub fn row(&mut self, title: &str, desc: &str, control: impl FnOnce(&mut Ui)) {
        self.divider();
        setting_row(self.ui, title, desc, control);
    }

    /// Free-form content inside the group.
    pub fn custom(&mut self, f: impl FnOnce(&mut Ui)) {
        self.divider();
        self.ui.add_space(8.0);
        f(self.ui);
        self.ui.add_space(8.0);
    }

    fn divider(&mut self) {
        if !self.first {
            let p = pal(self.ui.ctx());
            let r = self.ui.available_rect_before_wrap();
            self.ui.painter().hline(r.left()..=r.right(), r.top(), Stroke::new(1.0_f32, p.border));
            self.ui.add_space(1.0);
        }
        self.first = false;
    }
}

/// A card of settings rows, with an optional small heading above it.
pub fn group(ui: &mut Ui, heading: &str, f: impl FnOnce(&mut Group)) {
    let p = pal(ui.ctx());
    if !heading.is_empty() {
        ui.add_space(10.0);
        ui.label(egui::RichText::new(heading).font(bold(13.5)).color(p.faint));
        ui.add_space(2.0);
    }
    egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0_f32, p.border)).corner_radius(CornerRadius::same(12)).inner_margin(Margin::symmetric(18, 6)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 3.0;
        let mut g = Group { ui, first: true };
        f(&mut g);
    });
    ui.add_space(6.0);
}

/// Text tabs with a grey pill on the current one (settings sections).
pub fn tabs(ui: &mut Ui, options: &[&str], current: usize) -> Option<usize> {
    let p = pal(ui.ctx());
    let mut out = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (i, o) in options.iter().enumerate() {
            let sel = i == current;
            let font = if sel { bold(15.0) } else { regular(15.0) };
            let galley = ui.painter().layout_no_wrap(o.to_string(), font, p.text);
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + 26.0, 32.0), Sense::click());
            if sel {
                ui.painter().rect_filled(rect, CornerRadius::same(16), p.surface2);
            } else if resp.hovered() {
                ui.painter().rect_filled(rect, CornerRadius::same(16), p.hover);
            }
            ui.painter().galley(rect.center() - galley.size() / 2.0, galley, if sel { p.text } else { p.muted });
            describe(ui, &resp, egui::WidgetType::RadioButton, o, Some(sel), 16);
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                out = Some(i);
            }
        }
    });
    out
}

/// Big digits for a pairing PIN.
pub fn pin_digits(ui: &mut Ui, pin: &str, scale: f32) {
    let p = pal(ui.ctx());
    let n = pin.chars().count() as f32;
    let (w, h, gap) = (56.0 * scale, 70.0 * scale, 10.0 * scale);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(n * w + (n - 1.0).max(0.0) * gap, h), Sense::hover());
    for (i, ch) in pin.chars().enumerate() {
        let r = Rect::from_min_size(Pos2::new(rect.left() + i as f32 * (w + gap), rect.top()), Vec2::new(w, h));
        ui.painter().rect(r, CornerRadius::same(12), p.surface, Stroke::new(1.5_f32, p.accent), egui::StrokeKind::Inside);
        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, ch, bold(38.0 * scale), p.text);
    }
}
