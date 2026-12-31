use std::f32::consts::TAU;
use std::path::Path;

use cpal::traits::{DeviceTrait, HostTrait};

use super::dop::{dop_word_f32, dop_word_i32};
use super::dsp::channel::{downmix_frame, ChannelLayout};
use super::dsp::dither::{quantize_f64_to_i32_mode, DitherMode, DitherRng, GainRamp};
use super::dsp::eq::{BiquadCoeffs, EqProcessor};
use super::dsp::resample::SincResampler;
use super::formats::aiff::{probe_aiff, AiffRawSource};
use super::formats::alac::{parse_itunsmpb_context, probe_codec, AlacRawSource};
use super::formats::dsd::{DsdDopSource, DsdFileReader, DsdRawSource, MAX_DSD_CHANNELS};
use super::formats::dsd_fir::DsdDecimator;
use super::formats::flac::{FlacRawSource, Md5Status};
use super::formats::symphonia::SymphoniaRawSource;
use super::formats::synth::SynthRawSource;
use super::formats::wavpack::{probe_wavpack, WavPackDsdReader, WavPackRawSource};
use super::formats::RawSource;
use super::pipeline::SourcePlayer;
use super::*;

// --- EqSettings -------------------------------------------------------

#[test]
fn eq_settings_activity_and_presets() {
    let mut eq = EqSettings::default();
    assert!(!eq.enabled);
    assert_eq!(eq.gains_db, [0.0; 15]);
    assert!(!eq.is_active());

    eq.enabled = true;
    assert!(!eq.is_active(), "enabled with all-zero gains is not active");

    eq.gains_db[4] = 0.04;
    assert!(!eq.is_active(), "gains below threshold are not active");

    eq.gains_db[4] = -0.2;
    assert!(eq.is_active());

    eq.enabled = false;
    assert!(!eq.is_active());

    assert_eq!(EqSettings::preset(0), [0.0; 15]);
    for i in 0..EQ_PRESET_NAMES.len() {
        let p = EqSettings::preset(i);
        assert!(p.iter().all(|g| g.is_finite() && g.abs() <= 12.0));
    }
    assert_ne!(EqSettings::preset(1), EqSettings::preset(0));
    assert_ne!(EqSettings::preset(2), EqSettings::preset(0));
    assert_ne!(EqSettings::preset(3), EqSettings::preset(0));
    assert!(EqSettings::preset(4)[0] > 3.0, "bass preset boosts lows");
    // Unknown indices fall back to Flat without panicking.
    assert_eq!(EqSettings::preset(99), [0.0; 15]);
}

// --- Device name mapping ----------------------------------------------

#[test]
fn device_name_mapping() {
    assert_eq!(friendly_device_name("default"), "Системный вывод");
    assert_eq!(friendly_device_name("  default  "), "Системный вывод");
    assert_eq!(
        friendly_device_name("PipeWire Sound Server"),
        "PipeWire Audio"
    );
    assert_eq!(friendly_device_name("pipewire-0"), "PipeWire Audio");
    assert_eq!(friendly_device_name("pulse: alsa_output.pci"), "PulseAudio");
    assert_eq!(friendly_device_name("  sysdefault  "), "Системный вывод");
    assert_eq!(
        friendly_device_name("Discard all samples (playback)"),
        "Системный вывод"
    );
    assert_eq!(friendly_device_name("null"), "Системный вывод");

    let long = "hw:CARD=SomeVeryLongAudioDeviceNameThatGoesOnAndOnForever";
    let short = friendly_device_name(long);
    assert!(short.chars().count() <= 28);
    assert!(short.starts_with("hw:CARD="));
    assert!(short.ends_with('…'));

    // Short raw names pass through trimmed.
    assert_eq!(friendly_device_name(" hw:CARD=USB "), "hw:CARD=USB");
    // Never panics on empty or multi-byte text.
    assert!(!friendly_device_name("").is_empty());
    let cyr = friendly_device_name(&"устройство-вывода-".repeat(10));
    assert!(cyr.chars().count() <= 28);
}

// --- Fake raw source --------------------------------------------------

struct FakeRawSource {
    sample_rate: u32,
    frames: u64,
    pos: u64,
    ramp: bool,
    value: f64,
}

impl FakeRawSource {
    fn constant(sample_rate: u32, secs: f64, value: f64) -> Self {
        Self {
            sample_rate,
            frames: (secs * sample_rate as f64).round() as u64,
            pos: 0,
            ramp: false,
            value,
        }
    }

    fn ramp(sample_rate: u32, frames: u64, scale: f64) -> Self {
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

fn collect_frames(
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

// --- DSD / DSF / DFF / DoP ---------------------------------------------

fn temp_audio_path(tag: &str, ext: &str) -> std::path::PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "shoal_audio_{}_{}_{}.{}",
        tag,
        std::process::id(),
        unique,
        ext
    ))
}

fn write_test_dsf(path: &Path) {
    let block_size: u32 = 4096;
    let channels: u32 = 2;
    let sample_rate: u32 = 2_822_400;
    let blocks: u32 = 2;
    let sample_count: u64 = u64::from(blocks) * u64::from(block_size) * 8;
    let data_bytes = u64::from(blocks) * u64::from(block_size) * u64::from(channels);
    let data_chunk_size = 12 + data_bytes;
    let total_size = 28 + 52 + data_chunk_size;

    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"DSD ");
    bytes.extend_from_slice(&28u64.to_le_bytes());
    bytes.extend_from_slice(&total_size.to_le_bytes());
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&52u64.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&sample_count.to_le_bytes());
    bytes.extend_from_slice(&block_size.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_chunk_size.to_le_bytes());
    // Left channel: all 1 bits (+DC), right channel: all 0 bits (-DC).
    for _ in 0..blocks {
        bytes.resize(bytes.len() + block_size as usize, 0xFF);
        bytes.resize(bytes.len() + block_size as usize, 0x00);
    }
    std::fs::write(path, bytes).expect("write dsf");
}

fn dff_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
}

fn write_test_dff(path: &Path) {
    let channels: u16 = 2;
    let sample_rate: u32 = 2_822_400;
    let mut prop = Vec::new();
    prop.extend_from_slice(b"SND ");
    dff_chunk(&mut prop, b"FS  ", &sample_rate.to_be_bytes());
    let mut chnl = Vec::new();
    chnl.extend_from_slice(&channels.to_be_bytes());
    chnl.extend_from_slice(b"SLFT");
    chnl.extend_from_slice(b"SRGT");
    dff_chunk(&mut prop, b"CHNL", &chnl);
    let mut cmpr = Vec::new();
    cmpr.extend_from_slice(b"DSD ");
    cmpr.push(0);
    dff_chunk(&mut prop, b"CMPR", &cmpr);
    let mut fver = Vec::new();
    fver.extend_from_slice(&1u32.to_be_bytes());
    dff_chunk(&mut prop, b"FVER", &fver);
    // Ensure PROP's SND form comes before subchunks.
    // Rebuild because FVER belongs inside PROP after SND but our parser ignores unknown chunks.
    let mut prop2 = Vec::new();
    prop2.extend_from_slice(b"SND ");
    prop2.extend_from_slice(&prop[4..]);

    let mut dsd = Vec::new();
    // 8192 byte groups (two bytes per channel per group): left all 1s, right all 0s.
    for _ in 0..4096 {
        dsd.push(0xFF); // L byte for first 8 samples
        dsd.push(0x00); // R byte for first 8 samples
        dsd.push(0xFF); // L byte for next 8 samples
        dsd.push(0x00);
    }

    let mut form = Vec::new();
    form.extend_from_slice(b"DSD ");
    dff_chunk(&mut form, b"PROP", &prop2);
    dff_chunk(&mut form, b"DSD ", &dsd);

    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"FRM8");
    bytes.extend_from_slice(&(form.len() as u64).to_be_bytes());
    bytes.extend_from_slice(&form);
    std::fs::write(path, bytes).expect("write dff");
}

#[test]
fn dsf_reader_pcm_decimation_and_dop_payload() {
    let path = temp_audio_path("dsf", "dsf");
    write_test_dsf(&path);

    let mut reader = DsdFileReader::open(&path).expect("open dsf reader");
    assert_eq!(reader.channels, 2);
    assert_eq!(reader.sample_rate, 2_822_400);
    let mut frame = [[0u8; 2]; MAX_DSD_CHANNELS];
    assert!(reader.read_frame(&mut frame));
    // DSF stores LSB-first; temporal bytes are reversed, all-ones/all-zero stay same.
    assert_eq!(frame[0], [0xFF, 0xFF]);
    assert_eq!(frame[1], [0x00, 0x00]);

    let mut pcm = DsdRawSource::open(&path, DsdPcmRatio::X16).expect("open dsd pcm");
    assert_eq!(pcm.sample_rate(), 176_400);
    assert!(
        (pcm.duration() - 0.02322).abs() < 0.001,
        "dur {}",
        pcm.duration()
    );
    let mut out = Vec::new();
    pcm.read(&mut out, 2000);
    assert_eq!(out.len(), 4000);
    // After the FIR warm-up, +DC/-DC must settle close to +1/-1.
    for i in 1800..2000 {
        assert!(out[i * 2] > 0.9, "L at {i}: {}", out[i * 2]);
        assert!(out[i * 2 + 1] < -0.9, "R at {i}: {}", out[i * 2 + 1]);
    }
    pcm.seek(0.0);
    let mut again = Vec::new();
    pcm.read(&mut again, 10);
    assert_eq!(again.len(), 20);

    let mut dop = DsdDopSource::open(&path).expect("open dop");
    assert_eq!(dop.sample_rate, 176_400);
    let mut payload = [[0u8; 2]; 2];
    assert!(dop.read_frame(&mut payload));
    assert_eq!(payload[0], [0xFF, 0xFF]);
    assert_eq!(payload[1], [0x00, 0x00]);
    dop.seek(0.001);
    assert!(dop.read_frame(&mut payload));

    let _ = std::fs::remove_file(&path);
}

#[test]
fn dff_reader_decodes_msb_first_interleaved_bytes() {
    let path = temp_audio_path("dff", "dff");
    write_test_dff(&path);
    let mut reader = DsdFileReader::open(&path).expect("open dff reader");
    assert_eq!(reader.channels, 2);
    assert_eq!(reader.sample_rate, 2_822_400);
    let mut frame = [[0u8; 2]; MAX_DSD_CHANNELS];
    assert!(reader.read_frame(&mut frame));
    assert_eq!(frame[0], [0xFF, 0xFF]);
    assert_eq!(frame[1], [0x00, 0x00]);

    let mut pcm = DsdRawSource::open(&path, DsdPcmRatio::X16).expect("open dff pcm");
    let mut out = Vec::new();
    pcm.read(&mut out, 1200);
    assert_eq!(out.len(), 2400);
    let last = out.len() / 2 - 1;
    assert!(out[last * 2] > 0.9);
    assert!(out[last * 2 + 1] < -0.9);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn dop_integer_words_match_golden_markers() {
    assert_eq!(dop_word_i32(true, [0x12, 0x34]) & 0x00FF_FFFF, 0x00FA_1234);
    assert_eq!(dop_word_i32(false, [0x69, 0x96]) & 0x00FF_FFFF, 0x0005_6996);
    assert_eq!(dop_word_i32(false, [0x00, 0x00]) & 0x00FF_FFFF, 0x0005_0000);
}

#[test]
fn dsd_lut_decimator_modes_16x_and_8x() {
    let path = temp_audio_path("dsdmodes", "dsf");
    write_test_dsf(&path);

    let mut pcm16 = DsdRawSource::open(&path, DsdPcmRatio::X16).expect("open 16x");
    assert_eq!(pcm16.sample_rate(), 176_400);
    let mut out16 = Vec::new();
    pcm16.read(&mut out16, 400);
    assert_eq!(out16.len(), 800);
    for i in 200..400 {
        assert!(out16[i * 2] > 0.9, "16x L at {i}: {}", out16[i * 2]);
        assert!(
            out16[i * 2 + 1] < -0.9,
            "16x R at {i}: {}",
            out16[i * 2 + 1]
        );
    }

    let mut pcm8 = DsdRawSource::open(&path, DsdPcmRatio::X8).expect("open 8x");
    assert_eq!(pcm8.sample_rate(), 352_800);
    let mut out8 = Vec::new();
    pcm8.read(&mut out8, 800);
    assert_eq!(out8.len(), 1600);
    for i in 400..800 {
        assert!(out8[i * 2] > 0.9, "8x L at {i}: {}", out8[i * 2]);
        assert!(out8[i * 2 + 1] < -0.9, "8x R at {i}: {}", out8[i * 2 + 1]);
    }
    // Seeking resets the LUT history; first frames after seek start from silence.
    pcm8.seek(0.0);
    let mut again = Vec::new();
    pcm8.read(&mut again, 4);
    assert_eq!(again.len(), 8);
    assert!(again.iter().all(|v| v.abs() < 0.5));

    let _ = std::fs::remove_file(&path);
}

fn raw_sample_i32(chunk: &[u8], bits: usize) -> i32 {
    match bits {
        8 => chunk[0] as i32 - 128,
        16 => i16::from_le_bytes([chunk[0], chunk[1]]) as i32,
        24 => {
            let sign = if chunk[2] & 0x80 != 0 { 0xffu8 } else { 0x00u8 };
            i32::from_le_bytes([chunk[0], chunk[1], chunk[2], sign])
        }
        32 => i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
        _ => unreachable!(),
    }
}

fn wavpack_assert_pcm_fixture(
    name: &str,
    wv: &[u8],
    raw: &[u8],
    raw_bits: usize,
    channels: usize,
    expect_rate: u32,
    expect_bits: u8,
    expect_channels: u8,
    is_float: bool,
) {
    let path = temp_audio_path(&format!("wv_{name}"), "wv");
    std::fs::write(&path, wv).expect("write wv fixture");

    let wv_flags = u32::from_le_bytes(wv[24..28].try_into().unwrap());
    let source_hybrid = (wv_flags & 0x8) != 0;
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1, "scanner must detect .wv ({name})");
    let track = &report.tracks[0];
    assert_eq!(track.format, "WAVPACK", "{name}: format");
    assert_eq!(track.sample_rate, expect_rate, "{name}: rate");
    assert_eq!(track.bit_depth, expect_bits, "{name}: bit depth");
    assert_eq!(track.channels, expect_channels, "{name}: channels");
    assert_eq!(track.is_lossless(), !source_hybrid, "{name}: lossless flag");

    let mut src = WavPackRawSource::open(&path).expect("open wavpack");
    assert_eq!(src.sample_rate(), expect_rate, "{name}: source rate");
    let bps = raw_bits / 8;
    let frames = raw.len() / (bps * channels);
    assert!(
        (src.duration() - frames as f64 / expect_rate as f64).abs() < 1e-6,
        "{name}: duration {} vs {}",
        src.duration(),
        frames as f64 / expect_rate as f64
    );
    let mut out = Vec::new();
    src.read(&mut out, frames + 8);
    assert_eq!(out.len(), frames * 2, "{name}: decoded frame count");
    let scale = if raw_bits == 32 {
        1.0f64 / 2147483648.0
    } else {
        1.0f64 / (1u64 << (raw_bits - 1)) as f64
    };
    let sample_at = |frame: usize, ch: usize| -> f64 {
        let idx = (frame * channels + ch) * bps;
        let chunk = &raw[idx..idx + bps];
        if is_float {
            f32::from_bits(u32::from_le_bytes(chunk.try_into().unwrap())) as f64
        } else {
            raw_sample_i32(chunk, raw_bits) as f64 * scale
        }
    };
    for frame in 0..frames {
        let expected = if channels == 1 {
            let v = sample_at(frame, 0);
            [v, v]
        } else if channels == 2 {
            [sample_at(frame, 0), sample_at(frame, 1)]
        } else if channels == 6 {
            let c = 0.707_106_781_186_547_5;
            let l = sample_at(frame, 0) + c * sample_at(frame, 2) + c * sample_at(frame, 4);
            let r = sample_at(frame, 1) + c * sample_at(frame, 2) + c * sample_at(frame, 5);
            [l.clamp(-1.0, 1.0), r.clamp(-1.0, 1.0)]
        } else {
            let mut values = [0.0f64; 8];
            for c in 0..channels.min(8) {
                values[c] = sample_at(frame, c);
            }
            downmix_frame(
                &values[..channels.min(8)],
                ChannelLayout::from_channel_count(channels),
            )
        };
        for ch in 0..2 {
            let got = out[frame * 2 + ch];
            if is_float {
                assert_eq!(
                    got.to_bits(),
                    expected[ch].to_bits(),
                    "{name}: float bits frame {frame} ch {ch}"
                );
            } else {
                assert_eq!(got, expected[ch], "{name}: sample frame {frame} ch {ch}");
            }
        }
    }
    if !is_float && channels <= 2 && !source_hybrid {
        assert_eq!(src.exact_bits(), Some(expect_bits), "{name}: exact bits");
        src.seek(0.0);
        let mut exact_out = Vec::new();
        assert!(
            src.read_exact_i32(&mut exact_out, frames + 8),
            "{name}: exact path must be available"
        );
        assert_eq!(exact_out.len(), frames * 2, "{name}: exact frame count");
        let shift = 32 - raw_bits as u32;
        for frame in 0..frames {
            for ch in 0..2 {
                let source_ch = if channels == 1 { 0 } else { ch };
                let idx = (frame * channels + source_ch) * bps;
                let v = raw_sample_i32(&raw[idx..idx + bps], raw_bits) as u32;
                let expected = v.wrapping_shl(shift) as i32;
                assert_eq!(
                    exact_out[frame * 2 + ch],
                    expected,
                    "{name}: exact frame {frame} ch {ch}"
                );
            }
        }
    } else if !is_float {
        assert_eq!(
            src.exact_bits(),
            None,
            "{name}: downmix/lossy hybrid has no exact path"
        );
        let mut dummy = Vec::new();
        assert!(!src.read_exact_i32(&mut dummy, 1));
    } else {
        assert_eq!(src.exact_bits(), None, "{name}: float has no exact path");
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wavpack_decodes_pcm_and_float_fixtures() {
    let fixtures: &[(&str, &[u8], &[u8], usize, usize, u32, u8, u8, bool)] = &[
        (
            "tone16",
            include_bytes!("../../tests/fixtures/wavpack_tone16.wv"),
            include_bytes!("../../tests/fixtures/wavpack_tone16.raw"),
            16,
            2,
            48_000,
            16,
            2,
            false,
        ),
        (
            "tone24",
            include_bytes!("../../tests/fixtures/wavpack_tone24.wv"),
            include_bytes!("../../tests/fixtures/wavpack_tone24.raw"),
            24,
            2,
            96_000,
            24,
            2,
            false,
        ),
        (
            "stereo16_multiblock",
            include_bytes!("../../tests/fixtures/wavpack_stereo16_multiblock.wv"),
            include_bytes!("../../tests/fixtures/wavpack_stereo16_multiblock.raw"),
            16,
            2,
            44_100,
            16,
            2,
            false,
        ),
        (
            "stereo16_lr",
            include_bytes!("../../tests/fixtures/wavpack_stereo16_lr.wv"),
            include_bytes!("../../tests/fixtures/wavpack_stereo16_lr.raw"),
            16,
            2,
            44_100,
            16,
            2,
            false,
        ),
        (
            "mono24",
            include_bytes!("../../tests/fixtures/wavpack_mono24.wv"),
            include_bytes!("../../tests/fixtures/wavpack_mono24.raw"),
            24,
            1,
            96_000,
            24,
            1,
            false,
        ),
        (
            "stereo32",
            include_bytes!("../../tests/fixtures/wavpack_stereo32.wv"),
            include_bytes!("../../tests/fixtures/wavpack_stereo32.raw"),
            32,
            2,
            48_000,
            32,
            2,
            false,
        ),
        (
            "multi6",
            include_bytes!("../../tests/fixtures/wavpack_multi6.wv"),
            include_bytes!("../../tests/fixtures/wavpack_multi6.raw"),
            16,
            6,
            48_000,
            16,
            6,
            false,
        ),
        (
            "custom_rate",
            include_bytes!("../../tests/fixtures/wavpack_custom_rate.wv"),
            include_bytes!("../../tests/fixtures/wavpack_custom_rate.raw"),
            16,
            1,
            12_345,
            16,
            1,
            false,
        ),
        (
            "mono20",
            include_bytes!("../../tests/fixtures/wavpack_mono20.wv"),
            include_bytes!("../../tests/fixtures/wavpack_mono20.raw"),
            24,
            1,
            48_000,
            20,
            1,
            false,
        ),
        (
            "stereo16_hybrid",
            include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid.wv"),
            include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid.raw"),
            16,
            2,
            44_100,
            16,
            2,
            false,
        ),
        (
            "mono16_hybrid",
            include_bytes!("../../tests/fixtures/wavpack_mono16_hybrid.wv"),
            include_bytes!("../../tests/fixtures/wavpack_mono16_hybrid.raw"),
            16,
            1,
            44_100,
            16,
            1,
            false,
        ),
        (
            "float",
            include_bytes!("../../tests/fixtures/wavpack_float.wv"),
            include_bytes!("../../tests/fixtures/wavpack_float.raw"),
            32,
            2,
            48_000,
            32,
            2,
            true,
        ),
    ];
    for f in fixtures {
        wavpack_assert_pcm_fixture(f.0, f.1, f.2, f.3, f.4, f.5, f.6, f.7, f.8);
    }
}

#[test]
fn wavpack_pcm_seek_is_sample_exact_across_blocks() {
    let raw = include_bytes!("../../tests/fixtures/wavpack_stereo16_multiblock.raw");
    let path = temp_audio_path("wv_seek", "wv");
    std::fs::write(
        &path,
        include_bytes!("../../tests/fixtures/wavpack_stereo16_multiblock.wv"),
    )
    .expect("write wv");
    let mut src = WavPackRawSource::open(&path).expect("open wavpack");
    let rate = 44_100u32;
    let frames = raw.len() / 4;
    let expected_at = |frame: usize, ch: usize| -> f64 {
        let idx = (frame * 2 + ch) * 2;
        raw_sample_i32(&raw[idx..idx + 2], 16) as f64 / 32768.0
    };
    for target in [0usize, 1, 127, 511, 512, 513, 1023, 1024, 2047, 2998, 2999] {
        let secs = (target as f64 + 0.25) / rate as f64;
        src.seek(secs);
        let mut out = Vec::new();
        src.read(&mut out, 64);
        let expected_frames = (frames - target).min(64);
        assert_eq!(out.len(), expected_frames * 2, "seek frame {target}");
        for k in 0..expected_frames {
            assert_eq!(
                out[k * 2],
                expected_at(target + k, 0),
                "L at {}",
                target + k
            );
            assert_eq!(
                out[k * 2 + 1],
                expected_at(target + k, 1),
                "R at {}",
                target + k
            );
        }
    }
    src.seek(1000.0);
    let mut out = Vec::new();
    src.read(&mut out, 16);
    assert!(out.is_empty(), "seek past EOF must yield no frames");
    let _ = std::fs::remove_file(&path);
}

fn write_dsf_from_wavpack_raw(raw: &[u8], bytes_per_channel: usize) -> Vec<u8> {
    // `raw` is wvunpack raw: interleaved temporal MSB-first bytes [L,R,L,R...].
    let channels = 2usize;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"DSD ");
    bytes.extend_from_slice(&28u64.to_le_bytes());
    let total_size = (28 + 52 + 12 + channels * bytes_per_channel) as u64;
    bytes.extend_from_slice(&total_size.to_le_bytes());
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&52u64.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&(channels as u32).to_le_bytes());
    bytes.extend_from_slice(&2_822_400u32.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&((bytes_per_channel as u64) * 8).to_le_bytes());
    bytes.extend_from_slice(&(bytes_per_channel as u32).to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&((12 + channels * bytes_per_channel) as u64).to_le_bytes());
    for ch in 0..channels {
        for i in 0..bytes_per_channel {
            // DSF stores LSB-first; reverse bits to temporal MSB-first bytes.
            bytes.push(raw[i * channels + ch].reverse_bits());
        }
    }
    bytes
}

