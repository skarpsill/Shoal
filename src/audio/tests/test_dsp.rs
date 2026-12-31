use super::test_pipeline::FakeRawSource;
use super::*;

// --- EQ processor -----------------------------------------------------

#[test]
fn eq_processor_attenuates_and_boosts_bands() {
    let sr = 48000u32;
    let freq = 62.0f32;
    let n = sr as usize;

    let mut flat = EqProcessor::new(sr);
    flat.update(EqSettings::default(), sr);
    let mut bass = EqProcessor::new(sr);
    bass.update(
        EqSettings {
            enabled: true,
            gains_db: EqSettings::preset(4),
        },
        sr,
    );

    let mut e_flat = 0.0f32;
    let mut e_bass = 0.0f32;
    for i in 0..n {
        let x = (TAU * freq * i as f32 / sr as f32).sin() * 0.25;
        let (fl, fr) = flat.process_stereo(x, x);
        assert_eq!(fl, x);
        assert_eq!(fr, x);
        let (bl, br) = bass.process_stereo(x, x);
        assert_eq!(bl, br);
        assert!(bl.is_finite());
        if i >= n / 2 {
            e_flat += x * x;
            e_bass += bl * bl;
        }
    }
    assert!(
        e_bass > e_flat * 1.5,
        "bass preset should boost 62 Hz: flat={e_flat}, bass={e_bass}"
    );

    // reset clears filter state (fresh impulse response).
    let mut p1 = EqProcessor::new(sr);
    let mut p2 = EqProcessor::new(sr);
    let eq = EqSettings {
        enabled: true,
        gains_db: EqSettings::preset(2),
    };
    p1.update(eq, sr);
    p2.update(eq, sr);
    for _ in 0..64 {
        p1.process_stereo(0.5, -0.5);
    }
    p1.reset();
    let a = p1.process_stereo(0.3, -0.2);
    let b = p2.process_stereo(0.3, -0.2);
    assert_eq!(a, b);

    // Extreme gains and very low sample rates stay finite.
    let mut extreme = EqProcessor::new(16000);
    extreme.update(
        EqSettings {
            enabled: true,
            gains_db: [12.0; 15],
        },
        16000,
    );
    for _ in 0..256 {
        let (l, r) = extreme.process_stereo(0.9, -0.9);
        assert!(l.is_finite() && r.is_finite());
    }
}

// --- DSP chain, PEQ superposition, R128, crossfeed ---------------------

pub(super) struct ToneSource {
    pub(super) sr: u32,
    pub(super) frames: u64,
    pub(super) pos: u64,
    pub(super) freq: f32,
    pub(super) amp: f32,
}

