use super::*;

use super::test_alac::{alac_fixture_path, alac_fixture_raw, raw_s16_left};
use super::test_dsd::{temp_audio_path, write_test_dff, write_test_dsf};
use super::test_dsp::{ExactIntSource, ToneSource};
use super::test_flac::{flac_fixture_path, flac_fixture_raw};
use super::test_pipeline::{collect_frames, FakeRawSource};
use super::test_wav::{pcm16_wav_bytes, write_temp_file};
#[test]
fn dsd_pcm_prefetch_matches_direct_read_and_seek() {
    use super::super::prefetch::Prefetch;
    for extension in ["dsf", "dff", "wv"] {
        let path = temp_audio_path("prefetch", extension);
        match extension {
            "dsf" => write_test_dsf(&path),
            "dff" => write_test_dff(&path),
            _ => std::fs::write(
                &path,
                include_bytes!("../../../tests/fixtures/wavpack/wavpack_dsd_fast.wv"),
            )
            .unwrap(),
        }
        for ratio in [DsdPcmRatio::X16, DsdPcmRatio::X8] {
            let open = || -> Box<dyn RawSource> {
                if extension == "wv" {
                    Box::new(WavPackRawSource::open_with_ratio(&path, ratio).unwrap())
                } else {
                    Box::new(DsdRawSource::open(&path, ratio).unwrap())
                }
            };
            let mut direct = open();
            let mut buffered = Prefetch::new(open()).unwrap();
            for start in [None, Some(0.005), Some(0.)] {
                if let Some(secs) = start {
                    direct.seek(secs);
                    buffered.seek(secs);
                }
                let mut expected = Vec::new();
                direct.read(&mut expected, 20000);
                assert!(!expected.is_empty());
                let mut actual = Vec::new();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
                loop {
                    let n = actual.len();
                    buffered.read(&mut actual, 127);
                    if n == actual.len() {
                        if !buffered.pending() {
                            break;
                        }
                        assert!(std::time::Instant::now() < deadline);
                        std::thread::yield_now();
                    }
                }
                assert_eq!(
                    expected.len(),
                    actual.len(),
                    "{extension} {ratio:?} {start:?}"
                );
                assert!(expected == actual, "{extension} {ratio:?} {start:?}");
            }
        }
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn dsd_pcm_seek_8x_preserves_odd_frames() {
    for ext in ["dsf", "dff"] {
        let path = temp_audio_path("oddseek", ext);
        if ext == "dsf" {
            write_test_dsf(&path)
        } else {
            write_test_dff(&path)
        }
        let mut raw = DsdRawSource::open(&path, DsdPcmRatio::X8).unwrap();
        let mut full = Vec::new();
        raw.read(&mut full, 10000);
        assert_eq!(full.len(), 8192 * 2);
        raw.seek(0.);
        let mut split = Vec::new();
        raw.read(&mut split, 1);
        raw.read(&mut split, 8191);
        assert!(full == split);
        raw.seek(7001.25 / raw.sample_rate() as f64);
        let mut tail = Vec::new();
        raw.read(&mut tail, 8192);
        assert_eq!(tail.len(), (8192 - 7001) * 2);
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn gapless_source_boundaries_preserve_single_frame_and_odd_split() {
    let samples: Vec<_> = (1..=4100).map(|i| [i, -i]).collect();
    let render = |part: &[[i32; 2]]| {
        let make = || {
            SourcePlayer::new(
                Box::new(ExactIntSource::new(48000, 32, part)),
                48000,
                EqSettings::default(),
                0.,
            )
        };
        let mut player = make();
        let mut exact = vec![0; part.len() * 2 + 2];
        assert_eq!(
            player.fill_exact_i32_into(&mut exact, part.len() + 1),
            Some((part.len(), true))
        );
        exact.truncate(part.len() * 2);
        let mut dynamic = Vec::new();
        assert!(make().read_exact_i32(&mut dynamic, part.len() + 1));
        assert_eq!(dynamic, exact);
        let (float, done) = collect_frames(&mut make(), part.len() + 1, 1.);
        assert!(done);
        assert_eq!(float.len(), part.len());
        for (frame, ints) in float.iter().zip(part) {
            assert_eq!(*frame, ints.map(|v| v as f64 / 2147483648.));
        }
        exact
    };
    let mut joined = render(&samples[..2049]);
    joined.extend(render(&samples[2049..4099]));
    joined.extend(render(&samples[4099..]));
    assert_eq!(joined, render(&samples));
    assert_eq!(joined, samples.concat());
}

#[test]
fn source_player_gapless_chain_float_marks_boundary_and_continues() {
    let mut player = SourcePlayer::new(
        Box::new(FakeRawSource::constant(48000, 3. / 48000., 0.25)),
        48000,
        EqSettings::default(),
        0.,
    );
    player
        .queue_next_source(
            Box::new(FakeRawSource::constant(48000, 4. / 48000., 0.5)),
            0.0,
            false,
        )
        .unwrap();
    let mut out = vec![0.0f64; 10 * 2];
    let (w, fin) = player.fill_stereo(&mut out, 1.0);
    assert_eq!(w, 7);
    assert!(fin);
    for f in 0..3 {
        assert!((out[f * 2] - 0.25).abs() < 1e-9);
    }
    for f in 3..7 {
        assert!((out[f * 2] - 0.5).abs() < 1e-9);
    }
    assert_eq!(player.take_output_boundaries(), vec![3]);
}

#[test]
fn source_player_gapless_chain_exact_i32_is_bit_exact() {
    let a = ExactIntSource::new(48000, 32, &[[100, -100], [200, -200], [300, -300]]);
    let b = ExactIntSource::new(
        48000,
        32,
        &[[400, -400], [500, -500], [600, -600], [700, -700]],
    );
    let mut player = SourcePlayer::new(Box::new(a), 48000, EqSettings::default(), 0.);
    player.defer_output_gain();
    player.queue_next_source(Box::new(b), 0.0, true).unwrap();
    let mut out = vec![0i32; 10 * 2];
    assert_eq!(player.fill_exact_i32_into(&mut out, 10), Some((7, true)));
    assert_eq!(
        &out[..14],
        &[100, -100, 200, -200, 300, -300, 400, -400, 500, -500, 600, -600, 700, -700]
    );
    assert_eq!(player.take_output_boundaries(), vec![3]);
}

#[test]
fn source_player_gapless_chain_rejects_incompatible_sources() {
    let mut player = SourcePlayer::new(
        Box::new(FakeRawSource::constant(48000, 0.1, 0.25)),
        48000,
        EqSettings::default(),
        0.,
    );
    assert!(player
        .queue_next_source(
            Box::new(FakeRawSource::constant(96000, 0.1, 0.5)),
            0.0,
            false,
        )
        .is_err());

    let mut exact = SourcePlayer::new(
        Box::new(ExactIntSource::new(48000, 16, &[[100, -100]])),
        48000,
        EqSettings::default(),
        0.,
    );
    assert!(exact
        .queue_next_source(
            Box::new(ExactIntSource::new(48000, 24, &[[100, -100]])),
            0.0,
            true,
        )
        .is_err());
}

struct OffsetRampSource {
    rate: u32,
    start: u64,
    len: u64,
    pos: u64,
}

impl OffsetRampSource {
    fn new(rate: u32, start: u64, len: u64) -> Self {
        Self {
            rate,
            start,
            len,
            pos: 0,
        }
    }
}

impl RawSource for OffsetRampSource {
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn duration(&self) -> f64 {
        self.len as f64 / self.rate as f64
    }
    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        let n = (self.len - self.pos).min(wanted_frames as u64) as usize;
        for _ in 0..n {
            let idx = (self.start + self.pos) as f64;
            let v = (idx * 1.234_567e-4).sin() * 0.7;
            out.push(v);
            out.push(-v * 0.5);
            self.pos += 1;
        }
    }
    fn seek(&mut self, secs: f64) {
        let frame = (secs.max(0.0) * self.rate as f64).floor() as u64;
        self.pos = frame.min(self.len);
    }
}

struct FailingAfterSource {
    rate: u32,
    total: u64,
    pos: u64,
    failed: bool,
}

impl RawSource for FailingAfterSource {
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn duration(&self) -> f64 {
        self.total as f64 / self.rate as f64
    }
    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        if self.pos < self.total {
            let n = (self.total - self.pos).min(wanted_frames as u64) as usize;
            for i in 0..n {
                let v = (self.pos as usize + i) as f64 * 0.01 + 0.1;
                out.push(v);
                out.push(-v);
            }
            self.pos += n as u64;
            return;
        }
        self.failed = true;
    }
    fn decode_error(&self) -> Option<String> {
        self.failed.then(|| "decoder failed".to_string())
    }
    fn seek(&mut self, secs: f64) {
        let frame = (secs.max(0.0) * self.rate as f64).floor() as u64;
        self.pos = frame.min(self.total);
        self.failed = false;
    }
}

fn drain_exact_chain(mut player: SourcePlayer, chunk: usize) -> (Vec<i32>, Vec<usize>) {
    let mut out = Vec::new();
    let mut boundaries = Vec::new();
    loop {
        let mut buf = vec![0i32; chunk * 2];
        let Some((written, finished)) = player.fill_exact_i32_into(&mut buf, chunk) else {
            panic!("exact fill unexpectedly unavailable");
        };
        let base = out.len() / 2;
        out.extend_from_slice(&buf[..written * 2]);
        boundaries.extend(
            player
                .take_output_boundaries()
                .into_iter()
                .map(|o| base + o),
        );
        if finished {
            break;
        }
        assert!(written > 0, "exact fill stalled");
    }
    (out, boundaries)
}

fn drain_float_chain(mut player: SourcePlayer, chunk: usize) -> (Vec<f64>, Vec<usize>) {
    let mut out = Vec::new();
    let mut boundaries = Vec::new();
    loop {
        let mut buf = vec![0.0f64; chunk * 2];
        let (written, finished) = player.fill_stereo(&mut buf, 1.0);
        let base = out.len() / 2;
        out.extend_from_slice(&buf[..written * 2]);
        boundaries.extend(
            player
                .take_output_boundaries()
                .into_iter()
                .map(|o| base + o),
        );
        if finished {
            break;
        }
        assert!(written > 0, "float fill stalled");
    }
    (out, boundaries)
}

#[test]
fn source_player_gapless_chain_float_resampled_state_is_continuous() {
    const SRC: u32 = 48_000;
    const OUT: u32 = 44_100;
    let split = 3000u64;
    let total = 5500u64;

    let mut chained = SourcePlayer::new(
        Box::new(OffsetRampSource::new(SRC, 0, split)),
        OUT,
        EqSettings::default(),
        0.,
    );
    chained
        .queue_next_source(
            Box::new(OffsetRampSource::new(SRC, split, total - split)),
            0.0,
            false,
        )
        .unwrap();
    let (got, boundaries) = drain_float_chain(chained, 137);

    let reference = SourcePlayer::new(
        Box::new(OffsetRampSource::new(SRC, 0, total)),
        OUT,
        EqSettings::default(),
        0.,
    );
    let (expected, _) = drain_float_chain(reference, 137);

    assert_eq!(got.len(), expected.len());
    let max_diff = got
        .iter()
        .zip(&expected)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f64, f64::max);
    assert!(
        max_diff < 1e-12,
        "chained resampling diverged from continuous reference: {max_diff}"
    );
    assert_eq!(boundaries.len(), 1);
    let expected_boundary = ((split as f64) * OUT as f64 / SRC as f64).round() as usize;
    assert!(
        boundaries[0].abs_diff(expected_boundary) <= 1,
        "boundary {:?} differs from {}",
        boundaries,
        expected_boundary
    );
}

#[test]
fn source_player_gapless_chain_wav_flac_alac_is_exact() {
    // WAV 44.1k/16 + FLAC 44.1k/16.
    let frames_a: Vec<[i16; 2]> = (0..500)
        .map(|i| [(i * 61 - 12000) as i16, (12000 - i * 37) as i16])
        .collect();
    let wav_path = write_temp_file(
        "gapless_wav_flac",
        "wav",
        &pcm16_wav_bytes(2, 44_100, &frames_a),
    );
    let flac_path = flac_fixture_path("pcm16_44100_stereo.flac");
    let mut expected: Vec<i32> = frames_a
        .iter()
        .flat_map(|f| [(f[0] as i32) << 16, (f[1] as i32) << 16])
        .collect();
    expected.extend(raw_s16_left(&flac_fixture_raw("pcm16_44100_stereo")));

    let mut chain = SourcePlayer::new(
        Box::new(super::super::formats::wav::WavRawSource::open(&wav_path).unwrap()),
        44_100,
        EqSettings::default(),
        0.,
    );
    chain.defer_output_gain();
    chain
        .queue_next_source(
            Box::new(FlacRawSource::open(&flac_path).unwrap()),
            0.0,
            true,
        )
        .unwrap();
    let (got, boundaries) = drain_exact_chain(chain, 128);
    assert_eq!(got, expected, "WAV→FLAC exact stream");
    assert_eq!(boundaries, vec![frames_a.len()]);
    let _ = std::fs::remove_file(&wav_path);

    // ALAC 48k/16 + WAV 48k/16.
    let frames_b: Vec<[i16; 2]> = (0..600)
        .map(|i| [(i * 43 - 9000) as i16, (9000 - i * 29) as i16])
        .collect();
    let wav_b_path = write_temp_file(
        "gapless_alac_wav",
        "wav",
        &pcm16_wav_bytes(2, 48_000, &frames_b),
    );
    let alac_path = alac_fixture_path("pcm16_48000_stereo.m4a");
    let mut expected_b = raw_s16_left(&alac_fixture_raw("pcm16_48000_stereo"));
    expected_b.extend(
        frames_b
            .iter()
            .flat_map(|f| [(f[0] as i32) << 16, (f[1] as i32) << 16]),
    );
    let alac_frames = expected_b.len() / 2 - frames_b.len();
    let mut chain_b = SourcePlayer::new(
        Box::new(AlacRawSource::open(&alac_path).unwrap()),
        48_000,
        EqSettings::default(),
        0.,
    );
    chain_b.defer_output_gain();
    chain_b
        .queue_next_source(
            Box::new(super::super::formats::wav::WavRawSource::open(&wav_b_path).unwrap()),
            0.0,
            true,
        )
        .unwrap();
    let (got_b, boundaries_b) = drain_exact_chain(chain_b, 128);
    assert_eq!(got_b, expected_b, "ALAC→WAV exact stream");
    assert_eq!(boundaries_b, vec![alac_frames]);

    // Float path at unity is sample-for-sample identical too.
    let mut chain_float = SourcePlayer::new(
        Box::new(AlacRawSource::open(&alac_path).unwrap()),
        48_000,
        EqSettings::default(),
        0.,
    );
    chain_float
        .queue_next_source(
            Box::new(super::super::formats::wav::WavRawSource::open(&wav_b_path).unwrap()),
            0.0,
            false,
        )
        .unwrap();
    let (got_float, boundaries_float) = drain_float_chain(chain_float, 128);
    assert_eq!(boundaries_float, vec![alac_frames]);
    assert_eq!(got_float.len(), expected_b.len());
    for (got, exp) in got_float.iter().zip(&expected_b) {
        assert_eq!(*got, *exp as f64 / 2_147_483_648.0);
    }
    let _ = std::fs::remove_file(&wav_b_path);
}

#[test]
fn source_player_gapless_chain_accepts_queue_after_short_track_eof() {
    let a = ExactIntSource::new(48_000, 16, &[[100, -100], [200, -200], [300, -300]]);
    let b = ExactIntSource::new(48_000, 16, &[[400, -400], [500, -500]]);
    let mut exact = SourcePlayer::new(Box::new(a), 48_000, EqSettings::default(), 0.);
    exact.defer_output_gain();
    let mut out = vec![0i32; 20];
    assert_eq!(exact.fill_exact_i32_into(&mut out, 10), Some((3, true)));
    assert!(exact.take_output_boundaries().is_empty());
    exact.queue_next_source(Box::new(b), 0.0, true).unwrap();
    let mut out_b = vec![0i32; 20];
    assert_eq!(exact.fill_exact_i32_into(&mut out_b, 10), Some((2, true)));
    assert_eq!(&out_b[..4], &[400, -400, 500, -500]);
    assert_eq!(exact.take_output_boundaries(), vec![0]);

    let mut fl = SourcePlayer::new(
        Box::new(FakeRawSource::constant(48_000, 2. / 48_000., 0.25)),
        48_000,
        EqSettings::default(),
        0.,
    );
    let mut buf = vec![0.0f64; 20];
    assert_eq!(fl.fill_stereo(&mut buf, 1.0), (2, true));
    assert!(fl.take_output_boundaries().is_empty());
    fl.queue_next_source(
        Box::new(FakeRawSource::constant(48_000, 3. / 48_000., 0.5)),
        0.0,
        false,
    )
    .unwrap();
    let mut buf_b = vec![0.0f64; 20];
    let (written, finished) = fl.fill_stereo(&mut buf_b, 1.0);
    assert_eq!((written, finished), (3, true));
    for i in 0..3 {
        assert!((buf_b[i * 2] - 0.5).abs() < 1e-9);
    }
    assert_eq!(fl.take_output_boundaries(), vec![0]);
}

#[test]
fn source_player_decode_error_never_splices_queued_source() {
    let mut player = SourcePlayer::new(
        Box::new(FailingAfterSource {
            rate: 48_000,
            total: 2,
            pos: 0,
            failed: false,
        }),
        48_000,
        EqSettings::default(),
        0.,
    );
    player
        .queue_next_source(
            Box::new(FakeRawSource::constant(48_000, 4. / 48_000., 0.5)),
            0.0,
            false,
        )
        .unwrap();
    let mut out = vec![0.0f64; 40];
    let (written, finished) = player.fill_stereo(&mut out, 1.0);
    assert_eq!(written, 2);
    assert!(finished);
    assert!(player.take_output_boundaries().is_empty());
    assert_eq!(player.decode_error().as_deref(), Some("decoder failed"));
    for i in 0..2 {
        assert!((out[i * 2] - (0.1 + i as f64 * 0.01)).abs() < 1e-6);
    }
    assert!(player
        .queue_next_source(
            Box::new(FakeRawSource::constant(48_000, 1. / 48_000., 0.5)),
            0.0,
            false,
        )
        .is_err());
}

#[test]
fn source_player_cancel_keeps_committed_boundary() {
    let mut player = SourcePlayer::new(
        Box::new(FakeRawSource::constant(48_000, 100. / 48_000., 0.25)),
        48_000,
        EqSettings::default(),
        0.,
    );
    player
        .queue_next_source(
            Box::new(FakeRawSource::constant(48_000, 10. / 48_000., 0.5)),
            0.0,
            false,
        )
        .unwrap();
    // Fill exactly 100 A frames.  The producer has already read far enough to
    // splice B and commit the boundary, but the callback has not crossed it.
    let mut first = vec![0.0f64; 200];
    assert_eq!(player.fill_stereo(&mut first, 1.0), (100, false));
    assert!(player.take_output_boundaries().is_empty());
    player.clear_next_sources();
    let mut second = vec![0.0f64; 20];
    let (written, finished) = player.fill_stereo(&mut second, 1.0);
    assert_eq!((written, finished), (10, false));
    for i in 0..10 {
        assert!((second[i * 2] - 0.5).abs() < 1e-9);
    }
    assert_eq!(player.take_output_boundaries(), vec![0]);
    let mut third = vec![0.0f64; 20];
    assert_eq!(player.fill_stereo(&mut third, 1.0), (0, true));
}

#[test]
fn source_player_gapless_chain_100_short_tracks_and_repeat_one() {
    let mut player = SourcePlayer::new(
        Box::new(FakeRawSource::constant(48_000, 1.0 / 48_000.0, 0.0)),
        48_000,
        EqSettings::default(),
        0.,
    );
    for i in 1..100u64 {
        player
            .queue_next_source(
                Box::new(FakeRawSource::constant(
                    48_000,
                    1.0 / 48_000.0,
                    i as f64 * 0.01,
                )),
                0.0,
                false,
            )
            .unwrap();
    }
    let mut out = vec![0.0f64; 200 * 2];
    let (written, finished) = player.fill_stereo(&mut out, 1.0);
    assert_eq!(written, 100);
    assert!(finished);
    for i in 0..100 {
        assert!((out[i * 2] - i as f64 * 0.01).abs() < 1e-9, "track {i}");
    }
    assert_eq!(
        player.take_output_boundaries(),
        (1..100).collect::<Vec<_>>()
    );

    // Repeat-one is the same ID queued once more as a fresh decoder state.
    let mut repeat = SourcePlayer::new(
        Box::new(ExactIntSource::new(48_000, 16, &[[100, -100], [200, -200]])),
        48_000,
        EqSettings::default(),
        0.,
    );
    repeat.defer_output_gain();
    repeat
        .queue_next_source(
            Box::new(ExactIntSource::new(48_000, 16, &[[100, -100], [200, -200]])),
            0.0,
            true,
        )
        .unwrap();
    let mut exact = vec![0i32; 20];
    assert_eq!(repeat.fill_exact_i32_into(&mut exact, 10), Some((4, true)));
    assert_eq!(&exact[..8], &[100, -100, 200, -200, 100, -100, 200, -200]);
    assert_eq!(repeat.take_output_boundaries(), vec![2]);
}

#[test]
fn source_player_cancel_before_eof_drops_queued_next() {
    let mut player = SourcePlayer::new(
        Box::new(FakeRawSource::constant(48_000, 2.0 / 48_000.0, 0.25)),
        48_000,
        EqSettings::default(),
        0.,
    );
    player
        .queue_next_source(
            Box::new(FakeRawSource::constant(48_000, 4.0 / 48_000.0, 0.5)),
            0.0,
            false,
        )
        .unwrap();
    player.clear_next_sources();
    let mut out = vec![0.0f64; 40];
    let (written, finished) = player.fill_stereo(&mut out, 1.0);
    assert_eq!((written, finished), (2, true));
    assert!(player.take_output_boundaries().is_empty());
    for i in 0..2 {
        assert!((out[i * 2] - 0.25).abs() < 1e-9);
    }
    // A replacement source may still be queued after the cancel.
    player
        .queue_next_source(
            Box::new(FakeRawSource::constant(48_000, 3.0 / 48_000.0, 0.75)),
            0.0,
            false,
        )
        .unwrap();
    let mut next = vec![0.0f64; 20];
    assert_eq!(player.fill_stereo(&mut next, 1.0), (3, true));
    for i in 0..3 {
        assert!((next[i * 2] - 0.75).abs() < 1e-9);
    }
    assert_eq!(player.take_output_boundaries(), vec![0]);
}

#[test]
fn readahead_buffer_setting_clamps_to_50_500_mb() {
    let mut settings = AudioSettings::default();
    assert_eq!(settings.readahead_mb_clamped(), 100);
    assert_eq!(settings.readahead_bytes(), 100 * 1024 * 1024);
    settings.readahead_mb = 1;
    assert_eq!(settings.readahead_mb_clamped(), 50);
    assert_eq!(settings.readahead_bytes(), 50 * 1024 * 1024);
    settings.readahead_mb = 10_000;
    assert_eq!(settings.readahead_mb_clamped(), 500);
    assert_eq!(settings.readahead_bytes(), 500 * 1024 * 1024);
    settings.readahead_mb = 250;
    assert_eq!(settings.readahead_mb_clamped(), 250);
}
struct LinearSweepSource {
    sr: u32,
    frames: u64,
    f0: f64,
    f1: f64,
    amp: f64,
    pos: u64,
}

impl RawSource for LinearSweepSource {
    fn sample_rate(&self) -> u32 {
        self.sr
    }
    fn duration(&self) -> f64 {
        self.frames as f64 / self.sr as f64
    }
    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        let dur = self.frames as f64 / self.sr as f64;
        let mut n = 0;
        while n < wanted_frames && self.pos < self.frames {
            let t = self.pos as f64 / self.sr as f64;
            let phase =
                std::f64::consts::TAU * (self.f0 * t + 0.5 * (self.f1 - self.f0) * t * t / dur);
            let v = phase.sin() * self.amp;
            out.push(v);
            out.push(v);
            self.pos += 1;
            n += 1;
        }
    }
    fn seek(&mut self, secs: f64) {
        self.pos = ((secs.max(0.0) * self.sr as f64).floor() as u64).min(self.frames);
    }
}

