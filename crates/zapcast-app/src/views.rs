//! Screens of the v6 layout, drawn from plain view data so they can be
//! rendered without a running publisher or viewer. `ui.rs` fills the data
//! from the engines and acts on what these functions return.
use crate::i18n::{t, tf};
use crate::icons::{self, Icon};
use crate::theme::{self, bold, pal, regular, Pal};
use eframe::egui::{self, Align2, Color32, CornerRadius, Margin, Pos2, Rect, Sense, Stroke, Ui, Vec2};

pub const TITLE_H: f32 = 48.0;

// ---------- Title bar ----------

/// How the window frame is drawn around our title bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chrome {
    /// No system frame: we draw minimize / maximize / close (Windows).
    Custom,
    /// macOS full-size content view: leave room for the traffic lights.
    MacInset,
    /// The system draws its own title bar above ours (Linux).
    Native,
}

pub struct TitleBar<'a> {
    pub logo: &'a egui::TextureHandle,
    /// 0 投影, 1 接收; None while the settings page is open.
    pub mode: Option<usize>,
    pub status: Option<(Color32, String)>,
    pub settings_open: bool,
    pub chrome: Chrome,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TitleOut {
    pub mode: Option<usize>,
    pub toggle_settings: bool,
}

pub fn title_bar(ctx: &egui::Context, bar: TitleBar) -> TitleOut {
    let p = pal(ctx);
    let mut out = TitleOut::default();
    egui::TopBottomPanel::top("title")
        .exact_height(TITLE_H)
        .frame(egui::Frame::new().fill(p.bar).stroke(Stroke::NONE))
        .show_separator_line(false)
        .show(ctx, |ui| {
            let rect = ui.max_rect();
            ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0_f32, p.border));
            // Dragging the empty bar moves the window; double-click maximizes.
            if bar.chrome != Chrome::Native {
                let bg = ui.interact(rect, ui.id().with("drag"), Sense::click_and_drag());
                if bg.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if bg.double_clicked() {
                    let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
                }
            }
            let left = if bar.chrome == Chrome::MacInset { 78.0 } else { 16.0 };
            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect.with_min_x(rect.left() + left)).layout(egui::Layout::left_to_right(egui::Align::Center)));
            let ui = &mut row;
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add(egui::Image::new((bar.logo.id(), Vec2::splat(24.0))));
            ui.label(egui::RichText::new("ZapCast").font(bold(15.5)).color(p.text));
            ui.add_space(14.0);
            // While settings are open no tab is selected; either tab leaves settings.
            if let Some(i) = theme::segmented(ui, &[t("投影"), t("接收")], bar.mode, true) {
                out.mode = Some(i);
            }
            // Window buttons and the gear, right to left.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if bar.chrome == Chrome::Custom {
                    window_buttons(ui);
                    ui.add_space(4.0);
                    let (sep, _) = ui.allocate_exact_size(Vec2::new(9.0, 20.0), Sense::hover());
                    ui.painter().vline(sep.center().x, sep.y_range(), Stroke::new(1.0_f32, p.border));
                } else {
                    ui.add_space(12.0);
                }
                ui.add_space(4.0);
                let gear = theme::icon_button(ui, Icon::Gear, t("設定"), 34.0, false, bar.settings_open);
                if gear.clicked() {
                    out.toggle_settings = true;
                }
            });
            // Status capsule, centred on the window.
            if let Some((dot, text)) = &bar.status {
                let font = regular(13.5);
                let max_w = (rect.width() - 2.0 * 330.0).max(120.0);
                let text = theme::elide(ui.painter(), text, &font, max_w - 40.0);
                let g = ui.painter().layout_no_wrap(text, font, p.muted);
                let w = g.size().x + 40.0;
                let r = Rect::from_center_size(Pos2::new(rect.center().x, rect.center().y), Vec2::new(w, 28.0));
                if r.left() > rect.left() + 300.0 {
                    let painter = ui.painter();
                    painter.rect_filled(r, CornerRadius::same(14), p.surface2);
                    painter.circle_filled(Pos2::new(r.left() + 16.0, r.center().y), 4.0, *dot);
                    painter.galley(Pos2::new(r.left() + 27.0, r.center().y - g.size().y / 2.0), g, p.muted);
                }
            }
        });
    out
}

fn window_buttons(ui: &mut Ui) {
    let p = pal(ui.ctx());
    let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
    let (icon, name) = if maximized { (Icon::Restore, t("還原視窗")) } else { (Icon::Maximize, t("最大化")) };
    let buttons = [(Icon::Close, t("關閉視窗"), 0u8), (icon, name, 1), (Icon::Minimize, t("最小化"), 2)];
    for (icon, name, which) in buttons {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(46.0, TITLE_H), Sense::click());
        let hovered = resp.hovered();
        let (fill, fg) = match (which, hovered) {
            (0, true) => (Color32::from_rgb(232, 17, 35), Color32::WHITE),
            (_, true) => (p.hover, p.text),
            _ => (Color32::TRANSPARENT, p.text),
        };
        ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
        icons::paint_width(ui.painter(), icon, Rect::from_center_size(rect.center(), Vec2::splat(16.0)), fg, 1.4);
        theme::describe(ui, &resp, egui::WidgetType::Button, name, None, 0);
        if resp.clicked() {
            let cmd = match which {
                0 => egui::ViewportCommand::Close,
                1 => egui::ViewportCommand::Maximized(!maximized),
                _ => egui::ViewportCommand::Minimized(true),
            };
            ui.ctx().send_viewport_cmd(cmd);
        }
    }
}

