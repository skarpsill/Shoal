//! Data model for the Shoal hi-fi audio player.
//!
//! Contains track/library metadata, demo library construction, import merging,
//! filesystem scanning via `lofty` and small formatting helpers used by the UI.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::mpsc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use lofty::config::ParseOptions;
use lofty::picture::PictureType;
use lofty::prelude::{Accessor, AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::Tag;
use serde::{Deserialize, Serialize};

use crate::audio::formats::{
    format_from_extension, format_is_dsd, format_is_lossless, is_supported_extension,
};
use crate::playlists;

pub(crate) const DEFAULT_TITLE: &str = "Без названия";
pub(crate) const DEFAULT_ARTIST: &str = "Неизвестный исполнитель";
pub(crate) const DEFAULT_ALBUM: &str = "Без альбома";
const DEFAULT_GENRE: &str = "Без жанра";

const MAX_SCAN_DEPTH: u8 = 8;
const MAX_SCAN_FILES: usize = 1_000_000;
const MAX_ART_SIDE: u32 = 512;

const PLAYLIST_ALL: &str = "Вся медиатека";
const PLAYLIST_HIRES: &str = "Hi-Res отбор";
const PLAYLIST_RECENT: &str = "Недавние поступления";

const PLAYLIST_ALL_DESC: &str = "Все треки вашей коллекции";
const PLAYLIST_HIRES_DESC: &str = "Только треки выше качества CD";
const PLAYLIST_RECENT_DESC: &str = "Последние добавленные альбомы и треки";

#[derive(Clone, Debug)]
pub struct CoverArt {
    pub rgba: Arc<Vec<u8>>,
    pub size: [usize; 2], // width, height
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Track {
    pub id: u64, // 0 when freshly scanned; assigned by Library
    #[serde(default)]
    pub album_artist: String,
    #[serde(default)]
    pub disc_no: u16,
    #[serde(default)]
    pub compilation: bool,
    #[serde(default)]
    pub composer: String,
    #[serde(default)]
    pub performer: String,
    #[serde(default)]
    pub grouping: String,
    #[serde(default)]
    pub original_year: u16,
    #[serde(default)]
    pub sort_title: String,
    #[serde(default)]
    pub sort_artist: String,
    #[serde(default)]
    pub sort_album: String,
    #[serde(default)]
    pub sort_album_artist: String,
    #[serde(default)]
    pub rating: u8,
    #[serde(default)]
    pub play_count: u32,
    #[serde(default)]
    pub skip_count: u32,
    #[serde(default)]
    pub last_played: Option<u64>,
    #[serde(default)]
    pub date_added: u64,
    #[serde(default)]
    pub tags_scanned: bool,
    #[serde(default)]
    pub title_from_filename: bool,
    #[serde(default)]
    pub review_encoding: bool,

    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub year: u16,        // 0 if unknown
    pub track_no: u16,    // 0 if unknown
    pub duration: f64,    // seconds
    pub sample_rate: u32, // Hz
    pub bit_depth: u8,    // 0 if unknown
    pub channels: u8,
    pub format: String, // uppercase: FLAC, WAV, AIFF, ALAC, M4A, MP3, OGG, AAC...
    /// Optional probe override for container formats whose lossless status
    /// cannot be inferred from the display label alone (e.g. ADPCM WAV).
    #[serde(default)]
    pub lossless: Option<bool>,
    pub bitrate_kbps: u32,     // 0 if unknown
    pub path: Option<PathBuf>, // None for built-in demo/synth tracks
    /// Start offset in seconds for a virtual track produced by a CUE sheet.
    #[serde(default)]
    pub start_secs: f64,
    /// Playlist/CUE file that produced this track, when it was expanded from one.
    #[serde(default)]
    pub playlist_path: Option<PathBuf>,
    #[serde(skip)]
    pub art: Option<CoverArt>,
    pub is_demo: bool,
    pub favorite: bool,
    pub color_seed: u32,
    /// EBU R128 integrated loudness (LUFS), filled by background analysis.
    #[serde(default)]
    pub loudness_lufs: Option<f32>,
    /// Sample peak (0..1+) stored alongside loudness for clip guard.
    #[serde(default)]
    pub peak_level: Option<f32>,
    /// Last seen file size and modification time, used by incremental scans.
    #[serde(default)]
    pub file_size: u64,
    #[serde(default)]
    pub file_mtime_secs: u64,
    #[serde(default)]
    pub file_mtime_nanos: u32,
    #[serde(default)]
    pub file_identity: Option<(u64, u64, u64)>,
}

/// Cheap file identity for incremental scans (path + size + modification time).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FileStamp {
    pub size: u64,
    pub mtime_secs: u64,
    pub mtime_nanos: u32,
}

// A file number is scoped to its volume and can be reused after deletion.
pub(crate) fn file_identity(_path: &Path, _meta: &fs::Metadata) -> Option<(u64, u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = _meta;
        let birth = meta
            .created()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos() as u64);
        (meta.ino() != 0).then_some((meta.dev(), meta.ino(), birth))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION},
        };
        let file = fs::File::open(_path).ok()?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file owns the handle throughout the call and info is writable.
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.ok()?;
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        let birth = (u64::from(info.ftCreationTime.dwHighDateTime) << 32)
            | u64::from(info.ftCreationTime.dwLowDateTime);
        (index != 0).then_some((info.dwVolumeSerialNumber.into(), index, birth))
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

fn move_key(track: &Track) -> Option<(FileStamp, String, (u64, u64, u64))> {
    if track.playlist_path.is_some() {
        return None;
    }
    Some((
        track.file_stamp(),
        track.format.to_ascii_uppercase(),
        track.file_identity?,
    ))
}

fn track_location_key(track: &Track) -> Option<(PathBuf, i64)> {
    let path = track.path.clone()?;
    let start_ms = if track.start_secs.is_finite() {
        (track.start_secs.max(0.0) * 1000.0).round() as i64
    } else {
        0
    };
    Some((path, start_ms))
}

fn track_same_content(a: &Track, b: &Track) -> bool {
    a.path == b.path
        && a.start_secs.to_bits() == b.start_secs.to_bits()
        && a.playlist_path == b.playlist_path
        && a.title == b.title
        && a.album_artist == b.album_artist
        && a.disc_no == b.disc_no
        && a.compilation == b.compilation
        && a.composer == b.composer
        && a.performer == b.performer
        && a.grouping == b.grouping
        && a.original_year == b.original_year
        && a.sort_title == b.sort_title
        && a.sort_artist == b.sort_artist
        && a.sort_album == b.sort_album
        && a.sort_album_artist == b.sort_album_artist
        && a.tags_scanned == b.tags_scanned
        && a.artist == b.artist
        && a.album == b.album
        && a.genre == b.genre
        && a.year == b.year
        && a.track_no == b.track_no
        && a.duration.to_bits() == b.duration.to_bits()
        && a.sample_rate == b.sample_rate
        && a.bit_depth == b.bit_depth
        && a.channels == b.channels
        && a.format == b.format
        && a.lossless == b.lossless
        && a.bitrate_kbps == b.bitrate_kbps
        && a.file_stamp() == b.file_stamp()
}

pub(crate) fn unix_time() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn metadata_stamp(meta: &fs::Metadata) -> FileStamp {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .unwrap_or_default();
    FileStamp {
        size: meta.len(),
        mtime_secs: mtime.as_secs(),
        mtime_nanos: mtime.subsec_nanos(),
    }
}

impl Track {
    pub fn effective_album_artist(&self) -> &str {
        match self.album_artist.trim() {
            "" if self.compilation => "Various Artists",
            "" => self.artist.trim(),
            name => name,
        }
    }

    pub(crate) fn album_key(&self) -> String {
        let name = self.effective_album_artist().to_lowercase();
        format!(
            "{}:{}|{}",
            name.len(),
            name,
            self.album.trim().to_lowercase()
        )
    }

    pub(crate) fn inherit_history(&mut self, old: &Track) {
        self.favorite = old.favorite;
        self.rating = old.rating;
        self.play_count = old.play_count;
        self.skip_count = old.skip_count;
        self.last_played = old.last_played;
        self.date_added = old.date_added;
    }

    pub fn is_mp3(&self) -> bool {
        self.format.eq_ignore_ascii_case("MP3")
            || self
                .path
                .as_deref()
                .and_then(|p| p.extension())
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("mp3"))
    }

    /// True when this track is a virtual segment from a CUE sheet.
    pub fn is_cue_track(&self) -> bool {
        self.playlist_path
            .as_deref()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .is_some_and(playlists::is_cue_extension)
    }

    /// True when playback must be limited to a slice of `path`.
    pub fn is_segment(&self) -> bool {
        self.is_cue_track() || self.start_secs > 0.0
    }

    pub(crate) fn update_stamp(&mut self, p: &Path) -> std::io::Result<()> {
        let m = p.metadata()?;
        let s = metadata_stamp(&m);
        self.file_size = s.size;
        self.file_mtime_secs = s.mtime_secs;
        self.file_mtime_nanos = s.mtime_nanos;
        self.file_identity = file_identity(p, &m);
        Ok(())
    }
    pub fn file_stamp(&self) -> FileStamp {
        FileStamp {
            size: self.file_size,
            mtime_secs: self.file_mtime_secs,
            mtime_nanos: self.file_mtime_nanos,
        }
    }
}

pub fn display_tag(s: &str) -> &str {
    match s {
        DEFAULT_TITLE => crate::i18n::t("common.unknown_title"),
        DEFAULT_ARTIST => crate::i18n::t("common.unknown_artist"),
        DEFAULT_ALBUM => crate::i18n::t("common.unknown_album"),
        DEFAULT_GENRE => crate::i18n::t("common.unknown_genre"),
        _ => s,
    }
}
impl Track {
    /// Lossy sources remain lossy regardless of their decoded PCM resolution.
    pub fn is_hires(&self) -> bool {
        self.is_dsd() || ((self.sample_rate > 44_100 || self.bit_depth > 16) && self.is_lossless())
    }

    /// DSD source format (DSD64/DSD128/... or generic DSD).
    pub fn is_dsd(&self) -> bool {
        format_is_dsd(&self.format)
    }

    /// Bit-exact formats.
    pub fn is_lossless(&self) -> bool {
        self.lossless
            .unwrap_or_else(|| format_is_lossless(&self.format))
    }

    /// Human readable sample rate, e.g. "192 кГц", "44,1 кГц", "2,8 МГц".
    pub fn rate_khz_label(&self) -> String {
        if self.sample_rate == 0 {
            return "—".to_string();
        }
        if self.sample_rate >= 1_000_000 {
            tr!(
                "units.mhz",
                value = format_decimal(self.sample_rate as f64 / 1_000_000.0)
            )
        } else {
            tr!("units.khz", value = self.rate_short())
        }
    }

    /// Human readable bit depth, e.g. "24 бит" or "—".
    pub fn bit_depth_label(&self) -> String {
        if self.bit_depth == 0 {
            "—".to_string()
        } else {
            tr!("units.bits", bits = self.bit_depth)
        }
    }

    /// Human readable channel layout.
    pub fn channels_label(&self) -> String {
        match self.channels {
            1 => crate::i18n::t("common.mono").to_string(),
            2 => crate::i18n::t("common.stereo").to_string(),
            6 => "5.1".to_string(),
            n => tr!("units.channels", count = n),
        }
    }

    /// Compact quality badge, e.g. "24/192", "16/44,1", "192 кГц" or "MP3 320".
    pub fn format_short(&self) -> String {
        if self.is_dsd() {
            return if self.format.eq_ignore_ascii_case("DSF")
                || self.format.eq_ignore_ascii_case("DFF")
                || self.format.eq_ignore_ascii_case("DSD")
            {
                dsd_format_name(self.sample_rate).to_string()
            } else {
                self.format.clone()
            };
        }
        if self.is_lossless() {
            match (self.bit_depth, self.sample_rate) {
                (depth, rate) if depth > 0 && rate > 0 => {
                    format!("{}/{}", depth, self.rate_short())
                }
                (_, rate) if rate > 0 => self.rate_khz_label(),
                (depth, _) if depth > 0 => tr!("units.bits", bits = depth),
                _ => self.format.clone(),
            }
        } else if self.bitrate_kbps > 0 {
            format!("{} {}", self.format, self.bitrate_kbps)
        } else if self.bit_depth > 0 && self.sample_rate > 0 {
            format!("{}/{}", self.bit_depth, self.rate_short())
        } else if self.sample_rate > 0 {
            self.rate_khz_label()
        } else {
            self.format.clone()
        }
    }

    /// Sample rate without unit: "192", "44,1", or "2,8 МГц" for MHz rates.
    fn rate_short(&self) -> String {
        if self.sample_rate == 0 {
            "—".to_string()
        } else if self.sample_rate >= 1_000_000 {
            tr!(
                "units.mhz",
                value = format_decimal(self.sample_rate as f64 / 1_000_000.0)
            )
        } else {
            format_decimal(self.sample_rate as f64 / 1_000.0)
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Playlist {
    pub name: String,
    pub description: String,
    pub track_ids: Vec<u64>,
    pub seed: u32,
}

// System playlist names also identify the persisted collection. Localize only
// at presentation time so switching languages never changes the library.
impl Playlist {
    pub(crate) fn system(&self) -> bool {
        matches!(
            self.name.as_str(),
            PLAYLIST_ALL | PLAYLIST_RECENT | PLAYLIST_HIRES
        )
    }

    pub fn display_name(&self) -> &str {
        match self.name.as_str() {
            PLAYLIST_ALL => crate::i18n::t("playlists.system_all_name"),
            PLAYLIST_HIRES => crate::i18n::t("playlists.system_hires_name"),
            PLAYLIST_RECENT => crate::i18n::t("playlists.system_recent_name"),
            other => other,
        }
    }
    pub fn display_description(&self) -> &str {
        match self.description.as_str() {
            PLAYLIST_ALL_DESC => crate::i18n::t("playlists.system_all_description"),
            PLAYLIST_HIRES_DESC => crate::i18n::t("playlists.system_hires_description"),
            PLAYLIST_RECENT_DESC => crate::i18n::t("playlists.system_recent_description"),
            other => other,
        }
    }
}

/// A directory of audio files. Tracks are ordered by file name, never by
/// potentially missing or differently encoded metadata tags.
#[derive(Clone, Debug)]
pub struct FolderGroup {
    pub path: PathBuf,
    pub name: String,
    pub track_ids: Vec<u64>,
    pub total_duration: f64,
    pub hires: bool,
}

/// One audio file inside a persisted library folder tree.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct FolderFile {
    pub name: String,
    pub path: PathBuf,
    pub track_id: u64,
}

/// One directory in the persisted library folder tree.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct FolderNode {
    pub name: String,
    pub path: PathBuf,
    pub dirs: Vec<FolderNode>,
    pub files: Vec<FolderFile>,
}

impl FolderNode {
    /// Total number of audio files in this directory and all descendants.
    pub fn track_count(&self) -> usize {
        self.files.len() + self.dirs.iter().map(FolderNode::track_count).sum::<usize>()
    }

    /// Track ids in deterministic tree order (files, then subdirectories).
    pub fn track_ids(&self) -> Vec<u64> {
        let mut ids = Vec::with_capacity(self.track_count());
        self.collect_track_ids(&mut ids);
        ids
    }