impl RawSource for ToneSource {
    fn sample_rate(&self) -> u32 {
        self.sr
    }
    fn duration(&self) -> f64 {
        self.frames as f64 / self.sr as f64
    }
    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        let mut n = 0;
        while n < wanted_frames && self.pos < self.frames {
            let v = (std::f64::consts::TAU * self.freq as f64 * self.pos as f64 / self.sr as f64)
                .sin()
                * self.amp as f64;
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

fn sine_rms_after_eq(settings: &AudioSettings, freq: f32, sr: u32) -> f32 {
    let mut eq = EqProcessor::new(sr);
    eq.update_settings(settings, sr);
    let n = sr as usize;
    let mut sum = 0.0f64;
    for i in 0..n {
        let x = (TAU * freq * i as f32 / sr as f32).sin() * 0.2;
        let (l, r) = eq.process_stereo_f64(x as f64, x as f64);
        assert!(l.is_finite() && r.is_finite());
        if i >= n / 2 {
            sum += l * l;
        }
    }
    ((sum / (n / 2) as f64).sqrt()) as f32
}

#[test]
fn eq_graphic_and_peq_superpose() {
    let sr = 48_000u32;
    let freq = 1000.0f32;
    let flat = sine_rms_after_eq(&AudioSettings::default(), freq, sr);

    let mut graphic = AudioSettings::default();
    graphic.eq.enabled = true;
    graphic.eq.gains_db[8] = 6.0; // 1 kHz graphic band
    let g_rms = sine_rms_after_eq(&graphic, freq, sr);
    assert!(
        g_rms > flat * 1.6,
        "graphic +6 dB must boost 1 kHz: {flat} -> {g_rms}"
    );

    let mut peq = AudioSettings::default();
    peq.peq.enabled = true;
    peq.peq.bands = vec![PeqBand {
        enabled: true,
        kind: PeqFilterKind::Peaking,
        freq_hz: 1000.0,
        gain_db: 3.0,
        q: 1.4,
        ..Default::default()
    }];
    let p_rms = sine_rms_after_eq(&peq, freq, sr);
    assert!(
        p_rms > flat * 1.25 && p_rms < g_rms,
        "PEQ +3 dB: {flat} -> {p_rms}"
    );

    // Both enabled: curves superpose (add in dB).
    let mut both = graphic.clone();
    both.peq = peq.peq.clone();
    let b_rms = sine_rms_after_eq(&both, freq, sr);
    let combined_expected = g_rms * (p_rms / flat);
    assert!(
        (b_rms / combined_expected - 1.0).abs() < 0.08,
        "superposition expected ~{combined_expected}, got {b_rms}"
    );

    // Disabling one engine excludes its curve.
    both.peq.enabled = false;
    let graphic_only = sine_rms_after_eq(&both, freq, sr);
    assert!((graphic_only - g_rms).abs() < 1e-4);
    let mut peq_only = graphic.clone();
    peq_only.eq.enabled = false;
    peq_only.peq = peq.peq.clone();
    let peq_only_rms = sine_rms_after_eq(&peq_only, freq, sr);
    assert!((peq_only_rms - p_rms).abs() < 1e-4);
}

#[test]
fn peq_filters_and_auto_headroom_work() {
    let sr = 48_000u32;
    let flat = sine_rms_after_eq(&AudioSettings::default(), 1000.0, sr);

    // Low shelf +6 dB lifts 60 Hz, leaves 8 kHz mostly alone.
    let mut shelf = AudioSettings::default();
    shelf.peq.enabled = true;
    shelf.peq.bands = vec![PeqBand {
        enabled: true,
        kind: PeqFilterKind::LowShelf,
        freq_hz: 200.0,
        gain_db: 6.0,
        q: 0.7,
        ..Default::default()
    }];
    let low = sine_rms_after_eq(&shelf, 60.0, sr);
    let flat_low = sine_rms_after_eq(&AudioSettings::default(), 60.0, sr);
    assert!(low > flat_low * 1.6, "low shelf boost: {flat_low} -> {low}");
    let hi = sine_rms_after_eq(&shelf, 8000.0, sr);
    let flat_hi = sine_rms_after_eq(&AudioSettings::default(), 8000.0, sr);
    assert!(
        (hi / flat_hi - 1.0).abs() < 0.08,
        "shelf must leave highs: {hi}/{flat_hi}"
    );

    // 24 dB/oct LPF attenuates 10 kHz.
    let mut lpf = AudioSettings::default();
    lpf.peq.enabled = true;
    lpf.peq.bands = vec![PeqBand {
        enabled: true,
        kind: PeqFilterKind::LowPass,
        freq_hz: 500.0,
        slope_db_oct: 24,
        ..Default::default()
    }];
    let lpf_hi = sine_rms_after_eq(&lpf, 10_000.0, sr);
    let flat_10k = sine_rms_after_eq(&AudioSettings::default(), 10_000.0, sr);
    assert!(
        lpf_hi < flat_10k * 0.05,
        "LPF 24 dB/oct must attenuate 10 kHz"
    );

    // Auto headroom for +12 dB graphic band should pull gain back ~-12 dB.
    let mut boosted = AudioSettings::default();
    boosted.eq.enabled = true;
    boosted.eq.gains_db[8] = 12.0;
    boosted.auto_headroom = true;
    let mut proc = EqProcessor::new(sr);
    proc.update_settings(&boosted, sr);
    assert!(
        (proc.preamp_db() + 12.0).abs() < 0.5,
        "auto preamp = {}",
        proc.preamp_db()
    );
    let rms_auto = sine_rms_after_eq(&boosted, 1000.0, sr);
    assert!(
        rms_auto <= flat * 1.10,
        "auto headroom should prevent boost: {rms_auto} vs {flat}"
    );
    let _ = flat;
}

#[test]
fn dsp_chain_channel_crossfeed_loudness_and_clip_protection() {
    let sr = 48_000u32;
    let mut chain = super::super::dsp::chain::DspChain::new(sr);

    // Mono + polarity.
    let mut audio = AudioSettings::default();
    audio.channel.mono = true;
    chain.update(&audio, sr);
    let (l, r) = chain.process(1.0, -1.0, 1.0, 0.0);
    assert!(l.abs() < 1e-9 && r.abs() < 1e-9, "mono sum: {l}, {r}");
    audio.channel.mono = false;
    audio.channel.invert_left = true;
    chain.update(&audio, sr);
    let (l, r) = chain.process(0.25, 0.5, 1.0, 0.0);
    assert!((l + 0.25).abs() < 1e-9 && (r - 0.5).abs() < 1e-9);

    // Crossfeed spreads a left-only signal into the right channel.
    let mut audio = AudioSettings::default();
    audio.crossfeed.enabled = true;
    audio.crossfeed.preset = crate::audio::CrossfeedPreset::Pronounced;
    chain.update(&audio, sr);
    chain.reset();
    let mut max_right = 0.0f64;
    for i in 0..2000 {
        let x = if i < 100 { 1.0 } else { 0.0 };
        let (_l, r) = chain.process(x, 0.0, 1.0, 0.0);
        max_right = max_right.max(r.abs());
    }
    assert!(
        max_right > 1e-4,
        "crossfeed should bleed left into right, got {max_right}"
    );

    // Loudness compensation changes low-frequency response at low volume.
    let mut flat_chain = super::super::dsp::chain::DspChain::new(sr);
    flat_chain.update(&AudioSettings::default(), sr);
    let mut audio = AudioSettings::default();
    audio.volume.loudness = true;
    chain.update(&audio, sr);
    chain.reset();
    let mut e_flat_low = 0.0f64;
    let mut e_loud_low = 0.0f64;
    for i in 0..24000 {
        let x = (TAU * 80.0 * i as f32 / sr as f32).sin() * 0.05;
        let (l1, _) = flat_chain.process(x as f64, x as f64, 0.1, -20.0);
        let (l2, _) = chain.process(x as f64, x as f64, 0.1, -20.0);
        if i > 8000 {
            e_flat_low += l1 * l1;
            e_loud_low += l2 * l2;
        }
    }
    assert!(
        e_loud_low > e_flat_low * 1.15,
        "loudness should lift bass at -20 dB: {e_flat_low} -> {e_loud_low}"
    );

    // Clip protection + peak/clip stats.
    let mut audio = AudioSettings::default();
    audio.volume.clip_protection = true;
    chain.update(&audio, sr);
    chain.reset();
    chain.reset_block_stats();
    let (l, r) = chain.process(2.0, -2.0, 1.0, 0.0);
    assert!(l.abs() <= 1.0 && r.abs() <= 1.0);
    assert!(chain.clip_latched());
    let (pl, pr, clip) = chain.block_peak();
    assert!(pl > 1.9 && pr > 1.9 && clip);
}

#[test]
fn r128_analysis_and_leveling_gain() {
    let sr = 48_000u32;
    let make = |amp: f32| {
        let mut src = ToneSource {
            sr,
            frames: sr as u64 * 4,
            pos: 0,
            freq: 1000.0,
            amp,
        };
        super::super::loudness::analyze_raw(&mut src).expect("analyze")
    };
    let quiet = make(0.2);
    let loud = make(0.4);
    assert!((quiet.peak - 0.2).abs() < 0.01);
    assert!((loud.peak - 0.4).abs() < 0.01);
    assert!(
        quiet.lufs > -35.0 && quiet.lufs < -5.0,
        "lufs {}",
        quiet.lufs
    );
    assert!(
        (loud.lufs - quiet.lufs - 6.02).abs() < 0.7,
        "+6 dB sine must raise LUFS by ~6: {} -> {}",
        quiet.lufs,
        loud.lufs
    );

    let mut lib = crate::model::Library::new_demo();
    lib.tracks[0].loudness_lufs = Some(-18.0);
    lib.tracks[0].peak_level = Some(0.5);
    let track = lib.tracks[0].clone();
    let gain = leveling_gain_db(&lib, &track, LevelingMode::Track, -23.0, true);
    assert!((gain + 5.0).abs() < 0.01, "gain {gain}");
    // A very hot track is limited by the peak guard.
    let mut hot = track.clone();
    hot.loudness_lufs = Some(-30.0);
    hot.peak_level = Some(0.95);
    let gain = leveling_gain_db(&lib, &hot, LevelingMode::Track, -23.0, true);
    let limit = -0.1 - 20.0 * 0.95f32.log10() as f64 + 0.01;
    assert!(gain <= limit, "peak guard gain {gain}, limit {limit}");
    let gain_off = leveling_gain_db(&lib, &track, LevelingMode::Off, -23.0, true);
    assert_eq!(gain_off, 0.0);
}

#[test]
fn source_player_peak_meter_and_clip_protection() {
    let sr = 48_000u32;
    let raw = FakeRawSource::constant(sr, 1.0, 0.9);
    let mut player = SourcePlayer::new(Box::new(raw), sr, EqSettings::default(), 0.0);
    let mut out = vec![0.0f64; 256 * 2];
    let (w, _) = player.fill_stereo(&mut out, 1.0);
    assert_eq!(w, 256);
    let (pl, pr, clip) = player.peak_levels();
    assert!(pl > 0.85 && pr > 0.85 && !clip);

    // A hotter signal trips the meter/clip detector and the limiter keeps output bounded.
    let raw = FakeRawSource::constant(sr, 1.0, 2.0);
    let mut settings = AudioSettings::default();
    settings.volume.level_db = 0.0;
    settings.volume.muted = false;
    settings.volume.clip_protection = true;
    let mut player = SourcePlayer::with_audio(Box::new(raw), sr, &settings, 0.0);
    let (w, _) = player.fill_stereo(&mut out, 1.0);
    assert_eq!(w, 256);
    assert!(out.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
    assert!(player.peak_levels().2, "clip flag should latch");
    player.clear_clip();
    let _ = player.fill_stereo(&mut out, 1.0);
}

#[test]
fn audio_settings_volume_and_dop_policy_helpers() {
    let mut audio = AudioSettings::default();
    audio.volume.level_db = 0.0;
    assert!(!audio.volume_active());
    assert!((audio.volume_linear() - 1.0).abs() < 1e-6);
    audio.volume.level_db = -20.0;
    assert!(audio.volume_active());
    assert!((audio.volume_linear() - 0.1).abs() < 1e-5);
    audio.volume.muted = true;
    assert_eq!(audio.volume_linear(), 0.0);
    audio.volume.muted = false;
    audio.volume.mode = crate::audio::VolumeMode::Disabled;
    assert_eq!(audio.volume_linear(), 1.0);
    // Volume Protection limits a sudden jump to 12 dB.
    let v = VolumeSettings {
        protection: true,
        ..Default::default()
    };
    assert!((v.protected_target(-40.0, 0.0) + 28.0).abs() < 1e-6);
    let v2 = VolumeSettings {
        protection: false,
        ..Default::default()
    };
    assert_eq!(v2.protected_target(-40.0, 0.0), 0.0);
    let mut s = AudioSettings::default();
    s.eq.enabled = true;
    s.eq.gains_db[0] = 3.0;
    assert!(s.dsp_active());
    assert!(s.eq_any_active());
}

// --- Hi-Res DSP pipeline: exact bypass, resampler, EQ f64, ramp/dither,
//     channel layout / BS.775 downmix ------------------------------------

pub(super) struct ExactIntSource {
    rate: u32,
    samples: Vec<[i32; 2]>,
    pos: usize,
    bits: u8,
}

impl ExactIntSource {
    pub(super) fn new(rate: u32, bits: u8, samples: &[[i32; 2]]) -> Self {
        Self {
            rate: rate.max(1),
            samples: samples.to_vec(),
            pos: 0,
            bits,
        }
    }
}

impl RawSource for ExactIntSource {
    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn duration(&self) -> f64 {
        self.samples.len() as f64 / self.rate as f64
    }

    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        let mut produced = 0usize;
        while produced < wanted_frames && self.pos < self.samples.len() {
            let [l, r] = self.samples[self.pos];
            out.push(l as f64 / 2_147_483_648.0);
            out.push(r as f64 / 2_147_483_648.0);
            self.pos += 1;
            produced += 1;
        }
    }

    fn read_exact_i32(&mut self, out: &mut Vec<i32>, wanted_frames: usize) -> bool {
        let mut produced = 0usize;
        while produced < wanted_frames && self.pos < self.samples.len() {
            let [l, r] = self.samples[self.pos];
            out.push(l);
            out.push(r);
            self.pos += 1;
            produced += 1;
        }
        true
    }

    fn exact_bits(&self) -> Option<u8> {
        Some(self.bits)
    }

    fn seek(&mut self, secs: f64) {
        let frame = (secs.max(0.0) * self.rate as f64).floor() as usize;
        self.pos = frame.min(self.samples.len());
    }
}

#[test]
fn raw_source_f64_roundtrip_keeps_32bit_integer_precision() {
    let values = [
        [0x7FFF_FF01, i32::MIN],
        [-0x7FFF_FF01, 0x0000_0001],
        [-1, 1],
        [0x1234_5678, -0x1234_5678],
    ];
    let mut src = ExactIntSource::new(48_000, 32, &values);
    let mut f64_out = Vec::new();
    src.read(&mut f64_out, 8);
    assert_eq!(f64_out.len(), values.len() * 2);
    for (i, pair) in values.iter().enumerate() {
        assert_eq!(f64_out[i * 2], pair[0] as f64 / 2_147_483_648.0);
        assert_eq!(f64_out[i * 2 + 1], pair[1] as f64 / 2_147_483_648.0);
    }
    src.seek(0.0);
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 8));
    assert_eq!(exact.len(), values.len() * 2);
    for (i, pair) in values.iter().enumerate() {
        assert_eq!(exact[i * 2], pair[0]);
        assert_eq!(exact[i * 2 + 1], pair[1]);
    }
}