#[test]
fn wavpack_dsd_modes_scanning_and_pcm_pipeline() {
    let cases: &[(&str, &[u8], &[u8], usize, usize)] = &[
        (
            "dsd_fast",
            include_bytes!("../../tests/fixtures/wavpack_dsd_fast.wv"),
            include_bytes!("../../tests/fixtures/wavpack_dsd_fast.raw"),
            2,
            4096,
        ),
        (
            "dsd_raw",
            include_bytes!("../../tests/fixtures/wavpack_dsd_raw.wv"),
            include_bytes!("../../tests/fixtures/wavpack_dsd_raw.raw"),
            2,
            4096,
        ),
        (
            "dsd_mono",
            include_bytes!("../../tests/fixtures/wavpack_dsd_mono.wv"),
            include_bytes!("../../tests/fixtures/wavpack_dsd_mono.raw"),
            1,
            4096,
        ),
        (
            "dsd_high",
            include_bytes!("../../tests/fixtures/wavpack_dsd_high.wv"),
            include_bytes!("../../tests/fixtures/wavpack_dsd_high.raw"),
            2,
            512,
        ),
    ];
    for (name, wv, raw, channels, bytes_per_channel) in cases {
        let path = temp_audio_path(&format!("wv_{name}"), "wv");
        std::fs::write(&path, wv).expect("write dsd wv");
        let mut reader = WavPackDsdReader::open(&path).expect("open wavpack dsd");
        assert_eq!(reader.channels, *channels, "{name}: channels");
        assert_eq!(reader.native_rate, 2_822_400, "{name}: native rate");
        assert_eq!(reader.byte_rate, 352_800, "{name}: byte rate");
        assert!(
            (reader.duration - *bytes_per_channel as f64 / 352_800.0).abs() < 1e-9,
            "{name}: duration"
        );
        let mut got = Vec::new();
        let mut pair = [0u8; 2];
        while reader.read_byte(&mut pair) {
            got.push(pair[0]);
            got.push(pair[1]);
        }
        if *channels == 2 {
            assert_eq!(got, *raw, "{name}: raw DSD bytes");
        } else {
            assert_eq!(got.len(), raw.len() * 2, "{name}: mono duplicated");
            for i in 0..raw.len() {
                assert_eq!(got[i * 2], raw[i], "{name}: mono L {i}");
                assert_eq!(got[i * 2 + 1], raw[i], "{name}: mono R {i}");
            }
        }

        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1);
        let track = &report.tracks[0];
        assert_eq!(track.format, "DSD64", "{name}: dsd format");
        assert_eq!(track.sample_rate, 2_822_400, "{name}: dsd rate");
        assert_eq!(track.bit_depth, 1, "{name}: dsd bits");
        assert_eq!(track.channels as usize, *channels);
        assert!(track.is_dsd(), "{name}: is_dsd");
        assert!(track.is_lossless(), "{name}: lossless");
        let _ = std::fs::remove_file(&path);
    }

    // DSD fast stereo fixture -> both FIR modes and DoP must match the
    // equivalent DSF produced from the same raw DSD bytes.
    let wv = include_bytes!("../../tests/fixtures/wavpack_dsd_fast.wv");
    let raw = include_bytes!("../../tests/fixtures/wavpack_dsd_fast.raw");
    let wv_path = temp_audio_path("wv_dsd_pipe", "wv");
    let dsf_path = temp_audio_path("wv_dsd_pipe", "dsf");
    std::fs::write(&wv_path, wv).expect("write wv");
    std::fs::write(&dsf_path, write_dsf_from_wavpack_raw(raw, 4096)).expect("write dsf");

    for ratio in [DsdPcmRatio::X16, DsdPcmRatio::X8] {
        let mut a = WavPackRawSource::open_with_ratio(&wv_path, ratio).expect("wv dsd pcm");
        let mut b = DsdRawSource::open(&dsf_path, ratio).expect("dsf pcm");
        assert_eq!(a.sample_rate(), b.sample_rate(), "${ratio:?}");
        assert!((a.duration() - b.duration()).abs() < 1e-9);
        let mut oa = Vec::new();
        let mut ob = Vec::new();
        a.read(&mut oa, 1200);
        b.read(&mut ob, 1200);
        assert_eq!(oa.len(), ob.len());
        assert_eq!(
            oa, ob,
            "WavPack DSD PCM must match DSF pipeline ({ratio:?})"
        );
        if ratio == DsdPcmRatio::X16 {
            a.seek(0.005);
            b.seek(0.005);
            oa.clear();
            ob.clear();
            a.read(&mut oa, 200);
            b.read(&mut ob, 200);
            assert_eq!(oa, ob, "WavPack DSD X16 seek vs DSF");
        }
    }

    let mut dop_a = DsdDopSource::open(&wv_path).expect("wv dop");
    let mut dop_b = DsdDopSource::open(&dsf_path).expect("dsf dop");
    assert_eq!(dop_a.sample_rate, 176_400);
    assert_eq!(dop_a.dsd_rate, 2_822_400);
    assert_eq!(dop_a.sample_rate, dop_b.sample_rate);
    for i in 0..256 {
        let mut fa = [[0u8; 2]; 2];
        let mut fb = [[0u8; 2]; 2];
        assert!(dop_a.read_frame(&mut fa));
        assert!(dop_b.read_frame(&mut fb));
        assert_eq!(fa, fb, "DoP frame {i}");
    }
    dop_a.seek(0.005);
    dop_b.seek(0.005);
    for i in 0..64 {
        let mut fa = [[0u8; 2]; 2];
        let mut fb = [[0u8; 2]; 2];
        assert!(dop_a.read_frame(&mut fa));
        assert!(dop_b.read_frame(&mut fb));
        assert_eq!(fa, fb, "DoP seek frame {i}");
    }
    let _ = std::fs::remove_file(&wv_path);
    let _ = std::fs::remove_file(&dsf_path);
}

#[test]
fn wavpack_dsd_multiblock_seek_and_eof() {
    let wv = include_bytes!("../../tests/fixtures/wavpack_dsd_multiblock.wv");
    let path = temp_audio_path("wv_dsd_multi", "wv");
    std::fs::write(&path, wv).expect("write wv");
    let mut reader = WavPackDsdReader::open(&path).expect("open wv dsd multiblock");
    let mut baseline = Vec::new();
    let mut pair = [0u8; 2];
    while reader.read_byte(&mut pair) {
        baseline.push(pair);
    }
    assert_eq!(baseline.len(), 102_400, "multiblock DSD byte count");
    for target in [
        0usize, 1, 4095, 4096, 44099, 44100, 44101, 73249, 73250, 73251, 102_399,
    ] {
        reader.seek_bytes(target as u64);
        let count = 24.min(baseline.len() - target);
        for k in 0..count {
            assert!(reader.read_byte(&mut pair), "seek {target} byte {k}");
            assert_eq!(pair, baseline[target + k], "seek {target} byte {k}");
        }
    }
    reader.seek_bytes(baseline.len() as u64);
    assert!(!reader.read_byte(&mut pair), "EOF after seek to end");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wavpack_dsd_rates_64_to_512_scanning_and_reader() {
    let cases: &[(&str, &[u8], &str, u32)] = &[
        (
            "64",
            include_bytes!("../../tests/fixtures/wavpack_dsd_raw.wv"),
            "DSD64",
            2_822_400,
        ),
        (
            "128",
            include_bytes!("../../tests/fixtures/wavpack_dsd128.wv"),
            "DSD128",
            5_644_800,
        ),
        (
            "256",
            include_bytes!("../../tests/fixtures/wavpack_dsd256.wv"),
            "DSD256",
            11_289_600,
        ),
        (
            "512",
            include_bytes!("../../tests/fixtures/wavpack_dsd512.wv"),
            "DSD512",
            22_579_200,
        ),
    ];
    for (name, wv, format, rate) in cases {
        let path = temp_audio_path(&format!("wv_dsd_rate_{name}"), "wv");
        std::fs::write(&path, wv).expect("write dsd wv");
        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1, "dsd {name}");
        let track = &report.tracks[0];
        assert_eq!(track.format, *format, "dsd {name}: format");
        assert_eq!(track.sample_rate, *rate, "dsd {name}: rate");
        assert_eq!(track.bit_depth, 1, "dsd {name}: bits");
        assert_eq!(track.channels, 2, "dsd {name}: channels");
        assert!(track.is_dsd(), "dsd {name}: is_dsd");
        assert!(track.is_lossless(), "dsd {name}: lossless");

        let mut reader = WavPackDsdReader::open(&path).expect("open wv dsd");
        assert_eq!(reader.channels, 2, "dsd {name}: reader channels");
        assert_eq!(reader.native_rate, *rate, "dsd {name}: native rate");
        let byte_rate = rate / 8;
        assert_eq!(reader.byte_rate, byte_rate, "dsd {name}: byte rate");
        assert!(
            (reader.duration - 4096.0 / byte_rate as f64).abs() < 1e-9,
            "dsd {name}: duration {}",
            reader.duration
        );
        let mut pairs = 0usize;
        let mut pair = [0u8; 2];
        while reader.read_byte(&mut pair) {
            if *name != "64" {
                assert_eq!(pair, [0xFF, 0x00], "dsd {name}: raw DSD pair {pairs}");
            }
            pairs += 1;
        }
        assert_eq!(pairs, 4096, "dsd {name}: decoded DSD byte count");
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn wavpack_truncated_and_mutated_files_do_not_panic() {
    let fixtures: &[(&str, &[u8])] = &[
        (
            "pcm16",
            include_bytes!("../../tests/fixtures/wavpack_stereo16_multiblock.wv"),
        ),
        (
            "pcm32",
            include_bytes!("../../tests/fixtures/wavpack_stereo32.wv"),
        ),
        (
            "dsd_fast",
            include_bytes!("../../tests/fixtures/wavpack_dsd_fast.wv"),
        ),
        (
            "dsd_raw",
            include_bytes!("../../tests/fixtures/wavpack_dsd_raw.wv"),
        ),
    ];
    for (name, data) in fixtures {
        for cut in [
            0usize,
            1,
            4,
            31,
            32,
            33,
            data.len() / 4,
            data.len() / 2,
            data.len() - 1,
        ] {
            let cut = cut.min(data.len());
            let path = temp_audio_path(&format!("wv_fuzz_{name}"), "wv");
            std::fs::write(&path, &data[..cut]).expect("write truncated wv");
            if let Ok(mut src) = WavPackRawSource::open(&path) {
                let mut out = Vec::new();
                src.read(&mut out, 64);
                src.seek(0.05);
                out.clear();
                src.read(&mut out, 64);
            }
            let _ = std::fs::remove_file(&path);
        }
        let mut rng = 0x1234_5678u32;
        for round in 0..24 {
            let mut mutated = data.to_vec();
            for _ in 0..4 {
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let idx = (rng as usize) % mutated.len();
                mutated[idx] ^= 1u8 << ((rng >> 8) & 7);
            }
            let path = temp_audio_path(&format!("wv_fuzz_{name}_{round}"), "wv");
            std::fs::write(&path, &mutated).expect("write mutated wv");
            if let Ok(mut src) = WavPackRawSource::open(&path) {
                let mut out = Vec::new();
                src.read(&mut out, 256);
            }
            let _ = std::fs::remove_file(&path);
        }
    }
}

// --- WavPack hybrid (.wvc), exact integer depth and MD5 -------------------

fn raw_i32_at(raw: &[u8], raw_bits: usize, frame: usize, ch: usize, channels: usize) -> i32 {
    let bps = raw_bits / 8;
    let idx = (frame * channels + ch) * bps;
    let chunk = &raw[idx..idx + bps];
    match raw_bits {
        8 => chunk[0] as i32 - 128,
        16 => i16::from_le_bytes([chunk[0], chunk[1]]) as i32,
        24 => {
            let sign = if chunk[2] & 0x80 != 0 { 0xffu8 } else { 0x00u8 };
            i32::from_le_bytes([chunk[0], chunk[1], chunk[2], sign])
        }
        32 => i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
        _ => unreachable!(),
    }
}

fn wavpack_exact_at(
    raw: &[u8],
    raw_bits: usize,
    channels: usize,
    frame: usize,
    out_ch: usize,
) -> i32 {
    let src_ch = if channels == 1 { 0 } else { out_ch };
    let v = raw_i32_at(raw, raw_bits, frame, src_ch, channels);
    (v as u32).wrapping_shl(32 - raw_bits as u32) as i32
}

fn wavpack_write_temp_pair(
    tag: &str,
    wv: &[u8],
    wvc: &[u8],
) -> (std::path::PathBuf, std::path::PathBuf) {
    let wv_path = temp_audio_path(&format!("wv_pair_{tag}"), "wv");
    let wvc_path = wv_path.with_extension("wvc");
    std::fs::write(&wv_path, wv).expect("write wv fixture");
    std::fs::write(&wvc_path, wvc).expect("write wvc fixture");
    (wv_path, wvc_path)
}

fn tamper_wavpack_md5(data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    let mut off = 0usize;
    while off + 32 <= out.len() && &out[off..off + 4] == b"wvpk" {
        let ck = u32::from_le_bytes(out[off + 4..off + 8].try_into().unwrap()) as usize;
        let end = (off + ck + 8).min(out.len());
        let mut pos = off + 32;
        while pos + 2 <= end {
            let raw_id = out[pos];
            let mut len = (out[pos + 1] as usize) << 1;
            pos += 2;
            if raw_id & 0x80 != 0 {
                len += (out[pos] as usize) << 9;
                len += (out[pos + 1] as usize) << 17;
                pos += 2;
            }
            let mut id = raw_id & !0x80;
            if raw_id & 0x40 != 0 {
                len -= 1;
                id &= !0x40;
            }
            if id == 0x26 && len == 16 && pos + len <= out.len() {
                out[pos] ^= 0x5a;
                return out;
            }
            pos += len + (len & 1);
        }
        off = end;
    }
    panic!("WavPack MD5 metadata block not found");
}

fn wavpack_assert_hybrid_pair(
    tag: &str,
    wv: &[u8],
    wvc: &[u8],
    raw: &[u8],
    raw_bits: usize,
    channels: usize,
    rate: u32,
    expect_bits: u8,
) {
    let (wv_path, wvc_path) = wavpack_write_temp_pair(tag, wv, wvc);
    let probe = probe_wavpack(&wv_path).expect("probe hybrid pair");
    assert!(probe.hybrid, "{tag}: selected hybrid .wv path");
    assert!(probe.lossless, "{tag}: sidecar must be detected");
    let report = crate::model::scan_path(&wv_path);
    assert_eq!(report.tracks.len(), 1, "{tag}: scanner must see .wv only");
    let sidecar_report = crate::model::scan_path(&wvc_path);
    assert_eq!(sidecar_report.tracks.len(), 0, "{tag}: .wvc is not a track");
    let track = &report.tracks[0];
    assert_eq!(track.format, "WAVPACK", "{tag}");
    assert_eq!(track.sample_rate, rate, "{tag}: rate");
    assert_eq!(track.bit_depth, expect_bits, "{tag}: bit depth");
    assert_eq!(track.channels as usize, channels, "{tag}: channels");
    assert!(track.is_lossless(), "{tag}: hybrid + wvc must be lossless");

    let mut src = WavPackRawSource::open(&wv_path).expect("open hybrid lossless pair");
    assert_eq!(src.exact_bits(), Some(expect_bits), "{tag}: exact bits");
    let frames = raw.len() / ((raw_bits / 8) * channels);
    let mut exact = Vec::new();
    assert!(
        src.read_exact_i32(&mut exact, frames + 16),
        "{tag}: exact path must work"
    );
    assert_eq!(exact.len(), frames * 2, "{tag}: frame count");
    for frame in 0..frames {
        for ch in 0..2 {
            let expected = wavpack_exact_at(raw, raw_bits, channels, frame, ch);
            assert_eq!(
                exact[frame * 2 + ch],
                expected,
                "{tag}: exact frame {frame} ch {ch}"
            );
        }
    }
    assert_eq!(
        src.md5_status(),
        Md5Status::Verified,
        "{tag}: embedded MD5 must verify"
    );

    // Hybrid exact seek must return the same lossless samples.
    if frames > 200 {
        src.seek(100.25 / rate as f64);
        let mut tail = Vec::new();
        assert!(src.read_exact_i32(&mut tail, 16));
        for frame in 0..16 {
            for ch in 0..2 {
                let expected = wavpack_exact_at(raw, raw_bits, channels, 100 + frame, ch);
                assert_eq!(tail[frame * 2 + ch], expected, "{tag}: seek frame {frame}");
            }
        }
    }
    let _ = std::fs::remove_file(&wv_path);
    let _ = std::fs::remove_file(&wvc_path);
}

#[test]
fn wavpack_hybrid_with_wvc_is_lossless_exact() {
    let stereo_raw = include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid.raw");
    wavpack_assert_hybrid_pair(
        "stereo16",
        include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid_wvc.wv"),
        include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid_wvc.wvc"),
        stereo_raw,
        16,
        2,
        44_100,
        16,
    );
    wavpack_assert_hybrid_pair(
        "stereo16_cross",
        include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid_wvc_cross.wv"),
        include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid_wvc_cross.wvc"),
        stereo_raw,
        16,
        2,
        44_100,
        16,
    );
    wavpack_assert_hybrid_pair(
        "mono16",
        include_bytes!("../../tests/fixtures/wavpack_mono16_hybrid_wvc.wv"),
        include_bytes!("../../tests/fixtures/wavpack_mono16_hybrid_wvc.wvc"),
        include_bytes!("../../tests/fixtures/wavpack_mono16_hybrid.raw"),
        16,
        1,
        44_100,
        16,
    );
    wavpack_assert_hybrid_pair(
        "stereo24",
        include_bytes!("../../tests/fixtures/wavpack_stereo24_hybrid_wvc.wv"),
        include_bytes!("../../tests/fixtures/wavpack_stereo24_hybrid_wvc.wvc"),
        include_bytes!("../../tests/fixtures/wavpack_stereo24_hybrid_wvc.raw"),
        24,
        2,
        48_000,
        24,
    );
    wavpack_assert_hybrid_pair(
        "stereo32_wvx",
        include_bytes!("../../tests/fixtures/wavpack_stereo32_hybrid_wvc.wv"),
        include_bytes!("../../tests/fixtures/wavpack_stereo32_hybrid_wvc.wvc"),
        include_bytes!("../../tests/fixtures/wavpack_stereo32.raw"),
        32,
        2,
        48_000,
        32,
    );
}

#[test]
fn wavpack_hybrid_without_wvc_is_marked_lossy() {
    // Existing hybrid lossy fixture without a sidecar must be honest about it.
    let path = temp_audio_path("wv_hybrid_lossy", "wv");
    let wvc_path = path.with_extension("wvc");
    std::fs::write(
        &path,
        include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid.wv"),
    )
    .expect("write hybrid wv");
    let probe = probe_wavpack(&path).expect("probe hybrid lossy");
    assert!(probe.hybrid);
    assert!(!probe.lossless);
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1);
    let track = &report.tracks[0];
    assert_eq!(track.format, "WAVPACK");
    assert!(
        !track.is_lossless(),
        "hybrid without .wvc must not be marked lossless"
    );
    let mut src = WavPackRawSource::open(&path).expect("open hybrid lossy");
    assert_eq!(
        src.exact_bits(),
        None,
        "lossy hybrid must not advertise bit-exact bypass"
    );
    assert!(!src.read_exact_i32(&mut Vec::new(), 1));
    let mut out = Vec::new();
    src.read(&mut out, 256);
    assert_eq!(out.len(), 256 * 2, "lossy hybrid still decodes");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&wvc_path);

    // Pure lossless WavPack stays lossless.
    let pure = temp_audio_path("wv_pure_lossless", "wv");
    std::fs::write(
        &pure,
        include_bytes!("../../tests/fixtures/wavpack_tone16.wv"),
    )
    .expect("write pure wv");
    let probe = probe_wavpack(&pure).expect("probe pure lossless");
    assert!(!probe.hybrid);
    assert!(probe.lossless);
    let report = crate::model::scan_path(&pure);
    assert_eq!(report.tracks.len(), 1);
    assert!(
        report.tracks[0].is_lossless(),
        "pure lossless stays lossless"
    );
    let _ = std::fs::remove_file(&pure);
}

