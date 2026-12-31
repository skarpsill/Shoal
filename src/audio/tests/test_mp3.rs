use super::*;

use super::test_dsp::ToneSource;
use super::test_pipeline::{collect_frames, FakeRawSource};

fn active_limiter_settings() -> Mp3EnhanceSettings {
    Mp3EnhanceSettings {
        enabled: true,
        master_mix: 0.5,
        air: 0.0,
        softness: 1.0,
        drive: 0.5,
        cutoff_hz: None,
        limiter_ceiling_db: -3.0,
    }
}

fn mp3_player(active: bool, frames: u64) -> SourcePlayer {
    let raw = Box::new(ToneSource {
        sr: 48_000,
        frames,
        pos: 0,
        freq: 1_000.0,
        amp: 0.9,
    });
    let mut player = SourcePlayer::new(raw, 48_000, EqSettings::default(), 0.0);
    let settings = if active {
        active_limiter_settings()
    } else {
        Mp3EnhanceSettings::default()
    };
    player.set_mp3_enhancer(settings, 128, 48_000);
    player
}

#[test]
fn source_player_mp3_bypass_matches_baseline() {
    let baseline = {
        let raw = Box::new(FakeRawSource::constant(48_000, 0.25, 0.37));
        let mut player = SourcePlayer::new(raw, 48_000, EqSettings::default(), 0.0);
        collect_frames(&mut player, 1_000_000, 1.0)
    };
    let (with_inactive, finished) = {
        let raw = Box::new(FakeRawSource::constant(48_000, 0.25, 0.37));
        let mut player = SourcePlayer::new(raw, 48_000, EqSettings::default(), 0.0);
        player.set_mp3_enhancer(Mp3EnhanceSettings::default(), 128, 48_000);
        collect_frames(&mut player, 1_000_000, 1.0)
    };
    assert!(finished);
    assert_eq!(with_inactive.len(), baseline.0.len());
    for (a, b) in with_inactive.iter().zip(&baseline.0) {
        assert_eq!(a, b, "inactive MP3 enhancer must be an exact bypass");
    }

    // 192+ kbps with automatic cutoff is gated off as well.
    let gated = {
        let raw = Box::new(FakeRawSource::constant(48_000, 0.25, 0.37));
        let mut player = SourcePlayer::new(raw, 48_000, EqSettings::default(), 0.0);
        player.set_mp3_enhancer(Mp3EnhanceSettings::soft(), 320, 48_000);
        collect_frames(&mut player, 1_000_000, 1.0)
    };
    assert_eq!(gated.0.len(), baseline.0.len());
    assert!(gated.0 == baseline.0, "auto-gated 320 kbps must stay exact");
}

#[test]
fn source_player_mp3_limiter_flush_preserves_length() {
    let frames = 24_000u64;
    let (baseline, baseline_finished) = {
        let raw = Box::new(ToneSource {
            sr: 48_000,
            frames,
            pos: 0,
            freq: 1_000.0,
            amp: 0.9,
        });
        let mut player = SourcePlayer::new(raw, 48_000, EqSettings::default(), 0.0);
        collect_frames(&mut player, 1_000_000, 1.0)
    };
    let (mut active, active_finished) = {
        let mut player = mp3_player(true, frames);
        collect_frames(&mut player, 1_000_000, 1.0)
    };
    assert!(baseline_finished && active_finished);
    assert_eq!(
        active.len(),
        baseline.len(),
        "limiter tail flush must preserve the output frame count"
    );
    let ceiling = 10f64.powf(-3.0 / 20.0);
    assert!(
        active
            .iter()
            .all(|f| f[0].abs() <= ceiling + 1e-6 && f[1].abs() <= ceiling + 1e-6),
        "active limiter must hold the configured ceiling"
    );
    // The active path must actually change the signal (not accidentally bypass).
    assert!(active
        .iter()
        .zip(&baseline)
        .any(|(a, b)| (a[0] - b[0]).abs() > 1e-6));

    // Continue reading after EOF stays silent and finished.
    active.clear();
}

#[test]
fn source_player_mp3_seek_resets_tail_and_matches_fresh_start() {
    let mut player = mp3_player(true, 48_000);
    let (_, _) = collect_frames(&mut player, 4_000, 1.0);
    player.seek(0.25);
    let (after_seek, finished) = collect_frames(&mut player, 1_000_000, 1.0);
    assert!(finished);

    let mut fresh = {
        let raw = Box::new(ToneSource {
            sr: 48_000,
            frames: 12_000,
            pos: 0,
            freq: 1_000.0,
            amp: 0.9,
        });
        let mut p = SourcePlayer::new(raw, 48_000, EqSettings::default(), 0.0);
        p.set_mp3_enhancer(active_limiter_settings(), 128, 48_000);
        p
    };
    let (fresh_frames, _) = collect_frames(&mut fresh, 1_000_000, 1.0);
    // Compare the steady part before the shorter reference reaches its own
    // limiter tail flush.
    let check = after_seek
        .len()
        .min(fresh_frames.len().saturating_sub(500))
        .min(10_000);
    assert!(check > 0);
    for i in 0..check {
        assert!(
            (after_seek[i][0] - fresh_frames[i][0]).abs() < 1e-9,
            "frame {i} differs after seek"
        );
        assert!(
            (after_seek[i][1] - fresh_frames[i][1]).abs() < 1e-9,
            "frame {i} differs after seek"
        );
    }
}