#[test]
fn source_player_exact_bypass_only_at_unity() {
    let values = [
        [1, -1],
        [0x7FFF_FF01, -0x7FFF_FF01],
        [12345, -54321],
        [0, 0],
        [99, -99],
    ];
    let mut player = SourcePlayer::new(
        Box::new(ExactIntSource::new(48_000, 32, &values)),
        48_000,
        EqSettings::default(),
        0.0,
    );
    assert_eq!(player.exact_bypass_possible(), Some(32));
    let expected: Vec<i32> = values[..4].iter().flat_map(|p| [p[0], p[1]]).collect();
    let mut exact = Vec::new();
    assert!(player.read_exact_i32(&mut exact, 4));
    assert_eq!(exact, expected);
    player.seek(0.0);
    let mut fixed = [0i32; 8];
    let (w, _) = player
        .fill_exact_i32_into(&mut fixed, 4)
        .expect("exact fill");
    assert_eq!(w, 4);
    assert_eq!(&fixed[..8], expected.as_slice());
    assert_eq!(player.exact_bypass_possible(), Some(32));

    let mut eq_settings = AudioSettings::default();
    eq_settings.eq.enabled = true;
    eq_settings.eq.gains_db[8] = 3.0;
    let eq_player = SourcePlayer::with_audio(
        Box::new(ExactIntSource::new(48_000, 32, &values)),
        48_000,
        &eq_settings,
        0.0,
    );
    assert_eq!(eq_player.exact_bypass_possible(), None);

    let mut quiet = SourcePlayer::new(
        Box::new(ExactIntSource::new(48_000, 32, &values)),
        48_000,
        EqSettings::default(),
        0.0,
    );
    quiet.set_volume(0.999);
    assert_eq!(quiet.exact_bypass_possible(), None);

    let resampled = SourcePlayer::new(
        Box::new(ExactIntSource::new(48_000, 32, &values)),
        96_000,
        EqSettings::default(),
        0.0,
    );
    assert_eq!(resampled.exact_bypass_possible(), None);

    let mut second = SourcePlayer::new(
        Box::new(ExactIntSource::new(48_000, 32, &values)),
        48_000,
        EqSettings::default(),
        0.0,
    );
    assert_eq!(second.exact_bypass_possible(), Some(32));
    let mut out = [0i32; 8];
    let (w, _) = second.fill_exact_i32_into(&mut out, 4).expect("exact fill");
    assert_eq!(w, 4);
    assert_eq!(&out[..], expected.as_slice());
}

