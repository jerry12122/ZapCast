//! UI for the browser features, kept apart from ui.rs so the main screens only need
//! a few hooks: the share window (Publisher) and the standby panel (Viewer).
use crate::i18n::{t, tf};
use crate::theme::*;
use crate::viewer::WebReceiveInfo;
use crate::web_share::WebShare;
use eframe::egui;
use std::time::Duration;

/// Draw a QR code for `text`, `size` points square, on a white quiet zone.
pub fn qr(ui: &mut egui::Ui, text: &str, size: f32) {
    let Some((n, dark)) = zapcast_web::qr(text) else { return };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, egui::CornerRadius::same(8), egui::Color32::WHITE);
    let quiet = 3.0;
    let cell = size / (n as f32 + quiet * 2.0);
    for y in 0..n {
        for x in 0..n {
            if dark[y * n + x] {
                let min = rect.min + egui::vec2((x as f32 + quiet) * cell, (y as f32 + quiet) * cell);
                p.rect_filled(egui::Rect::from_min_size(min, egui::vec2(cell + 0.5, cell + 0.5)), 0.0, egui::Color32::BLACK);
            }
        }
    }
}

fn copyable(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(egui::RichText::new(text).monospace().size(12.5)).wrap());
        if ui.small_button(t("複製")).clicked() {
            ui.ctx().copy_text(text.to_string());
        }
    });
}

/// The Publisher's "share to browsers" window. Returns true when the user stops it.
pub fn share_window(ctx: &egui::Context, share: &WebShare) -> bool {
    let mut stop = false;
    let mut open = true;
    let status = share.status.lock().unwrap().clone();
    let watchers = share.watchers();
    let urls = share.urls();
    egui::Window::new(t("分享到瀏覽器")).open(&mut open).collapsible(false).resizable(false).default_width(420.0).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
        ui.label(egui::RichText::new(tf("同一個網路的手機、平板或電腦，用瀏覽器打開下面的網址就能看「{src}」。", &[("src", &share.source_label)])).color(MUTED));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if let Some(u) = urls.first() {
                qr(ui, u, 150.0);
            }
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(t("代碼")).color(MUTED).size(13.0));
                ui.label(egui::RichText::new(share.code()).size(30.0).strong().color(ACCENT));
                ui.small(t("掃 QR 碼不用輸入代碼。"));
            });
        });
        ui.add_space(6.0);
        for u in &urls {
            copyable(ui, u);
        }
        ui.add_space(8.0);
        let n = watchers.len();
        ui.label(egui::RichText::new(tf("正在看：{n} / {max}", &[("n", &n), ("max", &zapcast_web::MAX_WATCHERS)])).strong());
        for w in &watchers {
            ui.horizontal(|ui| {
                let state = if w.connected { t("觀看中") } else { t("連線中…") };
                ui.label(format!("{}  ·  {}", w.ip, state));
                if ui.small_button(t("踢掉")).clicked() {
                    share.kick(w.id);
                }
            });
        }
        if status.streaming {
            ui.small(format!("{} · {}×{} · {:.0} fps", status.encoder, status.width, status.height, status.fps));
        } else if n == 0 {
            ui.small(t("有人打開網址才會開始擷取和編碼。"));
        }
        if let Some(e) = &status.error {
            ui.colored_label(WARN, e);
        }
        ui.add_space(6.0);
        ui.small(t("只有同一個區網能連。Windows 第一次會問要不要讓 ZapCast 通過防火牆，請允許「私人網路」。"));
        ui.add_space(8.0);
        if ui.button(t("停止分享")).clicked() {
            stop = true;
        }
    });
    ctx.request_repaint_after(Duration::from_millis(500));
    stop || !open
}

/// The Viewer standby panel: how to cast from a phone or a browser.
pub fn standby_panel(ui: &mut egui::Ui, info: &WebReceiveInfo) {
    let Some(url) = info.urls.first() else { return };
    ui.add_space(22.0);
    card().show(ui, |ui| {
        ui.horizontal(|ui| {
            qr(ui, url, 120.0);
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(t("用手機或瀏覽器投過來")).size(16.0).strong());
                ui.label(egui::RichText::new(t("掃 QR 碼，可以投螢幕或手機鏡頭。")).color(MUTED).size(13.0));
                ui.add_space(4.0);
                ui.label(egui::RichText::new(url).monospace().size(12.0).color(MUTED));
                ui.label(egui::RichText::new(tf("代碼 {code}", &[("code", &info.code)])).size(15.0).color(ACCENT));
            });
        });
    });
}
