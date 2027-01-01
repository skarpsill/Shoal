use super::*;

use super::test_wav::{pcm16_wav_bytes, write_temp_file};
use crate::model::Track;

fn wav_path_and_track() -> (std::path::PathBuf, Track) {
    let frames: Vec<[i16; 2]> = (0..8_000)
        .map(|i| {
            let v = (i % 1_000) as i16 * 20 - 10_000;
            [v, -v]
        })
        .collect();
    let path = write_temp_file("cue_segment", "wav", &pcm16_wav_bytes(2, 8_000, &frames));
    let track = Track {
        id: 0,
        title: "Segment".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        genre: "Genre".into(),
        year: 0,
        track_no: 1,
        duration: 0.25,
        sample_rate: 8_000,
        bit_depth: 16,
        channels: 2,
        format: "WAV".into(),
        lossless: Some(true),
        bitrate_kbps: 256,
        path: Some(path.clone()),
        start_secs: 0.25,
        playlist_path: Some(path.with_extension("cue")),
        art: None,
        is_demo: false,
        favorite: false,
        color_seed: 1,
        loudness_lufs: None,
        peak_level: None,
        file_size: 0,
        file_mtime_secs: 0,
        file_mtime_nanos: 0,
        file_identity: None,
        ..Default::default()
    };
    (path, track)
}

#[test]
fn cue_segment_source_reads_and_seeks_within_bounds() {
    let (path, track) = wav_path_and_track();
    let mut direct = crate::audio::formats::wav::WavRawSource::open(&path).unwrap();
    direct.seek(0.25);
    let mut expected = Vec::new();
    direct.read(&mut expected, 2_000);

    let mut seg = crate::audio::engine::open_raw_source(&track, &AudioSettings::default()).unwrap();
    assert!((seg.duration() - 0.25).abs() < 1e-9);
    let mut got = Vec::new();
    seg.read(&mut got, 10_000);
    assert_eq!(got, expected);
    assert_eq!(got.len(), 4_000);

    // Relative seek: 0.10 s into the segment == 0.35 s in the file.
    seg.seek(0.10);
    let mut after = Vec::new();
    seg.read(&mut after, 10_000);
    assert_eq!(after.len(), (0.15_f64 * 8_000.0).round() as usize * 2);
    direct.seek(0.35);
    let mut expected_after = Vec::new();
    direct.read(&mut expected_after, after.len() / 2);
    assert_eq!(after, expected_after);

    // Exact path is also bounded.
    let mut exact =
        crate::audio::engine::open_raw_source(&track, &AudioSettings::default()).unwrap();
    let mut samples = Vec::new();
    assert!(exact.read_exact_i32(&mut samples, 10_000));
    assert_eq!(samples.len(), 4_000);
    assert_eq!(exact.exact_bits(), Some(16));
    let _ = std::fs::remove_file(path.with_extension("cue"));
    let _ = std::fs::remove_file(path);
}
