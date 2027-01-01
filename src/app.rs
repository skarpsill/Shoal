//! Application state, window chrome (sidebar, header, transport, queue, modals)
//! and playback orchestration. Page bodies live in `views/`.
mod asio_manager;
#[cfg(test)]
mod bench_tests;
mod chrome;
mod covers;
mod disk_wait;
pub(crate) mod encoding_window;
mod import;
mod input;
mod overlays;
mod playback;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::CreationContext;
use egui::{
    Align, Align2, CentralPanel, Color32, Context, CursorIcon, Frame, Id, Key, Layout, Margin,
    Modifiers, Panel, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
    UiBuilder, Vec2, ViewportCommand,
};

use crate::art::{paint_cover, paint_icon, paint_logo, Icon};
use crate::audio::{
    analyze_track, leveling_gain_db, list_output_devices, AudioEngine, AudioInterfaceReport,
    AudioSettings, DsdMode, DsdPcmRatio, InterfaceScanReport, LoudnessResult, OutputDevice,
};
use crate::model::{
    expand_tilde, Library, LibraryStats, ScanProgress, ScanReport, SmartPlaylist, Track,
};
use crate::settings::{self, AppSettings};
use crate::storage;
use crate::theme::*;
use crate::widgets::*;
use covers::CoverCache;

pub(crate) const SIDEBAR_W: f32 = 244.0;
pub(crate) const TOP_H: f32 = 74.0;
pub(crate) const BOTTOM_H: f32 = 112.0;
pub(crate) const QUEUE_W: f32 = 338.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum View {
    NowPlaying,
    Library,
    Albums,
    Artists,
    Tracks,
    Folders,
    Playlists,
    Favorites,
    Settings,
    Audio,
}

impl View {
    pub(crate) fn title(&self) -> &'static str {
        match self {
            View::NowPlaying => crate::i18n::t("view.now_playing.title"),
            View::Library => crate::i18n::t("view.library.title"),
            View::Albums => crate::i18n::t("view.albums.title"),
            View::Artists => crate::i18n::t("view.artists.title"),
            View::Tracks => crate::i18n::t("view.tracks.title"),
            View::Folders => crate::i18n::t("view.folders.title"),
            View::Playlists => crate::i18n::t("view.playlists.title"),
            View::Favorites => crate::i18n::t("view.favorites.title"),
            View::Settings => crate::i18n::t("view.settings.title"),
            View::Audio => crate::i18n::t("view.audio.title"),
        }
    }
    pub(crate) fn subtitle(&self) -> &'static str {
        match self {
            View::NowPlaying => crate::i18n::t("view.now_playing.subtitle"),
            View::Library => crate::i18n::t("view.library.subtitle"),
            View::Albums => crate::i18n::t("view.albums.subtitle"),
            View::Artists => crate::i18n::t("view.artists.subtitle"),
            View::Tracks => crate::i18n::t("view.tracks.subtitle"),
            View::Folders => crate::i18n::t("view.folders.subtitle"),
            View::Playlists => crate::i18n::t("view.playlists.subtitle"),
            View::Favorites => crate::i18n::t("view.favorites.subtitle"),
            View::Settings => crate::i18n::t("view.settings.subtitle"),
            View::Audio => crate::i18n::t("view.audio.subtitle"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RepeatMode {
    Off,
    All,
    One,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrackFilter {
    All,
    Hires,
    Lossless,
    Favorites,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastKind {
    Info,
    Success,
    Warn,
    Error,
}

pub(crate) struct Toast {
    pub text: String,
    pub kind: ToastKind,
    pub at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioTab {
    Output,
    Equalizer,
    Volume,
    Processing,
    Room,
    Mp3Experimental,
}

impl AudioTab {
    pub(crate) const ALL: [Self; 6] = [
        Self::Output,
        Self::Equalizer,
        Self::Volume,
        Self::Processing,
        Self::Room,
        Self::Mp3Experimental,
    ];
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Output => crate::i18n::t("audio.tab.output"),
            Self::Equalizer => crate::i18n::t("audio.tab.equalizer"),
            Self::Volume => crate::i18n::t("audio.tab.volume"),
            Self::Processing => crate::i18n::t("audio.tab.processing"),
            Self::Room => crate::i18n::t("audio.tab.room"),
            Self::Mp3Experimental => crate::i18n::t("audio.tab.mp3"),
        }
    }
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Output => "output",
            Self::Equalizer => "equalizer",
            Self::Volume => "volume",
            Self::Processing => "processing",
            Self::Room => "room",
            Self::Mp3Experimental => "mp3_experimental",
        }
    }
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "output" => Some(Self::Output),
            "equalizer" | "eq" => Some(Self::Equalizer),
            "volume" => Some(Self::Volume),
            "processing" | "effects" => Some(Self::Processing),
            "room" => Some(Self::Room),
            "mp3" | "mp3_experimental" | "experimental" => Some(Self::Mp3Experimental),
            _ => None,
        }
    }
}

enum AnalysisMsg {
    Progress {
        done: usize,
        total: usize,
    },
    Track {
        id: u64,
        result: Result<LoudnessResult, String>,
    },
    Done,
}

fn db_to_slider(db: f32) -> f32 {
    ((crate::audio::VolumeSettings::clamp_db(db) + 60.0) / 60.0).clamp(0.0, 1.0)
}

