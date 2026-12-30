//! First run: what this computer is for, its name, and only the software still
//! missing for that. Later, from Settings → Advanced, the full software checklist.
//! The app rechecks every few seconds, so something installed while this page is
//! open turns green without restarting ZapCast.
use crate::i18n::t;
use crate::icons::{self, Icon};
use crate::settings::Mode;
use crate::theme::{self, bold, pal, regular};
use crate::uxplay_setup::InstallState;
use eframe::egui::{self, Color32, CornerRadius, Margin, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use std::sync::{Arc, Mutex};

pub struct Env<'a> {
    /// The very first open: what this computer is for, and its name.
    pub welcome: Option<(&'a mut Mode, &'a mut String)>,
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
    /// The person doesn't need AirPlay: turn it off.
    pub airplay_off: bool,
    pub open_screen_settings: bool,
    pub open_firewall: bool,
}

pub fn page(ui: &mut Ui, env: Env) -> Out {
    let p = pal(ui.ctx());
    let mut out = Out::default();
    let first = env.welcome.is_some();
    let (title, intro) = if first {
        (t("歡迎使用 ZapCast"), t("把一台電腦的畫面，無線顯示在另一台上。兩台要連到同一個網路。"))
    } else {
        (t("軟體檢查"), t("缺的可以之後再裝，裝好後這裡會自己更新，不用重開 ZapCast。"))
    };
    ui.label(egui::RichText::new(title).font(bold(28.0)).color(p.text));
    ui.add_space(4.0);
    ui.add(egui::Label::new(egui::RichText::new(intro).size(14.0).color(p.muted)).wrap());
    ui.add_space(10.0);
    let mut ask_airplay = false;
    let footer_h = 72.0;
    let scroll_h = (ui.available_height() - footer_h).max(0.0);
    egui::ScrollArea::vertical().id_salt("setup").max_height(scroll_h).auto_shrink([false, false]).show(ui, |ui| {
        ui.set_width(ui.available_width() - 4.0);
        // Someone who only casts out does not need AirPlay or its installer.
        let mut receives = true;
        if let Some((role, name)) = env.welcome {
            welcome(ui, role, name);
            receives = *role == Mode::Viewer;
        }
        ask_airplay = receives && env.airplay_enabled && env.uxplay.is_none();
        if !first {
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
        }
        if !first && env.airplay_enabled && env.uxplay_standalone && env.uxplay_machine_override {
            ui.add_space(8.0);
            note(ui, t("這台電腦有全機的 uxplay-windows 參數檔，ZapCast 寫入的裝置名稱與 PIN 可能不會生效。"), p.muted);
        }
        if ask_airplay {
            ui.add_space(12.0);
            crate::settings_page::uxplay_guide(ui, env.uxplay_install);
        }
        if env.screen_access == Some(false) && !(first && receives) {
            section(ui, t("螢幕錄製權限"));
            note(ui, t("第一次投影時 macOS 會詢問。也可以先到「系統設定 → 隱私權與安全性 → 螢幕與系統錄音」把 ZapCast（或你用來打開它的終端機）打開。允許後 macOS 可能會請你重開 ZapCast。"), p.muted);
            ui.add_space(6.0);
            if theme::ghost_button(ui, None, t("打開系統設定")).clicked() {
                out.open_screen_settings = true;
            }
        }
        if cfg!(windows) {
            ui.add_space(8.0);
            theme::group(ui, "", |g| {
                g.row(t("防火牆要允許 ZapCast"), t("Windows 問要不要允許網路存取時，請按「允許」。按錯了可以從這裡改"), |ui| {
                    out.open_firewall |= theme::ghost_button(ui, None, t("打開防火牆設定")).clicked();
                });
            });
        }
    });
    ui.add_space(12.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let start_label = if first { t("開始使用") } else { t("完成") };
        let start_w = ui.painter().layout_no_wrap(start_label.to_string(), theme::bold(16.0), p.text).size().x + 48.0;
        if theme::primary_button(ui, start_label, true, None, start_w.max(160.0)).clicked() {
            out.done = true;
        }
        if ask_airplay {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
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

fn welcome(ui: &mut Ui, role: &mut Mode, name: &mut String) {
    theme::section_title(ui, t("這台電腦要做什麼？"), t("之後隨時可以在視窗上方切換"));
    ui.add_space(6.0);
    let gap = 14.0;
    let w = (ui.available_width() - gap) / 2.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (mode, icon, title, desc) in [
            (Mode::Publisher, Icon::Cast, t("把畫面投出去"), t("把這台的螢幕或視窗，顯示到別台電腦上")),
            (Mode::Viewer, Icon::Receive, t("接收別人的畫面"), t("讓別台電腦、iPhone、iPad 投影到這台")),
        ] {
            if choice(ui, icon, title, desc, *role == mode, w).clicked() {
                *role = mode;
            }
        }
    });
    ui.add_space(8.0);
    theme::group(ui, "", |g| {
        g.row(t("裝置名稱"), t("別人在清單裡看到的名字"), |ui| {
            ui.add(egui::TextEdit::singleline(name).desired_width(220.0).margin(Margin::symmetric(10, 6)).font(regular(14.5)));
        });
    });
}

fn choice(ui: &mut Ui, icon: Icon, title: &str, desc: &str, selected: bool, w: f32) -> egui::Response {
    let p = pal(ui.ctx());
    let text_w = w - 92.0;
    let title_g = ui.painter().layout(title.to_string(), bold(17.0), p.text, text_w);
    let desc_g = ui.painter().layout(desc.to_string(), regular(13.5), p.muted, text_w);
    let text_h = title_g.size().y + 4.0 + desc_g.size().y;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, (text_h + 36.0).max(92.0)), Sense::click());
    let painter = ui.painter();
    let (fill, stroke) = if selected {
        (p.accent_soft, Stroke::new(2.0_f32, p.accent))
    } else {
        (if resp.hovered() { p.hover } else { p.surface }, Stroke::new(1.0_f32, p.border))
    };
    painter.rect(rect, CornerRadius::same(12), fill, stroke, egui::StrokeKind::Inside);
    let bubble = Rect::from_center_size(Pos2::new(rect.left() + 42.0, rect.center().y), Vec2::splat(48.0));
    painter.rect_filled(bubble, CornerRadius::same(11), if selected { p.surface } else { p.surface2 });
    icons::paint(painter, icon, bubble.shrink(11.0), if selected { p.accent } else { p.text });
    let at = Pos2::new(rect.left() + 80.0, rect.center().y - text_h / 2.0);
    let title_h = title_g.size().y;
    painter.galley(at, title_g, p.text);
    painter.galley(at + Vec2::new(0.0, title_h + 4.0), desc_g, p.muted);
    theme::describe(ui, &resp, egui::WidgetType::RadioButton, title, Some(selected), 12);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The Windows list of apps allowed through the firewall. The installer runs
/// without admin rights, so it cannot add the rule itself.
pub fn open_firewall_settings() {
    #[cfg(windows)]
    if let Err(e) = std::process::Command::new("control.exe").args(["/name", "Microsoft.WindowsFirewall", "/page", "pageConfigureApps"]).spawn() {
        log::warn!("cannot open the firewall settings: {e}");
    }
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
