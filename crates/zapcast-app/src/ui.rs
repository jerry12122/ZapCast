//! eframe UI for both roles (§2).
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
        let mut app = ZapApp {
            settings,
            browser: None,
            viewers: Vec::new(),
            viewers_at: Instant::now() - Duration::from_secs(10),
            sources: list_sources(),
            selected_viewer: None,
            selected_source: 0,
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
                    Err(e) => self.notice = Some(format!("無法搜尋裝置：{e}")),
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
            Err(e) => self.viewer_err = Some(format!("接收端啟動失敗：{e}（可能是防火牆或連接埠被占用）")),
        }
        crate::power::keep_awake(self.settings.keep_awake_standby);
    }

    // ---------- Publisher ----------

    fn publisher_ui(&mut self, ctx: &egui::Context) {
        if self.viewers_at.elapsed() > Duration::from_secs(1) {
            self.viewers_at = Instant::now();
            if let Some(b) = &self.browser {
                self.viewers = b.snapshot();
                self.viewers.sort_by(|a, b| a.advert.name.cmp(&b.advert.name));
            }
        }
        let casting = self.cast.as_ref().map(|c| c.is_active()).unwrap_or(false);
        if casting {
            // Privacy reminder (§12.9): always visible while casting.
            egui::TopBottomPanel::top("privacy").show(ctx, |ui| {
                let name = self.cast.as_ref().map(|c| c.viewer_name.clone()).unwrap_or_default();
                ui.colored_label(egui::Color32::from_rgb(220, 60, 60), format!("● 正在投屏到「{name}」，對方看得到你投出去的畫面"));
            });
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("投出去");
            ui.add_space(6.0);
            ui.columns(2, |cols| {
                cols[0].label("接收裝置");
                egui::ScrollArea::vertical().id_salt("viewers").max_height(260.0).show(&mut cols[0], |ui| {
                    if self.viewers.is_empty() {
                        ui.weak("還沒找到裝置。對方要開著 ZapCast 並切到「接收」。");
                    }
                    for (i, v) in self.viewers.iter().enumerate() {
                        let mut label = v.advert.name.clone();
                        if let Some(by) = &v.advert.busy_by {
                            label += &format!("（{by} 投屏中）");
                        }
                        if v.advert.pin_required {
                            label += " 🔒";
                        }
                        if v.proto_major != zapcast_core::proto::PROTO_MAJOR {
                            label += "（版本不相容）";
                        }
                        ui.selectable_value(&mut self.selected_viewer, Some(i), label);
                    }
                });
                cols[0].horizontal(|ui| {
                    ui.label("或輸入 IP：");
                    ui.add(egui::TextEdit::singleline(&mut self.manual_addr).hint_text("192.168.1.20").desired_width(140.0));
                });
                cols[1].horizontal(|ui| {
                    ui.label("要投的畫面");
                    if ui.small_button("重新整理").clicked() {
                        self.sources = list_sources();
                        self.selected_source = self.selected_source.min(self.sources.len().saturating_sub(1));
                    }
                });
                egui::ScrollArea::vertical().id_salt("sources").max_height(260.0).show(&mut cols[1], |ui| {
                    for (i, s) in self.sources.iter().enumerate() {
                        ui.selectable_value(&mut self.selected_source, i, &s.label);
                    }
                });
                cols[1].checkbox(&mut self.send_audio, "一起傳聲音");
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if casting {
                    if ui.button("⏹ 停止投屏").clicked() {
                        if let Some(c) = &self.cast {
                            c.stop();
                        }
                    }
                } else if ui.add_enabled(self.target().is_some() && !self.sources.is_empty(), egui::Button::new("▶ 投屏")).clicked() {
                    let whole_screen = matches!(self.sources.get(self.selected_source).map(|s| &s.kind), Some(SourceKind::Monitor { .. }));
                    if whole_screen && !self.settings.screen_notice_seen {
                        self.pending_screen_cast = true;
                    } else {
                        self.start_cast();
                    }
                }
            });
            self.cast_status(ui);
        });
        self.pin_dialog(ctx);
        if self.pending_screen_cast {
            egui::Window::new("投整個螢幕").collapsible(false).resizable(false).show(ctx, |ui| {
                ui.label("整個螢幕會被對方看到，包括彈出的通知和其他視窗。只想給人看一個視窗的話，可以改選那個視窗。");
                ui.horizontal(|ui| {
                    if ui.button("知道了，開始投").clicked() {
                        self.settings.screen_notice_seen = true;
                        self.settings.save();
                        self.pending_screen_cast = false;
                        self.start_cast();
                    }
                    if ui.button("取消").clicked() {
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
        let Some(c) = &self.cast else { return };
        let (state, stats, new_trust, preempted) = {
            let mut g = c.shared.lock().unwrap();
            (g.state.clone(), g.stats.clone(), g.new_trust.take(), g.preempted_by.clone())
        };
        if let Some((id, name, key)) = new_trust {
            self.settings.paired_viewers.insert(&id, &name, &key);
            self.settings.save();
        }
        ui.add_space(8.0);
        match state {
            PubState::Connecting => {
                ui.label("連線中…");
            }
            PubState::WaitingPin => {
                ui.label("等你輸入對方螢幕上的 PIN");
            }
            PubState::WaitingAccept => {
                ui.label("等對方接受…");
            }
            PubState::Casting => {
                ui.label(format!("投屏中，編碼器：{}", stats.encoder));
                if self.settings.show_stats {
                    ui.monospace(format!(
                        "{}x{}  {:.0} fps  {} kbps  丟包 {:.1}%  往返 {}",
                        stats.width,
                        stats.height,
                        stats.fps,
                        stats.bitrate_kbps,
                        stats.loss_pct,
                        stats.rtt_ms.map(|r| format!("{r:.1} ms")).unwrap_or("-".into())
                    ));
                }
                if !stats.skipped.is_empty() {
                    ui.collapsing("沒用上的編碼器", |ui| {
                        for (n, why) in &stats.skipped {
                            ui.small(format!("{n}：{why}"));
                        }
                    });
                }
            }
            PubState::Ended(reason) => {
                if let Some(by) = preempted {
                    ui.colored_label(egui::Color32::from_rgb(230, 160, 40), format!("「{by}」投過來了，你的投屏已結束"));
                } else {
                    ui.label(format!("投屏結束：{reason}"));
                }
            }
        }
    }

    fn pin_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.cast else { return };
        let (reply, wrong) = {
            let g = c.shared.lock().unwrap();
            (g.pin_reply.clone(), g.pin_wrong)
        };
        let Some(reply) = reply else { return };
        egui::Window::new("輸入 PIN").collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label(format!("輸入「{}」螢幕上顯示的 4 位數 PIN", c.viewer_name));
            if wrong {
                ui.colored_label(egui::Color32::RED, "剛剛的 PIN 不對");
            }
            let r = ui.add(egui::TextEdit::singleline(&mut self.pin_input).desired_width(80.0));
            r.request_focus();
            ui.horizontal(|ui| {
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("配對").clicked() || enter {
                    let _ = reply.try_send(Some(self.pin_input.trim().to_string()));
                }
                if ui.button("取消").clicked() {
                    let _ = reply.try_send(None);
                }
            });
        });
    }

    // ---------- Viewer ----------

    fn viewer_ui(&mut self, ctx: &egui::Context) {
        let Some(v) = &self.viewer else {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.heading("接收");
                ui.colored_label(egui::Color32::RED, self.viewer_err.clone().unwrap_or_default());
                if ui.button("重試").clicked() {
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

        let frame = egui::Frame::NONE.fill(egui::Color32::BLACK);
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            let rect = ui.max_rect();
            let resp = ui.interact(rect, ui.id().with("video"), egui::Sense::click());
            if resp.double_clicked() {
                self.set_fullscreen(ctx, !self.fullscreen);
            }
            if let (true, Some(t)) = (has_video, &self.texture) {
                let [w, h] = t.size();
                let r = letterbox(w as u32, h as u32, rect.width(), rect.height());
                let dst = egui::Rect::from_min_size(rect.min + egui::vec2(r.x, r.y), egui::vec2(r.w, r.h));
                ui.painter().image(t.id(), dst, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
            } else {
                // Standby (§12.12): idle / casting (AirPlay window) / audio-only.
                ui.vertical_centered(|ui| {
                    ui.add_space(rect.height() * 0.25);
                    ui.label(egui::RichText::new(&self.settings.device_name).size(40.0).color(egui::Color32::WHITE));
                    let ips: Vec<String> = listen.iter().map(|a| a.ip().to_string()).collect();
                    ui.label(egui::RichText::new(ips.join("  ")).size(18.0).color(egui::Color32::GRAY));
                    ui.add_space(20.0);
                    match display {
                        DisplayState::Idle => {
                            ui.label(egui::RichText::new("等待投屏").size(22.0).color(egui::Color32::LIGHT_GRAY));
                        }
                        DisplayState::AudioPlaying => {
                            ui.label(egui::RichText::new(format!("♪ {} 正在播放", active_name.clone().unwrap_or_default())).size(22.0).color(egui::Color32::LIGHT_GRAY));
                            if let Some(t) = &meta.0 {
                                ui.label(egui::RichText::new(t).size(28.0).color(egui::Color32::WHITE));
                            }
                            if let Some(a) = &meta.1 {
                                ui.label(egui::RichText::new(a).size(18.0).color(egui::Color32::GRAY));
                            }
                        }
                        DisplayState::Casting => {
                            ui.label(egui::RichText::new(format!("{} 投屏中", active_name.clone().unwrap_or_default())).size(22.0).color(egui::Color32::LIGHT_GRAY));
                        }
                    }
                    if let Some(p) = pairing_pin.as_ref().or(airplay_pin.as_ref()) {
                        ui.add_space(20.0);
                        ui.label(egui::RichText::new(format!("PIN  {p}")).size(48.0).color(egui::Color32::WHITE));
                    }
                    ui.add_space(20.0);
                    ui.label(egui::RichText::new(&airplay_status).size(14.0).color(egui::Color32::DARK_GRAY));
                    if !self.fullscreen {
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.add_space((ui.available_width() - 200.0).max(0.0) / 2.0);
                            if ui.button("全螢幕").clicked() {
                                self.set_fullscreen(ctx, true);
                            }
                            if ui.button("設定").clicked() {
                                self.show_settings = true;
                            }
                            if ui.button("切到投出去").clicked() {
                                self.settings.mode = Mode::Publisher;
                                self.settings.save();
                                self.enter_mode();
                            }
                        });
                    }
                });
            }
            if let Some((name, _)) = &overlay {
                ui.painter().text(rect.left_top() + egui::vec2(20.0, 20.0), egui::Align2::LEFT_TOP, format!("來自 {name}"), egui::FontId::proportional(22.0), egui::Color32::WHITE);
                ctx.request_repaint_after(Duration::from_millis(200));
            }
            if self.settings.show_stats && has_video {
                let txt = format!(
                    "{} {}x{}  {:.0} fps  {} kbps  丟包 {:.1}%\n延遲 {}  音畫差 {}",
                    stats.codec,
                    stats.width,
                    stats.height,
                    stats.fps,
                    stats.kbps,
                    stats.loss_pct,
                    stats.latency_ms.map(|v| format!("{v:.1} ms")).unwrap_or("-".into()),
                    stats.drift_ms.map(|v| format!("{v:+.1} ms")).unwrap_or("-".into())
                );
                ui.painter().text(rect.right_top() + egui::vec2(-12.0, 12.0), egui::Align2::RIGHT_TOP, txt, egui::FontId::monospace(14.0), egui::Color32::from_rgb(120, 255, 120));
            }
        });
        if let Some(src) = pending {
            egui::Window::new("要接受投屏嗎？").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(format!("「{}」想投到這台", src.name));
                ui.horizontal(|ui| {
                    if ui.button("接受").clicked() {
                        if let Some(v) = &self.viewer {
                            v.answer_confirm(src.id, true);
                        }
                    }
                    if ui.button("拒絕").clicked() {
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
        egui::Window::new("設定").open(&mut open).default_width(460.0).show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("裝置名稱");
                    restart |= ui.text_edit_singleline(&mut self.settings.device_name).lost_focus();
                });
                ui.separator();
                ui.strong("接收端");
                changed |= ui.checkbox(&mut self.settings.confirm_required, "有人投過來時先問我").changed();
                ui.horizontal(|ui| {
                    ui.label("PIN");
                    let before = self.settings.pin_mode;
                    ui.radio_value(&mut self.settings.pin_mode, PinMode::Off, "關閉");
                    ui.radio_value(&mut self.settings.pin_mode, PinMode::Fixed, "固定");
                    ui.radio_value(&mut self.settings.pin_mode, PinMode::Random, "每次隨機");
                    restart |= before != self.settings.pin_mode;
                });
                if self.settings.pin_mode == PinMode::Fixed {
                    ui.horizontal(|ui| {
                        ui.label("固定 PIN（4 位數字）");
                        restart |= ui.add(egui::TextEdit::singleline(&mut self.settings.fixed_pin).desired_width(60.0)).lost_focus();
                        if self.settings.effective_fixed_pin().is_none() {
                            ui.colored_label(egui::Color32::RED, "要 4 位數字，否則視同關閉");
                        }
                    });
                }
                ui.small("PIN 同時用在電腦投屏和 iPhone AirPlay。");
                restart |= ui.checkbox(&mut self.settings.airplay_enabled, "接收 AirPlay（iPhone / iPad / Mac）").changed();
                if self.settings.airplay_enabled {
                    let found = self.settings.uxplay_path.clone().or_else(zapcast_airplay::find_uxplay);
                    match found {
                        Some(p) => ui.small(format!("UxPlay：{}", p.display())),
                        None => ui.colored_label(egui::Color32::from_rgb(230, 160, 40), "找不到 UxPlay。請把 uxplay.exe 放在 ZapCast 同一個資料夾，或加到 PATH。"),
                    };
                    ui.small("電視本身就有 AirPlay 的話，可以關掉這項，iPhone 清單就只會看到電視那一台。");
                }
                changed |= ui.checkbox(&mut self.settings.keep_awake_standby, "待機時螢幕保持開啟").changed();
                changed |= ui.checkbox(&mut self.settings.allow_tearing, "不等垂直同步（更低延遲，可能畫面撕裂；重開生效）").changed();
                ui.separator();
                ui.strong("投出去");
                changed |= ui.checkbox(&mut self.settings.show_cursor, "顯示滑鼠游標").changed();
                changed |= ui.checkbox(&mut self.settings.allow_hardware_encoding, "使用顯示卡硬體編碼（NVIDIA / AMD / Intel）").changed();
                ui.separator();
                changed |= ui.checkbox(&mut self.settings.show_stats, "顯示延遲、碼率、fps").changed();
                ui.horizontal(|ui| {
                    ui.label("網卡");
                    let cur = match &self.settings.nic {
                        NicChoice::Auto => "自動（有線優先）".to_string(),
                        NicChoice::All => "全部".into(),
                        NicChoice::Single(n) => n.clone(),
                    };
                    egui::ComboBox::from_id_salt("nic").selected_text(cur).show_ui(ui, |ui| {
                        let before = self.settings.nic.clone();
                        ui.selectable_value(&mut self.settings.nic, NicChoice::Auto, "自動（有線優先）");
                        ui.selectable_value(&mut self.settings.nic, NicChoice::All, "全部");
                        for i in zapcast_net::interfaces() {
                            ui.selectable_value(&mut self.settings.nic, NicChoice::Single(i.name.clone()), format!("{} ({})", i.name, i.ip));
                        }
                        restart |= before != self.settings.nic;
                    });
                });
                ui.separator();
                ui.strong("信任清單");
                ui.label("投到這台的電腦（接收端記住的）");
                let mut revoke = None;
                for (id, p) in &self.settings.trusted_publishers.peers {
                    ui.horizontal(|ui| {
                        ui.label(&p.name);
                        if ui.small_button("撤銷").clicked() {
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
                ui.label("配對過的接收端（投出去時記住的）");
                let mut revoke = None;
                for (id, p) in &self.settings.paired_viewers.peers {
                    ui.horizontal(|ui| {
                        ui.label(&p.name);
                        if ui.small_button("忘記").clicked() {
                            revoke = Some(id.clone());
                        }
                    });
                }
                if let Some(id) = revoke {
                    self.settings.paired_viewers.revoke(&id);
                    changed = true;
                }
                if ui.small_button("清除 iPhone 的 AirPlay 配對紀錄").clicked() {
                    let _ = std::fs::remove_file(crate::settings::config_dir().join("uxplay-register.txt"));
                    restart = true;
                }
                ui.separator();
                ui.collapsing("找不到裝置？", |ui| {
                    ui.label("Windows 第一次開 ZapCast 會問要不要允許網路存取，私人網路要打勾。沒跳出來或按錯的話，到「Windows 安全性 → 防火牆與網路保護 → 允許應用程式通過防火牆」把 ZapCast 勾起來。");
                    ui.label("兩台要在同一個網段。公司或飯店網路常會擋裝置互相發現，這時可以直接輸入對方 IP。");
                });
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
            egui::TopBottomPanel::top("mode").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.strong("ZapCast 瞬投");
                    ui.separator();
                    let before = self.settings.mode;
                    ui.selectable_value(&mut self.settings.mode, Mode::Publisher, "投出去");
                    ui.selectable_value(&mut self.settings.mode, Mode::Viewer, "接收");
                    if before != self.settings.mode {
                        self.settings.save();
                        self.enter_mode();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("設定").clicked() {
                            self.show_settings = !self.show_settings;
                        }
                        ui.weak(env!("CARGO_PKG_VERSION"));
                    });
                });
            });
        }
        if let Some(n) = self.notice.clone() {
            egui::TopBottomPanel::bottom("notice").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(n);
                    if ui.small_button("關閉").clicked() {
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
