use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{BufferSize, Device, SampleFormat, StreamConfig};

use super::types::{
    DsdRate, OutputBitDepth, OutputDevice, OutputFormatSettings, OutputPath, OutputRatePolicy,
};

#[derive(Clone)]
struct DeviceEntry {
    device: Device,
    info: OutputDevice,
}

const MAX_DEVICE_NAME_CHARS: usize = 28;

/// Converts a raw host device name into a short human-friendly label.
pub fn friendly_device_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return crate::i18n::t("common.system_output").to_string();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "default" || lower == "sysdefault" {
        return crate::i18n::t("common.system_output").to_string();
    }
    if lower.contains("discard") || lower.contains("null") {
        return crate::i18n::t("common.system_output").to_string();
    }
    if lower.contains("pipewire") {
        return "PipeWire Audio".to_string();
    }
    if lower.contains("pulse") {
        return "PulseAudio".to_string();
    }
    truncate_chars(trimmed, MAX_DEVICE_NAME_CHARS)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('…');
    out
}

fn is_pseudo_output(raw: &str, display: &str) -> bool {
    let r = raw.to_lowercase();
    let d = display.to_lowercase();
    let probe = format!("{r} {d}");
    probe.contains("rate converter")
        || probe.contains("plugin using")
        || probe.contains("discard all samples")
        || probe.contains("speex")
        || probe.contains("upmix")
        || probe.contains("vdownmix")
        || probe.contains("jack audio connection kit")
        || probe.contains("open sound system")
        || r == "null"
        || d == "null"
        || r == "jack"
        || r == "oss"
}

fn device_priority(host_id: &str, raw: &str, direct: bool) -> (u8, u8) {
    // Keep everyday desktop / native outputs first inside the default host.
    let display = friendly_device_name(raw);
    let lower = raw.to_lowercase();
    let within = if host_id == "asio" {
        0
    } else if direct {
        // For direct hardware prefer USB DACs, then analog cards, HDMI last.
        if lower.contains("usb") {
            0
        } else if lower.contains("hdmi") {
            2
        } else {
            1
        }
    } else if display == "PipeWire Audio" {
        0
    } else if display == "PulseAudio" {
        1
    } else if display == crate::i18n::t("common.system_output") {
        2
    } else if lower.contains("hdmi") {
        3
    } else if lower.contains("usb") {
        4
    } else {
        5
    };
    let host = match host_id {
        "asio" => 1,
        _ => 0,
    };
    (host, within)
}

pub(crate) fn host_display_name(path: OutputPath, raw: &str) -> String {
    let base = friendly_device_name(raw);
    format!("{} · {}", path.label(), base)
}

