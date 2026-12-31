use super::*;

// --- Fake raw source --------------------------------------------------

pub(super) struct FakeRawSource {
    sample_rate: u32,
    frames: u64,
    pos: u64,
    ramp: bool,
    value: f64,
}

impl FakeRawSource {
    pub(super) fn constant(sample_rate: u32, secs: f64, value: f64) -> Self {
        Self {
            sample_rate,
            frames: (secs * sample_rate as f64).round() as u64,
            pos: 0,
            ramp: false,
            value,
        }
    }

    pub(super) fn ramp(sample_rate: u32, frames: u64, scale: f64) -> Self {
        Self {
            sample_rate,
            frames,
            pos: 0,
            ramp: true,
            value: scale,
        }
    }
}

impl RawSource for FakeRawSource {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn duration(&self) -> f64 {
        self.frames as f64 / self.sample_rate as f64
    }

    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        let mut n = 0usize;
        while n < wanted_frames && self.pos < self.frames {
            let v = if self.ramp {
                self.pos as f64 * self.value
            } else {
                self.value
            };
            out.push(v);
            out.push(-v);
            self.pos += 1;
            n += 1;
        }
    }

    fn seek(&mut self, secs: f64) {
        let target = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
        let frame = (target * self.sample_rate as f64).floor() as u64;
        self.pos = frame.min(self.frames);
    }
}

pub(super) fn collect_frames(
    player: &mut SourcePlayer,
    max_frames: usize,
    volume: f32,
) -> (Vec<[f64; 2]>, bool) {
    let mut frames: Vec<[f64; 2]> = Vec::new();
    let mut finished = false;
    let chunk = 1024usize;
    let mut scratch = vec![0.0f64; chunk * 2];
    while frames.len() < max_frames && !finished {
        let want = chunk.min(max_frames - frames.len());
        let (w, fin) = player.fill_stereo(&mut scratch[..want * 2], volume);
        for i in 0..w {
            frames.push([scratch[i * 2], scratch[i * 2 + 1]]);
        }
        finished = fin;
        if w == 0 {
            break;
        }
    }
    (frames, finished)
}

// --- SourcePlayer -----------------------------------------------------

#[test]
fn source_player_constant_resample_volume_and_eof() {
    let raw = FakeRawSource::constant(48000, 0.5, 0.5);
    let mut player = SourcePlayer::new(Box::new(raw), 96000, EqSettings::default(), 0.0);
    assert_eq!(player.position(), 0.0);
    assert!(!player.finished);

    // First callback: 2048 frames at 96 kHz from 48 kHz, volume 0.5 -> 0.25.
    let mut scratch = vec![0.0f64; 2048 * 2];
    let (w, fin) = player.fill_stereo(&mut scratch, 0.5);
    assert_eq!(w, 2048);
    assert!(!fin);
    for i in 0..w {
        assert!((scratch[i * 2] - 0.25).abs() < 1e-4);
        assert!((scratch[i * 2 + 1] + 0.25).abs() < 1e-4);
    }
    let expected_pos = 2048.0 * 0.5 / 48000.0;
    assert!((player.position() - expected_pos).abs() < 1e-9);

    // Full playback from the start: 0.5 s at 48 kHz -> 48000 output frames at 96 kHz
    // (the final source frame is part of the signal; one output frame per 0.5 source frames).
    let mut p2 = SourcePlayer::new(
        Box::new(FakeRawSource::constant(48000, 0.5, 0.5)),
        96000,
        EqSettings::default(),
        0.0,
    );
    let (all, finished) = collect_frames(&mut p2, 1_000_000, 1.0);
    assert!(finished);
    assert_eq!(all.len(), 48_000);
    assert!(all
        .iter()
        .all(|f| (f[0] - 0.5).abs() < 1e-4 && (f[1] + 0.5).abs() < 1e-4));
    assert!(p2.finished);
    assert!(p2.position() >= 0.49 && p2.position() <= 0.5);

    // Further reads after EOF write only silence and stay finished.
    let mut tail = vec![1.0f64; 128];
    let (w2, fin2) = p2.fill_stereo(&mut tail, 1.0);
    assert_eq!(w2, 0);
    assert!(fin2);
    assert!(tail.iter().all(|s| *s == 0.0));

    // Seeking clears finished and positions playback.
    p2.seek(0.25);
    assert!(!p2.finished);
    assert!((p2.position() - 0.25).abs() < 1e-6);
    let (rest, fin3) = collect_frames(&mut p2, 1_000_000, 1.0);
    assert!(fin3);
    assert_eq!(rest.len(), 24_000);
    assert!(rest.iter().all(|f| (f[0] - 0.5).abs() < 1e-4));

    // Seeking past the duration clamps to the end and ends immediately.
    p2.seek(100.0);
    assert!((p2.position() - 0.5).abs() < 1e-6);
    let mut after_end = vec![1.0f64; 64];
    let (w3, fin4) = p2.fill_stereo(&mut after_end, 1.0);
    assert_eq!(w3, 0);
    assert!(fin4);
    assert!(after_end.iter().all(|s| *s == 0.0));
}

