//! Output audio interface inventory: PCM/DSD capabilities, driver/transport
//! and the route (hardware, mixer or ASIO). Platform backends fill the common
//! report; the UI/CLI only consume these safe types.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[allow(dead_code)]
mod parse;
#[cfg(target_os = "windows")]
mod windows;

use std::collections::HashMap;
use std::time::Instant;

use super::types::{
    AudioInterfaceReport, DsdCapabilities, OutputDevice, OutputPath, PcmCapabilities,
    ProbeConfidence, Transport,
};

pub(crate) struct ScanReport {
    pub interfaces: Vec<AudioInterfaceReport>,
    pub scanned_at: Instant,
}

pub(crate) fn is_alsa_playback_capable(pcm_id: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        linux::is_playback_capable(pcm_id)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pcm_id;
        true
    }
}

pub(crate) fn report_key(path: OutputPath, handle: &str) -> String {
    format!("{}|{}", path.key(), handle)
}

/// Match a cpal/UI output device to its scanner report by stable handle first,
/// then by raw name (legacy ALSA/PipeWire naming).
pub(crate) fn report_for_device<'a>(
    device: &OutputDevice,
    reports: &'a [AudioInterfaceReport],
) -> Option<&'a AudioInterfaceReport> {
    if !device.interface_id.is_empty() {
        if let Some(report) = reports
            .iter()
            .find(|r| r.path == device.path && r.handle == device.interface_id)
        {
            return Some(report);
        }
    }
    reports.iter().find(|r| {
        r.path == device.path && (r.handle == device.raw_name || r.name == device.raw_name)
    })
}

#[allow(dead_code)]
pub(crate) fn report_map_for_devices(
    devices: &[OutputDevice],
    reports: &[AudioInterfaceReport],
) -> HashMap<String, AudioInterfaceReport> {
    let mut out = HashMap::new();
    for device in devices {
        if let Some(report) = report_for_device(device, reports) {
            out.insert(report_key(report.path, &report.handle), report.clone());
        }
    }
    out
}

/// True when a report with the same stable handle exists for a different
/// route (for example ALSA hw vs plugin, or WASAPI shared vs exclusive).
/// Physical capabilities from that other route must never be substituted.
pub(crate) fn report_has_other_path(
    device: &OutputDevice,
    reports: &[AudioInterfaceReport],
) -> bool {
    let matches_handle = |handle: &str| {
        (!device.interface_id.is_empty() && handle == device.interface_id)
            || handle == device.raw_name
    };
    reports
        .iter()
        .any(|r| r.path != device.path && matches_handle(&r.handle))
}

/// Background-thread entry point. Never touches the audio callback.
pub(crate) fn scan_output_interfaces() -> ScanReport {
    let scanned_at = Instant::now();
    #[cfg(target_os = "linux")]
    let interfaces = linux::scan_output_interfaces();
    #[cfg(target_os = "windows")]
    let interfaces = windows::scan_output_interfaces();
    #[cfg(target_os = "macos")]
    let interfaces = macos::scan_output_interfaces();
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    let interfaces = fallback_scan_output_interfaces();
    ScanReport {
        interfaces,
        scanned_at,
    }
}

/// Conservative inventory for platforms whose native property APIs are still
/// being wired: it only uses cpal's output-device list and never claims physical
/// capabilities for a mixer/shared path.
#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub(crate) fn fallback_scan_output_interfaces() -> Vec<AudioInterfaceReport> {
    use super::list_output_devices;
    let now = Instant::now();
    let mut out = Vec::new();
    for device in list_output_devices() {
        let direct = device.is_direct();
        let confidence = if direct {
            ProbeConfidence::DriverReported
        } else {
            ProbeConfidence::ViaMixer
        };
        let (native_note, dop_note) = if device.path == OutputPath::Asio {
            (
                Some("ASIO: native DSD не подтверждён драйвером".to_string()),
                Some("DoP: проверяется драйвером".to_string()),
            )
        } else if device.path == OutputPath::WasapiShared
            || device.path == OutputPath::WasapiExclusive
        {
            (
                Some("WASAPI не предоставляет native DSD; проверяется только через ASIO/вендорский драйвер".to_string()),
                if device.path == OutputPath::WasapiExclusive {
                    Some("WASAPI exclusive: DoP — кандидат по 24-bit PCM и частоте DSD/16, проверить на ЦАП".to_string())
                } else {
                    Some("WASAPI shared: DoP недоступен через микшер".to_string())
                },
            )
        } else {
            (
                Some("CoreAudio не предоставляет native DSD; используйте DoP".to_string()),
                Some("DoP: 24-bit PCM на частоте DSD/16, проверить на ЦАП".to_string()),
            )
        };
        out.push(AudioInterfaceReport {
            handle: if device.interface_id.is_empty() {
                device.raw_name.clone()
            } else {
                device.interface_id.clone()
            },
            name: device.display_name.clone(),
            path: device.path,
            driver: Some(device.host_id.clone()),
            transport: Transport::Unknown,
            confidence,
            pcm: PcmCapabilities::default(),
            dsd: DsdCapabilities {
                native: Vec::new(),
                dop_rates: Vec::new(),
                note: match (native_note, dop_note) {
                    (Some(n), Some(d)) => Some(format!("{n}; {d}")),
                    (Some(n), None) => Some(n),
                    _ => None,
                },
            },
            warnings: Vec::new(),
            scanned_at: now,
        });
    }
    out
}