struct ImpulseSource {
    sr: u32,
    frames: u64,
    at: u64,
    pos: u64,
}

impl RawSource for ImpulseSource {
    fn sample_rate(&self) -> u32 {
        self.sr
    }
    fn duration(&self) -> f64 {
        self.frames as f64 / self.sr as f64
    }
    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        let mut n = 0;
        while n < wanted_frames && self.pos < self.frames {
            let v = if self.pos == self.at { 1.0 } else { 0.0 };
            out.push(v);
            out.push(v);
            self.pos += 1;
            n += 1;
        }
    }
    fn seek(&mut self, secs: f64) {
        self.pos = ((secs.max(0.0) * self.sr as f64).floor() as u64).min(self.frames);
    }
}

fn measure_thdn_db(samples: &[f64], rate: u32, freq: f64) -> (f64, f64) {
    let len = samples.len();
    let f = freq / rate as f64;
    let (mut re, mut im) = (0.0f64, 0.0f64);
    let mut total_sq = 0.0f64;
    for (k, &y) in samples.iter().enumerate() {
        let (s, c) = (-std::f64::consts::TAU * f * k as f64).sin_cos();
        re += y * c;
        im += y * s;
        total_sq += y * y;
    }
    let amp = 2.0 * (re * re + im * im).sqrt() / len as f64;
    let fundamental_power = amp * amp / 2.0;
    let total_power = total_sq / len as f64;
    let residual = (total_power - fundamental_power).max(1e-30);
    (
        amp,
        10.0 * (residual / fundamental_power.max(1e-30)).log10(),
    )
}