    fn collect_track_ids(&self, out: &mut Vec<u64>) {
        for file in &self.files {
            out.push(file.track_id);
        }
        for dir in &self.dirs {
            dir.collect_track_ids(out);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmartKind {
    Artist,
    Genre,
}

/// A playlist generated from library metadata (artist or genre).
#[derive(Clone, Debug)]
pub struct SmartPlaylist {
    pub kind: SmartKind,
    pub key: String,
    pub name: String,
    pub description: String,
    pub track_ids: Vec<u64>,
    pub seed: u32,
}

#[derive(Clone, Debug)]
pub struct Album {
    pub key: String,
    pub album_artist: String,
    pub disc_count: u16,
    pub track_count: usize,
    pub total_duration: f64,
    pub date_added: u64,
    pub compilation: bool,
    pub title: String,
    pub artist: String,
    pub year: u16,
    pub genre: String,
    pub track_ids: Vec<u64>, // in track order
    pub cover_track_id: u64, // first track id
    pub color_seed: u32,
    pub hires: bool,
}

#[derive(Clone, Debug)]
pub struct BrowseGroup {
    pub album_indices: Vec<usize>,
    pub offsets: Vec<usize>,
    pub track_ids: Vec<u64>,
    pub name: String,
    pub track_count: usize,
    pub album_count: usize,
    pub color_seed: u32,
    pub hires: bool,
}

impl BrowseGroup {
    pub fn album_tracks(&self, index: usize) -> &[u64] {
        let Ok(pos) = self.album_indices.binary_search(&index) else {
            return &[];
        };
        &self.track_ids[self.offsets[pos]
            ..self
                .offsets
                .get(pos + 1)
                .copied()
                .unwrap_or(self.track_ids.len())]
    }
}

/// Normalize a user search query once per frame/view.
pub fn search_tokens(query: &str) -> Vec<String> {
    query
        .trim()
        .to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LibraryStats {
    pub tracks: usize,
    pub albums: usize,
    pub artists: usize,
    pub hires: usize,
    pub cd: usize,
    pub lossy: usize,
    pub lossless: usize,
    pub favorites: usize,
    pub folders: usize,
    pub total_duration: f64, // seconds
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Library {
    pub tracks: Vec<Track>,
    pub next_id: u64,
    pub playlists: Vec<Playlist>,
    #[serde(default)]
    pub user_lists: Vec<crate::catalog::List>,
    #[serde(skip)]
    pub catalog_revision: u64,
    /// User-selected library root folders (canonical absolute paths).
    #[serde(default)]
    pub roots: Vec<PathBuf>,
    /// An unmounted network folder can still exist as an empty local directory.
    #[serde(default)]
    pub remote_roots: BTreeSet<PathBuf>,
    /// Persisted hierarchy of folders/files below `roots` plus loose files.
    #[serde(default)]
    pub folder_tree: Vec<FolderNode>,
    /// Lazily built ID lookup (kept out of the snapshot).
    #[serde(skip)]
    pub(crate) id_index: OnceLock<HashMap<u64, usize>>,
    /// Lazily built lowercase searchable text aligned with `tracks`.
    #[serde(skip)]
    pub(crate) search_text: OnceLock<Vec<String>>,
    #[serde(skip)]
    pub(crate) albums_cache: OnceLock<Vec<Album>>,
    #[serde(skip)]
    pub(crate) artists_cache: OnceLock<Vec<BrowseGroup>>,
    #[serde(skip)]
    pub(crate) genres_cache: OnceLock<Vec<BrowseGroup>>,
    #[serde(skip)]
    pub(crate) folders_cache: OnceLock<Vec<FolderGroup>>,
    #[serde(skip)]
    pub(crate) group_page: Option<(crate::grouping::Query, Arc<crate::grouping::Page>)>,
    #[serde(skip)]
    pub(crate) smart_cache: OnceLock<Vec<SmartPlaylist>>,
    #[serde(skip)]
    pub(crate) stats_cache: OnceLock<LibraryStats>,
}

impl Library {
    /// Build the built-in demo library: 8 tracks (ids 1..=8) and 3 playlists.
    pub fn new_demo() -> Self {
        let mut tracks = vec![
            demo_track(
                1,
                "Северное сияние",
                "Полярный квартет",
                "Полярное сияние",
                "Эмбиент",
                2025,
                1,
                342.0,
                96_000,
                24,
                2,
                "FLAC",
                2304,
                true,
                1,
            ),
            demo_track(
                2,
                "Ледяной берег",
                "Полярный квартет",
                "Полярное сияние",
                "Эмбиент",
                2025,
                2,
                258.0,
                96_000,
                24,
                2,
                "FLAC",
                2110,
                false,
                2,
            ),
            demo_track(
                3,
                "Тихий горизонт",
                "Полярный квартет",
                "Полярное сияние",
                "Эмбиент",
                2025,
                3,
                364.0,
                192_000,
                24,
                2,
                "FLAC",
                4608,
                true,
                3,
            ),
            demo_track(
                4,
                "Неоновые улицы",
                "Стеклянный город",
                "Стеклянный город",
                "Электроника",
                2024,
                1,
                312.0,
                192_000,
                32,
                2,
                "WAV",
                6144,
                true,
                4,
            ),
            demo_track(
                5,
                "Стеклянный дождь",
                "Стеклянный город",
                "Стеклянный город",
                "Электроника",
                2024,
                2,
                287.0,
                96_000,
                24,
                2,
                "ALAC",
                2100,
                false,
                5,
            ),
            demo_track(
                6,
                "Последний трамвай",
                "Стеклянный город",
                "Стеклянный город",
                "Электроника",
                2024,
                3,
                333.0,
                192_000,
                24,
                2,
                "FLAC",
                4210,
                false,
                6,
            ),
            demo_track(
                7,
                "Тёплая лента",
                "Аналоговый трио",
                "Комната аналога",
                "Джаз",
                2023,
                1,
                296.0,
                192_000,
                24,
                2,
                "AIFF",
                5120,
                false,
                7,
            ),
            demo_track(
                8,
                "Полночный джаз",
                "Аналоговый трио",
                "Комната аналога",
                "Джаз",
                2023,
                2,
                381.0,
                44_100,
                16,
                2,
                "FLAC",
                980,
                false,
                8,
            ),
        ];

        // Virtual folder paths let the demo exercise folder playback and
        // Unicode labels; demo audio itself is still synthesized in memory.
        let demo_files: [(&str, &str); 8] = [
            ("Shoal Demo/Полярное сияние", "01. Северное сияние.flac"),
            ("Shoal Demo/Полярное сияние", "02. Ледяной берег.flac"),
            ("Shoal Demo/Полярное сияние", "03. Тихий горизонт.flac"),
            ("Shoal Demo/Стеклянный город", "01. Неоновые улицы.wav"),
            ("Shoal Demo/Стеклянный город", "02. Стеклянный дождь.m4a"),
            ("Shoal Demo/Стеклянный город", "03. Последний трамвай.flac"),
            ("Shoal Demo/Комната аналога", "01. Тёплая лента.aiff"),
            ("Shoal Demo/Комната аналога", "02. Полночный джаз.flac"),
        ];
        for (track, (folder, file)) in tracks.iter_mut().zip(demo_files.iter()) {
            track.path = Some(PathBuf::from(folder).join(file));
        }

        let playlists = vec![
            Playlist {
                name: "Вечерний hi-res".to_string(),
                description: "Плавные переходы и глубокий бас".to_string(),
                track_ids: vec![3, 1, 5, 7, 2],
                seed: 11,
            },
            Playlist {
                name: "Фокус".to_string(),
                description: "Ритм для работы без слов".to_string(),
                track_ids: vec![4, 5, 6],
                seed: 22,
            },
            Playlist {
                name: "Тёплый аналог".to_string(),
                description: "Джаз и мягкое звучание ленты".to_string(),
                track_ids: vec![7, 8, 2, 1],
                seed: 33,
            },
        ];

        let mut library = Library {
            tracks,
            next_id: 9,
            playlists,
            roots: Vec::new(),
            folder_tree: Vec::new(),
            ..Library::default()
        };
        library.rebuild_folder_tree();
        library
    }

    fn invalidate_caches(&mut self) {
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
        self.id_index.take();
        self.search_text.take();
        self.albums_cache.take();
        self.artists_cache.take();
        self.genres_cache.take();
        self.folders_cache.take();
        self.group_page = None;
        self.smart_cache.take();
        self.stats_cache.take();
    }

    fn id_map(&self) -> &HashMap<u64, usize> {
        self.id_index.get_or_init(|| {
            let mut map = HashMap::with_capacity(self.tracks.len());
            for (idx, track) in self.tracks.iter().enumerate() {
                map.entry(track.id).or_insert(idx);
            }
            map
        })
    }

    fn search_texts(&self) -> &[String] {
        self.search_text.get_or_init(|| {
            self.tracks
                .iter()
                .map(|track| {
                    let folder = track
                        .path
                        .as_deref()
                        .and_then(|p| p.parent())
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    format!(
                        "{} {} {} {} {} {} {} {} {} {} {}",
                        track.album_artist,
                        track.composer,
                        track.performer,
                        track.grouping,
                        track.title,
                        track.artist,
                        track.album,
                        track.genre,
                        track.format,
                        track.year,
                        folder
                    )
                    .to_lowercase()
                })
                .collect()
        })
    }

    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.id_map().get(&id).copied()
    }

    pub fn track(&self, id: u64) -> Option<&Track> {
        self.index_of(id).and_then(|idx| self.tracks.get(idx))
    }

    pub fn track_mut(&mut self, id: u64) -> Option<&mut Track> {
        let idx = self.index_of(id)?;
        self.invalidate_caches();
        self.tracks.get_mut(idx)
    }

    // Listening history is not part of the text or collection indexes.
    pub fn record_play(&mut self, id: u64) -> bool {
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let t = &mut self.tracks[i];
        t.play_count = t.play_count.saturating_add(1);
        t.last_played = Some(unix_time());
        true
    }
    pub fn record_skip(&mut self, id: u64) -> bool {
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let t = &mut self.tracks[i];
        t.skip_count = t.skip_count.saturating_add(1);
        true
    }
    pub fn set_rating(&mut self, id: u64, rating: u8) -> bool {
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
        let Some(i) = self.index_of(id) else {
            return false;
        };
        self.tracks[i].rating = rating.min(5);
        true
    }

    /// Toggle/update favourite without invalidating the derived/search caches.
    pub(crate) fn favorite_many(&mut self, ids: &HashSet<u64>) {
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
        let add = self
            .tracks
            .iter()
            .any(|t| ids.contains(&t.id) && !t.favorite);
        for t in &mut self.tracks {
            if ids.contains(&t.id) {
                t.favorite = add;
            }
        }
        self.stats_cache.take();
    }
    pub fn set_favorite(&mut self, id: u64, favorite: bool) -> bool {
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
        let Some(idx) = self.index_of(id) else {
            return false;
        };
        let Some(track) = self.tracks.get_mut(idx) else {
            return false;
        };
        track.favorite = favorite;
        if let Some(stats) = self.stats_cache.get_mut() {
            let favorites = self.tracks.iter().filter(|t| t.favorite).count();
            stats.favorites = favorites;
        }
        true
    }

    /// Store R128 analysis without dropping indexed non-metadata caches.
    pub fn set_analysis(&mut self, id: u64, lufs: f32, peak: f32) -> bool {
        let Some(idx) = self.index_of(id) else {
            return false;
        };
        let Some(track) = self.tracks.get_mut(idx) else {
            return false;
        };
        track.loudness_lufs = Some(lufs);
        track.peak_level = Some(peak);
        true
    }

    /// Drop transient full-size cover pixels after they have been written to
    /// the disk cache, so a large library does not keep all decoded covers.
    pub fn release_art_cache(&mut self) {
        for track in &mut self.tracks {
            track.art = None;
        }
    }

    pub(crate) fn matches_search_at(&self, idx: usize, tokens: &[String]) -> bool {
        if tokens.is_empty() {
            return true;
        }
        let Some(text) = self.search_texts().get(idx) else {
            return false;
        };
        tokens.iter().all(|word| text.contains(word.as_str()))
    }

    /// Match one track ID against pre-tokenized lowercase query words.
    pub fn matches_search_tokens(&self, id: u64, tokens: &[String]) -> bool {
        if tokens.is_empty() {
            return true;
        }
        let Some(idx) = self.index_of(id) else {
            return false;
        };
        self.matches_search_at(idx, tokens)
    }

    /// Indices in `tracks` matching the query, based on the cached lowercase search text.
    pub fn search_ids(&self, query: &str) -> Vec<u64> {
        let tokens = search_tokens(query);
        if tokens.is_empty() {
            return self.tracks.iter().map(|t| t.id).collect();
        }
        self.tracks
            .iter()
            .enumerate()
            .filter(|(idx, _)| self.matches_search_at(*idx, &tokens))
            .map(|(_, track)| track.id)
            .collect()
    }

    /// Allocate the next unused track id.
    pub fn assign_id(&mut self) -> u64 {
        let max_existing = self.tracks.iter().map(|t| t.id).max().unwrap_or(0);
        if self.next_id <= max_existing {
            self.next_id = max_existing.saturating_add(1);
        }
        if self.next_id == 0 {
            self.next_id = 1;
        }
        let id = self.next_id;
        self.next_id = id.saturating_add(1);
        id
    }

    /// Apply an incremental scan result: update changed paths in place
    /// (preserving ids and favourites), match moves by filesystem identity, size and mtime,
    /// remove missing files only below roots that scanned completely, and
    /// leave tracks of temporarily unavailable roots untouched.
    pub fn apply_scan(&mut self, report: &mut ScanReport) -> ScanUpdate {
        let mut update = ScanUpdate::default();
        if report.cancelled {
            return update;
        }
        // A failed sheet and its raw image can be discovered in the same
        // scan. Do not replace the first virtual track with the full image.
        let mut incoming = std::mem::take(&mut report.tracks);
        if !report.incomplete_playlists.is_empty() {
            let protected: HashSet<_> = self
                .tracks
                .iter()
                .filter(|t| {
                    t.playlist_path
                        .as_ref()
                        .is_some_and(|p| report.incomplete_playlists.contains(p))
                })
                .filter_map(|t| t.path.as_ref())
                .collect();
            incoming.retain(|t| !t.path.as_ref().is_some_and(|p| protected.contains(p)));
        }
        let has_incoming = !incoming.is_empty();
        if has_incoming && self.tracks.iter().any(|t| t.is_demo) {
            self.tracks.retain(|t| !t.is_demo);
            update.had_demo = true;
        }
        self.invalidate_caches();

        let mut path_to_idx: HashMap<(PathBuf, i64), usize> = HashMap::new();
        for (idx, track) in self.tracks.iter().enumerate() {
            if let Some(key) = track_location_key(track) {
                path_to_idx.entry(key).or_insert(idx);
            }
        }

        let mut fresh: Vec<Track> = Vec::new();
        let mut seen_incoming: HashSet<(PathBuf, i64)> = HashSet::new();
        let mut matched_existing: HashSet<u64> = HashSet::new();
        for mut track in incoming {
            let Some(key) = track_location_key(&track) else {
                continue;
            };
            if !seen_incoming.insert(key.clone()) {
                continue;
            }
            if let Some(&idx) = path_to_idx.get(&key) {
                if let Some(existing) = self.tracks.get_mut(idx) {
                    // Old snapshots predate file IDs. A metadata-only backfill
                    // must not invalidate loudness, artwork or playlist membership.
                    if track_same_content(existing, &track) {
                        matched_existing.insert(existing.id);
                        if existing.file_identity.is_none() {
                            existing.file_identity = track.file_identity;
                            update.identities_added |= track.file_identity.is_some();
                        }
                        continue;
                    }
                    let id = existing.id;
                    matched_existing.insert(id);
                    track.id = id;
                    track.inherit_history(existing);
                    track.is_demo = false;
                    // A changed file needs a fresh R128 analysis; unchanged
                    // files were skipped by the scanner and keep their result.
                    let backfill = !existing.tags_scanned
                        && track.tags_scanned
                        && existing.file_stamp() == track.file_stamp()
                        && existing.duration.to_bits() == track.duration.to_bits();
                    track.loudness_lufs = existing.loudness_lufs.filter(|_| backfill);
                    track.peak_level = existing.peak_level.filter(|_| backfill);
                    *existing = track;
                    update.updated_ids.push(id);
                    continue;
                }
            }
            fresh.push(track);
        }

        // Missing tracks are candidates for removal only under complete scans.
        // Do not reuse an ID removed during this same scan, even with a stale counter.
        if let Some(max_id) = self.tracks.iter().map(|t| t.id).max() {
            self.next_id = self.next_id.max(max_id.saturating_add(1));
        }
        let mut missing_by_key: HashMap<_, Vec<u64>> = HashMap::new();
        let mut candidate_removed_ids: Vec<u64> = Vec::new();
        if !self.remote_roots.is_empty() {
            let mut observed = HashSet::new();
            for path in &report.seen_paths {
                for parent in path.ancestors() {
                    if self.remote_roots.contains(parent) {
                        observed.insert(parent);
                    }
                }
            }
            report.complete_roots.retain(|root| {
                !self.remote_roots.contains(root) || observed.contains(root.as_path())
            });
        }
        if !report.complete_roots.is_empty() {
            for track in &self.tracks {
                if track.is_demo || matched_existing.contains(&track.id) {
                    continue;
                }
                let Some(path) = track.path.as_deref() else {
                    continue;
                };
                let source = track.playlist_path.as_deref().unwrap_or(path);
                if report.incomplete_playlists.contains(source) {
                    continue;
                }
                let under_complete = report
                    .complete_roots
                    .iter()
                    .any(|root| path.starts_with(root) || source.starts_with(root));
                if !under_complete {
                    continue;
                }
                if track.playlist_path.is_none() && report.seen_paths.contains(path) {
                    continue;
                }
                // Playlist-expanded tracks are emitted on every scan of their
                // playlist file; an unmatched old entry is stale.
                // A track may also be covered by another library root that was
                // not part of this scan (for example a temporarily absent drive).
                // Compare stored absolute paths without touching the filesystem:
                // canonicalizing a missing path on SMB/FUSE could block the UI thread.
                let other_library_root = self.roots.iter().any(|root| {
                    let complete = report.complete_roots.iter().any(|scanned| scanned == root);
                    !complete && (path.starts_with(root) || source.starts_with(root))
                });
                if other_library_root {
                    continue;
                }
                candidate_removed_ids.push(track.id);
                if let Some(key) = move_key(track) {
                    missing_by_key.entry(key).or_default().push(track.id);
                }
            }
        }

        let mut moved_old_ids: HashSet<u64> = HashSet::new();
        let mut unmatched_fresh: Vec<Track> = Vec::new();
        let candidate_set: HashSet<u64> = candidate_removed_ids.iter().copied().collect();
        let mut old_by_id: HashMap<u64, Track> = HashMap::new();
        for track in &self.tracks {
            if candidate_set.contains(&track.id) {
                old_by_id.insert(track.id, track.clone());
            }
        }
        let mut counts = HashMap::new();
        for key in fresh.iter().filter_map(move_key) {
            *counts.entry(key).or_insert(0usize) += 1;
        }
        for mut track in fresh {
            let old = move_key(&track).and_then(|key| {
                if counts.get(&key) != Some(&1) {
                    return None;
                }
                let [id] = missing_by_key.get(&key)?.as_slice() else {
                    return None;
                };
                old_by_id.get(id)
            });
            if let Some(old) = old {
                track.id = old.id;
                track.inherit_history(old);
                track.loudness_lufs = old.loudness_lufs;
                track.peak_level = old.peak_level;
                track.color_seed = old.color_seed;
                if track.art.is_none() {
                    track.art = old.art.clone();
                }
                moved_old_ids.insert(old.id);
                update.moved_ids.push(old.id);
            } else {
                track.id = 0;
            }
            unmatched_fresh.push(track);
        }
        let removed_set: HashSet<u64> = candidate_removed_ids.iter().copied().collect();
        self.tracks.retain(|t| !removed_set.contains(&t.id));
        for id in candidate_removed_ids {
            if !moved_old_ids.contains(&id) {
                update.removed_ids.push(id);
            }
        }

        if self.next_id == 0 {
            self.next_id = 1;
        }
        for mut track in unmatched_fresh {
            if track.id == 0 {
                track.id = self.next_id;
                self.next_id = self.next_id.saturating_add(1);
                update.added_ids.push(track.id);
            }
            if track.date_added == 0 {
                track.date_added = unix_time();
            }
            self.tracks.push(track);
        }

        // Playlists and standard collections.
        if update.had_demo {
            let all_ids: Vec<u64> = self.tracks.iter().map(|t| t.id).collect();
            let hires_ids: Vec<u64> = self
                .tracks
                .iter()
                .filter(|t| t.is_hires())
                .map(|t| t.id)
                .collect();
            let recent_start = update.added_ids.len().saturating_sub(8);
            let mut recent_ids = update.added_ids[recent_start..].to_vec();
            if recent_ids.is_empty() {
                recent_ids = all_ids.clone();
            }
            self.playlists = vec![
                Playlist {
                    name: PLAYLIST_ALL.to_string(),
                    description: PLAYLIST_ALL_DESC.to_string(),
                    track_ids: all_ids,
                    seed: 101,
                },
                Playlist {
                    name: PLAYLIST_HIRES.to_string(),
                    description: PLAYLIST_HIRES_DESC.to_string(),
                    track_ids: hires_ids,
                    seed: 102,
                },
                Playlist {
                    name: PLAYLIST_RECENT.to_string(),
                    description: PLAYLIST_RECENT_DESC.to_string(),
                    track_ids: recent_ids,
                    seed: 103,
                },
            ];
        } else {
            let removed: HashSet<u64> = update.removed_ids.iter().copied().collect();
            if !removed.is_empty() {
                for playlist in &mut self.playlists {
                    playlist.track_ids.retain(|id| !removed.contains(id));
                }
            }
            if !update.added_ids.is_empty() {
                let added_set: HashSet<u64> = update.added_ids.iter().copied().collect();
                let added_hires: Vec<u64> = self
                    .tracks
                    .iter()
                    .filter(|t| t.is_hires() && added_set.contains(&t.id))
                    .map(|t| t.id)
                    .collect();
                for playlist in &mut self.playlists {
                    match playlist.name.as_str() {
                        PLAYLIST_ALL => extend_unique(&mut playlist.track_ids, &update.added_ids),
                        PLAYLIST_HIRES => extend_unique(&mut playlist.track_ids, &added_hires),
                        _ => {}
                    }
                }
            }
        }
        if let Some(max_id) = self.tracks.iter().map(|t| t.id).max() {
            if self.next_id <= max_id {
                self.next_id = max_id.saturating_add(1);
            }
        }
        self.invalidate_caches();
        update
    }

    /// Merge freshly imported tracks into the library.
    ///
    /// When demo tracks are present they are dropped and the playlists are
    /// rebuilt around the imported collection. Otherwise new tracks are
    /// appended (skipping already present file paths) and the standard
    /// playlists are extended.
    pub fn install_imported(&mut self, tracks: Vec<Track>) {
        if tracks.is_empty() {
            return;
        }
        self.invalidate_caches();

        let had_demo = self.tracks.iter().any(|t| t.is_demo);
        if had_demo {
            self.tracks.retain(|t| !t.is_demo);
        }

        let mut known_paths: BTreeSet<(PathBuf, i64)> = self
            .tracks
            .iter()
            .filter_map(|t| {
                let path = t.path.as_deref().map(path_key)?;
                let start_ms = if t.start_secs.is_finite() {
                    (t.start_secs.max(0.0) * 1000.0).round() as i64
                } else {
                    0
                };
                Some((path, start_ms))
            })
            .collect();

        let mut added_ids: Vec<u64> = Vec::new();
        let mut added_hires_ids: Vec<u64> = Vec::new();
        if let Some(max_id) = self.tracks.iter().map(|t| t.id).max() {
            if self.next_id <= max_id {
                self.next_id = max_id.saturating_add(1);
            }
        }
        if self.next_id == 0 {
            self.next_id = 1;
        }

        for mut track in tracks {
            if let Some(path) = track.path.as_deref() {
                let start_ms = if track.start_secs.is_finite() {
                    (track.start_secs.max(0.0) * 1000.0).round() as i64
                } else {
                    0
                };
                if !known_paths.insert((path_key(path), start_ms)) {
                    continue;
                }
            }
            if track.id == 0 {
                track.id = self.next_id;
                self.next_id = self.next_id.saturating_add(1);
            } else if track.id >= self.next_id {
                self.next_id = track.id.saturating_add(1);
            }
            let id = track.id;
            if track.is_hires() {
                added_hires_ids.push(id);
            }
            added_ids.push(id);
            if track.date_added == 0 {
                track.date_added = unix_time();
            }
            self.tracks.push(track);
        }

        // Keep next_id strictly greater than every id in the library.
        if let Some(max_id) = self.tracks.iter().map(|t| t.id).max() {
            if self.next_id <= max_id {
                self.next_id = max_id.saturating_add(1);
            }
        }

        if added_ids.is_empty() {
            return;
        }

        if had_demo {
            let all_ids: Vec<u64> = self.tracks.iter().map(|t| t.id).collect();
            let hires_ids: Vec<u64> = self
                .tracks
                .iter()
                .filter(|t| t.is_hires())
                .map(|t| t.id)
                .collect();
            let recent_start = added_ids.len().saturating_sub(8);
            let mut recent_ids = added_ids[recent_start..].to_vec();
            if recent_ids.is_empty() {
                recent_ids = all_ids.clone();
            }
            self.playlists = vec![
                Playlist {
                    name: PLAYLIST_ALL.to_string(),
                    description: PLAYLIST_ALL_DESC.to_string(),
                    track_ids: all_ids,
                    seed: 101,
                },
                Playlist {
                    name: PLAYLIST_HIRES.to_string(),
                    description: PLAYLIST_HIRES_DESC.to_string(),
                    track_ids: hires_ids,
                    seed: 102,
                },
                Playlist {
                    name: PLAYLIST_RECENT.to_string(),
                    description: PLAYLIST_RECENT_DESC.to_string(),
                    track_ids: recent_ids,
                    seed: 103,
                },
            ];
        } else {
            for playlist in &mut self.playlists {
                match playlist.name.as_str() {
                    PLAYLIST_ALL => extend_unique(&mut playlist.track_ids, &added_ids),
                    PLAYLIST_HIRES => extend_unique(&mut playlist.track_ids, &added_hires_ids),
                    _ => {}
                }
            }
        }
    }

    /// Remove demo tracks and drop their ids from playlists.
    pub fn remove_demo(&mut self) {
        self.invalidate_caches();
        self.tracks.retain(|t| !t.is_demo);
        let existing: BTreeSet<u64> = self.tracks.iter().map(|t| t.id).collect();
        for playlist in &mut self.playlists {
            playlist.track_ids.retain(|id| existing.contains(id));
        }
    }

    /// Group by album artist and title, independently of per-track credits.
    pub fn albums(&self) -> &[Album] {
        self.albums_cache.get_or_init(|| self.compute_albums())
    }

    fn compute_albums(&self) -> Vec<Album> {
        let mut grouped: BTreeMap<String, Vec<&Track>> = BTreeMap::new();
        for track in &self.tracks {
            grouped.entry(track.album_key()).or_default().push(track);
        }

        let mut albums: Vec<Album> = grouped
            .into_iter()
            .map(|(key, mut tracks)| {
                tracks.sort_by(|a, b| compare_track_order(a, b));
                let title = tracks[0].album.trim().to_owned();
                let artist = tracks[0].effective_album_artist().to_owned();
                let year = tracks.iter().map(|t| t.year).max().unwrap_or(0);
                let genre = tracks
                    .iter()
                    .map(|t| t.genre.as_str())
                    .find(|g| !g.is_empty())
                    .unwrap_or(DEFAULT_GENRE)
                    .to_string();
                let hires = tracks.iter().any(|t| t.is_hires());
                let track_ids: Vec<u64> = tracks.iter().map(|t| t.id).collect();
                let cover_track_id = track_ids.first().copied().unwrap_or(0);
                let color_seed = seed_from_text(&format!("{}|{}", title, artist));
                Album {
                    key,
                    album_artist: artist.clone(),
                    disc_count: tracks.iter().map(|t| t.disc_no).max().unwrap_or(0).max(1),
                    track_count: tracks.len(),
                    total_duration: tracks.iter().map(|t| t.duration).sum(),
                    date_added: tracks
                        .iter()
                        .map(|t| t.date_added)
                        .filter(|d| *d > 0)
                        .min()
                        .unwrap_or(0),
                    compilation: artist.eq_ignore_ascii_case("Various Artists")
                        || tracks.iter().any(|t| t.compilation),
                    title,
                    artist,
                    year,
                    genre,
                    track_ids,
                    cover_track_id,
                    color_seed,
                    hires,
                }
            })
            .collect();

        albums.sort_by(|a, b| {
            b.year
                .cmp(&a.year)
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.artist.cmp(&b.artist))
        });
        albums
    }

    /// Artists grouped by name, sorted alphabetically.
    pub fn artists(&self) -> &[BrowseGroup] {
        self.artists_cache
            .get_or_init(|| self.compute_groups(false))
    }

    pub fn genres(&self) -> &[BrowseGroup] {
        self.genres_cache.get_or_init(|| self.compute_groups(true))
    }

    fn compute_groups(&self, genres: bool) -> Vec<BrowseGroup> {
        let mut grouped = BTreeMap::<String, BrowseGroup>::new();
        // Visit each album once. Both roles are indexed, but each ID is added once.
        for (index, album) in self.albums().iter().enumerate() {
            for &id in &album.track_ids {
                let Some(track) = self.track(id) else {
                    continue;
                };
                let names = if genres {
                    [
                        Some(if track.genre.trim() == DEFAULT_GENRE {
                            ""
                        } else {
                            track.genre.trim()
                        }),
                        None,
                    ]
                } else {
                    [
                        Some(track.artist.trim()),
                        Some(track.effective_album_artist()),
                    ]
                };
                for name in names.into_iter().flatten() {
                    if !genres && name.is_empty() {
                        continue;
                    }
                    let group = grouped
                        .entry(name.to_lowercase())
                        .or_insert_with(|| BrowseGroup {
                            album_indices: vec![],
                            offsets: vec![],
                            name: name.to_owned(),
                            color_seed: seed_from_text(name),
                            hires: false,
                            track_count: 0,
                            album_count: 0,
                            track_ids: vec![],
                        });
                    if group.track_ids.last() == Some(&id) {
                        continue;
                    }
                    group.track_ids.push(id);
                    group.track_count += 1;
                    group.hires |= track.is_hires();
                    if group.album_indices.last() != Some(&index) {
                        group.album_indices.push(index);
                        group.offsets.push(group.track_ids.len() - 1);
                        group.album_count += 1;
                    }
                }
            }
        }
        grouped.into_values().collect()
    }

    pub fn artist_tracks(&self, name: &str) -> &[u64] {
        self.artists()
            .iter()
            .find(|a| a.name == name)
            .map_or(&[], |a| &a.track_ids)
    }

    pub fn artist_albums(&self, name: &str) -> Vec<&Album> {
        let Some(artist) = self.artists().iter().find(|a| a.name == name) else {
            return vec![];
        };
        artist
            .album_indices
            .iter()
            .map(|&i| &self.albums()[i])
            .collect()
    }

    pub fn stats(&self) -> LibraryStats {
        *self.stats_cache.get_or_init(|| {
            let mut hires = 0usize;
            let mut lossless = 0usize;
            let mut favorites = 0usize;
            let mut total_duration = 0.0f64;
            let mut folder_keys: HashSet<&Path> = HashSet::new();
            for track in &self.tracks {
                hires += usize::from(track.is_hires());
                lossless += usize::from(track.is_dsd() || track.is_lossless());
                favorites += usize::from(track.favorite);
                total_duration += track.duration;
                if let Some(parent) = track.path.as_deref().and_then(Path::parent) {
                    folder_keys.insert(parent);
                }
            }
            LibraryStats {
                tracks: self.tracks.len(),
                albums: self.albums().len(),
                artists: self.artists().len(),
                hires,
                cd: lossless - hires,
                lossy: self.tracks.len() - lossless,
                lossless,
                favorites,
                folders: folder_keys.len(),
                total_duration,
            }
        })
    }

    /// Existing tracks referenced by a playlist, in playlist order.
    pub fn playlist_tracks(&self, index: usize) -> Vec<&Track> {
        let Some(playlist) = self.playlists.get(index) else {
            return Vec::new();
        };
        playlist
            .track_ids
            .iter()
            .filter_map(|id| self.track(*id))
            .collect()
    }

    /// Remove a track from the library and every playlist.
    pub fn remove_track(&mut self, id: u64) -> bool {
        self.remove_many(&std::collections::HashSet::from([id]))
    }
    pub(crate) fn remove_many(&mut self, ids: &std::collections::HashSet<u64>) -> bool {
        let before = self.tracks.len();
        self.tracks.retain(|t| !ids.contains(&t.id));
        if self.tracks.len() == before {
            return false;
        }
        self.invalidate_caches();
        for playlist in &mut self.playlists {
            playlist
                .track_ids
                .retain(|track_id| !ids.contains(track_id));
        }
        true
    }

    /// Add a directory as a library root (canonicalized and deduplicated).
    /// Returns `true` when the root was new.
    pub fn add_root(&mut self, path: &Path) -> bool {
        let remote = is_remote_or_fuse_path(path);
        if !remote && !path.is_dir() {
            return false;
        }
        let root = if remote {
            path.to_path_buf()
        } else {
            path_key(path)
        };
        if remote {
            self.remote_roots.insert(root.clone());
        }
        if self.roots.iter().any(|r| r == &root) {
            return false;
        }
        self.roots.push(root);
        self.invalidate_caches();
        self.roots.sort_by(|a, b| {
            natural_cmp(
                &a.to_string_lossy().to_lowercase(),
                &b.to_string_lossy().to_lowercase(),
            )
            .then_with(|| a.cmp(b))
        });
        self.rebuild_folder_tree();
        true
    }

    /// Remove a library root together with its tracks (and playlist entries)
    /// that are not covered by another remaining root. Returns removed track ids.
    pub fn remove_root(&mut self, root: &Path) -> Vec<u64> {
        let key = if is_remote_or_fuse_path(root) {
            root.to_path_buf()
        } else {
            path_key(root)
        };
        let Some(pos) = self.roots.iter().position(|r| r == &key || r == root) else {
            return Vec::new();
        };
        let removed_root = self.roots.remove(pos);
        self.remote_roots.remove(&removed_root);
        self.invalidate_caches();
        let remaining = self.roots.clone();
        let mut removed_ids = Vec::new();
        self.tracks.retain(|track| {
            let Some(path) = track.path.as_deref() else {
                return true;
            };
            let source = track.playlist_path.as_deref().unwrap_or(path);
            let under_removed =
                path_under_root(path, &removed_root) || path_under_root(source, &removed_root);
            let under_remaining = remaining
                .iter()
                .any(|r| path_under_root(path, r) || path_under_root(source, r));
            if under_removed && !under_remaining {
                removed_ids.push(track.id);
                false
            } else {
                true
            }
        });
        if !removed_ids.is_empty() {
            let removed_set: BTreeSet<u64> = removed_ids.iter().copied().collect();
            for playlist in &mut self.playlists {
                playlist.track_ids.retain(|id| !removed_set.contains(id));
            }
        }
        self.rebuild_folder_tree();
        removed_ids
    }

    /// Rebuild the cached folder/file hierarchy from `roots` and `tracks`.
    ///
    /// Tracks below a root become nested `FolderNode` children; tracks outside
    /// any root (demo tracks, individually dropped files) are grouped by their
    /// parent directory as top-level nodes so they stay visible in "Folders".
    pub fn rebuild_folder_tree(&mut self) {
        self.invalidate_caches();
        let roots = self.roots.clone();
        let mut tree: Vec<FolderNode> = Vec::new();
        let mut assigned: BTreeSet<usize> = BTreeSet::new();

        for root in &roots {
            let mut node = FolderNode {
                name: folder_display_name(root),
                path: root.clone(),
                dirs: Vec::new(),
                files: Vec::new(),
            };
            for (idx, track) in self.tracks.iter().enumerate() {
                let Some(path) = track.path.as_deref() else {
                    continue;
                };
                let Some(rel) = relative_under_root(path, root) else {
                    continue;
                };
                if rel.as_os_str().is_empty() {
                    continue;
                }
                let display_name = folder_track_name(track, path);
                insert_into_folder(&mut node, root, &rel, path, display_name, track.id);
                assigned.insert(idx);
            }
            sort_folder_node(&mut node);
            tree.push(node);
        }

        let mut outside: BTreeMap<PathBuf, Vec<(String, PathBuf, u64)>> = BTreeMap::new();
        for (idx, track) in self.tracks.iter().enumerate() {
            if assigned.contains(&idx) {
                continue;
            }
            let Some(path) = track.path.as_deref() else {
                continue;
            };
            let Some(parent) = path.parent() else {
                continue;
            };
            let name = folder_track_name(track, path);
            outside.entry(parent.to_path_buf()).or_default().push((
                name,
                path.to_path_buf(),
                track.id,
            ));
        }
        for (parent, mut files) in outside {
            files.sort_by(|a, b| {
                natural_cmp(&a.0.to_lowercase(), &b.0.to_lowercase())
                    .then_with(|| natural_cmp(&a.0, &b.0))
                    .then_with(|| a.2.cmp(&b.2))
            });
            tree.push(FolderNode {
                name: folder_display_name(&parent),
                path: parent,
                dirs: Vec::new(),
                files: files
                    .into_iter()
                    .map(|(name, path, track_id)| FolderFile {
                        name,
                        path,
                        track_id,
                    })
                    .collect(),
            });
        }

        tree.sort_by(|a, b| {
            natural_cmp(&a.name.to_lowercase(), &b.name.to_lowercase())
                .then_with(|| natural_cmp(&a.name, &b.name))
                .then_with(|| a.path.cmp(&b.path))
        });
        self.folder_tree = tree;
    }

    /// Tracks grouped by their containing directory.
    ///
    /// Grouping uses the OS path (not metadata), and tracks inside a folder
    /// are ordered by a Unicode-aware natural comparison of their file names.
    /// This keeps Cyrillic and CJK folders/playlists in a stable order.
    pub fn folders(&self) -> &[FolderGroup] {
        self.folders_cache.get_or_init(|| self.compute_folders())
    }

    fn compute_folders(&self) -> Vec<FolderGroup> {
        let mut grouped: BTreeMap<PathBuf, Vec<&Track>> = BTreeMap::new();
        for track in &self.tracks {
            let Some(path) = track.path.as_deref() else {
                continue;
            };
            let Some(parent) = path.parent() else {
                continue;
            };
            grouped.entry(parent.to_path_buf()).or_default().push(track);
        }

        let mut folders: Vec<FolderGroup> = grouped
            .into_iter()
            .map(|(path, mut tracks)| {
                tracks.sort_by(|a, b| {
                    let an = a
                        .path
                        .as_deref()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let bn = b
                        .path
                        .as_deref()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    natural_cmp(&an, &bn)
                        .then_with(|| a.track_no.cmp(&b.track_no))
                        .then_with(|| a.title.cmp(&b.title))
                        .then_with(|| a.start_secs.total_cmp(&b.start_secs))
                        .then_with(|| a.id.cmp(&b.id))
                });
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().trim().to_string())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| path.display().to_string());
                FolderGroup {
                    path,
                    name,
                    track_ids: tracks.iter().map(|t| t.id).collect(),
                    total_duration: tracks.iter().map(|t| t.duration).sum(),
                    hires: tracks.iter().any(|t| t.is_hires()),
                }
            })
            .collect();

        folders.sort_by(|a, b| {
            natural_cmp(
                &a.path.to_string_lossy().to_lowercase(),
                &b.path.to_string_lossy().to_lowercase(),
            )
            .then_with(|| a.path.cmp(&b.path))
        });
        folders
    }

    /// Queue for folder playback with automatic switching to the next folder.
    ///
    /// The queue starts at `start_folder` (and optionally at `start_track` in
    /// that folder) and continues through the following folders in sorted
    /// order. Folder playback does not depend on artist/genre tags, so files
    /// with Cyrillic or CJK metadata still advance reliably.
    pub fn folder_playback_queue(&self, start_folder: &Path, start_track: Option<u64>) -> Vec<u64> {
        let folders = self.folders();
        if folders.is_empty() {
            return Vec::new();
        }
        let start_idx = folders
            .iter()
            .position(|f| f.path == start_folder)
            .unwrap_or(0);
        let mut queue = Vec::new();
        for (idx, folder) in folders.iter().enumerate().skip(start_idx) {
            let mut ids = folder.track_ids.clone();
            if idx == start_idx {
                if let Some(track_id) = start_track {
                    if let Some(pos) = ids.iter().position(|id| *id == track_id) {
                        ids = ids[pos..].to_vec();
                    }
                }
            }
            queue.extend(ids);
        }
        queue
    }

    /// Dynamic playlists generated from artist and genre metadata.
    pub fn smart_playlists(&self) -> &[SmartPlaylist] {
        self.smart_cache
            .get_or_init(|| self.compute_smart_playlists())
    }

    fn compute_smart_playlists(&self) -> Vec<SmartPlaylist> {
        let mut out: Vec<SmartPlaylist> = Vec::new();
        let mut artists: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        let mut genres: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        for track in &self.tracks {
            let artist = track.artist.trim();
            if !artist.is_empty() && artist != DEFAULT_ARTIST {
                artists
                    .entry(artist.to_string())
                    .or_default()
                    .push(track.id);
            }
            let genre = track.genre.trim();
            if !genre.is_empty() && genre != DEFAULT_GENRE {
                genres.entry(genre.to_string()).or_default().push(track.id);
            }
        }
        for (key, track_ids) in artists {
            out.push(SmartPlaylist {
                kind: SmartKind::Artist,
                name: tr!("smart.artist_title", key = key),
                description: crate::i18n::t("smart.artist_description").to_string(),
                seed: seed_from_text(&format!("smart-artist|{key}")),
                key,
                track_ids,
            });
        }
        for (key, track_ids) in genres {
            out.push(SmartPlaylist {
                kind: SmartKind::Genre,
                name: tr!("smart.genre_title", key = key),
                description: crate::i18n::t("smart.genre_description").to_string(),
                seed: seed_from_text(&format!("smart-genre|{key}")),
                key,
                track_ids,
            });
        }
        out
    }
}

#[derive(Clone, Debug, Default)]
pub struct ScanReport {
    pub tracks: Vec<Track>,     // freshly scanned/new/changed tracks
    pub scanned_files: usize,   // supported audio files found
    pub unchanged_files: usize, // skipped tag reads because path+size+mtime matched
    pub skipped_files: usize,   // unsupported/corrupt/unreadable
    pub dsd_found: usize,       // .dsf/.dff files seen
    pub from_dirs: usize,
    pub seen_paths: HashSet<PathBuf>,
    pub complete_roots: Vec<PathBuf>,
    pub incomplete_roots: Vec<PathBuf>,
    pub incomplete_playlists: HashSet<PathBuf>,
    pub cancelled: bool,
}

impl ScanReport {
    pub(crate) fn has_scan_result(&self) -> bool {
        !self.cancelled
            && (!self.tracks.is_empty()
                || self.unchanged_files > 0
                || !self.complete_roots.is_empty())
    }
    pub fn merge(&mut self, other: ScanReport) {
        self.tracks.extend(other.tracks);
        self.scanned_files += other.scanned_files;
        self.unchanged_files += other.unchanged_files;
        self.incomplete_playlists.extend(other.incomplete_playlists);
        self.skipped_files += other.skipped_files;
        self.dsd_found += other.dsd_found;
        self.from_dirs += other.from_dirs;
        self.seen_paths.extend(other.seen_paths);
        self.complete_roots.extend(other.complete_roots);
        self.incomplete_roots.extend(other.incomplete_roots);
        self.cancelled |= other.cancelled;
    }
}

#[derive(Default)]
struct WorkerResult {
    incomplete_playlists: HashSet<PathBuf>,
    tracks: Vec<Track>,
    scanned_files: usize,
    unchanged_files: usize,
    skipped_files: usize,
    dsd_found: usize,
}

impl WorkerResult {
    fn merge(&mut self, other: WorkerResult) {
        self.tracks.extend(other.tracks);
        self.scanned_files += other.scanned_files;
        self.unchanged_files += other.unchanged_files;
        self.incomplete_playlists.extend(other.incomplete_playlists);
        self.skipped_files += other.skipped_files;
        self.dsd_found += other.dsd_found;
    }
}

#[cfg(target_os = "linux")]
fn unescape_mount_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let ok = bytes[i + 1..i + 4]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b));
            if ok {
                let val = (bytes[i + 1] - b'0') as u32 * 64
                    + (bytes[i + 2] - b'0') as u32 * 8
                    + (bytes[i + 3] - b'0') as u32;
                if let Some(ch) = char::from_u32(val) {
                    out.push(ch);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

#[cfg(target_os = "linux")]
fn mount_fstype_for(path: &Path) -> Option<String> {
    let target = path.to_string_lossy();
    let info = fs::read_to_string("/proc/self/mountinfo").ok()?;
    let mut best: Option<(usize, String)> = None;
    for line in info.lines() {
        let Some((pre, post)) = line.split_once(" - ") else {
            continue;
        };
        let pre_fields: Vec<&str> = pre.split_whitespace().collect();
        let post_fields: Vec<&str> = post.split_whitespace().collect();
        let Some(mount_raw) = pre_fields.get(4) else {
            continue;
        };
        let mount_point = unescape_mount_path(mount_raw);
        let fstype = post_fields.first().copied().unwrap_or("");
        let under = target.as_ref() == mount_point
            || target
                .strip_prefix(&mount_point)
                .is_some_and(|rest| rest.starts_with('/'));
        if under
            && best
                .as_ref()
                .is_none_or(|(len, _)| mount_point.len() > *len)
        {
            best = Some((mount_point.len(), fstype.to_string()));
        }
    }
    best.map(|(_, fstype)| fstype)
}

pub(crate) fn is_remote_or_fuse_path(path: &Path) -> bool {
    #[cfg(windows)]
    if let Some(remote) = shoal::windows_remote_path(path) {
        return remote;
    }
    let text = path.to_string_lossy();
    let lower = text.to_ascii_lowercase();
    const NETWORK_SCHEMES: &[&str] = &[
        "smb://",
        "cifs://",
        "ftp://",
        "ftps://",
        "sftp://",
        "ssh://",
        "nfs://",
        "afp://",
        "dav://",
        "davs://",
        "webdav://",
        "webdavs://",
    ];
    if NETWORK_SCHEMES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        || text.contains("kio-fuse")
        || text.contains("/gvfs/")
        || (text.contains("/run/user/") && text.contains("/kio-fuse-"))
        || text.starts_with("\\\\")
        || text.starts_with("//")
        || text.starts_with("/net/")
    {
        return true;
    }
    #[cfg(target_os = "macos")]
    if text.starts_with("/Volumes/") {
        return true;
    }
    #[cfg(target_os = "linux")]
    if let Some(fstype) = mount_fstype_for(path) {
        let ft = fstype.to_ascii_lowercase();
        if ft.starts_with("fuse")
            || ft.starts_with("nfs")
            || matches!(
                ft.as_str(),
                "autofs"
                    | "cifs"
                    | "smb3"
                    | "sshfs"
                    | "davfs"
                    | "9p"
                    | "ceph"
                    | "glusterfs"
                    | "webdav"
                    | "afs"
            )
        {
            return true;
        }
    }
    false
}

fn scan_worker_count_for(file_count: usize, remote: bool) -> usize {
    if file_count == 0 {
        return 0;
    }
    if remote {
        // NAS/SMB/FUSE/NFS: old disks and network shares are hurt by many
        // parallel lookups. Default to one sequential reader; users who know
        // their share can handle it may opt into more with an env override.
        let remote_workers = std::env::var("SHOAL_SCAN_REMOTE_THREADS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|v| *v > 0 && *v <= 8)
            .unwrap_or(1);
        return file_count.min(remote_workers).max(1);
    }
    scan_worker_count(file_count)
}

fn scan_worker_count(file_count: usize) -> usize {
    if file_count == 0 {
        return 0;
    }
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 64);
    // Two workers per core hide file-open/tag-read I/O latency while keeping
    // the CPU-bound metadata parsing busy on every core.
    let cpus = std::env::var("SHOAL_SCAN_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(cpus.saturating_mul(2));
    cpus.min(64).min(file_count).max(1)
}

#[derive(Clone, Debug, Default)]
pub struct ScanUpdate {
    pub identities_added: bool,
    pub added_ids: Vec<u64>,
    pub updated_ids: Vec<u64>,
    pub moved_ids: Vec<u64>,
    pub removed_ids: Vec<u64>,
    pub had_demo: bool,
}

/// Shared live progress for a background scan (collected atomics, no locks).
#[derive(Debug, Default)]
struct ScanProgressInner {
    storage_idle_since: std::sync::Mutex<Option<Instant>>,
    activity: std::sync::atomic::AtomicU64,
    preparing: AtomicBool,
    discovered: AtomicUsize,
    total: AtomicUsize,
    processed: AtomicUsize,
}

#[derive(Clone, Debug, Default)]
pub struct ScanProgress {
    inner: Arc<ScanProgressInner>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanProgressSnapshot {
    pub preparing: bool,
    pub discovered: usize,
    pub total: usize,
    pub processed: usize,
}

fn remote_stalled(cold: bool, idle: Duration) -> bool {
    idle >= if cold {
        crate::media_io::WAKE
    } else {
        Duration::from_secs(10)
    }
}

#[test]
fn remote_scan_grants_extra_time_only_until_progress() {
    assert!(!remote_stalled(true, Duration::from_secs(25)));
    assert!(remote_stalled(true, Duration::from_secs(45)));
    assert!(remote_stalled(false, Duration::from_secs(10)));
}

#[test]
fn scan_activity_counts_non_audio_tree_entries() {
    let progress = ScanProgress::new();
    progress.begin_collection();
    assert_eq!(progress.activity(), 0);
    progress.note_activity();
    progress.note_activity();
    assert_eq!(progress.activity(), 2);
    assert_eq!(progress.snapshot().discovered, 0);
    progress.begin_collection();
    assert_eq!(progress.activity(), 0);
}

impl ScanProgress {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> ScanProgressSnapshot {
        ScanProgressSnapshot {
            preparing: self.inner.preparing.load(AtomicOrdering::Relaxed),
            discovered: self.inner.discovered.load(AtomicOrdering::Relaxed),
            total: self.inner.total.load(AtomicOrdering::Relaxed),
            processed: self.inner.processed.load(AtomicOrdering::Relaxed),
        }
    }

    pub(crate) fn storage_idle_since(&self) -> Option<Instant> {
        *self
            .inner
            .storage_idle_since
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }
    fn set_idle_since(&self, since: Option<Instant>) {
        *self
            .inner
            .storage_idle_since
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = since;
    }
    pub(crate) fn activity(&self) -> u64 {
        self.inner.activity.load(AtomicOrdering::Relaxed)
    }
    pub(crate) fn note_activity(&self) {
        self.inner.activity.fetch_add(1, AtomicOrdering::Relaxed);
    }
    fn begin_collection(&self) {
        self.set_idle_since(None);
        self.inner.activity.store(0, AtomicOrdering::Relaxed);
        self.inner.preparing.store(true, AtomicOrdering::Relaxed);
        self.inner.discovered.store(0, AtomicOrdering::Relaxed);
        self.inner.total.store(0, AtomicOrdering::Relaxed);
        self.inner.processed.store(0, AtomicOrdering::Relaxed);
    }

    fn note_discovered(&self) {
        self.inner.discovered.fetch_add(1, AtomicOrdering::Relaxed);
    }

    fn begin_processing(&self, total: usize) {
        self.inner.total.store(total, AtomicOrdering::Relaxed);
        self.inner.preparing.store(false, AtomicOrdering::Relaxed);
    }

    fn add_processed(&self, count: usize) {
        if count > 0 {
            self.inner
                .processed
                .fetch_add(count, AtomicOrdering::Relaxed);
            self.note_activity();
        }
    }
}

/// Scan a single audio file or a directory recursively for audio metadata.
#[cfg(test)]
pub fn scan_path(path: &Path) -> ScanReport {
    let known = HashMap::new();
    scan_path_incremental(path, &known, None)
}

/// Incremental scan: files whose path, size and mtime match `known` are not
/// re-read with lofty; their paths are still reported in `seen_paths`.
#[cfg(test)]
pub fn scan_path_incremental(
    path: &Path,
    known: &HashMap<PathBuf, FileStamp>,
    cancel: Option<&AtomicBool>,
) -> ScanReport {
    scan_paths_incremental(&[path.to_path_buf()], known, cancel, None)
}

struct RemoteCollect {
    is_dir: bool,
    complete: bool,
    files: Vec<PathBuf>,
    seen_paths: HashSet<PathBuf>,
    cancelled: bool,
}

/// Must run on a helper thread: every filesystem call on a FUSE/SMB root can
/// block indefinitely if the remote mount is unresponsive.
fn collect_remote_root(
    path: &Path,
    progress: Option<ScanProgress>,
    stop: &AtomicBool,
) -> Result<RemoteCollect, ()> {
    let metadata = match crate::media_io::open_with_retry(
        || fs::metadata(path),
        || stop.load(AtomicOrdering::Relaxed),
    ) {
        Ok(meta) => meta,
        Err(_) => return Err(()),
    };
    if metadata.is_file() {
        let mut files = Vec::new();
        let mut seen_paths = HashSet::new();
        if let Some(ext) = extension_lower(path) {
            if is_scan_supported_extension(&ext) {
                if let Some(progress) = &progress {
                    progress.note_discovered();
                }
                seen_paths.insert(path.to_path_buf());
                files.push(path.to_path_buf());
            }
        }
        return Ok(RemoteCollect {
            is_dir: false,
            complete: true,
            files,
            seen_paths,
            cancelled: false,
        });
    }
    if !metadata.is_dir() {
        return Err(());
    }
    let mut report = ScanReport::default();
    let mut files = Vec::new();
    let mut files_seen = 0usize;
    let complete = collect_files(
        path,
        0,
        &mut files,
        &mut files_seen,
        &mut report,
        Some(stop),
        progress.as_ref(),
    );
    Ok(RemoteCollect {
        is_dir: true,
        complete,
        files,
        seen_paths: report.seen_paths,
        cancelled: report.cancelled,
    })
}

fn run_remote_worker(
    files: Arc<Vec<PathBuf>>,
    known: Arc<HashMap<PathBuf, FileStamp>>,
    stop: Arc<AtomicBool>,
    progress: Option<ScanProgress>,
    next: Arc<AtomicUsize>,
) -> WorkerResult {
    let mut local = WorkerResult::default();
    const CHUNK: usize = 8;
    loop {
        if stop.load(AtomicOrdering::Relaxed) {
            break;
        }
        let start = next.fetch_add(CHUNK, AtomicOrdering::Relaxed);
        if start >= files.len() {
            break;
        }
        let end = (start + CHUNK).min(files.len());
        let mut processed = 0usize;
        for path in &files[start..end] {
            if stop.load(AtomicOrdering::Relaxed) {
                break;
            }
            if let Some(progress) = &progress {
                progress.note_activity();
            }
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                scan_file(path, known.as_ref(), Some(&stop))
            }));
            match outcome {
                Ok(file_scan) => {
                    local.scanned_files += 1;
                    if file_scan.dsd {
                        local.dsd_found += 1;
                    }
                    if file_scan.unchanged {
                        local.unchanged_files += 1;
                    } else if file_scan.skipped {
                        local.skipped_files += 1;
                    }
                    local
                        .incomplete_playlists
                        .extend(file_scan.incomplete_playlists);
                    local.tracks.extend(file_scan.tracks);
                }
                Err(_) => {
                    local.scanned_files += 1;
                    local.skipped_files += 1;
                    local.incomplete_playlists.insert(path.clone());
                    eprintln!("Shoal: tag reader panic on {}", path.display());
                }
            }
            processed += 1;
        }
        if let Some(progress) = &progress {
            progress.add_processed(processed);
        }
    }
    local
}

/// Incremental scan for several roots with one shared progress counter.
pub fn scan_paths_incremental(
    paths: &[PathBuf],
    known: &HashMap<PathBuf, FileStamp>,
    cancel: Option<&AtomicBool>,
    progress: Option<&ScanProgress>,
) -> ScanReport {
    let mut report = ScanReport::default();
    if let Some(progress) = progress {
        progress.begin_collection();
    }
    let cancelled = || cancel.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed));
    if cancelled() {
        report.cancelled = true;
        if let Some(progress) = progress {
            progress.begin_processing(0);
        }
        return report;
    }

    struct RootPlan {
        root: PathBuf,
        is_dir: bool,
        complete: bool,
        remote: bool,
        files: Vec<PathBuf>,
    }
    let mut plans: Vec<RootPlan> = Vec::new();
    let mut files_seen = 0usize;
    let mut ordered_paths: Vec<&PathBuf> = Vec::with_capacity(paths.len());
    ordered_paths.extend(paths.iter().filter(|path| !is_remote_or_fuse_path(path)));
    ordered_paths.extend(paths.iter().filter(|path| is_remote_or_fuse_path(path)));
    for path in ordered_paths {
        if cancelled() {
            report.cancelled = true;
            break;
        }
        let remote = is_remote_or_fuse_path(path);
        if remote {
            let (tx, rx) = mpsc::channel::<Result<RemoteCollect, ()>>();
            let probe_path = path.clone();
            let probe_progress = progress.cloned();
            let stop = Arc::new(AtomicBool::new(false));
            let probe_stop = stop.clone();
            let _ = std::thread::Builder::new()
                .name("Shoal scan remote collect".into())
                .spawn(move || {
                    let result = collect_remote_root(&probe_path, probe_progress, &probe_stop);
                    let _ = tx.send(result);
                });
            let mut cold = true;
            let mut last_seen_activity = progress.map(|p| p.activity()).unwrap_or(0);
            let mut last_activity = Instant::now();
            let mut collected: Option<RemoteCollect> = None;
            loop {
                if cancelled() {
                    report.cancelled = true;
                    break;
                }
                match rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(Ok(collected_root)) => {
                        collected = Some(collected_root);
                        break;
                    }
                    Ok(Err(_)) => {
                        report.incomplete_roots.push(path.clone());
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        let activity = progress.map(|p| p.activity()).unwrap_or(0);
                        if activity != last_seen_activity {
                            cold = false;
                            last_seen_activity = activity;
                            last_activity = Instant::now();
                        }
                        if let Some(p) = progress {
                            p.set_idle_since(Some(last_activity));
                        }
                        if remote_stalled(cold, last_activity.elapsed()) {
                            report.incomplete_roots.push(path.clone());
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        report.incomplete_roots.push(path.clone());
                        break;
                    }
                }
            }
            stop.store(true, AtomicOrdering::Relaxed);
            if let Some(p) = progress {
                p.set_idle_since(None);
            }
            if report.cancelled {
                break;
            }
            let Some(collected) = collected else {
                continue;
            };
            report.seen_paths.extend(collected.seen_paths);
            report.cancelled |= collected.cancelled;
            plans.push(RootPlan {
                root: path.clone(),
                is_dir: collected.is_dir,
                complete: collected.complete && !collected.cancelled,
                remote: true,
                files: collected.files,
            });
            continue;
        }
        let metadata = match fs::metadata(path) {
            Ok(meta) => meta,
            Err(_) => {
                report.incomplete_roots.push(path.clone());
                continue;
            }
        };
        if metadata.is_file() {
            let mut files = Vec::new();
            if let Some(ext) = extension_lower(path) {
                if is_scan_supported_extension(&ext) {
                    if let Some(progress) = progress {
                        progress.note_discovered();
                    }
                    report.seen_paths.insert(path.clone());
                    files.push(path.clone());
                }
            }
            plans.push(RootPlan {
                root: path.clone(),
                is_dir: false,
                complete: true,
                remote,
                files,
            });
        } else if metadata.is_dir() {
            let mut files = Vec::new();
            let complete = collect_files(
                path,
                0,
                &mut files,
                &mut files_seen,
                &mut report,
                cancel,
                progress,
            );
            plans.push(RootPlan {
                root: path_key(path),
                is_dir: true,
                complete,
                remote,
                files,
            });
        }
    }

    let total: usize = plans.iter().map(|plan| plan.files.len()).sum();
    if let Some(progress) = progress {
        progress.begin_processing(total);
    }
    // Collect all supported files up front so one worker pool can use every
    // available core across roots; keep plan boundaries for folder pruning.
    let mut had_dir = false;
    for plan in &plans {
        if plan.is_dir {
            had_dir = true;
        }
    }
    for mut plan in plans {
        if report.cancelled {
            break;
        }
        let root_has_files = !plan.files.is_empty();
        if plan.is_dir && root_has_files {
            report.from_dirs += 1;
        } else if !plan.is_dir && plan.complete && !report.cancelled {
            report.complete_roots.push(plan.root.clone());
        }
        let mut worker_merged = WorkerResult::default();
        let worker_count = scan_worker_count_for(plan.files.len(), plan.remote);
        let mut remote_abandoned = false;
        if worker_count > 0 && plan.remote {
            let files_arc = Arc::new(std::mem::take(&mut plan.files));
            let known_arc = Arc::new(known.clone());
            let next = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let (tx, rx) = mpsc::channel::<WorkerResult>();
            for _ in 0..worker_count {
                let files = files_arc.clone();
                let known = known_arc.clone();
                let next = next.clone();
                let stop = stop.clone();
                let progress = progress.cloned();
                let tx = tx.clone();
                let _ = std::thread::Builder::new()
                    .name("Shoal scan remote".into())
                    .spawn(move || {
                        let local = run_remote_worker(files, known, stop, progress, next);
                        let _ = tx.send(local);
                    });
            }
            drop(tx);
            let mut received = 0usize;
            let mut cold = true;
            let mut last_seen_activity = progress.map(|p| p.activity()).unwrap_or(0);
            let mut last_activity = Instant::now();
            while received < worker_count {
                if cancelled() {
                    report.cancelled = true;
                    stop.store(true, AtomicOrdering::Relaxed);
                    remote_abandoned = true;
                    break;
                }
                match rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(local) => {
                        cold = false;
                        if let Some(p) = progress {
                            p.set_idle_since(None);
                        }
                        received += 1;
                        worker_merged.merge(local);
                        last_activity = Instant::now();
                        last_seen_activity = progress.map(|p| p.activity()).unwrap_or(0);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        let activity = progress.map(|p| p.activity()).unwrap_or(0);
                        if activity != last_seen_activity {
                            cold = false;
                            last_seen_activity = activity;
                            last_activity = Instant::now();
                        }
                        if let Some(p) = progress {
                            p.set_idle_since(Some(last_activity));
                        }
                        if remote_stalled(cold, last_activity.elapsed()) {
                            stop.store(true, AtomicOrdering::Relaxed);
                            remote_abandoned = true;
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        remote_abandoned = true;
                        break;
                    }
                }
            }
            if let Some(p) = progress {
                p.set_idle_since(None);
            }
            if remote_abandoned && !report.cancelled {
                plan.complete = false;
            }
        } else if worker_count > 0 {
            let files = &plan.files;
            let next_index = AtomicUsize::new(0);
            let mut merged_workers: Vec<WorkerResult> = Vec::with_capacity(worker_count);
            std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(worker_count);
                for _ in 0..worker_count {
                    let files_ref: &[PathBuf] = files.as_slice();
                    let known_ref = known;
                    let cancel_ref = cancel;
                    let progress_ref = progress;
                    let next_ref = &next_index;
                    handles.push(scope.spawn(move || {
                        let mut local = WorkerResult::default();
                        // Batch work-list and progress atomics to avoid per-file
                        // cache-line contention across workers; the UI still updates
                        // every few files.
                        const CHUNK: usize = 8;
                        loop {
                            if cancel_ref.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed)) {
                                break;
                            }
                            let start = next_ref.fetch_add(CHUNK, AtomicOrdering::Relaxed);
                            if start >= files_ref.len() {
                                break;
                            }
                            let end = (start + CHUNK).min(files_ref.len());
                            let mut processed = 0usize;
                            for path in &files_ref[start..end] {
                                if cancel_ref.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed))
                                {
                                    break;
                                }
                                let outcome =
                                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                        scan_file(path, known_ref, cancel_ref)
                                    }));
                                match outcome {
                                    Ok(file_scan) => {
                                        local.scanned_files += 1;
                                        if file_scan.dsd {
                                            local.dsd_found += 1;
                                        }
                                        if file_scan.unchanged {
                                            local.unchanged_files += 1;
                                        } else if file_scan.skipped {
                                            local.skipped_files += 1;
                                        }
                                        local
                                            .incomplete_playlists
                                            .extend(file_scan.incomplete_playlists);
                                        local.tracks.extend(file_scan.tracks);
                                    }
                                    Err(_) => {
                                        local.scanned_files += 1;
                                        local.skipped_files += 1;
                                        local.incomplete_playlists.insert(path.clone());
                                        eprintln!("Shoal: tag reader panic on {}", path.display());
                                    }
                                }
                                processed += 1;
                            }
                            if let Some(progress) = progress_ref {
                                progress.add_processed(processed);
                            }
                        }
                        local
                    }));
                }
                for handle in handles {
                    if let Ok(local) = handle.join() {
                        merged_workers.push(local);
                    }
                }
            });
            for local in merged_workers {
                worker_merged.merge(local);
            }
        }
        report
            .incomplete_playlists
            .extend(worker_merged.incomplete_playlists);
        report.tracks.extend(worker_merged.tracks);
        report.scanned_files += worker_merged.scanned_files;
        report.unchanged_files += worker_merged.unchanged_files;
        report.skipped_files += worker_merged.skipped_files;
        report.dsd_found += worker_merged.dsd_found;
        if cancelled() {
            report.cancelled = true;
        }
        if plan.is_dir {
            if plan.complete && !report.cancelled && (!plan.remote || root_has_files) {
                report.complete_roots.push(plan.root);
            } else {
                report.incomplete_roots.push(plan.root);
            }
        }
        if report.cancelled {
            break;
        }
    }
    if cancelled() {
        report.cancelled = true;
    }
    postprocess_playlist_tracks(&mut report.tracks);
    if had_dir && !report.cancelled {
        report.tracks.sort_by(|a, b| compare_scanned_tracks(a, b));
    }
    report
}