fn resampler_response(r: &SincResampler, src_rate: u32, freq_hz: f64) -> (f64, f64) {
    let f_cycles = freq_hz / src_rate as f64;
    let (sin_w, cos_w) = (std::f64::consts::TAU * f_cycles).sin_cos();
    let mut max_mag = 0.0f64;
    let mut min_mag = f64::INFINITY;
    for phase in 0..=32usize {
        let frac = phase as f64 / 32.0;
        let row = r.coeffs(frac);
        let (mut zr, mut zi) = (1.0f64, 0.0f64);
        let (mut sr, mut si) = (0.0f64, 0.0f64);
        for &h in row {
            sr += h * zr;
            si += h * zi;
            let nr = zr * cos_w - zi * sin_w;
            let ni = zr * sin_w + zi * cos_w;
            zr = nr;
            zi = ni;
        }
        let mag = (sr * sr + si * si).sqrt();
        max_mag = max_mag.max(mag);
        min_mag = min_mag.min(mag);
    }
    (
        20.0 * max_mag.max(1e-15).log10(),
        20.0 * min_mag.max(1e-15).log10(),
    )
}

#[test]
fn sinc_resampler_impulse_is_symmetric_and_dc_preserving() {
    for quality in [ResamplerQuality::Standard, ResamplerQuality::High] {
        let up = SincResampler::with_quality(44_100, 48_000, quality);
        let down = SincResampler::with_quality(192_000, 44_100, quality);
        for r in [&up, &down] {
            for phase in 0..=32usize {
                let frac = phase as f64 / 32.0;
                let sum: f64 = r.coeffs(frac).iter().sum();
                assert!((sum - 1.0).abs() < 1e-9, "DC sum {sum} at frac {frac}");
            }
            let a = r.coeffs(0.25);
            let b = r.coeffs(0.75);
            for j in 0..a.len() {
                assert!(
                    (a[j] - b[a.len() - 1 - j]).abs() < 1e-9,
                    "fractional kernel must be symmetric"
                );
            }
        }
    }
}