/// Enumerates usable output devices across every compiled-in host.
///
/// The system default host is listed first; on Windows builds with the
/// optional `asio` feature, ASIO devices are added as native paths. On Linux,
/// cpal exposes ALSA hardware devices (`hw:CARD=...`) which are marked native.
fn enumerate_devices() -> Vec<DeviceEntry> {
    let default_host = cpal::default_host();
    let default_host_id = default_host.id().to_string();
    let mut hosts = vec![default_host];
    for id in cpal::available_hosts() {
        if id.to_string() == default_host_id {
            continue;
        }
        if let Ok(host) = cpal::host_from_id(id) {
            hosts.push(host);
        }
    }

    let mut entries: Vec<DeviceEntry> = Vec::new();
    let mut seen_keys: Vec<(String, String)> = Vec::new();

    for host in hosts {
        let host_id = host.id().to_string();
        let is_default_host = host_id == default_host_id;
        let default_raw = host.default_output_device().map(|d| d.to_string());
        let mut local: Vec<DeviceEntry> = Vec::new();
        let Ok(devices) = host.output_devices() else {
            continue;
        };
        for device in devices {
            let raw_name = device.to_string();
            let description = device.description().ok();
            if description
                .as_ref()
                .is_some_and(|d| matches!(d.direction(), cpal::DeviceDirection::Input))
            {
                continue; // capture-only endpoints never belong in the output list
            }
            let pcm_id = device
                .id()
                .map(|id| id.id().to_string())
                .unwrap_or_default();
            // plughw does software format conversion, so it is not a native path.
            if host_id == "alsa" && pcm_id.starts_with("plughw:") {
                continue;
            }
            if host_id == "alsa"
                && !pcm_id.is_empty()
                && !description
                    .as_ref()
                    .is_some_and(|d| matches!(d.direction(), cpal::DeviceDirection::Output))
                && !super::scan::is_alsa_playback_capable(&pcm_id)
            {
                continue; // hints with unknown direction that cannot open playback (USB mic/line-in)
            }
            let key_name = if pcm_id.is_empty() {
                raw_name.clone()
            } else {
                pcm_id.clone()
            };
            let key = (host_id.clone(), key_name.clone());
            if seen_keys.contains(&key) {
                continue;
            }
            let path = OutputPath::from_host(&host_id, &pcm_id, &raw_name);
            let is_default = if host_id == "alsa" {
                pcm_id == "default"
            } else {
                is_default_host
                    && default_raw
                        .as_deref()
                        .map(|d| d == raw_name)
                        .unwrap_or(false)
            };
            let display_probe = friendly_device_name(&raw_name);
            // Filter ALSA helper/plugin outputs that are not real destinations.
            if host_id == "alsa"
                && is_pseudo_output(&raw_name, &display_probe)
                && !(pcm_id == "default")
            {
                continue;
            }
            let display_name = host_display_name(path, &raw_name);
            seen_keys.push(key);
            let can_exclude = path == OutputPath::WasapiShared && !pcm_id.is_empty();
            local.push(DeviceEntry {
                device,
                info: OutputDevice {
                    raw_name,
                    display_name,
                    is_default,
                    host_id: host_id.clone(),
                    interface_id: key_name,
                    path,
                },
            });
            if can_exclude {
                let shared = local.last().unwrap();
                if let Some(info) = shared.info.wasapi_variant(OutputPath::WasapiExclusive) {
                    local.push(DeviceEntry {
                        device: shared.device.clone(),
                        info,
                    });
                }
            }
            #[cfg(target_os = "macos")]
            if path == OutputPath::CoreAudioShared && !pcm_id.is_empty() {
                let shared = local.last().unwrap();
                if let Some(info) = shared.info.coreaudio_variant(OutputPath::CoreAudioHog) {
                    local.push(DeviceEntry {
                        device: shared.device.clone(),
                        info,
                    });
                }
            }
        }
        local.sort_by_key(|entry| {
            device_priority(&host_id, &entry.info.raw_name, entry.info.is_direct())
        });
        entries.extend(local);
    }

    // On some systems deviceless setups return nothing; leave the list empty
    // so the UI can present a usable fallback label.
    entries.sort_by_key(|entry| {
        let host_rank = if entry.info.host_id == default_host_id {
            0
        } else {
            1
        };
        let direct_rank = if entry.info.is_direct() { 0 } else { 1 };
        let prio = device_priority(
            &entry.info.host_id,
            &entry.info.raw_name,
            entry.info.is_direct(),
        );
        (host_rank, direct_rank, prio)
    });
    entries
}

/// Enumerates output devices of every available host, deduplicated by host+name.
pub fn list_output_devices() -> Vec<OutputDevice> {
    enumerate_devices()
        .into_iter()
        .map(|entry| entry.info)
        .collect()
}

/// Re-enumeration can change list order between display and playback.
pub(crate) fn resolve_device(
    selected: Option<&OutputDevice>,
) -> Result<(Device, String, String, OutputPath), String> {
    if let Some(selected) = selected {
        let key = selected.key();
        let entry = enumerate_devices()
            .into_iter()
            .find(|e| e.info.key() == key)
            .ok_or_else(|| format!("Устройство недоступно: {}", selected.display_name))?;
        return Ok((
            entry.device,
            entry.info.raw_name,
            entry.info.interface_id,
            entry.info.path,
        ));
    }
    let host = cpal::default_host();
    let host_id = host.id().to_string();
    match host.default_output_device() {
        Some(device) => {
            let raw_name = device.to_string();
            let pcm_id = device
                .id()
                .map(|id| id.id().to_string())
                .unwrap_or_default();
            let path = OutputPath::from_host(&host_id, &pcm_id, &raw_name);
            Ok((device, raw_name, pcm_id, path))
        }
        None => Err(crate::i18n::t("error.no_output_device").to_string()),
    }
}