fn slider_to_db(v: f32) -> f32 {
    (v.clamp(0.0, 1.0) * 60.0 - 60.0).clamp(-60.0, 0.0)
}

#[derive(Clone, Debug)]
pub(crate) struct SignalView {
    pub device_name: String,
    pub out_rate: u32,
    pub channels: u16,
    pub format_label: String,
    pub source_rate: u32,
    pub resampled: bool,
    pub bit_perfect: bool,
    pub eq_active: bool,
    pub fallback: bool,
    pub dop_active: bool,
    pub native_dsd_active: bool,
    pub mp3_enhance_active: bool,
}

pub struct ShoalApp {
    // Library & state
    pub(crate) library: Library,
    pub(crate) view: View,
    pub(crate) current_id: Option<u64>,
    pub(crate) queue: Vec<u64>,
    pub(crate) queue_pos: usize,
    pub(crate) is_playing: bool,
    pub(crate) position: f64,
    pub(crate) shuffle: bool,
    pub(crate) repeat: RepeatMode,
    pub(crate) audio: AudioSettings,
    pub(crate) audio_tab: AudioTab,
    pub(crate) peak_l: f32,
    pub(crate) peak_r: f32,
    pub(crate) clip_latched: bool,
    md5_warn_id: Option<u64>,
    pub(crate) eq_preset_name: String,
    pub(crate) analysis_running: bool,
    pub(crate) analysis_done: usize,
    pub(crate) analysis_total: usize,
    analysis_rx: Option<Receiver<AnalysisMsg>>,
    pub(crate) show_quality: bool,
    pub(crate) button_tips: bool,
    settings_dirty: bool,
    last_settings_save: Instant,
    pub(crate) asio_state: crate::audio::asio::Host,
    pub(crate) asio_confirm: bool,
    asio_rx: Option<Receiver<crate::audio::asio::Outcome>>,
    pub(crate) output_devices: Vec<OutputDevice>,
    pub(crate) selected_device: usize,
    pub(crate) engine: Option<AudioEngine>,
    pub(crate) engine_error: Option<String>,
    pub(crate) using_fallback: bool,
    sim_last_tick: Instant,
    pub(crate) scrubbing: bool,
    pub(crate) search: String,
    pub(crate) track_filter: TrackFilter,
    pub(crate) selected_playlist: Option<usize>,
    pub(crate) selected_smart: Option<SmartPlaylist>,
    pub(crate) selected_folder: Option<PathBuf>,
    cover_cache: CoverCache,
    /// Folder-tree nodes currently expanded in the "Folders" view.
    pub(crate) expanded_folders: HashSet<PathBuf>,
    last_session_save: Instant,
    rng_state: u64,
    prepared_next: Option<playback::PreparedNext>,
    engine_prepared_next: Option<u64>,
    gapless_engine_armed_for: Option<u64>,
    gapless_prepare_failed_for: Option<u64>,

    // Add-music modal
    pub(crate) add_modal_open: bool,
    pub(crate) add_path: String,
    pub(crate) add_error: Option<String>,
    pub(crate) scanning: bool,
    scan_rx: Option<Receiver<ScanReport>>,
    scan_cancel: Arc<AtomicBool>,
    scan_progress: Arc<ScanProgress>,
    disk_wait: disk_wait::DiskWait,
    scan_started: Instant,
    pub(crate) scan_label: String,
    pub(crate) interface_reports: Vec<AudioInterfaceReport>,
    pub(crate) interface_scanning: bool,
    interface_scan_rx: Option<Receiver<InterfaceScanReport>>,
    pub(crate) interface_scan_error: Option<String>,
    pub(crate) interface_scan_at: Option<Instant>,
    pub(crate) toast: Option<Toast>,

    // Metadata encoding repair window (own overlay, opened by --encoding-repair for now)
    pub(crate) encoding_window: encoding_window::EncodingWindowState,

    // Screenshot mode
    pub(crate) screenshot_mode: bool,
    screenshot_path: Option<PathBuf>,
    frame_count: u32,
    screenshot_requested: bool,
    screenshot_done: Arc<AtomicBool>,
}

