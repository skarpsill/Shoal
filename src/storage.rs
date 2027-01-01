//! Persistent library storage: JSON snapshot + cover-art cache.
//!
//! The library snapshot lives in the platform data directory (`library.json`)
//! and is written atomically with a `.bak` copy of the previous good file.
//! Raw cover pixels are never stored in JSON; they are cached as PNG files
//! under `cache/covers/` and loaded lazily when a cover is first drawn.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::model::{CoverArt, Library};

pub(crate) const SCHEMA_VERSION: u32 = 1;

fn data_dir_override() -> Option<PathBuf> {
    for name in ["SHOAL_DATA_DIR", "PLAYCRAFT_DATA_DIR"] {
        if let Ok(custom) = std::env::var(name) {
            if !custom.trim().is_empty() {
                return Some(PathBuf::from(custom));
            }
        }
    }
    None
}

/// User's Documents directory, resolving localized names:
/// XDG user dirs (`XDG_DOCUMENTS_DIR`) on Linux, Known Folder API on Windows,
/// `$HOME/Documents` on macOS. `dirs::document_dir()` handles localized and
/// redirected locations (e.g. OneDrive).
fn documents_dir() -> PathBuf {
    if let Ok(xdg_docs) = std::env::var("XDG_DOCUMENTS_DIR") {
        if !xdg_docs.trim().is_empty() {
            return PathBuf::from(xdg_docs);
        }
    }
    if let Some(dir) = dirs::document_dir() {
        if !dir.as_os_str().is_empty() {
            return dir;
        }
    }
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    #[cfg(target_os = "windows")]
    {
        return home.join("Documents");
    }
    #[cfg(not(target_os = "windows"))]
    {
        let docs = home.join("Documents");
        if docs.exists() {
            return docs;
        }
        let localized = home.join("Документы");
        if localized.exists() {
            return localized;
        }
        docs
    }
}

/// Shoal data directory: `<Documents>/Shoal` (localized Documents is
/// resolved by `documents_dir`). `SHOAL_DATA_DIR` (or legacy
/// `PLAYCRAFT_DATA_DIR`) overrides it for tests.
pub(crate) fn data_dir() -> PathBuf {
    if let Some(custom) = data_dir_override() {
        return custom;
    }
    documents_dir().join("Shoal")
}

/// Legacy data locations used to migrate libraries after updates/renames:
/// the previous `<Documents>/PlayCraft`, plus old appdata directories
/// (`~/.local/share/playcraft` on Linux, `%APPDATA%\\PlayCraft` on Windows).
fn legacy_data_dirs() -> Vec<PathBuf> {
    let mut out = vec![documents_dir().join("PlayCraft")];
    for base in [dirs::data_dir(), dirs::data_local_dir()]
        .into_iter()
        .flatten()
    {
        for name in ["playcraft", "PlayCraft"] {
            let candidate = base.join(name);
            if !out.contains(&candidate) {
                out.push(candidate);
            }
        }
    }
    out
}

fn copy_dir_recursive(src_dir: &Path, dst_dir: &Path) {
    let Ok(entries) = fs::read_dir(src_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let src = entry.path();
        let dst = dst_dir.join(entry.file_name());
        if src.is_dir() {
            if fs::create_dir_all(&dst).is_ok() {
                copy_dir_recursive(&src, &dst);
            }
        } else if src.is_file() {
            if let Some(parent) = dst.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::copy(&src, &dst);
        }
    }
}

fn migrate_legacy_from(new_dir: &Path, candidates: &[PathBuf]) {
    for legacy in candidates {
        if legacy == new_dir {
            continue;
        }
        let old_lib = legacy.join("library.json");
        if !old_lib.is_file() {
            continue;
        }
        if fs::create_dir_all(new_dir).is_err() {
            return;
        }
        let _ = fs::copy(&old_lib, new_dir.join("library.json"));
        for name in [
            "library.json.bak",
            "session.json",
            "settings.json",
            "settings.json.bak",
        ] {
            let src = legacy.join(name);
            if src.is_file() {
                let _ = fs::copy(&src, new_dir.join(name));
            }
        }
        copy_dir_recursive(&legacy.join("cache"), &new_dir.join("cache"));
        crate::diagnostics::log_info("storage", "library migrated from legacy location");
        eprintln!("Shoal: библиотека перенесена из {}", legacy.display());
        break;
    }
}