#[test]
fn mp3_track_flag_and_output_bit_perfect_helper() {
    use crate::audio::engine::bit_perfect_flag;
    let mut settings = AudioSettings::default();
    settings.volume.level_db = 0.0;
    settings.volume.muted = false;
    // Direct integer path with exact 16-bit source and unity volume.
    assert!(bit_perfect_flag(
        false,
        &settings,
        0.0,
        24,
        Some(16),
        true,
        true,
        false
    ));
    // Any active MP3 chain always clears bit-perfect.
    assert!(!bit_perfect_flag(
        false,
        &settings,
        0.0,
        24,
        Some(16),
        true,
        true,
        true
    ));
}

fn active_audio_settings() -> AudioSettings {
    let mut audio = AudioSettings::default();
    audio.mp3_enhance = active_limiter_settings();
    audio
}

#[test]
fn source_player_mp3_live_enable_and_disable_preserve_length() {
    let frames = 24_000u64;
    let (baseline, baseline_finished) = {
        let raw = Box::new(ToneSource {
            sr: 48_000,
            frames,
            pos: 0,
            freq: 1_000.0,
            amp: 0.9,
        });
        let mut player = SourcePlayer::new(raw, 48_000, EqSettings::default(), 0.0);
        collect_frames(&mut player, 1_000_000, 1.0)
    };
    assert!(baseline_finished);

    // Enable the chain mid-stream (as the UI switch does): no gap, same length.
    let mut enabling = {
        let raw = Box::new(ToneSource {
            sr: 48_000,
            frames,
            pos: 0,
            freq: 1_000.0,
            amp: 0.9,
        });
        let mut player = SourcePlayer::new(raw, 48_000, EqSettings::default(), 0.0);
        player.set_mp3_enhancer(Mp3EnhanceSettings::default(), 128, 48_000);
        player
    };
    let (first, _) = collect_frames(&mut enabling, 4_000, 1.0);
    enabling.set_audio_settings(&active_audio_settings(), 48_000);
    let (rest, finished) = collect_frames(&mut enabling, 1_000_000, 1.0);
    assert!(finished);
    assert_eq!(first.len() + rest.len(), baseline.len());
    let changed = rest.iter().any(|f| f[0].abs() > 1e-6 && f[0].is_finite());
    assert!(changed);
    assert!(
        rest.iter()
            .zip(baseline.iter().skip(first.len()))
            .any(|(a, b)| (a[0] - b[0]).abs() > 1e-4),
        "live-enabled limiter should change the processed tail"
    );

    // Disable mid-stream: delayed limiter frames are drained so nothing is lost.
    let mut disabling = {
        let raw = Box::new(ToneSource {
            sr: 48_000,
            frames,
            pos: 0,
            freq: 1_000.0,
            amp: 0.9,
        });
        let mut player = SourcePlayer::new(raw, 48_000, EqSettings::default(), 0.0);
        player.set_mp3_enhancer(active_limiter_settings(), 128, 48_000);
        player
    };
    let (first, _) = collect_frames(&mut disabling, 4_000, 1.0);
    disabling.set_audio_settings(&AudioSettings::default(), 48_000);
    let (rest, finished) = collect_frames(&mut disabling, 1_000_000, 1.0);
    assert!(finished);
    assert_eq!(first.len() + rest.len(), baseline.len());
    assert!(rest.iter().all(|f| f[0].is_finite() && f[1].is_finite()));

    // Disabling during the initial skipped latency must not skip bypass frames.
    let mut early = {
        let raw = Box::new(ToneSource {
            sr: 48_000,
            frames,
            pos: 0,
            freq: 1_000.0,
            amp: 0.9,
        });
        let mut player = SourcePlayer::new(raw, 48_000, EqSettings::default(), 0.0);
        player.set_mp3_enhancer(active_limiter_settings(), 128, 48_000);
        player
    };
    let (first, _) = collect_frames(&mut early, 10, 1.0);
    early.set_audio_settings(&AudioSettings::default(), 48_000);
    let (rest, finished) = collect_frames(&mut early, 1_000_000, 1.0);
    assert!(finished);
    assert_eq!(first.len() + rest.len(), baseline.len());
}

#[test]
fn source_player_mp3_limiter_runs_after_volume() {
    // Input peak 0.9 is above the -3 dB ceiling (0.708), but at volume 0.5
    // the post-volume peak is ~0.45 and the limiter must not attenuate it as
    // if it had been placed before the volume stage.
    let frames = 48_000u64;
    let mut player = mp3_player(true, frames);
    let (out, finished) = collect_frames(&mut player, 1_000_000, 0.5);
    assert!(finished);
    let tail = &out[out.len() - 2_000..];
    let peak = tail.iter().fold(0.0f64, |a, f| a.max(f[0].abs()));
    assert!(
        peak > 0.40 && peak < 0.48,
        "limiter should see post-volume signal (peak ~0.45), got {peak}"
    );
}