/// Resize handles along the edges of an undecorated window.
pub fn resize_edges(ctx: &egui::Context) {
    use egui::{CursorIcon, ResizeDirection as D};
    let (maximized, fullscreen) = ctx.input(|i| (i.viewport().maximized.unwrap_or(false), i.viewport().fullscreen.unwrap_or(false)));
    if maximized || fullscreen {
        return;
    }
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    let r = ctx.content_rect();
    let m = 5.0;
    let (l, rt, tp, b) = (pos.x - r.left() < m, r.right() - pos.x < m, pos.y - r.top() < m, r.bottom() - pos.y < m);
    let dir = match (l, rt, tp, b) {
        (true, _, true, _) => Some((D::NorthWest, CursorIcon::ResizeNorthWest)),
        (_, true, true, _) => Some((D::NorthEast, CursorIcon::ResizeNorthEast)),
        (true, _, _, true) => Some((D::SouthWest, CursorIcon::ResizeSouthWest)),
        (_, true, _, true) => Some((D::SouthEast, CursorIcon::ResizeSouthEast)),
        (true, ..) => Some((D::West, CursorIcon::ResizeWest)),
        (_, true, ..) => Some((D::East, CursorIcon::ResizeEast)),
        (_, _, true, _) => Some((D::North, CursorIcon::ResizeNorth)),
        (.., true) => Some((D::South, CursorIcon::ResizeSouth)),
        _ => None,
    };
    if let Some((d, cursor)) = dir {
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(d));
        }
    }
}

// ---------- Publisher: pick a device and a source ----------

#[derive(Debug, Clone, PartialEq)]
pub enum DeviceStatus {
    Ready,
    /// Someone else is casting to it (their name if known).
    Busy(Option<String>),
    Incompatible,
    /// Peer protocol is newer than ours and the two cannot talk.
    PeerNewer,
}

