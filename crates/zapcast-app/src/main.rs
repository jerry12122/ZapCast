#![cfg_attr(windows, windows_subsystem = "windows")]
use zapcast_app::instance::{AcquireError, InstanceGuard};
use zapcast_app::monitors;
use zapcast_app::settings::{config_dir, Settings};
use zapcast_app::window_geom::{recover, MIN_H, MIN_W};

fn main() -> eframe::Result {
    // The macOS/Linux launcher runs this first: getting here at all proves the FFmpeg
    // libraries loaded, so it can explain a missing FFmpeg instead of failing silently.
    if std::env::args().any(|a| a == "--version") {
        println!("ZapCast {}", env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
    }
    // Packaging smoke test: starting at all proves every DLL the exe imports is present.
    if std::env::args().any(|a| a == "--check") {
        match zapcast_media::self_check() {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2)
            }
        }
    }
    let dir = config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let mut settings = Settings::load();
    zapcast_app::i18n::set(settings.language.as_deref().and_then(zapcast_app::i18n::Lang::from_code).unwrap_or_else(zapcast_app::i18n::Lang::system));
    // Take the lock before opening the log, so a second copy cannot truncate the first copy's log.
    let _instance = match InstanceGuard::acquire(&dir) {
        Ok(g) => Some(g),
        Err(AcquireError::AlreadyRunning) => {
            zapcast_app::instance::notify_already_running();
            std::process::exit(0);
        }
        Err(AcquireError::Io(e)) => {
            eprintln!("ZapCast single-instance lock failed: {e}");
            None
        }
    };
    let mut builder = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if let Ok(f) = zapcast_app::logs::rotate_and_open(&dir) {
        builder.target(env_logger::Target::Pipe(Box::new(f)));
    }
    builder.init();
    log::info!("ZapCast {} starting", env!("CARGO_PKG_VERSION"));
    let (boot_health, boot_decision) = zapcast_app::update::begin_boot();
    // After an auto-update, --check must pass or this start counts as a failure.
    if boot_health.pending_verify {
        if let Err(e) = zapcast_media::self_check() {
            log::error!("post-update self-check failed: {e}");
            std::process::exit(2);
        }
    }
    if settings.device_id.is_empty() {
        settings = Settings { device_id: Settings::default().device_id, ..settings };
    }
    settings.save();
    if let Err(e) = zapcast_app::autostart::sync(settings.receiver_autostart) {
        log::warn!("auto-start: {e}");
    }
    let physical = monitors::list_physical();
    let monitors = monitors::to_points(&physical, monitors::startup_scale());
    let geom = recover(settings.window, &monitors);
    let start_minimized = settings.start_receiver_minimized();
    let options = eframe::NativeOptions {
        viewport: viewport(geom, start_minimized),
        vsync: !settings.allow_tearing,
        persist_window: false,
        centered: settings.window.is_none(),
        multisampling: 0,
        hardware_acceleration: eframe::HardwareAcceleration::Preferred,
        ..Default::default()
    };
    eframe::run_native("ZapCast", options, Box::new(move |cc| Ok(Box::new(zapcast_app::ui::ZapApp::new(cc, settings, boot_health, boot_decision)))))
}

/// Window setup: our own title bar on Windows, macOS keeps its traffic lights
/// over our bar, Linux keeps the system frame.
fn viewport(geom: zapcast_app::window_geom::WindowGeom, start_minimized: bool) -> eframe::egui::ViewportBuilder {
    let mut vp = eframe::egui::ViewportBuilder::default()
        .with_title("ZapCast")
        .with_inner_size([geom.w, geom.h])
        .with_min_inner_size([MIN_W, MIN_H])
        .with_position([geom.x, geom.y])
        .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/zapcast-256.png")).unwrap_or_default())
        .with_transparent(false);
    if start_minimized {
        // eframe 0.33 has no with_minimized; hide until the first frame sends Minimized(true).
        vp = vp.with_visible(false);
    }
    if cfg!(target_os = "windows") {
        vp.with_decorations(false)
    } else if cfg!(target_os = "macos") {
        vp.with_fullsize_content_view(true).with_title_shown(false).with_titlebar_shown(false)
    } else {
        vp
    }
}
