//! Shoal — a lightweight hi-fi audio player (Rust + eframe/egui).

#[macro_use]
extern crate shoal;
use shoal::{i18n, media_io, playlists, updates, version};
mod app;
mod art;
mod audio;
mod catalog;
mod diagnostics;
mod grouping;
mod model;
mod settings;
mod storage;
mod theme;
mod views;
mod widgets;

use std::path::PathBuf;

use app::ShoalApp;

const APP_ID: &str = "app.shoal.player";

/// First environment variable from `names` that is set, in priority order.
pub(crate) fn env_first(names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| std::env::var(name).ok())
}

fn print_help() {
    use i18n::raw;
    println!("{}", version::display());
    println!(
        "{}\n\n{}\n  {}\n  {}\n  {}\n  {}\n  {}\n  {}\n\n{}",
        raw("app.window_title"),
        raw("cli.usage_title"),
        raw("cli.usage_open"),
        raw("cli.usage_screenshot"),
        raw("cli.usage_audio_diag"),
        raw("cli.usage_diagnostics"),
        raw("cli.usage_encoding"),
        raw("cli.usage_export_diag"),
        raw("cli.hotkeys")
    );
}

#[derive(Default)]
struct CliArgs {
    screenshot: Option<PathBuf>,
    help: bool,
    audio_diag: bool,
    diagnostics: bool,
    encoding_repair: bool,
    /// `Some(None)` = default destination, `Some(Some(dir))` = explicit directory.
    export_diag: Option<Option<PathBuf>>,
}

fn parse_args() -> Result<CliArgs, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut parsed = CliArgs::default();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--help" || arg == "-h" {
            parsed.help = true;
        } else if arg == "--audio-diag" {
            parsed.audio_diag = true;
        } else if arg == "--diagnostics" {
            parsed.diagnostics = true;
        } else if arg == "--encoding-repair" {
            parsed.encoding_repair = true;
        } else if arg == "--screenshot" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err(crate::i18n::t("cli.screenshot_path_required").to_owned());
            };
            parsed.screenshot = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--screenshot=") {
            if value.is_empty() {
                return Err(crate::i18n::t("cli.screenshot_path_required").to_owned());
            }
            parsed.screenshot = Some(PathBuf::from(value));
        } else if arg == "--export-diagnostics" {
            let next = args.get(index + 1).filter(|value| !value.starts_with('-'));
            if let Some(dir) = next {
                parsed.export_diag = Some(Some(PathBuf::from(dir)));
                index += 1;
            } else {
                parsed.export_diag = Some(None);
            }
        } else if let Some(value) = arg.strip_prefix("--export-diagnostics=") {
            parsed.export_diag = Some((!value.is_empty()).then(|| PathBuf::from(value)));
        } else {
            // Unknown flags are ignored so desktop launchers can pass extras.
        }
        index += 1;
    }
    Ok(parsed)
}

fn load_app_icon() -> Option<eframe::egui::IconData> {
    let bytes = include_bytes!("../assets/icons/shoal-256.png");
    let rgba = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    Some(eframe::egui::IconData {
        rgba: rgba.into_raw(),
        width,
        height,
    })
}

fn main() -> eframe::Result {
    if matches!(
        std::env::args_os()
            .nth(1)
            .as_deref()
            .and_then(|arg| arg.to_str()),
        Some("--version" | "-V")
    ) {
        println!("{}", version::display());
        return Ok(());
    }
    // Private installer entry point. Never start the GUI on this path.
    #[cfg(windows)]
    if std::env::args_os()
        .skip(1)
        .eq([std::ffi::OsString::from("--setup-asio4all")])
    {
        std::process::exit(audio::asio::setup_driver());
    }
    if let Ok(code) = std::env::var("SHOAL_LANG") {
        i18n::set(&code)
    }
    let args = match parse_args() {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("{}", i18n::raw("cli.error").replace("{message}", &msg));
            std::process::exit(2);
        }
    };
    if args.help {
        print_help();
        return Ok(());
    }
    if args.audio_diag {
        print!("{}", audio::diagnostics_report());
        return Ok(());
    }
    if let Some(destination) = args.export_diag {
        match diagnostics::export_diagnostics_to(&storage::data_dir(), destination.as_deref(), true)
        {
            Ok(path) => println!("{}", path.display()),
            Err(err) => {
                eprintln!("{}", i18n::format("cli.export_failed", &[("error", err)]));
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if args.diagnostics {
        diagnostics::set_open_on_start(true);
    }
    if args.encoding_repair {
        app::encoding_window::set_open_on_start(true);
    }
    diagnostics::init();
    diagnostics::log_info(
        "app",
        format!(
            "starting {} on {}/{}",
            version::display(),
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    );
    let screenshot = args.screenshot;

    let screenshot_mode = screenshot.is_some();
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title(i18n::raw("app.window_title"))
        .with_app_id(APP_ID)
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([1180.0, 760.0])
        .with_resizable(true);
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(icon);
    }

    if screenshot_mode {
        // Never steal focus from what the person is doing while a check captures a snapshot.
        viewport = viewport.with_active(false);
        #[cfg(target_os = "windows")]
        {
            viewport = viewport.with_window_level(eframe::egui::WindowLevel::AlwaysOnBottom);
        }
    }

    #[allow(unused_mut)]
    let mut native_options = eframe::NativeOptions {
        viewport,
        centered: true,
        persist_window: false,
        ..Default::default()
    };

    #[cfg(target_os = "macos")]
    if screenshot_mode {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        native_options.event_loop_builder = Some(Box::new(|builder| {
            builder.with_activate_ignoring_other_apps(false);
        }));
    }

    let screenshot_for_app = screenshot.clone();
    eframe::run_native(
        i18n::raw("app.window_title"),
        native_options,
        Box::new(move |cc| Ok(Box::new(ShoalApp::new(cc, screenshot_for_app.clone())))),
    )
}