fn output_projection_amp(out: &[f64], start: usize, rate: u32, freq_hz: f64) -> f64 {
    let len = out.len() / 2 - start;
    if len == 0 {
        return 0.0;
    }
    let f = freq_hz / rate as f64;
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for k in 0..len {
        let idx = (start + k) * 2;
        let y = out[idx];
        let (s, c) = (-std::f64::consts::TAU * f * k as f64).sin_cos();
        re += y * c;
        im += y * s;
    }
    2.0 * (re * re + im * im).sqrt() / len as f64
}

#[test]
fn sinc_resampler_passband_and_alias_rejection() {
    let pairs = [
        (44_100u32, 48_000u32),
        (48_000, 44_100),
        (192_000, 44_100),
        (44_100, 192_000),
    ];
    let freqs = [0.0, 1000.0, 5000.0, 10000.0, 16000.0, 19000.0, 20000.0];
    for (src, dst) in pairs {
        let r = SincResampler::new(src, dst);
        let (mut max_db, mut min_db) = (-1e9f64, 1e9f64);
        for &f in &freqs {
            let (hi, lo) = resampler_response(&r, src, f);
            max_db = max_db.max(hi);
            min_db = min_db.min(lo);
        }
        assert!(
            max_db - min_db <= 0.01 + 1e-6,
            "{src}->{dst}: passband ripple {} dB",
            max_db - min_db
        );
    }

    // Downsampling alias rejection: input frequencies that fold into the
    // 0..20 kHz passband must be attenuated by at least 100 dB.
    let r_down = SincResampler::new(192_000, 44_100);
    for f_out in [1_000.0, 5_000.0, 10_000.0, 15_000.0, 19_000.0, 20_000.0] {
        for k in 1..=4 {
            for sign in [-1.0, 1.0] {
                let f_in = k as f64 * 44_100.0 + sign * f_out;
                if f_in > 22_050.0 && f_in < 96_000.0 {
                    let (max_db, _) = resampler_response(&r_down, 192_000, f_in);
                    assert!(
                        max_db <= -100.0,
                        "alias {f_in} Hz folded to {f_out} Hz: {max_db} dB"
                    );
                }
            }
        }
    }

    // Upsampling image rejection, tested via actual f64 pipeline output at a
    // 20 kHz tone (image for 44.1 kHz source appears at 24.1 kHz).
    for (dst, seconds, skip_secs) in [
        (48_000u32, 0.10f64, 0.02f64),
        (192_000u32, 0.05f64, 0.01f64),
    ] {
        let src_rate = 44_100u32;
        let total = (dst as f64 * seconds).round() as usize;
        let skip = (dst as f64 * skip_secs).round() as usize;
        let mut player = SourcePlayer::new(
            Box::new(ToneSource {
                sr: src_rate,
                frames: (src_rate as f64 * 0.2) as u64,
                pos: 0,
                freq: 20_000.0,
                amp: 0.5,
            }),
            dst,
            EqSettings::default(),
            0.0,
        );
        let mut out = vec![0.0f64; total * 2];
        let (w, _) = player.fill_stereo(&mut out, 1.0);
        assert!(w >= total, "expected {total} frames, got {w}");
        let main = output_projection_amp(&out, skip, dst, 20_000.0);
        let image = output_projection_amp(&out, skip, dst, 24_100.0);
        let ratio = 20.0 * (image.max(1e-15).log10() - main.max(1e-15).log10());
        assert!(
            ratio <= -100.0,
            "{dst} Hz output: image {image} vs main {main} ({ratio} dB)"
        );
    }
}

