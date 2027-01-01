//! Persistent application settings stored in `<Documents>/Shoal/settings.json`,
//! next to the library and cover cache so a reinstall picks them up immediately.
//!
//! Audio settings are kept separate from `session.json` (window/queue/position).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::audio::AudioSettings;
use crate::storage::data_dir;

pub(crate) const SETTINGS_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AppSettings {
    pub version: u32,
    pub language: String,
    pub show_quality: bool,
    pub updates: crate::updates::Preferences,
    pub decoding: Decoding,
    pub grouping: crate::grouping::Preferences,
    pub button_tips: bool,
    pub audio: AudioSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            language: "ru".into(),
            show_quality: true,
            updates: Default::default(),
            decoding: Default::default(),
            grouping: Default::default(),
            button_tips: true,
            audio: AudioSettings::default(),
        }
    }
}

fn settings_path(dir: &Path) -> PathBuf {
    dir.join("settings.json")
}

fn backup_path(dir: &Path) -> PathBuf {
    dir.join("settings.json.bak")
}

fn read_settings_file(path: &Path) -> Option<AppSettings> {
    let bytes = fs::read(path).ok()?;
    let parsed: AppSettings = serde_json::from_slice(&bytes).ok()?;
    if parsed.version != SETTINGS_VERSION {
        return None;
    }
    Some(parsed)
}

/// Legacy migration: when settings.json does not exist yet, pick up the old
/// audio fields from session.json (volume/muted/dsd_pcm) before they are
/// dropped from the session format.
fn migrate_from_session(dir: &Path) -> Option<AppSettings> {
    let bytes = fs::read(dir.join("session.json")).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let mut settings = AppSettings::default();
    if let Some(v) = value.get("volume").and_then(|v| v.as_f64()) {
        // Old quadratic 0..1 slider -> approximate dB.
        let linear = v.clamp(0.0, 1.0).powi(2).max(1e-6);
        settings.audio.volume.level_db = (20.0 * linear.log10() as f64).clamp(-60.0, 0.0) as f32;
    }
    if let Some(m) = value.get("muted").and_then(|v| v.as_bool()) {
        settings.audio.volume.muted = m;
    }
    if let Some(key) = value.get("dsd_pcm").and_then(|v| v.as_str()) {
        settings.audio.dsd_pcm_ratio = crate::audio::DsdPcmRatio::from_key(key);
    }
    Some(settings)
}

pub(crate) fn load_settings() -> AppSettings {
    load_settings_from(&data_dir())
}

pub(crate) fn load_settings_from(dir: &Path) -> AppSettings {
    if let Some(settings) = read_settings_file(&settings_path(dir)) {
        return settings;
    }
    if let Some(settings) = read_settings_file(&backup_path(dir)) {
        crate::diagnostics::log_warn(
            "settings",
            "settings.json unreadable; restored from settings.json.bak",
        );
        eprintln!("settings.json is unreadable; restored from settings.json.bak");
        return settings;
    }
    if let Some(migrated) = migrate_from_session(dir) {
        let _ = fs::create_dir_all(dir);
        let _ = save_settings_to(dir, &migrated);
        return migrated;
    }
    let settings = AppSettings::default();
    let _ = fs::create_dir_all(dir);
    let _ = save_settings_to(dir, &settings);
    settings
}

pub(crate) fn save_settings(settings: &AppSettings) -> Result<(), String> {
    save_settings_to(&data_dir(), settings)
}

