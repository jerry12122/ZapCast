//! eframe app for both roles (§2): keeps the engines running and feeds the
//! v6 screens in `views` and `settings_page`.
use crate::i18n::{t, tf};
use crate::monitors;
use crate::present::{self, TextureAction};
use crate::publisher::{CastRequest, CastSession, PubState};
use crate::settings::{Mode, Settings};
use crate::theme::{self, pal};
use crate::window_geom::{recover, WindowGeom};
use crate::viewer::{Viewer, ViewerConfig};
use crate::views::{self, CastPhase, Chrome, DeviceRow, DeviceStatus, SourceArt, SourceCard, StandbyPhase};
use eframe::egui;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};
use zapcast_core::black_bars::{Bars, BlackBars};
use zapcast_core::cursor::cursor_overlay_rect;
use zapcast_core::layout::letterbox;
use zapcast_core::pairing::PinMode;
use zapcast_core::session::{DisplayState, MediaKind};
use zapcast_core::DEFAULT_SIGNAL_PORT;
use zapcast_media::capture::{list_sources, SourceInfo, SourceKind};
use zapcast_net::discovery::{Browser, FoundViewer};

/// The cast that just ended, shown above the picker until dismissed.
struct Ended {
    warn: bool,
    text: String,
}

pub struct ZapApp {
    settings: Settings,
    logo: egui::TextureHandle,
    logo_big: egui::TextureHandle,
    chrome: Chrome,
    // Publisher
    browser: Option<Browser>,
    viewers: Vec<FoundViewer>,
    viewers_at: Instant,
    sources: Vec<SourceInfo>,
    sources_at: Instant,
    selected_viewer: Option<usize>,
    selected_source: usize,
    /// Source picker filter: 0 all, 1 screens, 2 windows.
    source_tab: usize,
    manual_open: bool,
    uxplay_install: std::sync::Arc<std::sync::Mutex<crate::uxplay_setup::InstallState>>,
    manual_addr: String,
    send_audio: bool,
    cast: Option<CastSession>,
    web_share: Option<crate::web_share::WebShare>,
    cast_ip: String,
    cast_source: (String, SourceArt),
    cast_started: Option<Instant>,
    ended: Option<Ended>,
    pin_input: String,
    pending_screen_cast: bool,
    screen_notice_hide: bool,
    /// 0 mirror, 1 extend to this receiver as a second screen (Windows).
    cast_mode: usize,
    vdd: crate::extend::ExtendRuntime,
    vdd_status: zapcast_media::vdd::DriverStatus,
    vdd_status_at: Instant,
    vdd_creating: bool,
    vdd_install: bool,
    pending_extend: bool,
    // Viewer
    viewer: Option<Viewer>,
    viewer_err: Option<String>,
    /// Receiver or browser discovery is starting on the mode worker.
    mode_starting: bool,
    mode_generation: u64,
    runtime: crate::runtime::ModeRuntime,
    texture: Option<egui::TextureHandle>,
    shown_seq: u64,
    cursor_tex: Option<egui::TextureHandle>,
    cursor_shape_id: u64,
    shown_cursor_seq: u64,
    fullscreen: bool,
    /// When we last asked the OS to change fullscreen. The viewport flag can lag.
    fullscreen_requested_at: Option<Instant>,
    /// Maximize again when full screen ends.
    maximize_after: bool,
    /// Video is filling the window; the glow clear colour should stay black.
    video_fill: bool,
    /// Quarter turns to the left the person gave this cast. A phone browser always sends
    /// its screen upright and says nothing about how the phone is held.
    turns: u8,
    black_bars: BlackBars,
    /// What `black_bars` last said to hide, and when it looked.
    bars: Bars,
    bars_checked: Instant,
    // Shared
    show_settings: bool,
    settings_tab: usize,
    /// A setting changed that the receiver picks up only on restart.
    pending_restart: bool,
    notice: Option<String>,
    // First-run checklist
    show_setup: bool,
    /// What the person picked on the welcome page; applied when they leave it.
    setup_role: Mode,
    /// Whether this computer can receive Miracast. Asked once each time the
    /// settings open, on a worker: it runs `netsh`.
    miracast_probe: Option<zapcast_miracast::Probe>,
    miracast_rx: Option<crossbeam_channel::Receiver<zapcast_miracast::Probe>>,
    /// Since when the device search has found nothing.
    none_since: Option<Instant>,
    /// UxPlay on this computer, rechecked every few seconds.
    uxplay_found: Option<zapcast_airplay::UxPlayInstall>,
    /// macOS screen recording permission, rechecked with UxPlay.
    screen_access: Option<bool>,
    checked_at: Instant,
    /// The UxPlay the running receiver was started with.
    viewer_uxplay: Option<std::path::PathBuf>,
    geom_applied: bool,
    allow_exit: bool,
    start_minimized: bool,
    last_geom_save: Instant,
    updates: crate::update::UpdateWorker,
    update_snap: crate::update::UpdateSnapshot,
    idle_since: Option<Instant>,
    boot_health: zapcast_core::update_flow::BootHealth,
    offer_rollback: bool,
    rollback_msi: Option<std::path::PathBuf>,
    boot_marked_healthy: bool,
    peer_update_prompt: bool,
}

/// True only for the first press, not OS key-repeat.
fn fresh_key(ctx: &egui::Context, key: egui::Key) -> bool {
    ctx.input(|i| {
        i.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key { key: pressed_key, pressed: true, repeat, .. }
                    if *pressed_key == key && present::fresh_key_press(true, *repeat)
            )
        })
    })
}

fn load_png(ctx: &egui::Context, name: &str, bytes: &[u8], mipmap: bool) -> egui::TextureHandle {
    let img = match eframe::icon_data::from_png_bytes(bytes) {
        Ok(d) => egui::ColorImage::from_rgba_unmultiplied([d.width as usize, d.height as usize], &d.rgba),
        Err(_) => egui::ColorImage::new([1, 1], vec![egui::Color32::TRANSPARENT]),
    };
    let mut opts = egui::TextureOptions::LINEAR;
    if mipmap {
        opts.mipmap_mode = Some(egui::TextureFilter::Linear);
    }
    ctx.load_texture(name, img, opts)
}

fn source_art(kind: &SourceKind) -> SourceArt {
    match kind {
        SourceKind::Monitor { .. } => SourceArt::Screen,
        SourceKind::Window { .. } => SourceArt::Window,
        SourceKind::TestPattern => SourceArt::TestPattern,
        SourceKind::SystemPicker => SourceArt::Screen,
    }
}

fn lang_of(s: &Settings) -> crate::i18n::Lang {
    s.language.as_deref().and_then(crate::i18n::Lang::from_code).unwrap_or_else(crate::i18n::Lang::system)
}

fn apply_later() -> &'static str {
    t("新設定會在這次投影結束後套用")
}