/// Expand a leading `~` or `~/` using HOME (fallback USERPROFILE).
pub fn expand_tilde(input: &str) -> PathBuf {
    let trimmed = input.trim();
    if trimmed == "~" {
        if let Some(home) = home_dir() {
            return home;
        }
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        if let Some(home) = home_dir() {
            return if rest.is_empty() {
                home
            } else {
                home.join(rest)
            };
        }
    }
    PathBuf::from(trimmed)
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn demo_track(
    id: u64,
    title: &str,
    artist: &str,
    album: &str,
    genre: &str,
    year: u16,
    track_no: u16,
    duration: f64,
    sample_rate: u32,
    bit_depth: u8,
    channels: u8,
    format: &str,
    bitrate_kbps: u32,
    favorite: bool,
    color_seed: u32,
) -> Track {
    Track {
        id,
        title: title.to_string(),
        artist: artist.to_string(),
        album: album.to_string(),
        genre: genre.to_string(),
        year,
        track_no,
        duration,
        sample_rate,
        bit_depth,
        channels,
        format: format.to_string(),
        lossless: None,
        bitrate_kbps,
        path: None,
        start_secs: 0.0,
        playlist_path: None,
        art: None,
        is_demo: true,
        favorite,
        color_seed,
        loudness_lufs: None,
        peak_level: None,
        file_size: 0,
        file_mtime_secs: 0,
        file_mtime_nanos: 0,
        file_identity: None,
        ..Default::default()
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn format_decimal(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    if (rounded - rounded.round()).abs() < 1e-9 {
        format!("{}", rounded.round() as i64)
    } else {
        format!("{:.1}", rounded).replace('.', crate::i18n::decimal_point())
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn seed_from_text(text: &str) -> u32 {
    (fnv1a(text.as_bytes()) % 100_000) as u32 + 1
}

fn path_key(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn path_under_root(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

fn relative_under_root(path: &Path, root: &Path) -> Option<PathBuf> {
    path.strip_prefix(root).ok().map(Path::to_path_buf)
}

fn folder_display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}

fn folder_track_name(track: &Track, path: &Path) -> String {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let Some(playlist_path) = track.playlist_path.as_deref() else {
        return file_name;
    };
    if !track.is_cue_track() && playlist_path.parent() != path.parent() {
        return file_name;
    }
    let title = track.title.trim();
    if title.is_empty() || title == DEFAULT_TITLE {
        return file_name;
    }
    if track.track_no > 0 {
        format!("{:02} - {title}", track.track_no)
    } else {
        title.to_string()
    }
}

fn insert_into_folder(
    node: &mut FolderNode,
    root: &Path,
    rel: &Path,
    abs_path: &Path,
    menu_name: String,
    track_id: u64,
) {
    let components: Vec<_> = rel.components().collect();
    let Some((_file_comp, dir_comps)) = components.split_last() else {
        return;
    };
    if dir_comps.is_empty() {
        node.files.push(FolderFile {
            name: menu_name,
            path: abs_path.to_path_buf(),
            track_id,
        });
        return;
    }

    let mut current = node;
    let mut current_path = root.to_path_buf();
    for comp in dir_comps {
        let name = comp.as_os_str().to_string_lossy().into_owned();
        if name.is_empty() {
            continue;
        }
        current_path.push(&name);
        let idx = match current.dirs.iter().position(|d| d.name == name) {
            Some(i) => i,
            None => {
                current.dirs.push(FolderNode {
                    name: name.clone(),
                    path: current_path.clone(),
                    dirs: Vec::new(),
                    files: Vec::new(),
                });
                current.dirs.len() - 1
            }
        };
        current = &mut current.dirs[idx];
    }
    current.files.push(FolderFile {
        name: menu_name,
        path: abs_path.to_path_buf(),
        track_id,
    });
}

fn sort_folder_node(node: &mut FolderNode) {
    node.dirs.sort_by(|a, b| {
        natural_cmp(&a.name.to_lowercase(), &b.name.to_lowercase())
            .then_with(|| natural_cmp(&a.name, &b.name))
            .then_with(|| a.path.cmp(&b.path))
    });
    node.files.sort_by(|a, b| {
        natural_cmp(&a.name.to_lowercase(), &b.name.to_lowercase())
            .then_with(|| natural_cmp(&a.name, &b.name))
            .then_with(|| a.track_id.cmp(&b.track_id))
    });
    for dir in &mut node.dirs {
        sort_folder_node(dir);
    }
}

fn extend_unique(dst: &mut Vec<u64>, src: &[u64]) {
    if src.is_empty() {
        return;
    }
    if dst.len().saturating_mul(src.len()) <= 1024 {
        for &id in src {
            if !dst.contains(&id) {
                dst.push(id);
            }
        }
        return;
    }
    let mut seen: BTreeSet<u64> = dst.iter().copied().collect();
    for &id in src {
        if seen.insert(id) {
            dst.push(id);
        }
    }
}

/// Ordering of tracks inside an album: track number (unknown = 0 last), title, id.
fn compare_track_order(a: &Track, b: &Track) -> Ordering {
    let disc = a.disc_no.max(1).cmp(&b.disc_no.max(1));
    if disc != Ordering::Equal {
        return disc;
    }
    match (a.track_no == 0, b.track_no == 0) {
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        _ => {}
    }
    a.track_no
        .cmp(&b.track_no)
        .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        .then_with(|| a.title.cmp(&b.title))
        .then_with(|| a.id.cmp(&b.id))
}

/// Deterministic scan ordering: album, track number (unknown last), title, path.
fn compare_scanned_tracks(a: &Track, b: &Track) -> Ordering {
    a.album
        .to_lowercase()
        .cmp(&b.album.to_lowercase())
        .then_with(|| a.album.cmp(&b.album))
        .then_with(|| a.disc_no.max(1).cmp(&b.disc_no.max(1)))
        .then_with(|| match (a.track_no == 0, b.track_no == 0) {
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            _ => a.track_no.cmp(&b.track_no),
        })
        .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        .then_with(|| a.title.cmp(&b.title))
        .then_with(|| a.artist.cmp(&b.artist))
        .then_with(|| a.path.cmp(&b.path))
}

fn dsd_format_name(sample_rate: u32) -> &'static str {
    match sample_rate {
        0 => "DSD",
        r if r <= 3_000_000 => "DSD64",
        r if r <= 6_000_000 => "DSD128",
        r if r <= 12_000_000 => "DSD256",
        r if r <= 24_000_000 => "DSD512",
        _ => "DSD1024",
    }
}

/// Natural comparison (case-insensitive, Unicode-aware, numeric runs compared
/// by value) used for folder lists and file names.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let fold = |s: &str| -> Vec<char> {
        s.chars()
            .flat_map(char::to_lowercase)
            // Russian ё sorts next to е, not after я as its code point would.
            .map(|c| if c == 'ё' { 'е' } else { c })
            .collect()
    };
    let ac = fold(a);
    let bc = fold(b);
    let (mut i, mut j) = (0usize, 0usize);
    while i < ac.len() && j < bc.len() {
        if ac[i].is_ascii_digit() && bc[j].is_ascii_digit() {
            let si = i;
            let sj = j;
            while i < ac.len() && ac[i].is_ascii_digit() {
                i += 1;
            }
            while j < bc.len() && bc[j].is_ascii_digit() {
                j += 1;
            }
            let an: String = ac[si..i].iter().skip_while(|c| **c == '0').collect();
            let bn: String = bc[sj..j].iter().skip_while(|c| **c == '0').collect();
            let ord = an
                .len()
                .cmp(&bn.len())
                .then_with(|| an.cmp(&bn))
                .then_with(|| (i - si).cmp(&(j - sj)));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let ord = ac[i].cmp(&bc[j]);
            if ord != Ordering::Equal {
                return ord;
            }
            i += 1;
            j += 1;
        }
    }
    ac.len().cmp(&bc.len()).then_with(|| a.cmp(b))
}

fn extension_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.trim().to_ascii_lowercase())
}

fn is_scan_supported_extension(ext: &str) -> bool {
    is_supported_extension(ext) || playlists::is_playlist_extension(ext)
}

#[allow(clippy::too_many_arguments)]
fn collect_files(
    dir: &Path,
    depth: u8,
    out: &mut Vec<PathBuf>,
    files_seen: &mut usize,
    report: &mut ScanReport,
    cancel: Option<&AtomicBool>,
    progress: Option<&ScanProgress>,
) -> bool {
    if cancel.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed)) {
        report.cancelled = true;
        return false;
    }
    if *files_seen >= MAX_SCAN_FILES {
        return false;
    }
    let read_dir = match crate::media_io::open_with_retry(
        || fs::read_dir(dir),
        || cancel.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed)),
    ) {
        Ok(rd) => rd,
        Err(_) => return false,
    };
    if let Some(progress) = progress {
        progress.note_activity();
    }
    let mut entries: Vec<fs::DirEntry> = Vec::new();
    for entry in read_dir {
        if let Some(progress) = progress {
            progress.note_activity();
        }
        match entry {
            Ok(entry) => entries.push(entry),
            Err(_) => return false,
        }
    }
    entries.sort_by_key(|entry| entry.file_name());

    let mut complete = true;
    let mut subdirs: Vec<PathBuf> = Vec::new();
    for entry in entries {
        if let Some(progress) = progress {
            progress.note_activity();
        }
        if cancel.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed)) {
            report.cancelled = true;
            return false;
        }
        if *files_seen >= MAX_SCAN_FILES {
            return false;
        }
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        // `DirEntry::file_type` does not follow symlinks, so symlinked
        // directories are never recursed into (avoids loops).
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => {
                complete = false;
                continue;
            }
        };
        if file_type.is_dir() {
            if depth < MAX_SCAN_DEPTH {
                subdirs.push(entry.path());
            } else {
                complete = false;
            }
        } else if file_type.is_file() {
            *files_seen += 1;
            let path = entry.path();
            if let Some(ext) = extension_lower(&path) {
                if is_scan_supported_extension(&ext) {
                    if let Some(progress) = progress {
                        progress.note_discovered();
                    }
                    report.seen_paths.insert(path.clone());
                    out.push(path);
                }
            }
        }
    }

    for subdir in subdirs {
        if cancel.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed)) {
            report.cancelled = true;
            return false;
        }
        if *files_seen >= MAX_SCAN_FILES {
            return false;
        }
        if !collect_files(
            &subdir,
            depth + 1,
            out,
            files_seen,
            report,
            cancel,
            progress,
        ) {
            complete = false;
            if report.cancelled {
                return false;
            }
        }
    }
    complete
}

