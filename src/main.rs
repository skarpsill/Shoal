//! Shoal — a lightweight hi-fi audio player (Rust + eframe/egui).

#[macro_use]
mod i18n;
mod app;
mod art;
mod audio;
mod media_io;
mod model;
mod playlists;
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
    println!(
        "{}\n\n{}\n  {}\n  {}\n  {}\n  {}\n\n{}",
        raw("app.window_title"),
        raw("cli.usage_title"),
        raw("cli.usage_open"),
        raw("cli.usage_screenshot"),
        raw("cli.usage_audio_diag"),
        raw("cli.usage_encoding"),
        raw("cli.hotkeys")
    );
}

fn parse_args() -> Result<(Option<PathBuf>, bool, bool, bool), String> {
    let mut args = std::env::args().skip(1);
    let mut screenshot: Option<PathBuf> = None;
    let mut help = false;
    let mut audio_diag = false;
    let mut encoding_repair = false;
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            help = true;
        } else if arg == "--audio-diag" {
            audio_diag = true;
        } else if arg == "--encoding-repair" {
            encoding_repair = true;
        } else if arg == "--screenshot" {
            let Some(value) = args.next() else {
                return Err(crate::i18n::t("cli.screenshot_path_required").to_owned());
            };
            screenshot = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--screenshot=") {
            if value.is_empty() {
                return Err(crate::i18n::t("cli.screenshot_path_required").to_owned());
            }
            screenshot = Some(PathBuf::from(value));
        } else {
            // Unknown flags are ignored so desktop launchers can pass extras.
        }
    }
    Ok((screenshot, help, audio_diag, encoding_repair))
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
    let (screenshot, help, audio_diag, encoding_repair) = match parse_args() {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("{}", i18n::raw("cli.error").replace("{message}", &msg));
            std::process::exit(2);
        }
    };
    if help {
        print_help();
        return Ok(());
    }
    if audio_diag {
        print!("{}", audio::diagnostics_report());
        return Ok(());
    }
    if encoding_repair {
        app::encoding_window::set_open_on_start(true);
    }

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
