//! Reproducible large-library benchmark (ignored; run in release mode).
//!
//! Generates a synthetic library in a temporary `SHOAL_DATA_DIR` with Cyrillic,
//! CJK, Arabic metadata, duplicate names and repeated cover references, then
//! reports startup/RSS/first-frame/snapshot/search metrics. Never touches the
//! real Documents/Shoal directory.

use super::*;
use crate::model::Playlist;
use std::fs;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn synth_track(i: usize, root: &Path) -> Track {
    let n = i as u64 + 1;
    let artist = match i % 7 {
        0 => "Полярный квартет".to_string(),
        1 => "東京アンビエント".to_string(),
        2 => "فرقة الرياض".to_string(),
        3 => "Duplicate Name".to_string(),
        4 => "Duplicate Name".to_string(),
        5 => "Исполнитель с длинным именем".to_string(),
        _ => format!("Artist {}", i % 41),
    };
    let album = match i % 13 {
        0 => "Северное сияние".to_string(),
        1 => "同じアルバム".to_string(),
        2 => "ألبوم مكرر".to_string(),
        3 => "Same Album".to_string(),
        _ => format!("Album {}", i / 13),
    };
    let title = match i % 17 {
        0 => "同名曲".to_string(),
        1 => "Тихий горизонт".to_string(),
        2 => "أغنية مكررة".to_string(),
        3 => "Same Track".to_string(),
        _ => format!("Track {n} — {}", if i % 3 == 0 { "夜" } else { "ночь" }),
    };
    let genre = match i % 5 {
        0 => "Эмбиент".to_string(),
        1 => "爵士".to_string(),
        2 => "كلاسيكي".to_string(),
        _ => "Ambient".to_string(),
    };
    let ext = match i % 4 {
        0 => "flac",
        1 => "wav",
        2 => "m4a",
        _ => "dsf",
    };
    let dsd = ext == "dsf";
    let path = root
        .join(format!("disc-{:03}", i / 500))
        .join(format!("folder-{:04}", i / 25))
        .join(format!("{:05}-{}.{}", i, title, ext));
    Track {
        id: n,
        title,
        artist,
        album,
        genre,
        year: 1990 + (i % 35) as u16,
        track_no: (i % 24 + 1) as u16,
        duration: 120.0 + (i % 240) as f64,
        sample_rate: if dsd {
            2_822_400
        } else if i % 9 == 0 {
            96_000
        } else {
            44_100
        },
        bit_depth: if dsd {
            1
        } else if i % 6 == 0 {
            24
        } else {
            16
        },
        channels: if i % 11 == 0 { 1 } else { 2 },
        format: if dsd {
            "DSD64".to_string()
        } else {
            ext.to_ascii_uppercase()
        },
        lossless: Some(true),
        bitrate_kbps: 900 + (i % 1500) as u32,
        path: Some(path),
        start_secs: 0.0,
        playlist_path: None,
        art: None,
        is_demo: false,
        favorite: i % 9 == 0,
        color_seed: (i % 64) as u32,
        loudness_lufs: if i % 3 == 0 {
            Some(-16.0 - (i % 7) as f32)
        } else {
            None
        },
        peak_level: if i % 3 == 0 { Some(0.8) } else { None },
        file_size: 0,
        file_mtime_secs: 0,
        file_mtime_nanos: 0,
        file_identity: None,
        ..Default::default()
    }
}

fn synth_library(count: usize, root: &Path) -> Library {
    let floors: Vec<Track> = (0..count).map(|i| synth_track(i, root)).collect();
    let ids: Vec<u64> = floors.iter().map(|t| t.id).collect();
    let hires: Vec<u64> = floors
        .iter()
        .filter(|t| t.is_hires())
        .map(|t| t.id)
        .collect();
    let mut library = Library {
        tracks: floors,
        next_id: count as u64 + 1,
        playlists: vec![
            Playlist {
                name: "Вся медиатека".to_string(),
                description: "Все треки вашей коллекции".to_string(),
                track_ids: ids.clone(),
                seed: 101,
            },
            Playlist {
                name: "Hi-Res отбор".to_string(),
                description: "Только треки выше качества CD".to_string(),
                track_ids: hires,
                seed: 102,
            },
        ],
        roots: vec![root.to_path_buf()],
        folder_tree: Vec::new(),
        ..Library::default()
    };
    library.rebuild_folder_tree();
    library
}

#[allow(dead_code)]
fn linear_search_ids(library: &Library, query: &str) -> Vec<u64> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return library.tracks.iter().map(|t| t.id).collect();
    }
    // Mirrors the pre-index implementation in views.rs (rebuilds text per track).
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

fn rss_mb() -> f64 {
    let statm = fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let resident: u64 = statm
        .split_whitespace()
        .nth(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    resident as f64 * 4096.0 / (1024.0 * 1024.0)
}

fn bench_dir(tag: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("shoal-bench-{tag}-{}-{unique}", std::process::id()))
}