pub(crate) fn format_info(format: SampleFormat) -> (String, u8) {
    match format {
        SampleFormat::F32 => (crate::i18n::t("audio.output.bit_float").to_string(), 32),
        SampleFormat::F64 => ("64-bit float".to_string(), 64),
        SampleFormat::I24 => (crate::i18n::t("audio.output.bit_24").to_string(), 24),
        SampleFormat::I32 => (crate::i18n::t("audio.output.bit_32").to_string(), 32),
        SampleFormat::I16 => (crate::i18n::t("audio.output.bit_16").to_string(), 16),
        SampleFormat::I64 => ("64 бит".to_string(), 64),
        SampleFormat::I8 => ("8 бит".to_string(), 8),
        SampleFormat::U8 => ("8 бит".to_string(), 8),
        SampleFormat::U16 => (crate::i18n::t("audio.output.bit_16").to_string(), 16),
        SampleFormat::U24 => (crate::i18n::t("audio.output.bit_24").to_string(), 24),
        SampleFormat::U32 => (crate::i18n::t("audio.output.bit_32").to_string(), 32),
        SampleFormat::U64 => ("64 бит".to_string(), 64),
        _ => ("неизвестно".to_string(), 0),
    }
}

/// Preference rank of sample formats we can build streams for; lower is better.
fn format_rank(format: SampleFormat) -> Option<u8> {
    match format {
        // Integer formats first: they avoid an extra float conversion on the
        // bit-perfect PCM path; F32/F64 remain supported fallbacks.
        SampleFormat::I24 => Some(0),
        SampleFormat::I32 => Some(1),
        SampleFormat::I16 => Some(2),
        SampleFormat::F32 => Some(3),
        SampleFormat::F64 => Some(4),
        SampleFormat::I64 => Some(5),
        SampleFormat::I8 => Some(6),
        SampleFormat::U8 => Some(7),
        SampleFormat::U16 => Some(8),
        SampleFormat::U32 => Some(9),
        SampleFormat::U64 => Some(10),
        _ => None,
    }
}

fn format_rank_for_policy(format: SampleFormat, policy: OutputBitDepth) -> Option<u32> {
    let base = format_rank(format)? as u32;
    match policy {
        OutputBitDepth::Auto => Some(base),
        OutputBitDepth::Bits16 => match format {
            SampleFormat::I16 => Some(0),
            _ => None,
        },
        OutputBitDepth::Bits24 => match format {
            SampleFormat::I24 => Some(0),
            _ => None,
        },
        OutputBitDepth::Bits32 => match format {
            SampleFormat::I32 => Some(0),
            _ => None,
        },
        OutputBitDepth::Float32 => match format {
            SampleFormat::F32 => Some(0),
            _ => None,
        },
    }
}