impl ZapApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        settings: Settings,
        boot_health: zapcast_core::update_flow::BootHealth,
        boot_decision: zapcast_core::update_flow::BootDecision,
    ) -> Self {
        let ctx = &cc.egui_ctx;
        crate::i18n::set(lang_of(&settings));
        crate::theme::install_fonts(ctx, crate::i18n::current() == crate::i18n::Lang::ZhCn);
        crate::theme::apply(ctx, settings.appearance.as_deref());
        let chrome = if cfg!(target_os = "windows") {
            Chrome::Custom
        } else if cfg!(target_os = "macos") {
            Chrome::MacInset
        } else {
            Chrome::Native
        };
        let start_minimized = settings.start_receiver_minimized();
        let update_channel = settings.update_channel;
        let last_update_check = settings.last_update_check;
        let auto_check_updates = settings.auto_check_updates;
        let setup_role = settings.mode;
        let mut app = ZapApp {
            logo: load_png(ctx, "logo", include_bytes!("../../../assets/zapcast-logo-64.png"), false),
            logo_big: load_png(ctx, "logo-big", include_bytes!("../../../assets/zapcast-256.png"), true),
            chrome,
            settings,
            browser: None,
            viewers: Vec::new(),
            viewers_at: Instant::now() - Duration::from_secs(10),
            sources: list_sources(),
            sources_at: Instant::now(),
            selected_viewer: None,
            selected_source: 0,
            source_tab: 0,
            manual_open: false,
            uxplay_install: Default::default(),
            manual_addr: String::new(),
            send_audio: true,
            cast: None,
            web_share: None,
            cast_ip: String::new(),
            cast_source: (String::new(), SourceArt::Screen),
            cast_started: None,
            ended: None,
            pin_input: String::new(),
            pending_screen_cast: false,
            screen_notice_hide: false,
            cast_mode: 0,
            vdd: crate::extend::ExtendRuntime::start(),
            vdd_status: zapcast_media::vdd::DriverStatus::Unsupported,
            vdd_status_at: Instant::now() - Duration::from_secs(10),
            vdd_creating: false,
            vdd_install: false,
            pending_extend: false,
            viewer: None,
            viewer_err: None,
            mode_starting: false,
            mode_generation: 0,
            runtime: crate::runtime::ModeRuntime::start(),
            texture: None,
            shown_seq: 0,
            cursor_tex: None,
            cursor_shape_id: 0,
            shown_cursor_seq: 0,
            fullscreen: false,
            fullscreen_requested_at: None,
            maximize_after: false,
            video_fill: false,
            turns: 0,
            black_bars: BlackBars::default(),
            bars: Bars::default(),
            bars_checked: Instant::now(),
            show_settings: false,
            settings_tab: 0,
            pending_restart: false,
            notice: None,
            show_setup: false,
            setup_role,
            none_since: None,
            miracast_probe: None,
            miracast_rx: None,
            uxplay_found: None,
            screen_access: None,
            checked_at: Instant::now(),
            viewer_uxplay: None,
            geom_applied: false,
            allow_exit: false,
            start_minimized,
            last_geom_save: Instant::now() - Duration::from_secs(10),
            updates: crate::update::UpdateWorker::start(
                update_channel,
                last_update_check,
                auto_check_updates,
            ),
            update_snap: crate::update::UpdateSnapshot::default(),
            idle_since: Some(Instant::now()),
            boot_health: zapcast_core::update_flow::BootHealth::default(),
            offer_rollback: false,
            rollback_msi: None,
            boot_marked_healthy: false,
            peer_update_prompt: false,
        };
        app.boot_health = boot_health;
        if let zapcast_core::update_flow::BootDecision::OfferRollback { previous_msi } = boot_decision {
            app.offer_rollback = true;
            app.rollback_msi = previous_msi
                .map(|name| crate::update::updates_dir().join(name))
                .or_else(crate::update::previous_installer);
        }
        app.recheck();
        app.vdd.recover();
        app.enter_mode();
        app
    }

    fn enter_mode(&mut self) {
        self.retire_engines();
        self.texture = None;
        self.cursor_tex = None;
        match self.settings.mode {
            Mode::Publisher => {
                crate::power::keep_awake(false);
                self.start_browser();
            }
            Mode::Viewer => self.start_viewer(),
        }
    }

    /// Hand running engines to the mode worker. Dropping them here would join
    /// capture threads and, on Windows, wait for uxplay-windows to exit.
    fn retire_engines(&mut self) {
        if let Some(cast) = self.cast.take() {
            self.runtime.retire(crate::runtime::Retired::Cast(cast));
        }
        if let Some(share) = self.web_share.take() {
            self.runtime.retire(crate::runtime::Retired::Share(share));
        }
        if let Some(viewer) = self.viewer.take() {
            self.runtime.retire(crate::runtime::Retired::Viewer(viewer));
        }
        if let Some(browser) = self.browser.take() {
            self.runtime.retire(crate::runtime::Retired::Browser(browser));
        }
        self.viewers.clear();
    }

    fn start_browser(&mut self) {
        if let Some(browser) = self.browser.take() {
            self.runtime.retire(crate::runtime::Retired::Browser(browser));
        }
        self.mode_generation = self.mode_generation.wrapping_add(1);
        self.mode_starting = true;
        let ifaces = zapcast_net::selected_interfaces(&self.settings.nic);
        self.runtime.start_browser(self.mode_generation, ifaces, self.settings.device_id.clone());
        self.viewers_at = Instant::now() - Duration::from_secs(10);
    }

    fn poll_runtime(&mut self) {
        for event in self.runtime.poll() {
            match event {
                crate::runtime::Started::Viewer { generation, result } => {
                    if generation != self.mode_generation || self.settings.mode != Mode::Viewer {
                        if let Ok(viewer) = result {
                            self.runtime.retire(crate::runtime::Retired::Viewer(viewer));
                        }
                        continue;
                    }
                    self.mode_starting = false;
                    match result {
                        Ok(viewer) => {
                            self.viewer = Some(viewer);
                            self.viewer_err = None;
                        }
                        Err(e) => self.viewer_err = Some(tf("接收端啟動失敗：{e}（可能是防火牆或連接埠被占用）", &[("e", &e)])),
                    }
                }
                crate::runtime::Started::Browser { generation, result } => {
                    if generation != self.mode_generation || self.settings.mode != Mode::Publisher {
                        if let Ok(browser) = result {
                            self.runtime.retire(crate::runtime::Retired::Browser(browser));
                        }
                        continue;
                    }
                    self.mode_starting = false;
                    match result {
                        Ok(browser) => self.browser = Some(browser),
                        Err(e) => self.notice = Some(tf("無法搜尋裝置：{e}", &[("e", &e)])),
                    }
                }
            }
        }
    }

    /// AirPlay receiver ZapCast can start: CLI `uxplay` or uxplay-windows 2.0.
    fn uxplay_bin(&self) -> Option<std::path::PathBuf> {
        self.uxplay_found.as_ref().map(|i| i.path.clone())
    }

    fn uxplay_standalone(&self) -> bool {
        self.uxplay_found.as_ref().is_some_and(|i| i.is_windows_standalone())
    }

    fn uxplay_machine_override(&self) -> bool {
        self.uxplay_standalone() && zapcast_airplay::machine_arguments_override()
    }

    /// Keep uxplay-windows `arguments.txt` in step when the device name or PIN changes.
    fn sync_uxplay_windows_arguments(&self) {
        let Some(install) = self.uxplay_found.as_ref().filter(|i| i.is_windows_standalone()) else { return };
        let mut cfg = zapcast_airplay::UxPlayConfig::new(&install.path, self.settings.device_name.clone());
        cfg.register_file = Some(crate::settings::config_dir().join("uxplay-register.txt"));
        cfg.pin = match self.settings.pin_mode {
            PinMode::Off => None,
            PinMode::Fixed => self.settings.effective_fixed_pin(),
            PinMode::Random => self.viewer.as_ref().and_then(|v| v.shared.lock().unwrap().airplay_pin.clone()),
        };
        if let Err(e) = zapcast_airplay::apply_config(&cfg) {
            log::warn!("could not write uxplay-windows arguments.txt: {e}");
        }
    }

    fn resolve_uxplay(&self) -> Option<zapcast_airplay::UxPlayInstall> {
        if let Some(path) = &self.settings.uxplay_path {
            if path.is_file() {
                return Some(zapcast_airplay::UxPlayInstall::from_path(path.clone()));
            }
        }
        zapcast_airplay::find_install()
    }

    /// Look again for UxPlay (and macOS screen permission).
    fn recheck(&mut self) {
        self.checked_at = Instant::now();
        self.uxplay_found = self.resolve_uxplay();
        self.screen_access = crate::setup_page::screen_access();
    }

    /// Every few seconds: when UxPlay or uxplay-windows shows up after the receiver
    /// started without it, restart the receiver so AirPlay works without restarting ZapCast.
    fn poll_prerequisites(&mut self) {
        if self.checked_at.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.recheck();
        if self.settings.mode != Mode::Viewer || !self.settings.airplay_enabled || self.viewer_uxplay.is_some() || self.uxplay_bin().is_none() {
            return;
        }
        let Some(v) = &self.viewer else { return };
        let idle = v.shared.lock().unwrap().display.unwrap_or(DisplayState::Idle) == DisplayState::Idle;
        if idle {
            log::info!("UxPlay found at {:?}; restarting the receiver to turn AirPlay on", self.uxplay_bin());
            self.start_viewer();
        }
    }

    fn setup_visible(&self) -> bool {
        self.show_setup || !self.settings.setup_seen
    }

    fn start_viewer(&mut self) {
        self.pending_restart = false;
        // Also here, so a half-typed PIN can never open the receiver to everyone.
        self.settings.tidy();
        if let Some(viewer) = self.viewer.take() {
            self.runtime.retire(crate::runtime::Retired::Viewer(viewer));
        }
        self.recheck();
        let s = &self.settings;
        let uxplay = if s.airplay_enabled { self.uxplay_bin() } else { None };
        self.viewer_uxplay = uxplay.clone();
        if s.airplay_enabled && uxplay.is_none() {
            log::warn!("AirPlay is on but UxPlay was not found (chosen path: {:?})", s.uxplay_path);
        }
        let cfg = ViewerConfig {
            device_id: s.device_id.clone(),
            name: s.device_name.clone(),
            confirm_required: s.confirm_required,
            pin_mode: s.pin_mode,
            fixed_pin: s.fixed_pin.clone(),
            nic: s.nic.clone(),
            trusted: s.trusted_publishers.clone(),
            uxplay,
            miracast: s.miracast_enabled,
            advertise: true,
            play_audio: true,
            web_receive: s.web_receive_enabled,
            allow_hardware_decoding: s.allow_hardware_decoding,
        };
        self.mode_generation = self.mode_generation.wrapping_add(1);
        self.mode_starting = true;
        self.viewer_err = None;
        self.runtime.start_viewer(self.mode_generation, cfg);
        crate::power::keep_awake(self.settings.keep_awake_standby);
    }

    // ---------- Publisher ----------

    fn refresh_sources(&mut self) {
        let keep = self.sources.get(self.selected_source).map(|s| s.kind.clone());
        self.sources = list_sources();
        self.sources_at = Instant::now();
        if let Some(k) = keep {
            // The chosen window closed: select nothing. Falling back to the first source
            // would put the whole desktop on the TV with the next click.
            self.selected_source = self.sources.iter().position(|s| s.kind == k).unwrap_or(usize::MAX);
        }
    }

    fn cast_phase(&self) -> Option<CastPhase> {
        let c = self.cast.as_ref()?;
        let g = c.shared.lock().unwrap();
        Some(match &g.state {
            PubState::Connecting => CastPhase::Connecting(g.reconnect_attempt),
            PubState::WaitingPin => CastPhase::WaitingPin,
            PubState::WaitingAccept => CastPhase::WaitingAccept,
            PubState::Casting => CastPhase::Casting,
            PubState::Ended(_) => return None,
        })
    }

    fn publisher_ui(&mut self, ctx: &egui::Context) {
        if self.viewers_at.elapsed() > Duration::from_secs(1) {
            self.viewers_at = Instant::now();
            if let Some(b) = &self.browser {
                // Follow the device, not its place in the list: a TV that turns up later
                // must not become the target.
                let keep = self.selected_viewer.and_then(|i| self.viewers.get(i)).map(|v| v.advert.device_id.clone());
                self.viewers = b.snapshot();
                self.selected_viewer = self.viewers.iter().position(|v| Some(&v.advert.device_id) == keep.as_ref());
                if let (None, [only]) = (self.selected_viewer, &self.viewers[..]) {
                    if only.proto_major == zapcast_core::proto::PROTO_MAJOR {
                        self.selected_viewer = Some(0);
                    }
                }
            }
        }
        self.poll_vdd();
        self.poll_cast();
        if let Some(c) = &self.cast {
            if c.shared.lock().unwrap().udp_blocked {
                self.notice = Some(t("TCP 已連上，但一直沒收到畫面資料。UDP 媒體流量可能被 Windows 防火牆或路由器擋住了。請在接收端允許 ZapCast 的 UDP，並確認兩台在同一個區網。").into());
            }
        }
        let p = pal(ctx);
        let frame = egui::Frame::new().fill(p.bg).inner_margin(egui::Margin { left: 24, right: 24, top: 20, bottom: 24 });
        if let Some(phase) = self.cast_phase() {
            let c = self.cast.as_ref().unwrap();
            let stats = c.shared.lock().unwrap().stats.clone();
            let live = phase == CastPhase::Casting;
            let dash = || "–".to_string();
            let view = views::CastingView {
                device: &c.viewer_name,
                ip: &self.cast_ip,
                phase,
                elapsed: self.cast_started.map(|s| s.elapsed()),
                latency: if live { stats.rtt_ms.map(|r| format!("{:.0} ms", r / 2.0)).unwrap_or_else(dash) } else { dash() },
                bitrate: if live { format!("{:.1} Mbps", stats.bitrate_kbps as f32 / 1000.0) } else { dash() },
                encoder: if live && !stats.encoder.is_empty() {
                    if stats.gpu_path.is_empty() { stats.encoder.to_uppercase() } else { format!("{} · {}", stats.encoder.to_uppercase(), stats.gpu_path) }
                } else {
                    dash()
                },
                loss: if live { format!("{:.1}%", stats.loss_pct) } else { dash() },
                source_label: &self.cast_source.0,
                source_art: self.cast_source.1,
                resolution: if live && stats.width > 0 { format!("{} × {} · {:.0} fps", stats.width, stats.height, stats.fps) } else { String::new() },
                audio: self.send_audio,
                skipped: &stats.skipped,
            };
            let mut stop = false;
            egui::CentralPanel::default().frame(frame).show(ctx, |ui| stop = views::casting(ui, view));
            if stop {
                if let Some(c) = &self.cast {
                    c.stop();
                }
            }
            self.pin_dialog(ctx);
            ctx.request_repaint_after(Duration::from_millis(250));
            return;
        }
        if self.sources_at.elapsed() > Duration::from_secs(4) {
            self.refresh_sources();
        }
        let devices: Vec<DeviceRow> = self
            .viewers
            .iter()
            .map(|v| DeviceRow {
                name: v.advert.name.clone(),
                ip: v.addrs.iter().find(|a| a.is_ipv4()).map(|a| a.to_string()).unwrap_or_default(),
                status: if zapcast_core::update_flow::peer_newer_than_us(v.proto_major) {
                    DeviceStatus::PeerNewer
                } else if v.proto_major != zapcast_core::proto::PROTO_MAJOR {
                    DeviceStatus::Incompatible
                } else if v.advert.busy_by.is_some() {
                    DeviceStatus::Busy(v.advert.busy_by.clone().filter(|b| !b.is_empty()))
                } else {
                    DeviceStatus::Ready
                },
                pin: v.advert.pin_required,
            })
            .collect();
        let cards: Vec<SourceCard> = self
            .sources
            .iter()
            .map(|s| SourceCard {
                // The card already says it is a window; the title needs the room.
                label: s.label.strip_prefix("視窗：").unwrap_or(&s.label).to_string(),
                sub: match s.kind {
                    SourceKind::Monitor { .. } => tf("整個螢幕 · {hz} Hz", &[("hz", &s.refresh_hz)]),
                    SourceKind::Window { .. } => t("單一視窗").to_string(),
                    SourceKind::TestPattern => t("彩條，測試用").to_string(),
                    SourceKind::SystemPicker => t("按開始後由系統選擇螢幕或視窗").to_string(),
                },
                art: source_art(&s.kind),
            })
            .collect();
        let target = self.target();
        let peer_newer_name = self.selected_viewer.and_then(|i| self.viewers.get(i)).filter(|v| {
            zapcast_core::update_flow::peer_newer_than_us(v.proto_major)
        }).map(|v| v.advert.name.clone());
        let extend = cfg!(windows) && self.cast_mode == 1;
        let cta = match &target {
            Some((_, name, _)) if extend && !self.vdd_creating => (tf("延伸到 {name}", &[("name", name)]), true),
            Some(_) if extend && self.vdd_creating => (t("正在建立第二螢幕…").to_string(), false),
            Some(_) if self.selected_source == usize::MAX => (t("先選要投影的畫面").to_string(), false),
            Some((_, name, _)) if !self.sources.is_empty() => (tf("投影到 {name}", &[("name", name)]), true),
            Some(_) => (t("沒有可以投影的畫面").to_string(), false),
            None if peer_newer_name.is_some() && !self.sources.is_empty() => {
                (tf("投影到 {name}", &[("name", peer_newer_name.as_ref().unwrap())]), true)
            }
            None => (t("先選一台接收裝置").to_string(), false),
        };
        let ended = self.ended.as_ref().map(|e| (if e.warn { p.warn } else { p.faint }, e.text.clone()));
        let none_found = if self.viewers.is_empty() { self.none_since.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(8) } else { false };
        if !self.viewers.is_empty() {
            self.none_since = None;
        }
        let mut out = views::PickerOut::default();
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            out = views::picker(
                ui,
                views::Picker {
                    devices: &devices,
                    selected_device: &mut self.selected_viewer,
                    manual_open: &mut self.manual_open,
                    manual_addr: &mut self.manual_addr,
                    sources: &cards,
                    selected_source: &mut self.selected_source,
                    source_tab: &mut self.source_tab,
                    send_audio: &mut self.send_audio,
                    cast_mode: &mut self.cast_mode,
                    extend_available: cfg!(windows),
                    cta,
                    none_found,
                    ended,
                },
            );
        });
        if out.dismiss_ended {
            self.ended = None;
        }
        if out.share && self.web_share.is_none() {
            self.start_web_share();
        }
        if self.web_share.as_ref().is_some_and(|w| crate::web_ui::share_window(ctx, w)) {
            self.web_share = None;
        }
        if out.firewall {
            crate::setup_page::open_firewall_settings();
        }
        if out.refresh {
            self.none_since = None;
            self.start_browser();
            self.refresh_sources();
        }
        if out.cast {
            if self.selected_peer_is_newer() {
                self.peer_update_prompt = true;
            } else if cfg!(windows) && self.cast_mode == 1 {
                self.begin_extend();
            } else {
                let whole_screen = matches!(self.sources.get(self.selected_source).map(|s| &s.kind), Some(SourceKind::Monitor { .. }));
                if whole_screen && !self.settings.screen_notice_seen {
                    self.pending_screen_cast = true;
                } else {
                    self.start_cast();
                }
            }
        }
        if self.peer_update_prompt {
            let (go, cancel) = views::dialog(ctx, "peer-newer", t("對方的 ZapCast 比較新，請先更新"), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(t("對方使用的協議比較新，這台還不能投影過去。請先更新 ZapCast。")).size(14.5).color(p.muted)).wrap());
                views::dialog_buttons(ui, t("檢查更新"), t("取消"), false)
            });
            if go {
                self.peer_update_prompt = false;
                self.updates.check_now(self.settings.update_channel);
                self.show_settings = true;
                self.settings_tab = 0;
            } else if cancel {
                self.peer_update_prompt = false;
            }
        }
        if self.pending_screen_cast {
            let mut hide = self.screen_notice_hide;
            let (go, cancel) = views::dialog(ctx, "screen-notice", t("投影整個螢幕"), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(t("整個螢幕會被對方看到，包括彈出的通知和其他視窗。只想給人看一個視窗的話，可以改選那個視窗。")).size(14.5).color(p.muted)).wrap());
                ui.add_space(10.0);
                theme::checkbox(ui, &mut hide, t("不再顯示"));
                views::dialog_buttons(ui, t("知道了，開始投影"), t("取消"), false)
            });
            self.screen_notice_hide = hide;
            if go {
                if self.screen_notice_hide {
                    self.settings.screen_notice_seen = true;
                    self.settings.save();
                }
                self.pending_screen_cast = false;
                self.screen_notice_hide = false;
                self.start_cast();
            } else if cancel {
                self.pending_screen_cast = false;
                self.screen_notice_hide = false;
            }
        }
        if self.vdd_install {
            self.vdd_install_dialog(ctx);
        }
        if self.vdd_creating {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Save new pairings, note when casting started, and keep the end message.
    fn poll_cast(&mut self) {
        let Some(c) = &self.cast else { return };
        let (state, new_trust, preempted) = {
            let mut g = c.shared.lock().unwrap();
            (g.state.clone(), g.new_trust.take(), g.preempted_by.clone())
        };
        if let Some((id, name, key)) = new_trust {
            self.settings.paired_viewers.insert(&id, &name, &key);
            self.settings.save();
        }
        match state {
            PubState::Casting => {
                self.cast_started.get_or_insert_with(Instant::now);
            }
            PubState::Ended(reason) => {
                let viewer = c.viewer_name.clone();
                self.ended = match preempted {
                    Some(by) => Some(Ended { warn: true, text: tf("「{by}」投影到 {viewer} 了，你的投影已結束", &[("by", &by), ("viewer", &viewer)]) }),
                    // The user pressed stop and needs no notice about it.
                    None if reason == t("已停止") => None,
                    None => Some(Ended { warn: false, text: tf("投影結束：{reason}", &[("reason", &reason)]) }),
                };
                self.cast = None;
                self.cast_started = None;
            }
            _ => {}
        }
    }

    fn target(&self) -> Option<(String, String, SocketAddr)> {
        if self.manual_open && !self.manual_addr.trim().is_empty() {
            let t = self.manual_addr.trim();
            let addr = t.parse::<SocketAddr>().ok().or_else(|| t.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, DEFAULT_SIGNAL_PORT)))?;
            return Some((addr.to_string(), addr.to_string(), addr));
        }
        let v = self.viewers.get(self.selected_viewer?)?;
        if v.proto_major != zapcast_core::proto::PROTO_MAJOR {
            return None;
        }
        // Prefer IPv4 on the same subnet family; mdns lists every address.
        let ip = v.addrs.iter().find(|a| a.is_ipv4()).or(v.addrs.first())?;
        Some((v.advert.device_id.clone(), v.advert.name.clone(), SocketAddr::new(*ip, v.advert.port)))
    }

    fn selected_peer_is_newer(&self) -> bool {
        if self.manual_open && !self.manual_addr.trim().is_empty() {
            return false;
        }
        self.selected_viewer
            .and_then(|i| self.viewers.get(i))
            .is_some_and(|v| zapcast_core::update_flow::peer_newer_than_us(v.proto_major))
    }

    fn start_cast(&mut self) {
        if self.selected_peer_is_newer() {
            self.peer_update_prompt = true;
            return;
        }
        let Some((viewer_id, viewer_name, addr)) = self.target() else { return };
        let Some(src) = self.sources.get(self.selected_source).cloned() else { return };
        self.begin_cast_session(viewer_id, viewer_name, addr, src.kind, src.label, src.refresh_hz, false, None);
    }

    fn begin_cast_session(
        &mut self,
        viewer_id: String,
        viewer_name: String,
        addr: SocketAddr,
        source: SourceKind,
        source_label: String,
        refresh_hz: u32,
        extend: bool,
        vdd: Option<zapcast_media::vdd::VirtualDisplayGuard>,
    ) {
        self.pin_input.clear();
        self.ended = None;
        self.cast_started = None;
        self.cast_ip = addr.ip().to_string();
        self.cast_source = (source_label.clone(), source_art(&source));
        let cursor = zapcast_core::vdd::cursor_for_cast(self.settings.show_cursor, extend);
        self.cast = Some(CastSession::start_with_display(
            CastRequest {
                device_id: self.settings.device_id.clone(),
                device_name: self.settings.device_name.clone(),
                viewer_id,
                viewer_name,
                addr,
                source,
                source_label,
                refresh_hz,
                audio: self.send_audio,
                cursor,
                allow_hardware: self.settings.allow_hardware_encoding,
                trusted: self.settings.paired_viewers.clone(),
            },
            vdd,
        ));
    }

    fn poll_vdd(&mut self) {
        if cfg!(windows) && self.vdd_status_at.elapsed() > Duration::from_secs(3) && !self.vdd_creating {
            self.vdd_status_at = Instant::now();
            self.vdd.detect();
        }
        for result in self.vdd.poll() {
            match result {
                crate::extend::JobResult::Detect(status) => {
                    self.vdd_status = status;
                    if self.pending_extend && matches!(self.vdd_status, zapcast_media::vdd::DriverStatus::Ready { .. }) {
                        self.pending_extend = false;
                        self.begin_extend();
                    }
                }
                crate::extend::JobResult::Created(Ok(created)) => {
                    self.vdd_creating = false;
                    let Some((viewer_id, viewer_name, addr)) = self.target() else {
                        // Receiver disappeared while the virtual screen was being created.
                        // Dropping the guard talks to the driver; keep that off the UI thread.
                        std::thread::Builder::new()
                            .name("vdd-cleanup".into())
                            .spawn(move || drop(created.guard))
                            .ok();
                        continue;
                    };
                    self.begin_cast_session(viewer_id, viewer_name, addr, created.source, created.label, created.refresh_hz, true, Some(created.guard));
                }
                crate::extend::JobResult::Created(Err(e)) => {
                    self.vdd_creating = false;
                    self.notice = Some(tf("無法建立延伸螢幕：{e}", &[("e", &e)]));
                }
            }
        }
    }

    fn begin_extend(&mut self) {
        if self.vdd_creating {
            return;
        }
        match &self.vdd_status {
            zapcast_media::vdd::DriverStatus::Ready { .. } => {
                let mode = crate::extend::receiver_mode(self.target_display().as_deref());
                self.vdd_creating = true;
                self.vdd.create(mode);
            }
            zapcast_media::vdd::DriverStatus::Missing => {
                self.vdd_install = true;
            }
            zapcast_media::vdd::DriverStatus::Unsupported => {
                // Detection has not finished yet; wait for the background result.
                self.pending_extend = true;
                self.vdd.detect();
            }
        }
    }

    fn target_display(&self) -> Option<String> {
        if self.manual_open && !self.manual_addr.trim().is_empty() {
            return None;
        }
        self.viewers.get(self.selected_viewer?).and_then(|v| v.advert.display.clone())
    }

    fn vdd_install_dialog(&mut self, ctx: &egui::Context) {
        let p = pal(ctx);
        let (go, cancel) = views::dialog(ctx, "vdd-install", t("需要安裝虛擬顯示器驅動"), |ui| {
            ui.add(egui::Label::new(egui::RichText::new(t("延伸到這台會在 Windows 建立第二螢幕。這需要安裝開源的 Virtual Display Driver（MIT 授權）。安裝時 Windows 會跳出系統管理員（UAC）提示。")).size(14.5).color(p.muted)).wrap());
            ui.add_space(8.0);
            if theme::link(ui, t("打開 Virtual Display Driver 下載頁")).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(zapcast_core::vdd::DOWNLOAD_URL));
            }
            views::dialog_buttons(ui, t("裝好了，再檢查一次"), t("取消"), false)
        });
        if go {
            self.vdd_install = false;
            self.vdd.detect();
            self.pending_extend = true;
        } else if cancel {
            self.vdd_install = false;
            self.pending_extend = false;
        }
        if self.pending_extend && matches!(self.vdd_status, zapcast_media::vdd::DriverStatus::Ready { .. }) {
            self.pending_extend = false;
            self.begin_extend();
        }
    }

    fn start_web_share(&mut self) {
        let Some(src) = self.sources.get(self.selected_source).cloned() else { return };
        let req = crate::web_share::WebShareRequest {
            device_name: self.settings.device_name.clone(),
            source: src.kind,
            source_label: src.label,
            refresh_hz: src.refresh_hz,
            audio: self.send_audio,
            cursor: self.settings.show_cursor,
            allow_hardware: self.settings.allow_hardware_encoding,
            port: zapcast_web::WATCH_PORT,
        };
        match crate::web_share::WebShare::start(req) {
            Ok(w) => self.web_share = Some(w),
            Err(e) => self.notice = Some(tf("無法分享到瀏覽器：{e}", &[("e", &e)])),
        }
    }

    fn pin_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.cast else { return };
        let (reply, wrong) = {
            let g = c.shared.lock().unwrap();
            (g.pin_reply.clone(), g.pin_wrong)
        };
        let Some(reply) = reply else { return };
        let p = pal(ctx);
        let name = c.viewer_name.clone();
        let pin = &mut self.pin_input;
        let (ok, cancel) = views::dialog(ctx, "pin", t("輸入 PIN"), |ui| {
            ui.label(egui::RichText::new(tf("輸入「{name}」螢幕上顯示的 4 位數 PIN", &[("name", &name)])).size(14.5).color(p.muted));
            ui.add_space(10.0);
            let r = ui.add(egui::TextEdit::singleline(pin).desired_width(120.0).font(crate::theme::bold(24.0)).char_limit(4).margin(egui::Margin::symmetric(12, 8)));
            r.request_focus();
            if wrong {
                ui.label(egui::RichText::new(t("剛剛的 PIN 不對")).size(13.5).color(p.danger));
            }
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            let (ok, cancel) = views::dialog_buttons(ui, t("配對"), t("取消"), false);
            (ok || enter, cancel)
        });
        if ok {
            let _ = reply.try_send(Some(self.pin_input.trim().to_string()));
        } else if cancel {
            let _ = reply.try_send(None);
        }
    }

    // ---------- Viewer ----------

    fn viewer_ui(&mut self, ctx: &egui::Context) {
        let p = pal(ctx);
        self.video_fill = false;
        let Some(v) = &self.viewer else {
            let mut out = views::StandbyOut::default();
            let starting = self.mode_starting && self.viewer_err.is_none();
            egui::CentralPanel::default().frame(egui::Frame::NONE.fill(p.bg)).show(ctx, |ui| {
                out = views::standby(
                    ui,
                    views::Standby {
                        logo: &self.logo_big,
                        name: &self.settings.device_name,
                        ips: &[],
                        phase: StandbyPhase::Idle,
                        pin: None,
                        airplay_on: false,
                        airplay: (p.faint, String::new(), None),
                        airplay_fix: false,
                        miracast_on: false,
                        miracast: (p.faint, String::new(), None),
                        fullscreen: self.fullscreen,
                        reserve_bottom: 0.0,
                        error: if starting { None } else { self.viewer_err.as_deref() },
                    },
                );
            });
            if out.retry {
                self.start_viewer();
            }
            ctx.request_repaint_after(Duration::from_millis(if starting { 50 } else { 250 }));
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
        let mut new_picture = false;
        if g.frame_seq != self.shown_seq {
            self.shown_seq = g.frame_seq;
            if let Some(f) = &g.frame {
                if f.data.len() == (f.width as usize) * (f.height as usize) * 4 {
                    let img = egui::ColorImage::from_rgba_unmultiplied([f.width as usize, f.height as usize], &f.data);
                    let size = [f.width as usize, f.height as usize];
                    // Phone rotate and camera flip change the picture size. Replace the
                    // texture in the same UI frame so the old image is not drawn stretched.
                    // Same-size frames must not call load_texture: rebuilding every frame
                    // flashes the whole cast view on some Windows OpenGL drivers.
                    match present::texture_action(self.texture.as_ref().map(|t| t.size()), size) {
                        TextureAction::Update => {
                            if let Some(t) = &mut self.texture {
                                t.set(img, egui::TextureOptions::LINEAR);
                            }
                        }
                        TextureAction::Rebuild => {
                            self.black_bars = BlackBars::default();
                            self.bars = Bars::default();
                            self.texture = Some(ctx.load_texture("video", img, egui::TextureOptions::LINEAR));
                        }
                    }
                    new_picture = true;
                }
            }
        }
        let display = g.display.unwrap_or(DisplayState::Idle);
        let casting = display == DisplayState::Casting && g.active.as_ref().map(|a| a.kind == MediaKind::Mirror).unwrap_or(false);
        // Keep the last texture while the next picture is still being decoded.
        let has_video = casting && (g.frame.is_some() || self.texture.is_some());
        if !casting {
            self.texture = None;
            self.cursor_tex = None;
            self.turns = 0;
            self.black_bars = BlackBars::default();
            self.bars = Bars::default();
        }
        // By the clock, not by new pictures: a paused video sends none.
        if let Some(f) = g.frame.as_ref().filter(|f| has_video && self.bars_checked.elapsed() >= Duration::from_millis(200) && f.data.len() == (f.width as usize) * (f.height as usize) * 4) {
            self.bars_checked = Instant::now();
            let w = f.width as usize;
            let before = self.bars;
            self.bars = self.black_bars.observe(zapcast_core::now_us() / 1000, w, f.height as usize, |x, y| {
                let i = (y * w + x) * 4;
                let [r, g, b] = [f.data[i] as u32, f.data[i + 1] as u32, f.data[i + 2] as u32];
                ((r * 77 + g * 150 + b * 29) >> 8) as u8
            });
            if self.bars != before {
                log::debug!("black bars: {:?} of {}x{}", self.bars, f.width, f.height);
            }
        }
        if g.cursor_seq != self.shown_cursor_seq {
            self.shown_cursor_seq = g.cursor_seq;
            if let Some(c) = g.cursor.as_ref().filter(|c| c.visible && c.width > 0 && c.height > 0 && c.rgba.len() == (c.width * c.height * 4) as usize) {
                if self.cursor_shape_id != c.shape_id || self.cursor_tex.is_none() {
                    let img = egui::ColorImage::from_rgba_unmultiplied([c.width as usize, c.height as usize], &c.rgba);
                    match &mut self.cursor_tex {
                        Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                        None => self.cursor_tex = Some(ctx.load_texture("cursor", img, egui::TextureOptions::LINEAR)),
                    }
                    self.cursor_shape_id = c.shape_id;
                }
            } else {
                self.cursor_tex = None;
            }
        }
        let overlay_cursor = g.cursor.clone();
        let just_started = g.overlay.as_ref().is_some_and(|(_, t)| t.elapsed() < Duration::from_secs(3));
        let stats = g.stats.clone();
        let pending = g.pending_confirm.clone();
        let pin = g.pairing_pin.clone().or_else(|| g.airplay_pin.clone()).or_else(|| g.miracast_pin.clone());
        let airplay_status = g.airplay_status.clone();
        let miracast_status = g.miracast_status.clone();
        let miracast_hosted = g.miracast_hosted;
        let meta = g.airplay_meta.clone();
        let airplay_external = g.airplay_external && g.active.as_ref().is_some_and(|a| a.protocol == zapcast_core::session::Protocol::AirPlay);
        let active_name = g.active.as_ref().map(|a| a.name.clone()).unwrap_or_default();
        let ips: Vec<String> = g.listen.iter().map(|a| a.ip().to_string()).collect();
        let web = g.web.clone();
        drop(g);

        let failed_prefix = tf("AirPlay 無法啟動：{e}", &[("e", &"")]);
        let airplay_missing = self.settings.airplay_enabled && self.viewer_uxplay.is_none();
        let airplay = if airplay_missing {
            (p.warn, t("AirPlay 要先安裝 UxPlay").to_string(), Some(t("點一下看安裝步驟").to_string()))
        } else if !self.settings.airplay_enabled || airplay_status == t("AirPlay 未啟用") {
            (p.faint, t("AirPlay 未開啟").to_string(), None)
        } else if airplay_status.starts_with(&failed_prefix) {
            (p.danger, t("AirPlay 無法啟動").to_string(), Some(format!("{airplay_status}\n{}", t("會自動再試"))))
        } else if airplay_status == t("AirPlay 等待連線") || airplay_status.is_empty() {
            (p.ok, t("AirPlay 可接收").to_string(), None)
        } else {
            (p.ok, airplay_status.clone(), None)
        };

        let miracast_failed = tf("Miracast 無法啟動：{e}", &[("e", &"")]);
        let miracast = if !self.settings.miracast_enabled || miracast_status == t("Miracast 未啟用") {
            (p.faint, t("Miracast 未開啟").to_string(), None)
        } else if miracast_status.starts_with(&miracast_failed) {
            (p.danger, t("Miracast 無法啟動").to_string(), Some(miracast_status.clone()))
        } else if miracast_status == t("Miracast 等待連線") || miracast_status.is_empty() {
            (p.ok, t("Miracast 可接收").to_string(), None)
        } else {
            (p.ok, miracast_status.clone(), None)
        };

        let mut standby_out = views::StandbyOut::default();
        let mut play_out = views::PlayingOut::default();
        self.video_fill = has_video;
        let bg = if has_video { egui::Color32::BLACK } else { p.bg };
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(bg)).show(ctx, |ui| {
            let rect = ui.max_rect();
            let resp = ui.interact(rect, ui.id().with("video"), egui::Sense::click());
            if resp.double_clicked() {
                standby_out.fullscreen = true;
            }
            if let (true, Some(tex)) = (has_video, &self.texture) {
                let size = tex.size_vec2();
                let sideways = self.turns % 2 == 1;
                let [w, h] = if sideways { [tex.size()[1], tex.size()[0]] } else { tex.size() };
                let r = letterbox(w as u32, h as u32, rect.width(), rect.height());
                // A computer's picture is never sideways, and its pointer is drawn separately.
                let can_turn = overlay_cursor.is_none();
                let bars = if sideways { Bars { x: self.bars.y, y: self.bars.x } } else { self.bars };
                let zoom = if can_turn && self.settings.hide_black_bars { bars.zoom(w as f32, h as f32, rect.width(), rect.height()) } else { 1.0 };
                let zoom = ctx.animate_value_with_time(ui.id().with("bars"), zoom, 0.25);
                let dst = egui::Rect::from_min_size(rect.min + egui::vec2(r.x, r.y), egui::vec2(r.w, r.h));
                // What this pushes off the screen is the bars.
                let dst = egui::Rect::from_center_size(dst.center(), dst.size() * zoom);
                // Turned about its centre, so it is placed at the size it has before the turn.
                let before = egui::Rect::from_center_size(dst.center(), if sideways { egui::vec2(dst.height(), dst.width()) } else { dst.size() });
                egui::Image::new((tex.id(), size)).rotate(-std::f32::consts::FRAC_PI_2 * self.turns as f32, egui::Vec2::splat(0.5)).paint_at(ui, before);
                if let (Some(cur), Some(ctex)) = (overlay_cursor.as_ref().filter(|c| c.visible), &self.cursor_tex) {
                    let cr = cursor_overlay_rect(cur.x, cur.y, cur.hotspot_x, cur.hotspot_y, cur.width, cur.height, w as u32, h as u32, &r);
                    let cdst = egui::Rect::from_min_size(rect.min + egui::vec2(cr.x, cr.y), egui::vec2(cr.w, cr.h));
                    ui.painter().image(ctex.id(), cdst, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                }
                let moved = ui.input(|i| i.pointer.time_since_last_movement() < 2.5 && i.pointer.hover_pos().is_some_and(|p| rect.contains(p)));
                let stats_text = self.settings.show_stats.then(|| {
                    let decoder = if stats.decoder_mode.is_empty() { "SW" } else { stats.decoder_mode.as_str() };
                    format!(
                        "{} {}x{}  {:.0} fps  {} kbps\n{} {:.1}%  {} {}  {} {}  {} {}",
                        stats.codec,
                        stats.width,
                        stats.height,
                        stats.fps,
                        stats.kbps,
                        t("掉包"),
                        stats.loss_pct,
                        t("延遲"),
                        stats.latency_ms.map(|v| format!("{v:.1} ms")).unwrap_or("-".into()),
                        t("音畫差"),
                        stats.drift_ms.map(|v| format!("{v:+.1} ms")).unwrap_or("-".into()),
                        t("解碼"),
                        decoder
                    )
                });
                play_out = views::playing_overlay(
                    ui,
                    rect,
                    views::Playing { from: &active_name, height: stats.height, fps: stats.fps, show_controls: moved || just_started, fullscreen: self.fullscreen, can_turn, hide_bars: can_turn.then_some(self.settings.hide_black_bars), stats: stats_text },
                );
                play_out.turn |= can_turn && fresh_key(ctx, egui::Key::R);
                play_out.toggle_bars |= can_turn && fresh_key(ctx, egui::Key::B);
            } else {
                let phase = match display {
                    DisplayState::Idle => StandbyPhase::Idle,
                    DisplayState::AudioPlaying => StandbyPhase::Audio { from: active_name.clone(), title: meta.0.clone(), artist: meta.1.clone() },
                    DisplayState::Casting if miracast_hosted => StandbyPhase::MiracastHosted(active_name.clone()),
                    DisplayState::Casting if airplay_external => StandbyPhase::AirPlayHosted(active_name.clone()),
                    DisplayState::Casting => StandbyPhase::Starting(active_name.clone()),
                };
                standby_out = views::standby(
                    ui,
                    views::Standby {
                        logo: &self.logo_big,
                        name: &self.settings.device_name,
                        ips: &ips,
                        phase,
                        pin: pin.as_deref(),
                        airplay_on: self.settings.airplay_enabled,
                        airplay: airplay.clone(),
                        airplay_fix: airplay_missing,
                        miracast_on: self.settings.miracast_enabled,
                        miracast: miracast.clone(),
                        fullscreen: self.fullscreen,
                        // Kept while a cast starts too, so the text does not jump.
                        reserve_bottom: if web.is_some() { crate::web_ui::standby_panel_height(rect) } else { 0.0 },
                        error: None,
                    },
                );
                if let (Some(w), DisplayState::Idle) = (&web, display) {
                    crate::web_ui::standby_panel(ui, rect, w);
                }
            }
        });
        if play_out.turn {
            self.turns = (self.turns + 1) % 4;
        }
        if play_out.toggle_bars {
            self.settings.hide_black_bars = !self.settings.hide_black_bars;
            self.settings.save();
        }
        if standby_out.fullscreen || play_out.fullscreen {
            self.set_fullscreen(ctx, !self.fullscreen);
        }
        if standby_out.pin_settings {
            self.show_settings = true;
            self.settings_tab = 1;
        }
        if standby_out.airplay_setup {
            self.show_setup = true;
        }
        if play_out.end {
            if let Some(v) = &self.viewer {
                v.end_active();
            }
        }
        if let Some(src) = pending {
            let (accept, decline) = views::dialog(ctx, "confirm", t("要接受投影嗎？"), |ui| {
                ui.label(egui::RichText::new(tf("「{name}」想投影到這台", &[("name", &src.name)])).size(14.5).color(p.muted));
                views::dialog_buttons(ui, t("接受"), t("拒絕"), false)
            });
            if accept || decline {
                if let Some(v) = &self.viewer {
                    v.answer_confirm(src.id, accept);
                }
            }
        }
        if fresh_key(ctx, egui::Key::Escape) && self.fullscreen {
            self.set_fullscreen(ctx, false);
        }
        if fresh_key(ctx, egui::Key::F11) {
            self.set_fullscreen(ctx, !self.fullscreen);
        }
        // Poll for the next decoded picture on a fixed pace. A new screen frame
        // must not chain an immediate redraw: that is what flashed the whole
        // Windows window while camera casts, which leave gaps, stayed steady.
        let live = casting || matches!(display, DisplayState::Casting);
        let delay = present::viewer_repaint_delay(new_picture, live);
        ctx.request_repaint_after(delay);
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        let Some(on) = present::fullscreen_command(self.fullscreen, on) else {
            return;
        };
        self.fullscreen = on;
        self.fullscreen_requested_at = Some(Instant::now());
        // winit keeps a maximized borderless window above the taskbar even in full
        // screen, which leaves a strip at the bottom undrawn. Restore it first.
        if cfg!(windows) && on {
            self.maximize_after = ctx.input(|i| i.viewport().maximized).unwrap_or(false);
            if self.maximize_after {
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
            }
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
        if !on && std::mem::take(&mut self.maximize_after) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }
    }

    /// If the OS left fullscreen on its own, put the title bar back. Do not
    /// re-send Fullscreen every frame while the viewport flag is catching up.
    fn sync_fullscreen(&mut self, ctx: &egui::Context) {
        let viewport = ctx.input(|i| i.viewport().fullscreen);
        let age = self.fullscreen_requested_at.map(|t| t.elapsed());
        if let Some(on) = present::follow_os_fullscreen(self.fullscreen, viewport, age) {
            self.fullscreen = on;
            self.fullscreen_requested_at = None;
        }
    }

    // ---------- Settings ----------

    fn settings_ui(&mut self, ctx: &egui::Context) {
        let rx = self.miracast_rx.get_or_insert_with(|| crate::runtime::spawn_detached(zapcast_miracast::probe));
        if let Ok(probe) = rx.try_recv() {
            self.miracast_probe = Some(probe);
        }
        let p = pal(ctx);
        let env = crate::settings_page::Env {
            nics: {
                let mut seen = std::collections::BTreeSet::new();
                zapcast_net::interfaces().into_iter().filter(|i| i.ip.is_ipv4() && !i.is_loopback).filter(|i| seen.insert(i.name.clone())).map(|i| (i.name.clone(), i.ip.to_string())).collect()
            },
            auto_nics: zapcast_net::selected_interfaces(&zapcast_core::nic::NicChoice::Auto).into_iter().map(|i| i.name).collect(),
            uxplay: self.uxplay_found.as_ref().map(|p| p.path.display().to_string()),
            uxplay_standalone: self.uxplay_standalone(),
            uxplay_machine_override: self.uxplay_machine_override(),
            uxplay_install: self.uxplay_install.clone(),
            last_update_check: self.settings.last_update_check,
            update_checking: self.update_snap.checking,
            miracast_probe: miracast_probe_text(self.miracast_probe.as_ref()),
            miracast_ready: self.miracast_probe.as_ref().is_some_and(|p| p.can_receive()),
        };
        let mut out = crate::settings_page::Out::default();
        let frame = egui::Frame::new().fill(p.bg).inner_margin(egui::Margin { left: 28, right: 28, top: 22, bottom: 8 });
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            out = crate::settings_page::page(ui, &mut self.settings, &mut self.settings_tab, &env);
        });
        if out.language {
            crate::i18n::set(lang_of(&self.settings));
            crate::theme::install_fonts(ctx, crate::i18n::current() == crate::i18n::Lang::ZhCn);
        }
        if out.appearance {
            crate::theme::apply(ctx, self.settings.appearance.as_deref());
        }
        if out.clear_airplay_pairing {
            let _ = std::fs::remove_file(crate::settings::config_dir().join("uxplay-register.txt"));
        }
        if out.changed || out.restart {
            self.settings.save();
            if let Some(v) = &self.viewer {
                v.update(self.settings.confirm_required, self.settings.trusted_publishers.clone());
            }
        }
        if out.autostart {
            if let Err(e) = crate::autostart::sync(self.settings.receiver_autostart) {
                log::warn!("auto-start: {e}");
                self.settings.receiver_autostart = crate::autostart::is_enabled();
                self.settings.save();
            }
        }
        self.pending_restart |= out.restart;
        if out.open_setup {
            self.close_settings();
            self.show_setup = true;
        }
        if out.quit_app {
            self.allow_exit = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if out.export_diagnostics {
            let current = self.current_encoder_name();
            let allow_probe = self.cast.is_none() && self.web_share.is_none();
            match crate::diagnostics::export_bundle(&self.settings, current.as_deref(), allow_probe) {
                Ok(path) => self.notice = Some(tf("診斷資訊已匯出到 {path}", &[("path", &path.display())])),
                Err(e) => self.notice = Some(tf("無法匯出診斷資訊：{e}", &[("e", &e)])),
            }
        }
        if out.open_log_folder {
            if let Err(e) = crate::logs::open_log_folder(&crate::settings::config_dir()) {
                self.notice = Some(tf("無法開啟記錄檔資料夾：{e}", &[("e", &e)]));
            }
        }
        if out.open_firewall {
            crate::setup_page::open_firewall_settings();
        }
        if out.update_channel {
            self.updates.set_channel(self.settings.update_channel);
        }
        if out.changed {
            self.updates.set_auto_check(self.settings.auto_check_updates);
        }
        if out.check_updates_now {
            self.updates.check_now(self.settings.update_channel);
        }
    }

    fn session_activity(&self) -> zapcast_core::update_flow::SessionActivity {
        let casting = self.cast.is_some() || self.web_share.is_some();
        let receiving = self.viewer.as_ref().is_some_and(|v| {
            let g = v.shared.lock().unwrap();
            g.pending_confirm.is_some()
                || g.pairing_pin.is_some()
                || matches!(g.display, Some(DisplayState::Casting | DisplayState::AudioPlaying))
        });
        crate::update::activity_from_flags(casting, receiving)
    }

    fn poll_updates(&mut self, ctx: &egui::Context) {
        self.update_snap = self.updates.snapshot();
        if let Some(ts) = self.update_snap.last_check_unix {
            if self.settings.last_update_check != Some(ts) {
                self.settings.last_update_check = Some(ts);
                self.settings.save();
            }
        }
        let activity = self.session_activity();
        if activity.busy() {
            self.idle_since = None;
        } else if self.idle_since.is_none() {
            self.idle_since = Some(Instant::now());
        }
        if !self.boot_marked_healthy && !self.offer_rollback {
            crate::update::mark_boot_healthy(&mut self.boot_health);
            self.boot_marked_healthy = true;
        }
        let ready = self.update_snap.downloaded_msi.is_some();
        if let Some(since) = self.idle_since {
            if crate::update::should_idle_install(
                self.settings.idle_auto_install,
                ready,
                activity,
                since.elapsed(),
            ) {
                self.begin_install(ctx);
            }
        }
        ctx.request_repaint_after(Duration::from_secs(1));
    }

    fn update_banner(&mut self, ctx: &egui::Context) {
        if self.offer_rollback {
            return;
        }
        if let Some(manifest) = &self.update_snap.available {
            let version = manifest.version.clone();
            let notes = manifest.notes_url.clone();
            if cfg!(windows) {
                if self.update_snap.downloaded_msi.is_some() {
                    let text = tf("新版 {version} 已下載", &[("version", &version)]);
                    if views::update_bar(ctx, &text, t("重新啟動並更新")) {
                        self.begin_install(ctx);
                    }
                }
            } else {
                let text = tf("有新版 {version}", &[("version", &version)]);
                if views::update_bar(ctx, &text, t("打開下載頁")) {
                    ctx.open_url(egui::OpenUrl::new_tab(&notes));
                }
            }
        }
    }

    fn rollback_dialog(&mut self, ctx: &egui::Context) {
        if !self.offer_rollback {
            return;
        }
        let p = pal(ctx);
        let can_rollback = self.rollback_msi.as_ref().is_some_and(|p| p.is_file());
        let (go, cancel) = views::dialog(ctx, "rollback", t("這一版有問題"), |ui| {
            ui.add(egui::Label::new(egui::RichText::new(t("連續兩次啟動失敗。可以用保留的上一版安裝檔退回。")).size(14.5).color(p.muted)).wrap());
            if can_rollback {
                views::dialog_buttons(ui, t("退回上一版"), t("繼續使用這一版"), false)
            } else {
                views::dialog_buttons(ui, t("知道了"), t("取消"), false)
            }
        });
        if go {
            self.offer_rollback = false;
            if can_rollback {
                if let Some(msi) = self.rollback_msi.clone() {
                    self.install_msi(ctx, &msi, env!("CARGO_PKG_VERSION"));
                }
            }
        } else if cancel {
            self.offer_rollback = false;
            crate::update::mark_boot_healthy(&mut self.boot_health);
        }
    }

    fn begin_install(&mut self, ctx: &egui::Context) {
        if !crate::update::can_install(self.session_activity()) {
            self.notice = Some(t("投影或接收進行中，結束後再更新").into());
            return;
        }
        let Some(msi) = self.update_snap.downloaded_msi.clone() else { return };
        let version = self
            .update_snap
            .available
            .as_ref()
            .map(|m| m.version.clone())
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
        self.install_msi(ctx, &msi, &version);
    }

    fn install_msi(&mut self, ctx: &egui::Context, msi: &std::path::Path, version: &str) {
        if !crate::update::can_install(self.session_activity()) {
            self.notice = Some(t("投影或接收進行中，結束後再更新").into());
            return;
        }
        crate::update::record_pending_install(version);
        match crate::update::start_windows_install(msi) {
            Ok(()) => {
                self.allow_exit = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.notice = Some(tf("無法開始安裝：{e}", &[("e", &e)])),
        }
    }

    /// Encoder already open for a cast or browser share, if any. Diagnostics must
    /// not open a second hardware encoder while one of those is running.
    fn current_encoder_name(&self) -> Option<String> {
        if let Some(c) = &self.cast {
            let name = c.shared.lock().unwrap().stats.encoder.clone();
            if !name.is_empty() {
                return Some(name);
            }
        }
        if let Some(w) = &self.web_share {
            let name = w.status.lock().unwrap().encoder.clone();
            if !name.is_empty() {
                return Some(name);
            }
        }
        None
    }

    // ---------- First-run checklist ----------

    fn setup_ui(&mut self, ctx: &egui::Context) {
        let p = pal(ctx);
        let (uxplay_standalone, uxplay_machine_override) = (self.uxplay_standalone(), self.uxplay_machine_override());
        let env = crate::setup_page::Env {
            uxplay: self.uxplay_found.as_ref().map(|p| p.path.display().to_string()),
            uxplay_standalone,
            uxplay_machine_override,
            airplay_enabled: self.settings.airplay_enabled,
            uxplay_install: &self.uxplay_install,
            screen_access: self.screen_access,
            welcome: (!self.settings.setup_seen).then_some((&mut self.setup_role, &mut self.settings.device_name)),
        };
        let mut out = crate::setup_page::Out::default();
        let frame = egui::Frame::new().fill(p.bg).inner_margin(egui::Margin { left: 28, right: 28, top: 22, bottom: 20 });
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            out = crate::setup_page::page(ui, env);
        });
        if out.open_screen_settings {
            crate::setup_page::open_screen_settings();
        }
        if out.airplay_off {
            self.settings.airplay_enabled = false;
            self.settings.save();
            if self.settings.mode == Mode::Viewer {
                self.start_viewer();
            }
        }
        if out.open_firewall {
            crate::setup_page::open_firewall_settings();
        }
        if out.done {
            let first = !std::mem::replace(&mut self.settings.setup_seen, true);
            self.show_setup = false;
            self.settings.tidy();
            if first && self.settings.mode != self.setup_role {
                self.settings.mode = self.setup_role;
                self.enter_mode();
            } else if first {
                self.pending_restart = true;
            }
            self.settings.save();
        }
    }

    fn close_settings(&mut self) {
        self.show_settings = false;
        self.miracast_rx = None;
        self.settings.tidy();
        self.settings.save();
        if self.pending_restart {
            self.sync_uxplay_windows_arguments();
            if self.settings.mode == Mode::Viewer && self.session_activity().busy() {
                self.notice = Some(apply_later().to_string());
            }
        }
    }

    /// Restart the receiver for a changed setting, but never under a running cast.
    fn apply_pending_restart(&mut self) {
        if self.pending_restart && !self.show_settings && self.settings.mode == Mode::Viewer && !self.session_activity().busy() {
            if self.notice.as_deref() == Some(apply_later()) {
                self.notice = None;
            }
            self.start_viewer();
        }
    }

    fn title_status(&self, ctx: &egui::Context) -> Option<(egui::Color32, String)> {
        let p = pal(ctx);
        if self.show_settings || self.setup_visible() {
            return None;
        }
        match self.settings.mode {
            Mode::Publisher => match self.cast_phase() {
                Some(CastPhase::Casting) => {
                    let name = self.cast.as_ref().map(|c| c.viewer_name.clone()).unwrap_or_default();
                    let time = self.cast_started.map(|s| views::clock(s.elapsed())).unwrap_or_default();
                    Some((p.ok, format!("{} · {} · {}", t("投影中"), name, time)))
                }
                Some(CastPhase::WaitingPin) => Some((p.warn, t("等你輸入 PIN").to_string())),
                Some(CastPhase::WaitingAccept) => Some((p.warn, t("等對方接受…").to_string())),
                Some(CastPhase::Connecting(_)) => Some((p.warn, t("連線中…").to_string())),
                None => Some((p.faint, tf("這台：{name}", &[("name", &self.settings.device_name)]))),
            },
            Mode::Viewer => {
                if self.viewer.is_none() && self.mode_starting {
                    return Some((p.warn, t("正在啟動接收…").to_string()));
                }
                let Some(v) = &self.viewer else { return Some((p.danger, t("接收端沒有啟動").to_string())) };
                let g = v.shared.lock().unwrap();
                let name = g.active.as_ref().map(|a| a.name.clone()).unwrap_or_default();
                Some(match g.display.unwrap_or(DisplayState::Idle) {
                    DisplayState::Idle => (p.ok, t("等待投影").to_string()),
                    DisplayState::AudioPlaying => (p.ok, tf("{name} 正在播放", &[("name", &name)])),
                    DisplayState::Casting => (p.ok, tf("{name} 投影中", &[("name", &name)])),
                })
            }
        }
    }
}