#[derive(Debug, Clone)]
pub struct DeviceRow {
    pub name: String,
    pub ip: String,
    pub status: DeviceStatus,
    pub pin: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceArt {
    Screen,
    Window,
    TestPattern,
}

#[derive(Debug, Clone)]
pub struct SourceCard {
    pub label: String,
    pub sub: String,
    pub art: SourceArt,
}

pub struct Picker<'a> {
    pub devices: &'a [DeviceRow],
    pub selected_device: &'a mut Option<usize>,
    pub manual_open: &'a mut bool,
    pub manual_addr: &'a mut String,
    pub sources: &'a [SourceCard],
    pub selected_source: &'a mut usize,
    /// 0 全部, 1 螢幕, 2 視窗.
    pub source_tab: &'a mut usize,
    pub send_audio: &'a mut bool,
    /// 0 鏡像, 1 延伸到這台. Hidden when `extend_available` is false.
    pub cast_mode: &'a mut usize,
    pub extend_available: bool,
    /// Button text and whether it can be pressed.
    pub cta: (String, bool),
    /// The search has come up empty for a while: say what to check.
    pub none_found: bool,
    /// Message about the cast that just ended, with a "got it" action.
    pub ended: Option<(Color32, String)>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct PickerOut {
    pub refresh: bool,
    pub cast: bool,
    pub dismiss_ended: bool,
    pub firewall: bool,
    /// "Share to browsers" was pressed.
    pub share: bool,
}

fn tab_fits(tab: usize, art: SourceArt) -> bool {
    match tab {
        1 => art != SourceArt::Window,
        2 => art == SourceArt::Window,
        _ => true,
    }
}

fn device_icon(name: &str) -> Icon {
    let n = name.to_lowercase();
    if n.contains("電視") || n.contains("电视") || n.contains("tv") {
        Icon::Tv
    } else if n.contains("筆電") || n.contains("笔记本") || n.contains("laptop") || n.contains("macbook") {
        Icon::Laptop
    } else {
        Icon::Monitor
    }
}

pub fn picker(ui: &mut Ui, v: Picker) -> PickerOut {
    let p = pal(ui.ctx());
    let mut out = PickerOut::default();
    if let Some((dot, msg)) = &v.ended {
        out.dismiss_ended = theme::info_bar(ui, *dot, msg, Some(t("知道了")));
        ui.add_space(12.0);
    }
    let gap = 16.0;
    // The button under the cards must stay inside the window, whatever its size.
    let y = ui.spacing().item_spacing.y;
    let footer = 20.0 + 44.0 + 26.0 + 3.0 * y + if v.extend_available { 42.0 + 2.0 * y } else { 0.0 };
    let card_h = (ui.available_height() - footer).max(200.0);
    let col_w = ((ui.available_width() - gap) / 2.0).max(200.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        // Devices.
        ui.allocate_ui_with_layout(Vec2::new(col_w, card_h), egui::Layout::top_down(egui::Align::Min), |ui| {
            theme::card(p).show(ui, |ui| {
                ui.set_width(col_w - 38.0);
                ui.set_height(card_h - 38.0);
                ui.horizontal(|ui| {
                    theme::section_title(ui, t("接收裝置"), t("同一個網路上"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::icon_button(ui, Icon::Refresh, t("重新整理"), 32.0, true, false).clicked() {
                            out.refresh = true;
                        }
                    });
                });
                ui.add_space(8.0);
                let list_h = (ui.available_height() - if *v.manual_open { 74.0 } else { 34.0 }).max(80.0);
                egui::ScrollArea::vertical().id_salt("devices").max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    if v.devices.is_empty() && v.none_found {
                        ui.label(egui::RichText::new(t("還沒找到接收裝置")).font(bold(15.0)).color(p.text));
                        for step in [t("1. 在要顯示畫面的電腦上也打開 ZapCast，切到「接收」。"), t("2. 兩台連到同一個 Wi‑Fi 或網路。"), t("3. 兩台的防火牆都要允許 ZapCast。")] {
                            ui.add(egui::Label::new(egui::RichText::new(step).size(13.5).color(p.muted)).wrap());
                        }
                        if cfg!(windows) && theme::ghost_button(ui, None, t("打開防火牆設定")).clicked() {
                            out.firewall = true;
                        }
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(13.0).color(p.faint));
                            ui.label(egui::RichText::new(t("找到後會自動出現在這裡")).size(12.5).color(p.faint));
                        });
                    } else if v.devices.is_empty() {
                        ui.add_space(24.0);
                        ui.vertical_centered(|ui| {
                            ui.add(egui::Spinner::new().size(20.0).color(p.faint));
                            ui.label(egui::RichText::new(t("正在搜尋裝置…")).size(14.0).color(p.muted));
                        });
                    }
                    let manual = !v.manual_addr.trim().is_empty() && *v.manual_open;
                    for (i, d) in v.devices.iter().enumerate() {
                        let sel = *v.selected_device == Some(i) && !manual;
                        if device_row(ui, d, sel).clicked() && d.status != DeviceStatus::Incompatible {
                            *v.selected_device = Some(i);
                            *v.manual_open = false;
                        }
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.label(egui::RichText::new(t("找不到裝置？")).size(14.0).color(p.muted));
                    if theme::link(ui, t("輸入 IP 位址")).clicked() {
                        *v.manual_open = !*v.manual_open;
                    }
                });
                if *v.manual_open {
                    ui.add_space(4.0);
                    let edit = egui::TextEdit::singleline(v.manual_addr).hint_text(egui::RichText::new("192.168.1.20").color(p.faint)).desired_width(220.0).margin(Margin::symmetric(10, 7)).font(regular(14.5));
                    ui.add(edit);
                }
            });
        });
        // Sources.
        ui.allocate_ui_with_layout(Vec2::new(col_w, card_h), egui::Layout::top_down(egui::Align::Min), |ui| {
            theme::card(p).show(ui, |ui| {
                ui.set_width(col_w - 38.0);
                ui.set_height(card_h - 38.0);
                ui.horizontal(|ui| {
                    theme::section_title(ui, t("要投影的畫面"), "");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let labels = [t("全部"), t("螢幕"), t("視窗")];
                        if let Some(i) = theme::segmented(ui, &labels, Some(*v.source_tab), false) {
                            *v.source_tab = i;
                            let tab = i;
                            if !v.sources.get(*v.selected_source).is_some_and(|s| tab_fits(tab, s.art)) {
                                if let Some(j) = v.sources.iter().position(|s| tab_fits(tab, s.art)) {
                                    *v.selected_source = j;
                                }
                            }
                        }
                    });
                });
                ui.add_space(8.0);
                let grid_h = (ui.available_height() - 50.0).max(80.0);
                let tab = *v.source_tab;
                egui::ScrollArea::vertical().id_salt("sources").max_height(grid_h).auto_shrink([false, false]).show(ui, |ui| {
                    let shown: Vec<usize> = (0..v.sources.len()).filter(|&i| tab_fits(tab, v.sources[i].art)).collect();
                    if shown.is_empty() {
                        ui.add_space(24.0);
                        ui.vertical_centered(|ui| ui.label(egui::RichText::new(t("沒有可以投影的畫面")).size(14.0).color(p.muted)));
                    }
                    let w = ((ui.available_width() - 14.0) / 2.0).max(60.0);
                    for pair in shown.chunks(2) {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = 14.0;
                            for &i in pair {
                                if source_card(ui, &v.sources[i], *v.selected_source == i, w).clicked() {
                                    *v.selected_source = i;
                                }
                            }
                        });
                        ui.add_space(6.0);
                    }
                });
                let r = ui.available_rect_before_wrap();
                ui.painter().hline(r.x_range(), r.top() + 4.0, Stroke::new(1.0_f32, p.border));
                ui.add_space(14.0);
                theme::checkbox(ui, v.send_audio, t("同時傳送電腦的聲音"));
            });
        });
    });
    ui.add_space(20.0);
    ui.vertical_centered(|ui| {
        if v.extend_available {
            let labels = [t("鏡像"), t("當作第二螢幕")];
            if let Some(i) = theme::segmented(ui, &labels, Some(*v.cast_mode), false) {
                *v.cast_mode = i;
            }
            ui.add_space(10.0);
        }
        if theme::primary_button(ui, &v.cta.0, v.cta.1, None, 360.0).clicked() {
            out.cast = true;
        }
        ui.add_space(6.0);
        if !v.sources.is_empty() && theme::link(ui, t("或分享到同一個網路的瀏覽器")).clicked() {
            out.share = true;
        }
    });
    out
}