pub(crate) fn save_settings_to(dir: &Path, settings: &AppSettings) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("не удалось создать каталог данных: {e}"))?;
    let json = serde_json::to_vec_pretty(settings)
        .map_err(|e| format!("ошибка сериализации настроек: {e}"))?;
    let path = settings_path(dir);
    let tmp = dir.join("settings.json.tmp");
    fs::write(&tmp, &json).map_err(|e| format!("не удалось записать settings.json: {e}"))?;
    if path.exists() {
        let _ = fs::copy(&path, backup_path(dir));
    }
    #[cfg(target_os = "windows")]
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    fs::rename(&tmp, &path).map_err(|e| format!("не удалось заменить settings.json: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{DsdMode, PeqFilterKind};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "shoal-settings-{tag}-{}-{nanos}",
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

    #[test]
    fn settings_roundtrip_and_backup() {
        let dir = TempDir::new("roundtrip");
        let mut settings = AppSettings::default();
        assert_eq!(load_settings_from(&dir.0).audio.volume.level_db, -6.0);
        let previous: AppSettings = serde_json::from_str(r#"{"version":1}"#).unwrap();
        assert_eq!(previous.language, "ru");
        assert_eq!(previous.audio.readahead_mb, 100);
        assert!(previous.show_quality && previous.button_tips);
        assert!(!previous.updates.auto);
        settings.updates.auto = true;
        settings.updates.beta = false;
        settings.language = "zh-CN".into();
        settings.show_quality = false;
        settings.button_tips = false;
        settings.audio.dsd_mode = DsdMode::Dop;
        settings.audio.eq.enabled = true;
        settings.audio.eq.gains_db[3] = 4.5;
        settings.audio.peq.enabled = true;
        settings.audio.peq.bands.push(crate::audio::PeqBand {
            kind: PeqFilterKind::HighPass,
            freq_hz: 40.0,
            ..Default::default()
        });
        settings.audio.channel.mono = true;
        settings.audio.crossfeed.enabled = true;
        settings.audio.leveling.mode = crate::audio::LevelingMode::Album;
        settings.audio.mp3_enhance = crate::audio::Mp3EnhanceSettings {
            enabled: true,
            master_mix: 0.55,
            air: 0.33,
            softness: 0.44,
            drive: 0.66,
            cutoff_hz: Some(15_000),
            limiter_ceiling_db: -1.5,
        };
        save_settings_to(&dir.0, &settings).expect("save");
        let loaded = load_settings_from(&dir.0);
        assert_eq!(loaded.language, settings.language);
        assert!(!loaded.show_quality && !loaded.button_tips);
        assert!(loaded.updates.auto && !loaded.updates.beta);
        assert_eq!(loaded.audio, settings.audio);
        assert!(dir.0.join("settings.json").is_file());
        // A second save keeps the previous file in .bak.
        settings.audio.preamp_db = -3.0;
        save_settings_to(&dir.0, &settings).expect("save 2");
        assert!(dir.0.join("settings.json.bak").is_file());
        fs::write(dir.0.join("settings.json"), b"garbage").expect("corrupt");
        let restored = load_settings_from(&dir.0);
        assert_eq!(restored.audio.preamp_db, 0.0);
    }

    #[test]
    fn mp3_enhance_settings_roundtrip_and_old_json_default() {
        let dir = TempDir::new("mp3");
        let mut settings = AppSettings::default();
        assert_eq!(
            settings.audio.mp3_enhance,
            crate::audio::Mp3EnhanceSettings::default()
        );
        assert!(!settings.audio.mp3_enhance.enabled);
        settings.audio.mp3_enhance = crate::audio::Mp3EnhanceSettings {
            enabled: true,
            master_mix: 0.6,
            air: 0.4,
            softness: 0.35,
            drive: 0.45,
            cutoff_hz: Some(17_000),
            limiter_ceiling_db: -2.0,
        };
        save_settings_to(&dir.0, &settings).expect("save mp3 settings");
        let loaded = load_settings_from(&dir.0);
        assert_eq!(loaded.audio.mp3_enhance, settings.audio.mp3_enhance);
        // Old settings.json without the field keeps the safe disabled default.
        let old: AppSettings = serde_json::from_str(r#"{"version":1,"audio":{}}"#).unwrap();
        assert_eq!(
            old.audio.mp3_enhance,
            crate::audio::Mp3EnhanceSettings::default()
        );
        let partial: AppSettings =
            serde_json::from_str(r#"{"version":1,"audio":{"mp3_enhance":{"enabled":true}}}"#)
                .unwrap();
        assert!(partial.audio.mp3_enhance.enabled);
        assert_eq!(partial.audio.mp3_enhance.master_mix, 0.35);
    }

    #[test]
    fn legacy_session_audio_is_migrated_once() {
        let dir = TempDir::new("migrate");
        fs::write(
            dir.0.join("session.json"),
            br#"{"volume":0.7,"muted":true,"dsd_pcm":"x8"}"#,
        )
        .expect("write session");
        let loaded = load_settings_from(&dir.0);
        assert!(loaded.audio.volume.muted);
        assert_eq!(loaded.audio.dsd_pcm_ratio, crate::audio::DsdPcmRatio::X8);
        assert!(dir.0.join("settings.json").is_file());
    }
}

pub const ENCODINGS: [&str; 5] = ["Auto", "windows-1251", "Shift_JIS", "EUC-JP", "UTF-8"];
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Decoding {
    pub auto: bool,
    pub cue: usize,
    pub playlist: usize,
}
impl Default for Decoding {
    fn default() -> Self {
        Self {
            auto: true,
            cue: 0,
            playlist: 0,
        }
    }
}
static DECODING: std::sync::RwLock<Decoding> = std::sync::RwLock::new(Decoding {
    auto: true,
    cue: 0,
    playlist: 0,
});
impl Decoding {
    pub fn install(self) {
        if let Ok(mut d) = DECODING.write() {
            *d = self
        }
    }
}
pub fn repair_enabled() -> bool {
    DECODING.read().map_or(true, |d| d.auto)
}
pub fn decode_list(path: &Path, bytes: &[u8]) -> String {
    use shoal::playlist_text::*;
    let d = DECODING.read().map(|v| *v).unwrap_or_default();
    let kind = PlaylistKind::from_path(path);
    let index = if matches!(kind, PlaylistKind::Cue) {
        d.cue
    } else {
        d.playlist
    };
    let Some(enc) = ENCODINGS
        .get(index)
        .and_then(|s| encoding_rs::Encoding::for_label(s.as_bytes()))
    else {
        return crate::playlists::decode_text(bytes);
    };
    decode_playlist_text_with_options(
        bytes,
        kind,
        &DecodeOptions {
            fallback_encoding: enc,
            ..Default::default()
        },
    )
    .into_text()
}
