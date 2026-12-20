//! First-run checklist: the software ZapCast needs that may have to be installed
//! separately, with how to get it. Shown once on first open, and later from
//! Settings → General. The app rechecks every few seconds, so something installed
//! while this page is open turns green without restarting ZapCast.
use crate::i18n::t;
use crate::icons::Icon;
use crate::theme::{self, bold, pal};
use crate::uxplay_setup::InstallState;
use eframe::egui::{self, Color32, Ui};
use std::sync::{Arc, Mutex};

pub struct Env<'a> {
    /// UxPlay binary found on this computer.
    pub uxplay: Option<String>,
    /// True when the found binary is the uxplay-windows 2.0 tray app.
    pub uxplay_standalone: bool,
    /// True when `%ProgramData%\uxplay-windows\arguments.txt` overrides the user file.
    pub uxplay_machine_override: bool,
    pub airplay_enabled: bool,
    pub uxplay_install: &'a Arc<Mutex<InstallState>>,
    /// macOS screen recording permission; None elsewhere.
    pub screen_access: Option<bool>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Out {
    /// "Start using ZapCast": don't show this page on its own again.
    pub done: bool,
    pub recheck: bool,
    /// The person doesn't need AirPlay: turn it off.
    pub airplay_off: bool,
    pub open_screen_settings: bool,
}

pub fn page(ui: &mut Ui, env: &Env) -> Out {
    let p = pal(ui.ctx());
    let mut out = Out::default();
    ui.label(egui::RichText::new(t("開始之前")).font(bold(28.0)).color(p.text));
    ui.add_space(4.0);
    ui.add(egui::Label::new(egui::RichText::new(t("ZapCast 先檢查這台電腦需要的軟體。缺的可以之後再裝，裝好後這裡會自己更新，不用重開 ZapCast。")).size(14.0).color(p.muted)).wrap());
    ui.add_space(10.0);
    let footer_h = 72.0;
    let scroll_h = (ui.available_height() - footer_h).max(0.0);
    egui::ScrollArea::vertical().id_salt("setup").max_height(scroll_h).auto_shrink([false, false]).show(ui, |ui| {
        ui.set_width(ui.available_width() - 4.0);
        theme::group(ui, "", |g| {
            let ffmpeg_desc = if cfg!(windows) { t("畫面和聲音的編碼解碼，已經包含在 ZapCast 裡") } else { t("畫面和聲音的編碼解碼，這台電腦已經裝好") };
            g.row("FFmpeg", ffmpeg_desc, |ui| status(ui, p.ok, t("已就緒")));
            let (dot, text) = match (&env.uxplay, env.airplay_enabled) {
                (Some(_), _) => (p.ok, t("已就緒")),
                (None, false) => (p.faint, t("AirPlay 已關閉")),
                (None, true) => (p.warn, t("還沒安裝")),
            };
            let desc = match &env.uxplay {
                Some(_) if env.uxplay_standalone => t("已偵測到 uxplay-windows，ZapCast 會自動套用裝置名稱與 PIN 設定並啟動 AirPlay"),
                Some(path) => path.as_str(),
                None => t("接收 iPhone、iPad、Mac 的 AirPlay 投影時才需要"),
            };
            g.row("UxPlay", desc, |ui| status(ui, dot, text));
            if let Some(ok) = env.screen_access {
                let (dot, text) = if ok { (p.ok, t("已允許")) } else { (p.warn, t("還沒允許")) };
                g.row(t("螢幕錄製權限"), t("把這台的畫面投出去時需要，只接收的話不用"), |ui| status(ui, dot, text));
            }
        });
        if env.airplay_enabled && env.uxplay_standalone && env.uxplay_machine_override {
            ui.add_space(8.0);
            note(ui, t("這台電腦有全機的 uxplay-windows 參數檔，ZapCast 寫入的裝置名稱與 PIN 可能不會生效。"), p.muted);
        }
        if env.airplay_enabled && env.uxplay.is_none() {
            section(ui, t("安裝 UxPlay"));
            let guide = crate::settings_page::uxplay_guide(ui, env.uxplay_install);
            out.recheck |= guide.recheck;
        }
        if env.screen_access == Some(false) {
            section(ui, t("螢幕錄製權限"));
            note(ui, t("第一次投影時 macOS 會詢問。也可以先到「系統設定 → 隱私權與安全性 → 螢幕與系統錄音」把 ZapCast（或你用來打開它的終端機）打開。允許後 macOS 可能會請你重開 ZapCast。"), p.muted);
            ui.add_space(6.0);
            if theme::ghost_button(ui, None, t("打開系統設定")).clicked() {
                out.open_screen_settings = true;
            }
        }
        if cfg!(windows) {
            section(ui, t("防火牆"));
            note(ui, t("Windows 第一次開 ZapCast 會問要不要允許網路存取，私人網路要打勾。沒跳出來或按錯的話，到「Windows 安全性 → 防火牆與網路保護 → 允許應用程式通過防火牆」把 ZapCast 勾起來。"), p.muted);
        }
        ui.add_space(6.0);
        note(ui, t("之後可以在設定 →「一般」→「前置軟體」回到這一頁。"), p.faint);
    });
    ui.add_space(12.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let start_label = t("開始使用");
        let start_w = ui.painter().layout_no_wrap(start_label.to_string(), theme::bold(16.0), p.text).size().x + 48.0;
        if theme::primary_button(ui, start_label, true, None, start_w.max(160.0)).clicked() {
            out.done = true;
        }
        if env.airplay_enabled && env.uxplay.is_none() {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if theme::ghost_button(ui, Some(Icon::Refresh), t("重新檢查")).clicked() {
                    out.recheck = true;
                }
                if theme::ghost_button(ui, None, t("我不需要 AirPlay")).clicked() {
                    out.airplay_off = true;
                }
            });
        }
    });
    // Pick up installs and permission changes while this page is open.
    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
    out
}

fn status(ui: &mut Ui, dot: Color32, text: &str) {
    theme::pill(ui, text, Some(dot), 13.0);
}

fn section(ui: &mut Ui, title: &str) {
    let p = pal(ui.ctx());
    ui.add_space(12.0);
    ui.label(egui::RichText::new(title).font(bold(13.5)).color(p.faint));
    ui.add_space(4.0);
}

fn note(ui: &mut Ui, text: &str, color: Color32) {
    ui.add(egui::Label::new(egui::RichText::new(text).size(13.0).color(color)).wrap());
}

/// macOS: whether ZapCast may record the screen. None on other systems.
pub fn screen_access() -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        extern "C" {
            fn CGPreflightScreenCaptureAccess() -> bool;
        }
        // SAFETY: takes no arguments and only reads the permission state.
        Some(unsafe { CGPreflightScreenCaptureAccess() })
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// macOS: open System Settings at the screen recording list.
pub fn open_screen_settings() {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture").spawn();
    }
}