#[test]
fn source_player_resample_no_clicks_on_seek() {
    let raw = FakeRawSource::ramp(48_000, 48_000, 1e-5);
    let mut player = SourcePlayer::new(Box::new(raw), 96_000, EqSettings::default(), 0.0);
    let mut first = vec![0.0f64; 256 * 2];
    let (w, _) = player.fill_stereo(&mut first, 1.0);
    assert_eq!(w, 256);
    assert!(first.iter().all(|v| v.is_finite()));

    player.seek(0.5);
    let mut after = vec![0.0f64; 256 * 2];
    let (w2, _) = player.fill_stereo(&mut after, 1.0);
    assert_eq!(w2, 256);
    assert!(after.iter().all(|v| v.is_finite()));
    let expected_start = 24_000.0 * 1e-5;
    assert!(
        (after[0] - expected_start).abs() < 1e-3,
        "seek start {}, expected {}",
        after[0],
        expected_start
    );
    for k in 1..w2 {
        let jump = (after[k * 2] - after[(k - 1) * 2]).abs();
        assert!(jump < 0.01, "resampler click at frame {k}: jump {jump}");
    }
}

#[test]
fn eq_f64_matches_reference_at_low_frequency() {
    let sr = 48_000.0f64;
    let freq = 31.0f64;
    let gain_db = 12.0f64;
    let q = 2.0f64;
    let c = BiquadCoeffs::peaking(sr as f32, freq as f32, gain_db as f32, q as f32);
    let a = 10f64.powf(gain_db / 40.0);
    let w0 = std::f64::consts::TAU * freq / sr;
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * q);
    let a0 = 1.0 + alpha / a;
    let b0 = (1.0 + alpha * a) / a0;
    let b1 = (-2.0 * cos_w0) / a0;
    let b2 = (1.0 - alpha * a) / a0;
    let a1 = (-2.0 * cos_w0) / a0;
    let a2 = (1.0 - alpha / a) / a0;

    let mut state = [0.0f64; 2];
    let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for n in 0..256 {
        let x = if n == 0 { 1.0 } else { 0.0 };
        let y = c.process(&mut state, x);
        let y_ref = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        x2 = x1;
        x1 = x;
        y2 = y1;
        y1 = y_ref;
        assert!(
            (y - y_ref).abs() < 1e-9,
            "f64 biquad mismatch at sample {n}: {y} vs {y_ref}"
        );
    }
}