#[derive(Default)]
struct FileScan {
    incomplete_playlists: HashSet<PathBuf>,
    tracks: Vec<Track>,
    dsd: bool,
    unchanged: bool,
    skipped: bool,
}

fn scan_file(
    path: &Path,
    known: &HashMap<PathBuf, FileStamp>,
    cancel: Option<&AtomicBool>,
) -> FileScan {
    let mut result = FileScan::default();
    let Some(ext) = extension_lower(path) else {
        return result;
    };
    if playlists::is_playlist_extension(&ext) {
        let mut scan = PlaylistScan::new(cancel);
        scan.visited.insert(path.to_path_buf());
        result.tracks = scan_playlist_file(path, &ext, &mut scan, 0);
        result.dsd = result.tracks.iter().any(|t| t.is_dsd());
        result.skipped = !scan.failed.is_empty();
        result.incomplete_playlists = scan.failed;
        return result;
    }
    if !is_supported_extension(&ext) {
        return result;
    }
    if ext == "dsf" || ext == "dff" {
        result.dsd = true;
    }
    let (stamp, metadata) = match fs::metadata(path) {
        Ok(meta) => (metadata_stamp(&meta), meta),
        Err(_) => {
            result.skipped = true;
            return result;
        }
    };
    if let Some(known_stamp) = known.get(path) {
        if *known_stamp == stamp {
            result.unchanged = true;
            return result;
        }
    }
    match read_track_with_stamp(path, &ext, stamp) {
        Some(mut track) => {
            track.file_identity = file_identity(path, &metadata);
            result.tracks.push(track);
        }
        None => result.skipped = true,
    }
    result
}

