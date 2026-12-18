//! eframe UI for both roles (§2).
use crate::i18n::{t, tf};
use crate::publisher::{CastRequest, CastSession, PubState};
use crate::settings::{Mode, Settings};
use crate::viewer::{Viewer, ViewerConfig};
use eframe::egui;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};
use zapcast_core::layout::letterbox;
use zapcast_core::nic::NicChoice;
use zapcast_core::pairing::PinMode;
use zapcast_core::session::{DisplayState, MediaKind};
use zapcast_core::DEFAULT_SIGNAL_PORT;
use zapcast_media::capture::{list_sources, SourceInfo, SourceKind};
use zapcast_net::discovery::{Browser, FoundViewer};

pub struct ZapApp {
    settings: Settings,
    // Publisher
    browser: Option<Browser>,
    viewers: Vec<FoundViewer>,
    viewers_at: Instant,
    sources: Vec<SourceInfo>,
    selected_viewer: Option<usize>,
    selected_source: usize,
    /// Source picker filter: 0 screens, 1 windows, 2 all.
    source_tab: usize,
    settings_tab: usize,
    uxplay_install: std::sync::Arc<std::sync::Mutex<crate::uxplay_setup::InstallState>>,
    manual_addr: String,
    send_audio: bool,
    cast: Option<CastSession>,
    pin_input: String,
    pending_screen_cast: bool,
    // Viewer
    viewer: Option<Viewer>,
    viewer_err: Option<String>,
    texture: Option<egui::TextureHandle>,
    shown_seq: u64,
    fullscreen: bool,
    // Shared
    show_settings: bool,
    notice: Option<String>,
}

pub fn install_fonts(ctx: &egui::Context) {
    let candidates = [
        "C:\\Windows\\Fonts\\msjh.ttc",
        "C:\\Windows\\Fonts\\msyh.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    ];
    for p in candidates {
        if let Ok(bytes) = std::fs::read(p) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert("cjk".into(), egui::FontData::from_owned(bytes).into());
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(fam).or_default().push("cjk".into());
            }
            ctx.set_fonts(fonts);
            return;
        }
    }
    log::warn!("no CJK font found; Chinese text will not render");
}

impl ZapApp {
    pub fn new(cc: &eframe::CreationContext<'_>, settings: Settings) -> Self {
        install_fonts(&cc.egui_ctx);
        crate::theme::apply(&cc.egui_ctx);
        crate::i18n::set(settings.language.as_deref().and_then(crate::i18n::Lang::from_code).unwrap_or_else(crate::i18n::Lang::system));
        let mut app = ZapApp {
            settings,
            browser: None,
            viewers: Vec::new(),
            viewers_at: Instant::now() - Duration::from_secs(10),
            sources: list_sources(),
            selected_viewer: None,
            selected_source: 0,
            source_tab: 0,
            settings_tab: 0,
            uxplay_install: std::sync::Arc::new(std::sync::Mutex::new(crate::uxplay_setup::InstallState::Idle)),
            manual_addr: String::new(),
            send_audio: true,
            cast: None,
            pin_input: String::new(),
            pending_screen_cast: false,
            viewer: None,
            viewer_err: None,
            texture: None,
            shown_seq: 0,
            fullscreen: false,
            show_settings: false,
            notice: None,
        };
        app.enter_mode();
        app
    }

    fn enter_mode(&mut self) {
        self.cast = None;
        self.viewer = None;
        self.browser = None;
        self.texture = None;
        match self.settings.mode {
            Mode::Publisher => {
                crate::power::keep_awake(false);
                let ifaces = zapcast_net::selected_interfaces(&self.settings.nic);
                match Browser::start(ifaces, self.settings.device_id.clone()) {
                    Ok(b) => self.browser = Some(b),
                    Err(e) => self.notice = Some(tf("無法搜尋裝置：{e}", &[("e", &e)])),
                }
            }
            Mode::Viewer => self.start_viewer(),
        }
    }

    fn start_viewer(&mut self) {
        self.viewer = None;
        let s = &self.settings;
        let uxplay = if s.airplay_enabled { s.uxplay_path.clone().or_else(zapcast_airplay::find_uxplay) } else { None };
        let pin_mode = if s.pin_mode == PinMode::Fixed && s.effective_fixed_pin().is_none() { PinMode::Off } else { s.pin_mode };
        let cfg = ViewerConfig {
            device_id: s.device_id.clone(),
            name: s.device_name.clone(),
            confirm_required: s.confirm_required,
            pin_mode,
            fixed_pin: s.fixed_pin.clone(),
            nic: s.nic.clone(),
            trusted: s.trusted_publishers.clone(),
            uxplay,
            advertise: true,
            play_audio: true,
        };
        match Viewer::start(cfg) {
            Ok(v) => {
                self.viewer = Some(v);
                self.viewer_err = None;
            }
            Err(e) => self.viewer_err = Some(tf("接收端啟動失敗：{e}（可能是防火牆或連接埠被占用）", &[("e", &e)])),
        }
        crate::power::keep_awake(self.settings.keep_awake_standby);
    }