impl ShoalApp {
    pub fn new(cc: &CreationContext<'_>, screenshot_path: Option<PathBuf>) -> Self {
        setup(&cc.egui_ctx);
        let prefs = if screenshot_path.is_some() {
            AppSettings::default()
        } else {
            settings::load_settings()
        };
        if screenshot_path.is_none() && std::env::var_os("SHOAL_LANG").is_none() {
            crate::i18n::set(&prefs.language);
        }
        cc.egui_ctx.send_viewport_cmd(ViewportCommand::Title(
            crate::i18n::raw("app.window_title").into(),
        ));
        set_tooltips_enabled(prefs.button_tips && screenshot_path.is_none());

        let screenshot_mode = screenshot_path.is_some();
        let demo_requested = crate::env_first(&["SHOAL_DEMO", "PLAYCRAFT_DEMO"])
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let library = if demo_requested {
            Library::new_demo()
        } else {
            // First launch: creates an empty <Documents>/Shoal/library.json.
            let mut loaded = storage::load_or_create_library();
            let had_demo = loaded.tracks.iter().any(|t| t.is_demo);
            if had_demo {
                // Legacy snapshots created while the app still launched with the
                // synthetic demo library: drop fake tracks and their playlists.
                loaded.remove_demo();
                loaded.playlists.retain(|p| !p.track_ids.is_empty());
            }
            if had_demo {
                let _ = storage::save_library(&loaded);
            }
            loaded
        };
        let mut audio = prefs.audio;
        let session = if demo_requested || screenshot_mode {
            None
        } else {
            storage::load_session()
        };
        let mut queue: Vec<u64> = session
            .as_ref()
            .map(|s| {
                s.queue
                    .iter()
                    .copied()
                    .filter(|id| library.track(*id).is_some())
                    .collect()
            })
            .unwrap_or_default();
        if queue.is_empty() {
            queue = library.tracks.iter().map(|t| t.id).collect();
        }
        let mut current_id = session
            .as_ref()
            .and_then(|s| s.current_id)
            .filter(|id| library.track(*id).is_some())
            .or_else(|| queue.first().copied());
        if let Some(cur) = current_id {
            if !queue.contains(&cur) {
                let pos = session
                    .as_ref()
                    .map(|s| s.queue_pos.min(queue.len()))
                    .unwrap_or(0);
                queue.insert(pos, cur);
            }
        } else if !queue.is_empty() {
            current_id = queue.first().copied();
        }
        let queue_pos = current_id
            .and_then(|cur| queue.iter().position(|id| *id == cur))
            .unwrap_or(0);
        let saved_position = session.as_ref().map(|s| s.position).unwrap_or(0.0);
        let restored_position = if let Some(cur) = current_id {
            let duration = library.track(cur).map(|t| t.duration).unwrap_or(0.0);
            let p = if saved_position.is_finite() {
                saved_position.max(0.0)
            } else {
                0.0
            };
            if duration > 0.0 {
                p.min((duration - 0.05).max(0.0))
            } else {
                p
            }
        } else {
            0.0
        };
        let mut expanded_folders: HashSet<PathBuf> =
            library.folder_tree.iter().map(|n| n.path.clone()).collect();
        if let Some(s) = &session {
            expanded_folders.extend(s.expanded_folders.iter().cloned());
        }
        let restored_shuffle = session.as_ref().map(|s| s.shuffle).unwrap_or(false);
        let repeat = session
            .as_ref()
            .map(|s| repeat_from_key(&s.repeat))
            .unwrap_or(RepeatMode::Off);

        let mut output_devices = list_output_devices();
        let mut selected_device = output_devices
            .iter()
            .position(|d| {
                let raw = d.raw_name.to_lowercase();
                !matches!(
                    d.path,
                    crate::audio::OutputPath::WasapiExclusive
                        | crate::audio::OutputPath::CoreAudioHog
                ) && !raw.contains("discard")
                    && !raw.contains("null")
                    && (raw == "default"
                        || raw.contains("pipewire")
                        || raw.contains("pulse")
                        || d.is_default)
            })
            .or_else(|| {
                output_devices.iter().position(|d| {
                    let raw = d.raw_name.to_lowercase();
                    !matches!(
                        d.path,
                        crate::audio::OutputPath::WasapiExclusive
                            | crate::audio::OutputPath::CoreAudioHog
                    ) && !raw.contains("discard")
                        && !raw.contains("null")
                })
            })
            .unwrap_or(0);
        let restored_device = audio.device_index(&output_devices);
        if let Some(idx) = restored_device {
            selected_device = idx;
        }
        if output_devices.is_empty() {
            // Keep a usable label even on machines without an enumerable host device.
            output_devices.push(OutputDevice {
                raw_name: String::new(),
                display_name: crate::i18n::t("common.system_output").to_owned(),
                is_default: true,
                host_id: String::new(),
                interface_id: String::new(),
                path: crate::audio::OutputPath::Unknown,
            });
            selected_device = 0;
        }

        let (is_playing, position, using_fallback) = if screenshot_mode {
            (true, 105.0, true)
        } else {
            (false, restored_position, false)
        };

        let view_env =
            crate::env_first(&["SHOAL_VIEW", "PLAYCRAFT_VIEW", "AURA_VIEW"]).unwrap_or_default();
        let view = if !view_env.trim().is_empty() {
            view_from_key(&view_env)
        } else if library.tracks.is_empty() {
            View::Folders
        } else if let Some(s) = &session {
            view_from_key(&s.view)
        } else {
            View::NowPlaying
        };
        let open_modal = crate::env_first(&["SHOAL_MODAL", "PLAYCRAFT_MODAL", "AURA_MODAL"])
            .map(|v| v == "1")
            .unwrap_or(false);
        let open_detail = crate::env_first(&["SHOAL_DETAIL", "PLAYCRAFT_DETAIL"])
            .map(|v| v == "1")
            .unwrap_or(false);
        let selected_playlist = session
            .as_ref()
            .and_then(|s| s.selected_playlist)
            .filter(|&i| i < library.playlists.len());
        let selected_folder = if open_detail && view == View::Folders {
            library.folders().first().map(|f| f.path.clone())
        } else {
            session
                .as_ref()
                .and_then(|s| s.selected_folder.clone())
                .filter(|p| library.folders().iter().any(|f| &f.path == p))
        };
        let selected_smart = if open_detail && view == View::Playlists {
            library.smart_playlists().first().cloned()
        } else if let Some(s) = &session {
            match (&s.selected_smart_kind, &s.selected_smart_key) {
                (Some(kind), Some(key)) => library
                    .smart_playlists()
                    .iter()
                    .find(|sp| smart_kind_key(sp.kind) == kind && &sp.key == key)
                    .cloned(),
                _ => None,
            }
        } else {
            None
        };
        let prefer_native = crate::env_first(&["SHOAL_NATIVE", "PLAYCRAFT_NATIVE"])
            .map(|v| v == "1")
            .unwrap_or(false);
        if prefer_native || (restored_device.is_none() && audio.native_output) {
            if let Some(idx) = output_devices.iter().position(OutputDevice::is_direct) {
                selected_device = idx;
            }
        }
        let selected = &output_devices[selected_device];
        audio.native_output = selected.is_direct();
        // Preserve a missing DAC's key for the next launch.
        let migrate_key =
            restored_device.is_some() && audio.device_key != selected.key() && !prefer_native;
        if (audio.device_key.is_empty() || migrate_key) && !selected.host_id.is_empty() {
            audio.device_key = selected.key();
        }
        if screenshot_mode {
            // Stable screenshot state: use the configured compact defaults.
            audio.volume.level_db = -6.0;
            audio.volume.muted = false;
        } else {
            // Startup volume is applied on every launch; settings.json still
            // remembers the last current level for the UI.
            audio.volume.level_db = audio.volume.startup_db.clamp(-60.0, 0.0);
            audio.volume.muted = false;
        }
        let audio_tab = crate::env_first(&["SHOAL_AUDIO_TAB", "PLAYCRAFT_AUDIO_TAB"])
            .and_then(|v| AudioTab::from_key(&v))
            .or_else(|| {
                session
                    .as_ref()
                    .and_then(|s| AudioTab::from_key(&s.audio_tab))
            })
            .unwrap_or(AudioTab::Output);

        Self {
            library,
            view,
            current_id,
            queue,
            queue_pos,
            is_playing,
            position,
            shuffle: restored_shuffle,
            repeat,
            audio,
            audio_tab,
            peak_l: 0.0,
            peak_r: 0.0,
            clip_latched: false,
            md5_warn_id: None,
            eq_preset_name: String::new(),
            analysis_running: false,
            analysis_done: 0,
            analysis_total: 0,
            analysis_rx: None,
            show_quality: prefs.show_quality,
            button_tips: prefs.button_tips,
            settings_dirty: migrate_key,
            last_settings_save: Instant::now(),
            asio_state: crate::audio::asio::Host::scan(&output_devices),
            asio_confirm: false,
            asio_rx: None,
            output_devices,
            selected_device,
            engine: None,
            engine_error: None,
            using_fallback,
            sim_last_tick: Instant::now(),
            scrubbing: false,
            search: String::new(),
            track_filter: TrackFilter::All,
            selected_playlist,
            selected_smart,
            selected_folder,
            cover_cache: CoverCache::new(),
            expanded_folders,
            last_session_save: Instant::now(),
            rng_state: 0x9E37_79B9_7F4A_7C15,
            prepared_next: None,
            engine_prepared_next: None,
            gapless_engine_armed_for: None,
            gapless_prepare_failed_for: None,
            add_modal_open: open_modal,
            add_path: String::new(),
            add_error: None,
            scanning: false,
            scan_rx: None,
            scan_cancel: Arc::new(AtomicBool::new(false)),
            scan_progress: Arc::new(ScanProgress::new()),
            disk_wait: Default::default(),
            scan_started: Instant::now(),
            scan_label: String::new(),
            interface_reports: Vec::new(),
            interface_scanning: false,
            interface_scan_rx: None,
            interface_scan_error: None,
            interface_scan_at: None,
            toast: None,
            encoding_window: encoding_window::EncodingWindowState::default(),
            screenshot_mode,
            screenshot_path,
            frame_count: 0,
            screenshot_requested: false,
            screenshot_done: Arc::new(AtomicBool::new(false)),
        }
    }

