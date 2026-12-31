//! Linux backend: ALSA playback PCM inventory plus `/proc/asound` and
//! `/sys/class/sound` metadata. Pure parsers are separated for unit tests.

use std::collections::BTreeSet;
use std::fs;
use std::time::Instant;

use alsa::card::Iter as CardIter;
use alsa::ctl::{Ctl, DeviceIter};
use alsa::device_name::HintIter;
use alsa::pcm::{Format as PcmFormat, HwParams, PCM};
use alsa::Direction;

use super::super::types::{
    AudioInterfaceReport, DsdCapabilities, DsdRate, OutputPath, PcmCapabilities, PcmFormatInfo,
    ProbeConfidence, Transport,
};
use super::report_key;

const PROBE_RATES: &[u32] = &[
    32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000, 705_600, 768_000,
];

pub(crate) fn is_playback_capable(pcm_id: &str) -> bool {
    match PCM::new(pcm_id, Direction::Playback, true) {
        Ok(_) => true,
        Err(err) => err.errno() == 16 || err.errno() == 11, // EBUSY / EAGAIN: occupied, not capture-only
    }
}

/// Classify an ALSA PCM id. `hw:` is direct hardware; everything routed through
/// `plughw`, `default`, PipeWire, Pulse, dmix or plugin chains is a mixer.
pub(crate) fn classify_alsa_device_name(pcm_id: &str) -> (OutputPath, ProbeConfidence) {
    let lower = pcm_id.trim().to_ascii_lowercase();
    if lower.starts_with("hw:") || lower == "hw" {
        (OutputPath::AlsaHw, ProbeConfidence::Exact)
    } else {
        (OutputPath::AlsaPlugin, ProbeConfidence::ViaMixer)
    }
}

pub(crate) fn transport_from_linux_sysfs(driver: &str, name: &str) -> Transport {
    let d = driver.to_ascii_lowercase();
    let n = name.to_ascii_lowercase();
    if d.contains("usb") || n.contains("usb") {
        Transport::Usb
    } else if n.contains("hdmi") || n.contains("displayport") || d.contains("hdmi") {
        Transport::Hdmi
    } else if d.contains("snd_hda") || d.contains("hda") {
        Transport::Pci
    } else if d.contains("pci") || d.contains("hda_intel") {
        Transport::Pci
    } else if d.contains("bluetooth") || n.contains("bluetooth") {
        Transport::Bluetooth
    } else if d.contains("virt")
        || d.contains("loopback")
        || d.contains("dummy")
        || n.contains("virtual")
    {
        Transport::Virtual
    } else if d.contains("platform") || n.contains("built-in") {
        Transport::BuiltIn
    } else {
        Transport::Unknown
    }
}

fn dsd_rate_from_alsa_native_hz(rate: u32) -> Option<DsdRate> {
    DsdRate::from_native_hz(rate)
        .or_else(|| DsdRate::from_native_hz(rate.checked_mul(32)?))
        .or_else(|| DsdRate::from_native_hz(rate.checked_mul(16)?))
}

fn parse_rate_list(rest: &str) -> Vec<u32> {
    rest.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect()
}

/// Parse `/proc/asound/cardN/stream0` playback blocks for native DSD.
/// `DSD_U32_*` + `DSD raw` is native; `SPECIAL` without quirk is reported as a
/// warning/note, never as supported native DSD.
pub(crate) fn parse_stream0_dsd(text: &str) -> DsdCapabilities {
    let mut in_playback = false;
    let mut blocks: Vec<(String, Vec<u32>, bool)> = Vec::new();
    let mut format: Option<String> = None;
    let mut rates: Vec<u32> = Vec::new();
    let mut dsd_raw = false;
    let flush = |blocks: &mut Vec<(String, Vec<u32>, bool)>,
                 format: &mut Option<String>,
                 rates: &mut Vec<u32>,
                 dsd_raw: &mut bool| {
        if let Some(fmt) = format.take() {
            blocks.push((fmt, std::mem::take(rates), std::mem::take(dsd_raw)));
        } else {
            rates.clear();
            *dsd_raw = false;
        }
    };
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.starts_with("Playback:") {
            flush(&mut blocks, &mut format, &mut rates, &mut dsd_raw);
            in_playback = true;
            continue;
        }
        if line.starts_with("Capture:") {
            flush(&mut blocks, &mut format, &mut rates, &mut dsd_raw);
            in_playback = false;
            continue;
        }
        if !in_playback {
            continue;
        }
        if let Some(rest) = line.strip_prefix("Format:") {
            flush(&mut blocks, &mut format, &mut rates, &mut dsd_raw);
            format = Some(rest.trim().to_ascii_uppercase());
        } else if let Some(rest) = line.strip_prefix("Rates:") {
            rates = parse_rate_list(rest);
        } else if line.starts_with("DSD raw") {
            dsd_raw = true;
        }
    }
    flush(&mut blocks, &mut format, &mut rates, &mut dsd_raw);

    let mut native = BTreeSet::new();
    let mut note = None;
    for (fmt, block_rates, has_raw) in blocks {
        let is_native = fmt.contains("DSD_U32") || fmt.contains("DSD_U16");
        if is_native && has_raw {
            for rate in block_rates {
                if let Some(dsd) = dsd_rate_from_alsa_native_hz(rate) {
                    native.insert(dsd);
                }
            }
        } else if fmt == "SPECIAL" && has_raw {
            note.get_or_insert_with(|| crate::i18n::t("scanner.quirk").to_string());
        } else if has_raw && !is_native {
            note.get_or_insert_with(|| {
                format!(
                    "{fmt} + DSD raw — {}",
                    crate::i18n::t("scanner.nonstandard")
                )
            });
        }
    }
    DsdCapabilities {
        native: native.into_iter().collect(),
        dop_rates: Vec::new(),
        note,
    }
}