    // ---------- Publisher ----------

    fn publisher_ui(&mut self, ctx: &egui::Context) {
        use crate::theme::*;
        if self.viewers_at.elapsed() > Duration::from_secs(1) {
            self.viewers_at = Instant::now();
            if let Some(b) = &self.browser {
                self.viewers = b.snapshot();
                self.viewers.sort_by(|a, b| a.advert.name.cmp(&b.advert.name));
            }
        }
        let casting = self.cast.as_ref().map(|c| c.is_active()).unwrap_or(false);
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::same(24))).show(ctx, |ui| {
            if casting {
                self.cast_status(ui);
                return;
            }
            let ended = self.cast.as_ref().map(|c| !c.is_active()).unwrap_or(false);
            if ended {
                self.cast_status(ui);
                ui.add_space(12.0);
            }
            let avail_h = (ui.available_height() - 90.0).max(260.0);
            ui.columns(2, |cols| {
                card().show(&mut cols[0], |ui| {
                    ui.set_min_height(avail_h - 36.0);
                    section_title(ui, t("接收裝置"), t("同一個區網上開著「接收」的電腦"));
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical().id_salt("viewers").max_height((avail_h - 150.0).max(120.0)).auto_shrink([false, false]).show(ui, |ui| {
                        if self.viewers.is_empty() {
                            ui.add_space(20.0);
                            ui.vertical_centered(|ui| {
                                ui.spinner();
                                ui.label(egui::RichText::new(t("正在搜尋裝置…")).color(MUTED));
                            });
                        }
                        for (i, v) in self.viewers.iter().enumerate() {
                            let ip = v.addrs.iter().find(|a| a.is_ipv4()).map(|a| a.to_string()).unwrap_or_default();
                            let pill = if v.proto_major != zapcast_core::proto::PROTO_MAJOR {
                                Some((t("版本不相容"), DANGER))
                            } else if v.advert.busy_by.is_some() {
                                Some((t("投屏中"), WARN))
                            } else {
                                Some((t("可投"), OK))
                            };
                            let mut sub = ip;
                            if let Some(by) = &v.advert.busy_by {
                                sub = tf("{sub} · {by} 正在投", &[("sub", &sub), ("by", by)]);
                            }
                            if v.advert.pin_required {
                                sub += t(" · 需要 PIN");
                            }
                            if tile(ui, self.selected_viewer == Some(i) && self.manual_addr.is_empty(), "📺", &v.advert.name, &sub, pill).clicked() {
                                self.selected_viewer = Some(i);
                                self.manual_addr.clear();
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(t("找不到？直接輸入 IP")).color(MUTED).size(13.0));
                        ui.add(egui::TextEdit::singleline(&mut self.manual_addr).hint_text(egui::RichText::new("192.168.1.20").color(MUTED.linear_multiply(0.6))).desired_width(150.0));
                    });
                });
                card().show(&mut cols[1], |ui| {
                    ui.set_min_height(avail_h - 36.0);
                    ui.horizontal(|ui| {
                        section_title(ui, t("要投的畫面"), "");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(t("↻ 重新整理")).clicked() {
                                self.sources = list_sources();
                                self.selected_source = self.selected_source.min(self.sources.len().saturating_sub(1));
                            }
                        });
                    });
                    ui.add_space(6.0);
                    let screens = self.sources.iter().filter(|s| !matches!(s.kind, SourceKind::Window { .. })).count();
                    let windows = self.sources.len() - screens;
                    let tabs = [tf("螢幕 {n}", &[("n", &screens)]), tf("視窗 {n}", &[("n", &windows)]), t("全部").to_string()];
                    let tab_refs: Vec<&str> = tabs.iter().map(|s| s.as_str()).collect();
                    if let Some(t) = segmented(ui, &tab_refs, self.source_tab) {
                        self.source_tab = t;
                        let fits = |k: &SourceKind| t == 2 || (t == 1) == matches!(k, SourceKind::Window { .. });
                        if !self.sources.get(self.selected_source).is_some_and(|s| fits(&s.kind)) {
                            if let Some(i) = self.sources.iter().position(|s| fits(&s.kind)) {
                                self.selected_source = i;
                            }
                        }
                    }
                    ui.add_space(6.0);
                    let tab = self.source_tab;
                    egui::ScrollArea::vertical().id_salt("sources").max_height((avail_h - 190.0).max(120.0)).auto_shrink([false, false]).show(ui, |ui| {
                        for (i, s) in self.sources.iter().enumerate() {
                            let is_window = matches!(s.kind, SourceKind::Window { .. });
                            if (tab == 0 && is_window) || (tab == 1 && !is_window) {
                                continue;
                            }
                            let (icon, sub) = match s.kind {
                                SourceKind::Monitor { .. } => ("🖥", tf("整個螢幕 · {hz} Hz", &[("hz", &s.refresh_hz)])),
                                SourceKind::Window { .. } => ("🗔", t("單一視窗").to_string()),
                                SourceKind::TestPattern => ("🎨", t("彩條，測試用").to_string()),
                            };
                            if tile(ui, self.selected_source == i, icon, &s.label, &sub, None).clicked() {
                                self.selected_source = i;
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.checkbox(&mut self.send_audio, t("一起傳電腦的聲音"));
                });
            });
            ui.add_space(16.0);
            let target = self.target();
            let label = match &target {
                Some((_, name, _)) => tf("投屏到 {name}", &[("name", name)]),
                None => t("先選一台接收裝置").into(),
            };
            ui.vertical_centered(|ui| {
                if primary_button(ui, &label, target.is_some() && !self.sources.is_empty(), None).clicked() {
                    let whole_screen = matches!(self.sources.get(self.selected_source).map(|s| &s.kind), Some(SourceKind::Monitor { .. }));
                    if whole_screen && !self.settings.screen_notice_seen {
                        self.pending_screen_cast = true;
                    } else {
                        self.start_cast();
                    }
                }
            });
        });
        self.pin_dialog(ctx);
        if self.pending_screen_cast {
            egui::Window::new(t("投整個螢幕")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(t("整個螢幕會被對方看到，包括彈出的通知和其他視窗。只想給人看一個視窗的話，可以改選那個視窗。"));
                ui.horizontal(|ui| {
                    if ui.button(t("知道了，開始投")).clicked() {
                        self.settings.screen_notice_seen = true;
                        self.settings.save();
                        self.pending_screen_cast = false;
                        self.start_cast();
                    }
                    if ui.button(t("取消")).clicked() {
                        self.pending_screen_cast = false;
                    }
                });
            });
        }
    }

    fn target(&self) -> Option<(String, String, SocketAddr)> {
        if !self.manual_addr.trim().is_empty() {
            let t = self.manual_addr.trim();
            let addr = t.parse::<SocketAddr>().ok().or_else(|| t.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, DEFAULT_SIGNAL_PORT)))?;
            return Some((addr.to_string(), addr.to_string(), addr));
        }
        let v = self.viewers.get(self.selected_viewer?)?;
        // Prefer IPv4 on the same subnet family; mdns lists every address.
        let ip = v.addrs.iter().find(|a| a.is_ipv4()).or(v.addrs.first())?;
        Some((v.advert.device_id.clone(), v.advert.name.clone(), SocketAddr::new(*ip, v.advert.port)))
    }

    fn start_cast(&mut self) {
        let Some((viewer_id, viewer_name, addr)) = self.target() else { return };
        let Some(src) = self.sources.get(self.selected_source).cloned() else { return };
        self.pin_input.clear();
        self.cast = Some(CastSession::start(CastRequest {
            device_id: self.settings.device_id.clone(),
            device_name: self.settings.device_name.clone(),
            viewer_id,
            viewer_name,
            addr,
            source: src.kind,
            source_label: src.label,
            refresh_hz: src.refresh_hz,
            audio: self.send_audio,
            cursor: self.settings.show_cursor,
            allow_hardware: self.settings.allow_hardware_encoding,
            trusted: self.settings.paired_viewers.clone(),
        }));
    }

    fn cast_status(&mut self, ui: &mut egui::Ui) {
        use crate::theme::*;
        let Some(c) = &self.cast else { return };
        let viewer_name = c.viewer_name.clone();
        let (state, stats, new_trust, preempted) = {
            let mut g = c.shared.lock().unwrap();
            (g.state.clone(), g.stats.clone(), g.new_trust.take(), g.preempted_by.clone())
        };
        if let Some((id, name, key)) = new_trust {
            self.settings.paired_viewers.insert(&id, &name, &key);
            self.settings.save();
        }
        if let PubState::Ended(reason) = &state {
            let (msg, col) = match &preempted {
                Some(by) => (tf("「{by}」投到 {viewer} 了，你的投屏已結束", &[("by", by), ("viewer", &viewer_name)]), WARN),
                None => (tf("投屏結束：{reason}", &[("reason", reason)]), MUTED),
            };
            egui::Frame::new().fill(col.linear_multiply(0.10)).corner_radius(egui::CornerRadius::same(12)).inner_margin(egui::Margin::symmetric(16, 10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(egui::RichText::new(msg).color(col));
            });
            return;
        }
        let h = ui.available_height();
        ui.vertical_centered(|ui| {
            ui.add_space(h * 0.12);
            let (title, col) = match state {
                PubState::Connecting => match c.shared.lock().unwrap().reconnect_attempt {
                    0 => (t("連線中…").to_string(), MUTED),
                    n => (tf("連線中斷，正在重新連線（第 {n} 次）…", &[("n", &n)]), WARN),
                },
                PubState::WaitingPin => (t("等你輸入對方螢幕上的 PIN").to_string(), WARN),
                PubState::WaitingAccept => (t("等對方接受…").to_string(), MUTED),
                _ => (tf("正在投屏到 {viewer}", &[("viewer", &viewer_name)]), DANGER),
            };
            let (r, _) = ui.allocate_exact_size(egui::vec2(96.0, 96.0), egui::Sense::hover());
            let now_s = ui.input(|i| i.time) as f32;
            let pulse = 0.5 + 0.5 * (now_s * 2.5).sin();
            ui.painter().circle_filled(r.center(), 40.0 + pulse * 8.0, col.linear_multiply(0.10));
            ui.painter().circle_filled(r.center(), 30.0, col.linear_multiply(0.22));
            ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "📡", egui::FontId::proportional(30.0), TEXT);
            ui.add_space(10.0);
            ui.label(egui::RichText::new(title).size(26.0).strong());
            if state == PubState::Casting {
                ui.label(egui::RichText::new(t("對方看得到你投出去的畫面")).color(MUTED));
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    let chips = [
                        format!("{}", stats.encoder),
                        format!("{}×{}", stats.width, stats.height),
                        format!("{:.0} fps", stats.fps),
                        format!("{:.1} Mbps", stats.bitrate_kbps as f32 / 1000.0),
                        tf("丟包 {pct}%", &[("pct", &format!("{:.1}", stats.loss_pct))]),
                        tf("往返 {rtt}", &[("rtt", &stats.rtt_ms.map(|r| format!("{r:.1} ms")).unwrap_or("-".into()))]),
                    ];
                    let w: f32 = chips.iter().map(|c| c.chars().count() as f32 * 8.0 + 34.0).sum();
                    ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
                    for (i, c) in chips.iter().enumerate() {
                        chip(ui, c, if i == 0 { ACCENT } else { MUTED });
                    }
                });
            }
            ui.add_space(26.0);
            if primary_button(ui, t("停止投屏"), true, Some(DANGER)).clicked() {
                if let Some(c) = &self.cast {
                    c.stop();
                }
            }
            if state == PubState::Casting && !stats.skipped.is_empty() {
                ui.add_space(14.0);
                ui.collapsing(egui::RichText::new(t("沒用上的編碼器")).color(MUTED).size(13.0), |ui| {
                    for (n, why) in &stats.skipped {
                        ui.small(format!("{n}：{why}"));
                    }
                });
            }
        });
        ui.ctx().request_repaint_after(Duration::from_millis(50));
    }

    fn pin_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.cast else { return };
        let (reply, wrong) = {
            let g = c.shared.lock().unwrap();
            (g.pin_reply.clone(), g.pin_wrong)
        };
        let Some(reply) = reply else { return };
        egui::Window::new(t("輸入 PIN")).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label(tf("輸入「{name}」螢幕上顯示的 4 位數 PIN", &[("name", &c.viewer_name)]));
            if wrong {
                ui.colored_label(egui::Color32::RED, t("剛剛的 PIN 不對"));
            }
            let r = ui.add(egui::TextEdit::singleline(&mut self.pin_input).desired_width(80.0));
            r.request_focus();
            ui.horizontal(|ui| {
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button(t("配對")).clicked() || enter {
                    let _ = reply.try_send(Some(self.pin_input.trim().to_string()));
                }
                if ui.button(t("取消")).clicked() {
                    let _ = reply.try_send(None);
                }
            });
        });
    }

    // ---------- Viewer ----------

    fn viewer_ui(&mut self, ctx: &egui::Context) {
        let Some(v) = &self.viewer else {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.heading(t("接收"));
                ui.colored_label(egui::Color32::RED, self.viewer_err.clone().unwrap_or_default());
                if ui.button(t("重試")).clicked() {
                    self.start_viewer();
                }
            });
            return;
        };
        let shared = v.shared.clone();
        let mut g = shared.lock().unwrap();
        if g.trust_changed {
            g.trust_changed = false;
            self.settings.trusted_publishers = g.trusted.clone();
            self.settings.save();
        }
        if let Some(n) = g.notice.take() {
            self.notice = Some(n);
        }
        // Upload a new frame.
        if g.frame_seq != self.shown_seq {
            self.shown_seq = g.frame_seq;
            if let Some(f) = &g.frame {
                let img = egui::ColorImage::from_rgba_unmultiplied([f.width as usize, f.height as usize], &f.data);
                match &mut self.texture {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => self.texture = Some(ctx.load_texture("video", img, egui::TextureOptions::LINEAR)),
                }
            }
        }
        let display = g.display.unwrap_or(DisplayState::Idle);
        let has_video = g.frame.is_some() && display == DisplayState::Casting && g.active.as_ref().map(|a| a.kind == MediaKind::Mirror).unwrap_or(false);
        if !has_video {
            self.texture = None;
        }
        let overlay = g.overlay.clone().filter(|(_, t)| t.elapsed() < Duration::from_secs(3));
        let stats = g.stats.clone();
        let pending = g.pending_confirm.clone();
        let pairing_pin = g.pairing_pin.clone();
        let airplay_pin = g.airplay_pin.clone();
        let airplay_status = g.airplay_status.clone();
        let meta = g.airplay_meta.clone();
        let active_name = g.active.as_ref().map(|a| a.name.clone());
        let listen = g.listen.clone();
        drop(g);

        let frame = egui::Frame::NONE.fill(crate::theme::BG);
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            let rect = ui.max_rect();
            let resp = ui.interact(rect, ui.id().with("video"), egui::Sense::click());
            if resp.double_clicked() {
                self.set_fullscreen(ctx, !self.fullscreen);
            }
            if !has_video {
                crate::theme::standby_bg(ui.painter(), rect);
            }
            if let (true, Some(t)) = (has_video, &self.texture) {
                let [w, h] = t.size();
                let r = letterbox(w as u32, h as u32, rect.width(), rect.height());
                let dst = egui::Rect::from_min_size(rect.min + egui::vec2(r.x, r.y), egui::vec2(r.w, r.h));
                ui.painter().image(t.id(), dst, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
            } else {
                self.standby(ctx, ui, rect, display, &listen, active_name.clone(), &meta, pairing_pin.as_ref().or(airplay_pin.as_ref()), &airplay_status);
            }
            if let Some((name, _)) = &overlay {
                ui.painter().text(rect.left_top() + egui::vec2(20.0, 20.0), egui::Align2::LEFT_TOP, tf("來自 {name}", &[("name", name)]), egui::FontId::proportional(22.0), egui::Color32::WHITE);
                ctx.request_repaint_after(Duration::from_millis(200));
            }
            if self.settings.show_stats && has_video {
                let txt = format!(
                    "{} {}x{}  {:.0} fps  {} kbps  {} {:.1}%\n{} {}  {} {}",
                    stats.codec,
                    stats.width,
                    stats.height,
                    stats.fps,
                    stats.kbps,
                    t("丟包"),
                    stats.loss_pct,
                    t("延遲"),
                    stats.latency_ms.map(|v| format!("{v:.1} ms")).unwrap_or("-".into()),
                    t("音畫差"),
                    stats.drift_ms.map(|v| format!("{v:+.1} ms")).unwrap_or("-".into())
                );
                ui.painter().text(rect.right_top() + egui::vec2(-12.0, 12.0), egui::Align2::RIGHT_TOP, txt, egui::FontId::monospace(14.0), egui::Color32::from_rgb(120, 255, 120));
            }
        });
        if let Some(src) = pending {
            egui::Window::new(t("要接受投屏嗎？")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(tf("「{name}」想投到這台", &[("name", &src.name)]));
                ui.horizontal(|ui| {
                    if ui.button(t("接受")).clicked() {
                        if let Some(v) = &self.viewer {
                            v.answer_confirm(src.id, true);
                        }
                    }
                    if ui.button(t("拒絕")).clicked() {
                        if let Some(v) = &self.viewer {
                            v.answer_confirm(src.id, false);
                        }
                    }
                });
            });
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && self.fullscreen {
            self.set_fullscreen(ctx, false);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
            self.set_fullscreen(ctx, !self.fullscreen);
        }
        // The decode thread updates the frame slot; poll at display rate.
        ctx.request_repaint();
    }

    #[allow(clippy::too_many_arguments)]
    /// UxPlay is missing: one-click install where a package manager has it, steps otherwise.
    fn uxplay_guide(&mut self, ui: &mut egui::Ui) {
        use crate::uxplay_setup::{command_text, install_command, start_install, InstallState, GUIDE_URL};
        let state = self.uxplay_install.lock().unwrap().clone();
        match install_command() {
            Some(cmd) => {
                ui.small(tf("會執行：{cmd}", &[("cmd", &command_text(&cmd))]));
                match &state {
                    InstallState::Running => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(t("正在安裝 UxPlay…"));
                        });
                    }
                    _ => {
                        if ui.button(t("自動安裝 UxPlay")).clicked() {
                            start_install(cmd, self.uxplay_install.clone(), ui.ctx().clone());
                        }
                    }
                }
            }
            None => {
                ui.small(t("Windows 版 UxPlay 要自己編譯，並需要 Apple 的 Bonjour 和 GStreamer。照 UxPlay 說明文件的 Windows 章節做完後，把 uxplay.exe 放在 ZapCast 同一個資料夾。"));
            }
        }
        match &state {
            InstallState::Done(Ok(())) => {
                ui.colored_label(egui::Color32::from_rgb(80, 180, 110), t("UxPlay 安裝完成"));
            }
            InstallState::Done(Err(e)) => {
                ui.colored_label(egui::Color32::from_rgb(230, 90, 80), tf("安裝失敗：{err}", &[("err", e)]));
            }
            _ => {}
        }
        ui.hyperlink_to(t("打開 UxPlay 說明文件"), GUIDE_URL);
    }

    fn standby(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, rect: egui::Rect, display: DisplayState, listen: &[SocketAddr], active: Option<String>, meta: &(Option<String>, Option<String>), pin: Option<&String>, airplay: &str) {
        use crate::theme::*;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Center)));
        let ui = &mut child;
        ui.add_space(rect.height() * 0.22);
        ui.label(egui::RichText::new("⚡").size(46.0).color(ACCENT));
        ui.add_space(4.0);
        ui.label(egui::RichText::new(&self.settings.device_name).size(46.0).strong());
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let ips: Vec<String> = listen.iter().map(|a| a.ip().to_string()).collect();
            let w = ips.iter().map(|s| s.len() as f32 * 8.0 + 34.0).sum::<f32>();
            ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
            for ip in ips {
                chip(ui, &ip, MUTED);
            }
        });
        ui.add_space(28.0);
        match display {
            DisplayState::Idle => {
                ui.label(egui::RichText::new(t("等待投屏")).size(22.0).color(TEXT));
                ui.label(egui::RichText::new(t("在另一台電腦開 ZapCast，選這台就能投過來")).size(14.0).color(MUTED));
            }
            DisplayState::AudioPlaying => {
                ui.label(egui::RichText::new(tf("♪  {name} 正在播放", &[("name", &active.clone().unwrap_or_default())])).size(20.0).color(OK));
                if let Some(t) = &meta.0 {
                    ui.label(egui::RichText::new(t).size(30.0).strong());
                }
                if let Some(a) = &meta.1 {
                    ui.label(egui::RichText::new(a).size(17.0).color(MUTED));
                }
            }
            DisplayState::Casting => {
                ui.label(egui::RichText::new(tf("{name} 投屏中", &[("name", &active.clone().unwrap_or_default())])).size(22.0).color(OK));
            }
        }
        if let Some(p) = pin {
            ui.add_space(26.0);
            ui.label(egui::RichText::new(t("配對 PIN")).size(14.0).color(MUTED));
            ui.horizontal(|ui| {
                let n = p.chars().count() as f32;
                ui.add_space(((ui.available_width() - n * 66.0) / 2.0).max(0.0));
                for ch in p.chars() {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(56.0, 70.0), egui::Sense::hover());
                    ui.painter().rect(r, egui::CornerRadius::same(12), SURFACE, egui::Stroke::new(1.5_f32, ACCENT), egui::StrokeKind::Inside);
                    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, ch, egui::FontId::proportional(38.0), TEXT);
                }
            });
        }
        if !self.fullscreen {
            let bottom = egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 84.0), rect.right_bottom());
            let mut b = ui.new_child(egui::UiBuilder::new().max_rect(bottom).layout(egui::Layout::top_down(egui::Align::Center)));
            b.label(egui::RichText::new(airplay).size(12.5).color(MUTED));
            b.horizontal(|ui| {
                ui.add_space(((ui.available_width() - 330.0) / 2.0).max(0.0));
                if ui.button(t("⛶ 全螢幕")).clicked() {
                    self.set_fullscreen(ctx, true);
                }
                if ui.button(t("⚙ 設定")).clicked() {
                    self.show_settings = true;
                }
                ui.label(egui::RichText::new(t("雙擊或 F11 也能切換")).size(12.5).color(MUTED));
            });
        }
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        self.fullscreen = on;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }

    // ---------- Settings ----------

    fn settings_ui(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        let mut restart = false;
        let mut changed = false;
        egui::Window::new(t("設定")).open(&mut open).collapsible(false).default_width(520.0).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
            if let Some(i) = crate::theme::segmented(ui, &[t("一般"), t("接收"), t("投出去"), t("網路"), t("信任")], self.settings_tab) {
                self.settings_tab = i;
            }
            ui.add_space(8.0);
            let tab = self.settings_tab;
            egui::ScrollArea::vertical().max_height(520.0).auto_shrink([false, true]).show(ui, |ui| {
                if tab == 0 {
                ui.horizontal(|ui| {
                    ui.label(t("語言"));
                    let cur = self.settings.language.clone();
                    let name = |c: &Option<String>| match c.as_deref() {
                        Some("zh-TW") => "繁體中文（台灣）",
                        Some("zh-CN") => "简体中文",
                        Some("en") => "English",
                        _ => t("跟隨系統"),
                    };
                    egui::ComboBox::from_id_salt("lang").selected_text(name(&cur)).show_ui(ui, |ui| {
                        for opt in [None, Some("zh-TW".to_string()), Some("zh-CN".to_string()), Some("en".to_string())] {
                            let label = name(&opt);
                            ui.selectable_value(&mut self.settings.language, opt, label);
                        }
                    });
                    if cur != self.settings.language {
                        crate::i18n::set(self.settings.language.as_deref().and_then(crate::i18n::Lang::from_code).unwrap_or_else(crate::i18n::Lang::system));
                        changed = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(t("裝置名稱"));
                    restart |= ui.text_edit_singleline(&mut self.settings.device_name).lost_focus();
                });
                changed |= ui.checkbox(&mut self.settings.keep_awake_standby, t("待機時螢幕保持開啟")).changed();
                changed |= ui.checkbox(&mut self.settings.allow_tearing, t("不等垂直同步（更低延遲，可能畫面撕裂；重開生效）")).changed();
                changed |= ui.checkbox(&mut self.settings.show_stats, t("顯示延遲、碼率、fps")).changed();
                }
                if tab == 1 {
                changed |= ui.checkbox(&mut self.settings.confirm_required, t("有人投過來時先問我")).changed();
                ui.horizontal(|ui| {
                    ui.label("PIN");
                    let before = self.settings.pin_mode;
                    ui.radio_value(&mut self.settings.pin_mode, PinMode::Off, t("關閉"));
                    ui.radio_value(&mut self.settings.pin_mode, PinMode::Fixed, t("固定"));
                    ui.radio_value(&mut self.settings.pin_mode, PinMode::Random, t("每次隨機"));
                    restart |= before != self.settings.pin_mode;
                });
                if self.settings.pin_mode == PinMode::Fixed {
                    ui.horizontal(|ui| {
                        ui.label(t("固定 PIN（4 位數字）"));
                        restart |= ui.add(egui::TextEdit::singleline(&mut self.settings.fixed_pin).desired_width(60.0)).lost_focus();
                        if self.settings.effective_fixed_pin().is_none() {
                            ui.colored_label(egui::Color32::RED, t("要 4 位數字，否則視同關閉"));
                        }
                    });
                }
                ui.small(t("PIN 同時用在電腦投屏和 iPhone AirPlay。"));
                restart |= ui.checkbox(&mut self.settings.airplay_enabled, t("接收 AirPlay（iPhone / iPad / Mac）")).changed();
                if self.settings.airplay_enabled {
                    let found = self.settings.uxplay_path.clone().or_else(zapcast_airplay::find_uxplay);
                    match &found {
                        Some(p) => ui.small(format!("UxPlay：{}", p.display())),
                        None => ui.colored_label(egui::Color32::from_rgb(230, 160, 40), t("找不到 UxPlay。請把 uxplay.exe 放在 ZapCast 同一個資料夾，或加到 PATH。")),
                    };
                    if found.is_none() {
                        self.uxplay_guide(ui);
                    }
                    ui.small(t("電視本身就有 AirPlay 的話，可以關掉這項，iPhone 清單就只會看到電視那一台。"));
                }
                }
                if tab == 2 {
                changed |= ui.checkbox(&mut self.settings.show_cursor, t("顯示滑鼠游標")).changed();
                changed |= ui.checkbox(&mut self.settings.allow_hardware_encoding, t("使用顯示卡硬體編碼（NVIDIA / AMD / Intel）")).changed();
                }
                if tab == 3 {
                ui.small(t("搜尋和接收只用勾選的網卡。電腦開 Wi‑Fi 熱點時，熱點那張（常叫「區域連線* 數字」）也要勾。"));
                let before = self.settings.nic.clone();
                let mut auto = self.settings.nic == NicChoice::Auto;
                if ui.checkbox(&mut auto, t("自動（全部實體網卡，略過 VPN 和虛擬網卡）")).changed() {
                    self.settings.nic = if auto { NicChoice::Auto } else { NicChoice::Many(zapcast_net::selected_interfaces(&NicChoice::Auto).into_iter().map(|i| i.name).collect()) };
                }
                if !auto {
                    let mut names: Vec<String> = match &self.settings.nic {
                        NicChoice::Many(v) => v.clone(),
                        NicChoice::Single(n) => vec![n.clone()],
                        _ => vec![],
                    };
                    let mut seen = std::collections::BTreeSet::new();
                    for i in zapcast_net::interfaces().into_iter().filter(|i| i.ip.is_ipv4() && !i.is_loopback) {
                        if !seen.insert(i.name.clone()) {
                            continue;
                        }
                        let mut on = names.contains(&i.name);
                        if ui.checkbox(&mut on, format!("{}（{}）", i.name, i.ip)).changed() {
                            if on {
                                names.push(i.name.clone());
                            } else {
                                names.retain(|n| n != &i.name);
                            }
                        }
                    }
                    self.settings.nic = NicChoice::Many(names);
                }
                if before != self.settings.nic {
                    restart = true;
                    changed = true;
                }
                ui.add_space(8.0);
                ui.collapsing(t("找不到裝置？"), |ui| {
                    ui.label(t("Windows 第一次開 ZapCast 會問要不要允許網路存取，私人網路要打勾。沒跳出來或按錯的話，到「Windows 安全性 → 防火牆與網路保護 → 允許應用程式通過防火牆」把 ZapCast 勾起來。"));
                    ui.label(t("兩台要在同一個網段。電腦開 Wi‑Fi 熱點時，把熱點那張網卡也勾起來。公司或飯店網路常會擋裝置互相發現，這時可以直接輸入對方 IP。"));
                });
                }
                if tab == 4 {
                ui.label(t("投到這台的電腦（接收端記住的）"));
                let mut revoke = None;
                for (id, p) in &self.settings.trusted_publishers.peers {
                    ui.horizontal(|ui| {
                        ui.label(&p.name);
                        if ui.small_button(t("撤銷")).clicked() {
                            revoke = Some(id.clone());
                        }
                    });
                }
                if let Some(id) = revoke {
                    self.settings.trusted_publishers.revoke(&id);
                    changed = true;
                    if let Some(v) = &self.viewer {
                        v.update(self.settings.confirm_required, self.settings.trusted_publishers.clone());
                    }
                }
                ui.label(t("配對過的接收端（投出去時記住的）"));
                let mut revoke = None;
                for (id, p) in &self.settings.paired_viewers.peers {
                    ui.horizontal(|ui| {
                        ui.label(&p.name);
                        if ui.small_button(t("忘記")).clicked() {
                            revoke = Some(id.clone());
                        }
                    });
                }
                if let Some(id) = revoke {
                    self.settings.paired_viewers.revoke(&id);
                    changed = true;
                }
                if ui.small_button(t("清除 iPhone 的 AirPlay 配對紀錄")).clicked() {
                    let _ = std::fs::remove_file(crate::settings::config_dir().join("uxplay-register.txt"));
                    restart = true;
                }
                }
            });
        });
        if !open {
            self.show_settings = false;
            restart = restart || changed;
        }
        if changed || restart {
            self.settings.save();
            if let Some(v) = &self.viewer {
                v.update(self.settings.confirm_required, self.settings.trusted_publishers.clone());
            }
        }
        if restart && self.settings.mode == Mode::Viewer && !self.show_settings {
            self.start_viewer();
        }
    }
}