    // ── Derived helpers ────────────────────────────────────────────────
    pub(crate) fn current_track(&self) -> Option<&Track> {
        self.current_id.and_then(|id| self.library.track(id))
    }

    pub(crate) fn stats(&self) -> LibraryStats {
        self.library.stats()
    }

    pub(crate) fn linear_volume(&self) -> f32 {
        self.audio.volume_linear()
    }

    pub(crate) fn muted(&self) -> bool {
        self.audio.volume.muted
    }

    pub(crate) fn volume_db(&self) -> f32 {
        self.audio.volume.level_db
    }

    pub(crate) fn device_display_name(&self) -> String {
        self.output_devices
            .get(self.selected_device)
            .map(|d| d.display_name.clone())
            .unwrap_or_else(|| crate::i18n::t("common.system_output").to_owned())
    }

    pub(crate) fn signal_view(&self) -> SignalView {
        let dsp_active = self.audio.dsp_active();
        if let Some(engine) = &self.engine {
            let info = engine.info();
            SignalView {
                device_name: info.device_name.clone(),
                out_rate: info.sample_rate,
                channels: info.channels,
                format_label: info.format_label.clone(),
                source_rate: info.source_rate,
                resampled: info.resampled,
                bit_perfect: info.bit_perfect,
                eq_active: dsp_active,
                fallback: false,
                dop_active: info.dop_active,
                native_dsd_active: info.native_dsd_active,
                mp3_enhance_active: info.mp3_enhance_active,
            }
        } else if let Some(track) = self.current_track() {
            let base_rate = if track.is_dsd() {
                (track.sample_rate / self.audio.dsd_pcm_ratio.decimation()).max(1)
            } else if track.sample_rate > 0 {
                track.sample_rate
            } else {
                48_000
            };
            let out_rate = match self.audio.output_format.rate_policy {
                crate::audio::OutputRatePolicy::SourceRate => base_rate,
                crate::audio::OutputRatePolicy::DeviceDefault => 48_000,
                crate::audio::OutputRatePolicy::Fixed => self.audio.output_format.fixed_rate.max(1),
            };
            let resampled = out_rate != base_rate;
            let path = self
                .output_devices
                .get(self.selected_device)
                .map_or(crate::audio::OutputPath::Unknown, |d| d.path);
            let native_dsd_active = self.engine_error.is_none()
                && track.is_dsd()
                && path == crate::audio::OutputPath::AlsaHw
                && matches!(self.audio.dsd_mode, DsdMode::Native)
                && !resampled
                && !dsp_active;
            let dop_active = self.engine_error.is_none()
                && !native_dsd_active
                && track.is_dsd()
                && path.allows_dop()
                && matches!(self.audio.dsd_mode, DsdMode::Dop)
                && !resampled
                && !dsp_active
                && !self.audio.volume_active();
            let mp3_bitrate = track.bitrate_kbps.min(u16::MAX as u32) as u16;
            let mp3_enhance_active =
                track.is_mp3() && self.audio.mp3_enhance.active_for(mp3_bitrate, out_rate);
            let bit_perfect = !mp3_enhance_active
                && (native_dsd_active
                    || (self.engine_error.is_none()
                        && !dop_active
                        && !resampled
                        && !dsp_active
                        && !self.audio.volume_active()
                        && path.is_direct()
                        && !self.audio.output_format.dither));
            SignalView {
                device_name: self.device_display_name(),
                out_rate: if native_dsd_active {
                    track.sample_rate / 32
                } else {
                    out_rate
                },
                channels: 2,
                format_label: if native_dsd_active {
                    "Native DSD · DSD_U32_BE".to_owned()
                } else if dop_active {
                    crate::i18n::t("common.dop_24bit").to_owned()
                } else {
                    "PCM".to_owned()
                },
                source_rate: base_rate,
                resampled,
                bit_perfect,
                eq_active: dsp_active,
                fallback: self.engine_error.is_some() && !self.screenshot_mode,
                dop_active,
                native_dsd_active,
                mp3_enhance_active,
            }
        } else {
            SignalView {
                device_name: self.device_display_name(),
                out_rate: 0,
                channels: 2,
                format_label: "—".to_owned(),
                source_rate: 0,
                resampled: false,
                bit_perfect: false,
                eq_active: dsp_active,
                fallback: self.engine_error.is_some() && !self.screenshot_mode,
                dop_active: false,
                native_dsd_active: false,
                mp3_enhance_active: false,
            }
        }
    }