fn device_row(ui: &mut Ui, d: &DeviceRow, selected: bool) -> egui::Response {
    let p = pal(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 60.0), Sense::click());
    let painter = ui.painter();
    let dim = d.status != DeviceStatus::Ready;
    let (fill, stroke) = if selected {
        (p.accent_soft, Stroke::new(1.5_f32, p.accent))
    } else if resp.hovered() && d.status != DeviceStatus::Incompatible {
        (p.hover, Stroke::new(1.0_f32, p.border))
    } else {
        (p.surface, Stroke::new(1.0_f32, p.border))
    };
    painter.rect(rect, CornerRadius::same(10), fill, stroke, egui::StrokeKind::Inside);
    let bubble = Rect::from_min_size(Pos2::new(rect.left() + 12.0, rect.center().y - 19.0), Vec2::splat(38.0));
    painter.rect_filled(bubble, CornerRadius::same(9), if selected { p.surface } else { p.surface2 });
    icons::paint(painter, device_icon(&d.name), bubble.shrink(9.0), if selected { p.accent } else if dim { p.muted } else { p.text });
    let x = bubble.right() + 12.0;
    let right_pad = 44.0;
    let name_font = bold(15.0);
    let name = theme::elide(painter, &d.name, &name_font, rect.right() - right_pad - x);
    painter.text(Pos2::new(x, rect.center().y - 9.0), Align2::LEFT_CENTER, name, name_font, if dim { p.muted } else { p.text });
    let status = match &d.status {
        DeviceStatus::Ready if d.pin => t("需要輸入 PIN").to_string(),
        DeviceStatus::Ready => t("可以投影").to_string(),
        DeviceStatus::Busy(Some(by)) => tf("{by} 正在投影", &[("by", by)]),
        DeviceStatus::Busy(None) => t("正在接收別人的投影").to_string(),
        DeviceStatus::Incompatible => t("版本不相容，請更新 ZapCast").to_string(),
        DeviceStatus::PeerNewer => t("對方的 ZapCast 比較新，請先更新").to_string(),
    };
    let sub = if d.ip.is_empty() { status } else { format!("{} · {}", d.ip, status) };
    let sub_font = regular(12.5);
    let sub = theme::elide(painter, &sub, &sub_font, rect.right() - right_pad - x);
    let sub_color = if matches!(d.status, DeviceStatus::Incompatible | DeviceStatus::PeerNewer) { p.danger } else { p.muted };
    painter.text(Pos2::new(x, rect.center().y + 11.0), Align2::LEFT_CENTER, &sub, sub_font, sub_color);
    let mark = Rect::from_center_size(Pos2::new(rect.right() - 24.0, rect.center().y), Vec2::splat(20.0));
    if selected {
        painter.circle_filled(mark.center(), 10.0, p.accent);
        icons::paint_width(painter, Icon::Check, mark.shrink(4.0), Color32::WHITE, 2.6);
    } else if d.pin {
        icons::paint(painter, Icon::Lock, mark, p.muted);
    }
    theme::describe(ui, &resp, egui::WidgetType::RadioButton, &format!("{} {sub}", d.name), Some(selected), 10);
    if d.status == DeviceStatus::Incompatible {
        resp
    } else {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }
}

fn source_card(ui: &mut Ui, s: &SourceCard, selected: bool, w: f32) -> egui::Response {
    let p = pal(ui.ctx());
    let thumb_h = (w * 0.56).round();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, thumb_h + 46.0), Sense::click());
    let painter = ui.painter();
    let thumb = Rect::from_min_size(rect.min, Vec2::new(w, thumb_h));
    paint_art(painter, thumb.shrink(3.0), p, s.art);
    if selected {
        painter.rect_stroke(thumb.shrink(1.0), CornerRadius::same(10), Stroke::new(2.0_f32, p.accent), egui::StrokeKind::Middle);
    } else if resp.hovered() {
        painter.rect_stroke(thumb.shrink(2.0), CornerRadius::same(9), Stroke::new(1.0_f32, p.faint), egui::StrokeKind::Middle);
    }
    if s.art == SourceArt::Window {
        let badge = Rect::from_min_size(Pos2::new(thumb.left() + 10.0, thumb.bottom() - 32.0), Vec2::new(26.0, 20.0));
        painter.rect_filled(badge, CornerRadius::same(5), Color32::from_black_alpha(140));
        icons::paint_width(painter, Icon::Window, badge.shrink2(Vec2::new(6.0, 3.0)), Color32::WHITE, 2.0);
    }
    let font = bold(14.5);
    let label = theme::elide(painter, &s.label, &font, w - 4.0);
    painter.text(Pos2::new(rect.left() + 2.0, thumb.bottom() + 6.0), Align2::LEFT_TOP, label, font, p.text);
    let sub_font = regular(12.5);
    let sub = theme::elide(painter, &s.sub, &sub_font, w - 4.0);
    painter.text(Pos2::new(rect.left() + 2.0, thumb.bottom() + 27.0), Align2::LEFT_TOP, sub, sub_font, p.muted);
    theme::describe(ui, &resp, egui::WidgetType::RadioButton, &s.label, Some(selected), 10);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Stand-in picture for a source (we have no live thumbnails yet).
pub fn paint_art(painter: &egui::Painter, r: Rect, p: &Pal, art: SourceArt) {
    let paper = if p.dark { Color32::from_rgb(58, 60, 67) } else { Color32::WHITE };
    painter.rect_filled(r, CornerRadius::same(8), p.art.gamma_multiply(if p.dark { 1.0 } else { 0.55 }).to_opaque());
    let at = |fx: f32, fy: f32| Pos2::new(r.left() + r.width() * fx, r.top() + r.height() * fy);
    let rr = |x0: f32, y0: f32, x1: f32, y1: f32| Rect::from_min_max(at(x0, y0), at(x1, y1));
    match art {
        SourceArt::Screen => {
            painter.rect_filled(rr(0.08, 0.10, 0.58, 0.85), CornerRadius::same(3), paper);
            painter.rect_filled(rr(0.08, 0.10, 0.58, 0.22), CornerRadius::same(3), p.art);
            painter.rect_filled(rr(0.45, 0.38, 0.92, 0.85), CornerRadius::same(3), paper);
            painter.rect_filled(rr(0.45, 0.38, 0.92, 0.46), CornerRadius::same(3), p.art2);
            painter.rect_filled(rr(0.0, 0.90, 1.0, 1.0), CornerRadius { nw: 0, ne: 0, sw: 8, se: 8 }, p.art);
        }
        SourceArt::Window => {
            painter.rect_filled(rr(0.10, 0.10, 0.90, 0.90), CornerRadius::same(3), paper);
            for (i, wf) in [0.55, 0.65, 0.55, 0.65, 0.40].iter().enumerate() {
                let y = 0.26 + i as f32 * 0.12;
                painter.rect_filled(rr(0.18, y, 0.18 + wf, y + 0.03), CornerRadius::same(2), p.art);
            }
        }
        SourceArt::TestPattern => {
            let bars = [(192, 192, 192), (192, 192, 0), (0, 192, 192), (0, 192, 0), (192, 0, 192), (192, 0, 0), (0, 0, 192)];
            let inner = r.shrink(8.0);
            let bw = inner.width() / bars.len() as f32;
            for (i, (cr, cg, cb)) in bars.iter().enumerate() {
                let b = Rect::from_min_size(Pos2::new(inner.left() + i as f32 * bw, inner.top()), Vec2::new(bw + 0.5, inner.height()));
                painter.rect_filled(b, CornerRadius::ZERO, Color32::from_rgb(*cr, *cg, *cb).gamma_multiply(if p.dark { 0.8 } else { 1.0 }));
            }
        }
    }
}