/// Selects the stream config honoring Output Format settings (rate policy,
/// requested bit depth and device-default mode). Falls back to Auto formats
/// when a strict bit-depth policy is not supported by the device.
pub(crate) fn choose_output_config(
    device: &Device,
    source_rate: u32,
    fmt: &OutputFormatSettings,
) -> Result<(StreamConfig, SampleFormat), String> {
    let source_rate = if source_rate == 0 {
        48_000
    } else {
        source_rate
    };
    let desired_rate = match fmt.rate_policy {
        OutputRatePolicy::SourceRate => source_rate,
        OutputRatePolicy::Fixed => fmt.fixed_rate.max(1),
        OutputRatePolicy::DeviceDefault => source_rate,
    };

    if fmt.rate_policy == OutputRatePolicy::DeviceDefault {
        if let Ok(default_config) = device.default_output_config() {
            let format = default_config.sample_format();
            if format_rank(format).is_some()
                && default_config.channels() > 0
                && default_config.sample_rate() > 0
                && (fmt.bit_depth == OutputBitDepth::Auto
                    || format_rank_for_policy(format, fmt.bit_depth).is_some())
            {
                return Ok((default_config.config(), format));
            }
        }
    }

    for strict in [true, false] {
        let policy = if strict {
            fmt.bit_depth
        } else {
            OutputBitDepth::Auto
        };
        let mut best: Option<(u32, StreamConfig, SampleFormat)> = None;
        if let Ok(ranges) = device.supported_output_configs() {
            for range in ranges {
                let format = range.sample_format();
                let rank = match format_rank_for_policy(format, policy) {
                    Some(r) => r,
                    None => continue,
                };
                let channels = range.channels();
                if channels == 0 {
                    continue;
                }
                let min_rate = range.min_sample_rate();
                let max_rate = range.max_sample_rate();
                if min_rate == 0 || max_rate < min_rate {
                    continue;
                }
                let exact = desired_rate >= min_rate && desired_rate <= max_rate;
                let rate = desired_rate.clamp(min_rate, max_rate);
                let channel_cost: u32 = match channels {
                    2 => 0,
                    1 => 2,
                    _ => 1,
                };
                let rate_cost: u32 = if exact { 0 } else { 1 };
                let score = channel_cost * 100 + rate_cost * 20 + rank;
                let better = best.as_ref().map(|b| score < b.0).unwrap_or(true);
                if better {
                    best = Some((
                        score,
                        StreamConfig {
                            channels,
                            sample_rate: rate,
                            buffer_size: BufferSize::Default,
                        },
                        format,
                    ));
                }
            }
        }
        if let Some((_, config, format)) = best {
            return Ok((config, format));
        }
        if !strict {
            break;
        }
    }

    if let Ok(default_config) = device.default_output_config() {
        let format = default_config.sample_format();
        if format_rank(format).is_some() && default_config.channels() > 0 {
            return Ok((default_config.config(), format));
        }
    }
    Err(crate::i18n::t("error.format_selection_failed").to_string())
}

pub(crate) fn choose_stream_config(
    device: &Device,
    desired_rate: u32,
    prefer_source_rate: bool,
) -> Result<(StreamConfig, SampleFormat), String> {
    let desired = if desired_rate == 0 {
        48000
    } else {
        desired_rate
    };

    // Device-default mode: use the device's own default format and rate when possible.
    if !prefer_source_rate {
        if let Ok(default_config) = device.default_output_config() {
            let format = default_config.sample_format();
            if format_rank(format).is_some()
                && default_config.channels() > 0
                && default_config.sample_rate() > 0
            {
                return Ok((default_config.config(), format));
            }
        }
        // Fallback: the first usable supported output config.
        if let Ok(ranges) = device.supported_output_configs() {
            for range in ranges {
                let format = range.sample_format();
                if format_rank(format).is_none() {
                    continue;
                }
                let channels = range.channels();
                let min_rate = range.min_sample_rate();
                let max_rate = range.max_sample_rate();
                if channels == 0 || min_rate == 0 || max_rate < min_rate {
                    continue;
                }
                let rate = desired.clamp(min_rate, max_rate);
                return Ok((
                    StreamConfig {
                        channels,
                        sample_rate: rate,
                        buffer_size: BufferSize::Default,
                    },
                    format,
                ));
            }
        }
        return Err(crate::i18n::t("error.format_selection_failed").to_string());
    }

    // Source-rate mode: prefer 2 channels at the source rate with a hi-res format.
    let mut best: Option<(u32, StreamConfig, SampleFormat)> = None;

    if let Ok(ranges) = device.supported_output_configs() {
        for range in ranges {
            let format = range.sample_format();
            let rank = match format_rank(format) {
                Some(r) => u32::from(r),
                None => continue,
            };
            let channels = range.channels();
            if channels == 0 {
                continue;
            }
            let min_rate = range.min_sample_rate();
            let max_rate = range.max_sample_rate();
            if min_rate == 0 || max_rate < min_rate {
                continue;
            }
            let exact = desired >= min_rate && desired <= max_rate;
            let rate = desired.clamp(min_rate, max_rate);
            let channel_cost: u32 = match channels {
                2 => 0,
                1 => 2,
                _ => 1,
            };
            let rate_cost: u32 = if exact { 0 } else { 1 };
            let score = channel_cost * 100 + rate_cost * 20 + rank;
            let better = match &best {
                Some((best_score, _, _)) => score < *best_score,
                None => true,
            };
            if better {
                let config = StreamConfig {
                    channels,
                    sample_rate: rate,
                    buffer_size: BufferSize::Default,
                };
                best = Some((score, config, format));
            }
        }
    }

    if let Some((_, config, format)) = best {
        return Ok((config, format));
    }

    // Fallback: the device's own default config.
    if let Ok(default_config) = device.default_output_config() {
        let format = default_config.sample_format();
        if format_rank(format).is_some() && default_config.channels() > 0 {
            return Ok((default_config.config(), format));
        }
    }

    Err(crate::i18n::t("error.format_selection_failed").to_string())
}