    pub(crate) fn cover_texture(
        &mut self,
        ctx: &Context,
        track: &Track,
    ) -> Option<egui::TextureId> {
        self.cover_texture_thumb(ctx, track, covers::DEFAULT_COVER_SIDE)
    }

    pub(crate) fn cover_texture_thumb(
        &mut self,
        ctx: &Context,
        track: &Track,
        side: u32,
    ) -> Option<egui::TextureId> {
        self.cover_cache.texture(ctx, track, side)
    }

    pub(crate) fn show_toast(&mut self, text: impl Into<String>, kind: ToastKind) {
        self.toast = Some(Toast {
            text: text.into(),
            kind,
            at: Instant::now(),
        });
    }

    /// Persist the current library snapshot (tracks, playlists, roots, tree).
    fn persist_library(&mut self) {
        if self.screenshot_mode {
            return;
        }
        match storage::save_library(&self.library) {
            Ok(()) => self.library.release_art_cache(),
            Err(err) => {
                eprintln!("library save failed: {err}");
                self.show_toast(
                    tr!("toast.library_save_failed", error = err),
                    ToastKind::Error,
                );
            }
        }
    }

    /// Snapshot of the current playback/navigation session for `session.json`.
    fn capture_session(&self) -> storage::SessionSnapshot {
        storage::SessionSnapshot {
            view: view_key(self.view).to_string(),
            current_id: self.current_id,
            queue: self.queue.clone(),
            queue_pos: self.queue_pos,
            position: self.position,
            shuffle: self.shuffle,
            repeat: repeat_key(self.repeat).to_string(),
            selected_playlist: self.selected_playlist,
            selected_smart_kind: self
                .selected_smart
                .as_ref()
                .map(|s| smart_kind_key(s.kind).to_string()),
            selected_smart_key: self.selected_smart.as_ref().map(|s| s.key.clone()),
            selected_folder: self.selected_folder.clone(),
            expanded_folders: self.expanded_folders.iter().cloned().collect(),
            audio_tab: self.audio_tab.key().to_string(),
        }
    }

    pub(crate) fn persist_session(&mut self) {
        if self.screenshot_mode {
            return;
        }
        if let Err(err) = storage::save_session(&self.capture_session()) {
            eprintln!("session save failed: {err}");
        }
    }

    pub(crate) fn mark_settings_dirty(&mut self) {
        self.settings_dirty = true;
    }