#[test]
fn wavpack_hybrid_corrupted_wvc_reports_error() {
    let wv_bytes = include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid_wvc.wv");
    let good_wvc = include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid_wvc.wvc");
    let mut mutated = good_wvc.to_vec();
    // Flip a byte inside the first correction block (block checksum must catch it).
    mutated[40] ^= 0x5a;
    let variants: [&[u8]; 2] = [b"truncated-correction", &mutated];
    for (idx, bad_wvc) in variants.into_iter().enumerate() {
        let (wv_path, wvc_path) =
            wavpack_write_temp_pair(&format!("corrupt_wvc_{idx}"), wv_bytes, bad_wvc);
        let probe = probe_wavpack(&wv_path).expect("probe corrupt wvc");
        assert!(probe.hybrid);
        assert!(!probe.lossless, "broken .wvc must be detected");
        let report = crate::model::scan_path(&wv_path);
        assert_eq!(report.tracks.len(), 1);
        assert!(
            !report.tracks[0].is_lossless(),
            "broken .wvc must mark the file lossy"
        );
        // Decoding must not panic and must fall back to lossy audio.
        let mut src = WavPackRawSource::open(&wv_path).expect("open hybrid with broken wvc");
        assert_eq!(src.exact_bits(), None);
        let mut out = Vec::new();
        src.read(&mut out, 256);
        assert_eq!(out.len(), 256 * 2, "fallback lossy decode produces frames");
        let _ = std::fs::remove_file(&wv_path);
        let _ = std::fs::remove_file(&wvc_path);
    }
}

#[test]
fn wavpack_hybrid_later_corrupt_wvc_falls_back_lossy() {
    let good = include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid_wvc.wvc");
    // Flip a byte in the second correction block (first block stays valid).
    let first_block_len = u32::from_le_bytes(good[4..8].try_into().unwrap()) as usize + 8;
    let mut bad = good.to_vec();
    let flip = (first_block_len + 100).min(bad.len() - 1);
    bad[flip] ^= 0x5a;
    let (wv_path, wvc_path) = wavpack_write_temp_pair(
        "corrupt_later_wvc",
        include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid_wvc.wv"),
        &bad,
    );
    let mut src = WavPackRawSource::open(&wv_path).expect("open with later corrupt wvc");
    let frames = include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid.raw").len() / 4;
    let mut out = Vec::new();
    src.read(&mut out, frames + 16);
    assert_eq!(
        out.len(),
        frames * 2,
        "later corrupt .wvc must fall back to lossy"
    );
    assert!(out.iter().all(|v| v.is_finite()));
    assert_eq!(
        src.md5_status(),
        Md5Status::NotVerified,
        "lossy fallback must not report MD5 mismatch"
    );
    let _ = std::fs::remove_file(&wv_path);
    let _ = std::fs::remove_file(&wvc_path);
}

#[test]
fn wavpack_hybrid_without_wvc_does_not_report_md5_mismatch() {
    let path = temp_audio_path("wv_hybrid_md5_no_wvc", "wv");
    let wvc_path = path.with_extension("wvc");
    std::fs::write(
        &path,
        include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid_wvc.wv"),
    )
    .expect("write hybrid wv with md5");
    let probe = probe_wavpack(&path).expect("probe hybrid md5 without wvc");
    assert!(probe.hybrid);
    assert!(!probe.lossless);
    let mut src = WavPackRawSource::open(&path).expect("open lossy hybrid with md5");
    let frames = include_bytes!("../../tests/fixtures/wavpack_stereo16_hybrid.raw").len() / 4;
    let mut out = Vec::new();
    src.read(&mut out, frames + 16);
    assert_eq!(out.len(), frames * 2);
    assert_eq!(
        src.md5_status(),
        Md5Status::NotVerified,
        "hybrid lossy without .wvc must not verify MD5 as mismatch"
    );
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&wvc_path);
}

#[test]
fn wavpack_md5_clean_mismatch_and_eight_bit_exact() {
    // 8-bit stereo WAV fixture (unsigned bytes in .raw, MD5 embedded).
    let path8 = temp_audio_path("wv_md5_8", "wv");
    std::fs::write(
        &path8,
        include_bytes!("../../tests/fixtures/wavpack_md5_8.wv"),
    )
    .expect("write wv md5 8");
    let raw8 = include_bytes!("../../tests/fixtures/wavpack_md5_8.raw");
    let report = crate::model::scan_path(&path8);
    assert_eq!(report.tracks.len(), 1);
    assert_eq!(report.tracks[0].bit_depth, 8);
    assert_eq!(report.tracks[0].channels, 2);
    assert_eq!(report.tracks[0].sample_rate, 8_000);
    assert!(report.tracks[0].is_lossless());
    let mut src8 = WavPackRawSource::open(&path8).expect("open 8-bit md5");
    assert_eq!(src8.md5_status(), Md5Status::NotVerified);
    let frames8 = raw8.len() / 2;
    let mut exact8 = Vec::new();
    assert!(src8.read_exact_i32(&mut exact8, frames8 + 8));
    assert_eq!(exact8.len(), frames8 * 2);
    for frame in 0..frames8 {
        for ch in 0..2 {
            let expected = wavpack_exact_at(raw8, 8, 2, frame, ch);
            assert_eq!(
                exact8[frame * 2 + ch],
                expected,
                "8-bit frame {frame} ch {ch}"
            );
        }
    }
    assert_eq!(src8.md5_status(), Md5Status::Verified, "8-bit MD5 verified");
    let _ = std::fs::remove_file(&path8);

    // 16-bit lossless WavPack MD5 verified via exact path.
    let path16 = temp_audio_path("wv_md5_16", "wv");
    std::fs::write(
        &path16,
        include_bytes!("../../tests/fixtures/wavpack_md5_16.wv"),
    )
    .expect("write wv md5 16");
    let raw16 = include_bytes!("../../tests/fixtures/wavpack_tone16.raw");
    let mut src16 = WavPackRawSource::open(&path16).expect("open 16-bit md5");
    assert_eq!(src16.md5_status(), Md5Status::NotVerified);
    let frames16 = raw16.len() / 4;
    let mut exact16 = Vec::new();
    assert!(src16.read_exact_i32(&mut exact16, frames16 + 8));
    assert_eq!(
        src16.md5_status(),
        Md5Status::Verified,
        "16-bit MD5 verified"
    );
    // Non-zero seek invalidates incremental MD5 verification.
    src16.seek(0.05);
    assert_eq!(src16.md5_status(), Md5Status::NotVerified);
    let _ = std::fs::remove_file(&path16);

    // Tampered embedded MD5 must be reported as Mismatch (f64 read path too).
    let tampered = tamper_wavpack_md5(include_bytes!("../../tests/fixtures/wavpack_md5_16.wv"));
    let bad_path = temp_audio_path("wv_md5_bad", "wv");
    std::fs::write(&bad_path, &tampered).expect("write tampered md5");
    let mut bad = WavPackRawSource::open(&bad_path).expect("open tampered md5");
    let mut out = Vec::new();
    bad.read(&mut out, frames16 + 8);
    assert_eq!(
        bad.md5_status(),
        Md5Status::Mismatch,
        "tampered MD5 mismatch"
    );
    let _ = std::fs::remove_file(&bad_path);
}