impl ZapApp {
    fn capture_geom(&self, ctx: &egui::Context) -> Option<WindowGeom> {
        ctx.input(|i| {
            let v = i.viewport();
            if v.minimized == Some(true) || v.fullscreen == Some(true) || v.maximized == Some(true) {
                return None;
            }
            let outer = v.outer_rect?;
            let inner = v.inner_rect?;
            Some(WindowGeom::new(outer.min.x, outer.min.y, inner.width(), inner.height()))
        })
    }

    fn persist_geom(&mut self, ctx: &egui::Context, force: bool) {
        if !self.geom_applied && !force {
            return;
        }
        let Some(g) = self.capture_geom(ctx) else { return };
        if self.settings.window == Some(g) {
            return;
        }
        self.settings.window = Some(g);
        if force || self.last_geom_save.elapsed() > Duration::from_millis(400) {
            self.settings.save();
            self.last_geom_save = Instant::now();
        }
    }

    fn apply_startup_window(&mut self, ctx: &egui::Context) {
        if self.geom_applied {
            return;
        }
        self.geom_applied = true;
        // Only trust a real monitor list; a guessed 0,0 primary would yank a window
        // that actually lives on a secondary display.
        let physical = monitors::list_physical();
        if !physical.is_empty() {
            let ppp = ctx.input(|i| i.viewport().native_pixels_per_point).unwrap_or(1.0) * ctx.zoom_factor();
            let monitors = monitors::to_points(&physical, ppp);
            let recovered = recover(self.settings.window, &monitors);
            let current = self.capture_geom(ctx);
            if current != Some(recovered) {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(recovered.w, recovered.h)));
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(recovered.x, recovered.y)));
            }
            self.settings.window = Some(recovered);
        }
        if self.start_minimized && self.settings.setup_seen {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        } else if self.start_minimized {
            // First-run checklist must stay on screen.
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }
    }

    fn handle_close(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        if self.allow_exit {
            self.persist_geom(ctx, true);
            return;
        }
        if self.settings.keep_receiver_resident && self.settings.mode == Mode::Viewer && self.settings.setup_seen {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            if !self.settings.resident_close_hint_seen {
                self.notice = Some(t("關閉視窗後 ZapCast 仍在接收。要結束請到設定 → 接收。").into());
                self.settings.resident_close_hint_seen = true;
                self.settings.save();
            }
        } else {
            self.persist_geom(ctx, true);
        }
    }
}