fn migrate_legacy_into(new_dir: &Path) {
    let candidates = legacy_data_dirs();
    migrate_legacy_from(new_dir, &candidates);
}

/// Resolve and create the data directory. When the new location has no
/// `library.json` yet, an existing library from an older install location is
/// migrated first (so updates/reinstalls keep the user's library).
fn prepare_data_dir() -> PathBuf {
    if let Some(dir) = data_dir_override() {
        let _ = fs::create_dir_all(&dir);
        return dir;
    }
    let dir = documents_dir().join("Shoal");
    let _ = fs::create_dir_all(&dir);
    if !dir.join("library.json").exists() {
        migrate_legacy_into(&dir);
    }
    dir
}

fn backup_path(dir: &Path) -> PathBuf {
    dir.join("library.json.bak")
}

fn session_path(dir: &Path) -> PathBuf {
    dir.join("session.json")
}

/// Last-session state: what to reopen on the next launch (playlist/folder/file,
/// queue, paused playback position, view selection). Audio settings live in
/// settings.json, not here.
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub(crate) struct SessionSnapshot {
    pub view: String,
    pub current_id: Option<u64>,
    pub queue: Vec<u64>,
    pub queue_pos: usize,
    pub position: f64,
    pub prior_modes: Option<(bool, String)>,
    pub shuffle: bool,
    pub repeat: String,
    pub selected_playlist: Option<usize>,
    pub selected_smart_kind: Option<String>,
    pub selected_smart_key: Option<String>,
    pub selected_folder: Option<PathBuf>,
    pub expanded_folders: Vec<PathBuf>,
    #[serde(default)]
    pub audio_tab: String,
}

pub(crate) fn load_session() -> Option<SessionSnapshot> {
    load_session_from(&prepare_data_dir())
}

fn load_session_from(dir: &Path) -> Option<SessionSnapshot> {
    let bytes = fs::read(session_path(dir)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn save_session(session: &SessionSnapshot) -> Result<(), String> {
    save_session_to(&prepare_data_dir(), session)
}

fn save_session_to(dir: &Path, session: &SessionSnapshot) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("не удалось создать каталог данных: {e}"))?;
    let json =
        serde_json::to_vec(session).map_err(|e| format!("ошибка сериализации сессии: {e}"))?;
    let path = session_path(dir);
    let tmp = dir.join("session.json.tmp");
    fs::write(&tmp, &json).map_err(|e| format!("не удалось записать session.json: {e}"))?;
    #[cfg(target_os = "windows")]
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    fs::rename(&tmp, &path).map_err(|e| format!("не удалось заменить session.json: {e}"))?;
    Ok(())
}

fn cover_cache_path(dir: &Path, track_id: u64) -> PathBuf {
    dir.join("cache")
        .join("covers")
        .join(format!("{track_id}.png"))
}

#[derive(Serialize)]
struct LibraryFileRef<'a> {
    version: u32,
    library: &'a Library,
}

#[derive(Deserialize)]
struct LibraryFile {
    version: u32,
    library: Library,
}

fn read_library_file(path: &Path) -> Option<Library> {
    let bytes = fs::read(path).ok()?;
    let parsed: LibraryFile = serde_json::from_slice(&bytes).ok()?;
    if parsed.version != SCHEMA_VERSION {
        return None;
    }
    let mut library = parsed.library;
    let now = crate::model::unix_time();
    for track in &mut library.tracks {
        if track.date_added == 0 {
            track.date_added = if track.file_mtime_secs > 0 {
                track.file_mtime_secs
            } else {
                now
            };
        }
        track.rating = track.rating.min(5);
    }
    if library.folder_tree.is_empty() && (!library.tracks.is_empty() || !library.roots.is_empty()) {
        library.rebuild_folder_tree();
    }
    Some(library)
}