// ---------- Publisher: casting ----------

#[derive(Debug, Clone, PartialEq)]
pub enum CastPhase {
    /// 0 = first try; n = reconnect attempt n.
    Connecting(u32),
    WaitingPin,
    WaitingAccept,
    Casting,
}

pub struct CastingView<'a> {
    pub device: &'a str,
    pub ip: &'a str,
    pub phase: CastPhase,
    pub elapsed: Option<std::time::Duration>,
    pub latency: String,
    pub bitrate: String,
    pub encoder: String,
    pub loss: String,
    pub source_label: &'a str,
    pub source_art: SourceArt,
    pub resolution: String,
    pub audio: bool,
    pub skipped: &'a [(String, String)],
}

pub fn clock(d: std::time::Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Returns true when 停止投影 was pressed.
pub fn casting(ui: &mut Ui, v: CastingView) -> bool {
    let p = pal(ui.ctx());
    let gap = 16.0;
    let card_h = (ui.available_height() - 44.0 - 20.0).max(240.0);
    let col_w = ((ui.available_width() - gap) / 2.0).max(200.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.allocate_ui_with_layout(Vec2::new(col_w, card_h), egui::Layout::top_down(egui::Align::Min), |ui| {
            theme::card(p).show(ui, |ui| {
                let inner_w = col_w - 38.0;
                ui.set_width(inner_w);
                ui.set_height(card_h - 38.0);
                theme::section_title(ui, t("正在投影到"), "");
                ui.add_space(8.0);
                // Device block.
                let (rect, _) = ui.allocate_exact_size(Vec2::new(inner_w, 92.0), Sense::hover());
                let painter = ui.painter();
                painter.rect(rect, CornerRadius::same(12), p.accent_soft, Stroke::new(1.5_f32, p.accent), egui::StrokeKind::Inside);
                let bubble = Rect::from_min_size(Pos2::new(rect.left() + 14.0, rect.center().y - 26.0), Vec2::splat(52.0));
                painter.rect_filled(bubble, CornerRadius::same(12), p.surface);
                icons::paint(painter, device_icon(v.device), bubble.shrink(13.0), p.accent);
                let x = bubble.right() + 16.0;
                let name_font = bold(21.0);
                let name = theme::elide(painter, v.device, &name_font, rect.right() - 16.0 - x);
                painter.text(Pos2::new(x, rect.center().y - 12.0), Align2::LEFT_CENTER, name, name_font, p.text);
                let (dot, line) = match &v.phase {
                    CastPhase::Casting => (p.ok, tf("已連線 {time}", &[("time", &v.elapsed.map(clock).unwrap_or_default())])),
                    CastPhase::Connecting(0) => (p.warn, t("連線中…").to_string()),
                    CastPhase::Connecting(n) => (p.warn, tf("連線中斷，正在重新連線（第 {n} 次）…", &[("n", n)])),
                    CastPhase::WaitingPin => (p.warn, t("等你輸入對方螢幕上的 PIN").to_string()),
                    CastPhase::WaitingAccept => (p.warn, t("等對方接受…").to_string()),
                };
                let line = if v.ip.is_empty() { line } else { format!("{line} · {}", v.ip) };
                painter.circle_filled(Pos2::new(x + 4.0, rect.center().y + 16.0), 4.0, dot);
                let sub_font = regular(13.5);
                let line = theme::elide(painter, &line, &sub_font, rect.right() - 16.0 - x - 14.0);
                painter.text(Pos2::new(x + 14.0, rect.center().y + 16.0), Align2::LEFT_CENTER, line, sub_font, p.muted);
                ui.add_space(14.0);
                let tile_w = (inner_w - 12.0) / 2.0;
                for row in [[(t("延遲"), &v.latency), (t("碼率"), &v.bitrate)], [(t("編碼器"), &v.encoder), (t("掉包"), &v.loss)]] {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        for (label, value) in row {
                            theme::stat_tile(ui, label, value, tile_w);
                        }
                    });
                    ui.add_space(4.0);
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    if !v.skipped.is_empty() {
                        let list = v.skipped.iter().map(|(n, why)| format!("{n}：{why}")).collect::<Vec<_>>().join("\n");
                        ui.label(egui::RichText::new(tf("沒用上的編碼器（{n}）", &[("n", &v.skipped.len())])).size(12.5).color(p.faint)).on_hover_text(list);
                    }
                    ui.label(egui::RichText::new(t("畫質會依網路速度自動調整")).size(13.0).color(p.faint));
                });
            });
        });
        ui.allocate_ui_with_layout(Vec2::new(col_w, card_h), egui::Layout::top_down(egui::Align::Min), |ui| {
            theme::card(p).show(ui, |ui| {
                let inner_w = col_w - 38.0;
                ui.set_width(inner_w);
                ui.set_height(card_h - 38.0);
                theme::section_title(ui, t("正在投影的畫面"), "");
                ui.add_space(8.0);
                let h = (inner_w * 0.56).min(ui.available_height() - 90.0).max(60.0);
                let (r, _) = ui.allocate_exact_size(Vec2::new(inner_w, h), Sense::hover());
                paint_art(ui.painter(), r, p, v.source_art);
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let font = bold(14.5);
                    let res_w = ui.painter().layout_no_wrap(v.resolution.clone(), regular(13.0), p.muted).size().x;
                    let label = theme::elide(ui.painter(), v.source_label, &font, inner_w - res_w - 20.0);
                    ui.label(egui::RichText::new(label).font(font).color(p.text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(egui::RichText::new(&v.resolution).size(13.0).color(p.muted));
                    });
                });
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(t("同時傳送電腦的聲音")).size(14.5).color(p.text));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let (dot, text) = if v.audio { (p.ok, t("開啟")) } else { (p.faint, t("關閉")) };
                            theme::pill(ui, text, Some(dot), 12.5);
                        });
                    });
                    ui.add_space(6.0);
                    let r = ui.available_rect_before_wrap();
                    ui.painter().hline(r.x_range(), r.bottom(), Stroke::new(1.0_f32, p.border));
                });
            });
        });
    });
    ui.add_space(20.0);
    let mut stop = false;
    ui.vertical_centered(|ui| {
        stop = theme::primary_button(ui, t("停止投影"), true, Some(p.danger), 360.0).clicked();
    });
    stop
}