impl Drop for ZapApp {
    fn drop(&mut self) {
        // Window close must not wait on the UI thread for uxplay-windows or mDNS shutdown.
        self.retire_engines();
        // CastSession Drop restores the virtual display on a worker. If the process
        // is exiting, also kick crash recovery so a leftover marker is not kept.
        let marker = crate::extend::marker_path();
        let _ = std::thread::Builder::new().name("vdd-recover".into()).spawn(move || {
            zapcast_media::vdd::recover_leftover(&marker);
        });
    }
}

impl eframe::App for ZapApp {
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        // eframe's default clear is translucent dark grey. On Windows that can
        // flash through an OpenGL window between frames. Use an opaque fill.
        if self.video_fill {
            egui::Color32::BLACK.to_normalized_gamma_f32()
        } else if visuals.dark_mode {
            theme::DARK.bg.to_normalized_gamma_f32()
        } else {
            theme::LIGHT.bg.to_normalized_gamma_f32()
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let _watch = crate::logs::FrameWatch::begin();
        self.apply_startup_window(ctx);
        self.handle_close(ctx);
        self.persist_geom(ctx, false);
        self.sync_fullscreen(ctx);
        if !self.fullscreen {
            // On the welcome page the switch follows the cards, and nothing starts yet.
            let welcome = !self.settings.setup_seen;
            let mode = if welcome { self.setup_role } else { self.settings.mode };
            let bar = views::TitleBar {
                logo: &self.logo,
                mode: (!self.show_settings && !self.show_setup).then_some(if mode == Mode::Publisher { 0 } else { 1 }),
                status: self.title_status(ctx),
                settings_open: self.show_settings,
                chrome: self.chrome,
            };
            let out = views::title_bar(ctx, bar);
            if out.toggle_settings {
                if self.show_settings {
                    self.close_settings();
                } else {
                    self.show_settings = true;
                }
            }
            if let Some(i) = out.mode {
                let mode = if i == 0 { Mode::Publisher } else { Mode::Viewer };
                if self.show_settings {
                    self.close_settings();
                }
                self.show_setup = false;
                if welcome {
                    self.setup_role = mode;
                } else if mode != self.settings.mode {
                    self.settings.mode = mode;
                    self.settings.save();
                    self.enter_mode();
                }
            }
            if self.chrome == Chrome::Custom {
                views::resize_edges(ctx);
            }
        }
        if let Some(n) = self.notice.clone() {
            if views::notice_bar(ctx, &n) {
                self.notice = None;
            }
        }
        self.poll_runtime();
        self.poll_prerequisites();
        self.apply_pending_restart();
        self.poll_updates(ctx);
        self.update_banner(ctx);
        self.rollback_dialog(ctx);
        if self.mode_starting {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if self.show_settings && !self.fullscreen {
            self.video_fill = false;
            self.settings_ui(ctx);
            return;
        }
        if self.setup_visible() && !self.fullscreen {
            self.video_fill = false;
            self.setup_ui(ctx);
            return;
        }
        match self.settings.mode {
            Mode::Publisher => {
                self.video_fill = false;
                self.publisher_ui(ctx);
                ctx.request_repaint_after(Duration::from_millis(500));
            }
            Mode::Viewer => self.viewer_ui(ctx),
        }
    }
}

fn miracast_probe_text(probe: Option<&zapcast_miracast::Probe>) -> &'static str {
    match probe {
        None => t("正在檢查…"),
        Some(p) if p.can_receive() => t("這台電腦可以接收 Miracast"),
        Some(_) => t("這台電腦目前無法接收 Miracast"),
    }
}