/// DoP needs an exact sample rate and a 24-bit PCM container. I24 is preferred;
/// I32 is also valid because DoP uses the 24 most significant bits.
pub(crate) fn choose_dop_config(
    device: &Device,
    dop_rate: u32,
) -> Result<(StreamConfig, SampleFormat), String> {
    let mut best: Option<(u8, StreamConfig, SampleFormat)> = None;
    if let Ok(ranges) = device.supported_output_configs() {
        for range in ranges {
            if range.channels() != 2 {
                continue;
            }
            let format = range.sample_format();
            let rank = match format {
                SampleFormat::I24 => 0u8,
                SampleFormat::I32 => 1u8,
                _ => continue,
            };
            if dop_rate < range.min_sample_rate() || dop_rate > range.max_sample_rate() {
                continue;
            }
            let better = best.as_ref().map(|b| rank < b.0).unwrap_or(true);
            if better {
                best = Some((
                    rank,
                    StreamConfig {
                        channels: 2,
                        sample_rate: dop_rate,
                        buffer_size: BufferSize::Default,
                    },
                    format,
                ));
            }
        }
    }
    if let Some((_, config, format)) = best {
        return Ok((config, format));
    }
    if let Ok(default_config) = device.default_output_config() {
        let format = default_config.sample_format();
        if default_config.channels() == 2
            && default_config.sample_rate() == dop_rate
            && matches!(format, SampleFormat::I24 | SampleFormat::I32)
        {
            return Ok((default_config.config(), format));
        }
    }
    Err(tr!("error.dop_unsupported_rate", rate = dop_rate))
}

pub(crate) fn native_dsd_rates_from(
    ranges: &[(SampleFormat, u16, u32, u32)],
) -> Vec<crate::audio::DsdRate> {
    use crate::audio::DsdRate;
    let mut out = Vec::new();
    for rate in DsdRate::ALL {
        let word = rate.word_rate();
        if ranges.iter().any(|(fmt, ch, min, max)| {
            *fmt == SampleFormat::DsdU32 && *ch == 2 && *min <= word && word <= *max
        }) {
            out.push(rate);
        }
    }
    out
}