#[test]
fn eq_auto_headroom_prevents_clipping() {
    let sr = 48_000u32;
    let mut settings = AudioSettings::default();
    settings.eq.enabled = true;
    settings.eq.gains_db = [12.0; 15];
    settings.auto_headroom = true;
    let mut eq = EqProcessor::new(sr);
    eq.update_settings(&settings, sr);
    assert!(eq.preamp_db() < -10.0, "auto preamp {}", eq.preamp_db());
    let mut peak = 0.0f64;
    for i in 0..sr as usize {
        let x = (std::f64::consts::TAU * 997.0 * i as f64 / sr as f64).sin();
        let (l, r) = eq.process_stereo_f64(x, x);
        assert!(l.is_finite() && r.is_finite());
        peak = peak.max(l.abs()).max(r.abs());
    }
    assert!(peak <= 1.0 + 1e-9, "auto headroom peak {peak}");

    let mut flat = EqProcessor::new(sr);
    flat.update_settings(&AudioSettings::default(), sr);
    let (l, r) = flat.process_stereo_f64(0.123_456_789, -0.987_654_321);
    assert_eq!(l, 0.123_456_789);
    assert_eq!(r, -0.987_654_321);
}

#[test]
fn gain_ramp_is_click_free_and_reaches_target() {
    let sr = 48_000u32;
    let mut ramp = GainRamp::new(0.0, 20.0, sr);
    ramp.set_target(1.0);
    let ramp_samples = (0.020 * sr as f64).ceil() as usize;
    let mut prev = 0.0f64;
    let mut max_step = 0.0f64;
    for i in 0..((ramp_samples as f64 * 1.1).ceil() as usize) {
        let v = ramp.next();
        if i > 0 {
            max_step = max_step.max((v - prev).abs());
        }
        prev = v;
    }
    assert_eq!(prev, 1.0);
    assert!(ramp.is_settled());
    assert!(
        max_step <= 1.0 / (0.001 * sr as f64),
        "ramp step {max_step} exceeds one millisecond jump"
    );
    let after = ramp.next();
    assert_eq!(after, 1.0);

    ramp.set_target(0.5);
    for _ in 0..ramp_samples * 2 {
        ramp.next();
    }
    assert_eq!(ramp.current(), 0.5);
}

#[test]
fn dither_none_is_deterministic_quantizer() {
    let sample = 0.314_159_265_358_979_3;
    let mut rng = DitherRng::new(42);
    let first = quantize_f64_to_i32_mode(sample, 16, DitherMode::None, &mut rng);
    for _ in 0..32 {
        assert_eq!(
            quantize_f64_to_i32_mode(sample, 16, DitherMode::None, &mut rng),
            first
        );
    }
    let half = 32_768.0f64;
    let expected = (((sample * half).round().clamp(-half, half - 1.0)) as i64) << 16;
    assert_eq!(first, expected as i32);
    let s32 = quantize_f64_to_i32_mode(sample, 32, DitherMode::None, &mut rng);
    let expected32 = (sample * 2_147_483_648.0)
        .round()
        .clamp(-2_147_483_648.0, 2_147_483_647.0) as i32;
    assert_eq!(s32, expected32);
}