#[test]
fn wavpack_md5_big_endian_alt_checksum() {
    let raw_be = include_bytes!("../../tests/fixtures/wavpack_md5_be.raw");
    let path = temp_audio_path("wv_md5_be", "wv");
    std::fs::write(
        &path,
        include_bytes!("../../tests/fixtures/wavpack_md5_be.wv"),
    )
    .expect("write wv md5 be");
    let mut src = WavPackRawSource::open(&path).expect("open BE md5 wv");
    assert_eq!(src.exact_bits(), Some(16));
    let frames = raw_be.len() / 4;
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, frames + 8));
    assert_eq!(exact.len(), frames * 2);
    for frame in 0..frames {
        let l = i16::from_be_bytes([raw_be[frame * 4], raw_be[frame * 4 + 1]]) as i32;
        let r = i16::from_be_bytes([raw_be[frame * 4 + 2], raw_be[frame * 4 + 3]]) as i32;
        assert_eq!(exact[frame * 2], l << 16, "BE frame {frame} L");
        assert_eq!(exact[frame * 2 + 1], r << 16, "BE frame {frame} R");
    }
    assert_eq!(
        src.md5_status(),
        Md5Status::Verified,
        "big-endian qmode MD5 must verify (ID_ALT_MD5_CHECKSUM)"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wavpack_32bit_is_sample_exact_i32() {
    let raw = include_bytes!("../../tests/fixtures/wavpack_stereo32.raw");
    let path = temp_audio_path("wv_32_exact", "wv");
    std::fs::write(
        &path,
        include_bytes!("../../tests/fixtures/wavpack_stereo32.wv"),
    )
    .expect("write wv 32");
    let mut src = WavPackRawSource::open(&path).expect("open 32-bit wv");
    assert_eq!(src.exact_bits(), Some(32));
    let frames = raw.len() / 8;
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, frames + 8));
    assert_eq!(exact.len(), frames * 2);
    for frame in 0..frames {
        let l = i32::from_le_bytes(raw[frame * 8..frame * 8 + 4].try_into().unwrap());
        let r = i32::from_le_bytes(raw[frame * 8 + 4..frame * 8 + 8].try_into().unwrap());
        assert_eq!(exact[frame * 2], l, "32-bit L frame {frame}");
        assert_eq!(exact[frame * 2 + 1], r, "32-bit R frame {frame}");
    }
    // Check low bit survives (not quantized through f32).
    assert!(exact.iter().any(|v| (v & 1) != 0));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wavpack_all_lossless_depths_exact_i32() {
    let cases: &[(&str, &[u8], &[u8], usize, u8, usize, u32)] = &[
        (
            "8",
            include_bytes!("../../tests/fixtures/wavpack_md5_8.wv"),
            include_bytes!("../../tests/fixtures/wavpack_md5_8.raw"),
            8,
            8,
            2,
            8_000,
        ),
        (
            "16",
            include_bytes!("../../tests/fixtures/wavpack_tone16.wv"),
            include_bytes!("../../tests/fixtures/wavpack_tone16.raw"),
            16,
            16,
            2,
            48_000,
        ),
        (
            "20",
            include_bytes!("../../tests/fixtures/wavpack_mono20.wv"),
            include_bytes!("../../tests/fixtures/wavpack_mono20.raw"),
            24,
            20,
            1,
            48_000,
        ),
        (
            "24",
            include_bytes!("../../tests/fixtures/wavpack_tone24.wv"),
            include_bytes!("../../tests/fixtures/wavpack_tone24.raw"),
            24,
            24,
            2,
            96_000,
        ),
        (
            "32",
            include_bytes!("../../tests/fixtures/wavpack_stereo32.wv"),
            include_bytes!("../../tests/fixtures/wavpack_stereo32.raw"),
            32,
            32,
            2,
            48_000,
        ),
    ];
    for (name, wv, raw, raw_bits, expect_bits, channels, rate) in cases {
        let path = temp_audio_path(&format!("wv_depth_{name}"), "wv");
        std::fs::write(&path, wv).expect("write wv depth");
        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1, "{name}");
        assert_eq!(report.tracks[0].bit_depth, *expect_bits, "{name}");
        assert_eq!(report.tracks[0].sample_rate, *rate, "{name}");
        let mut src = WavPackRawSource::open(&path).expect("open wv depth");
        assert_eq!(src.exact_bits(), Some(*expect_bits), "{name}");
        let frames = raw.len() / ((raw_bits / 8) * channels);
        let mut exact = Vec::new();
        assert!(src.read_exact_i32(&mut exact, frames + 8), "{name}");
        assert_eq!(exact.len(), frames * 2, "{name}");
        for frame in 0..frames {
            for ch in 0..2 {
                let expected = wavpack_exact_at(raw, *raw_bits, *channels, frame, ch);
                assert_eq!(
                    exact[frame * 2 + ch],
                    expected,
                    "{name}: frame {frame} ch {ch}"
                );
            }
        }
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn wavpack_float_exact_f32() {
    let raw = include_bytes!("../../tests/fixtures/wavpack_float.raw");
    let path = temp_audio_path("wv_float_exact", "wv");
    std::fs::write(
        &path,
        include_bytes!("../../tests/fixtures/wavpack_float.wv"),
    )
    .expect("write wv float");
    let mut src = WavPackRawSource::open(&path).expect("open float wv");
    assert_eq!(src.exact_bits(), None);
    let frames = raw.len() / 8;
    let mut out = Vec::new();
    src.read(&mut out, frames + 8);
    assert_eq!(out.len(), frames * 2);
    for frame in 0..frames {
        for ch in 0..2 {
            let bits = u32::from_le_bytes(
                raw[frame * 8 + ch * 4..frame * 8 + ch * 4 + 4]
                    .try_into()
                    .unwrap(),
            );
            let expected = f32::from_bits(bits) as f64;
            assert_eq!(
                out[frame * 2 + ch].to_bits(),
                expected.to_bits(),
                "float frame {frame} ch {ch}"
            );
        }
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wavpack_seek_exact_i32() {
    let raw = include_bytes!("../../tests/fixtures/wavpack_stereo32.raw");
    let path = temp_audio_path("wv_seek_exact", "wv");
    std::fs::write(
        &path,
        include_bytes!("../../tests/fixtures/wavpack_stereo32.wv"),
    )
    .expect("write wv seek");
    let mut src = WavPackRawSource::open(&path).expect("open wv seek");
    let rate = 48_000u32;
    let frames = raw.len() / 8;
    for target in [0usize, 1, 127, 511, 512, 1024, frames - 16] {
        src.seek((target as f64 + 0.25) / rate as f64);
        let mut exact = Vec::new();
        assert!(src.read_exact_i32(&mut exact, 16));
        assert_eq!(exact.len(), 16 * 2, "seek target {target}");
        for frame in 0..16 {
            for ch in 0..2 {
                let expected = wavpack_exact_at(raw, 32, 2, target + frame, ch);
                assert_eq!(
                    exact[frame * 2 + ch],
                    expected,
                    "seek {target} frame {frame} ch {ch}"
                );
            }
        }
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wavpack_multichannel_channel_masks_quad_and_five0() {
    let cases: &[(&str, &[u8], &[u8], u32)] = &[
        (
            "quad",
            include_bytes!("../../tests/fixtures/wavpack_quad.wv"),
            include_bytes!("../../tests/fixtures/wavpack_quad.raw"),
            0x33,
        ),
        (
            "five0",
            include_bytes!("../../tests/fixtures/wavpack_five0.wv"),
            include_bytes!("../../tests/fixtures/wavpack_five0.raw"),
            0x37,
        ),
    ];
    let c = 0.707_106_781_186_547_5f64;
    for (name, wv, raw, mask) in cases {
        let path = temp_audio_path(&format!("wv_mask_{name}"), "wv");
        std::fs::write(&path, wv).expect("write mask wv");
        let channels = mask.count_ones() as usize;
        let frames = raw.len() / (channels * 2);
        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1, "{name}");
        assert_eq!(report.tracks[0].channels as usize, channels, "{name}");
        let mut src = WavPackRawSource::open(&path).expect("open mask wv");
        assert_eq!(src.exact_bits(), None, "{name}");
        let mut out = Vec::new();
        src.read(&mut out, frames);
        assert_eq!(out.len(), frames * 2, "{name}");
        let sample = |frame: usize, ch: usize| -> f64 {
            raw_i32_at(raw, 16, frame, ch, channels) as f64 / 32768.0
        };
        for frame in 0..frames {
            let (mut l, mut r) = (0.0f64, 0.0f64);
            let mut idx = 0usize;
            for bit in 0..18u32 {
                if mask & (1 << bit) == 0 {
                    continue;
                }
                let v = sample(frame, idx);
                idx += 1;
                match bit {
                    0 => l += v,
                    1 => r += v,
                    2 => {
                        l += c * v;
                        r += c * v;
                    }
                    4 | 9 => l += c * v,
                    5 | 10 => r += c * v,
                    _ => {}
                }
            }
            let l = l.clamp(-1.0, 1.0);
            let r = r.clamp(-1.0, 1.0);
            assert_eq!(out[frame * 2], l, "{name}: L frame {frame}");
            assert_eq!(out[frame * 2 + 1], r, "{name}: R frame {frame}");
        }
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn wavpack_multichannel_51_downmix() {
    let raw = include_bytes!("../../tests/fixtures/wavpack_multi6.raw");
    let path = temp_audio_path("wv_multi6_downmix", "wv");
    std::fs::write(
        &path,
        include_bytes!("../../tests/fixtures/wavpack_multi6.wv"),
    )
    .expect("write wv multi6");
    let mut src = WavPackRawSource::open(&path).expect("open multi6");
    assert_eq!(src.exact_bits(), None);
    let frames = raw.len() / 12;
    let mut out = Vec::new();
    src.read(&mut out, frames);
    assert_eq!(out.len(), frames * 2);
    let c = 0.707_106_781_186_547_5f64;
    let norm = |frame: usize, ch: usize| raw_i32_at(raw, 16, frame, ch, 6) as f64 / 32768.0;
    for frame in 0..frames {
        let l = (norm(frame, 0) + c * norm(frame, 2) + c * norm(frame, 4)).clamp(-1.0, 1.0);
        let r = (norm(frame, 1) + c * norm(frame, 2) + c * norm(frame, 5)).clamp(-1.0, 1.0);
        assert_eq!(out[frame * 2], l, "5.1 L frame {frame}");
        assert_eq!(out[frame * 2 + 1], r, "5.1 R frame {frame}");
    }
    // LFE-only content must not leak into the mix.
    let lfe_idx = |frame: usize| raw_i32_at(raw, 16, frame, 3, 6);
    let near = (0..frames)
        .filter(|&f| {
            let l = out[f * 2] - (norm(f, 0) + c * norm(f, 2) + c * norm(f, 4)).clamp(-1.0, 1.0);
            let r =
                out[f * 2 + 1] - (norm(f, 1) + c * norm(f, 2) + c * norm(f, 5)).clamp(-1.0, 1.0);
            l == 0.0 && r == 0.0 && lfe_idx(f) != 0
        })
        .count();
    assert_eq!(near, frames, "LFE is ignored in BS.775 downmix");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn ds_format_detection_and_dop_word_packing() {
    let path = temp_audio_path("garbage", "dsf");
    std::fs::write(&path, b"not a dsd stream").expect("write garbage");
    assert!(DsdFileReader::open(&path).is_err());
    let _ = std::fs::remove_file(&path);

    // 0xFA marker + payload 0x12 0x34 -> 24-bit word 0xFA1234.
    let f = dop_word_f32(true, [0x12, 0x34]);
    let back = (f * 8_388_608.0) as i32;
    let word = (back as u32) & 0x00FF_FFFF;
    assert_eq!(word, 0x00FA_1234);
    let f2 = dop_word_f32(false, [0x69, 0x96]);
    let back2 = (f2 * 8_388_608.0) as i32;
    let word2 = (back2 as u32) & 0x00FF_FFFF;
    assert_eq!(word2, 0x0005_6996);
}

#[test]
#[ignore = "requires a working system audio output device"]
fn dsd_engine_pcm_and_dop_fallback_smoke() {
    let path = temp_audio_path("engine", "dsf");
    write_test_dsf(&path);
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1);
    let track = &report.tracks[0];
    assert_eq!(track.format, "DSD64");
    let dev_idx = list_output_devices()
        .iter()
        .position(|d| !d.is_direct())
        .or(Some(0));
    // Real DSF decoding to PCM through the output device.
    let engine = AudioEngine::start(
        track,
        dev_idx,
        0.0,
        0.5,
        EqSettings::default(),
        true,
        true,
        DsdMode::Pcm,
        DsdPcmRatio::X16,
    )
    .expect("open output for DSD PCM");
    println!("dsd pcm info: {:?}", engine.info());
    std::thread::sleep(std::time::Duration::from_millis(400));
    let pos = engine.position_secs();
    println!("dsd pcm position: {pos}");
    assert!(pos > 0.01, "DSD PCM position did not advance: {pos}");
    drop(engine);
    // DoP request must either open a DoP stream or fall back to PCM cleanly.
    let engine = AudioEngine::start(
        track,
        dev_idx,
        0.0,
        0.5,
        EqSettings::default(),
        true,
        true,
        DsdMode::Dop,
        DsdPcmRatio::X16,
    )
    .expect("open output for DSD DoP or fallback");
    println!("dsd dop info: {:?}", engine.info());
    std::thread::sleep(std::time::Duration::from_millis(300));
    let pos2 = engine.position_secs();
    println!("dsd dop position: {pos2}");
    assert!(
        pos2 > 0.01,
        "DSD DoP/fallback position did not advance: {pos2}"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
#[ignore = "set SHOAL_TEST_MEDIA to a folder or audio file and run manually"]
fn real_media_library_scan_decode_and_play_smoke() {
    let media =
        crate::env_first(&["SHOAL_TEST_MEDIA", "PLAYCRAFT_TEST_MEDIA"]).expect("SHOAL_TEST_MEDIA");
    let report = crate::model::scan_path(Path::new(&media));
    println!(
        "scan: files={} skipped={} dsd={} from_dirs={} tracks={}",
        report.scanned_files,
        report.skipped_files,
        report.dsd_found,
        report.from_dirs,
        report.tracks.len()
    );
    assert!(!report.tracks.is_empty(), "scan found no tracks in {media}");

    for track in &report.tracks {
        let file = track.path.as_ref().expect("scanned track path");
        println!(
            "track: {:?} / {:?} / {:?} | {} {} Hz {} bit {} ch {:.2}s | hires={} dsd={}",
            track.title,
            track.artist,
            track.album,
            track.format,
            track.sample_rate,
            track.bit_depth,
            track.channels,
            track.duration,
            track.is_hires(),
            track.is_dsd()
        );
        if track.is_dsd() {
            let mut pcm = DsdRawSource::open(file, DsdPcmRatio::X16).expect("open DSD PCM decoder");
            assert_eq!(pcm.sample_rate(), track.sample_rate / 16);
            let seek_to = (track.duration * 0.2).min(10.0);
            pcm.seek(seek_to);
            let mut out = Vec::new();
            pcm.read(&mut out, 4096);
            assert_eq!(out.len(), 8192, "DSD PCM decoder produced no audio");
            assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
            assert!(
                out.iter().any(|s| s.abs() > 0.002),
                "decoded DSD section is silent"
            );
            let mut dop = DsdDopSource::open(file).expect("open DSD DoP source");
            assert_eq!(dop.sample_rate, track.sample_rate / 16);
            dop.seek(seek_to);
            let mut payload = [[0u8; 2]; 2];
            assert!(dop.read_frame(&mut payload));
        } else {
            let mut pcm = SymphoniaRawSource::open(file, track.duration, track.sample_rate)
                .expect("open PCM decoder");
            let seek_to = (track.duration * 0.2).min(10.0);
            pcm.seek(seek_to);
            let mut out = Vec::new();
            pcm.read(&mut out, 4096);
            assert!(!out.is_empty(), "PCM decoder produced no audio");
            assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
            assert!(
                out.iter().any(|s| s.abs() > 0.002),
                "decoded PCM section is silent"
            );
        }
    }

    // Exercise the real device with the first DSD track (or the first track).
    let target = report
        .tracks
        .iter()
        .find(|t| t.is_dsd())
        .unwrap_or(&report.tracks[0]);
    let dev_idx = list_output_devices()
        .iter()
        .position(|d| !d.is_direct())
        .or(Some(0));
    let start = (target.duration * 0.2).min(10.0);
    let modes: &[DsdMode] = if target.is_dsd() {
        &[DsdMode::Dop, DsdMode::Pcm]
    } else {
        &[DsdMode::Pcm]
    };
    for mode in modes {
        let engine = AudioEngine::start(
            target,
            dev_idx,
            start,
            0.1,
            EqSettings::default(),
            true,
            true,
            *mode,
            DsdPcmRatio::X16,
        )
        .expect("open output for real media");
        println!("real media output ({mode:?}): {:?}", engine.info());
        std::thread::sleep(std::time::Duration::from_millis(350));
        let pos = engine.position_secs();
        println!("real media position after 350ms: {pos}");
        assert!(
            pos > start + 0.02,
            "real media playback did not advance from {start}: {pos}"
        );
    }

    // Probe a direct hardware device when one is present. On a desktop
    // where PipeWire already owns it, opening may legitimately fail and the
    // app falls back to the normal output; that is not a test failure.
    let native_target = report
        .tracks
        .iter()
        .find(|t| !t.is_dsd() && t.is_hires())
        .unwrap_or(target);
    if let Some((idx, dev)) = list_output_devices()
        .iter()
        .enumerate()
        .find(|(_, d)| d.is_direct())
    {
        match AudioEngine::start(
            native_target,
            Some(idx),
            start,
            0.05,
            EqSettings::default(),
            true,
            true,
            DsdMode::Pcm,
            DsdPcmRatio::X16,
        ) {
            Ok(engine) => {
                println!(
                    "native output {} with {}: {:?}",
                    dev.display_name,
                    native_target.format,
                    engine.info()
                );
                std::thread::sleep(std::time::Duration::from_millis(300));
                let pos = engine.position_secs();
                println!("native output position after 300ms: {pos}");
                assert!(
                    pos > start + 0.02,
                    "native output did not advance from {start}: {pos}"
                );
            }
            Err(err) => {
                println!(
                    "native output {} could not open (expected if busy): {err}",
                    dev.display_name
                );
            }
        }
    }
}

#[test]
#[ignore = "prints output devices for manual diagnostics"]
fn print_output_devices() {
    for (i, d) in list_output_devices().iter().enumerate() {
        println!(
            "{i}: host={} native={} default={} raw={:?} display={:?}",
            d.host_id,
            d.is_direct(),
            d.is_default,
            d.raw_name,
            d.display_name
        );
    }
    let host = cpal::default_host();
    if let Ok(devs) = host.output_devices() {
        for (i, d) in devs.enumerate() {
            println!(
                "cpal {i}: name={:?} id={:?}",
                d.to_string(),
                d.id().map(|id| id.to_string())
            );
        }
    }
}

// --- DSP chain, PEQ superposition, R128, crossfeed ---------------------

struct ToneSource {
    sr: u32,
    frames: u64,
    pos: u64,
    freq: f32,
    amp: f32,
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
    let mut chain = super::dsp::chain::DspChain::new(sr);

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
    let mut flat_chain = super::dsp::chain::DspChain::new(sr);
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
        super::loudness::analyze_raw(&mut src).expect("analyze")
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

struct ExactIntSource {
    rate: u32,
    samples: Vec<[i32; 2]>,
    pos: usize,
    bits: u8,
}

impl ExactIntSource {
    fn new(rate: u32, bits: u8, samples: &[[i32; 2]]) -> Self {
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

// --- WAV / RF64 / BWF / Wave64 container ---------------------------------

fn wav_fmt_payload(
    tag: u16,
    channels: u16,
    rate: u32,
    bits: u16,
    valid_bits: u16,
    block_align: u16,
    channel_mask: u32,
    extensible: bool,
) -> Vec<u8> {
    let byte_rate = rate.saturating_mul(u32::from(block_align));
    let mut out = Vec::new();
    let base_tag = if extensible { 0xfffe } else { tag };
    out.extend_from_slice(&base_tag.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    if extensible {
        out.extend_from_slice(&22u16.to_le_bytes());
        out.extend_from_slice(&valid_bits.to_le_bytes());
        out.extend_from_slice(&channel_mask.to_le_bytes());
        out.extend_from_slice(&(tag as u32).to_le_bytes());
        out.extend_from_slice(&[0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]);
    }
    out
}

fn build_riff_wav(chunks: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(b"WAVE");
    for (id, payload) in chunks {
        body.extend_from_slice(id);
        body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        body.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            body.push(0);
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

fn pcm16_wav_bytes(channels: u16, rate: u32, frames: &[[i16; 2]]) -> Vec<u8> {
    let block_align = channels * 2;
    let fmt = wav_fmt_payload(1, channels, rate, 16, 16, block_align, 0, false);
    let mut data = Vec::new();
    for frame in frames {
        for &sample in frame.iter().take(channels as usize) {
            data.extend_from_slice(&sample.to_le_bytes());
        }
    }
    build_riff_wav(&[(*b"fmt ", fmt), (*b"data", data)])
}

fn write_temp_file(tag: &str, ext: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = temp_audio_path(tag, ext);
    std::fs::write(&path, bytes).expect("write temp file");
    path
}

#[test]
fn wav_pcm_16_24_32_int_sample_exact() {
    // 16-bit stereo.
    let frames16: [[i16; 2]; 4] = [
        [i16::MIN, -1],
        [0, i16::MAX],
        [1234, -4321],
        [i16::MIN + 1, i16::MAX - 1],
    ];
    let path = write_temp_file("wav16", "wav", &pcm16_wav_bytes(2, 48_000, &frames16));
    let info = crate::audio::formats::wav::probe_wav(&path).expect("probe wav16");
    assert_eq!(info.sample_rate, 48_000);
    assert_eq!(info.channels, 2);
    assert_eq!(info.bits_per_sample, 16);
    assert_eq!(info.valid_bits, 16);
    assert!(info.is_lossless && !info.is_float);
    assert_eq!(info.layout, ChannelLayout::Stereo);
    let mut src = super::formats::wav::WavRawSource::open(&path).expect("open wav16");
    assert_eq!(src.exact_bits(), Some(16));
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 8));
    let expected16: Vec<i32> = frames16
        .iter()
        .flat_map(|f| [(f[0] as i32) << 16, (f[1] as i32) << 16])
        .collect();
    assert_eq!(exact, expected16);
    src.seek(0.0);
    let mut f64_out = Vec::new();
    src.read(&mut f64_out, 8);
    assert_eq!(f64_out.len(), 8);
    for (got, exp) in f64_out.iter().zip(expected16.iter()) {
        assert_eq!(*got, *exp as f64 / 2_147_483_648.0);
    }
    let _ = std::fs::remove_file(&path);

    // 8-bit unsigned mono.
    let data8 = vec![0x80u8, 0x00, 0xFF, 0xC0];
    let fmt8 = wav_fmt_payload(1, 1, 44_100, 8, 8, 1, 0, false);
    let path = write_temp_file(
        "wav8",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt8), (*b"data", data8)]),
    );
    let mut src = super::formats::wav::WavRawSource::open(&path).expect("open wav8");
    assert_eq!(src.exact_bits(), Some(8));
    let mut exact8 = Vec::new();
    assert!(src.read_exact_i32(&mut exact8, 10));
    assert_eq!(
        exact8,
        vec![
            0,
            0,
            i32::MIN,
            i32::MIN,
            0x7F00_0000,
            0x7F00_0000,
            0x4000_0000,
            0x4000_0000,
        ]
    );
    let _ = std::fs::remove_file(&path);

    // 24-bit packed stereo.
    let frames24: [[i32; 2]; 4] = [
        [-8_388_608, 8_388_607],
        [-1, 1],
        [0x12_3456, -0x12_3456],
        [0, -2],
    ];
    let fmt24 = wav_fmt_payload(1, 2, 96_000, 24, 24, 6, 0, false);
    let mut data24 = Vec::new();
    for frame in frames24 {
        for v in frame {
            let u = v as u32;
            data24.extend_from_slice(&[u as u8, (u >> 8) as u8, (u >> 16) as u8]);
        }
    }
    let path = write_temp_file(
        "wav24",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt24), (*b"data", data24)]),
    );
    let mut src = super::formats::wav::WavRawSource::open(&path).expect("open wav24");
    assert_eq!(src.sample_rate(), 96_000);
    assert_eq!(src.exact_bits(), Some(24));
    let mut exact24 = Vec::new();
    assert!(src.read_exact_i32(&mut exact24, 10));
    let expected24: Vec<i32> = frames24
        .iter()
        .flat_map(|f| [((f[0] as u32) << 8) as i32, ((f[1] as u32) << 8) as i32])
        .collect();
    assert_eq!(exact24, expected24);
    src.seek(0.0);
    let mut f64_24 = Vec::new();
    src.read(&mut f64_24, 10);
    for (got, exp) in f64_24.iter().zip(expected24.iter()) {
        assert_eq!(*got, *exp as f64 / 2_147_483_648.0);
    }
    let _ = std::fs::remove_file(&path);

    // 32-bit stereo including values whose low bits are significant.
    let frames32: [[i32; 2]; 4] = [
        [0x7FFF_FF01, -0x7FFF_FF01],
        [1, i32::MIN],
        [-1, 0x1234_5678],
        [0, -0x1234_5678],
    ];
    let fmt32 = wav_fmt_payload(1, 2, 192_000, 32, 32, 8, 0, false);
    let mut data32 = Vec::new();
    for frame in frames32 {
        for v in frame {
            data32.extend_from_slice(&v.to_le_bytes());
        }
    }
    let path = write_temp_file(
        "wav32",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt32), (*b"data", data32)]),
    );
    let mut src = super::formats::wav::WavRawSource::open(&path).expect("open wav32");
    assert_eq!(src.exact_bits(), Some(32));
    let mut exact32 = Vec::new();
    assert!(src.read_exact_i32(&mut exact32, 8));
    let expected32: Vec<i32> = frames32.iter().flat_map(|f| [f[0], f[1]]).collect();
    assert_eq!(exact32, expected32);
    src.seek(0.0);
    let mut f64_32 = Vec::new();
    src.read(&mut f64_32, 8);
    for (got, exp) in f64_32.iter().zip(expected32.iter()) {
        assert_eq!(*got, *exp as f64 / 2_147_483_648.0);
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_24_in_32_valid_bits_are_not_scaled() {
    let raw = [
        [0x1234_5600i32, -0x1234_5600i32],
        [0x7FFF_FF00, -0x7FFF_FF00],
        [0x0000_0100, -0x0000_0100],
        [0, 0],
    ];
    let fmt = wav_fmt_payload(1, 2, 192_000, 32, 24, 8, 0x3, true);
    let mut data = Vec::new();
    for frame in raw {
        for v in frame {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    let path = write_temp_file(
        "wav_24in32",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt), (*b"data", data)]),
    );
    let info = crate::audio::formats::wav::probe_wav(&path).expect("probe 24-in-32");
    assert_eq!(info.bits_per_sample, 32);
    assert_eq!(info.valid_bits, 24);
    assert_eq!(info.channel_mask, 0x3);
    assert!(info.is_lossless);
    let mut src = super::formats::wav::WavRawSource::open(&path).expect("open 24-in-32");
    assert_eq!(src.exact_bits(), Some(24));
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 8));
    assert_eq!(
        exact,
        raw.iter().flat_map(|f| [f[0], f[1]]).collect::<Vec<_>>()
    );
    src.seek(0.0);
    let mut f64_out = Vec::new();
    src.read(&mut f64_out, 8);
    for (i, frame) in raw.iter().enumerate() {
        assert_eq!(f64_out[i * 2], frame[0] as f64 / 2_147_483_648.0);
        assert_eq!(f64_out[i * 2 + 1], frame[1] as f64 / 2_147_483_648.0);
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_float32_float64_preserves_bits() {
    let f32_values: [[f32; 2]; 4] = [
        [0.0, -0.0],
        [1.0, -0.5],
        [1.0e-30, 123.456_79],
        [f32::MIN_POSITIVE, -f32::MIN_POSITIVE],
    ];
    let fmt32 = wav_fmt_payload(3, 2, 96_000, 32, 32, 8, 0, false);
    let mut data32 = Vec::new();
    for frame in f32_values {
        for v in frame {
            data32.extend_from_slice(&v.to_le_bytes());
        }
    }
    let path = write_temp_file(
        "wav_f32",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt32), (*b"data", data32)]),
    );
    let mut src = super::formats::wav::WavRawSource::open(&path).expect("open float32");
    assert_eq!(src.exact_bits(), None);
    let mut out = Vec::new();
    src.read(&mut out, 8);
    for (i, frame) in f32_values.iter().enumerate() {
        assert_eq!((out[i * 2] as f32).to_bits(), frame[0].to_bits());
        assert_eq!((out[i * 2 + 1] as f32).to_bits(), frame[1].to_bits());
    }
    assert!(!src.read_exact_i32(&mut Vec::new(), 1));
    let _ = std::fs::remove_file(&path);

    let f64_values: [[f64; 2]; 3] = [
        [1.234_567_890_123_456_7, -0.000_000_000_000_000_123],
        [f64::MIN_POSITIVE, f64::MAX],
        [0.0, -0.0],
    ];
    let fmt64 = wav_fmt_payload(3, 2, 192_000, 64, 64, 16, 0x3, true);
    let mut data64 = Vec::new();
    for frame in f64_values {
        for v in frame {
            data64.extend_from_slice(&v.to_le_bytes());
        }
    }
    let path = write_temp_file(
        "wav_f64",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt64), (*b"data", data64)]),
    );
    let info = crate::audio::formats::wav::probe_wav(&path).expect("probe float64");
    assert!(info.is_float && info.is_lossless);
    assert_eq!(info.valid_bits, 64);
    let mut src = super::formats::wav::WavRawSource::open(&path).expect("open float64");
    let mut out = Vec::new();
    src.read(&mut out, 8);
    for (i, frame) in f64_values.iter().enumerate() {
        assert_eq!(out[i * 2].to_bits(), frame[0].to_bits());
        assert_eq!(out[i * 2 + 1].to_bits(), frame[1].to_bits());
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wave_extensible_uses_valid_bits_and_channel_mask() {
    let c = 0.707_106_781_186_547_5;
    let raw = [
        1000i32 << 8,
        2000 << 8,
        3000 << 8,
        9000 << 8,
        5000 << 8,
        6000 << 8,
    ];
    let fmt = wav_fmt_payload(1, 6, 48_000, 32, 24, 24, 0x3f, true);
    let mut data = Vec::new();
    for v in raw {
        data.extend_from_slice(&v.to_le_bytes());
    }
    let path = write_temp_file(
        "wav_ext51",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt), (*b"data", data)]),
    );
    let info = crate::audio::formats::wav::probe_wav(&path).expect("probe ext 5.1");
    assert_eq!(info.channels, 6);
    assert_eq!(info.bits_per_sample, 32);
    assert_eq!(info.valid_bits, 24);
    assert_eq!(info.channel_mask, 0x3f);
    assert_eq!(info.layout, ChannelLayout::Layout51);
    assert!(info.is_lossless && !info.is_float);
    let mut src = super::formats::wav::WavRawSource::open(&path).expect("open ext 5.1");
    assert_eq!(src.exact_bits(), None);
    assert!(!src.read_exact_i32(&mut Vec::new(), 1));
    let mut out = Vec::new();
    src.read(&mut out, 1);
    assert_eq!(out.len(), 2);
    let n = |v: i32| v as f64 / 2_147_483_648.0;
    let exp_l = n(raw[0]) + c * n(raw[2]) + c * n(raw[4]);
    let exp_r = n(raw[1]) + c * n(raw[2]) + c * n(raw[5]);
    assert!((out[0] - exp_l).abs() < 1e-12, "L {} vs {}", out[0], exp_l);
    assert!((out[1] - exp_r).abs() < 1e-12, "R {} vs {}", out[1], exp_r);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_adpcm_is_not_lossless() {
    for (tag, bits, block_align) in [(2u16, 4u16, 256u16), (6, 8, 1), (7, 8, 1)] {
        let fmt = wav_fmt_payload(tag, 2, 44_100, bits, bits, block_align, 0, false);
        let data = vec![0u8; block_align as usize];
        let path = write_temp_file(
            &format!("wav_codec_{tag}"),
            "wav",
            &build_riff_wav(&[(*b"fmt ", fmt), (*b"data", data)]),
        );
        let info = crate::audio::formats::wav::probe_wav(&path).expect("probe compressed wav");
        assert!(!info.is_lossless, "tag {tag} must not be lossless");
        assert!(!info.is_float);
        assert!(super::formats::wav::WavRawSource::open(&path).is_err());
        let report = crate::model::scan_path(&path);
        assert_eq!(
            report.tracks.len(),
            1,
            "scanner should still index ADPCM WAV"
        );
        assert_eq!(report.tracks[0].format, "WAV");
        assert!(
            !report.tracks[0].is_lossless(),
            "tag {tag} track must be lossy"
        );
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn rf64_ds64_sizes_and_seek() {
    let block_align = 4u32;
    let sample_rate = 48_000u32;
    let data_size = 4_300_000_000u64;
    let frames = data_size / block_align as u64;
    let ds64_len = 28u64;
    let fmt = wav_fmt_payload(1, 2, sample_rate, 16, 16, block_align as u16, 0, false);
    let header_len = 12 + 8 + ds64_len + 8 + fmt.len() as u64 + 8;
    let data_offset = header_len;
    let total_len = data_offset + data_size;
    let mut ds64 = Vec::new();
    ds64.extend_from_slice(&total_len.to_le_bytes());
    ds64.extend_from_slice(&data_size.to_le_bytes());
    ds64.extend_from_slice(&frames.to_le_bytes());
    ds64.extend_from_slice(&0u32.to_le_bytes());

    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RF64");
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"ds64");
    bytes.extend_from_slice(&(ds64_len as u32).to_le_bytes());
    bytes.extend_from_slice(&ds64);
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&fmt);
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    let first_frames: [[i16; 2]; 3] = [[100, -100], [200, -200], [300, -300]];
    for frame in first_frames {
        bytes.extend_from_slice(&frame[0].to_le_bytes());
        bytes.extend_from_slice(&frame[1].to_le_bytes());
    }
    assert_eq!(bytes.len() as u64, data_offset + 12);
    let path = write_temp_file("rf64_sparse", "rf64", &bytes);
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open sparse rf64");
    file.set_len(total_len).expect("set sparse rf64 length");
    drop(file);

    let info = crate::audio::formats::wav::probe_wav(&path).expect("probe rf64");
    assert_eq!(info.sample_rate, sample_rate);
    assert_eq!(info.channels, 2);
    assert_eq!(info.bits_per_sample, 16);
    assert_eq!(info.data_offset, data_offset);
    assert_eq!(info.data_len, data_size);
    assert!(
        (info.duration - frames as f64 / sample_rate as f64).abs() < 1e-6,
        "duration {}",
        info.duration
    );
    let mut src = super::formats::wav::WavRawSource::open(&path).expect("open rf64");
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 3));
    let expected: Vec<i32> = first_frames
        .iter()
        .flat_map(|f| [(f[0] as i32) << 16, (f[1] as i32) << 16])
        .collect();
    assert_eq!(exact, expected);
    // Seek near the end of the >4 GB data chunk and read sparse silence.
    let target_frame = frames - 4;
    src.seek(target_frame as f64 / sample_rate as f64);
    let mut tail = Vec::new();
    src.read(&mut tail, 8);
    assert_eq!(tail.len(), 8);
    assert!(tail.iter().all(|v| *v == 0.0));
    src.seek(0.0);
    let mut again = Vec::new();
    src.read(&mut again, 3);
    assert_eq!(again.len(), 6);
    assert_eq!(again[0], expected[0] as f64 / 2_147_483_648.0);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_bwf_bext_and_scanner_family() {
    let frames = [[100i16, -100i16], [200, -200]];
    let fmt = wav_fmt_payload(1, 2, 48_000, 16, 16, 4, 0, false);
    let mut bext = vec![0u8; 602];
    bext[..20].copy_from_slice(b"BWF Test Description");
    bext[256..261].copy_from_slice(b"Shoal");
    bext[288..294].copy_from_slice(b"REF001");
    bext[320..330].copy_from_slice(b"2026-12-30");
    bext[330..338].copy_from_slice(b"12:34:56");
    bext[338..342].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    bext[342..346].copy_from_slice(&1u32.to_le_bytes());
    let mut data = Vec::new();
    for frame in frames {
        data.extend_from_slice(&frame[0].to_le_bytes());
        data.extend_from_slice(&frame[1].to_le_bytes());
    }
    let bytes = build_riff_wav(&[(*b"bext", bext), (*b"fmt ", fmt), (*b"data", data)]);
    let path = write_temp_file("bwf_test", "bwf", &bytes);
    let info = crate::audio::formats::wav::probe_wav(&path).expect("probe bwf");
    let bext_info = info.bext.expect("bext metadata");
    assert_eq!(bext_info.description, "BWF Test Description");
    assert_eq!(bext_info.originator, "Shoal");
    assert_eq!(bext_info.originator_reference, "REF001");
    assert_eq!(bext_info.origination_date, "2026-12-30");
    assert_eq!(bext_info.origination_time, "12:34:56");
    assert_eq!(bext_info.time_reference, (1u64 << 32) | 0x1234_5678);
    let mut src = super::formats::wav::WavRawSource::open(&path).expect("open bwf");
    let mut out = Vec::new();
    src.read(&mut out, 2);
    assert_eq!(out.len(), 4);
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1);
    assert_eq!(report.tracks[0].format, "WAV");
    assert!(report.tracks[0].is_lossless());
    assert_eq!(report.tracks[0].sample_rate, 48_000);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wave64_reads_64bit_chunks_and_exact_pcm() {
    let guid_riff: [u8; 16] = [
        0x72, 0x69, 0x66, 0x66, 0x2e, 0x91, 0xcf, 0x11, 0xa5, 0xd6, 0x28, 0xdb, 0x04, 0xc1, 0x00,
        0x00,
    ];
    let guid_wave: [u8; 16] = [
        0x77, 0x61, 0x76, 0x65, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb,
        0x8a,
    ];
    let guid_fmt: [u8; 16] = [
        0x66, 0x6d, 0x74, 0x20, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb,
        0x8a,
    ];
    let guid_data: [u8; 16] = [
        0x64, 0x61, 0x74, 0x61, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb,
        0x8a,
    ];
    fn w64_chunk(out: &mut Vec<u8>, guid: &[u8; 16], payload: &[u8]) {
        out.extend_from_slice(guid);
        out.extend_from_slice(&(24u64 + payload.len() as u64).to_le_bytes());
        out.extend_from_slice(payload);
        while out.len() % 8 != 0 {
            out.push(0);
        }
    }
    let frames = [
        [1000i16, -1000i16],
        [2000, -2000],
        [3000, -3000],
        [4000, -4000],
    ];
    let fmt = wav_fmt_payload(1, 2, 192_000, 16, 16, 4, 0, false);
    let mut data = Vec::new();
    for frame in frames {
        data.extend_from_slice(&frame[0].to_le_bytes());
        data.extend_from_slice(&frame[1].to_le_bytes());
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&guid_riff);
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(&guid_wave);
    w64_chunk(&mut bytes, &guid_fmt, &fmt);
    w64_chunk(&mut bytes, &guid_data, &data);
    let total = bytes.len() as u64;
    bytes[16..24].copy_from_slice(&total.to_le_bytes());
    let path = write_temp_file("w64_test", "w64", &bytes);
    let info = crate::audio::formats::wav::probe_wav(&path).expect("probe w64");
    assert_eq!(info.sample_rate, 192_000);
    assert_eq!(info.channels, 2);
    assert_eq!(info.valid_bits, 16);
    assert!(info.is_lossless);
    let mut src = super::formats::wav::WavRawSource::open(&path).expect("open w64");
    assert_eq!(src.exact_bits(), Some(16));
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 4));
    let expected: Vec<i32> = frames
        .iter()
        .flat_map(|f| [(f[0] as i32) << 16, (f[1] as i32) << 16])
        .collect();
    assert_eq!(exact, expected);
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1);
    assert_eq!(report.tracks[0].format, "WAV");
    assert!(report.tracks[0].is_lossless());
    assert_eq!(report.tracks[0].sample_rate, 192_000);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_truncated_chunk_no_panic() {
    let valid = pcm16_wav_bytes(2, 48_000, &[[1, 2], [3, 4]]);
    // Every truncation point from the empty file through the complete data
    // chunk must fail cleanly (or succeed only at the complete valid length).
    for cut in [0usize, 1, 4, 8, 12, 20, 35, 40, valid.len() - 1] {
        let path = write_temp_file(
            &format!("wav_cut_{cut}"),
            "wav",
            &valid[..cut.min(valid.len())],
        );
        assert!(
            super::formats::wav::probe_wav(&path).is_err(),
            "truncated WAV ({cut} bytes) must be rejected"
        );
        assert!(super::formats::wav::WavRawSource::open(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }
    // Data chunk claims more bytes than the file contains.
    let mut bad = valid.clone();
    let data_size_off = bad.len() - 8 - 8; // data header: 4 id + 4 size
    bad[data_size_off..data_size_off + 4].copy_from_slice(&9_999u32.to_le_bytes());
    let path = write_temp_file("wav_bad_data", "wav", &bad);
    assert!(super::formats::wav::probe_wav(&path).is_err());
    assert!(super::formats::wav::WavRawSource::open(&path).is_err());
    let _ = std::fs::remove_file(&path);
    // Missing fmt chunk.
    let fmt = wav_fmt_payload(1, 2, 48_000, 16, 16, 4, 0, false);
    let no_fmt = build_riff_wav(&[(*b"fmt ", fmt)]);
    let path = write_temp_file("wav_no_data", "wav", &no_fmt);
    assert!(super::formats::wav::probe_wav(&path).is_err());
    let _ = std::fs::remove_file(&path);
}

fn build_rf64_bytes(magic: &[u8; 4], frames: &[[i16; 2]], rate: u32) -> Vec<u8> {
    let fmt = wav_fmt_payload(1, 2, rate, 16, 16, 4, 0, false);
    let data_len = (frames.len() * 4) as u64;
    let ds64_len = 28u64;
    let total_len = 12 + 8 + ds64_len + 8 + fmt.len() as u64 + 8 + data_len;
    let mut ds64 = Vec::new();
    ds64.extend_from_slice(&total_len.to_le_bytes());
    ds64.extend_from_slice(&data_len.to_le_bytes());
    ds64.extend_from_slice(&(frames.len() as u64).to_le_bytes());
    ds64.extend_from_slice(&0u32.to_le_bytes());
    let mut bytes = Vec::new();
    bytes.extend_from_slice(magic);
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"ds64");
    bytes.extend_from_slice(&(ds64_len as u32).to_le_bytes());
    bytes.extend_from_slice(&ds64);
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&fmt);
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    for frame in frames {
        bytes.extend_from_slice(&frame[0].to_le_bytes());
        bytes.extend_from_slice(&frame[1].to_le_bytes());
    }
    bytes
}