pub(crate) fn confidence_text(confidence: ProbeConfidence) -> String {
    crate::i18n::t(match confidence {
        ProbeConfidence::Exact => "scanner.confidence_exact",
        ProbeConfidence::DriverReported => "scanner.confidence_driver",
        ProbeConfidence::ViaMixer => "scanner.confidence_mixer",
        ProbeConfidence::Unavailable => "scanner.confidence_unavailable",
    })
    .to_string()
}

pub(crate) fn transport_text(transport: Transport) -> String {
    crate::i18n::t(match transport {
        Transport::Usb => "scanner.bus_usb",
        Transport::Pci => "scanner.bus_pci",
        Transport::Hdmi => "scanner.bus_hdmi",
        Transport::BuiltIn => "scanner.bus_builtin",
        Transport::Bluetooth => "scanner.bus_bluetooth",
        Transport::Virtual => "scanner.bus_virtual",
        Transport::Network => "scanner.bus_network",
        Transport::Unknown => "scanner.bus_unknown",
    })
    .to_string()
}

pub(crate) fn pcm_summary(pcm: &PcmCapabilities) -> String {
    if !pcm.has_data() {
        return crate::i18n::t("scanner.unknown_value").to_string();
    }
    let bits = if pcm.max_bits == 0 {
        crate::i18n::t("scanner.unknown_value").to_string()
    } else if pcm.min_bits == pcm.max_bits || pcm.min_bits == 0 {
        crate::i18n::format("scanner.pcm_bits", &[("bits", pcm.max_bits.to_string())])
    } else {
        crate::i18n::format(
            "scanner.pcm_bits_range",
            &[
                ("min", pcm.min_bits.to_string()),
                ("max", pcm.max_bits.to_string()),
            ],
        )
    };
    let rates = if pcm.max_rate == 0 {
        crate::i18n::t("scanner.unknown_value").to_string()
    } else if pcm.min_rate == 0 || pcm.min_rate == pcm.max_rate {
        format_rate_hz(pcm.max_rate)
    } else {
        format!(
            "{}–{}",
            format_rate_hz(pcm.min_rate),
            format_rate_hz(pcm.max_rate)
        )
    };
    let extra = if pcm.float_supported { " · float" } else { "" };
    format!("{bits} · {rates}{extra}")
}

pub(crate) fn dsd_summary(dsd: &DsdCapabilities) -> (String, String) {
    let native = if dsd.native.is_empty() {
        crate::i18n::t("scanner.no").to_string()
    } else {
        let first = dsd
            .native
            .iter()
            .min_by_key(|r| r.native_hz())
            .map(|r| r.label())
            .unwrap_or("");
        let last = dsd
            .native
            .iter()
            .max_by_key(|r| r.native_hz())
            .map(|r| r.label())
            .unwrap_or("");
        if first == last {
            first.to_string()
        } else {
            format!("{first}–{last}")
        }
    };
    let dop = if dsd.dop_rates.is_empty() {
        crate::i18n::t("scanner.no").to_string()
    } else {
        let labels: Vec<String> = dsd
            .dop_rates
            .iter()
            .map(|rate| {
                if *rate == 176_400 {
                    "DSD64".to_string()
                } else if *rate == 352_800 {
                    "DSD128".to_string()
                } else if *rate == 705_600 {
                    "DSD256".to_string()
                } else {
                    format_rate_hz(*rate)
                }
            })
            .collect();
        labels.join(", ")
    };
    (native, dop)
}

fn format_rate_hz(rate: u32) -> String {
    if rate >= 1_000_000 {
        format!("{:.1} МГц", rate as f64 / 1_000_000.0).replace('.', ",")
    } else {
        let khz = rate as f64 / 1000.0;
        if (khz - khz.round()).abs() < 0.005 {
            format!("{} кГц", khz.round() as u32)
        } else {
            format!("{khz:.1} кГц").replace('.', ",")
        }
    }
}

pub(crate) fn format_transport_code(transport: Transport) -> &'static str {
    match transport {
        Transport::Usb => "USB",
        Transport::Pci => "PCI",
        Transport::Hdmi => "HDMI",
        Transport::BuiltIn => "built-in",
        Transport::Bluetooth => "Bluetooth",
        Transport::Virtual => "virtual",
        Transport::Network => "network",
        Transport::Unknown => "unknown",
    }
}

