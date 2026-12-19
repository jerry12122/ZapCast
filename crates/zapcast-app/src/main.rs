#![cfg_attr(windows, windows_subsystem = "windows")]
use zapcast_app::settings::{config_dir, Settings};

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
    let mut builder = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if let Ok(f) = std::fs::File::create(dir.join("zapcast.log")) {
        builder.target(env_logger::Target::Pipe(Box::new(f)));
    }
    builder.init();
    log::info!("ZapCast {} starting", env!("CARGO_PKG_VERSION"));
    let mut settings = Settings::load();
    if settings.device_id.is_empty() {
        settings = Settings { device_id: Settings::default().device_id, ..settings };
    }
    settings.save();
    let options = eframe::NativeOptions {
        viewport: viewport(),
        vsync: !settings.allow_tearing,
        ..Default::default()
    };
    eframe::run_native("ZapCast", options, Box::new(move |cc| Ok(Box::new(zapcast_app::ui::ZapApp::new(cc, settings)))))
}

/// Window setup: our own title bar on Windows, macOS keeps its traffic lights
/// over our bar, Linux keeps the system frame.
fn viewport() -> eframe::egui::ViewportBuilder {
    let vp = eframe::egui::ViewportBuilder::default()
        .with_title("ZapCast")
        .with_inner_size([960.0, 600.0])
        .with_min_inner_size([760.0, 520.0])
        .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/zapcast-256.png")).unwrap_or_default());
    if cfg!(target_os = "windows") {
        vp.with_decorations(false)
    } else if cfg!(target_os = "macos") {
        vp.with_fullsize_content_view(true).with_title_shown(false).with_titlebar_shown(false)
    } else {
        vp
    }
}