#[test]
#[ignore = "Run alone in release mode: SHOAL_BENCH_TRACKS=100000 cargo test --release bench_large_library -- --ignored --nocapture"]
fn bench_large_library() {
    use eframe::App;
    let counts: Vec<usize> = std::env::var("SHOAL_BENCH_TRACKS")
        .ok()
        .and_then(|s| {
            s.split(',')
                .map(|p| p.trim().parse::<usize>().ok())
                .collect::<Option<Vec<_>>>()
        })
        .unwrap_or_else(|| vec![1_000, 10_000, 100_000]);
    let iterations: usize = std::env::var("SHOAL_BENCH_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(15);
    let queries = [
        "",
        "ночь",
        "Полярный",
        "東京",
        "ألبوم",
        "same track",
        "flac 1990",
        "folder-0001",
    ];

    for count in counts {
        let dir = bench_dir(&format!("n{count}"));
        let root = dir.join("music");
        fs::create_dir_all(dir.join("cache/covers")).expect("mkdir bench data");
        fs::create_dir_all(&root).expect("mkdir bench music");
        let library = synth_library(count, &root);
        std::env::set_var("SHOAL_DATA_DIR", &dir);
        let t0 = Instant::now();
        storage::save_library(&library).expect("save synthetic library");
        let snapshot_bytes = fs::metadata(dir.join("library.json"))
            .map(|m| m.len())
            .unwrap_or(0);
        let session = storage::SessionSnapshot {
            view: "tracks".to_string(),
            current_id: Some(1),
            queue: library.tracks.iter().map(|t| t.id).collect(),
            queue_pos: 0,
            position: 0.0,
            prior_modes: None,
            shuffle: false,
            repeat: "off".to_string(),
            selected_playlist: None,
            selected_smart_kind: None,
            selected_smart_key: None,
            selected_folder: None,
            expanded_folders: Vec::new(),
            audio_tab: "output".to_string(),
        };
        storage::save_session(&session).expect("save synthetic session");
        let write_ms = t0.elapsed().as_secs_f64() * 1000.0;

        // Cold (first) and warm (repeat) start: load the persisted snapshot.
        let cold_start = Instant::now();
        let ctx = Context::default();
        crate::i18n::set("ru");
        let mut app = ShoalApp::new(
            &CreationContext::_new_kittest(ctx.clone()),
            Some("unused.png".into()),
        );
        // Screenshot mode skips sessions; restore the persisted queue so the
        // first-frame measurement reflects normal playback state.
        app.queue = session.queue.clone();
        app.current_id = session.current_id;
        app.view = View::Tracks;
        let cold_ms = cold_start.elapsed().as_secs_f64() * 1000.0;
        let rss_after_start = rss_mb();

        let warm_start = Instant::now();
        let ctx2 = Context::default();
        let mut app2 = ShoalApp::new(
            &CreationContext::_new_kittest(ctx2.clone()),
            Some("unused.png".into()),
        );
        app2.queue = session.queue.clone();
        app2.current_id = session.current_id;
        app2.view = View::Tracks;
        let warm_ms = warm_start.elapsed().as_secs_f64() * 1000.0;

        // First visible frame of the Tracks view.
        let mut frame = eframe::Frame::_new_kittest();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0));
        let first_frame = Instant::now();
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| app.ui(ui, &mut frame),
        );
        let mut out = out;
        out.textures_delta.clear();
        let first_frame_ms = first_frame.elapsed().as_secs_f64() * 1000.0;

        // Now Playing with the full queue visible (queue-panel virtualization).
        app.view = View::NowPlaying;
        let now_frame = Instant::now();
        let mut out2 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| app.ui(ui, &mut frame),
        );
        out2.textures_delta.clear();
        let now_playing_frame_ms = now_frame.elapsed().as_secs_f64() * 1000.0;

        // First search pays the one-time lowercase index build; p95 is
        // measured after it (matching interactive keystrokes after opening search).
        let first_search = Instant::now();
        let first_ids = app.library.search_ids("ночь");
        let first_search_ms = first_search.elapsed().as_secs_f64() * 1000.0;
        let mut search_times = Vec::new();
        let mut result_count = first_ids.len();
        for qi in 0..iterations {
            let query = queries[qi % queries.len()];
            let started = Instant::now();
            let ids = app.library.search_ids(query);
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            result_count = ids.len();
            search_times.push(elapsed);
        }
        search_times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let p95 = search_times[(search_times.len() as f64 * 0.95).ceil() as usize - 1];

        let rss_after_frame = rss_mb();
        println!(
            "BENCH tracks={count} snapshot_bytes={snapshot_bytes} write_ms={write_ms:.1} cold_start_ms={cold_ms:.1} warm_start_ms={warm_ms:.1} first_frame_ms={first_frame_ms:.1} now_playing_frame_ms={now_playing_frame_ms:.1} first_search_ms={first_search_ms:.3} search_p95_ms={p95:.3} last_query_results={result_count} rss_start_mb={rss_after_start:.1} rss_frame_mb={rss_after_frame:.1}"
        );

        drop(out);
        drop(out2);
        let _ = fs::remove_dir_all(&dir);
        let _ = Duration::from_millis(0);
    }
}