impl eframe::App for ZapApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.fullscreen {
            use crate::theme::*;
            egui::TopBottomPanel::top("mode")
                .frame(egui::Frame::new().fill(SURFACE).inner_margin(egui::Margin::symmetric(20, 10)).stroke(egui::Stroke::new(1.0_f32, BORDER)))
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("⚡").size(22.0).color(ACCENT));
                        ui.label(egui::RichText::new("ZapCast").size(19.0).strong());
                        ui.label(egui::RichText::new(t("瞬投")).size(15.0).color(MUTED));
                        ui.add_space(24.0);
                        let cur = if self.settings.mode == Mode::Publisher { 0 } else { 1 };
                        if let Some(i) = segmented(ui, &[t("投出去"), t("接收")], cur) {
                            self.settings.mode = if i == 0 { Mode::Publisher } else { Mode::Viewer };
                            self.settings.save();
                            self.enter_mode();
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(egui::Button::new(egui::RichText::new(t("⚙ 設定")).size(14.5))).clicked() {
                                self.show_settings = !self.show_settings;
                            }
                            ui.label(egui::RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).size(12.0).color(MUTED));
                        });
                    });
                });
        }
        if let Some(n) = self.notice.clone() {
            egui::TopBottomPanel::bottom("notice").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(n);
                    if ui.small_button(t("收起")).clicked() {
                        self.notice = None;
                    }
                });
            });
        }
        match self.settings.mode {
            Mode::Publisher => {
                self.publisher_ui(ctx);
                ctx.request_repaint_after(Duration::from_millis(500));
            }
            Mode::Viewer => self.viewer_ui(ctx),
        }
        self.settings_ui(ctx);
    }
}