#[test]
fn dsp_sine_sweep_silence_impulse_and_dsd_quality_metrics() {
    // 1 kHz sine through the 44.1 -> 48 kHz resampler: FFT-equivalent DFT
    // projection over an exact integer number of cycles (window 0.9 s after 0.1 s settle).
    let mut sine = SourcePlayer::new(
        Box::new(ToneSource {
            sr: 44_100,
            frames: 52_920,
            pos: 0,
            freq: 1000.0,
            amp: 0.5,
        }),
        48_000,
        EqSettings::default(),
        0.0,
    );
    let mut out = vec![0.0f64; 48_000 * 2];
    let (written, _) = sine.fill_stereo(&mut out, 1.0);
    assert!(written >= 48_000);
    let left: Vec<f64> = (4800..48_000).step_by(2).map(|i| out[i]).collect();
    let (sine_amp, sine_thdn_db) = measure_thdn_db(&left, 48_000, 1000.0);
    eprintln!("AUDIO_METRIC sine amp={sine_amp:.6} thdn_db={sine_thdn_db:.2}");
    assert!(
        (20.0 * (sine_amp / 0.5).log10()).abs() < 0.05,
        "sine gain error: amp {sine_amp}"
    );
    assert!(
        sine_thdn_db < -70.0,
        "sine THD+N too high: {sine_thdn_db} dB"
    );

    // Silence stays exact zero through the DSP/resampler path.
    let mut silence = SourcePlayer::new(
        Box::new(FakeRawSource::constant(44_100, 0.2, 0.0)),
        48_000,
        EqSettings::default(),
        0.0,
    );
    let mut silent = vec![1.0f64; 4096 * 2];
    let (sw, _) = silence.fill_stereo(&mut silent, 0.7);
    assert!(sw > 0);
    assert_eq!(
        silent[..sw * 2].iter().map(|v| v.abs()).fold(0.0, f64::max),
        0.0
    );

    // Impulse: located at ~100 * 48000/44100 and localized in time.
    let mut impulse = SourcePlayer::new(
        Box::new(ImpulseSource {
            sr: 44_100,
            frames: 44_100,
            at: 100,
            pos: 0,
        }),
        48_000,
        EqSettings::default(),
        0.0,
    );
    let mut ir = vec![0.0f64; 4096 * 2];
    let (iw, _) = impulse.fill_stereo(&mut ir, 1.0);
    assert!(iw > 2000);
    let peak_idx = (0..iw)
        .max_by(|a, b| ir[a * 2].abs().partial_cmp(&ir[b * 2].abs()).unwrap())
        .unwrap();
    let expected_peak = ((100.0f64 * 48_000.0 / 44_100.0).round()) as usize;
    assert!(
        peak_idx.abs_diff(expected_peak) <= 2,
        "impulse peak at {peak_idx}, expected ~{expected_peak}"
    );
    assert!(ir[peak_idx * 2].abs() > 0.5);
    let tail_peak = (peak_idx + 1500..iw)
        .map(|i| ir[i * 2].abs())
        .fold(0.0f64, f64::max);
    assert!(tail_peak < 1e-6, "impulse tail did not decay: {tail_peak}");

    // Linear sweep 20 Hz -> 20 kHz through 48 -> 44.1 kHz remains finite/bounded.
    let mut sweep = SourcePlayer::new(
        Box::new(LinearSweepSource {
            sr: 48_000,
            frames: 12_000,
            f0: 20.0,
            f1: 20_000.0,
            amp: 0.5,
            pos: 0,
        }),
        44_100,
        EqSettings::default(),
        0.0,
    );
    let mut sw_out = vec![0.0f64; 10_000 * 2];
    let (ww, _) = sweep.fill_stereo(&mut sw_out, 1.0);
    assert!(ww > 8000);
    assert!(sw_out[..ww * 2].iter().all(|v| v.is_finite()));
    let max_abs = sw_out[..ww * 2]
        .iter()
        .map(|v| v.abs())
        .fold(0.0f64, f64::max);
    let rms = (sw_out[..ww * 2].iter().map(|v| v * v).sum::<f64>() / (ww * 2) as f64).sqrt();
    assert!(
        max_abs <= 0.75 && rms > 0.1,
        "sweep max {max_abs}, rms {rms}"
    );

    // DSD -> PCM FIR: first-order sigma-delta 1 kHz tone, X16, 0.04 s window
    // after settling (40 exact cycles), measure THD+N and DC noise floor.
    let decimator = DsdDecimator::for_ratio(DsdPcmRatio::X16);
    let mut state = decimator.new_state();
    let dsd_rate = 2_822_400usize;
    let out_rate = dsd_rate / 16;
    let skip_frames = 2000usize;
    let measure_frames = 7056usize; // 0.04 s at 176400 Hz = 40 cycles at 1 kHz
    let total_out = skip_frames + measure_frames;
    let total_bits = total_out * 16;
    let mut bytes = Vec::with_capacity(total_bits / 8);
    let mut acc = 0.0f64;
    let amp = 0.5f64;
    let mut current = 0u8;
    for bit_idx in 0..total_bits {
        let t = bit_idx as f64 / dsd_rate as f64;
        let x = (std::f64::consts::TAU * 1000.0 * t).sin() * amp;
        let bit = acc >= 0.0;
        let y = if bit { 1.0 } else { -1.0 };
        acc += x - y;
        current = (current << 1) | u8::from(bit);
        if bit_idx % 8 == 7 {
            bytes.push(current);
            current = 0;
        }
    }
    let mut dsd_pcm = Vec::with_capacity(total_out);
    for pair in bytes.chunks_exact(2) {
        decimator.push_byte_only(&mut state, pair[0]);
        dsd_pcm.push(decimator.push_byte(&mut state, pair[1]));
    }
    assert_eq!(dsd_pcm.len(), total_out);
    let window = &dsd_pcm[skip_frames..skip_frames + measure_frames];
    let (dsd_amp, dsd_thdn_db) = measure_thdn_db(window, out_rate as u32, 1000.0);
    let dsd_dc: f64 = window.iter().sum::<f64>() / window.len() as f64;
    eprintln!("AUDIO_METRIC dsd_pcm amp={dsd_amp:.6} thdn_db={dsd_thdn_db:.2} dc={dsd_dc:.6}");
    assert!(
        dsd_amp > 0.3 && dsd_amp < 0.7,
        "DSD tone amplitude {dsd_amp}"
    );
    assert!(
        dsd_thdn_db < -20.0,
        "DSD->PCM THD+N too high: {dsd_thdn_db} dB"
    );
    assert!(dsd_dc.abs() < 0.01, "DSD->PCM DC offset {dsd_dc}");
}