pub(crate) fn supported_native_dsd_rates(device: &Device) -> Vec<crate::audio::DsdRate> {
    let mut ranges = Vec::new();
    if let Ok(configs) = device.supported_output_configs() {
        for range in configs {
            ranges.push((
                range.sample_format(),
                range.channels(),
                range.min_sample_rate(),
                range.max_sample_rate(),
            ));
        }
    }
    native_dsd_rates_from(&ranges)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stream0Dsd {
    NativeU32Be,
    RawWithoutQuirk,
    NoRawDsd,
}

pub(crate) fn classify_stream0(text: &str) -> Stream0Dsd {
    let mut has_u32 = false;
    let mut has_special = false;
    let mut has_raw = false;
    for line in text.lines() {
        let lower = line.trim().to_ascii_lowercase();
        if lower.contains("format:") && lower.contains("dsd_u32") {
            has_u32 = true;
        }
        if lower.contains("format:") && lower.contains("special") {
            has_special = true;
        }
        if lower.contains("dsd raw") {
            has_raw = true;
        }
    }
    if has_u32 {
        Stream0Dsd::NativeU32Be
    } else if has_special && has_raw {
        Stream0Dsd::RawWithoutQuirk
    } else {
        Stream0Dsd::NoRawDsd
    }
}

#[cfg(target_os = "linux")]
fn stream0_status(pcm_id: &str) -> String {
    let token = if let Some(rest) = pcm_id.strip_prefix("hw:CARD=") {
        rest.split(',').next().unwrap_or(rest).to_string()
    } else if let Some(rest) = pcm_id.strip_prefix("hw:") {
        rest.split(',').next().unwrap_or(rest).to_string()
    } else {
        return "недоступен".into();
    };
    for idx in 0..32 {
        let id = std::fs::read_to_string(format!("/proc/asound/card{idx}/id"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if id != token && idx.to_string() != token {
            continue;
        }
        let text = std::fs::read_to_string(format!("/proc/asound/card{idx}/stream0"))
            .or_else(|_| std::fs::read_to_string(format!("/proc/asound/card{idx}/stream1")))
            .unwrap_or_default();
        if text.is_empty() {
            return "недоступен".into();
        }
        return match classify_stream0(&text) {
            Stream0Dsd::NativeU32Be => "DSD_U32_BE".into(),
            Stream0Dsd::RawWithoutQuirk => {
                "SPECIAL + DSD raw (нужен kernel quirk/обновление ядра)".into()
            }
            Stream0Dsd::NoRawDsd => "DSD raw отсутствует (только DoP/PCM)".into(),
        };
    }
    "недоступен".into()
}

#[cfg(not(target_os = "linux"))]
fn stream0_status(_pcm_id: &str) -> String {
    "недоступен".into()
}

/// Human-readable audio device/capability report for `--audio-diag`.
pub fn diagnostics_report() -> String {
    use std::fmt::Write;

    let mut out = String::new();
    let _ = writeln!(out, "Shoal audio diagnostics");
    let devices = enumerate_devices();
    let outputs: Vec<_> = devices.iter().map(|e| e.info.clone()).collect();
    let interface_scan = super::scan_output_interfaces();
    let interface_reports = interface_scan.interfaces;
    let state = super::asio::Host::scan(&outputs);
    let built = if matches!(state, super::asio::Host::Unsupported) {
        "unsupported"
    } else {
        "built"
    };
    let _ = writeln!(out, "ASIO host: {built} — {}", state.status());
    if let super::asio::Host::Ready(drivers) = state {
        for d in drivers {
            let _ = writeln!(out, "    {}", d.label());
        }
    }
    let mp3 = crate::settings::load_settings().audio.mp3_enhance;
    let mp3_mode = if !mp3.enabled {
        "выкл"
    } else if mp3.cutoff_hz.is_none() {
        "авто (гейт >160 кбит/с для MP3)"
    } else {
        "ручной срез"
    };
    let _ = writeln!(
        out,
        "MP3 DSP: {mp3_mode} · mix={:.2} air={:.2} softness={:.2} drive={:.2} cutoff={} ceiling={:.1} dB",
        mp3.master_mix,
        mp3.air,
        mp3.softness,
        mp3.drive,
        mp3.cutoff_hz
            .map(|hz| format!("{hz} Hz"))
            .unwrap_or_else(|| "auto".to_string()),
        mp3.limiter_ceiling_db
    );
    let _ = writeln!(
        out,
        "    оценка среза: 64k={} Hz, 96k={} Hz, 128k={} Hz, 160k={} Hz, 192k={} Hz, 320k={} Hz",
        super::estimated_mp3_cutoff_hz(64),
        super::estimated_mp3_cutoff_hz(96),
        super::estimated_mp3_cutoff_hz(128),
        super::estimated_mp3_cutoff_hz(160),
        super::estimated_mp3_cutoff_hz(192),
        super::estimated_mp3_cutoff_hz(320),
    );
    if devices.is_empty() {
        let _ = writeln!(out, "Устройства вывода не найдены.");
        return out;
    }
    for (idx, entry) in devices.iter().enumerate() {
        let info = &entry.info;
        let _ = writeln!(
            out,
            "\n[{idx}] {} | host={} | path={} | direct={} | default={}",
            info.display_name,
            info.host_id,
            info.path.key(),
            info.is_direct(),
            info.is_default
        );
        let _ = writeln!(
            out,
            "    raw: {} | key: {} | id: {}",
            info.raw_name,
            info.key(),
            info.interface_id
        );
        if let Some(report) = super::scan::report_for_device(info, &interface_reports) {
            let _ = writeln!(
                out,
                "    scan: handle={} path={} driver={} transport={} confidence={} pcm=({}) dsd_native=({}) dop=({})",
                report.handle,
                report.path.key(),
                report.driver.as_deref().unwrap_or("-"),
                super::format_transport_code(report.transport),
                super::format_confidence_code(report.confidence),
                super::pcm_summary(&report.pcm),
                super::dsd_summary(&report.dsd).0,
                super::dsd_summary(&report.dsd).1
            );
            if let Some(note) = &report.dsd.note {
                let _ = writeln!(out, "    dsd note: {note}");
            }
            for warning in &report.warnings {
                let _ = writeln!(out, "    warning: {warning}");
            }
        }
        if info.path == OutputPath::WasapiExclusive {
            let _ = writeln!(
                out,
                "    endpoint: {}. Формат и DoP проверяются при открытии в exclusive.",
                info.interface_id
            );
            continue;
        }
        let mut range_tuples: Vec<(SampleFormat, u16, u32, u32)> = Vec::new();
        match entry.device.supported_output_configs() {
            Ok(ranges) => {
                let mut shown = 0usize;
                for range in ranges {
                    range_tuples.push((
                        range.sample_format(),
                        range.channels(),
                        range.min_sample_rate(),
                        range.max_sample_rate(),
                    ));
                    if shown < 24 {
                        let _ = writeln!(
                            out,
                            "    {:?} ch={} {}..{} Hz",
                            range.sample_format(),
                            range.channels(),
                            range.min_sample_rate(),
                            range.max_sample_rate()
                        );
                        shown += 1;
                    }
                }
                if shown == 0 {
                    let _ = writeln!(out, "    (нет поддерживаемых конфигураций)");
                } else if range_tuples.len() > 24 {
                    let _ = writeln!(
                        out,
                        "    ... (ещё {} конфигураций)",
                        range_tuples.len() - 24
                    );
                }
            }
            Err(err) => {
                let _ = writeln!(out, "    ошибка перечисления конфигураций: {err}");
            }
        }
        let native = native_dsd_rates_from(&range_tuples);
        let native_text = if native.is_empty() {
            "нет".to_string()
        } else {
            native
                .iter()
                .map(|r| format!("{} ({} Hz)", r.label(), r.word_rate()))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let _ = writeln!(out, "    Native DSD (DsdU32): {native_text}");
        if cfg!(target_os = "linux")
            && info.host_id == "alsa"
            && info.interface_id.starts_with("hw:")
        {
            let _ = writeln!(out, "    stream0: {}", stream0_status(&info.interface_id));
        }
        if let Some(reason) = info.path.dop_error() {
            let _ = writeln!(out, "    DoP: нет — {reason}");
            continue;
        }
        for rate in DsdRate::ALL {
            let dop_rate = rate.dop_rate();
            match choose_dop_config(&entry.device, dop_rate) {
                Ok((_, fmt)) => {
                    let _ = writeln!(out, "    DoP {} ({dop_rate} Hz): доступен формат {fmt:?}, поддержка ЦАП не проверена", rate.label());
                }
                Err(err) => {
                    let _ = writeln!(out, "    DoP {} ({dop_rate} Hz): нет — {err}", rate.label());
                }
            }
        }
    }
    out
}