    pub(crate) fn persist_settings(&mut self) {
        if self.screenshot_mode {
            self.settings_dirty = false;
            return;
        }
        let file = AppSettings {
            version: settings::SETTINGS_VERSION,
            language: crate::i18n::current().code.to_owned(),
            show_quality: self.show_quality,
            button_tips: self.button_tips,
            audio: self.audio.clone(),
        };
        if let Err(err) = settings::save_settings(&file) {
            eprintln!("settings save failed: {err}");
            self.show_toast(
                tr!("toast.settings_save_failed", error = err),
                ToastKind::Error,
            );
        }
        self.settings_dirty = false;
        self.last_settings_save = Instant::now();
    }

    /// Settings that only change DSP parameters (EQ/PEQ, preamp, channel,
    /// crossfeed, loudness, volume, leveling) can update the live stream
    /// without reopening the device.
    pub(crate) fn apply_audio_processing(&mut self, audio: AudioSettings) {
        if audio == self.audio {
            return;
        }
        if audio.mp3_enhance.enabled != self.audio.mp3_enhance.enabled {
            // Gain lives before the limiter only for enhanced MP3. Rebuild
            // that path and invalidate any queued bypass transition.
            if self.current_track().is_some_and(|t| t.is_mp3()) {
                self.apply_audio_output(audio);
                return;
            }
            self.cancel_prepared_next();
        }
        self.audio = audio;
        let gain = self.current_leveling_gain();
        if let Some(engine) = &mut self.engine {
            engine.set_audio_settings(&self.audio);
            engine.set_leveling_gain_db(gain);
        }
        self.mark_settings_dirty();
    }

    /// Settings that change the output stream config (rate policy, bit depth,
    /// DSD mode/ratio, DoP policy) restart the active playback.
    pub(crate) fn apply_audio_output(&mut self, audio: AudioSettings) {
        if audio == self.audio {
            return;
        }
        self.audio = audio;
        self.mark_settings_dirty();
        self.restart_current_if_active();
    }

    fn current_leveling_gain(&self) -> f64 {
        let Some(track) = self.current_track() else {
            return 0.0;
        };
        leveling_gain_db(
            &self.library,
            track,
            self.audio.leveling.mode,
            self.audio.leveling.target_lufs,
            self.audio.leveling.prevent_clipping,
        )
    }

    pub(crate) fn refresh_leveling_gain(&mut self) {
        let gain = self.current_leveling_gain();
        if let Some(engine) = &mut self.engine {
            engine.set_leveling_gain_db(gain);
        }
    }

    pub(crate) fn start_loudness_analysis(&mut self) {
        if self.analysis_running || self.screenshot_mode {
            return;
        }
        let tracks: Vec<Track> = self
            .library
            .tracks
            .iter()
            .filter(|t| {
                t.path
                    .as_deref()
                    .is_some_and(|p| !crate::model::is_remote_or_fuse_path(p))
                    && t.loudness_lufs.is_none()
            })
            .cloned()
            .collect();
        if tracks.is_empty() {
            self.show_toast(crate::i18n::t("toast.r128_all_analyzed"), ToastKind::Info);
            return;
        }
        let total = tracks.len();
        let (tx, rx) = channel::<AnalysisMsg>();
        let ratio = self.audio.dsd_pcm_ratio;
        std::thread::spawn(move || {
            let mut done = 0usize;
            for track in tracks {
                let id = track.id;
                let result = analyze_track(&track, ratio);
                if tx.send(AnalysisMsg::Track { id, result }).is_err() {
                    return;
                }
                done += 1;
                if tx.send(AnalysisMsg::Progress { done, total }).is_err() {
                    return;
                }
            }
            let _ = tx.send(AnalysisMsg::Done);
        });
        self.analysis_rx = Some(rx);
        self.analysis_running = true;
        self.analysis_done = 0;
        self.analysis_total = total;
    }