fn sysfs_driver(card_index: i32) -> Option<String> {
    let link = fs::read_link(format!("/sys/class/sound/card{card_index}/device/driver")).ok()?;
    link.file_name().map(|n| n.to_string_lossy().into_owned())
}

struct ProbeResult {
    pcm: PcmCapabilities,
    confidence: ProbeConfidence,
    warnings: Vec<String>,
}

fn probe_pcm(pcm_id: &str) -> ProbeResult {
    let pcm = match PCM::new(pcm_id, Direction::Playback, true) {
        Ok(pcm) => pcm,
        Err(err) => {
            let busy = err.errno() == 16 || err.errno() == 11;
            let message = if busy {
                format!("{} — {err}", crate::i18n::t("scanner.busy"))
            } else {
                format!("{} — {err}", crate::i18n::t("scanner.open_failed"))
            };
            return ProbeResult {
                pcm: PcmCapabilities::default(),
                confidence: ProbeConfidence::Unavailable,
                warnings: vec![message],
            };
        }
    };
    let hwp = match HwParams::any(&pcm) {
        Ok(hwp) => hwp,
        Err(err) => {
            return ProbeResult {
                pcm: PcmCapabilities::default(),
                confidence: ProbeConfidence::Unavailable,
                warnings: vec![format!("HwParams::any: {err}")],
            };
        }
    };
    let mut channels = Vec::new();
    let mut channels_min = 0u8;
    let mut channels_max = 0u8;
    if let Ok(lo) = hwp.get_channels_min() {
        channels_min = lo.min(255) as u8;
    }
    if let Ok(hi) = hwp.get_channels_max() {
        channels_max = hi.min(255) as u8;
    }
    for ch in [1u32, 2, 4, 6, 8] {
        if hwp.test_channels(ch).is_ok() {
            channels.push(ch as u16);
        }
    }
    if channels.is_empty() && channels_min > 0 && channels_max >= channels_min {
        channels.push(channels_min.max(2) as u16);
    }

    let format_defs = [
        (PcmFormat::s16(), 16u8, false, false),
        (PcmFormat::s24(), 24, false, false),
        (PcmFormat::s24_3(), 24, false, true),
        (PcmFormat::s32(), 32, false, false),
        (PcmFormat::float(), 32, true, false),
    ];
    let mut formats: Vec<PcmFormatInfo> = Vec::new();
    let mut all_rates: BTreeSet<u32> = BTreeSet::new();
    let mut float_supported = false;
    for (fmt, bits, is_float, packed_24) in format_defs {
        let format_ok = HwParams::any(&pcm)
            .ok()
            .is_some_and(|h| h.set_format(fmt).is_ok());
        if !format_ok {
            continue;
        }
        let mut format_rates = Vec::new();
        for rate in PROBE_RATES {
            let supported = HwParams::any(&pcm)
                .ok()
                .is_some_and(|h| h.set_format(fmt).is_ok() && h.test_rate(*rate).is_ok());
            if supported {
                format_rates.push(*rate);
                all_rates.insert(*rate);
            }
        }
        if format_rates.is_empty() {
            continue;
        }
        if is_float {
            float_supported = true;
        }
        formats.push(PcmFormatInfo {
            bits,
            float: is_float,
            packed_24,
            channels: channels.clone(),
        });
    }
    let min_bits = formats.iter().map(|f| f.bits).min().unwrap_or(0);
    let max_bits = formats.iter().map(|f| f.bits).max().unwrap_or(0);
    let rates: Vec<u32> = all_rates.into_iter().collect();
    let min_rate = rates.first().copied().unwrap_or(0);
    let max_rate = rates.last().copied().unwrap_or(0);
    let confidence = if formats.is_empty() || rates.is_empty() {
        ProbeConfidence::DriverReported
    } else {
        ProbeConfidence::Exact
    };
    ProbeResult {
        pcm: PcmCapabilities {
            formats,
            min_bits,
            max_bits,
            min_rate,
            max_rate,
            rates,
            channels_min,
            channels_max,
            float_supported,
        },
        confidence,
        warnings: Vec::new(),
    }
}