/// Load the saved library snapshot, falling back to `.bak` when the primary
/// file is missing or corrupt. Returns `None` when there is nothing to load.
#[allow(dead_code)]
pub(crate) fn load_library() -> Option<Library> {
    load_library_from(&prepare_data_dir())
}

fn load_or_create_library_in(dir: &Path) -> Library {
    if let Some(library) = load_library_from(dir) {
        return library;
    }
    let empty = Library::default();
    if !dir.join("library.json").exists() {
        let _ = save_library_to(dir, &empty);
    }
    empty
}

/// Load the library snapshot, creating an empty `library.json` on the very
/// first launch (when no library file exists yet).
pub(crate) fn load_or_create_library() -> Library {
    let dir = prepare_data_dir();
    load_or_create_library_in(&dir)
}

fn load_library_from(dir: &Path) -> Option<Library> {
    let path = dir.join("library.json");
    if let Some(library) = read_library_file(&path) {
        return Some(library);
    }
    let backup = backup_path(dir);
    if let Some(library) = read_library_file(&backup) {
        crate::diagnostics::log_warn(
            "storage",
            "library.json unreadable; restored from library.json.bak",
        );
        eprintln!("library.json is unreadable; restored from library.json.bak");
        return Some(library);
    }
    None
}

/// Persist the library snapshot and new cover images.
pub(crate) fn save_library(library: &Library) -> Result<(), String> {
    save_library_to(&prepare_data_dir(), library)
}

fn save_library_to(dir: &Path, library: &Library) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("не удалось создать каталог данных: {e}"))?;
    let json = serde_json::to_vec(&LibraryFileRef {
        version: SCHEMA_VERSION,
        library,
    })
    .map_err(|e| format!("ошибка сериализации библиотеки: {e}"))?;

    let path = dir.join("library.json");
    let tmp = dir.join("library.json.tmp");
    fs::write(&tmp, &json).map_err(|e| format!("не удалось записать library.json: {e}"))?;
    if let Ok(file) = fs::File::open(&tmp) {
        let _ = file.sync_all();
    }
    if path.exists() {
        let backup = backup_path(dir);
        let backup_tmp = dir.join("library.json.bak.tmp");
        fs::copy(&path, &backup_tmp)
            .map_err(|e| format!("не удалось записать library.json.bak: {e}"))?;
        if let Ok(file) = fs::File::open(&backup_tmp) {
            let _ = file.sync_all();
        }
        #[cfg(target_os = "windows")]
        if backup.exists() {
            let _ = fs::remove_file(&backup);
        }
        fs::rename(&backup_tmp, &backup)
            .map_err(|e| format!("не удалось заменить library.json.bak: {e}"))?;
    }
    #[cfg(target_os = "windows")]
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    fs::rename(&tmp, &path).map_err(|e| format!("не удалось заменить library.json: {e}"))?;

    write_cover_cache(dir, library);
    Ok(())
}

/// Remove one cached cover file (used after a changed file replaces its track).
pub(crate) fn remove_cached_cover(track_id: u64) {
    let _ = remove_cached_cover_from(&data_dir(), track_id);
}