#[test]
fn pcm_rate_selection_and_automatic_downsampling() {
    use crate::audio::{
        device::select_pcm_config,
        types::OutputBitDepth::{Auto, Bits16},
    };
    use cpal::{
        SampleFormat::{I16, I32},
        SupportedBufferSize, SupportedStreamConfigRange as Range,
    };
    let stereo = |min, max, format| Range::new(2, min, max, SupportedBufferSize::Unknown, format);
    let choices = [
        stereo(44100, 44100, I16),
        stereo(48000, 48000, I32),
        stereo(96000, 96000, I32),
    ];
    let choose = |ranges, rate, depth| {
        select_pcm_config(ranges, rate, depth)
            .unwrap()
            .0
            .sample_rate
    };
    let output = choose(choices, 192000, Auto);
    assert_eq!(output, 96000);
    let mut reversed = choices;
    reversed.reverse();
    assert_eq!(choose(reversed, 192000, Auto), output);
    assert_eq!(choose(choices, 44100, Auto), 44100);
    assert_eq!(choose(choices, 88200, Auto), 48000);
    assert_eq!(choose(choices, 32000, Auto), 44100);
    assert_eq!(choose(choices, 192000, Bits16), 44100);
    assert_eq!(
        select_pcm_config([stereo(44100, 192000, I32)], 352800, Auto)
            .unwrap()
            .0
            .sample_rate,
        192000
    );

    let player = SourcePlayer::new(
        Box::new(OffsetRampSource::new(192000, 0, 19200)),
        output,
        EqSettings::default(),
        0.,
    );
    let (samples, _) = drain_float_chain(player, 137);
    assert!((samples.len() / 2).abs_diff(9600) <= 1);
    assert!(samples.iter().all(|x| x.is_finite()));
    assert!(samples.iter().any(|x| x.abs() > 0.00001));
}