// ---------- Viewer: standby ----------

#[derive(Debug, Clone, PartialEq)]
pub enum StandbyPhase {
    Idle,
    /// A sender was accepted; the first picture is on its way.
    Starting(String),
    /// Miracast is connected, but Windows is presenting the picture.
    MiracastHosted(String),
    /// AirPlay is connected, but UxPlay shows the picture in its own window.
    AirPlayHosted(String),
    Audio { from: String, title: Option<String>, artist: Option<String> },
}

pub struct Standby<'a> {
    pub logo: &'a egui::TextureHandle,
    pub name: &'a str,
    pub ips: &'a [String],
    pub phase: StandbyPhase,
    pub pin: Option<&'a str>,
    pub airplay_on: bool,
    /// Dot colour and text of the AirPlay chip; hover text for details.
    pub airplay: (Color32, String, Option<String>),
    /// UxPlay is missing: clicking the AirPlay chip opens the install steps.
    pub airplay_fix: bool,
    pub miracast_on: bool,
    /// Dot colour and text of the Miracast chip; hover text for details.
    pub miracast: (Color32, String, Option<String>),
    pub fullscreen: bool,
    /// Height at the bottom that belongs to the browser cast panel.
    pub reserve_bottom: f32,
    /// Error from starting the receiver, if it failed.
    pub error: Option<&'a str>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct StandbyOut {
    pub fullscreen: bool,
    pub pin_settings: bool,
    pub retry: bool,
    /// The AirPlay chip was clicked to see how to install UxPlay.
    pub airplay_setup: bool,
}

