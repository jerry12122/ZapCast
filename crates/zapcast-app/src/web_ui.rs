//! UI for the browser features, kept apart from the main screens so they only need
//! a few hooks: the share window (Publisher) and the standby QR panel (Viewer).
use crate::i18n::{t, tf};
use crate::theme::{self, bold, pal};
use crate::viewer::WebReceiveInfo;
use crate::web_share::WebShare;
use eframe::egui::{self, Color32, CornerRadius, Rect, Sense, Vec2};
use std::time::Duration;

/// Draw a QR code for `text`, `size` points square, on a white quiet zone.
pub fn qr(ui: &mut egui::Ui, text: &str, size: f32) {
    let Some((n, dark)) = zapcast_web::qr(text) else { return };
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(8), Color32::WHITE);
    let quiet = 3.0;
    let cell = size / (n as f32 + quiet * 2.0);
    for y in 0..n {
        for x in 0..n {
            if dark[y * n + x] {
                let min = rect.min + Vec2::new((x as f32 + quiet) * cell, (y as f32 + quiet) * cell);
                p.rect_filled(Rect::from_min_size(min, Vec2::splat(cell + 0.5)), 0.0, Color32::BLACK);
            }
        }
    }
}

fn copyable(ui: &mut egui::Ui, text: &str) {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(egui::RichText::new(text).monospace().size(12.5).color(p.text)).wrap());
        if theme::link(ui, t("複製")).clicked() {
            ui.ctx().copy_text(text.to_string());
        }
    });
}

/// The Publisher's "share to browsers" window. Returns true when the user stops it.
pub fn share_window(ctx: &egui::Context, share: &WebShare) -> bool {
    let p = pal(ctx);
    let mut stop = false;
    let mut open = true;
    let status = share.status.lock().unwrap().clone();
    let watchers = share.watchers();
    let urls = share.urls();
    egui::Window::new(t("分享到瀏覽器"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(430.0)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
        .frame(theme::card(p))
        .show(ctx, |ui| {
            ui.add(egui::Label::new(egui::RichText::new(tf("同一個網路的手機、平板或電腦，用瀏覽器打開下面的網址就能看「{src}」。", &[("src", &share.source_label)])).size(13.5).color(p.muted)).wrap());
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if let Some(u) = urls.first() {
                    qr(ui, u, 150.0);
                }
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(t("代碼")).size(13.0).color(p.muted));
                    ui.label(egui::RichText::new(share.code()).font(bold(30.0)).color(p.accent));
                    ui.label(egui::RichText::new(t("掃 QR 碼不用輸入代碼。")).size(12.5).color(p.faint));
                });
            });
            ui.add_space(8.0);
            for u in &urls {
                copyable(ui, u);
            }
            ui.add_space(8.0);
            let n = watchers.len();
            ui.label(egui::RichText::new(tf("正在看：{n} / {max}", &[("n", &n), ("max", &zapcast_web::MAX_WATCHERS)])).font(bold(14.5)).color(p.text));
            for w in &watchers {
                ui.horizontal(|ui| {
                    let state = if w.connected { t("觀看中") } else { t("連線中…") };
                    ui.label(egui::RichText::new(format!("{}  ·  {}", w.ip, state)).size(13.5).color(p.text));
                    if theme::link(ui, t("踢掉")).clicked() {
                        share.kick(w.id);
                    }
                });
            }
            if status.streaming {
                ui.label(egui::RichText::new(format!("{} · {}×{} · {:.0} fps", status.encoder, status.width, status.height, status.fps)).size(12.5).color(p.muted));
            } else if n == 0 {
                ui.label(egui::RichText::new(t("有人打開網址才會開始擷取和編碼。")).size(12.5).color(p.muted));
            }
            if let Some(e) = &status.error {
                ui.label(egui::RichText::new(e).size(13.0).color(p.warn));
            }
            ui.add_space(6.0);
            ui.add(egui::Label::new(egui::RichText::new(t("只有同一個區網能連。Windows 第一次會問要不要讓 ZapCast 通過防火牆，請允許「私人網路」。")).size(12.5).color(p.faint)).wrap());
            ui.add_space(10.0);
            if theme::primary_button(ui, t("停止分享"), true, Some(p.danger), 200.0).clicked() {
                stop = true;
            }
        });
    ctx.request_repaint_after(Duration::from_millis(500));
    stop || !open
}

fn standby_panel_scale(rect: Rect) -> f32 {
    // A TV in full screen is read, and its QR code scanned, from further away.
    (rect.height() / 690.0).clamp(1.0, 2.0)
}

pub fn standby_panel_height(rect: Rect) -> f32 {
    170.0 * standby_panel_scale(rect)
}

/// The Viewer standby panel in the bottom-left corner: how to cast from a phone
/// or a browser.
pub fn standby_panel(ui: &mut egui::Ui, rect: Rect, info: &WebReceiveInfo) {
    let Some(url) = info.urls.first() else { return };
    let p = pal(ui.ctx());
    let k = standby_panel_scale(rect);
    let area = Rect::from_min_size(rect.left_bottom() + Vec2::new(24.0, -170.0 * k), Vec2::new((420.0 * k).min(rect.width() - 48.0), 150.0 * k));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(egui::Layout::left_to_right(egui::Align::Min)));
    let ui = &mut child;
    qr(ui, url, 120.0 * k);
    ui.add_space(12.0);
    ui.vertical(|ui| {
        ui.label(egui::RichText::new(t("用手機或瀏覽器投過來")).font(bold(15.0 * k)).color(p.text));
        ui.label(egui::RichText::new(t("掃 QR 碼，可以投螢幕或手機鏡頭。")).size(13.0 * k).color(p.muted));
        ui.add_space(4.0);
        ui.label(egui::RichText::new(url).monospace().size(12.0 * k).color(p.faint));
        ui.label(egui::RichText::new(tf("代碼 {code}", &[("code", &info.code)])).font(bold(15.0 * k)).color(p.accent));
    });
}