#[test]
fn dither_tpdf_reduces_quantization_pattern() {
    let lsb = 1.0 / 32_768.0;
    let sample = 0.5 * lsb;
    let mut rng_none = DitherRng::new(12345);
    let mut rng_tpdf = DitherRng::new(12345);
    let mut none = Vec::with_capacity(4096);
    let mut tpdf = Vec::with_capacity(4096);
    for _ in 0..4096 {
        let qn = quantize_f64_to_i32_mode(sample, 16, DitherMode::None, &mut rng_none);
        let qt = quantize_f64_to_i32_mode(sample, 16, DitherMode::Tpdf, &mut rng_tpdf);
        none.push(qn as f64 / 2_147_483_648.0);
        tpdf.push(qt as f64 / 2_147_483_648.0);
    }
    let mean_signed = |v: &[f64]| v.iter().map(|y| y - sample).sum::<f64>() / v.len() as f64;
    let err_none = mean_signed(&none);
    let err_tpdf = mean_signed(&tpdf);
    assert!(
        (err_none - 0.5 * lsb).abs() < 0.01 * lsb,
        "undithered half-LSB bias {err_none}"
    );
    assert!(
        err_tpdf.abs() < 0.1 * lsb,
        "TPDF should remove DC quantization error, got {err_tpdf}"
    );
    assert!(
        none.iter().all(|&v| v == none[0]),
        "undithered half-LSB is periodic"
    );
    let changes = tpdf.windows(2).filter(|w| w[0] != w[1]).count();
    assert!(
        changes > 100,
        "TPDF must break the periodic pattern (changes={changes})"
    )
}

#[test]
fn bit_exact_bypass_ignores_dither_and_ramp() {
    let values = [[1i32, 2i32], [0x7FFF_FF01, -0x7FFF_FF01], [3i32, 4i32]];
    let mut settings = AudioSettings::default();
    settings.output_format.dither = true;
    settings.volume.level_db = 0.0;
    settings.volume.muted = false;
    let mut player = SourcePlayer::with_audio(
        Box::new(ExactIntSource::new(48_000, 32, &values)),
        48_000,
        &settings,
        0.0,
    );
    assert_eq!(player.exact_bypass_possible(), Some(32));
    let mut out = [0i32; 4];
    let (w, _) = player
        .fill_exact_i32_into(&mut out, 2)
        .expect("exact bypass must ignore dither");
    assert_eq!(w, 2);
    assert_eq!(&out[..4], &[1, 2, 0x7FFF_FF01, -0x7FFF_FF01]);
}

#[test]
fn downmix_51_uses_bs775_coefficients() {
    let c = 0.707_106_781_186_547_5;
    let frame = [0.1, 0.2, 0.3, 0.9, 0.5, 0.6];
    let [l, r] = downmix_frame(&frame, ChannelLayout::Layout51);
    assert!((l - (0.1 + c * 0.3 + c * 0.5)).abs() < 1e-12);
    assert!((r - (0.2 + c * 0.3 + c * 0.6)).abs() < 1e-12);
    let mut no_lfe = frame;
    no_lfe[3] = 0.0;
    let [l2, r2] = downmix_frame(&no_lfe, ChannelLayout::Layout51);
    assert_eq!(l, l2);
    assert_eq!(r, r2);
}

#[test]
fn downmix_stereo_is_bit_exact() {
    let l = 0.123_456_789_012_345f64;
    let r = -0.987_654_321_098_765f64;
    let out = downmix_frame(&[l, r], ChannelLayout::Stereo);
    assert_eq!(out[0].to_bits(), l.to_bits());
    assert_eq!(out[1].to_bits(), r.to_bits());
    let mono = downmix_frame(&[l], ChannelLayout::Mono);
    assert_eq!(mono, [l, l]);
    let mono_out = downmix_frame(&[l, r], ChannelLayout::Mono);
    assert_eq!(mono_out, [l, l]);
}

#[test]
fn downmix_51_does_not_clip_full_scale() {
    let full6 = [1.0f64; 6];
    let out51 = downmix_frame(&full6, ChannelLayout::Layout51);
    assert!(out51.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
    let full8 = [1.0f64; 8];
    let out71 = downmix_frame(&full8, ChannelLayout::Layout71);
    assert!(out71.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
    let lfe_only = downmix_frame(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0], ChannelLayout::Layout51);
    assert_eq!(lfe_only, [0.0, 0.0]);
    let lfe7 = downmix_frame(
        &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0],
        ChannelLayout::Layout71,
    );
    assert_eq!(lfe7, [0.0, 0.0]);
}