    pub(crate) fn poll_loudness_analysis(&mut self) {
        let Some(rx) = &self.analysis_rx else { return };
        let mut messages = Vec::new();
        let mut disconnected = false;
        loop {
            match rx.try_recv() {
                Ok(msg) => messages.push(msg),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        let mut changed = false;
        let mut finished = disconnected;
        for msg in messages {
            match msg {
                AnalysisMsg::Progress { done, total } => {
                    self.analysis_done = done;
                    self.analysis_total = total;
                }
                AnalysisMsg::Track { id, result } => match result {
                    Ok(r) => {
                        if self.library.set_analysis(id, r.lufs, r.peak) {
                            changed = true;
                        }
                    }
                    Err(_) => {
                        // Leave unanalyzed tracks available for a retry.
                    }
                },
                AnalysisMsg::Done => finished = true,
            }
        }
        if finished {
            self.analysis_rx = None;
            self.analysis_running = false;
            if changed {
                self.persist_library();
                self.refresh_leveling_gain();
            }
        }
    }

    /// Open the system file manager dialog to pick one or more folders and
    /// start scanning them into the library.
    pub(crate) fn pick_folders_via_dialog(&mut self) {
        let Some(paths) = rfd::FileDialog::new()
            .set_title(crate::i18n::t("dialog.choose_folders_title"))
            .pick_folders()
        else {
            return;
        };
        let mut dirs: Vec<PathBuf> = Vec::new();
        for path in paths {
            if crate::model::is_remote_or_fuse_path(&path) {
                if !dirs.contains(&path) {
                    dirs.push(path);
                }
            } else if path.is_dir() {
                let canon = std::fs::canonicalize(&path).unwrap_or(path);
                if !dirs.contains(&canon) {
                    dirs.push(canon);
                }
            }
        }
        if dirs.is_empty() {
            self.show_toast(crate::i18n::t("toast.no_folder_selected"), ToastKind::Info);
            return;
        }
        let label = if dirs.len() == 1 {
            dirs[0]
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| dirs[0].display().to_string())
        } else {
            tr!("toast.selected_folders", count = dirs.len())
        };
        self.start_scan(dirs, label);
    }

    /// Remove a library root folder, its tracks and its folder-tree branch.
    pub(crate) fn remove_library_root(&mut self, root: &Path) {
        self.cancel_prepared_next();
        self.cancel_scan();
        let removed = self.library.remove_root(root);
        let removed_set: HashSet<u64> = removed.iter().copied().collect();
        for id in &removed {
            self.cover_cache.remove(*id);
        }
        self.queue.retain(|id| !removed_set.contains(id));
        if self.queue_pos >= self.queue.len() {
            self.queue_pos = self.queue.len().saturating_sub(1);
        }
        if self
            .selected_playlist
            .is_some_and(|i| i >= self.library.playlists.len())
        {
            self.selected_playlist = None;
        }
        self.selected_folder = None;
        if let Some(current) = self.current_id {
            if removed_set.contains(&current) {
                let was_playing = self.is_playing;
                self.engine = None;
                self.gapless_engine_armed_for = None;
                self.is_playing = false;
                self.position = 0.0;
                self.current_id = self.queue.get(self.queue_pos).copied();
                if let Some(next) = self.current_id {
                    if was_playing {
                        self.start_track(next, 0.0, true);
                    }
                }
            }
        }
        if self.library.tracks.is_empty() {
            self.current_id = None;
            self.queue.clear();
            self.queue_pos = 0;
            self.engine = None;
            self.gapless_engine_armed_for = None;
            self.is_playing = false;
            self.position = 0.0;
            self.view = View::Folders;
        }
        self.expanded_folders = self
            .library
            .folder_tree
            .iter()
            .map(|n| n.path.clone())
            .collect();
        self.persist_session();
        self.persist_library();
        self.show_toast(
            tr!("toast.folder_removed", count = removed.len()),
            ToastKind::Info,
        );
    }

    // ── Screenshot mode ───────────────────────────────────────────────
    fn handle_screenshot(&mut self, ctx: &Context) {
        if !self.screenshot_mode {
            return;
        }
        self.frame_count = self.frame_count.saturating_add(1);
        if !self.screenshot_requested && self.frame_count >= 108 {
            self.screenshot_requested = true;
            if let Some(path) = self.screenshot_path.clone() {
                let done = self.screenshot_done.clone();
                let ctx2 = ctx.clone();
                ctx.request_screenshot(move |image| {
                    if let Err(err) = save_png(&image, &path) {
                        eprintln!("Shoal screenshot error: {err}");
                    } else {
                        println!("Shoal screenshot saved: {}", path.display());
                    }
                    done.store(true, Ordering::SeqCst);
                    ctx2.request_repaint();
                });
            }
        }
        if self.screenshot_requested
            && self.screenshot_done.load(Ordering::SeqCst)
            && self.frame_count >= 120
        {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        // Keep painting even when the window is not focused.
        ctx.request_repaint();
    }
}

fn fmt_rate_short(rate: u32) -> String {
    if rate == 0 {
        return "—".to_owned();
    }
    if rate >= 1_000_000 {
        let m = rate as f64 / 1_000_000.0;
        tr!("units.mhz", value = format_decimal(m))
    } else {
        let k = rate as f64 / 1000.0;
        tr!("units.khz", value = format_decimal(k))
    }
}

fn format_decimal(v: f64) -> String {
    if (v - v.round()).abs() < 0.005 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.1}").replace('.', crate::i18n::decimal_point())
    }
}

fn save_png(image: &egui::ColorImage, path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| tr!("error.save_folder", error = e))?;
        }
    }
    let w = image.width() as u32;
    let h = image.height() as u32;
    let raw = image.as_raw().to_vec();
    let img = image::RgbaImage::from_raw(w, h, raw)
        .ok_or_else(|| crate::i18n::t("error.invalid_image_size").to_owned())?;
    img.save_with_format(path, image::ImageFormat::Png)
        .map_err(|e| tr!("error.save_png", error = e))
}

fn view_key(view: View) -> &'static str {
    match view {
        View::NowPlaying => "nowplaying",
        View::Library => "library",
        View::Albums => "albums",
        View::Artists => "artists",
        View::Tracks => "tracks",
        View::Folders => "folders",
        View::Playlists => "playlists",
        View::Favorites => "favorites",
        View::Settings => "settings",
        View::Audio => "audio",
    }
}

fn view_from_key(key: &str) -> View {
    match key.trim().to_ascii_lowercase().as_str() {
        "library" => View::Library,
        "albums" => View::Albums,
        "artists" => View::Artists,
        "tracks" => View::Tracks,
        "folders" => View::Folders,
        "playlists" => View::Playlists,
        "favorites" => View::Favorites,
        "settings" => View::Settings,
        "audio" => View::Audio,
        _ => View::NowPlaying,
    }
}

fn repeat_key(repeat: RepeatMode) -> &'static str {
    match repeat {
        RepeatMode::Off => "off",
        RepeatMode::All => "all",
        RepeatMode::One => "one",
    }
}