pub fn standby(ui: &mut Ui, v: Standby) -> StandbyOut {
    let p = pal(ui.ctx());
    let mut out = StandbyOut::default();
    let rect = ui.max_rect();
    // Scale up on big screens (a TV in full screen).
    let body_h = rect.height() - v.reserve_bottom;
    let k = (body_h / 552.0).clamp(1.0, 2.2);
    let mut col = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(24.0)).layout(egui::Layout::top_down(egui::Align::Center)));
    let ui = &mut col;
    let content_h = (if v.pin.is_some() { 420.0 } else { 330.0 }) * k;
    // In a small window the text matters more than the logo.
    let logo = body_h >= content_h;
    ui.add_space(((body_h - content_h) / 2.0 - 24.0).max(0.0));
    if logo {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(56.0 * k), Sense::hover());
        ui.painter().image(v.logo.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        ui.add_space(16.0 * k);
    }
    ui.label(egui::RichText::new(v.name).font(bold(40.0 * k)).color(p.text));
    ui.add_space(2.0 * k);
    if !v.ips.is_empty() {
        ui.label(egui::RichText::new(v.ips.join("  ·  ")).size(15.0 * k).color(p.muted));
    }
    ui.add_space(26.0 * k);
    if let Some(e) = v.error {
        ui.horizontal(|ui| {
            let w = ui.painter().layout_no_wrap(e.to_string(), regular(14.5 * k), p.danger).size().x.min(rect.width() - 80.0);
            ui.add_space(((ui.available_width() - w - 30.0) / 2.0).max(0.0));
            let (ir, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
            icons::paint(ui.painter(), Icon::Warn, ir, p.danger);
            ui.add(egui::Label::new(egui::RichText::new(e).size(14.5 * k).color(p.danger)).wrap());
        });
        ui.add_space(10.0);
        if theme::ghost_button(ui, Some(Icon::Refresh), t("重試")).clicked() {
            out.retry = true;
        }
    } else {
        match &v.phase {
            StandbyPhase::Idle => {
                let line = if v.airplay_on && v.miracast_on {
                    tf("在其他電腦打開 ZapCast，或用 AirPlay、Miracast 選「{name}」", &[("name", &v.name)])
                } else if v.miracast_on {
                    tf("在其他電腦打開 ZapCast，或用 Windows「投影」選「{name}」", &[("name", &v.name)])
                } else if v.airplay_on {
                    tf("在其他電腦打開 ZapCast，或在 iPhone、Mac 用螢幕鏡像選「{name}」", &[("name", &v.name)])
                } else {
                    tf("在其他電腦打開 ZapCast，選「{name}」就能投影過來", &[("name", &v.name)])
                };
                ui.add(egui::Label::new(egui::RichText::new(line).size(15.0 * k).color(p.muted)).wrap());
                if v.airplay_on {
                    ui.add_space(6.0 * k);
                    ui.add(egui::Label::new(egui::RichText::new(t("Mac 若要當成獨立顯示器：螢幕鏡像輸出後選「作為獨立顯示器使用」。")).size(13.5 * k).color(p.faint)).wrap());
                }
            }
            StandbyPhase::Starting(from) => {
                ui.horizontal(|ui| {
                    let text = tf("{name} 正在投影過來…", &[("name", from)]);
                    let w = ui.painter().layout_no_wrap(text.clone(), regular(16.0 * k), p.text).size().x + 28.0;
                    ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
                    ui.add(egui::Spinner::new().size(16.0 * k).color(p.accent));
                    ui.label(egui::RichText::new(text).size(16.0 * k).color(p.text));
                });
            }
            StandbyPhase::MiracastHosted(from) => {
                ui.label(egui::RichText::new(tf("{name} 正在以 Miracast 投影", &[("name", from)])).size(16.0 * k).color(p.ok));
                ui.add_space(6.0 * k);
                ui.add(egui::Label::new(egui::RichText::new(t("畫面由 Windows 顯示，ZapCast 負責連線與搶佔。")).size(13.5 * k).color(p.muted)).wrap());
            }
            StandbyPhase::AirPlayHosted(from) => {
                ui.label(egui::RichText::new(tf("{name} 正在以 AirPlay 投影", &[("name", from)])).size(16.0 * k).color(p.ok));
                ui.add_space(6.0 * k);
                ui.add(egui::Label::new(egui::RichText::new(t("畫面顯示在 UxPlay 的視窗裡。")).size(13.5 * k).color(p.muted)).wrap());
            }
            StandbyPhase::Audio { from, title, artist } => {
                ui.label(egui::RichText::new(tf("{name} 正在播放", &[("name", from)])).size(15.0 * k).color(p.ok));
                if let Some(ti) = title {
                    ui.label(egui::RichText::new(ti).font(bold(26.0 * k)).color(p.text));
                }
                if let Some(a) = artist {
                    ui.label(egui::RichText::new(a).size(16.0 * k).color(p.muted));
                }
            }
        }
        ui.add_space(20.0 * k);
        // Status chips.
        let mut chips = vec![(p.ok, t("ZapCast 可接收").to_string(), None)];
        chips.push(v.airplay.clone());
        if v.miracast_on || !v.miracast.1.is_empty() {
            chips.push(v.miracast.clone());
        }
        let font = regular(13.5 * k);
        let widths: Vec<f32> = chips.iter().map(|(_, s, _)| ui.painter().layout_no_wrap(s.clone(), font.clone(), p.muted).size().x + 44.0 * k).collect();
        let gap = 16.0 * k;
        let total = widths.iter().sum::<f32>() + gap * (chips.len().saturating_sub(1) as f32);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
            for (i, (dot, text, hover)) in chips.iter().enumerate() {
                let mut r = theme::pill(ui, text, Some(*dot), 13.5 * k);
                if i == 1 && v.airplay_fix {
                    r = r.interact(Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    if r.clicked() {
                        out.airplay_setup = true;
                    }
                }
                if let Some(h) = hover {
                    r.on_hover_text(h);
                }
            }
        });
    }
    if let Some(pin) = v.pin {
        ui.add_space(26.0 * k);
        ui.label(egui::RichText::new(t("配對 PIN")).size(14.0 * k).color(p.muted));
        ui.add_space(4.0);
        theme::pin_digits(ui, pin, k);
    }
    // Bottom-right buttons; in full screen only a hint that fades out.
    let bottom = Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - 64.0), rect.right_bottom() - Vec2::new(24.0, 16.0));
    let mut b = ui.new_child(egui::UiBuilder::new().max_rect(bottom).layout(egui::Layout::right_to_left(egui::Align::Center)));
    if v.fullscreen {
        let idle = ui.input(|i| i.pointer.time_since_last_movement());
        if idle < 3.0 {
            b.label(egui::RichText::new(t("按 Esc 離開全螢幕")).size(13.0 * k).color(p.faint));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
        }
    } else {
        if theme::ghost_button(&mut b, Some(Icon::Lock), t("PIN 配對")).clicked() {
            out.pin_settings = true;
        }
        b.add_space(4.0);
        if theme::ghost_button(&mut b, Some(Icon::Fullscreen), t("全螢幕")).clicked() {
            out.fullscreen = true;
        }
    }
    out
}

// ---------- Viewer: playing ----------

pub struct Playing<'a> {
    pub from: &'a str,
    pub height: u32,
    pub fps: f32,
    /// Show the overlay (pointer moved lately or the cast just started).
    pub show_controls: bool,
    pub fullscreen: bool,
    /// Offer the turn button (a phone's screen can arrive sideways).
    pub can_turn: bool,
    /// Whether black bars are being hidden; None when that does not apply.
    pub hide_bars: Option<bool>,
    /// Numbers for the "show stats" setting.
    pub stats: Option<String>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct PlayingOut {
    pub fullscreen: bool,
    pub turn: bool,
    pub toggle_bars: bool,
    pub end: bool,
}