#[test]
fn source_player_linear_interpolation() {
    let scale = 1e-5f64;
    let raw = FakeRawSource::ramp(48000, 48000, scale);
    let mut player = SourcePlayer::new(Box::new(raw), 96000, EqSettings::default(), 0.0);
    let mut scratch = vec![0.0f64; 64 * 2];
    let (w, _) = player.fill_stereo(&mut scratch, 1.0);
    assert_eq!(w, 64);
    for k in 0..w {
        let pos = k as f64 * 0.5;
        let expected = pos * scale;
        assert!(
            (scratch[k * 2] - expected).abs() < 1e-6,
            "frame {k}: got {}, expected {expected}",
            scratch[k * 2]
        );
        assert!((scratch[k * 2 + 1] + expected).abs() < 1e-6);
    }

    // Starting mid-stream (start_secs = 0.001 -> source frame 48 -> position 0.001).
    let raw2 = FakeRawSource::ramp(48000, 48000, scale);
    let mut p2 = SourcePlayer::new(Box::new(raw2), 96000, EqSettings::default(), 0.001);
    assert!((p2.position() - 0.001).abs() < 1e-9);
    let mut s2 = vec![0.0f64; 8 * 2];
    let (w2, _) = p2.fill_stereo(&mut s2, 1.0);
    assert_eq!(w2, 8);
    let expected = 48.0 * scale;
    assert!((s2[0] - expected).abs() < 1e-6);
}

#[test]
fn source_player_bit_exact_bypass_preserves_samples() {
    let raw = FakeRawSource::constant(96_000, 1.0, 0.5);
    let mut player = SourcePlayer::new(Box::new(raw), 96_000, EqSettings::default(), 0.0);
    let mut scratch = vec![0.0f64; 64 * 2];
    let (w, _) = player.fill_stereo(&mut scratch, 1.0);
    assert_eq!(w, 64);
    for i in 0..w {
        assert_eq!(scratch[i * 2], 0.5);
        assert_eq!(scratch[i * 2 + 1], -0.5);
    }
}

#[test]
fn source_player_eq_changes_audio_and_bypass_matches_input() {
    let sr = 48000u32;
    let frames = sr as usize; // 1 second
    let freq = 62.0f32;

    // Custom sine source for EQ verification.
    struct SineSource {
        sr: u32,
        frames: u64,
        pos: u64,
        freq: f32,
    }
    impl RawSource for SineSource {
        fn sample_rate(&self) -> u32 {
            self.sr
        }
        fn duration(&self) -> f64 {
            self.frames as f64 / self.sr as f64
        }
        fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
            let mut n = 0;
            while n < wanted_frames && self.pos < self.frames {
                let v = (std::f64::consts::TAU * self.freq as f64 * self.pos as f64
                    / self.sr as f64)
                    .sin()
                    * 0.25;
                out.push(v);
                out.push(v);
                self.pos += 1;
                n += 1;
            }
        }
        fn seek(&mut self, secs: f64) {
            let f = (secs.max(0.0) * self.sr as f64).floor() as u64;
            self.pos = f.min(self.frames);
        }
    }

    let mut bypass = SourcePlayer::new(
        Box::new(SineSource {
            sr,
            frames: frames as u64,
            pos: 0,
            freq,
        }),
        sr,
        EqSettings::default(),
        0.0,
    );
    let mut boosted_eq = EqSettings {
        enabled: true,
        gains_db: EqSettings::preset(4),
    };
    boosted_eq.gains_db[6] = 12.0; // 400 Hz band: make the effect clearly measurable
    let mut boosted = SourcePlayer::new(
        Box::new(SineSource {
            sr,
            frames: frames as u64,
            pos: 0,
            freq,
        }),
        sr,
        boosted_eq,
        0.0,
    );

    let (a, _) = collect_frames(&mut bypass, frames, 1.0);
    let (b, _) = collect_frames(&mut boosted, frames, 1.0);
    // The last decoded frame belongs to the track.
    assert_eq!(a.len(), frames);
    assert_eq!(b.len(), frames);

    // Bypassed EQ must match the raw sine exactly.
    for (i, f) in a.iter().enumerate() {
        let raw = (std::f64::consts::TAU * freq as f64 * i as f64 / sr as f64).sin() * 0.25;
        assert!((f[0] - raw).abs() < 1e-5);
        assert!((f[1] - raw).abs() < 1e-5);
    }

    let skip = frames / 2;
    let energy = |v: &[[f64; 2]]| -> f64 { v[skip..].iter().map(|f| f[0] * f[0]).sum::<f64>() };
    let e_bypass = energy(&a);
    let e_boost = energy(&b);
    assert!(
        e_boost > e_bypass * 2.0,
        "EQ must alter audio: bypass={e_bypass}, boosted={e_boost}"
    );
    assert!(b.iter().all(|f| f[0].is_finite() && f[0].abs() <= 1.0));

    // Dynamic set_eq on the live player: enable, then disable again.
    bypass.set_eq(
        EqSettings {
            enabled: true,
            gains_db: EqSettings::preset(4),
        },
        sr,
    );
    bypass.seek(0.0);
    let (c, _) = collect_frames(&mut bypass, 4800, 1.0);
    let differs = c.iter().enumerate().any(|(i, f)| {
        (f[0] - (std::f64::consts::TAU * freq as f64 * i as f64 / sr as f64).sin() * 0.25).abs()
            > 1e-4
    });
    assert!(differs, "set_eq should activate EQ in live player");
    bypass.set_eq(EqSettings::default(), sr);
    bypass.seek(0.0);
    let (d, _) = collect_frames(&mut bypass, 4800, 1.0);
    for (i, f) in d.iter().enumerate() {
        let raw = (std::f64::consts::TAU * freq as f64 * i as f64 / sr as f64).sin() * 0.25;
        assert!((f[0] - raw).abs() < 1e-5, "EQ bypass after disable");
    }
}