fn repeat_from_key(key: &str) -> RepeatMode {
    match key.trim().to_ascii_lowercase().as_str() {
        "all" => RepeatMode::All,
        "one" => RepeatMode::One,
        _ => RepeatMode::Off,
    }
}

fn smart_kind_key(kind: crate::model::SmartKind) -> &'static str {
    match kind {
        crate::model::SmartKind::Artist => "artist",
        crate::model::SmartKind::Genre => "genre",
    }
}

impl eframe::App for ShoalApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        if !self.asio_confirm {
            self.handle_shortcuts(&ctx);
        }
        self.poll_asio(&ctx);
        self.handle_dropped(&ctx);
        self.poll_scan();
        self.poll_interface_scan();
        self.poll_playback(&ctx);
        if !self.screenshot_mode && self.last_session_save.elapsed() >= Duration::from_secs(5) {
            self.last_session_save = Instant::now();
            self.persist_session();
        }
        if !self.screenshot_mode
            && self.settings_dirty
            && self.last_settings_save.elapsed() >= Duration::from_millis(350)
        {
            self.persist_settings();
        }
        if self.screenshot_mode && self.settings_dirty {
            self.settings_dirty = false;
        }

        // Full-window backdrop
        let full_rect = ui.max_rect();
        {
            let painter = ui.painter();
            painter.rect_filled(full_rect, 0.0, BG);
            radial_glow(
                painter,
                Pos2::new(full_rect.right() - 60.0, full_rect.top() + 20.0),
                430.0,
                with_alpha(GOLD, 36),
                0.32,
            );
            radial_glow(
                painter,
                Pos2::new(full_rect.left() + 190.0, full_rect.bottom() - 10.0),
                380.0,
                with_alpha(BLUE, 40),
                0.28,
            );
        }

        // Sidebar
        (if crate::i18n::current().code == "ar" {
            Panel::right("aura_sidebar")
        } else {
            Panel::left("aura_sidebar")
        })
        .exact_size(SIDEBAR_W)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(SIDEBAR).inner_margin(Margin {
            left: 16,
            right: 16,
            top: 16,
            bottom: 16,
        }))
        .show(ui, |ui| {
            self.sidebar(ui);
        });

        // Header
        Panel::top("aura_topbar")
            .exact_size(TOP_H)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(BG).inner_margin(Margin {
                left: 28,
                right: 28,
                top: 14,
                bottom: 8,
            }))
            .show(ui, |ui| {
                self.topbar(ui);
            });

        // Transport bar and queue are hidden until the library has something to play.
        let has_playback_ui =
            !self.library.tracks.is_empty() || self.current_id.is_some() || !self.queue.is_empty();
        if has_playback_ui {
            Panel::bottom("aura_transport")
                .exact_size(BOTTOM_H)
                .resizable(false)
                .show_separator_line(false)
                .frame(Frame::new().fill(PANEL).inner_margin(Margin {
                    left: 22,
                    right: 22,
                    top: 12,
                    bottom: 10,
                }))
                .show(ui, |ui| {
                    self.transport(ui);
                });
        }

        // Queue column (only in the Now Playing view with a non-empty queue)
        if self.view == View::NowPlaying && !self.queue.is_empty() {
            (if crate::i18n::current().code == "ar" {
                Panel::left("aura_queue")
            } else {
                Panel::right("aura_queue")
            })
            .exact_size(QUEUE_W)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(9, 13, 20))
                    .inner_margin(Margin {
                        left: 16,
                        right: 16,
                        top: 16,
                        bottom: 14,
                    }),
            )
            .show(ui, |ui| {
                self.queue_panel(ui);
            });
        }

        // Main content
        CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(Margin {
                        left: 26,
                        right: 26,
                        top: 16,
                        bottom: 14,
                    }),
            )
            .show(ui, |ui| {
                let cp = ui.max_rect();
                let painter = ui.painter();
                radial_glow(
                    painter,
                    Pos2::new(cp.right() - 80.0, cp.top() + 40.0),
                    300.0,
                    with_alpha(GOLD, 26),
                    0.25,
                );
                match self.view {
                    View::NowPlaying => self.view_now_playing(ui),
                    View::Library => self.view_library(ui),
                    View::Albums => self.view_albums(ui),
                    View::Artists => self.view_artists(ui),
                    View::Tracks => self.view_tracks(ui),
                    View::Folders => self.view_folders(ui),
                    View::Playlists => self.view_playlists(ui),
                    View::Favorites => self.view_favorites(ui),
                    View::Settings => self.view_settings(ui),
                    View::Audio => self.view_audio(ui),
                }
            });

        if self.add_modal_open {
            self.draw_add_modal(&ctx);
        }
        if self.encoding_window.open {
            self.draw_encoding_window(&ctx);
        }
        if self.asio_confirm {
            self.confirm_asio(&ctx);
        }
        self.draw_disk_wait(&ctx);
        self.draw_drop_overlay(&ctx);
        self.handle_screenshot(&ctx);

        if self.is_playing
            || self.scanning
            || self.interface_scanning
            || self.add_modal_open
            || self.analysis_running
        {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.screenshot_mode {
            return;
        }
        let _ = storage::save_library(&self.library);
        let _ = storage::save_session(&self.capture_session());
        self.persist_settings();
    }
}

#[cfg(test)]
mod layout_tests;