/// Overlay drawn on top of the video.
pub fn playing_overlay(ui: &mut Ui, rect: Rect, v: Playing) -> PlayingOut {
    let p = pal(ui.ctx());
    let mut out = PlayingOut::default();
    if let Some(s) = &v.stats {
        let font = egui::FontId::monospace(13.0);
        let g = ui.painter().layout(s.clone(), font, Color32::WHITE, 600.0);
        let r = Rect::from_min_size(Pos2::new(rect.right() - g.size().x - 36.0, rect.top() + 16.0), g.size() + Vec2::splat(20.0));
        ui.painter().rect_filled(r, CornerRadius::same(10), Color32::from_black_alpha(150));
        ui.painter().galley(r.min + Vec2::splat(10.0), g, Color32::WHITE);
    }
    if !v.show_controls {
        return out;
    }
    let card = if p.dark { Color32::from_rgba_unmultiplied(30, 31, 36, 235) } else { Color32::from_rgba_unmultiplied(255, 255, 255, 240) };
    // Source pill, top left.
    let mut label = tf("來自 {name}", &[("name", &v.from)]);
    if v.height > 0 {
        label += &format!(" · {}p", v.height);
    }
    if v.fps > 0.5 {
        label += &format!(" · {:.0} fps", v.fps);
    }
    let font = regular(14.0);
    let g = ui.painter().layout_no_wrap(label, font, p.text);
    let pill = Rect::from_min_size(rect.min + Vec2::new(20.0, 20.0), Vec2::new(g.size().x + 46.0, 34.0));
    ui.painter().rect_filled(pill, CornerRadius::same(17), card);
    ui.painter().circle_filled(Pos2::new(pill.left() + 18.0, pill.center().y), 4.5, p.ok);
    ui.painter().galley(Pos2::new(pill.left() + 31.0, pill.center().y - g.size().y / 2.0), g, p.text);
    // Control bar, bottom centre.
    let bar = Rect::from_center_size(Pos2::new(rect.center().x, rect.bottom() - 52.0), Vec2::new(220.0 + 46.0 * (v.can_turn as u8 + v.hide_bars.is_some() as u8) as f32, 60.0));
    ui.painter().rect(bar, CornerRadius::same(14), card, Stroke::new(1.0_f32, p.border.gamma_multiply(0.6)), egui::StrokeKind::Inside);
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(Vec2::new(10.0, 8.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    row.spacing_mut().item_spacing.x = 10.0;
    let (icon, name) = if v.fullscreen { (Icon::Restore, t("離開全螢幕")) } else { (Icon::Fullscreen, t("全螢幕")) };
    if theme::icon_button(&mut row, icon, name, 36.0, false, false).clicked() {
        out.fullscreen = true;
    }
    if v.can_turn && theme::icon_button(&mut row, Icon::Refresh, t("旋轉畫面（R）"), 36.0, false, false).clicked() {
        out.turn = true;
    }
    if let Some(on) = v.hide_bars {
        let name = if on { t("自動去黑邊：開（B）") } else { t("自動去黑邊：關（B）") };
        out.toggle_bars = theme::icon_button(&mut row, Icon::Maximize, name, 36.0, false, on).clicked();
    }
    if theme::primary_button(&mut row, t("結束接收"), true, Some(p.danger), 150.0).clicked() {
        out.end = true;
    }
    out
}

// ---------- Dialogs ----------

/// Centred modal card. Returns what `body` returns.
pub fn dialog<R>(ctx: &egui::Context, id: &str, title: &str, body: impl FnOnce(&mut Ui) -> R) -> R {
    let p = pal(ctx);
    let frame = egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0_f32, p.border)).corner_radius(CornerRadius::same(14)).inner_margin(Margin::same(24)).shadow(ctx.style().visuals.window_shadow);
    egui::Modal::new(egui::Id::new(id))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(egui::RichText::new(title).font(bold(18.0)).color(p.text));
            ui.add_space(8.0);
            body(ui)
        })
        .inner
}

/// A pair of dialog buttons, right aligned: secondary then primary.
/// Returns (primary clicked, secondary clicked).
pub fn dialog_buttons(ui: &mut Ui, primary: &str, secondary: &str, danger: bool) -> (bool, bool) {
    let p = pal(ui.ctx());
    let mut res = (false, false);
    ui.add_space(16.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let w = ui.painter().layout_no_wrap(primary.to_string(), bold(16.0), p.text).size().x + 48.0;
        res.0 = theme::primary_button(ui, primary, true, danger.then_some(p.danger), w.max(110.0)).clicked();
        res.1 = theme::ghost_button(ui, None, secondary).clicked();
    });
    res
}

/// Bottom bar for an available update. Returns true when the action was clicked.
pub fn update_bar(ctx: &egui::Context, text: &str, action: &str) -> bool {
    let p = pal(ctx);
    let mut clicked = false;
    egui::TopBottomPanel::bottom("update").frame(egui::Frame::new().fill(p.bg).inner_margin(Margin::symmetric(24, 10))).show_separator_line(false).show(ctx, |ui| {
        clicked = theme::info_bar(ui, p.accent, text, Some(action));
    });
    clicked
}

/// Thin bar at the bottom for a one-off notice.
pub fn notice_bar(ctx: &egui::Context, text: &str) -> bool {
    let p = pal(ctx);
    let mut close = false;
    egui::TopBottomPanel::bottom("notice").frame(egui::Frame::new().fill(p.bg).inner_margin(Margin::symmetric(24, 10))).show_separator_line(false).show(ctx, |ui| {
        close = theme::info_bar(ui, p.warn, text, Some(t("收起")));
    });
    close
}