// --- Synth raw source -------------------------------------------------

#[test]
fn synth_is_bounded_non_silent_deterministic_and_respects_duration() {
    let sr = 48000u32;
    let mut synth = SynthRawSource::with_params("AURA Test", 42, 1, sr, 4.0);
    assert_eq!(synth.sample_rate(), sr);
    assert!((synth.duration() - 4.0).abs() < 1e-9);

    // Request 10 s from a 4 s source: only 4 s are produced.
    let mut out = Vec::new();
    synth.read(&mut out, sr as usize * 10);
    let produced_frames = out.len() / 2;
    assert_eq!(produced_frames, 4 * sr as usize);
    assert!(out.iter().all(|s| s.is_finite() && s.abs() < 0.9));

    let peak = out.iter().fold(0.0f64, |m, s| m.max(s.abs()));
    assert!(peak > 0.05, "synth should not be silent, peak={peak}");
    assert!(peak < 0.6, "synth peak should stay moderate, peak={peak}");

    // Non-silent RMS well after fade-in and before fade-out.
    let start = (1.5 * sr as f64) as usize * 2;
    let end = (3.0 * sr as f64) as usize * 2;
    let rms = (out[start..end].iter().map(|s| s * s).sum::<f64>() / (end - start) as f64).sqrt();
    assert!(rms > 0.02, "synth RMS too low: {rms}");

    // Fade-in starts from silence.
    assert!(out[0].abs() < 1e-4);
    // Fade-out ends near silence.
    let last = out.len() - 1;
    assert!(out[last].abs() < 0.01);

    // EOF: more data is not produced.
    let mut more = Vec::new();
    synth.read(&mut more, 4096);
    assert!(more.is_empty());

    // Deterministic for identical seed parameters.
    let mut a = SynthRawSource::with_params("AURA Test", 42, 1, sr, 2.0);
    let mut b = SynthRawSource::with_params("AURA Test", 42, 1, sr, 2.0);
    let mut oa = Vec::new();
    let mut ob = Vec::new();
    a.read(&mut oa, 4800);
    b.read(&mut ob, 4800);
    assert_eq!(oa, ob);
    assert!(oa.iter().any(|s| s.abs() > 0.01));

    // Different seed produces different audio.
    let mut c = SynthRawSource::with_params("Other Track", 77, 2, sr, 2.0);
    let mut oc = Vec::new();
    c.read(&mut oc, 4800);
    assert_ne!(oa, oc);

    // Seek repositions the frame counter and remaining length.
    synth.seek(2.0);
    assert_eq!(synth.frame, 2 * sr as u64);
    let mut after = Vec::new();
    synth.read(&mut after, sr as usize * 10);
    assert_eq!(after.len() / 2, 2 * sr as usize);
    assert!(after.iter().any(|s| s.abs() > 0.01));
    let after_peak = after.iter().fold(0.0f64, |m, s| m.max(s.abs()));
    assert!(after_peak > 0.05 && after_peak < 0.6);

    // Seek past the end clamps and yields nothing.
    synth.seek(100.0);
    assert_eq!(synth.frame, 4 * sr as u64);
    let mut none = Vec::new();
    synth.read(&mut none, 1024);
    assert!(none.is_empty());

    // Fallback sample rate/duration when the track has none.
    let dflt = SynthRawSource::with_params("Fallback", 1, 1, 0, 0.0);
    assert_eq!(dflt.sample_rate(), 96000);
    assert!((dflt.duration() - 180.0).abs() < 1e-9);

    // Synth can be played through SourcePlayer without panicking.
    let mut player = SourcePlayer::new(
        Box::new(SynthRawSource::with_params("Player Test", 5, 9, 96000, 3.0)),
        96000,
        EqSettings {
            enabled: true,
            gains_db: EqSettings::preset(1),
        },
        0.0,
    );
    let (frames, finished) = collect_frames(&mut player, 300_000, 0.8);
    assert!(finished);
    assert!(frames.len() > 200_000);
    assert!(frames
        .iter()
        .all(|f| f[0].is_finite() && f[1].is_finite() && f[0].abs() <= 1.0 && f[1].abs() <= 1.0));
    assert!(frames
        .iter()
        .any(|f| f[0].abs() > 0.01 || f[1].abs() > 0.01));
}
