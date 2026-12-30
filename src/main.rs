//! Shoal — a lightweight hi-fi audio player (Rust + eframe/egui).

mod app;
mod art;
mod audio;
mod model;
mod settings;
mod storage;
mod theme;
mod views;
mod widgets;

use std::path::PathBuf;

use app::ShoalApp;

const APP_TITLE: &str = "Shoal — Hi-Fi Player";
const APP_ID: &str = "app.shoal.player";

/// First environment variable from `names` that is set, in priority order.
pub(crate) fn env_first(names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| std::env::var(name).ok())
}

fn print_help() {
    println!(
        "{APP_TITLE}\n\n\
         Использование:\n  \
         shoal                        открыть плеер\n  \
         shoal --screenshot FILE      нарисовать окно, сохранить снимок в PNG и выйти\n  \
         shoal --audio-diag           показать аудиоустройства, форматы и поддержку DoP\n\n\
         Горячие клавиши: Пробел — пауза, ←/→ — ±5 секунд, M — звук, F — избранное, Ctrl+O — добавить музыку."
    );
}

fn parse_args() -> Result<(Option<PathBuf>, bool, bool), String> {
    let mut args = std::env::args().skip(1);
    let mut screenshot: Option<PathBuf> = None;
    let mut help = false;
    let mut audio_diag = false;
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            help = true;
        } else if arg == "--audio-diag" {
            audio_diag = true;
        } else if arg == "--screenshot" {
            let Some(value) = args.next() else {
                return Err("для --screenshot нужен путь к файлу PNG".to_owned());
            };
            screenshot = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--screenshot=") {
            if value.is_empty() {
                return Err("для --screenshot нужен путь к файлу PNG".to_owned());
            }
            screenshot = Some(PathBuf::from(value));
        } else {
            // Unknown flags are ignored so desktop launchers can pass extras.
        }
    }
    Ok((screenshot, help, audio_diag))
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
    let (screenshot, help, audio_diag) = match parse_args() {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("Ошибка: {msg}");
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

    let screenshot_mode = screenshot.is_some();
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title(APP_TITLE)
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
        APP_TITLE,
        native_options,
        Box::new(move |cc| Ok(Box::new(ShoalApp::new(cc, screenshot_for_app.clone())))),
    )
}
