use super::*;

// --- Symphonia WAV decoding -------------------------------------------

fn write_test_wav(path: &Path) -> std::io::Result<()> {
    let sr: u32 = 44100;
    let frames: usize = 4410;
    let channels: u16 = 2;
    let bits: u16 = 16;
    let data_size = (frames * channels as usize * 2) as u32;

    let mut buf: Vec<u8> = Vec::new();
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_size).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&channels.to_le_bytes());
    buf.extend_from_slice(&sr.to_le_bytes());
    buf.extend_from_slice(&(sr * channels as u32 * (bits as u32 / 8)).to_le_bytes());
    buf.extend_from_slice(&(channels * bits / 8).to_le_bytes());
    buf.extend_from_slice(&bits.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_size.to_le_bytes());
    for i in 0..frames {
        let phase = i as f32 * 0.04;
        let l = (phase.sin() * 12000.0) as i16;
        let r = (phase.cos() * 9000.0) as i16;
        buf.extend_from_slice(&l.to_le_bytes());
        buf.extend_from_slice(&r.to_le_bytes());
    }
    std::fs::write(path, &buf)
}

#[test]
fn symphonia_decodes_wav_and_seeks() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "aura_audio_test_{}_{}.wav",
        std::process::id(),
        unique
    ));
    write_test_wav(&path).expect("write temp wav");

    let result = std::panic::catch_unwind(|| {
        let mut src = SymphoniaRawSource::open(&path, 0.0, 0).expect("open wav");
        assert_eq!(src.sample_rate(), 44100);
        assert!(
            (src.duration() - 0.1).abs() < 0.01,
            "duration was {}",
            src.duration()
        );

        let mut out = Vec::new();
        src.read(&mut out, 10000);
        assert_eq!(out.len(), 4410 * 2);
        assert!(out.iter().any(|s| s.abs() > 0.05));
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));

        // EOF: a second read returns nothing.
        let mut more = Vec::new();
        src.read(&mut more, 100);
        assert!(more.is_empty());

        // Seek backwards and read again.
        src.seek(0.05);
        let mut tail = Vec::new();
        src.read(&mut tail, 10000);
        assert!(!tail.is_empty(), "seek should yield audio");
        assert!(tail.iter().any(|s| s.abs() > 0.05));
        assert!(tail.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    });

    let _ = std::fs::remove_file(&path);
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

#[test]
fn symphonia_open_reports_error_for_garbage() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "aura_audio_bad_{}_{}.bin",
        std::process::id(),
        unique
    ));
    std::fs::write(&path, b"this is definitely not an audio file").expect("write garbage");
    let res = SymphoniaRawSource::open(&path, 0.0, 0);
    let _ = std::fs::remove_file(&path);
    assert!(res.is_err(), "garbage file must not open as audio");
    let err = match res {
        Err(e) => e,
        Ok(_) => String::new(),
    };
    assert!(!err.is_empty());
}

#[test]
fn symphonia_open_reports_error_for_missing_file() {
    let path = std::env::temp_dir().join("aura_audio_definitely_missing_12345.flac");
    let res = SymphoniaRawSource::open(&path, 0.0, 44100);
    assert!(res.is_err());
    if let Err(msg) = res {
        assert!(msg.contains("Не удалось открыть файл"), "msg: {msg}");
    }
}
#[test]
#[ignore = "requires a working system audio output device"]
fn real_output_smoke() {
    let lib = crate::model::Library::new_demo();
    let track = lib.track(1).expect("demo track");
    // Prefer the normal desktop output for this smoke test; native hw may be busy.
    let dev_idx = list_output_devices()
        .iter()
        .position(|d| !d.is_direct())
        .or(Some(0));
    let engine = match AudioEngine::start(
        track,
        dev_idx,
        0.0,
        0.3,
        EqSettings::default(),
        true,
        true,
        DsdMode::Pcm,
        DsdPcmRatio::X16,
    ) {
        Ok(e) => e,
        Err(err) => panic!("audio engine failed to open output: {err}"),
    };
    println!("output info: {:?}", engine.info());
    std::thread::sleep(std::time::Duration::from_millis(600));
    let pos = engine.position_secs();
    println!("position after 600ms: {pos}");
    assert!(pos > 0.05, "playback position did not advance: {pos}");
    engine.seek(1.0);
    std::thread::sleep(std::time::Duration::from_millis(250));
    let pos2 = engine.position_secs();
    println!("position after seek+250ms: {pos2}");
    assert!(pos2 > 1.0, "seek did not move playback: {pos2}");
}

#[test]
#[ignore = "set AURA_TEST_FLAC to a hi-res FLAC file and run manually"]
fn flac_file_scan_decode_and_play_smoke() {
    let path = std::env::var("AURA_TEST_FLAC").expect("AURA_TEST_FLAC");
    let report = crate::model::scan_path(Path::new(&path));
    assert_eq!(report.tracks.len(), 1, "scan should find one FLAC");
    let track = &report.tracks[0];
    println!(
        "scanned: {:?} {} {}Hz {}bit {}ch {:.2}s",
        track.title,
        track.format,
        track.sample_rate,
        track.bit_depth,
        track.channels,
        track.duration
    );
    assert_eq!(track.format, "FLAC");
    assert_eq!(track.sample_rate, 192000);
    assert_eq!(track.bit_depth, 24);
    assert!(track.is_hires());
    let mut raw = SymphoniaRawSource::open(
        Path::new(&track.path.as_ref().unwrap()),
        track.duration,
        track.sample_rate,
    )
    .expect("open flac");
    let mut out = Vec::new();
    raw.read(&mut out, 4096);
    assert!(
        out.len() > 2000,
        "flac decode produced {} samples",
        out.len()
    );
    assert!(out.iter().any(|s| s.abs() > 0.05), "decoded flac is silent");
    println!("decoded first block: {} samples", out.len());

    let dev_idx = list_output_devices()
        .iter()
        .position(|d| !d.is_direct())
        .or(Some(0));
    let engine = AudioEngine::start(
        track,
        dev_idx,
        0.0,
        0.25,
        EqSettings::default(),
        true,
        true,
        DsdMode::Pcm,
        DsdPcmRatio::X16,
    )
    .expect("open output for flac");
    println!("flac output info: {:?}", engine.info());
    std::thread::sleep(std::time::Duration::from_millis(500));
    let pos = engine.position_secs();
    println!("flac position after 500ms: {pos}");
    assert!(pos > 0.05);
}