fn normalize_playlist_target(path: PathBuf) -> PathBuf {
    if is_remote_or_fuse_path(&path) {
        path
    } else {
        fs::canonicalize(&path).unwrap_or(path)
    }
}

// One budget for a playlist and its entire nested graph.
const PLAYLIST_BYTES: u64 = 4 * 1024 * 1024;
const PLAYLIST_ENTRIES: usize = 20_000;
struct PlaylistScan<'a> {
    cancel: Option<&'a AtomicBool>,
    visited: HashSet<PathBuf>,
    failed: HashSet<PathBuf>,
    audio: HashMap<PathBuf, Option<Track>>,
    remaining: usize,
    bytes: u64,
}
impl<'a> PlaylistScan<'a> {
    fn new(cancel: Option<&'a AtomicBool>) -> Self {
        Self {
            cancel,
            visited: HashSet::new(),
            failed: HashSet::new(),
            audio: HashMap::new(),
            remaining: PLAYLIST_ENTRIES,
            bytes: PLAYLIST_BYTES,
        }
    }
    fn cancelled(&self) -> bool {
        self.cancel
            .is_some_and(|flag| flag.load(AtomicOrdering::Relaxed))
    }
    fn text(&mut self, path: &Path) -> Option<String> {
        use std::io::Read;
        let mut bytes = Vec::new();
        if !fs::metadata(path).ok()?.is_file() {
            return None;
        }
        let mut input = fs::File::open(path).ok()?.take(self.bytes + 1);
        let read = input.read_to_end(&mut bytes);
        let available = self.bytes;
        self.bytes = self.bytes.saturating_sub(bytes.len() as u64);
        if read.is_err() || bytes.len() as u64 > available {
            return None;
        }
        Some(crate::settings::decode_list(path, &bytes))
    }
    fn audio(&mut self, path: &Path, ext: &str) -> Option<&Track> {
        self.audio
            .entry(path.to_owned())
            .or_insert_with(|| {
                let meta = fs::metadata(path).ok()?;
                if !meta.is_file() {
                    return None;
                }
                let mut track = read_track_with_stamp(path, ext, metadata_stamp(&meta))?;
                track.file_identity = file_identity(path, &meta);
                Some(track)
            })
            .as_ref()
    }
}

fn scan_playlist_file(
    path: &Path,
    ext: &str,
    scan: &mut PlaylistScan<'_>,
    depth: u8,
) -> Vec<Track> {
    match expand_playlist(path, ext, scan, depth) {
        Some(tracks) => tracks,
        None => {
            scan.failed.insert(path.to_owned());
            Vec::new()
        }
    }
}
fn expand_playlist(
    path: &Path,
    ext: &str,
    scan: &mut PlaylistScan<'_>,
    depth: u8,
) -> Option<Vec<Track>> {
    if depth > 8 || scan.cancelled() {
        return None;
    }
    let text = scan.text(path)?;
    if !playlists::within_budget(ext, &text, scan.remaining) {
        return None;
    }
    if playlists::is_cue_extension(ext) {
        return scan_cue_file(path, &text, scan);
    }
    let entries = playlists::parse_playlist(path, &text);
    scan.remaining = scan.remaining.checked_sub(entries.len())?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        if scan.cancelled() {
            return None;
        }
        if !seen.insert(entry.path.clone()) {
            continue;
        }
        let target = normalize_playlist_target(entry.path);
        let Some(ext) = extension_lower(&target) else {
            continue;
        };
        if playlists::is_playlist_extension(&ext) {
            if scan.visited.insert(target.clone()) {
                out.extend(scan_playlist_file(&target, &ext, scan, depth + 1));
            }
            continue;
        }
        if !is_supported_extension(&ext) {
            continue;
        }
        let Some(mut track) = scan.audio(&target, &ext).cloned() else {
            scan.failed.insert(path.to_owned());
            continue;
        };
        track.playlist_path = Some(path.to_path_buf());
        if track.title == DEFAULT_TITLE {
            if let Some(title) = entry.title {
                track.title_from_filename = false;
                track.title = title;
            }
        }
        if track.artist == DEFAULT_ARTIST {
            if let Some(artist) = entry.artist {
                track.artist = artist;
            }
        }
        if track.duration <= 0.0 {
            if let Some(duration) = entry.duration {
                track.duration = duration;
            }
        }
        out.push(track);
    }
    Some(out)
}

fn scan_cue_file(path: &Path, text: &str, scan: &mut PlaylistScan<'_>) -> Option<Vec<Track>> {
    let cue_tracks = playlists::parse_cue(path, text);
    if cue_tracks.is_empty() {
        return None;
    }
    scan.remaining = scan.remaining.checked_sub(cue_tracks.len())?;
    let mut by_file: BTreeMap<PathBuf, Vec<playlists::CueTrack>> = BTreeMap::new();
    for track in cue_tracks {
        if scan.cancelled() {
            return None;
        }
        let target = normalize_playlist_target(track.file.clone());
        let mut track = track;
        track.file = target.clone();
        by_file.entry(target).or_default().push(track);
    }
    let mut out = Vec::new();
    for (audio_path, mut tracks) in by_file {
        let Some(ext) = extension_lower(&audio_path) else {
            continue;
        };
        if !is_supported_extension(&ext) || playlists::is_playlist_extension(&ext) {
            continue;
        }
        if scan.cancelled() {
            return None;
        }
        let Some(base) = scan.audio(&audio_path, &ext).cloned() else {
            scan.failed.insert(path.to_owned());
            continue;
        };
        let full_duration = base.duration.max(0.0);
        tracks.sort_by(|a, b| {
            a.start_secs
                .total_cmp(&b.start_secs)
                .then_with(|| a.track_no.cmp(&b.track_no))
        });
        // Drop duplicate starts from malformed CUE sheets.
        tracks.dedup_by(|a, b| (a.start_secs - b.start_secs).abs() < 1e-6);
        for i in 0..tracks.len() {
            if scan.cancelled() {
                return None;
            }
            let start = tracks[i].start_secs.max(0.0);
            if full_duration > 0.0 && start >= full_duration - 1e-6 {
                continue;
            }
            let next = tracks
                .get(i + 1)
                .map(|t| t.start_secs.max(0.0))
                .unwrap_or(full_duration);
            let end = if full_duration > 0.0 {
                next.min(full_duration)
            } else {
                next
            };
            let duration = end - start;
            if !duration.is_finite() || duration <= 1e-6 {
                continue;
            }
            let mut track = base.clone();
            track.start_secs = start;
            track.duration = duration;
            track.playlist_path = Some(path.to_path_buf());
            track.track_no = tracks[i].track_no;
            if let Some(artist) = tracks[i]
                .album_artist
                .as_ref()
                .filter(|a| !a.trim().is_empty())
            {
                track.album_artist = artist.clone();
            }
            track.title_from_filename = false;
            track.title = tracks[i]
                .title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| format!("Track {:02}", tracks[i].track_no));
            if let Some(artist) = tracks[i].artist.clone().filter(|a| !a.trim().is_empty()) {
                track.artist = artist;
            }
            if let Some(album) = tracks[i].album.clone().filter(|a| !a.trim().is_empty()) {
                track.album = album;
            }
            if let Some(genre) = tracks[i].genre.clone().filter(|g| !g.trim().is_empty()) {
                track.genre = genre;
            }
            if let Some(year) = tracks[i].year {
                track.year = year;
            }

            track.loudness_lufs = None;
            track.peak_level = None;
            out.push(track);
        }
    }
    Some(out)
}

fn postprocess_playlist_tracks(tracks: &mut Vec<Track>) {
    let cue_images: HashSet<PathBuf> = tracks
        .iter()
        .filter(|t| t.is_cue_track())
        .filter_map(|t| t.path.clone())
        .collect();
    if !cue_images.is_empty() {
        tracks.retain(|t| {
            t.is_cue_track()
                || t.path
                    .as_ref()
                    .is_none_or(|path| !cue_images.contains(path))
        });
    }
    let mut seen: HashMap<(PathBuf, i64), usize> = HashMap::new();
    let mut out: Vec<Track> = Vec::with_capacity(tracks.len());
    for track in tracks.drain(..) {
        if let Some(key) = track_location_key(&track) {
            if let Some(&idx) = seen.get(&key) {
                if out[idx].playlist_path.is_none() && track.playlist_path.is_some() {
                    out[idx] = track;
                }
                continue;
            }
            seen.insert(key, out.len());
        }
        out.push(track);
    }
    *tracks = out;
}