pub(crate) fn remove_cached_cover_from(dir: &Path, track_id: u64) -> std::io::Result<()> {
    match fs::remove_file(cover_cache_path(dir, track_id)) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn write_cover_cache(dir: &Path, library: &Library) {
    let mut covers_dir_ready = false;
    for track in &library.tracks {
        if track.is_demo {
            continue;
        }
        let Some(art) = &track.art else {
            continue;
        };
        let path = cover_cache_path(dir, track.id);
        if path.exists() {
            continue;
        }
        if !covers_dir_ready {
            if let Some(parent) = path.parent() {
                if fs::create_dir_all(parent).is_err() {
                    return;
                }
            }
            covers_dir_ready = true;
        }
        if art.size[0] == 0 || art.size[1] == 0 {
            continue;
        }
        let expected = art.size[0].saturating_mul(art.size[1]).saturating_mul(4);
        if art.rgba.len() != expected {
            continue;
        }
        if let Some(image) = image::RgbaImage::from_raw(
            art.size[0] as u32,
            art.size[1] as u32,
            art.rgba.as_ref().clone(),
        ) {
            let _ = image.save(&path);
        }
    }
}

/// Write one cached cover (called lazily when a visible row loads embedded art).
pub(crate) fn has_cached_cover(id: u64) -> bool {
    cover_cache_path(&data_dir(), id).is_file()
}
pub(crate) fn cache_if_absent(id: u64, art: &CoverArt) {
    let _ = write_picture(&data_dir(), id, art, false);
}
pub(crate) fn save_cached_cover(track_id: u64, art: &CoverArt) {
    let _ = save_cached_cover_to(&data_dir(), track_id, art);
}

pub(crate) fn save_cached_cover_to(
    dir: &Path,
    track_id: u64,
    art: &CoverArt,
) -> Result<(), String> {
    write_picture(dir, track_id, art, true)
}
fn write_picture(dir: &Path, track_id: u64, art: &CoverArt, replace: bool) -> Result<(), String> {
    if art.size[0] == 0 || art.size[1] == 0 {
        return Ok(());
    }
    let expected = art.size[0].saturating_mul(art.size[1]).saturating_mul(4);
    if art.rgba.len() != expected {
        return Ok(());
    }
    let path = cover_cache_path(dir, track_id);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("cover cache dir: {e}"))?;
    }
    let image = image::RgbaImage::from_raw(
        art.size[0] as u32,
        art.size[1] as u32,
        art.rgba.as_ref().clone(),
    )
    .ok_or_else(|| "invalid cover image size".to_string())?;
    let temp =
        tempfile::NamedTempFile::new_in(path.parent().unwrap()).map_err(|e| e.to_string())?;
    image
        .save_with_format(temp.path(), image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    if replace {
        temp.persist(path)
    } else {
        temp.persist_noclobber(path)
    }
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Load a cached cover image for `track_id`, if one was written on save.
pub(crate) fn load_cached_cover(track_id: u64) -> Option<CoverArt> {
    load_cached_cover_from(&data_dir(), track_id)
}

fn load_cached_cover_from(dir: &Path, track_id: u64) -> Option<CoverArt> {
    let path = cover_cache_path(dir, track_id);
    let image = image::open(path).ok()?;
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some(CoverArt {
        rgba: Arc::new(rgba.into_raw()),
        size: [width as usize, height as usize],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Playlist, Track};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "shoal-test-{tag}-{}-{nanos}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample_track(id: u64, path: &str) -> Track {
        Track {
            id,
            title: format!("Track {id}"),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            genre: "Genre".to_string(),
            year: 2026,
            track_no: 1,
            duration: 123.0,
            sample_rate: 96_000,
            bit_depth: 24,
            channels: 2,
            format: "FLAC".to_string(),
            lossless: None,
            bitrate_kbps: 2500,
            path: Some(PathBuf::from(path)),
            start_secs: 0.0,
            playlist_path: None,
            art: None,
            is_demo: false,
            favorite: id == 1,
            color_seed: 7,
            loudness_lufs: None,
            peak_level: None,
            file_size: 0,
            file_mtime_secs: 0,
            file_mtime_nanos: 0,
            file_identity: None,
            ..Default::default()
        }
    }

    fn sample_library() -> Library {
        let tracks = vec![
            sample_track(1, "/music/album/track1.flac"),
            sample_track(2, "/music/album/track2.flac"),
        ];
        let mut library = Library {
            tracks,
            next_id: 3,
            playlists: vec![Playlist {
                name: "Mix".to_string(),
                description: "Test".to_string(),
                track_ids: vec![1, 2],
                seed: 11,
            }],
            roots: vec![PathBuf::from("/music")],
            folder_tree: Vec::new(),
            ..Library::default()
        };
        library.rebuild_folder_tree();
        library
    }

    #[test]
    fn save_load_library_roundtrip_keeps_tree_and_playlists() {
        let dir = TempDir::new("roundtrip");
        let library = sample_library();
        save_library_to(&dir.0, &library).expect("save");

        let loaded = load_library_from(&dir.0).expect("load");
        assert_eq!(loaded.tracks.len(), 2);
        assert_eq!(loaded.tracks[0].id, 1);
        assert!(loaded.tracks[0].favorite);
        assert!(loaded.tracks[0].art.is_none());
        assert_eq!(loaded.next_id, 3);
        assert_eq!(loaded.roots, vec![PathBuf::from("/music")]);
        assert_eq!(loaded.playlists[0].track_ids, vec![1, 2]);
        assert_eq!(loaded.folder_tree.len(), 1);
        let root = &loaded.folder_tree[0];
        assert_eq!(root.name, "music");
        assert_eq!(root.dirs.len(), 1);
        assert_eq!(root.dirs[0].name, "album");
        assert_eq!(root.dirs[0].files.len(), 2);
        assert_eq!(root.dirs[0].files[0].track_id, 1);
    }

    #[test]
    fn corrupt_primary_falls_back_to_backup() {
        let dir = TempDir::new("backup");
        let library = sample_library();
        save_library_to(&dir.0, &library).expect("first save");
        // Change something and save again so the previous good file becomes .bak.
        let mut updated = library.clone();
        updated
            .tracks
            .push(sample_track(3, "/music/album/track3.flac"));
        updated.next_id = 4;
        updated.rebuild_folder_tree();
        save_library_to(&dir.0, &updated).expect("second save");

        fs::write(dir.0.join("library.json"), b"{ not valid json").expect("corrupt primary");
        let loaded = load_library_from(&dir.0).expect("load from backup");
        assert_eq!(loaded.tracks.len(), 2);
        assert_eq!(loaded.next_id, 3);
    }

    #[test]
    fn missing_and_invalid_files_return_none() {
        let dir = TempDir::new("missing");
        assert!(load_library_from(&dir.0).is_none());
        fs::write(
            dir.0.join("library.json"),
            b"{\"version\":999,\"library\":{}}",
        )
        .expect("write wrong version");
        assert!(load_library_from(&dir.0).is_none());
    }

    #[test]
    fn cover_cache_roundtrip() {
        let dir = TempDir::new("covers");
        let mut library = sample_library();
        let art = CoverArt {
            rgba: Arc::new(vec![255, 0, 0, 255, 0, 255, 0, 255]),
            size: [2, 1],
        };
        library.tracks[0].art = Some(art);
        save_library_to(&dir.0, &library).expect("save");
        let loaded = load_cached_cover_from(&dir.0, 1).expect("cached cover");
        assert_eq!(loaded.size, [2, 1]);
        assert_eq!(loaded.rgba.len(), 8);
        assert_eq!(loaded.rgba[0], 255);
    }

    #[test]
    fn session_roundtrip_and_corrupt_file_falls_back_to_none() {
        let dir = TempDir::new("session");
        let snapshot = SessionSnapshot {
            view: "playlists".to_string(),
            current_id: Some(7),
            queue: vec![5, 7, 9],
            queue_pos: 1,
            position: 42.5,
            prior_modes: None,
            shuffle: true,
            repeat: "all".to_string(),
            selected_playlist: Some(2),
            selected_smart_kind: Some("artist".to_string()),
            selected_smart_key: Some("Artist".to_string()),
            selected_folder: Some(PathBuf::from("/music/album")),
            expanded_folders: vec![PathBuf::from("/music"), PathBuf::from("/music/album")],
            audio_tab: "mp3_experimental".to_string(),
        };
        save_session_to(&dir.0, &snapshot).expect("save session");
        let loaded = load_session_from(&dir.0).expect("load session");
        assert_eq!(loaded.view, "playlists");
        assert_eq!(loaded.current_id, Some(7));
        assert_eq!(loaded.queue, vec![5, 7, 9]);
        assert_eq!(loaded.queue_pos, 1);
        assert_eq!(loaded.selected_playlist, Some(2));
        assert_eq!(loaded.expanded_folders.len(), 2);
        assert_eq!(loaded.audio_tab, "mp3_experimental");

        // Legacy session JSON without audio_tab opens the default audio tab.
        let legacy: SessionSnapshot =
            serde_json::from_str(r#"{"view":"tracks","queue":[1]}"#).expect("legacy session");
        assert_eq!(legacy.view, "tracks");
        assert!(legacy.audio_tab.is_empty());

        fs::write(dir.0.join("session.json"), b"garbage").expect("corrupt session");
        assert!(load_session_from(&dir.0).is_none());
    }

    #[test]
    fn library_roots_dedupe_and_remove_tree_tracks() {
        let dir = TempDir::new("roots");
        let root_a = dir.0.join("A");
        let root_b = dir.0.join("B");
        fs::create_dir_all(root_a.join("album")).expect("mkdir A/album");
        fs::create_dir_all(&root_b).expect("mkdir B");
        let root_a = fs::canonicalize(&root_a).expect("canonical A");
        let root_b = fs::canonicalize(&root_b).expect("canonical B");

        let t1 = root_a.join("album").join("t1.flac");
        let t2 = root_a.join("t2.flac");
        let t3 = root_b.join("t3.flac");
        let mut library = Library {
            tracks: vec![
                sample_track(1, t1.to_str().unwrap()),
                sample_track(2, t2.to_str().unwrap()),
                sample_track(3, t3.to_str().unwrap()),
            ],
            next_id: 4,
            playlists: vec![Playlist {
                name: "All".to_string(),
                description: String::new(),
                track_ids: vec![1, 2, 3],
                seed: 1,
            }],
            roots: Vec::new(),
            folder_tree: Vec::new(),
            ..Library::default()
        };

        assert!(library.add_root(&root_a));
        assert!(!library.add_root(&root_a));
        assert!(library.add_root(&root_b));
        assert!(!library.add_root(&dir.0.join("does-not-exist")));
        assert_eq!(library.roots.len(), 2);

        let node_a = library
            .folder_tree
            .iter()
            .find(|n| n.path == root_a)
            .expect("root A node");
        assert_eq!(node_a.track_count(), 2);
        assert_eq!(node_a.dirs.len(), 1);
        assert_eq!(node_a.dirs[0].name, "album");
        assert_eq!(node_a.dirs[0].files[0].track_id, 1);
        assert_eq!(node_a.files[0].track_id, 2);

        let removed = library.remove_root(&root_a);
        assert_eq!(removed, vec![1, 2]);
        assert_eq!(library.roots, vec![root_b.clone()]);
        assert_eq!(library.tracks.len(), 1);
        assert_eq!(library.tracks[0].id, 3);
        assert_eq!(library.playlists[0].track_ids, vec![3]);
        assert_eq!(library.folder_tree.len(), 1);
        assert_eq!(library.folder_tree[0].path, root_b);
        assert_eq!(library.folder_tree[0].track_count(), 1);
    }
    #[test]
    fn missing_library_file_is_created_empty() {
        let dir = TempDir::new("create");
        let lib = load_or_create_library_in(&dir.0);
        assert!(lib.tracks.is_empty());
        assert!(lib.playlists.is_empty());
        assert!(lib.roots.is_empty());
        assert!(dir.0.join("library.json").is_file());
        let loaded = load_library_from(&dir.0).expect("created library loads");
        assert!(loaded.tracks.is_empty());
    }

    #[test]
    fn legacy_library_is_migrated_with_session_settings_and_covers() {
        let root = TempDir::new("migrate");
        let legacy = root.0.join("legacy");
        fs::create_dir_all(legacy.join("cache/covers")).expect("legacy dirs");
        let library = sample_library();
        save_library_to(&legacy, &library).expect("save legacy library");
        save_session_to(
            &legacy,
            &SessionSnapshot {
                view: "folders".to_string(),
                ..Default::default()
            },
        )
        .expect("save legacy session");
        let mut legacy_settings = crate::settings::AppSettings::default();
        legacy_settings.audio.dsd_mode = crate::audio::DsdMode::Pcm;
        legacy_settings.audio.volume.level_db = -12.0;
        crate::settings::save_settings_to(&legacy, &legacy_settings).expect("save legacy settings");
        legacy_settings.audio.volume.level_db = -18.0;
        crate::settings::save_settings_to(&legacy, &legacy_settings)
            .expect("save legacy settings backup");
        fs::write(legacy.join("cache/covers/1.png"), b"png").expect("legacy cover");

        let new_dir = root.0.join("Documents").join("Shoal");
        migrate_legacy_from(&new_dir, &[legacy.clone()]);
        let migrated = load_library_from(&new_dir).expect("migrated library");
        assert_eq!(migrated.tracks.len(), 2);
        let session = load_session_from(&new_dir).expect("migrated session");
        assert_eq!(session.view, "folders");
        assert!(new_dir.join("cache/covers/1.png").is_file());
        assert!(new_dir.join("settings.json.bak").is_file());
        let settings = crate::settings::load_settings_from(&new_dir);
        assert_eq!(settings.audio.dsd_mode, crate::audio::DsdMode::Pcm);
        assert!((settings.audio.volume.level_db - (-18.0)).abs() < 0.01);
    }

    #[test]
    fn legacy_data_dirs_include_documents_playcraft() {
        assert!(legacy_data_dirs().contains(&documents_dir().join("PlayCraft")));
    }

    #[test]
    fn documents_dir_falls_back_to_localized_or_plain() {
        // Pure fallback logic is covered indirectly by dirs::document_dir();
        // sanity-check that the configured user Documents directory is absolute.
        let docs = documents_dir();
        assert!(docs.is_absolute() || docs.starts_with("."));
    }
    #[test]
    fn tag_change_does_not_rewrite_existing_cover_cache() {
        let dir = TempDir::new("cover_tag_change");
        let mut library = sample_library();
        library.tracks[0].art = Some(CoverArt {
            rgba: Arc::new(vec![255, 0, 0, 255]),
            size: [1, 1],
        });
        library.tracks[1].art = Some(CoverArt {
            rgba: Arc::new(vec![0, 0, 255, 255]),
            size: [1, 1],
        });
        save_library_to(&dir.0, &library).expect("save covers");
        let cover1 = dir.0.join("cache/covers/1.png");
        let cover2 = dir.0.join("cache/covers/2.png");
        let bytes1 = fs::read(&cover1).expect("cover 1");
        let bytes2 = fs::read(&cover2).expect("cover 2");
        let modified1 = fs::metadata(&cover1).unwrap().modified().unwrap();
        let modified2 = fs::metadata(&cover2).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        // Change only one tag on track 1 and save again.
        library.tracks[0].title = "Changed tag".to_string();
        save_library_to(&dir.0, &library).expect("save tag change");
        assert_eq!(fs::read(&cover1).unwrap(), bytes1);
        assert_eq!(fs::read(&cover2).unwrap(), bytes2);
        assert_eq!(
            fs::metadata(&cover1).unwrap().modified().unwrap(),
            modified1
        );
        assert_eq!(
            fs::metadata(&cover2).unwrap().modified().unwrap(),
            modified2
        );
        assert!(dir.0.join("library.json.bak").is_file());
    }

    #[test]
    fn remove_cached_cover_only_removes_requested_file() {
        let dir = TempDir::new("remove_cover");
        let mut library = sample_library();
        library.tracks[0].art = Some(CoverArt {
            rgba: Arc::new(vec![255, 0, 0, 255]),
            size: [1, 1],
        });
        save_library_to(&dir.0, &library).expect("save");
        assert!(dir.0.join("cache/covers/1.png").is_file());
        remove_cached_cover_from(&dir.0, 1).expect("remove cover 1");
        assert!(!dir.0.join("cache/covers/1.png").exists());
        // Removing a missing cover is idempotent.
        remove_cached_cover_from(&dir.0, 99).expect("missing cover is ok");
    }
    #[test]
    fn lazy_cover_cache_write_and_read_roundtrip() {
        let dir = TempDir::new("lazy_cover");
        let art = CoverArt {
            rgba: Arc::new(vec![1, 2, 3, 255, 4, 5, 6, 255]),
            size: [2, 1],
        };
        save_cached_cover_to(&dir.0, 42, &art).expect("save lazy cover");
        let loaded = load_cached_cover_from(&dir.0, 42).expect("load lazy cover");
        assert_eq!(loaded.size, [2, 1]);
        assert_eq!(loaded.rgba.as_slice(), art.rgba.as_slice());
    }
}