pub(crate) fn format_confidence_code(confidence: ProbeConfidence) -> &'static str {
    match confidence {
        ProbeConfidence::Exact => "exact",
        ProbeConfidence::DriverReported => "driver-reported",
        ProbeConfidence::ViaMixer => "via-mixer",
        ProbeConfidence::Unavailable => "unavailable",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::types::{DsdRate, OutputDevice, PcmFormatInfo};

    fn report(handle: &str, path: OutputPath, name: &str) -> AudioInterfaceReport {
        AudioInterfaceReport {
            handle: handle.into(),
            name: name.into(),
            path,
            driver: Some("test".into()),
            transport: Transport::Usb,
            confidence: ProbeConfidence::Exact,
            pcm: PcmCapabilities {
                formats: vec![PcmFormatInfo {
                    bits: 24,
                    float: false,
                    packed_24: false,
                    channels: vec![2],
                }],
                min_bits: 24,
                max_bits: 24,
                min_rate: 48_000,
                max_rate: 48_000,
                rates: vec![48_000],
                channels_min: 2,
                channels_max: 2,
                float_supported: false,
            },
            dsd: DsdCapabilities::default(),
            warnings: Vec::new(),
            scanned_at: Instant::now(),
        }
    }

    #[test]
    fn scan_report_maps_by_handle() {
        let device = OutputDevice {
            raw_name: "DAC raw".into(),
            display_name: "DAC".into(),
            is_default: false,
            host_id: "alsa".into(),
            interface_id: "hw:CARD=X,DEV=0".into(),
            path: OutputPath::AlsaHw,
        };
        let reports = vec![
            report("hw:CARD=X,DEV=0", OutputPath::AlsaHw, "DAC"),
            report("hw:CARD=X,DEV=0", OutputPath::AlsaPlugin, "DAC mixer"),
        ];
        let found = report_for_device(&device, &reports).expect("report by handle");
        assert_eq!(found.path, OutputPath::AlsaHw);
        assert_eq!(found.name, "DAC");
        // Same handle for a different path must not be mixed up.
        let plugin_device = OutputDevice {
            path: OutputPath::AlsaPlugin,
            host_id: "alsa".into(),
            ..device.clone()
        };
        let found = report_for_device(&plugin_device, &reports).expect("plugin report");
        assert_eq!(found.path, OutputPath::AlsaPlugin);
        // Fallback by raw_name when the stable handle was empty.
        let legacy = OutputDevice {
            raw_name: "hw:CARD=X,DEV=0".into(),
            interface_id: String::new(),
            ..device.clone()
        };
        assert_eq!(
            report_for_device(&legacy, &reports).map(|r| r.name.as_str()),
            Some("DAC")
        );
        let map = report_map_for_devices(&[legacy], &reports);
        assert_eq!(map.len(), 1);
        assert!(map.contains_key(&report_key(OutputPath::AlsaHw, "hw:CARD=X,DEV=0")));

        // Same handle on another route must not lend its physical caps.
        let only_hw = vec![report("hw:CARD=X,DEV=0", OutputPath::AlsaHw, "DAC")];
        assert!(report_for_device(&plugin_device, &only_hw).is_none());
        assert!(report_has_other_path(&plugin_device, &only_hw));
        assert!(!report_has_other_path(&device, &only_hw));

        // Selected device survives a rescan/list rebuild through its stable key.
        let selected_key = device.key();
        let rebuilt = vec![
            OutputDevice {
                raw_name: "different display".into(),
                display_name: "DAC renamed".into(),
                ..device.clone()
            },
            OutputDevice {
                raw_name: "Other".into(),
                interface_id: "hw:CARD=Y,DEV=0".into(),
                ..device.clone()
            },
        ];
        let preserved = rebuilt
            .iter()
            .position(|d| d.key() == selected_key)
            .expect("selected device key preserved");
        assert_eq!(preserved, 0);
        assert_ne!(rebuilt[0].key(), rebuilt[1].key());
    }

    #[test]
    fn display_confidence_and_labels() {
        crate::i18n::set("ru");
        assert_ne!(
            confidence_text(ProbeConfidence::Exact),
            confidence_text(ProbeConfidence::ViaMixer)
        );
        assert!(confidence_text(ProbeConfidence::ViaMixer).contains("микшер"));
        assert_eq!(OutputPath::AlsaHw.label(), "ALSA hw");
        assert_eq!(OutputPath::AlsaPlugin.label(), "ALSA plugin");
        assert!(pcm_summary(&PcmCapabilities::default()).contains("не определено"));
        let pcm = PcmCapabilities {
            min_bits: 16,
            max_bits: 32,
            min_rate: 44_100,
            max_rate: 384_000,
            rates: vec![44_100, 384_000],
            ..PcmCapabilities::default()
        };
        let summary = pcm_summary(&pcm);
        assert!(summary.contains("16–32") && summary.contains("44,1") && summary.contains("384"));
        let dsd = DsdCapabilities {
            native: vec![DsdRate::Dsd64, DsdRate::Dsd128],
            dop_rates: vec![176_400],
            note: None,
        };
        let (native, dop) = dsd_summary(&dsd);
        assert_eq!(native, "DSD64–DSD128");
        assert_eq!(dop, "DSD64");
    }
}