fn clean_tag(value: Option<std::borrow::Cow<'_, str>>) -> Option<String> {
    value
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

pub(crate) fn refresh_file(path: &Path) -> Option<Track> {
    read_track_with_stamp(
        path,
        &path.extension()?.to_str()?.to_ascii_lowercase(),
        metadata_stamp(&path.metadata().ok()?),
    )
}
fn read_track_with_stamp(path: &Path, ext: &str, stamp: FileStamp) -> Option<Track> {
    // Cover art is decoded lazily only for visible rows. Skipping picture
    // payloads here avoids reading megabytes of embedded art per file while
    // scanning large hi-res collections.
    let parse_options = ParseOptions::new().read_cover_art(false);
    let tagged = Probe::open(path)
        .ok()
        .and_then(|probe| probe.guess_file_type().ok())
        .and_then(|probe| probe.options(parse_options).read().ok());

    let mut sample_rate = 0u32;
    let mut bit_depth = 0u8;
    let mut channels = 0u8;
    let mut duration = 0.0f64;
    let mut bitrate_kbps = 0u32;
    if let Some(tagged) = tagged.as_ref() {
        let props = tagged.properties();
        sample_rate = props.sample_rate().unwrap_or(0);
        bit_depth = props.bit_depth().unwrap_or(0);
        channels = props.channels().unwrap_or(0);
        duration = props.duration().as_secs_f64();
        bitrate_kbps = props.audio_bitrate().map(|bps| bps / 1000).unwrap_or(0);
    }
    let mut wavpack_dsd = false;
    let mut lossless_override = None;
    let mut flac_mqa = false;
    let mut format_override: Option<&'static str> = None;
    let mut alac_probed = false;
    if ext == "wv" {
        if let Ok(info) = crate::audio::formats::wavpack::probe_wavpack(path) {
            sample_rate = info.sample_rate;
            bit_depth = info.bit_depth;
            channels = info.channels;
            duration = info.duration;
            wavpack_dsd = info.is_dsd;
            lossless_override = Some(info.lossless);
        }
    }
    if matches!(ext, "wav" | "wave" | "rf64" | "bwf" | "bw64" | "w64") {
        let info = crate::audio::formats::wav::probe_wav(path).ok()?;
        sample_rate = info.sample_rate;
        bit_depth = info.valid_bits.min(255) as u8;
        channels = info.channels.min(255) as u8;
        duration = info.duration;
        if duration > 0.0 {
            bitrate_kbps = (info.data_len as f64 * 8.0 / duration / 1000.0)
                .round()
                .min(u32::MAX as f64) as u32;
        }
        lossless_override = Some(info.is_lossless);
    }
    if ext == "flac" {
        let info = crate::audio::formats::flac::probe_flac(path).ok()?;
        sample_rate = info.sample_rate;
        bit_depth = info.bits_per_sample;
        channels = info.channels.min(255) as u8;
        duration = info.duration;
        if duration > 0.0 {
            let bytes_per_frame = info.channels as f64 * f64::from(info.bits_per_sample) / 8.0;
            bitrate_kbps = (sample_rate as f64 * bytes_per_frame * 8.0 / 1000.0)
                .round()
                .min(u32::MAX as f64) as u32;
        }
        lossless_override = Some(true);
        flac_mqa = info.is_mqa;
    }
    if matches!(ext, "aiff" | "aif" | "aifc") {
        let info = crate::audio::formats::aiff::probe_aiff(path).ok()?;
        sample_rate = info.sample_rate;
        bit_depth = info.bits_per_sample.min(255) as u8;
        channels = info.channels.min(255) as u8;
        duration = info.duration;
        if duration > 0.0 {
            let bytes = info.data_len as f64;
            bitrate_kbps = (bytes * 8.0 / duration / 1000.0)
                .round()
                .min(u32::MAX as f64) as u32;
        }
        lossless_override = Some(info.is_lossless);
    }
    if matches!(ext, "m4a" | "mp4" | "m4b" | "caf" | "alac") {
        if let Some(probe) = crate::audio::formats::alac::probe_codec(path) {
            if probe.is_alac {
                sample_rate = probe.sample_rate;
                bit_depth = probe.bits_per_sample;
                channels = probe.channels.min(255) as u8;
                duration = probe.duration;
                lossless_override = Some(true);
                format_override = Some("ALAC");
                alac_probed = true;
                if duration > 0.0 {
                    if let Ok(meta) = std::fs::metadata(path) {
                        bitrate_kbps = (meta.len() as f64 * 8.0 / duration / 1000.0)
                            .round()
                            .min(u32::MAX as f64) as u32;
                    }
                }
            }
        }
    }
    if tagged.is_none()
        && !matches!(ext, "wav" | "wave" | "rf64" | "bwf" | "bw64" | "w64")
        && ext != "flac"
        && !matches!(ext, "aiff" | "aif" | "aifc")
        && !alac_probed
    {
        return None;
    }

    let tag = tagged
        .as_ref()
        .and_then(|tagged| tagged.primary_tag().or_else(|| tagged.first_tag()));

    let tagged_title = clean_tag(tag.and_then(|t| t.title()));
    let title_from_filename = tagged_title.is_none();
    let title = tagged_title
        .or_else(|| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::trim)
                .filter(|stem| !stem.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| DEFAULT_TITLE.to_string());
    let artist =
        clean_tag(tag.and_then(|t| t.artist())).unwrap_or_else(|| DEFAULT_ARTIST.to_string());
    let album = clean_tag(tag.and_then(|t| t.album())).unwrap_or_else(|| DEFAULT_ALBUM.to_string());
    let genre = clean_tag(tag.and_then(|t| t.genre())).unwrap_or_else(|| DEFAULT_GENRE.to_string());
    let year = tag
        .and_then(|t| t.date())
        .map(|timestamp| timestamp.year)
        .unwrap_or(0);
    let track_no = tag
        .and_then(|t| t.track())
        .map(|number| number.min(u32::from(u16::MAX)) as u16)
        .unwrap_or(0);

    let (mut title, mut artist, mut album, mut genre) = (title, artist, album, genre);
    let mut review_encoding = false;
    if ext == "mp3" && crate::settings::repair_enabled() {
        use shoal::legacy_text::{
            decode_id3_field, detect_id3_legacy_detailed, latin1_bytes, repair_unicode_mojibake,
        };
        let raw: Vec<_> = [&title, &artist, &album, &genre]
            .into_iter()
            .skip(usize::from(title_from_filename))
            .filter_map(|v| latin1_bytes(v))
            .collect();
        let guess = detect_id3_legacy_detailed(&raw);
        let certain = guess.confidence() == Some(shoal::legacy_text::RepairConfidence::High);
        review_encoding = guess.is_needs_review() || (guess.encoding().is_some() && !certain);
        let encoding = guess.encoding().filter(|_| certain);
        for (i, v) in [&mut title, &mut artist, &mut album, &mut genre]
            .into_iter()
            .enumerate()
        {
            if i == 0 && title_from_filename {
                continue;
            }
            if let Some(fixed) = repair_unicode_mojibake(v) {
                *v = fixed.text;
            } else if let Some(fixed) =
                encoding.and_then(|enc| decode_id3_field(&latin1_bytes(v)?, enc))
            {
                *v = fixed;
            }
        }
    }
    let format = if ext == "dsf" || ext == "dff" || wavpack_dsd {
        dsd_format_name(sample_rate).to_string()
    } else if flac_mqa {
        "FLAC · MQA (без unfold)".to_string()
    } else if let Some(over) = format_override {
        over.to_string()
    } else {
        format_from_extension(ext).to_string()
    };
    let color_seed = seed_from_text(&format!("{}|{}", album, artist));
    // Cover art is decoded lazily when a row becomes visible; keeping decoded
    // RGBA for every scanned file would be unbounded on large libraries.
    let art = None;

    use lofty::tag::ItemKey::*;
    let value = |key| tag.and_then(|t| t.get_string(key)).unwrap_or("").trim();
    Some(Track {
        album_artist: value(AlbumArtist).to_owned(),
        disc_no: tag.and_then(|t| t.disk()).unwrap_or(0).min(u16::MAX as u32) as u16,
        compilation: matches!(
            value(FlagCompilation).to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        ),
        composer: value(Composer).to_owned(),
        performer: value(Performer).to_owned(),
        grouping: value(ContentGroup).to_owned(),
        original_year: value(OriginalReleaseDate)
            .get(..4)
            .and_then(|y| y.parse().ok())
            .unwrap_or(0),
        sort_title: value(TrackTitleSortOrder).to_owned(),
        sort_artist: value(TrackArtistSortOrder).to_owned(),
        sort_album: value(AlbumTitleSortOrder).to_owned(),
        sort_album_artist: value(AlbumArtistSortOrder).to_owned(),
        tags_scanned: true,
        title_from_filename,
        review_encoding,
        id: 0,
        title,
        artist,
        album,
        genre,
        year,
        track_no,
        duration,
        sample_rate,
        bit_depth,
        channels,
        format,
        lossless: lossless_override,
        bitrate_kbps,
        path: Some(path.to_path_buf()),
        start_secs: 0.0,
        playlist_path: None,
        art,
        is_demo: false,
        favorite: false,
        color_seed,
        loudness_lufs: None,
        peak_level: None,
        file_size: stamp.size,
        file_mtime_secs: stamp.mtime_secs,
        file_mtime_nanos: stamp.mtime_nanos,
        file_identity: None,
        ..Default::default()
    })
}

fn extract_cover_art(tag: &Tag) -> Option<CoverArt> {
    let pictures = tag.pictures();
    if pictures.is_empty() {
        return None;
    }
    let picture = pictures
        .iter()
        .find(|picture| picture.pic_type() == PictureType::CoverFront)
        .unwrap_or(&pictures[0]);

    let img = image::load_from_memory(picture.data()).ok()?;
    let (width, height) = (img.width(), img.height());
    if width == 0 || height == 0 {
        return None;
    }
    // `DynamicImage::resize` preserves the aspect ratio and fits the image
    // inside the given box, so passing 512x512 caps the longer side at 512 px.
    let img = if width > MAX_ART_SIDE || height > MAX_ART_SIDE {
        img.resize(
            MAX_ART_SIDE,
            MAX_ART_SIDE,
            image::imageops::FilterType::Lanczos3,
        )
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some(CoverArt {
        rgba: Arc::new(rgba.into_raw()),
        size: [width as usize, height as usize],
    })
}

/// Decode embedded cover art for one file on demand (used by the bounded
/// cover cache instead of holding RGBA for every track during a scan).
pub(crate) fn load_embedded_cover(path: &Path) -> Option<CoverArt> {
    let tagged = Probe::open(path).ok()?.read().ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    extract_cover_art(tag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browse_groups_preserve_order_and_filter_mixed_albums() {
        let mut lib = Library::default();
        for (id, album, artist, genre) in [
            (4, "B", "Lead", " jazz "),
            (3, "B", "Lead", "Rock"),
            (2, "A", "Lead", "Rock"),
            (1, "A", "Lead", "Jazz"),
            (5, "B", "Guest", DEFAULT_GENRE),
            (6, "B", "Guest", ""),
        ] {
            let mut t = make_track(None, false);
            t.id = id;
            t.album = album.into();
            t.album_artist = "Various Artists".into();
            t.artist = artist.into();
            t.genre = genre.into();
            t.track_no = id as u16;
            lib.tracks.push(t);
        }
        assert_eq!(lib.artist_tracks("Lead"), [1, 2, 3, 4]);
        assert_eq!(lib.albums()[1].track_ids, [3, 4, 5, 6]);
        let jazz = lib.genres().iter().find(|g| g.name == "Jazz").unwrap();
        assert_eq!(jazz.track_ids, [1, 4]);
        assert_eq!(jazz.album_tracks(1), [4]);
        assert_eq!(jazz.album_tracks(0), [1]);
        assert!(jazz.album_tracks(2).is_empty());
        assert_eq!(lib.genres()[0].track_ids, [5, 6]);
        lib.remove_track(4);
        assert_eq!(
            lib.genres()
                .iter()
                .find(|g| g.name == "Jazz")
                .unwrap()
                .track_ids,
            [1]
        );
    }

    #[test]
    fn library_album_artist_discs_and_roles() {
        let mut l = Library::default();
        for (id, artist, disc, no) in [(1, "Guest", 2, 1), (2, "Lead", 1, 2), (3, "Guest", 1, 1)] {
            let mut t = make_track(None, id == 1);
            t.id = id;
            t.album_artist = "Lead".into();
            t.artist = artist.into();
            t.disc_no = disc;
            t.track_no = no;
            t.date_added = 100 + id;
            l.tracks.push(t);
        }
        let a = &l.albums()[0];
        assert_eq!(a.track_ids, [3, 2, 1]);
        assert_eq!((a.track_count, a.disc_count, a.date_added), (3, 2, 101));
        assert_eq!(a.total_duration, 180.);
        assert_eq!(l.artist_tracks("Lead"), [3, 2, 1]);
        assert_eq!(l.artist_tracks("Guest"), [3, 1]);
        assert_eq!(l.artist_albums("Guest").len(), 1);
        assert_eq!((l.stats().albums, l.stats().artists), (1, 2));
        let original = a.key.clone();
        l.track_mut(1).unwrap().track_no = 2;
        assert_eq!(l.albums()[0].key, original);
        for t in &mut l.tracks {
            t.album_artist.clear();
            t.compilation = true;
        }
        l.invalidate_caches();
        assert!(l.albums()[0].compilation);
        assert_eq!(l.albums()[0].album_artist, "Various Artists");
        assert_eq!(l.stats().artists, 3);
    }

    #[test]
    fn rating_round_trip_is_independent_of_favorite() {
        let mut lib = Library::default();
        lib.tracks.push(Track {
            id: 17,
            favorite: true,
            ..Default::default()
        });
        assert!(!lib.set_rating(42, 4));
        assert!(lib.set_rating(17, 4));
        let mut restored: Library =
            serde_json::from_slice(&serde_json::to_vec(&lib).unwrap()).unwrap();
        assert_eq!(restored.track(17).unwrap().rating, 4);
        assert!(restored.set_rating(17, 0));
        assert_eq!(restored.track(17).unwrap().rating, 0);
        assert!(restored.track(17).unwrap().favorite);
    }

    #[test]
    fn library_accepts_legacy_tracks_and_preserves_history_on_backfill() {
        let mut t = make_track(Some("/music/old.flac"), false);
        t.id = 1;
        let mut json = serde_json::to_value(&t).unwrap();
        for k in [
            "disc_no",
            "album_artist",
            "tags_scanned",
            "play_count",
            "date_added",
            "rating",
        ] {
            json.as_object_mut().unwrap().remove(k);
        }
        let old: Track = serde_json::from_value(json).unwrap();
        assert_eq!(old.effective_album_artist(), old.artist);
        let mut l = Library {
            tracks: vec![old],
            ..Default::default()
        };
        l.set_rating(1, 8);
        l.record_play(1);
        l.record_skip(1);
        l.set_analysis(1, -12., 0.9);
        t.album_artist = "Ensemble".into();
        t.tags_scanned = true;
        l.apply_scan(&mut ScanReport {
            tracks: vec![t],
            ..Default::default()
        });
        let t = l.track(1).unwrap();
        assert_eq!(t.album_artist, "Ensemble");
        assert_eq!((t.rating, t.play_count, t.skip_count), (5, 1, 1));
        assert!(t.last_played.is_some());
        assert_eq!(t.loudness_lufs, Some(-12.));
    }

    fn make_track(path: Option<&str>, hires: bool) -> Track {
        Track {
            id: 0,
            title: "Test".to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            genre: "Genre".to_string(),
            year: 2020,
            track_no: 1,
            duration: 60.0,
            sample_rate: if hires { 96_000 } else { 44_100 },
            bit_depth: if hires { 24 } else { 16 },
            channels: 2,
            format: if hires { "FLAC" } else { "WAV" }.to_string(),
            lossless: None,
            bitrate_kbps: 1000,
            path: path.map(PathBuf::from),
            start_secs: 0.0,
            playlist_path: None,
            art: None,
            is_demo: false,
            favorite: false,
            color_seed: 42,
            loudness_lufs: None,
            peak_level: None,
            file_size: 0,
            file_mtime_secs: 0,
            file_mtime_nanos: 0,
            file_identity: None,
            ..Default::default()
        }
    }

    #[test]
    fn collection_quality_partitions_sources() {
        let empty = Library::default().stats();
        assert_eq!((empty.hires, empty.cd, empty.lossy), (0, 0, 0));
        let mut library = Library::default();
        for (i, (format, sample_rate, bit_depth)) in [
            ("DSD64", 2_822_400, 1),
            ("FLAC", 44_100, 24),
            ("FLAC", 96_000, 16),
            ("FLAC", 44_100, 16),
            ("MP3", 48_000, 32),
            ("AAC", 44_100, 16),
        ]
        .into_iter()
        .enumerate()
        {
            library.tracks.push(Track {
                id: i as u64 + 1,
                format: format.into(),
                sample_rate,
                bit_depth,
                ..Default::default()
            });
        }
        let stats = library.stats();
        assert_eq!((stats.hires, stats.cd, stats.lossy), (3, 1, 2));
        assert_eq!(stats.hires + stats.cd + stats.lossy, stats.tracks);
        assert!(!library.tracks[4].is_hires());
    }

    #[test]
    fn demo_library_matches_spec() {
        let lib = Library::new_demo();
        assert_eq!(lib.tracks.len(), 8);
        assert_eq!(lib.next_id, 9);
        for (i, track) in lib.tracks.iter().enumerate() {
            assert_eq!(track.id, (i + 1) as u64);
            assert!(track.is_demo);
            assert!(track.path.is_some());
            assert!(track.art.is_none());
            assert_eq!(track.color_seed, (i + 1) as u32);
        }

        let stats = lib.stats();
        assert_eq!(stats.tracks, 8);
        assert_eq!(stats.albums, 3);
        assert_eq!(stats.artists, 3);
        assert_eq!(stats.hires, 7);
        assert_eq!((stats.cd, stats.lossy), (1, 0));
        assert_eq!(stats.lossless, 8);
        assert!(stats.total_duration > 0.0);

        assert_eq!(lib.playlists.len(), 3);
        assert_eq!(lib.playlists[0].name, "Вечерний hi-res");
        assert_eq!(lib.playlists[0].track_ids, vec![3, 1, 5, 7, 2]);
        assert_eq!(lib.playlists[0].seed, 11);
        assert_eq!(lib.playlists[1].name, "Фокус");
        assert_eq!(lib.playlists[1].track_ids, vec![4, 5, 6]);
        assert_eq!(lib.playlists[1].seed, 22);
        assert_eq!(lib.playlists[2].name, "Тёплый аналог");
        assert_eq!(lib.playlists[2].track_ids, vec![7, 8, 2, 1]);
        assert_eq!(lib.playlists[2].seed, 33);

        let albums = lib.albums();
        assert_eq!(albums.len(), 3);
        assert_eq!(albums[0].title, "Полярное сияние");
        assert_eq!(albums[0].year, 2025);
        assert_eq!(albums[0].track_ids, vec![1, 2, 3]);
        assert_eq!(albums[0].cover_track_id, 1);
        assert_eq!(albums[0].genre, "Эмбиент");
        assert!(albums[0].hires);
        assert_eq!(albums[1].title, "Стеклянный город");
        assert_eq!(albums[1].year, 2024);
        assert_eq!(albums[1].track_ids, vec![4, 5, 6]);
        assert!(albums[1].hires);
        assert_eq!(albums[2].title, "Комната аналога");
        assert_eq!(albums[2].year, 2023);
        assert_eq!(albums[2].track_ids, vec![7, 8]);
        assert!(albums[2].hires);

        let artists = lib.artists();
        assert_eq!(artists.len(), 3);
        assert_eq!(artists[0].name, "Аналоговый трио");
        assert_eq!(artists[0].track_count, 2);
        assert_eq!(artists[0].album_count, 1);
        assert_eq!(artists[1].name, "Полярный квартет");
        assert_eq!(artists[1].track_count, 3);
        assert_eq!(artists[2].name, "Стеклянный город");
        assert_eq!(artists[2].track_count, 3);

        assert_eq!(lib.playlist_tracks(1).len(), 3);
        assert_eq!(lib.playlist_tracks(9).len(), 0);
    }

    #[test]
    fn demo_track_formatting() {
        let lib = Library::new_demo();
        let t1 = &lib.tracks[0];
        assert!(t1.is_hires());
        assert!(t1.is_lossless());
        assert_eq!(t1.rate_khz_label(), "96 кГц");
        assert_eq!(t1.bit_depth_label(), "24 бит");
        assert_eq!(t1.channels_label(), "Стерео");
        assert_eq!(t1.format_short(), "24/96");

        let t8 = &lib.tracks[7];
        assert!(!t8.is_hires());
        assert_eq!(t8.rate_khz_label(), "44,1 кГц");
        assert_eq!(t8.format_short(), "16/44,1");

        let mut dsd = t1.clone();
        dsd.sample_rate = 2_822_400;
        assert_eq!(dsd.rate_khz_label(), "2,8 МГц");

        let mut lossy = t1.clone();
        lossy.format = "MP3".to_string();
        lossy.bit_depth = 0;
        lossy.bitrate_kbps = 320;
        assert_eq!(lossy.format_short(), "MP3 320");
        assert_eq!(lossy.bit_depth_label(), "—");
        assert!(!lossy.is_lossless());
        assert!(lossy.is_mp3());
        let mut mp3_ext = t1.clone();
        mp3_ext.format = "OGG".to_string();
        mp3_ext.path = Some(std::path::PathBuf::from("track.MP3"));
        assert!(mp3_ext.is_mp3());
        let mut flac = t1.clone();
        flac.format = "FLAC".to_string();
        flac.path = Some(std::path::PathBuf::from("track.flac"));
        assert!(!flac.is_mp3());

        let mut mono = t1.clone();
        mono.channels = 1;
        assert_eq!(mono.channels_label(), "Моно");
        mono.channels = 6;
        assert_eq!(mono.channels_label(), "5.1");
        mono.channels = 4;
        assert_eq!(mono.channels_label(), "4 кан.");

        let mut nodepth = t1.clone();
        nodepth.bit_depth = 0;
        assert_eq!(nodepth.format_short(), "96 кГц");
    }

    #[test]
    fn install_imported_replaces_demo_and_rebuilds_playlists() {
        let mut lib = Library::new_demo();
        lib.install_imported(Vec::new());
        assert_eq!(lib.tracks.len(), 8);
        assert_eq!(lib.playlists.len(), 3);

        let t1 = make_track(Some("/tmp/aura_test_import_1.flac"), true);
        let t2 = make_track(Some("/tmp/aura_test_import_2.wav"), false);
        let mut t3 = make_track(Some("/tmp/aura_test_import_3.flac"), true);
        t3.favorite = false;
        lib.install_imported(vec![t1, t2, t3]);

        assert_eq!(lib.tracks.len(), 3);
        assert!(lib.tracks.iter().all(|t| !t.is_demo));
        assert!(lib.tracks.iter().all(|t| !t.favorite));
        assert_eq!(lib.tracks[0].id, 9);
        assert_eq!(lib.tracks[1].id, 10);
        assert_eq!(lib.tracks[2].id, 11);
        assert_eq!(lib.next_id, 12);
        assert_eq!(
            lib.tracks[0].path.as_deref(),
            Some(Path::new("/tmp/aura_test_import_1.flac"))
        );

        assert_eq!(lib.playlists.len(), 3);
        assert_eq!(lib.playlists[0].name, "Вся медиатека");
        assert_eq!(lib.playlists[0].description, "Все треки вашей коллекции");
        assert_eq!(lib.playlists[0].track_ids, vec![9, 10, 11]);
        assert_eq!(lib.playlists[1].name, "Hi-Res отбор");
        assert_eq!(
            lib.playlists[1].description,
            "Только треки выше качества CD"
        );
        assert_eq!(lib.playlists[1].track_ids, vec![9, 11]);
        assert_eq!(lib.playlists[2].name, "Недавние поступления");
        assert_eq!(
            lib.playlists[2].description,
            "Последние добавленные альбомы и треки"
        );
        assert_eq!(lib.playlists[2].track_ids, vec![9, 10, 11]);

        // Second import without demo tracks appends new unique paths and extends playlists.
        let dup = make_track(Some("/tmp/aura_test_import_1.flac"), true);
        let t4 = make_track(Some("/tmp/aura_test_import_4.flac"), true);
        lib.install_imported(vec![dup, t4]);

        assert_eq!(lib.tracks.len(), 4);
        assert_eq!(lib.tracks[3].id, 12);
        assert_eq!(lib.next_id, 13);
        assert_eq!(lib.playlists[0].track_ids, vec![9, 10, 11, 12]);
        assert_eq!(lib.playlists[1].track_ids, vec![9, 11, 12]);
        assert_eq!(lib.playlists[2].track_ids, vec![9, 10, 11]);
        assert_eq!(lib.playlist_tracks(0).len(), 4);
        assert_eq!(lib.track(10).map(|t| t.id), Some(10));
        assert!(lib.track_mut(10).is_some());
        assert_eq!(lib.index_of(11), Some(2));
    }

    #[test]
    fn recent_playlist_is_capped_at_eight() {
        let mut lib = Library::new_demo();
        let mut tracks = Vec::new();
        for i in 0..10 {
            tracks.push(make_track(
                Some(&format!("/tmp/aura_test_recent_{}.flac", i)),
                i % 2 == 0,
            ));
        }
        lib.install_imported(tracks);
        assert_eq!(lib.tracks.len(), 10);
        assert_eq!(lib.playlists[2].track_ids.len(), 8);
        assert_eq!(
            lib.playlists[2].track_ids,
            vec![11, 12, 13, 14, 15, 16, 17, 18]
        );
        assert_eq!(lib.playlists[1].track_ids.len(), 5);
    }

    #[test]
    fn remove_demo_filters_playlists() {
        let mut lib = Library::new_demo();
        lib.remove_demo();
        assert!(lib.tracks.is_empty());
        assert!(lib.playlists.iter().all(|p| p.track_ids.is_empty()));
        assert_eq!(lib.playlist_tracks(0).len(), 0);
    }

    #[test]
    fn expand_tilde_handles_home_and_plain_paths() {
        assert_eq!(expand_tilde("/tmp/music"), PathBuf::from("/tmp/music"));
        assert_eq!(
            expand_tilde("  relative/path  "),
            PathBuf::from("relative/path")
        );
        if let Some(home) = home_dir() {
            assert_eq!(expand_tilde("~"), home);
            assert_eq!(expand_tilde("  ~/music/album  "), home.join("music/album"));
        } else {
            assert_eq!(expand_tilde("~"), PathBuf::from("~"));
        }
    }

    #[test]
    fn scan_nonexistent_path_returns_defaults() {
        let report = scan_path(Path::new("/definitely/not/existing/aura-scan-path"));
        assert!(report.tracks.is_empty());
        assert_eq!(report.scanned_files, 0);
        assert_eq!(report.skipped_files, 0);
        assert_eq!(report.dsd_found, 0);
        assert_eq!(report.from_dirs, 0);
    }

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "aura_model_test_{}_{}_{}",
                tag,
                std::process::id(),
                nanos
            ));
            fs::create_dir_all(&dir).expect("create temp dir");
            TempDirGuard(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_silent_wav(path: &Path, sample_rate: u32, channels: u16, bits: u16, frames: u32) {
        let bytes_per_sample = u32::from(bits / 8);
        let block_align = u32::from(channels) * bytes_per_sample;
        let byte_rate = sample_rate * block_align;
        let data_len = frames * block_align;

        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&byte_rate.to_le_bytes());
        bytes.extend_from_slice(&(block_align as u16).to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(44 + data_len as usize, 0);
        fs::write(path, bytes).expect("write test wav");
    }

    #[test]
    fn scan_wav_file_reads_properties_and_fallback_metadata() {
        let temp = TempDirGuard::new("wav");
        let wav_path = temp.path().join("Мой тестовый трек.wav");
        // 4410 frames at 44.1 kHz = 0.1 s of 16-bit stereo silence.
        write_silent_wav(&wav_path, 44_100, 2, 16, 4410);

        let report = scan_path(&wav_path);
        assert_eq!(report.scanned_files, 1);
        assert_eq!(report.skipped_files, 0);
        assert_eq!(report.dsd_found, 0);
        assert_eq!(report.from_dirs, 0);
        assert_eq!(report.tracks.len(), 1);

        let track = &report.tracks[0];
        assert_eq!(track.id, 0);
        assert_eq!(track.format, "WAV");
        assert_eq!(track.sample_rate, 44_100);
        assert_eq!(track.channels, 2);
        assert_eq!(track.bit_depth, 16);
        assert!(
            (track.duration - 0.1).abs() < 0.02,
            "duration = {}",
            track.duration
        );
        assert_eq!(track.title, "Мой тестовый трек");
        assert_eq!(track.artist, "Неизвестный исполнитель");
        assert_eq!(track.album, "Без альбома");
        assert_eq!(track.genre, "Без жанра");
        assert_eq!(track.year, 0);
        assert_eq!(track.track_no, 0);
        assert_eq!(track.path.as_deref(), Some(wav_path.as_path()));
        assert!(!track.is_demo);
        assert!(!track.favorite);
        assert!(track.art.is_none());
        assert!(track.is_lossless());
        assert!(!track.is_hires());
        assert!(track.color_seed >= 1 && track.color_seed <= 100_000);

        // Scanning the containing directory should report from_dirs and skip
        // hidden files, DSD files, and unrelated extensions.
        fs::write(temp.path().join(".hidden.wav"), b"not audio").expect("write hidden");
        fs::write(temp.path().join("sample.dsf"), b"dsd").expect("write dsf");
        fs::write(temp.path().join("notes.txt"), b"text").expect("write txt");
        let sub = temp.path().join("sub");
        fs::create_dir_all(&sub).expect("create subdir");
        let sub_wav = sub.join("second.WAV");
        write_silent_wav(&sub_wav, 48_000, 1, 24, 4800);

        let dir_report = scan_path(temp.path());
        assert_eq!(dir_report.from_dirs, 1);
        // Two WAVs plus the invalid .dsf file are attempted; the DSD file is
        // now part of the supported scan and fails as corrupt, not as skipped DSD.
        assert_eq!(dir_report.scanned_files, 3);
        assert_eq!(dir_report.dsd_found, 1);
        assert_eq!(dir_report.skipped_files, 1);
        assert_eq!(dir_report.tracks.len(), 2);
        assert_eq!(dir_report.tracks[0].format, "WAV");
        assert!(dir_report
            .tracks
            .iter()
            .any(|t| t.sample_rate == 48_000 && t.channels == 1));
        assert!(dir_report.tracks.iter().all(|t| t.id == 0));
        assert_eq!(
            dir_report
                .tracks
                .iter()
                .filter(|t| t.sample_rate == 44_100)
                .count(),
            1
        );
        // `second.WAV` has uppercase extension and no tags: title falls back to stem.
        let second = dir_report
            .tracks
            .iter()
            .find(|t| t.sample_rate == 48_000)
            .expect("second track");
        assert_eq!(second.title, "second");
    }

    #[test]
    fn scan_corrupt_supported_file_is_skipped() {
        let temp = TempDirGuard::new("corrupt");
        let bad = temp.path().join("broken.flac");
        fs::write(&bad, b"definitely not flac").expect("write corrupt file");
        let report = scan_path(&bad);
        assert_eq!(report.scanned_files, 1);
        assert_eq!(report.skipped_files, 1);
        assert!(report.tracks.is_empty());
    }

    fn write_valid_dsf(path: &Path) {
        let channels: u32 = 2;
        let sample_rate: u32 = 2_822_400;
        // 0.25 s of 1-bit DSD, two 4096-byte blocks per channel.
        let sample_count: u64 = sample_rate as u64 / 4;
        let block_size: u32 = 4096;
        let blocks = (sample_count / (u64::from(block_size) * 8)).max(1);
        let data_bytes = u64::from(block_size) * u64::from(channels) * blocks;
        let data_chunk_size = 12 + data_bytes;
        let total_size = 28 + 52 + data_chunk_size;

        let mut bytes: Vec<u8> = Vec::new();
        bytes.extend_from_slice(b"DSD ");
        bytes.extend_from_slice(&28u64.to_le_bytes());
        bytes.extend_from_slice(&total_size.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes()); // no ID3 metadata
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&52u64.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes()); // version
        bytes.extend_from_slice(&0u32.to_le_bytes()); // DSD raw
        bytes.extend_from_slice(&2u32.to_le_bytes()); // stereo
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes()); // 1 bit
        bytes.extend_from_slice(&sample_count.to_le_bytes());
        bytes.extend_from_slice(&block_size.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_chunk_size.to_le_bytes());
        // Alternating bit pattern for L/R blocks; exact audio content is not
        // relevant for metadata scanning.
        bytes.resize(bytes.len() + data_bytes as usize, 0x69);
        fs::write(path, bytes).expect("write dsf");
    }

    #[test]
    fn scan_dsf_reads_dsd_metadata() {
        let temp = TempDirGuard::new("dsf");
        let path = temp.path().join("Кириллица 日本語.dsf");
        write_valid_dsf(&path);
        let report = scan_path(&path);
        assert_eq!(report.dsd_found, 1);
        assert_eq!(report.scanned_files, 1);
        assert_eq!(report.skipped_files, 0);
        assert_eq!(report.tracks.len(), 1);
        let t = &report.tracks[0];
        assert_eq!(t.format, "DSD64");
        assert_eq!(t.sample_rate, 2_822_400);
        assert_eq!(t.bit_depth, 1);
        assert_eq!(t.channels, 2);
        assert!(t.is_dsd());
        assert!(t.is_lossless());
        assert!(t.is_hires());
        assert_eq!(t.format_short(), "DSD64");
        assert_eq!(t.title, "Кириллица 日本語");
        assert!(
            (t.duration - 0.25).abs() < 0.02,
            "duration = {}",
            t.duration
        );
    }

    #[test]
    fn folders_group_unicode_paths_and_natural_order() {
        let mut lib = Library::new_demo();
        let names = [
            "/music/Японский альбом/01. 夜明け.flac",
            "/music/Японский альбом/2. 東京.flac",
            "/music/Японский альбом/10. Финал.flac",
            "/music/Кириллица/Ёлка.flac",
        ];
        let mut tracks = Vec::new();
        for (i, name) in names.iter().enumerate() {
            let mut t = make_track(Some(name), i % 2 == 0);
            t.title = format!("Трек {i}");
            tracks.push(t);
        }
        lib.install_imported(tracks);
        let folders = lib.folders();
        assert_eq!(folders.len(), 2);
        let jp = folders
            .iter()
            .find(|f| f.path.ends_with("Японский альбом"))
            .expect("japanese folder");
        assert_eq!(jp.track_ids.len(), 3);
        let jp_names: Vec<String> = jp
            .track_ids
            .iter()
            .filter_map(|id| lib.track(*id))
            .filter_map(|t| t.path.as_ref())
            .filter_map(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .collect();
        assert_eq!(jp_names[0], "01. 夜明け.flac");
        assert_eq!(jp_names[1], "2. 東京.flac");
        assert_eq!(jp_names[2], "10. Финал.flac");
        let cyr = folders
            .iter()
            .find(|f| f.path.ends_with("Кириллица"))
            .unwrap();
        assert_eq!(cyr.name, "Кириллица");

        // Auto-switch queue starts at the chosen folder and then continues to next folders.
        let start = folders.iter().position(|f| f.path == jp.path).unwrap();
        let queue = lib.folder_playback_queue(&jp.path, Some(jp.track_ids[1]));
        let mut expected = vec![jp.track_ids[1], jp.track_ids[2]];
        for f in folders.iter().skip(start + 1) {
            expected.extend(f.track_ids.iter().copied());
        }
        assert_eq!(queue, expected);
    }

    #[test]
    fn smart_playlists_follow_unicode_artist_and_genre() {
        let mut lib = Library::new_demo();
        let mut t = make_track(Some("/music/Япония/01.flac"), true);
        t.artist = "坂本龍一".to_string();
        t.genre = "Электроника".to_string();
        lib.install_imported(vec![t]);
        let smart = lib.smart_playlists();
        let artist = smart
            .iter()
            .find(|p| p.kind == SmartKind::Artist && p.key == "坂本龍一")
            .expect("unicode artist playlist");
        assert_eq!(artist.track_ids.len(), 1);
        let genre = smart
            .iter()
            .find(|p| p.kind == SmartKind::Genre && p.key == "Электроника")
            .expect("genre playlist");
        assert!(genre.track_ids.len() >= 1);
    }

    #[test]
    fn remove_track_cleans_playlists() {
        let mut lib = Library::new_demo();
        assert!(lib.remove_track(3));
        assert!(!lib.remove_track(999));
        assert!(lib.track(3).is_none());
        assert!(lib.playlists.iter().all(|p| !p.track_ids.contains(&3)));
    }

    #[test]
    fn natural_cmp_orders_numbers_and_unicode() {
        assert_eq!(natural_cmp("2. Трек", "10. Трек"), Ordering::Less);
        assert_eq!(natural_cmp("01. 夜明け", "2. 東京"), Ordering::Less);
        assert_eq!(natural_cmp("Ёлка", "яблоко"), Ordering::Less);
    }
    fn linear_search_reference(library: &Library, query: &str) -> Vec<u64> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return library.tracks.iter().map(|t| t.id).collect();
        }
        let tokens: Vec<&str> = q.split_whitespace().collect();
        library
            .tracks
            .iter()
            .filter(|track| {
                let folder = track
                    .path
                    .as_deref()
                    .and_then(|p| p.parent())
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                let hay = format!(
                    "{} {} {} {} {} {} {}",
                    track.title,
                    track.artist,
                    track.album,
                    track.genre,
                    track.format,
                    track.year,
                    folder
                )
                .to_lowercase();
                tokens.iter().all(|w| hay.contains(w))
            })
            .map(|t| t.id)
            .collect()
    }

    #[test]
    fn search_index_matches_linear_search_with_unicode_and_invalidation() {
        let mut lib = Library::default();
        let entries = [
            (
                "1",
                "Ночь в Токио",
                "Полярный квартет",
                "Северное сияние",
                "Эмбиент",
                "/music/Япония/ночь.flac",
            ),
            (
                "2",
                "同名曲",
                "坂本龍一",
                "同じアルバム",
                "ジャズ",
                "/music/東京/同名.flac",
            ),
            (
                "3",
                "أغنية مكررة",
                "فرقة الرياض",
                "ألبوم مكرر",
                "كلاسيكي",
                "/music/الرياض/1.wav",
            ),
            (
                "4",
                "Same Track",
                "Duplicate Name",
                "Same Album",
                "Ambient",
                "/music/Same/folder-0001/a.wav",
            ),
            (
                "5",
                "Same Track",
                "Duplicate Name",
                "Same Album",
                "Ambient",
                "/music/Same/folder-0002/b.flac",
            ),
            (
                "6",
                "夜曲",
                "東京アンビエント",
                "Same Album",
                "Ambient",
                "/music/東京/夜.flac",
            ),
        ];
        for (idx, (id, title, artist, album, genre, folder)) in entries.iter().enumerate() {
            let mut track = make_track(Some(folder), idx % 2 == 0);
            track.id = id.parse().unwrap();
            track.title = title.to_string();
            track.artist = artist.to_string();
            track.album = album.to_string();
            track.genre = genre.to_string();
            lib.tracks.push(track);
        }
        lib.next_id = 7;
        lib.invalidate_caches();
        let queries = [
            "",
            "   ",
            "ночь",
            "НОЧЬ",
            "токио",
            "東京",
            "同名",
            "الرياض",
            "ألبوم",
            "same track",
            "duplicate ambient",
            "wav 1",
            "folder-0001",
            "夜",
            "not-found",
        ];
        for query in queries {
            assert_eq!(
                lib.search_ids(query),
                linear_search_reference(&lib, query),
                "query {query:?}"
            );
            let tokens = search_tokens(query);
            for track in &lib.tracks {
                assert_eq!(
                    lib.matches_search_tokens(track.id, &tokens),
                    linear_search_reference(&lib, query).contains(&track.id),
                    "track {} query {query:?}",
                    track.id
                );
            }
        }
        // Mutating metadata invalidates the cached lowercase text.
        let tracks_len = lib.tracks.len();
        assert_eq!(tracks_len, 6);
        lib.track_mut(1).unwrap().title = "Летний день".into();
        assert_eq!(lib.search_ids("ночь"), Vec::<u64>::new());
        assert_eq!(lib.search_ids("летний"), vec![1]);
        // Removing a track updates the index too.
        assert!(lib.remove_track(4));
        assert_eq!(lib.search_ids("same track"), vec![5]);
        assert!(lib.track(4).is_none());
        // Favorite/analysis updates do not change search results.
        assert!(lib.set_favorite(5, true));
        assert!(lib.set_analysis(5, -14.0, 0.9));
        assert_eq!(lib.search_ids("same track"), vec![5]);
        assert_eq!(lib.stats().favorites, 1);
        assert!(lib.track(5).unwrap().favorite);
        // Derived collections update after invalidation.
        let before_albums = lib.albums().len();
        let mut added = make_track(Some("/music/new/album.flac"), false);
        added.id = 100;
        added.album = "New Album".into();
        added.artist = "New Artist".into();
        lib.next_id = 101;
        lib.install_imported(vec![added]);
        assert_eq!(lib.albums().len(), before_albums + 1);
    }

    fn known_map(library: &Library) -> HashMap<PathBuf, FileStamp> {
        library
            .tracks
            .iter()
            .filter_map(|t| t.path.as_ref().map(|p| (p.clone(), t.file_stamp())))
            .collect()
    }

    #[test]
    fn incremental_scan_skips_unchanged_rescans_changed_and_handles_cancel() {
        let temp = TempDirGuard::new("incr_scan");
        let dir = temp.path();
        let a = dir.join("a.wav");
        let b = dir.join("b.wav");
        write_silent_wav(&a, 44_100, 2, 16, 441);
        write_silent_wav(&b, 44_100, 2, 16, 441);
        let first = scan_path_incremental(dir, &HashMap::new(), None);
        assert_eq!(first.tracks.len(), 2);
        assert_eq!(first.unchanged_files, 0);
        assert_eq!(first.scanned_files, 2);
        assert_eq!(first.complete_roots.len(), 1);
        assert!(first.tracks.iter().all(|t| t.file_size > 0));

        let known: HashMap<PathBuf, FileStamp> = first
            .tracks
            .iter()
            .map(|t| (t.path.clone().unwrap(), t.file_stamp()))
            .collect();
        // Unchanged directory: no tracks returned, no tag reads needed.
        let second = scan_path_incremental(dir, &known, None);
        assert!(second.tracks.is_empty());
        assert_eq!(second.unchanged_files, 2);
        assert_eq!(second.scanned_files, 2);
        assert_eq!(second.seen_paths.len(), 2);
        assert_eq!(second.complete_roots.len(), 1);

        // Change one file: only that track is re-read.
        write_silent_wav(&b, 48_000, 1, 24, 960);
        let third = scan_path_incremental(dir, &known, None);
        assert_eq!(third.unchanged_files, 1);
        assert_eq!(third.tracks.len(), 1);
        let changed = &third.tracks[0];
        assert_eq!(changed.path.as_deref(), Some(b.as_path()));
        assert_eq!(changed.sample_rate, 48_000);
        assert_ne!(changed.file_stamp(), known[&b]);

        // Cancellation stops the walk and marks the report.
        let cancel = AtomicBool::new(true);
        let cancelled = scan_path_incremental(dir, &known, Some(&cancel));
        assert!(cancelled.cancelled);

        // A temporarily unavailable root is incomplete, never a deletion signal.
        let missing = dir.join("unavailable");
        let missing_report = scan_path_incremental(&missing, &known, None);
        assert!(missing_report.complete_roots.is_empty());
        assert!(!missing_report.incomplete_roots.is_empty());
    }

    #[test]
    fn apply_scan_preserves_identity_handles_move_delete_duplicate_and_unavailable() {
        let temp = TempDirGuard::new("incr_apply");
        let root = fs::canonicalize(temp.path()).unwrap();
        let dir = root.as_path();
        let a = dir.join("a.wav");
        let b = dir.join("b.wav");
        let c = dir.join("c.wav");
        write_silent_wav(&a, 44_100, 2, 16, 441);
        write_silent_wav(&b, 44_100, 2, 16, 882);
        write_silent_wav(&c, 44_100, 2, 16, 1323);

        let mut library = Library::default();
        assert!(library.add_root(&root));
        let mut initial = scan_path_incremental(&root, &HashMap::new(), None);
        let first_update = library.apply_scan(&mut initial);
        assert_eq!(first_update.added_ids.len(), 3);
        assert_eq!(library.tracks.len(), 3);
        library.rebuild_folder_tree();
        let id_a = library
            .tracks
            .iter()
            .find(|t| t.path.as_deref() == Some(a.as_path()))
            .unwrap()
            .id;
        let id_b = library
            .tracks
            .iter()
            .find(|t| t.path.as_deref() == Some(b.as_path()))
            .unwrap()
            .id;
        let id_c = library
            .tracks
            .iter()
            .find(|t| t.path.as_deref() == Some(c.as_path()))
            .unwrap()
            .id;
        assert!(library.set_favorite(id_a, true));
        assert!(library.set_analysis(id_a, -15.5, 0.75));
        assert!(library.set_favorite(id_b, true));
        assert!(library.set_analysis(id_b, -14.0, 0.8));
        library.record_play(id_b);
        library.record_skip(id_b);
        library.set_rating(id_b, 4);
        let added = library.track(id_b).unwrap().date_added;
        assert!(added > 0);
        library.playlists.push(Playlist {
            name: "Mix".into(),
            description: String::new(),
            track_ids: vec![id_a, id_b, id_c],
            seed: 1,
        });

        // Repeat pass: nothing added/updated/removed, identity and analysis kept.
        let known = known_map(&library);
        let mut repeat = scan_path_incremental(&root, &known, None);
        assert_eq!(repeat.unchanged_files, 3);
        let update = library.apply_scan(&mut repeat);
        assert!(update.added_ids.is_empty());
        assert!(update.updated_ids.is_empty());
        assert!(update.removed_ids.is_empty());
        assert!(update.moved_ids.is_empty());
        let ta = library.track(id_a).unwrap();
        assert!(ta.favorite);
        assert_eq!(ta.loudness_lufs, Some(-15.5));
        assert_eq!(ta.peak_level, Some(0.75));
        assert_eq!(library.tracks.len(), 3);

        // Move b -> moved.wav: same size/mtime preserves its id, favourite and analysis.
        let moved = dir.join("moved.wav");
        fs::rename(&b, &moved).unwrap();
        let known = known_map(&library);
        let mut move_report = scan_path_incremental(&root, &known, None);
        assert_eq!(move_report.tracks.len(), 1);
        assert_eq!(move_report.tracks[0].path.as_deref(), Some(moved.as_path()));
        let update = library.apply_scan(&mut move_report);
        assert_eq!(update.moved_ids, vec![id_b]);
        assert!(update.added_ids.is_empty());
        assert!(update.removed_ids.is_empty());
        let tb = library.track(id_b).unwrap();
        assert_eq!(tb.path.as_deref(), Some(moved.as_path()));
        assert_eq!(
            (tb.rating, tb.play_count, tb.skip_count, tb.date_added),
            (4, 1, 1, added)
        );
        assert!(tb.favorite);
        assert_eq!(tb.loudness_lufs, Some(-14.0));
        assert_eq!(library.tracks.len(), 3);
        assert_eq!(library.playlists[0].track_ids, vec![id_a, id_b, id_c]);

        // Duplicate entries in a merged scan report must not duplicate a path.
        let mut dup_report = scan_path_incremental(&root, &known_map(&library), None);
        let dup_copy = dup_report.tracks.clone();
        dup_report.tracks.extend(dup_copy);
        let update = library.apply_scan(&mut dup_report);
        assert!(update.added_ids.is_empty());
        assert_eq!(library.tracks.len(), 3);

        // Changed file: id/favourite kept, metadata refreshed, old analysis reset.
        write_silent_wav(&a, 48_000, 1, 24, 1600);
        let known = known_map(&library);
        let mut changed_report = scan_path_incremental(&root, &known, None);
        let update = library.apply_scan(&mut changed_report);
        assert_eq!(update.updated_ids, vec![id_a]);
        let ta = library.track(id_a).unwrap();
        assert!(ta.favorite);
        assert_eq!(ta.sample_rate, 48_000);
        assert_eq!(ta.loudness_lufs, None);
        assert_eq!(ta.peak_level, None);

        // Deleted file is removed from tracks and playlists.
        fs::remove_file(&c).unwrap();
        let known = known_map(&library);
        let mut delete_report = scan_path_incremental(&root, &known, None);
        let update = library.apply_scan(&mut delete_report);
        assert_eq!(update.removed_ids, vec![id_c]);
        assert!(library.track(id_c).is_none());
        assert!(library
            .playlists
            .iter()
            .all(|p| !p.track_ids.contains(&id_c)));

        // Unavailable disk/root: no complete roots, existing tracks stay intact.
        let missing = dir.join("unplugged-drive");
        let known = known_map(&library);
        let mut unavailable = scan_path_incremental(&missing, &known, None);
        let update = library.apply_scan(&mut unavailable);
        assert!(update.added_ids.is_empty() && update.removed_ids.is_empty());
        assert_eq!(library.tracks.len(), 2);
    }
    #[test]
    fn nested_playlists_share_limits_and_metadata_and_obey_cancel() {
        let tmp = TempDirGuard::new("playlist_limits");
        let root = fs::canonicalize(tmp.path()).unwrap();
        let path = root.join("mix.m3u");
        let nested = root.join("more.m3u");
        let audio = root.join("one.wav");
        write_silent_wav(&audio, 8000, 2, 16, 8000);
        fs::write(&path, "one.wav\nmore.m3u\n").unwrap();
        fs::write(&nested, "one.wav\n").unwrap();
        let mut scan = PlaylistScan::new(None);
        scan.remaining = 2;
        assert_eq!(scan_playlist_file(&path, "m3u", &mut scan, 0).len(), 1);
        assert!(scan.failed.contains(&nested));
        let mut scan = PlaylistScan::new(None);
        scan.bytes = 4;
        assert!(scan_playlist_file(&path, "m3u", &mut scan, 0).is_empty());
        assert!(scan.failed.contains(&path));
        let mut scan = PlaylistScan::new(None);
        assert_eq!(scan_playlist_file(&path, "m3u", &mut scan, 0).len(), 2);
        assert_eq!(scan.audio.len(), 1);
        let flag = AtomicBool::new(true);
        let mut scan = PlaylistScan::new(Some(&flag));
        assert!(scan_playlist_file(&path, "m3u", &mut scan, 0).is_empty());
        assert_eq!(scan.bytes, PLAYLIST_BYTES);
    }

    #[test]
    fn cue_temporary_unavailability_preserves_favorite() {
        let tmp = TempDirGuard::new("unavailable");
        let root = fs::canonicalize(tmp.path()).unwrap();
        let album = root.join("album.wav");
        write_silent_wav(&album, 8000, 2, 16, 80000);
        fs::write(root.join("album.cue"),"FILE album.wav WAVE\n TRACK 01 AUDIO\n INDEX 01 00:00:00\n TRACK 02 AUDIO\n INDEX 01 00:03:00\n").unwrap();
        let mut library = Library::default();
        library.add_root(&root);
        let scan = || scan_paths_incremental(&[root.clone()], &HashMap::new(), None, None);
        library.apply_scan(&mut scan());
        assert_eq!(library.tracks.len(), 2);
        let id = library.tracks[1].id;
        library.set_favorite(id, true);
        assert!(library.set_analysis(id, -16., 0.6));
        fs::rename(&album, root.join("offline.tmp")).unwrap();
        library.apply_scan(&mut scan());
        fs::rename(root.join("offline.tmp"), &album).unwrap();
        library.apply_scan(&mut scan());
        assert!(library.track(id).unwrap().favorite);
        assert_eq!(library.track(id).unwrap().loudness_lufs, Some(-16.));
    }

    #[test]
    fn scan_cue_expands_album_into_tracks_and_folder_view() {
        let temp = TempDirGuard::new("cue_album");
        let root = fs::canonicalize(temp.path()).unwrap();
        let wav = root.join("album.wav");
        write_silent_wav(&wav, 8_000, 2, 16, 80_000); // 10 s
        let cue = root.join("album.cue");
        fs::write(
            &cue,
            concat!(
                "REM GENRE Jazz\nREM DATE 2024\n",
                "PERFORMER \"Album Artist\"\nTITLE \"Cue Album\"\n",
                "FILE \"album.wav\" WAVE\n",
                "  TRACK 01 AUDIO\n    TITLE \"Opening\"\n    INDEX 01 00:00:00\n",
                "  TRACK 02 AUDIO\n    TITLE \"Middle\"\n    INDEX 01 00:03:00\n",
                "  TRACK 03 AUDIO\n    TITLE \"Ending\"\n    INDEX 01 00:07:30\n"
            ),
        )
        .unwrap();

        let mut library = Library::default();
        assert!(library.add_root(&root));
        let mut report = scan_paths_incremental(&[root.clone()], &HashMap::new(), None, None);
        assert_eq!(
            report.tracks.len(),
            3,
            "raw image must be replaced by CUE tracks"
        );
        let update = library.apply_scan(&mut report);
        assert_eq!(update.added_ids.len(), 3);
        assert_eq!(library.tracks.len(), 3);
        let tracks: Vec<&Track> = library.tracks.iter().collect();
        assert_eq!(tracks[0].title, "Opening");
        assert_eq!(tracks[1].title, "Middle");
        assert_eq!(tracks[2].title, "Ending");
        assert_eq!(tracks[0].artist, "Album Artist");
        assert_eq!(tracks[0].album, "Cue Album");
        assert_eq!(tracks[0].genre, "Jazz");
        assert_eq!(tracks[0].year, 2024);
        assert_eq!(tracks[0].track_no, 1);
        assert_eq!(tracks[1].track_no, 2);
        assert_eq!(tracks[2].track_no, 3);
        assert!(!tracks[0].is_segment() || tracks[0].is_cue_track());
        assert!(tracks[0].is_cue_track());
        assert!(tracks[1].is_segment());
        assert!((tracks[0].start_secs - 0.0).abs() < 1e-9);
        assert!((tracks[1].start_secs - 3.0).abs() < 1e-9);
        assert!((tracks[2].start_secs - 7.4).abs() < 1e-9);
        assert!((tracks[0].duration - 3.0).abs() < 1e-6);
        assert!((tracks[1].duration - 4.4).abs() < 1e-6);
        assert!((tracks[2].duration - 2.6).abs() < 1e-6);
        assert!(tracks
            .iter()
            .all(|t| t.path.as_deref() == Some(wav.as_path())));
        assert!(tracks
            .iter()
            .all(|t| t.playlist_path.as_deref() == Some(cue.as_path())));

        let first_id = tracks[0].id;
        assert!(library.set_favorite(first_id, true));
        assert!(library.set_analysis(first_id, -18.0, 0.5));

        // Re-scan: playlist-derived tracks are emitted again but preserve ids/analysis.
        let mut repeat = scan_paths_incremental(&[root.clone()], &HashMap::new(), None, None);
        let repeat_update = library.apply_scan(&mut repeat);
        assert!(repeat_update.added_ids.is_empty());
        assert!(repeat_update.updated_ids.is_empty());
        assert!(repeat_update.removed_ids.is_empty());
        assert_eq!(library.tracks.len(), 3);
        let kept = library.track(first_id).unwrap();
        assert!(kept.favorite);
        assert_eq!(kept.loudness_lufs, Some(-18.0));

        library.rebuild_folder_tree();
        let node = &library.folder_tree[0];
        assert_eq!(node.files.len(), 3);
        assert!(node.files.iter().all(|f| f.name != "album.wav"));
        assert!(node.files.iter().any(|f| f.name == "01 - Opening"));
        assert!(node.files.iter().any(|f| f.name == "02 - Middle"));
        assert!(node.files.iter().any(|f| f.name == "03 - Ending"));

        // Removing the CUE restores the normal full-file track in one scan.
        fs::remove_file(&cue).unwrap();
        let mut plain = scan_paths_incremental(&[root.clone()], &HashMap::new(), None, None);
        assert_eq!(plain.tracks.len(), 1);
        assert!(plain.tracks[0].playlist_path.is_none());
        let plain_update = library.apply_scan(&mut plain);
        assert_eq!(plain_update.removed_ids.len(), 2);
        assert_eq!(library.tracks.len(), 1);
        assert!(library.tracks.iter().all(|t| !t.is_cue_track()));
        library.rebuild_folder_tree();
        assert_eq!(library.folder_tree[0].files.len(), 1);
        assert_eq!(library.folder_tree[0].files[0].name, "album.wav");
    }

    #[test]
    fn scan_m3u_imports_tracks_and_displays_playlist_tracks_in_folder() {
        let temp = TempDirGuard::new("m3u_list");
        let root = fs::canonicalize(temp.path()).unwrap();
        let one = root.join("one.wav");
        let two = root.join("two.wav");
        write_silent_wav(&one, 8_000, 2, 16, 4_000);
        write_silent_wav(&two, 8_000, 2, 16, 8_000);
        let m3u = root.join("mix.m3u");
        fs::write(
            &m3u,
            "#EXTM3U\n#EXTINF:0.5,one\none.wav\n#EXTINF:1,two\ntwo.wav\n",
        )
        .unwrap();

        let mut library = Library::default();
        assert!(library.add_root(&root));
        let mut report = scan_paths_incremental(&[root.clone()], &HashMap::new(), None, None);
        assert_eq!(report.tracks.len(), 2);
        assert!(report.tracks.iter().all(|t| t.playlist_path.is_some()));
        let update = library.apply_scan(&mut report);
        assert_eq!(update.added_ids.len(), 2);
        library.rebuild_folder_tree();
        let files: Vec<&str> = library.folder_tree[0]
            .files
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        assert!(files.contains(&"one"));
        assert!(files.contains(&"two"));
        assert!(!files.contains(&"one.wav"));

        // Without the playlist, ordinary file names and non-playlist tracks remain.
        fs::remove_file(&m3u).unwrap();
        let mut report = scan_paths_incremental(&[root.clone()], &HashMap::new(), None, None);
        assert_eq!(report.tracks.len(), 2);
        assert!(report.tracks.iter().all(|t| t.playlist_path.is_none()));
        library.apply_scan(&mut report);
        library.rebuild_folder_tree();
        let files: Vec<&str> = library.folder_tree[0]
            .files
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        assert!(files.contains(&"one.wav"));
        assert!(files.contains(&"two.wav"));
    }

    #[test]
    fn scan_progress_reports_discovery_total_and_processed() {
        let temp = TempDirGuard::new("progress");
        let dir = temp.path();
        for name in ["a.wav", "b.wav", "c.wav"] {
            write_silent_wav(&dir.join(name), 44_100, 2, 16, 441);
        }
        fs::write(dir.join("notes.txt"), b"x").unwrap();
        let progress = ScanProgress::new();
        let report =
            scan_paths_incremental(&[dir.to_path_buf()], &HashMap::new(), None, Some(&progress));
        assert_eq!(report.tracks.len(), 3);
        let snap = progress.snapshot();
        assert!(!snap.preparing);
        assert_eq!(snap.discovered, 3);
        assert_eq!(snap.total, 3);
        assert_eq!(snap.processed, 3);

        let known: HashMap<PathBuf, FileStamp> = report
            .tracks
            .iter()
            .map(|t| (t.path.clone().unwrap(), t.file_stamp()))
            .collect();
        let repeat_progress = ScanProgress::new();
        let repeat =
            scan_paths_incremental(&[dir.to_path_buf()], &known, None, Some(&repeat_progress));
        assert!(repeat.tracks.is_empty());
        let snap = repeat_progress.snapshot();
        assert_eq!(snap.total, 3);
        assert_eq!(snap.processed, 3);
        assert_eq!(snap.discovered, 3);

        let cancel = AtomicBool::new(true);
        let cancelled_progress = ScanProgress::new();
        let cancelled = scan_paths_incremental(
            &[dir.to_path_buf()],
            &known,
            Some(&cancel),
            Some(&cancelled_progress),
        );
        assert!(cancelled.cancelled);
        let snap = cancelled_progress.snapshot();
        assert!(!snap.preparing);
        assert_eq!(snap.processed, 0);
    }
    fn cpu_ticks() -> Option<u64> {
        let stat = fs::read_to_string("/proc/self/stat").ok()?;
        let close = stat.rfind(')')?;
        let fields: Vec<&str> = stat[close + 2..].split_whitespace().collect();
        let utime: u64 = fields.get(11)?.parse().ok()?;
        let stime: u64 = fields.get(12)?.parse().ok()?;
        Some(utime + stime)
    }

    #[test]
    #[ignore = "CPU/parallel scan benchmark; run in release with --ignored --nocapture"]
    fn bench_parallel_scan_cpu() {
        let count: usize = std::env::var("SHOAL_SCAN_BENCH_FILES")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(15_000);
        let temp = TempDirGuard::new("scan_bench");
        let dir = temp.path();
        let mut current_album = PathBuf::new();
        for i in 0..count {
            if i % 20 == 0 {
                current_album = dir.join(format!("album-{:04}", i / 20));
                fs::create_dir_all(&current_album).unwrap();
            }
            write_silent_wav(
                &current_album.join(format!("{i:06}.wav")),
                44_100,
                2,
                16,
                441,
            );
        }
        let progress = ScanProgress::new();
        let before = cpu_ticks();
        let started = std::time::Instant::now();
        let report =
            scan_paths_incremental(&[dir.to_path_buf()], &HashMap::new(), None, Some(&progress));
        let elapsed = started.elapsed().as_secs_f64();
        let after = cpu_ticks();
        let snap = progress.snapshot();
        let cpu_percent = match (before, after) {
            (Some(a), Some(b)) if elapsed > 0.0 => {
                ((b.saturating_sub(a)) as f64 / 100.0 / elapsed) * 100.0
            }
            _ => 0.0,
        };
        let apply_started = std::time::Instant::now();
        let mut library = Library::default();
        let mut report = report;
        let update = library.apply_scan(&mut report);
        let apply_ms = apply_started.elapsed().as_secs_f64() * 1000.0;
        let tree_started = std::time::Instant::now();
        library.rebuild_folder_tree();
        let tree_ms = tree_started.elapsed().as_secs_f64() * 1000.0;
        println!(
            "SCAN_BENCH files={count} elapsed_ms={:.1} cpu_percent={cpu_percent:.0} workers={} tracks={} processed={} total={} added={} apply_ms={apply_ms:.1} tree_ms={tree_ms:.1}",
            elapsed * 1000.0,
            scan_worker_count(count),
            report.tracks.len(),
            snap.processed,
            snap.total,
            update.added_ids.len()
        );
        assert_eq!(report.tracks.len(), 0);
        assert_eq!(update.added_ids.len(), count);
        assert_eq!(library.tracks.len(), count);
        assert_eq!(snap.processed, count);
        assert_eq!(snap.total, count);
    }
    #[test]
    fn remote_fuse_paths_use_gentle_worker_count() {
        assert!(is_remote_or_fuse_path(Path::new(
            "/run/user/1000/kio-fuse-AbCd/smb/user@192.168.0.10/Music"
        )));
        assert!(is_remote_or_fuse_path(Path::new(
            "/run/user/1000/gvfs/smb-share/x"
        )));
        assert!(is_remote_or_fuse_path(Path::new(
            "/run/user/1000/gvfs/ftp:host=x"
        )));
        for uri in [
            "smb://nas/Music",
            "cifs://nas/share",
            "ftp://nas/music",
            "ftps://nas/music",
            "sftp://nas/music",
            "nfs://nas/export",
            "afp://nas/volume",
            "webdavs://nas/dav",
        ] {
            assert!(is_remote_or_fuse_path(Path::new(uri)), "{uri}");
        }
        assert!(is_remote_or_fuse_path(Path::new(r"\\nas\share\music")));
        let local = TempDirGuard::new("remote_detect");
        assert!(!is_remote_or_fuse_path(local.path()));
        assert_eq!(scan_worker_count_for(1000, true), 1);
        assert_eq!(scan_worker_count_for(0, true), 0);
    }

    #[test]
    fn remove_root_only_clears_library_entries_not_disk_files() {
        let temp = TempDirGuard::new("remove_root_keeps_files");
        let dir = temp.path();
        let root = fs::canonicalize(dir).unwrap();
        let a = dir.join("keep-a.wav");
        let b = dir.join("keep-b.wav");
        write_silent_wav(&a, 44_100, 2, 16, 441);
        write_silent_wav(&b, 44_100, 2, 16, 441);
        let mut library = Library::default();
        assert!(library.add_root(&root));
        let mut report = scan_path_incremental(&root, &HashMap::new(), None);
        library.apply_scan(&mut report);
        assert_eq!(library.tracks.len(), 2);
        let removed = library.remove_root(&root);
        assert_eq!(removed.len(), 2);
        assert!(library.tracks.is_empty());
        assert!(library.roots.is_empty());
        assert!(a.is_file(), "library removal must not delete files");
        assert!(b.is_file(), "library removal must not delete files");
    }

    #[test]
    fn empty_scan_prunes_last_file_but_unavailable_scan_does_not() {
        let temp = TempDirGuard::new("last_wav");
        let root = fs::canonicalize(temp.path()).unwrap();
        let wav = root.join("only.wav");
        write_silent_wav(&wav, 44100, 2, 16, 441);
        let mut l = Library::default();
        l.add_root(&root);
        let id = l
            .apply_scan(&mut scan_path_incremental(&root, &HashMap::new(), None))
            .added_ids[0];
        fs::remove_file(wav).unwrap();
        assert!(
            !scan_path_incremental(&root.join("offline"), &known_map(&l), None).has_scan_result()
        );
        let mut report = scan_path_incremental(&root, &known_map(&l), None);
        assert!(report.has_scan_result());
        assert_eq!(l.apply_scan(&mut report).removed_ids, vec![id]);
        assert!(l.tracks.is_empty());
    }

    #[test]
    fn move_requires_unique_filesystem_identity() {
        for (identity, copies) in [(None, 1), (Some((1, 2, 3)), 1), (Some((1, 1, 1)), 2)] {
            let mut l = Library::default();
            let mut old = make_track(Some("music/old.wav"), false);
            old.id = 9;
            old.file_size = 42;
            old.favorite = true;
            old.file_identity = Some((1, 1, 1));
            l.tracks.push(old);
            let mut report = ScanReport::default();
            report.complete_roots.push("music".into());
            for i in 0..copies {
                let mut new = make_track(Some(&format!("music/new{i}.wav")), false);
                new.file_size = 42;
                new.file_identity = identity;
                report.tracks.push(new);
            }
            let update = l.apply_scan(&mut report);
            assert!(update.moved_ids.is_empty());
            assert_eq!(update.removed_ids, vec![9]);
            assert!(l.tracks.iter().all(|t| !t.favorite && t.id != 9));
        }
    }

    #[test]
    fn depth_limit_prevents_pruning_unvisited_files() {
        let temp = TempDirGuard::new("depth");
        let mut path = temp.path().to_path_buf();
        for _ in 0..=MAX_SCAN_DEPTH {
            path.push("d");
        }
        fs::create_dir_all(path).unwrap();
        let report = scan_path_incremental(temp.path(), &HashMap::new(), None);
        assert!(report.complete_roots.is_empty());
        assert_eq!(report.incomplete_roots.len(), 1);
    }

    #[test]
    fn backfill_preserves_analysis_and_empty_mount_preserves_library() {
        let mut l = Library::default();
        let mut track = make_track(Some("music/a.wav"), false);
        track.id = 1;
        track.loudness_lufs = Some(-15.);
        track.favorite = true;
        l.tracks.push(track.clone());
        track.file_identity = Some((1, 10, 20));
        let mut r = ScanReport::default();
        r.tracks.push(track);
        let u = l.apply_scan(&mut r);
        assert!(u.identities_added && u.updated_ids.is_empty());
        l.remote_roots.insert("music".into());
        let mut empty = ScanReport::default();
        empty.complete_roots.push("music".into());
        assert!(l.apply_scan(&mut empty).removed_ids.is_empty());
        let t = l.track(1).unwrap();
        assert!(t.favorite);
        assert_eq!(t.loudness_lufs, Some(-15.));
        assert_eq!(t.file_identity, Some((1, 10, 20)));
    }
}