#[test]
fn wav_rf64_and_bw64_extensions_scanned() {
    let frames = [[100i16, -100i16], [200, -200], [300, -300]];
    for (magic, ext, tag) in [
        (b"RF64", "rf64", "rf64_scan"),
        (b"BW64", "bw64", "bw64_scan"),
    ] {
        let bytes = build_rf64_bytes(magic, &frames, 96_000);
        let path = write_temp_file(tag, ext, &bytes);
        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1, "{ext} should be accepted");
        let track = &report.tracks[0];
        assert_eq!(track.format, "WAV");
        assert_eq!(track.sample_rate, 96_000);
        assert_eq!(track.channels, 2);
        assert_eq!(track.bit_depth, 16);
        assert!(track.is_lossless());
        assert!((track.duration - 3.0 / 96_000.0).abs() < 1e-9);
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn wav_32bit_exact_bypass_through_source_player() {
    let frames: [[i32; 2]; 5] = [
        [0x7FFF_FF01, -0x7FFF_FF01],
        [1, i32::MIN],
        [-1, 0x1234_5678],
        [0, -0x1234_5678],
        [99, -99],
    ];
    let fmt = wav_fmt_payload(1, 2, 192_000, 32, 32, 8, 0, false);
    let mut data = Vec::new();
    for frame in frames {
        for v in frame {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    let path = write_temp_file(
        "wav32_bypass",
        "wav",
        &build_riff_wav(&[(*b"fmt ", fmt), (*b"data", data)]),
    );
    let src = super::formats::wav::WavRawSource::open(&path).expect("open wav32");
    let mut player = SourcePlayer::new(Box::new(src), 192_000, EqSettings::default(), 0.0);
    assert_eq!(player.exact_bypass_possible(), Some(32));
    let mut out = [0i32; 8];
    let (w, _) = player
        .fill_exact_i32_into(&mut out, 4)
        .expect("wav exact bypass");
    assert_eq!(w, 4);
    let expected: Vec<i32> = frames[..4].iter().flat_map(|f| [f[0], f[1]]).collect();
    assert_eq!(&out[..], expected.as_slice());

    let mut eq_settings = AudioSettings::default();
    eq_settings.eq.enabled = true;
    eq_settings.eq.gains_db[8] = 3.0;
    let src = super::formats::wav::WavRawSource::open(&path).expect("reopen wav32");
    let player = SourcePlayer::with_audio(Box::new(src), 192_000, &eq_settings, 0.0);
    assert_eq!(player.exact_bypass_possible(), None);
    let _ = std::fs::remove_file(&path);
}

// --- FLAC decoder, 32-bit side channels, MD5, MQA and scanner ------------

fn flac_fixture_path(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/flac")
        .join(name)
}

fn flac_fixture_raw(name: &str) -> Vec<u8> {
    std::fs::read(flac_fixture_path(&format!("{name}.raw"))).expect("read flac raw fixture")
}

fn flac_left(value: i64, bits: u32) -> i32 {
    let v = value as i32;
    if bits >= 32 {
        v
    } else {
        (v as u32).wrapping_shl(32 - bits) as i32
    }
}

fn flac_raw_left_i32(raw: &[u8], bits: usize) -> Vec<i32> {
    match bits {
        4 => raw.iter().map(|b| flac_left(*b as i8 as i64, 4)).collect(),
        16 => raw
            .chunks_exact(2)
            .map(|c| flac_left(i16::from_le_bytes([c[0], c[1]]) as i64, 16))
            .collect(),
        24 => raw
            .chunks_exact(3)
            .map(|c| {
                let u = (c[0] as u32) | ((c[1] as u32) << 8) | ((c[2] as u32) << 16);
                let signed = ((u << 8) as i32) >> 8;
                flac_left(signed as i64, 24)
            })
            .collect(),
        32 => raw
            .chunks_exact(4)
            .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
        _ => unreachable!("unsupported test bit depth {bits}"),
    }
}

#[test]
fn flac_32bit_stereo_all_decorrelations_are_sample_exact() {
    let cases = [
        ("pcm32_192000_stereo_indep", 192_000u32),
        ("pcm32_48000_stereo_ls", 48_000),
        ("pcm32_48000_stereo_rs", 48_000),
        ("pcm32_48000_stereo_ms", 48_000),
    ];
    for (name, rate) in cases {
        let path = flac_fixture_path(&format!("{name}.flac"));
        let raw = flac_fixture_raw(name);
        let expected = flac_raw_left_i32(&raw, 32);
        let frames = expected.len() / 2;
        let mut src = FlacRawSource::open(&path).expect("open 32-bit flac");
        assert_eq!(src.sample_rate(), rate, "{name}");
        assert_eq!(src.exact_bits(), Some(32), "{name}");
        assert!(
            (src.duration() - frames as f64 / rate as f64).abs() < 1e-9,
            "{name}: duration {}",
            src.duration()
        );
        let mut exact = Vec::new();
        assert!(src.read_exact_i32(&mut exact, frames + 16), "{name}");
        assert_eq!(exact, expected, "{name}: sample-exact 32-bit");
        assert!(
            expected.iter().any(|v| (v & 0xff) != 0),
            "{name}: low 8 bits must carry real data"
        );
        src.seek(0.0);
        let mut f64_out = Vec::new();
        src.read(&mut f64_out, frames);
        for (got, exp) in f64_out.iter().zip(expected.iter()) {
            assert_eq!(*got, *exp as f64 / 2_147_483_648.0, "{name}: f64");
        }
    }
}

#[test]
fn flac_bitdepths_rates_channels_matrix() {
    let cases = [
        ("pcm16_44100_stereo", 16usize, 2usize, 44_100u32),
        ("pcm24_96000_stereo", 24, 2, 96_000),
        ("pcm24_352800_stereo", 24, 2, 352_800),
        ("pcm16_384000_mono", 16, 1, 384_000),
        ("pcm16_768000_stereo", 16, 2, 768_000),
        ("pcm24_48000_5_1", 24, 6, 48_000),
        ("pcm4_8000_mono", 4, 1, 8_000),
    ];
    let c = 0.707_106_781_186_547_5;
    for (name, bits, channels, rate) in cases {
        let path = flac_fixture_path(&format!("{name}.flac"));
        let raw = flac_fixture_raw(name);
        let expected = flac_raw_left_i32(&raw, bits);
        let frames = expected.len() / channels;
        let info = super::formats::flac::probe_flac(&path).expect("probe flac");
        assert_eq!(info.sample_rate, rate, "{name}");
        assert_eq!(info.bits_per_sample as usize, bits, "{name}");
        assert_eq!(info.channels as usize, channels, "{name}");
        assert_eq!(info.duration, frames as f64 / rate as f64, "{name}");
        let mut src = FlacRawSource::open(&path).expect("open flac");
        assert_eq!(src.sample_rate(), rate, "{name}");
        if channels <= 2 {
            assert_eq!(src.exact_bits(), Some(bits as u8), "{name}");
            let expected_stereo: Vec<i32> = if channels == 1 {
                expected.iter().flat_map(|&v| [v, v]).collect()
            } else {
                expected.clone()
            };
            let mut exact = Vec::new();
            assert!(src.read_exact_i32(&mut exact, frames + 8), "{name}");
            assert_eq!(exact, expected_stereo, "{name}: exact samples");
            src.seek(0.0);
            let mut f64_out = Vec::new();
            src.read(&mut f64_out, frames);
            for (got, exp) in f64_out.iter().zip(expected_stereo.iter()) {
                assert_eq!(*got, *exp as f64 / 2_147_483_648.0, "{name}: f64");
            }
        } else {
            assert_eq!(src.exact_bits(), None, "{name}");
            assert!(!src.read_exact_i32(&mut Vec::new(), 1), "{name}");
            let mut out = Vec::new();
            src.read(&mut out, frames);
            assert_eq!(out.len(), frames * 2, "{name}");
            let norm = |v: i32| v as f64 / 2_147_483_648.0;
            for f in 0..frames {
                let base = f * channels;
                let l = norm(expected[base])
                    + c * norm(expected[base + 2])
                    + c * norm(expected[base + 4]);
                let r = norm(expected[base + 1])
                    + c * norm(expected[base + 2])
                    + c * norm(expected[base + 5]);
                assert!((out[f * 2] - l).abs() < 1e-12, "{name}: L frame {f}");
                assert!((out[f * 2 + 1] - r).abs() < 1e-12, "{name}: R frame {f}");
            }
        }
    }
}

#[test]
fn flac_seek_is_sample_exact_and_variable_blocks() {
    let name = "pcm16_44100_stereo";
    let path = flac_fixture_path(&format!("{name}.flac"));
    let expected = flac_raw_left_i32(&flac_fixture_raw(name), 16);
    let frames = expected.len() / 2;
    let rate = 44_100u32;
    let mut src = FlacRawSource::open(&path).expect("open flac");
    for target in [0usize, 1, 100, 191, 192, 193, 500, 960, 999] {
        src.seek((target as f64 + 0.25) / rate as f64);
        let mut out = Vec::new();
        assert!(src.read_exact_i32(&mut out, 10));
        let count = (frames - target).min(10);
        assert_eq!(out.len(), count * 2, "seek {target}");
        assert_eq!(
            out,
            expected[target * 2..target * 2 + count * 2],
            "seek {target}"
        );
    }

    // Synthetic variable-block-size stream: frames of 5 and 3 samples with
    // blocking strategy = variable and sample numbers 0 / 5.
    let var_path = flac_fixture_path("var_16_stereo.flac");
    let var_expected = flac_raw_left_i32(&flac_fixture_raw("var_16_stereo"), 16);
    let mut var = FlacRawSource::open(&var_path).expect("open variable flac");
    assert_eq!(var.sample_rate(), 44_100);
    let mut all = Vec::new();
    assert!(var.read_exact_i32(&mut all, 16));
    assert_eq!(all, var_expected);
    assert_eq!(var.md5_status(), Md5Status::Verified);
    var.seek((6.0 + 0.25) / 44_100.0);
    let mut tail = Vec::new();
    assert!(var.read_exact_i32(&mut tail, 4));
    assert_eq!(tail, var_expected[6 * 2..8 * 2]);
}

#[test]
fn flac_corrupt_frame_is_error_not_panic() {
    let path = flac_fixture_path("pcm16_44100_stereo.flac");
    let mut bytes = std::fs::read(&path).expect("read fixture");
    let info = super::formats::flac::probe_flac(&path).expect("probe");
    let idx = info.audio_offset as usize + 12;
    bytes[idx] ^= 0x55;
    let broken = write_temp_file("flac_corrupt_frame", "flac", &bytes);
    let mut src = FlacRawSource::open(&broken).expect("metadata still valid");
    let mut total = 0usize;
    loop {
        let mut out = Vec::new();
        src.read(&mut out, 1024);
        if out.is_empty() {
            break;
        }
        assert!(out.iter().all(|v| v.is_finite()));
        total += out.len() / 2;
        assert!(
            total < 100_000,
            "decoder must not loop forever on corrupt data"
        );
    }
    assert!(
        src.decode_error().is_some(),
        "corrupt frame must surface a CRC/decode error"
    );
    let _ = std::fs::remove_file(&broken);

    // Test both a partial frame and a clean boundary with missing audio.
    for end in [bytes.len() / 2, info.audio_offset as usize] {
        let truncated = write_temp_file("flac_truncated", "flac", &bytes[..end]);
        let mut src = FlacRawSource::open(&truncated).expect("metadata still present");
        let mut out = Vec::new();
        src.read(&mut out, 10_000);
        assert!(out.iter().all(|v| v.is_finite()));
        assert!(src.decode_error().is_some());
        let _ = std::fs::remove_file(&truncated);
    }
}

#[test]
fn flac_md5_verifies_clean_file() {
    let path = flac_fixture_path("pcm16_44100_stereo.flac");
    let mut src = FlacRawSource::open(&path).expect("open flac");
    assert_eq!(src.md5_status(), Md5Status::NotVerified);
    loop {
        let mut out = Vec::new();
        src.read(&mut out, 200);
        if out.is_empty() {
            break;
        }
    }
    assert_eq!(src.md5_status(), Md5Status::Verified);
    assert!(src.decode_error().is_none());
}

#[test]
fn flac_md5_detects_corrupted_audio() {
    let path = flac_fixture_path("pcm16_44100_stereo.flac");
    let original = std::fs::read(&path).expect("read fixture");
    // Metadata block header is 4 bytes after "fLaC"; MD5 is at STREAMINFO
    // payload offset 18 => absolute offset 26.
    let mut tampered = original.clone();
    tampered[26] ^= 0x01;
    let bad_md5 = write_temp_file("flac_bad_md5", "flac", &tampered);
    let mut src = FlacRawSource::open(&bad_md5).expect("open tampered md5");
    loop {
        let mut out = Vec::new();
        src.read(&mut out, 256);
        if out.is_empty() {
            break;
        }
    }
    assert_eq!(src.md5_status(), Md5Status::Mismatch);
    let _ = std::fs::remove_file(&bad_md5);

    let info = super::formats::flac::probe_flac(&path).expect("probe");
    let mut corrupt_frame = original.clone();
    corrupt_frame[info.audio_offset as usize + 12] ^= 0x55;
    let bad_frame = write_temp_file("flac_corrupt_md5", "flac", &corrupt_frame);
    let mut src = FlacRawSource::open(&bad_frame).expect("open corrupt frame");
    loop {
        let mut out = Vec::new();
        src.read(&mut out, 256);
        if out.is_empty() {
            break;
        }
    }
    assert!(
        src.decode_error().is_some() || src.md5_status() == Md5Status::Mismatch,
        "corrupted audio must be detected by CRC or MD5"
    );
    let _ = std::fs::remove_file(&bad_frame);
}

#[test]
fn flac_md5_unknown_if_stream_ended_early() {
    let path = flac_fixture_path("pcm16_44100_stereo.flac");
    let mut src = FlacRawSource::open(&path).expect("open flac");
    let mut out = Vec::new();
    src.read(&mut out, 100);
    assert_eq!(out.len(), 200);
    assert_eq!(src.md5_status(), Md5Status::NotVerified);
}

#[test]
fn flac_mqa_marker_scanner_and_32bit_track() {
    let mqa_path = flac_fixture_path("mqa_16_44100.flac");
    let info = super::formats::flac::probe_flac(&mqa_path).expect("probe mqa");
    assert!(info.is_mqa);
    assert_eq!(info.bits_per_sample, 16);
    let report = crate::model::scan_path(&mqa_path);
    assert_eq!(report.tracks.len(), 1);
    let track = &report.tracks[0];
    assert!(track.format.contains("FLAC"));
    assert!(track.format.contains("MQA"));
    assert!(track.format.contains("без unfold"));
    assert!(track.is_lossless());
    assert_eq!(track.bit_depth, 16);
    assert_eq!(track.sample_rate, 44_100);
    // MQA files play as ordinary FLAC (no MQA processing).
    let mut mqa = FlacRawSource::open(&mqa_path).expect("open mqa flac");
    let mut out = Vec::new();
    mqa.read_exact_i32(&mut out, 16);
    assert!(!out.is_empty());

    let p32_path = flac_fixture_path("pcm32_192000_stereo_indep.flac");
    let report = crate::model::scan_path(&p32_path);
    assert_eq!(report.tracks.len(), 1);
    let track = &report.tracks[0];
    assert_eq!(track.format, "FLAC");
    assert_eq!(track.bit_depth, 32);
    assert_eq!(track.sample_rate, 192_000);
    assert_eq!(track.channels, 2);
    assert!(track.is_lossless());
}

#[test]
fn flac_32bit_exact_bypass_through_source_player() {
    let name = "pcm32_192000_stereo_indep";
    let path = flac_fixture_path(&format!("{name}.flac"));
    let expected = flac_raw_left_i32(&flac_fixture_raw(name), 32);
    let src = FlacRawSource::open(&path).expect("open 32-bit flac");
    let mut player = SourcePlayer::new(Box::new(src), 192_000, EqSettings::default(), 0.0);
    assert_eq!(player.exact_bypass_possible(), Some(32));
    let mut out = [0i32; 32];
    let (w, _) = player
        .fill_exact_i32_into(&mut out, 16)
        .expect("flac exact bypass");
    assert_eq!(w, 16);
    assert_eq!(&out[..32], &expected[..32]);

    let mut eq_settings = AudioSettings::default();
    eq_settings.eq.enabled = true;
    eq_settings.eq.gains_db[8] = 3.0;
    let src = FlacRawSource::open(&path).expect("reopen flac");
    let player = SourcePlayer::with_audio(Box::new(src), 192_000, &eq_settings, 0.0);
    assert_eq!(player.exact_bypass_possible(), None);
}

#[test]
fn flac_7_1_downmix_uses_bs775_and_ignores_lfe() {
    let name = "pcm24_48000_7_1";
    let path = flac_fixture_path(&format!("{name}.flac"));
    let expected = flac_raw_left_i32(&flac_fixture_raw(name), 24);
    let frames = expected.len() / 8;
    let mut src = FlacRawSource::open(&path).expect("open 7.1 flac");
    assert_eq!(src.exact_bits(), None);
    let mut out = Vec::new();
    src.read(&mut out, frames);
    assert_eq!(out.len(), frames * 2);
    let c = 0.707_106_781_186_547_5f64;
    let norm = |v: i32| v as f64 / 2_147_483_648.0;
    for f in 0..frames {
        let b = f * 8;
        let l = norm(expected[b])
            + c * norm(expected[b + 2])
            + c * norm(expected[b + 4])
            + c * norm(expected[b + 6]);
        let r = norm(expected[b + 1])
            + c * norm(expected[b + 2])
            + c * norm(expected[b + 5])
            + c * norm(expected[b + 7]);
        assert!((out[f * 2] - l).abs() < 1e-12, "L frame {f}");
        assert!((out[f * 2 + 1] - r).abs() < 1e-12, "R frame {f}");
    }
}

// --- AIFF / AIFF-C streaming PCM ------------------------------------------

fn f80_rate(rate: u32) -> [u8; 10] {
    let value = u64::from(rate).max(1);
    let msb = 63 - value.leading_zeros() as i32;
    let mantissa = value << (63 - msb as u32);
    let exponent = (16383 + msb) as u16;
    let mut out = [0u8; 10];
    out[0] = (exponent >> 8) as u8;
    out[1] = exponent as u8;
    out[2..10].copy_from_slice(&mantissa.to_be_bytes());
    out
}

fn aiff_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
}

fn build_aiff_form(form_type: &[u8; 4], chunks: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(form_type);
    for (id, payload) in chunks {
        aiff_chunk(&mut body, id, payload);
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"FORM");
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

fn aiff_comm_payload(
    channels: u16,
    frames: u32,
    sample_size: u16,
    rate: u32,
    compression: Option<&[u8; 4]>,
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&channels.to_be_bytes());
    out.extend_from_slice(&frames.to_be_bytes());
    out.extend_from_slice(&sample_size.to_be_bytes());
    out.extend_from_slice(&f80_rate(rate));
    if let Some(code) = compression {
        out.extend_from_slice(code);
        let name = b"NONE";
        out.push(name.len() as u8);
        out.extend_from_slice(name);
    }
    out
}

fn aiff_ssnd_payload(offset_pad: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(offset_pad.len() as u32).to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(offset_pad);
    out.extend_from_slice(data);
    out
}

fn pack_int_bytes(out: &mut Vec<u8>, value: i64, bytes: usize, little: bool) {
    let bytes_arr = (value as u64).to_be_bytes();
    let slice = &bytes_arr[8 - bytes..];
    if little {
        for &b in slice.iter().rev() {
            out.push(b);
        }
    } else {
        out.extend_from_slice(slice);
    }
}

fn aiff_left(value: i64, bits: u32) -> i32 {
    let v = value as i32;
    if bits >= 32 {
        v
    } else {
        (v as u32).wrapping_shl(32 - bits) as i32
    }
}

#[test]
fn aiff_pcm_be_16_24_32_sample_exact() {
    let cases: &[(usize, &[[i64; 2]])] = &[
        (8, &[[-128, -1], [0, 127], [10, -10], [-64, 64]]),
        (
            16,
            &[
                [-32768, -1],
                [0, 32767],
                [1234, -4321],
                [i16::MIN as i64 + 1, i16::MAX as i64 - 1],
            ],
        ),
        (
            24,
            &[
                [-8_388_608, 8_388_607],
                [-1, 1],
                [0x12_3456, -0x12_3456],
                [0, -2],
            ],
        ),
        (
            32,
            &[
                [i32::MIN as i64, i32::MAX as i64],
                [1, -1],
                [0x1234_5678, -0x1234_5678],
                [0, 42],
                [7, -7],
            ],
        ),
    ];
    for &(bits, frames) in cases {
        let bytes = bits / 8;
        let mut data = Vec::new();
        for frame in frames {
            for &v in frame {
                pack_int_bytes(&mut data, v, bytes, false);
            }
        }
        let comm = aiff_comm_payload(2, frames.len() as u32, bits as u16, 48_000, None);
        let ssnd = aiff_ssnd_payload(&[], &data);
        let file = build_aiff_form(b"AIFF", &[(*b"COMM", comm), (*b"SSND", ssnd)]);
        let path = write_temp_file(&format!("aiff_be_{bits}"), "aiff", &file);
        let info = probe_aiff(&path).expect("probe aiff");
        assert_eq!(info.sample_rate, 48_000);
        assert_eq!(info.channels, 2);
        assert_eq!(info.bits_per_sample as usize, bits);
        assert_eq!(info.layout, ChannelLayout::Stereo);
        assert!(info.is_lossless && !info.is_float);
        let mut src = AiffRawSource::open(&path).expect("open aiff");
        assert_eq!(src.exact_bits(), Some(bits as u8));
        let expected: Vec<i32> = frames
            .iter()
            .flat_map(|f| [aiff_left(f[0], bits as u32), aiff_left(f[1], bits as u32)])
            .collect();
        let mut exact = Vec::new();
        assert!(src.read_exact_i32(&mut exact, frames.len() + 4));
        assert_eq!(exact, expected, "bits {bits}");
        src.seek(0.0);
        let mut f64_out = Vec::new();
        src.read(&mut f64_out, frames.len());
        for (got, exp) in f64_out.iter().zip(expected.iter()) {
            assert_eq!(*got, *exp as f64 / 2_147_483_648.0, "bits {bits} f64");
        }
        if bits == 32 {
            let src = AiffRawSource::open(&path).expect("reopen aiff32");
            let mut player = SourcePlayer::new(Box::new(src), 48_000, EqSettings::default(), 0.0);
            assert_eq!(player.exact_bypass_possible(), Some(32));
            let mut out = [0i32; 8];
            let (w, _) = player
                .fill_exact_i32_into(&mut out, 4)
                .expect("aiff bypass");
            assert_eq!(w, 4);
            assert_eq!(&out[..], &expected[..8]);
        }
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn aiffc_sowt_is_little_endian() {
    for &(bits, compression) in &[(16usize, b"sowt"), (24, b"sowt"), (32, b"SOWT")] {
        let bytes = bits / 8;
        let frames: Vec<[i64; 2]> = match bits {
            16 => vec![[0x1234, -0x1234], [-32768, 32767], [1, -1]],
            24 => vec![[0x12_3456, -0x12_3456], [-8_388_608, 8_388_607], [1, -1]],
            _ => vec![
                [0x1234_5678, -0x1234_5678],
                [i32::MIN as i64, i32::MAX as i64],
                [1, -1],
            ],
        };
        let mut data = Vec::new();
        for frame in &frames {
            for &v in frame {
                pack_int_bytes(&mut data, v, bytes, true);
            }
        }
        let comm = aiff_comm_payload(
            2,
            frames.len() as u32,
            bits as u16,
            44_100,
            Some(compression),
        );
        let ssnd = aiff_ssnd_payload(&[], &data);
        let file = build_aiff_form(b"AIFC", &[(*b"COMM", comm), (*b"SSND", ssnd)]);
        let path = write_temp_file(&format!("aiff_sowt_{bits}"), "aifc", &file);
        let info = probe_aiff(&path).expect("probe sowt");
        assert_eq!(info.bits_per_sample as usize, bits);
        assert_eq!(&info.compression, compression);
        assert!(info.is_lossless && !info.is_float);
        let mut src = AiffRawSource::open(&path).expect("open sowt");
        assert_eq!(src.exact_bits(), Some(bits as u8));
        let expected: Vec<i32> = frames
            .iter()
            .flat_map(|f| [aiff_left(f[0], bits as u32), aiff_left(f[1], bits as u32)])
            .collect();
        let mut exact = Vec::new();
        assert!(src.read_exact_i32(&mut exact, frames.len() + 2));
        assert_eq!(exact, expected, "sowt {bits}");
        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1);
        assert_eq!(report.tracks[0].format, "AIFF");
        assert_eq!(report.tracks[0].bit_depth as usize, bits);
        assert!(report.tracks[0].is_lossless());
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn aiffc_float32_float64_bit_exact() {
    let f32_values: [[f32; 2]; 3] = [[0.0, -0.0], [1.0, -0.5], [1.0e-30, 123.456_79]];
    let mut data = Vec::new();
    for frame in f32_values {
        for v in frame {
            data.extend_from_slice(&v.to_be_bytes());
        }
    }
    let comm = aiff_comm_payload(2, 3, 32, 96_000, Some(b"fl32"));
    let file = build_aiff_form(
        b"AIFC",
        &[(*b"COMM", comm), (*b"SSND", aiff_ssnd_payload(&[], &data))],
    );
    let path = write_temp_file("aiff_fl32", "aifc", &file);
    let info = probe_aiff(&path).expect("probe fl32");
    assert!(info.is_float && info.is_lossless);
    assert_eq!(info.bits_per_sample, 32);
    let mut src = AiffRawSource::open(&path).expect("open fl32");
    assert_eq!(src.exact_bits(), None);
    let mut out = Vec::new();
    src.read(&mut out, 3);
    for (i, frame) in f32_values.iter().enumerate() {
        assert_eq!((out[i * 2] as f32).to_bits(), frame[0].to_bits());
        assert_eq!((out[i * 2 + 1] as f32).to_bits(), frame[1].to_bits());
    }
    assert!(!src.read_exact_i32(&mut Vec::new(), 1));
    let _ = std::fs::remove_file(&path);

    let f64_values: [[f64; 2]; 3] = [
        [1.234_567_890_123_456_7, -0.000_000_000_000_000_123],
        [f64::MIN_POSITIVE, f64::MAX],
        [0.0, -0.0],
    ];
    let mut data64 = Vec::new();
    for frame in f64_values {
        for v in frame {
            data64.extend_from_slice(&v.to_be_bytes());
        }
    }
    let comm = aiff_comm_payload(2, 3, 64, 192_000, Some(b"fl64"));
    let file = build_aiff_form(
        b"AIFC",
        &[
            (*b"COMM", comm),
            (*b"SSND", aiff_ssnd_payload(&[], &data64)),
        ],
    );
    let path = write_temp_file("aiff_fl64", "aifc", &file);
    let info = probe_aiff(&path).expect("probe fl64");
    assert!(info.is_float && info.is_lossless);
    assert_eq!(info.bits_per_sample, 64);
    let mut src = AiffRawSource::open(&path).expect("open fl64");
    let mut out = Vec::new();
    src.read(&mut out, 3);
    for (i, frame) in f64_values.iter().enumerate() {
        assert_eq!(out[i * 2].to_bits(), frame[0].to_bits());
        assert_eq!(out[i * 2 + 1].to_bits(), frame[1].to_bits());
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn aiffc_in24_in32_and_23ni_42ni() {
    let cases: &[(&[u8; 4], usize, bool, &[[i64; 2]])] = &[
        (
            b"in24",
            24,
            false,
            &[[0x12_3456, -0x12_3456], [-8_388_608, 8_388_607]],
        ),
        (
            b"in32",
            32,
            false,
            &[
                [0x1234_5678, -0x1234_5678],
                [i32::MIN as i64, i32::MAX as i64],
            ],
        ),
        (b"42ni", 24, true, &[[0x12_3456, -0x12_3456], [-1, 1]]),
        (b"23ni", 32, true, &[[0x1234_5678, -0x1234_5678], [-1, 1]]),
    ];
    for &(code, bits, little, frames) in cases {
        let bytes = bits / 8;
        let mut data = Vec::new();
        for frame in frames {
            for &v in frame {
                pack_int_bytes(&mut data, v, bytes, little);
            }
        }
        let comm = aiff_comm_payload(2, frames.len() as u32, bits as u16, 48_000, Some(code));
        let file = build_aiff_form(
            b"AIFC",
            &[(*b"COMM", comm), (*b"SSND", aiff_ssnd_payload(&[], &data))],
        );
        let name = String::from_utf8_lossy(code).to_string();
        let path = write_temp_file(&format!("aiff_{name}"), "aifc", &file);
        let info = probe_aiff(&path).expect("probe in24/in32");
        assert_eq!(info.bits_per_sample as usize, bits, "{name}");
        assert!(info.is_lossless && !info.is_float);
        let mut src = AiffRawSource::open(&path).expect("open in24/in32");
        let expected: Vec<i32> = frames
            .iter()
            .flat_map(|f| [aiff_left(f[0], bits as u32), aiff_left(f[1], bits as u32)])
            .collect();
        let mut exact = Vec::new();
        assert!(src.read_exact_i32(&mut exact, frames.len() + 2), "{name}");
        assert_eq!(exact, expected, "{name}");
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn aiff_extended_rate_parsing() {
    for rate in [
        44_100u32, 48_000, 96_000, 176_400, 192_000, 352_800, 384_000, 768_000,
    ] {
        let comm = aiff_comm_payload(1, 0, 16, rate, None);
        let ssnd = aiff_ssnd_payload(&[], &[]);
        let file = build_aiff_form(b"AIFF", &[(*b"COMM", comm), (*b"SSND", ssnd)]);
        let path = write_temp_file(&format!("aiff_rate_{rate}"), "aiff", &file);
        let info = probe_aiff(&path).expect("probe rate");
        assert_eq!(info.sample_rate, rate, "f80 rate {rate}");
        assert_eq!(info.duration, 0.0);
        let _ = std::fs::remove_file(&path);
    }
    // Invalid extended rates: zero and NaN/Inf must be rejected, not become 0.
    for (tag, bytes) in [
        ("zero", [0u8; 10]),
        ("inf", [0x7f, 0xff, 0, 0, 0, 0, 0, 0, 0, 0]),
    ] {
        let mut comm = Vec::new();
        comm.extend_from_slice(&1u16.to_be_bytes());
        comm.extend_from_slice(&0u32.to_be_bytes());
        comm.extend_from_slice(&16u16.to_be_bytes());
        comm.extend_from_slice(&bytes);
        let file = build_aiff_form(
            b"AIFF",
            &[(*b"COMM", comm), (*b"SSND", aiff_ssnd_payload(&[], &[]))],
        );
        let path = write_temp_file(&format!("aiff_bad_rate_{tag}"), "aiff", &file);
        assert!(probe_aiff(&path).is_err(), "invalid f80 {tag}");
        assert!(AiffRawSource::open(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn aiff_ssnd_offset_and_padding() {
    let frames: [[i64; 2]; 4] = [[100, -100], [2000, -2000], [-3000, 3000], [40, -40]];
    let mut data = Vec::new();
    for frame in frames {
        for v in frame {
            pack_int_bytes(&mut data, v, 2, false);
        }
    }
    let pad = vec![0xAAu8; 7];
    let file = build_aiff_form(
        b"AIFF",
        &[
            (*b"ANNO", vec![1, 2, 3, 4, 5]),
            (*b"COMM", aiff_comm_payload(2, 4, 16, 48_000, None)),
            (*b"SSND", aiff_ssnd_payload(&pad, &data)),
        ],
    );
    let path = write_temp_file("aiff_ssnd_offset", "aif", &file);
    let mut src = AiffRawSource::open(&path).expect("open offset aiff");
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 4));
    let expected: Vec<i32> = frames
        .iter()
        .flat_map(|f| [aiff_left(f[0], 16), aiff_left(f[1], 16)])
        .collect();
    assert_eq!(exact, expected);
    src.seek((2.0 + 0.25) / 48_000.0);
    let mut tail = Vec::new();
    src.read(&mut tail, 10);
    assert_eq!(tail.len(), 4);
    assert_eq!(tail[0], expected[4] as f64 / 2_147_483_648.0);
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1);
    assert_eq!(report.tracks[0].format, "AIFF");
    assert_eq!(report.tracks[0].sample_rate, 48_000);
    assert_eq!(report.tracks[0].bit_depth, 16);
    assert!(report.tracks[0].is_lossless());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn aiff_truncated_or_unknown_chunk_no_panic() {
    let frames = [[100i64, -100i64], [200, -200]];
    let mut data = Vec::new();
    for frame in frames {
        for v in frame {
            pack_int_bytes(&mut data, v, 2, false);
        }
    }
    let valid = build_aiff_form(
        b"AIFF",
        &[
            (*b"COMM", aiff_comm_payload(2, 2, 16, 48_000, None)),
            (*b"SSND", aiff_ssnd_payload(&[], &data)),
        ],
    );
    for cut in [0usize, 1, 4, 8, 12, 20, valid.len() - 1] {
        let path = write_temp_file(&format!("aiff_cut_{cut}"), "aiff", &valid[..cut]);
        assert!(probe_aiff(&path).is_err(), "truncated aiff {cut} must fail");
        assert!(AiffRawSource::open(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }
    // COMM claims more frames than SSND provides.
    let short = build_aiff_form(
        b"AIFF",
        &[
            (*b"COMM", aiff_comm_payload(2, 3, 16, 48_000, None)),
            (*b"SSND", aiff_ssnd_payload(&[], &data)),
        ],
    );
    let path = write_temp_file("aiff_short_ssnd", "aiff", &short);
    assert!(probe_aiff(&path).is_err());
    assert!(AiffRawSource::open(&path).is_err());
    let _ = std::fs::remove_file(&path);
    // Missing COMM.
    let no_comm = build_aiff_form(b"AIFF", &[(*b"SSND", aiff_ssnd_payload(&[], &data))]);
    let path = write_temp_file("aiff_no_comm", "aiff", &no_comm);
    assert!(probe_aiff(&path).is_err());
    let _ = std::fs::remove_file(&path);
    // Unknown chunk with odd size and padding is skipped cleanly.
    let ok = build_aiff_form(
        b"AIFF",
        &[
            (*b"junk", vec![0x55; 13]),
            (*b"COMM", aiff_comm_payload(2, 2, 16, 48_000, None)),
            (*b"SSND", aiff_ssnd_payload(&[], &data)),
        ],
    );
    let path = write_temp_file("aiff_unknown_odd", "aiff", &ok);
    assert!(probe_aiff(&path).is_ok());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn aiff_ima4_is_not_lossless() {
    let comm = aiff_comm_payload(2, 100, 16, 44_100, Some(b"ima4"));
    let file = build_aiff_form(
        b"AIFC",
        &[
            (*b"COMM", comm),
            (*b"SSND", aiff_ssnd_payload(&[], &vec![0u8; 128])),
        ],
    );
    let path = write_temp_file("aiff_ima4", "aifc", &file);
    let info = probe_aiff(&path).expect("probe ima4 aifc");
    assert!(!info.is_lossless);
    assert!(!info.is_float);
    assert!(AiffRawSource::open(&path).is_err());
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1);
    assert_eq!(report.tracks[0].format, "AIFF");
    assert!(!report.tracks[0].is_lossless());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn aiff_24bit_scanner_and_5_1_downmix() {
    let frames = [[1000i64, 2000i64], [3000, 4000], [-5000, 6000]];
    let mut data = Vec::new();
    for frame in frames {
        for v in frame {
            pack_int_bytes(&mut data, v, 3, false);
        }
    }
    let file = build_aiff_form(
        b"AIFF",
        &[
            (*b"COMM", aiff_comm_payload(2, 3, 24, 192_000, None)),
            (*b"SSND", aiff_ssnd_payload(&[], &data)),
        ],
    );
    let path = write_temp_file("aiff_scan24", "aiff", &file);
    let report = crate::model::scan_path(&path);
    assert_eq!(report.tracks.len(), 1);
    let track = &report.tracks[0];
    assert_eq!(track.format, "AIFF");
    assert_eq!(track.bit_depth, 24);
    assert_eq!(track.sample_rate, 192_000);
    assert_eq!(track.channels, 2);
    assert!(track.is_lossless());
    let _ = std::fs::remove_file(&path);

    let c = 0.707_106_781_186_547_5f64;
    let raw = [
        1000i64 << 8,
        2000 << 8,
        3000 << 8,
        9000 << 8,
        5000 << 8,
        6000 << 8,
    ];
    let mut data = Vec::new();
    for v in raw {
        pack_int_bytes(&mut data, v, 4, false);
    }
    let file = build_aiff_form(
        b"AIFF",
        &[
            (*b"COMM", aiff_comm_payload(6, 1, 32, 48_000, None)),
            (*b"SSND", aiff_ssnd_payload(&[], &data)),
        ],
    );
    let path = write_temp_file("aiff_51", "aiff", &file);
    let mut src = AiffRawSource::open(&path).expect("open 5.1 aiff");
    assert_eq!(src.exact_bits(), None);
    assert!(!src.read_exact_i32(&mut Vec::new(), 1));
    let mut out = Vec::new();
    src.read(&mut out, 1);
    assert_eq!(out.len(), 2);
    let n = |v: i64| aiff_left(v, 32) as f64 / 2_147_483_648.0;
    let exp_l = n(raw[0]) + c * n(raw[2]) + c * n(raw[4]);
    let exp_r = n(raw[1]) + c * n(raw[2]) + c * n(raw[5]);
    assert!((out[0] - exp_l).abs() < 1e-12);
    assert!((out[1] - exp_r).abs() < 1e-12);
    let _ = std::fs::remove_file(&path);
}

// --- ALAC in M4A/CAF: detection, 32-bit exact path, gapless ---------------

fn alac_fixture_path(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/alac")
        .join(name)
}

fn alac_fixture_raw(name: &str) -> Vec<u8> {
    std::fs::read(alac_fixture_path(&format!("{name}.raw"))).expect("read alac raw fixture")
}

fn raw_s16_left(raw: &[u8]) -> Vec<i32> {
    raw.chunks_exact(2)
        .map(|c| (i16::from_le_bytes([c[0], c[1]]) as i32) << 16)
        .collect()
}

fn raw_s32_left(raw: &[u8]) -> Vec<i32> {
    raw.chunks_exact(4)
        .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

struct TestBitWriter {
    bits: Vec<u8>,
}

impl TestBitWriter {
    fn new() -> Self {
        Self { bits: Vec::new() }
    }
    fn write(&mut self, value: u64, n: u32) {
        for i in (0..n).rev() {
            self.bits.push(((value >> i) & 1) as u8);
        }
    }
    fn finish(mut self) -> Vec<u8> {
        while self.bits.len() % 8 != 0 {
            self.bits.push(0);
        }
        let mut out = Vec::with_capacity(self.bits.len() / 8);
        for chunk in self.bits.chunks_exact(8) {
            let mut b = 0u8;
            for &bit in chunk {
                b = (b << 1) | bit;
            }
            out.push(b);
        }
        out
    }
}

fn alac_uncompressed_packet(samples: &[Vec<i64>], bits: u8) -> Vec<u8> {
    let channels = samples[0].len();
    let mut bw = TestBitWriter::new();
    bw.write(if channels == 2 { 1 } else { 0 }, 3); // CPE / SCE
    bw.write(0, 4); // element instance tag
    bw.write(0, 12); // unused header bits
    bw.write(0, 1); // not partial: frame_length equals packet frames
    bw.write(0, 2); // shift
    bw.write(1, 1); // uncompressed
    let mask = if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    };
    for frame in samples {
        for &value in frame {
            bw.write((value as u64) & mask, u32::from(bits));
        }
    }
    bw.finish()
}

fn caf_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    out.extend_from_slice(payload);
}

fn caf_varint(mut value: u64) -> Vec<u8> {
    let mut groups = vec![(value & 0x7f) as u8];
    value >>= 7;
    while value > 0 {
        groups.push((value & 0x7f) as u8);
        value >>= 7;
    }
    groups.reverse();
    let last = groups.len() - 1;
    for (i, b) in groups.iter_mut().enumerate() {
        if i != last {
            *b |= 0x80;
        }
    }
    groups
}

fn build_alac_caf(
    samples: &[Vec<i64>],
    bits: u8,
    rate: u32,
    priming: u32,
    remainder: u32,
    valid_frames: u64,
) -> Vec<u8> {
    let frames = samples.len();
    let channels = samples[0].len();
    let packet = alac_uncompressed_packet(samples, bits);
    let mut cookie = Vec::with_capacity(24);
    cookie.extend_from_slice(&(frames as u32).to_be_bytes());
    cookie.extend_from_slice(&[0, bits, 40, 10, 14, channels as u8]);
    cookie.extend_from_slice(&0u16.to_be_bytes());
    cookie.extend_from_slice(&(packet.len() as u32).to_be_bytes());
    cookie.extend_from_slice(&0u32.to_be_bytes());
    cookie.extend_from_slice(&rate.to_be_bytes());
    let mut kuki = Vec::new();
    kuki.extend_from_slice(&12u32.to_be_bytes());
    kuki.extend_from_slice(b"frma");
    kuki.extend_from_slice(b"alac");
    kuki.extend_from_slice(&36u32.to_be_bytes());
    kuki.extend_from_slice(b"alac");
    kuki.extend_from_slice(&0u32.to_be_bytes());
    kuki.extend_from_slice(&cookie);

    let mut desc = Vec::new();
    desc.extend_from_slice(&f64::from(rate).to_be_bytes());
    desc.extend_from_slice(b"alac");
    desc.extend_from_slice(&0u32.to_be_bytes());
    desc.extend_from_slice(&0u32.to_be_bytes());
    desc.extend_from_slice(&0u32.to_be_bytes());
    desc.extend_from_slice(&(channels as u32).to_be_bytes());
    desc.extend_from_slice(&0u32.to_be_bytes());

    let mut data = Vec::new();
    data.extend_from_slice(&0u32.to_be_bytes());
    data.extend_from_slice(&packet);

    let mut pakt = Vec::new();
    pakt.extend_from_slice(&1i64.to_be_bytes());
    pakt.extend_from_slice(&(valid_frames as i64).to_be_bytes());
    pakt.extend_from_slice(&(priming as i32).to_be_bytes());
    pakt.extend_from_slice(&(remainder as i32).to_be_bytes());
    pakt.extend_from_slice(&caf_varint(packet.len() as u64));
    pakt.extend_from_slice(&caf_varint(frames as u64));

    let mut file = Vec::new();
    file.extend_from_slice(b"caff");
    file.extend_from_slice(&1u16.to_be_bytes());
    file.extend_from_slice(&0u16.to_be_bytes());
    caf_chunk(&mut file, b"desc", &desc);
    caf_chunk(&mut file, b"kuki", &kuki);
    caf_chunk(&mut file, b"data", &data);
    caf_chunk(&mut file, b"pakt", &pakt);
    file
}

#[test]
fn alac_in_m4a_detected_as_lossless_alac() {
    let cases = [
        ("pcm16_48000_stereo.m4a", 16u8, 2u16, 1000u64),
        ("pcm24_48000_stereo.m4a", 24, 2, 400),
        ("pcm24_48000_5_1.m4a", 24, 6, 300),
        ("pcm16_48000_stereo.caf", 16, 2, 1000),
    ];
    for (file, bits, channels, frames) in cases {
        let path = alac_fixture_path(file);
        let probe = probe_codec(&path).expect("probe container");
        assert!(probe.is_alac, "{file}: must detect ALAC");
        assert_eq!(probe.sample_rate, 48_000, "{file}");
        assert_eq!(probe.bits_per_sample, bits, "{file}");
        assert_eq!(probe.channels, channels, "{file}");
        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1, "{file}");
        let track = &report.tracks[0];
        assert_eq!(track.format, "ALAC", "{file}");
        assert!(track.is_lossless(), "{file}: ALAC must be lossless");
        assert_eq!(track.bit_depth, bits, "{file}");
        assert_eq!(track.channels as u16, channels, "{file}");
        assert_eq!(track.sample_rate, 48_000, "{file}");
        assert!(
            (track.duration - frames as f64 / 48_000.0).abs() < 1e-6,
            "{file}: duration {}",
            track.duration
        );
    }

    let aac_path = alac_fixture_path("aac_48000_stereo.m4a");
    let probe = probe_codec(&aac_path).expect("probe AAC");
    assert!(!probe.is_alac, "AAC must not be reported as ALAC");
    let report = crate::model::scan_path(&aac_path);
    assert_eq!(report.tracks.len(), 1);
    assert_eq!(report.tracks[0].format, "M4A");
    assert!(!report.tracks[0].is_lossless(), "AAC remains lossy");
}

#[test]
fn alac_16_20_24_32_sample_exact_i32() {
    // 16-bit ALAC M4A + sample-exact seek inside a 4096-frame packet.
    let path = alac_fixture_path("pcm16_48000_stereo.m4a");
    let raw = raw_s16_left(&alac_fixture_raw("pcm16_48000_stereo"));
    let frames = raw.len() / 2;
    let mut src = AlacRawSource::open(&path).expect("open alac16");
    assert_eq!(src.exact_bits(), Some(16));
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, frames + 8));
    assert_eq!(exact, raw, "16-bit ALAC sample-exact");
    src.seek(0.0);
    let mut f64_out = Vec::new();
    src.read(&mut f64_out, frames);
    for (got, exp) in f64_out.iter().zip(raw.iter()) {
        assert_eq!(*got, *exp as f64 / 2_147_483_648.0);
    }
    for target in [0usize, 1, 250, 999] {
        src.seek((target as f64 + 0.25) / 48_000.0);
        let mut out = Vec::new();
        assert!(src.read_exact_i32(&mut out, 10));
        let count = (frames - target).min(10);
        assert_eq!(
            out,
            raw[target * 2..target * 2 + count * 2],
            "seek {target}"
        );
    }

    // 24-bit ALAC M4A: low 8 bits are zero padding in the 32-bit container.
    let name = "pcm24_48000_stereo";
    let path = alac_fixture_path(&format!("{name}.m4a"));
    let raw32 = raw_s32_left(&alac_fixture_raw(name));
    let frames24 = raw32.len() / 2;
    let mut src = AlacRawSource::open(&path).expect("open alac24");
    assert_eq!(src.exact_bits(), Some(24));
    let mut exact24 = Vec::new();
    assert!(src.read_exact_i32(&mut exact24, frames24 + 8));
    assert_eq!(exact24, raw32, "24-bit ALAC sample-exact");
    let mut player = SourcePlayer::new(
        Box::new(AlacRawSource::open(&path).expect("reopen alac24")),
        48_000,
        EqSettings::default(),
        0.0,
    );
    assert_eq!(player.exact_bypass_possible(), Some(24));
    let mut bp = vec![0i32; 32];
    let (w, _) = player
        .fill_exact_i32_into(&mut bp, 16)
        .expect("alac bypass");
    assert_eq!(w, 16);
    assert_eq!(&bp[..32], &raw32[..32]);
    let mut eq_settings = AudioSettings::default();
    eq_settings.eq.enabled = true;
    eq_settings.eq.gains_db[8] = 3.0;
    let player = SourcePlayer::with_audio(
        Box::new(AlacRawSource::open(&path).expect("reopen alac24 eq")),
        48_000,
        &eq_settings,
        0.0,
    );
    assert_eq!(player.exact_bypass_possible(), None);

    // Synthetic 20-bit stereo CAF ALAC.
    let samples20: Vec<Vec<i64>> = (0..120)
        .map(|i| {
            vec![
                ((i * 7919) % (1 << 19)) as i64 - (1 << 18),
                -(((i * 3571) % (1 << 19)) as i64 - (1 << 18)),
            ]
        })
        .collect();
    let caf20 = build_alac_caf(&samples20, 20, 48_000, 0, 0, 120);
    let path20 = write_temp_file("alac20", "caf", &caf20);
    let probe20 = probe_codec(&path20).expect("probe 20-bit caf");
    assert!(probe20.is_alac);
    assert_eq!(probe20.bits_per_sample, 20);
    assert_eq!(probe20.channels, 2);
    let mut src20 = AlacRawSource::open(&path20).expect("open alac20");
    assert_eq!(src20.exact_bits(), Some(20));
    let mut exact20 = Vec::new();
    assert!(src20.read_exact_i32(&mut exact20, 130));
    let expected20: Vec<i32> = samples20
        .iter()
        .flat_map(|f| [(f[0] as i32) << 12, (f[1] as i32) << 12])
        .collect();
    assert_eq!(exact20, expected20, "20-bit ALAC sample-exact");
    let _ = std::fs::remove_file(&path20);

    // Synthetic 32-bit stereo CAF ALAC: all 32 bits must survive.
    let samples32: Vec<Vec<i64>> = (0..100)
        .map(|i| {
            vec![
                (0x7FFF_FF01i64 - (i as i64 * 13_579)) as i64,
                (-0x8000_0000i64 + (i as i64 * 9_173)) as i64,
            ]
        })
        .collect();
    let caf32 = build_alac_caf(&samples32, 32, 48_000, 0, 0, 100);
    let path32 = write_temp_file("alac32", "caf", &caf32);
    let probe32 = probe_codec(&path32).expect("probe 32-bit caf");
    assert!(probe32.is_alac);
    assert_eq!(probe32.bits_per_sample, 32);
    let mut src32 = AlacRawSource::open(&path32).expect("open alac32");
    assert_eq!(src32.exact_bits(), Some(32));
    let expected32: Vec<i32> = samples32
        .iter()
        .flat_map(|f| [f[0] as i32, f[1] as i32])
        .collect();
    let mut exact32 = Vec::new();
    assert!(src32.read_exact_i32(&mut exact32, 110));
    assert_eq!(exact32, expected32, "32-bit ALAC sample-exact");
    assert!(expected32.iter().any(|v| (v & 0xff) != 0));
    src32.seek(37.25 / 48_000.0);
    let mut tail32 = Vec::new();
    assert!(src32.read_exact_i32(&mut tail32, 8));
    assert_eq!(tail32, expected32[37 * 2..45 * 2]);
    src32.seek(0.0);
    let mut f64_32 = Vec::new();
    src32.read(&mut f64_32, 100);
    for (got, exp) in f64_32.iter().zip(expected32.iter()) {
        assert_eq!(*got, *exp as f64 / 2_147_483_648.0);
    }
    let _ = std::fs::remove_file(&path32);
}

#[test]
fn alac_m4a_gapless_metadata_trim() {
    let raw = raw_s16_left(&alac_fixture_raw("pcm16_48000_stereo"));
    for file in [
        "pcm16_48000_stereo_itunsmpb.m4a",
        "pcm16_48000_stereo_elst.m4a",
    ] {
        let path = alac_fixture_path(file);
        let probe = probe_codec(&path).expect("probe gapless m4a");
        assert!(probe.is_alac, "{file}");
        assert_eq!(probe.trim_start, 10, "{file}");
        assert_eq!(probe.valid_frames, Some(980), "{file}");
        assert!(
            (probe.duration - 980.0 / 48_000.0).abs() < 1e-9,
            "{file}: duration {}",
            probe.duration
        );
        let report = crate::model::scan_path(&path);
        assert_eq!(report.tracks.len(), 1, "{file}");
        assert!(
            (report.tracks[0].duration - 980.0 / 48_000.0).abs() < 1e-9,
            "{file}: scanned duration {}",
            report.tracks[0].duration
        );
        let mut src = AlacRawSource::open(&path).expect("open gapless m4a");
        let mut exact = Vec::new();
        assert!(src.read_exact_i32(&mut exact, 1200));
        assert_eq!(exact, raw[20..1980], "{file}: trimmed to valid frames");
        src.seek(100.25 / 48_000.0);
        let mut tail = Vec::new();
        assert!(src.read_exact_i32(&mut tail, 8));
        assert_eq!(
            tail,
            raw[(10 + 100) * 2..(10 + 108) * 2],
            "{file}: seek within valid frames"
        );
    }

    let path = alac_fixture_path("pcm16_48000_stereo_noelst.m4a");
    let probe = probe_codec(&path).expect("probe no metadata");
    assert!(probe.is_alac);
    assert_eq!(probe.trim_start, 0);
    assert_eq!(probe.valid_frames, None);
    assert!((probe.duration - 1000.0 / 48_000.0).abs() < 1e-9);
    let mut src = AlacRawSource::open(&path).expect("open no metadata");
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 1200));
    assert_eq!(exact, raw, "no gapless metadata must not trim");
}

#[test]
fn alac_mono_stereo_51() {
    let c = 0.707_106_781_186_547_5f64;
    let name = "pcm24_48000_5_1";
    let path = alac_fixture_path(&format!("{name}.m4a"));
    let raw = raw_s32_left(&alac_fixture_raw(name));
    let frames = raw.len() / 6;
    let mut src = AlacRawSource::open(&path).expect("open alac 5.1");
    assert_eq!(src.exact_bits(), None);
    assert!(!src.read_exact_i32(&mut Vec::new(), 1));
    let mut out = Vec::new();
    src.read(&mut out, frames);
    assert_eq!(out.len(), frames * 2);
    let norm = |v: i32| v as f64 / 2_147_483_648.0;
    for f in 0..frames {
        let b = f * 6;
        let l = (norm(raw[b]) + c * norm(raw[b + 2]) + c * norm(raw[b + 4])).clamp(-1.0, 1.0);
        let r = (norm(raw[b + 1]) + c * norm(raw[b + 2]) + c * norm(raw[b + 5])).clamp(-1.0, 1.0);
        assert!(
            (out[f * 2] - l).abs() < 1e-12,
            "5.1 L frame {f}: got {} exp {l}",
            out[f * 2]
        );
        assert!(
            (out[f * 2 + 1] - r).abs() < 1e-12,
            "5.1 R frame {f}: got {} exp {r}",
            out[f * 2 + 1]
        );
    }

    // Synthetic mono CAF ALAC: mono is duplicated to stereo and sample-exact.
    let mono: Vec<Vec<i64>> = (0..64).map(|i| vec![(i * 200 - 6400) as i64]).collect();
    let caf = build_alac_caf(&mono, 16, 44_100, 0, 0, 64);
    let mono_path = write_temp_file("alac_mono", "caf", &caf);
    let probe = probe_codec(&mono_path).expect("probe mono alac");
    assert!(probe.is_alac);
    assert_eq!(probe.channels, 1);
    let report = crate::model::scan_path(&mono_path);
    assert_eq!(report.tracks.len(), 1);
    assert_eq!(report.tracks[0].channels, 1);
    assert_eq!(report.tracks[0].format, "ALAC");
    assert!(report.tracks[0].is_lossless());
    let mut src = AlacRawSource::open(&mono_path).expect("open mono alac");
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 64));
    let expected: Vec<i32> = mono
        .iter()
        .flat_map(|f| {
            let l = (f[0] as i32) << 16;
            [l, l]
        })
        .collect();
    assert_eq!(exact, expected);
    let _ = std::fs::remove_file(&mono_path);
}

#[test]
fn alac_gapless_trim_and_seek() {
    // CAF packet table: 18 encoded frames = 5 priming + 10 valid + 3 remainder.
    let samples: Vec<Vec<i64>> = (0..18).map(|i| vec![i * 100, -i * 100]).collect();
    let caf = build_alac_caf(&samples, 16, 48_000, 5, 3, 10);
    let path = write_temp_file("alac_gapless", "caf", &caf);
    let probe = probe_codec(&path).expect("probe gapless");
    assert!(probe.is_alac);
    assert_eq!(probe.trim_start, 5);
    assert_eq!(probe.valid_frames, Some(10));
    assert!((probe.duration - 10.0 / 48_000.0).abs() < 1e-9);
    let mut src = AlacRawSource::open(&path).expect("open gapless");
    assert!((src.duration() - 10.0 / 48_000.0).abs() < 1e-9);
    let mut exact = Vec::new();
    assert!(src.read_exact_i32(&mut exact, 100));
    let expected: Vec<i32> = samples[5..15]
        .iter()
        .flat_map(|f| [(f[0] as i32) << 16, (f[1] as i32) << 16])
        .collect();
    assert_eq!(exact, expected, "priming/remainder must be trimmed");
    // Seek within the valid region: frame 2 => absolute encoded frame 7.
    src.seek(2.25 / 48_000.0);
    let mut tail = Vec::new();
    assert!(src.read_exact_i32(&mut tail, 100));
    let expected_tail: Vec<i32> = samples[7..15]
        .iter()
        .flat_map(|f| [(f[0] as i32) << 16, (f[1] as i32) << 16])
        .collect();
    assert_eq!(tail, expected_tail, "gapless seek");
    src.seek(9.25 / 48_000.0);
    let mut last = Vec::new();
    assert!(src.read_exact_i32(&mut last, 10));
    let last_frame = &samples[14];
    assert_eq!(
        last,
        vec![(last_frame[0] as i32) << 16, (last_frame[1] as i32) << 16]
    );
    let _ = std::fs::remove_file(&path);

    // iTunSMPB field parser (MP4 freeform layout).
    let mut ctx = Vec::new();
    ctx.extend_from_slice(b"iTunSMPB");
    ctx.extend_from_slice(&[0u8; 6]);
    ctx.extend_from_slice(b"data");
    ctx.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0]);
    ctx.extend_from_slice(
        b" 00000000 00000005 00000003 000000000000000A 00000000 00000000 00000000 0000000000000000",
    );
    let parsed = parse_itunsmpb_context(&ctx).expect("parse iTunSMPB");
    assert_eq!(parsed.delay, 5);
    assert_eq!(parsed.padding, 3);
    assert_eq!(parsed.valid_frames, 10);
    assert!(parse_itunsmpb_context(b"iTunSMPB garbage").is_none());
}

mod output_selection {
    use super::super::{
        device::host_display_name,
        AudioSettings, OutputDevice,
        OutputPath::{self, *},
    };

    #[test]
    fn output_path_direct_and_dop() {
        for path in [AlsaHw, Asio, WasapiExclusive, CoreAudioHog] {
            assert!(path.is_direct() && path.allows_dop());
        }
        for path in [AlsaPlugin, WasapiShared, CoreAudioShared, Unknown] {
            assert!(!path.is_direct() && !path.allows_dop());
        }
    }

    #[test]
    fn device_key_roundtrip_and_legacy() {
        let device = |path, id: &str| OutputDevice {
            host_id: "wasapi".into(),
            raw_name: "DAC".into(),
            display_name: "DAC".into(),
            is_default: false,
            interface_id: id.into(),
            path,
        };
        let mut list = [
            device(WasapiShared, "a"),
            device(WasapiExclusive, "a"),
            device(WasapiShared, "b"),
        ];
        let mut settings = AudioSettings::default();
        assert_eq!(settings.device_index(&list), None);
        settings.device_key = "wasapi|DAC".into();
        assert_eq!(settings.device_index(&list), Some(1));
        settings.device_key = list[2].key();
        assert_eq!(settings.device_key, "wasapi|wasapi_shared|b");
        list.swap(0, 2);
        list[0].raw_name = "Renamed".into();
        assert_eq!(settings.device_index(&list), Some(0));
        assert_eq!(settings.device_index(&list[1..]), None);
        assert_eq!(device(WasapiShared, "").key(), "wasapi|wasapi_shared|DAC");
    }

    #[test]
    fn dop_gate_uses_path() {
        assert!(WasapiShared.dop_error().unwrap().contains("системный"));
        assert!(AlsaHw.dop_error().is_none());
        assert!(Asio.dop_error().is_none());
    }

    #[test]
    fn host_display_labels() {
        for (host, id, path) in [
            ("alsa", "hw:1", AlsaHw),
            ("alsa", "plughw:1", AlsaPlugin),
            ("alsa", "default", AlsaPlugin),
            ("wasapi", "id", WasapiShared),
            ("coreaudio", "id", CoreAudioShared),
            ("asio", "id", Asio),
            ("other", "id", Unknown),
        ] {
            assert_eq!(OutputPath::from_host(host, id, "DAC"), path);
            assert!(host_display_name(path, "DAC").starts_with(path.label()));
            assert_eq!(serde_json::to_value(path).unwrap(), path.key());
        }
    }
}

#[test]
fn wasapi_shared_fallback_keeps_endpoint_and_never_allows_dop() {
    use super::{OutputDevice, OutputPath};
    let shared = OutputDevice {
        host_id: "wasapi".into(),
        raw_name: "DAC".into(),
        display_name: "WASAPI shared · DAC".into(),
        interface_id: "endpoint-a".into(),
        path: OutputPath::WasapiShared,
        is_default: true,
    };
    let exclusive = shared.wasapi_variant(OutputPath::WasapiExclusive).unwrap();
    assert_eq!(exclusive.key(), "wasapi|wasapi_exclusive|endpoint-a");
    assert!(!exclusive.is_default);
    assert!(exclusive.is_direct());
    assert!(exclusive.display_name.starts_with("WASAPI exclusive"));
    let fallback = exclusive.wasapi_variant(OutputPath::WasapiShared).unwrap();
    assert_eq!(fallback.key(), shared.key());
    assert!(!fallback.path.allows_dop());
    assert!(!fallback.is_direct());
    assert_eq!(fallback.display_name, shared.display_name);
    let mut unknown = shared;
    unknown.interface_id.clear();
    assert!(unknown
        .wasapi_variant(OutputPath::WasapiExclusive)
        .is_none());
}

#[cfg(windows)]
#[test]
#[ignore = "Requires an idle WASAPI endpoint; plays quiet demo audio"]
fn wasapi_exclusive_output_smoke() {
    use super::{AudioSettings, OutputPath};
    let devices = list_output_devices();
    let endpoint = std::env::var("SHOAL_TEST_ENDPOINT").ok();
    let selected = devices
        .iter()
        .find(|d| {
            d.path == OutputPath::WasapiExclusive
                && endpoint.as_ref().is_none_or(|id| id == &d.interface_id)
        })
        .expect("No matching WASAPI exclusive endpoint");
    let demo = crate::model::Library::new_demo();
    let mut settings = AudioSettings::default();
    settings.volume.level_db = -32.0;
    let engine = AudioEngine::start_with_settings(
        demo.track(1).unwrap(),
        Some(selected),
        0.0,
        &settings,
        true,
        0.0,
    )
    .unwrap();
    assert_eq!(
        engine.info().path,
        OutputPath::WasapiExclusive,
        "{:?}",
        engine.info().path_fallback
    );
    std::thread::sleep(std::time::Duration::from_millis(600));
    assert_eq!(engine.stream_failure(), None);
    assert!(engine.position_secs() > 0.0);
}

#[test]
fn dsd_pcm_prefetch_matches_direct_read_and_seek() {
    use super::prefetch::Prefetch;
    for extension in ["dsf", "dff", "wv"] {
        let path = temp_audio_path("prefetch", extension);
        match extension {
            "dsf" => write_test_dsf(&path),
            "dff" => write_test_dff(&path),
            _ => std::fs::write(
                &path,
                include_bytes!("../../tests/fixtures/wavpack_dsd_fast.wv"),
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

    let mut reference = SourcePlayer::new(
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
        Box::new(super::formats::wav::WavRawSource::open(&wav_path).unwrap()),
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
            Box::new(super::formats::wav::WavRawSource::open(&wav_b_path).unwrap()),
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
            Box::new(super::formats::wav::WavRawSource::open(&wav_b_path).unwrap()),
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
        dsd_pcm.push(decimator.push_byte(&mut state, pair[1]) as f64);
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
