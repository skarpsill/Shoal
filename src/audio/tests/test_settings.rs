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

#[test]
fn mp3_cutoff_estimator_map_and_presets() {
    use crate::audio::types::{estimated_mp3_cutoff_hz, Mp3EnhanceSettings};
    assert_eq!(estimated_mp3_cutoff_hz(0), 16_000);
    assert_eq!(estimated_mp3_cutoff_hz(64), 11_000);
    assert_eq!(estimated_mp3_cutoff_hz(128), 16_000);
    assert_eq!(estimated_mp3_cutoff_hz(160), 17_500);
    assert_eq!(estimated_mp3_cutoff_hz(320), 20_000);
    let s = Mp3EnhanceSettings::soft();
    assert!(s.enabled);
    assert_eq!(s.master_mix, 0.35);
    assert_eq!(s.air, 0.20);
    assert_eq!(s.softness, 0.20);
    assert!(s.limiter_ceiling_db <= -0.1);
    let m = Mp3EnhanceSettings::medium();
    assert!(m.enabled);
    assert_eq!(m.master_mix, 0.60);
    assert_eq!(m.air, 0.40);
    assert_eq!(m.softness, 0.35);
    assert_eq!(m.drive, 0.45);
    assert_eq!(m.cutoff_hz, None);
    assert_eq!(m.limiter_ceiling_db, -1.0);
    let d = Mp3EnhanceSettings::default();
    assert!(!d.enabled);
    assert_eq!(d.master_mix, 0.35);
    assert_eq!(d.air, 0.20);
    assert_eq!(d.softness, 0.20);
    assert_eq!(d.drive, 0.30);
    assert_eq!(d.limiter_ceiling_db, -1.0);
    assert!(m.active_for(128, 44_100));
    assert!(m.active_for(160, 44_100));
    assert!(!m.active_for(192, 44_100));
    let mut manual = m;
    manual.cutoff_hz = Some(15_000);
    assert!(manual.active_for(320, 44_100));
    assert!(s.active_for(128, 44_100));
    assert!(!s.active_for(192, 44_100));
    let mut manual = s;
    manual.cutoff_hz = Some(16_000);
    assert!(manual.active_for(320, 44_100));
}