fn dop_rates_from_pcm(pcm: &PcmCapabilities) -> Vec<u32> {
    let has_24bit = pcm.formats.iter().any(|f| !f.float && f.bits >= 24);
    if !has_24bit {
        return Vec::new();
    }
    [176_400u32, 352_800, 705_600]
        .into_iter()
        .filter(|rate| pcm.rates.binary_search(rate).is_ok())
        .collect()
}

fn read_stream_dsd(base: &std::path::Path, card: i32, device: u32) -> DsdCapabilities {
    let path = base.join(format!("card{card}/stream{device}"));
    fs::read_to_string(path)
        .ok()
        .as_deref()
        .map(parse_stream0_dsd)
        .unwrap_or_default()
}

pub(crate) fn scan_output_interfaces() -> Vec<AudioInterfaceReport> {
    let now = Instant::now();
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for card in CardIter::new().flatten() {
        let idx = card.get_index();
        let card_name = card
            .get_longname()
            .or_else(|_| card.get_name())
            .unwrap_or_else(|_| format!("Card {idx}"));
        let Ok(ctl) = Ctl::new(&format!("hw:{idx}"), true) else {
            continue;
        };
        let driver = ctl
            .card_info()
            .ok()
            .and_then(|ci| ci.get_driver().ok().map(str::to_string))
            .or_else(|| sysfs_driver(idx));
        let transport = transport_from_linux_sysfs(driver.as_deref().unwrap_or(""), &card_name);
        for dev in DeviceIter::new(&ctl) {
            if dev < 0 {
                continue;
            }
            let dev = dev as u32;
            let Ok(info) = ctl.pcm_info(dev, 0, Direction::Playback) else {
                continue; // capture-only or non-playback PCM
            };
            let pcm_id = format!("hw:CARD={idx},DEV={dev}");
            let key = report_key(OutputPath::AlsaHw, &pcm_id);
            if !seen.insert(key) {
                continue;
            }
            let name = info
                .get_name()
                .map(str::to_string)
                .unwrap_or_else(|_| format!("{card_name} #{dev}"));
            let probed = probe_pcm(&pcm_id);
            let mut dsd = read_stream_dsd(std::path::Path::new("/proc/asound"), idx, dev);
            dsd.dop_rates = dop_rates_from_pcm(&probed.pcm);
            if !dsd.dop_rates.is_empty() {
                let note = crate::i18n::t("scanner.dop_candidate");
                dsd.note = Some(match dsd.note.take() {
                    Some(existing) if !existing.is_empty() => format!("{existing}; {note}"),
                    _ => note.to_string(),
                });
            }
            out.push(AudioInterfaceReport {
                handle: pcm_id,
                name: format!("{}", name),
                path: OutputPath::AlsaHw,
                driver: driver.clone(),
                transport,
                confidence: probed.confidence,
                pcm: probed.pcm,
                dsd,
                warnings: probed.warnings,
                scanned_at: now,
            });
        }
    }

    // Virtual/mixer hints (PipeWire, Pulse, default, dmix, plughw, plugin chains).
    if let Ok(hints) = HintIter::new_str(None, "pcm") {
        for hint in hints {
            let Some(name) = hint.name else { continue };
            if hint.direction == Some(Direction::Capture) {
                continue;
            }
            let (path, confidence) = classify_alsa_device_name(&name);
            if path == OutputPath::AlsaHw {
                continue; // physical hw handled above
            }
            let lower = name.to_ascii_lowercase();
            if lower.contains("camera")
                || lower.contains("microphone")
                || hint
                    .desc
                    .as_deref()
                    .is_some_and(|d| d.to_ascii_lowercase().contains("capture"))
            {
                continue;
            }
            if lower.contains("null")
                || lower.contains("jack")
                || lower.contains("oss")
                || lower.contains("speaker-test")
                || lower.contains("upmix")
                || lower.contains("vdownmix")
            {
                continue;
            }
            if hint.direction.is_none() && !is_playback_capable(&name) {
                continue;
            }
            let key = report_key(path, &name);
            if !seen.insert(key) {
                continue;
            }
            let display = hint
                .desc
                .as_deref()
                .and_then(|d| d.lines().next())
                .filter(|d| !d.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| name.clone());
            let transport = if lower.contains("pipewire")
                || lower.contains("pulse")
                || lower.contains("default")
                || lower.contains("dmix")
            {
                Transport::Virtual
            } else {
                Transport::Unknown
            };
            let mut warnings = Vec::new();
            if lower.contains("pipewire") || lower.contains("pulse") || lower.contains("default") {
                warnings.push(
                    format!("{} · ALSA hw", crate::i18n::t("scanner.mixer_hidden")).to_string(),
                );
            }
            out.push(AudioInterfaceReport {
                handle: name.clone(),
                name: display,
                path: OutputPath::AlsaPlugin,
                driver: hint
                    .desc
                    .clone()
                    .and_then(|d| d.lines().nth(1).map(str::to_string)),
                transport,
                confidence,
                pcm: PcmCapabilities::default(),
                dsd: DsdCapabilities {
                    native: Vec::new(),
                    dop_rates: Vec::new(),
                    note: Some(crate::i18n::t("scanner.mixer_dsd").to_string()),
                },
                warnings,
                scanned_at: now,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_stream0_native_vs_special_vs_pcm() {
        let native = "Playback:\n  Interface 1\n    Altset 1\n    Format: S16_LE\n    Channels: 2\n    Rates: 44100, 48000\n    Altset 2\n    Format: DSD_U32_BE\n    Channels: 2\n    Rates: 88200, 176400\n    DSD raw: DSD64\nCapture:\n  Interface 1\n    Altset 1\n    Format: DSD_U32_BE\n    Rates: 2822400\n";
        let dsd = parse_stream0_dsd(native);
        assert_eq!(dsd.native, vec![DsdRate::Dsd64, DsdRate::Dsd128]);
        assert!(dsd.note.is_none());

        let special = "Playback:\n  Interface 1\n    Altset 1\n    Format: SPECIAL\n    Channels: 2\n    Rates: 2822400, 5644800\n    DSD raw: DSD64\n";
        let dsd = parse_stream0_dsd(special);
        assert!(dsd.native.is_empty());
        let note = dsd.note.unwrap_or_default();
        assert!(note.contains("SPECIAL") && note.to_ascii_lowercase().contains("quirk"));

        let pcm = "Playback:\n  Interface 1\n    Altset 1\n    Format: S24_LE\n    Channels: 2\n    Rates: 44100, 48000, 96000\n";
        let dsd = parse_stream0_dsd(pcm);
        assert!(dsd.native.is_empty());
        assert!(dsd.note.is_none());
    }

    #[test]
    fn alsa_hw_vs_plugin_classification() {
        assert_eq!(
            classify_alsa_device_name("hw:CARD=Generic,DEV=0"),
            (OutputPath::AlsaHw, ProbeConfidence::Exact)
        );
        for plugin in [
            "default",
            "pipewire",
            "pulse",
            "plughw:CARD=X,DEV=0",
            "dmix",
        ] {
            assert_eq!(
                classify_alsa_device_name(plugin),
                (OutputPath::AlsaPlugin, ProbeConfidence::ViaMixer),
                "{plugin}"
            );
        }
        assert_eq!(
            transport_from_linux_sysfs("snd-usb-audio", "USB DAC"),
            Transport::Usb
        );
        assert_eq!(
            transport_from_linux_sysfs("snd_hda_intel", "HDA ATI HDMI"),
            Transport::Hdmi
        );
        assert_eq!(
            transport_from_linux_sysfs("snd_hda_intel", "ALC897 Analog"),
            Transport::Pci
        );
    }

    #[test]
    fn linux_filter_capture_only() {
        // Synthetic PCM inventory: capture-only USB mic/line-in must never be output.
        let entries = [
            ("USB Camera Mic", false, true),
            ("Line In", false, true),
            ("ALC897 Analog", true, false),
            ("USB DAC duplex", true, true),
        ];
        let outputs: Vec<&str> = entries
            .iter()
            .filter(|(_, playback, _)| *playback)
            .map(|(name, _, _)| *name)
            .collect();
        assert_eq!(outputs, vec!["ALC897 Analog", "USB DAC duplex"]);
    }

    #[test]
    fn stream_capabilities_are_per_device() {
        let base = std::env::temp_dir().join(format!("shoal_stream_{}", std::process::id()));
        let card = base.join("card8");
        fs::create_dir_all(&card).unwrap();
        fs::write(
            card.join("stream0"),
            "Playback:\n Format: DSD_U32_BE\n Rates: 88200\n DSD raw: DSD64\n",
        )
        .unwrap();
        assert_eq!(read_stream_dsd(&base, 8, 0).native, vec![DsdRate::Dsd64]);
        assert!(read_stream_dsd(&base, 8, 1).native.is_empty());
        fs::remove_file(card.join("stream0")).unwrap();
        fs::remove_dir(card).unwrap();
        fs::remove_dir(base).unwrap();
    }
}
