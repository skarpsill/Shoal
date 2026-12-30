//! Pure platform parsers and capability helpers shared by the scanner
//! backends and unit tests. No OS APIs are called here.

use crate::audio::types::{PcmCapabilities, PcmFormatInfo, Transport};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FormatCandidate {
    pub bits: u8,
    /// `wBitsPerSample` container width in bits (for example 32 for valid-24).
    pub container_bits: u8,
    pub float: bool,
}

/// Formats probed for WASAPI exclusive mode. 24-bit candidates are reported
/// with `bits = 24`; the container width depends on the driver (valid-24 in
/// 32-bit or 24-bit container).
pub(crate) fn windows_format_candidates() -> Vec<FormatCandidate> {
    vec![
        FormatCandidate {
            bits: 16,
            container_bits: 16,
            float: false,
        },
        FormatCandidate {
            bits: 24,
            container_bits: 24,
            float: false,
        },
        FormatCandidate {
            bits: 24,
            container_bits: 32,
            float: false,
        },
        FormatCandidate {
            bits: 32,
            container_bits: 32,
            float: false,
        },
        FormatCandidate {
            bits: 32,
            container_bits: 32,
            float: true,
        },
    ]
}

/// Map a Windows device enumerator name (`PKEY_Device_EnumeratorName`) to a
/// transport. HDMI/DisplayPort adapters enumerate as `HDAUDIO`; their friendly
/// name carries the display hint, so pass both.
pub(crate) fn parse_windows_transport(enum_name: &str, friendly_name: &str) -> Transport {
    let e = enum_name.trim().to_ascii_uppercase();
    let n = friendly_name.to_ascii_lowercase();
    if e.contains("USB") {
        Transport::Usb
    } else if e.contains("BTH") || e.contains("BLUETOOTH") || n.contains("bluetooth") {
        Transport::Bluetooth
    } else if n.contains("hdmi")
        || n.contains("displayport")
        || n.contains("display audio")
        || e.contains("HDMI")
    {
        Transport::Hdmi
    } else if e.contains("HDAUDIO") || e.contains("PCI") || e.contains("ACPI") {
        Transport::Pci
    } else if e.contains("SWD") || e.contains("ROOT") || e.contains("VIRTUAL") {
        Transport::Virtual
    } else if e.contains("DISPLAY") {
        Transport::Hdmi
    } else {
        Transport::Unknown
    }
}

/// Shared/offloader DoP candidates: only 24-bit PCM rates at DSD/16. The
/// caller checks that these rates were actually supported.
pub(crate) fn dop_rates_from_pcm(pcm: &PcmCapabilities) -> Vec<u32> {
    let has_24bit = pcm.formats.iter().any(|f| !f.float && f.bits >= 24);
    if !has_24bit {
        return Vec::new();
    }
    [176_400u32, 352_800, 705_600]
        .into_iter()
        .filter(|rate| pcm.rates.binary_search(rate).is_ok())
        .collect()
}

/// Windows native policy: WASAPI never exposes native DSD; only an ASIO or a
/// vendor driver can. Keep the text honest for the UI/CLI.
pub(crate) fn dsd_note_windows(has_asio: bool) -> String {
    if has_asio {
        "WASAPI не предоставляет native DSD; native DSD возможен только через ASIO/вендорский драйвер".to_string()
    } else {
        "WASAPI не предоставляет native DSD; ASIO в этой сборке не включён".to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CoreAudioAsbd {
    pub format_id: u32,
    pub flags: u32,
    pub bits_per_channel: u32,
    pub channels_per_frame: u32,
    pub sample_rate: f64,
}

const CORE_AUDIO_LINEAR_PCM: u32 = 0x6c70_636d;
const CORE_AUDIO_FLAG_FLOAT: u32 = 1 << 0;
const CORE_AUDIO_FLAG_SIGNED_INTEGER: u32 = 1 << 2;
const CORE_AUDIO_FLAG_PACKED: u32 = 1 << 3;

/// Classify one CoreAudio `AudioStreamBasicDescription` as a PCM format.
/// Non-PCM formats (including vendor DSD) return `None`; the caller handles
/// them separately and must not turn them into PCM caps.
pub(crate) fn classify_coreaudio_asbd(asbd: CoreAudioAsbd) -> Option<PcmFormatInfo> {
    if asbd.format_id != CORE_AUDIO_LINEAR_PCM {
        return None;
    }
    if asbd.channels_per_frame == 0 || asbd.channels_per_frame > u16::MAX as u32 {
        return None;
    }
    let channels = vec![asbd.channels_per_frame as u16];
    let is_float = asbd.flags & CORE_AUDIO_FLAG_FLOAT != 0;
    let is_int = asbd.flags & CORE_AUDIO_FLAG_SIGNED_INTEGER != 0;
    let bits = asbd.bits_per_channel;
    if is_float {
        if bits != 32 && bits != 64 {
            return None;
        }
        return Some(PcmFormatInfo {
            bits: bits as u8,
            float: true,
            packed_24: false,
            channels,
        });
    }
    if !is_int {
        return None;
    }
    match bits {
        16 | 24 | 32 => Some(PcmFormatInfo {
            bits: bits as u8,
            float: false,
            packed_24: bits == 24 && asbd.flags & CORE_AUDIO_FLAG_PACKED != 0,
            channels,
        }),
        _ => None,
    }
}

pub(crate) fn coreaudio_transport_from_u32(kind: u32) -> Transport {
    match kind {
        0x7573_6220 => Transport::Usb,
        0x7063_6920 | 0x3133_3934 | 0x7468_756e | 0x6561_7662 => Transport::Pci,
        0x6864_6d69 | 0x6470_7274 => Transport::Hdmi,
        0x626c_746e | 0x6363_7764 | 0x6363_776c => Transport::BuiltIn,
        0x626c_7565 | 0x626c_6561 => Transport::Bluetooth,
        0x7669_7274 | 0x6772_7570 => Transport::Virtual,
        0x6169_7270 | 0x6177_646c => Transport::Network,
        _ => Transport::Unknown,
    }
}

pub(crate) fn coreaudio_dop_rates_from_pcm(pcm: &PcmCapabilities) -> Vec<u32> {
    dop_rates_from_pcm(pcm)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_transport_and_format_candidates() {
        assert_eq!(
            parse_windows_transport("USB", "USB Audio DAC"),
            Transport::Usb
        );
        assert_eq!(
            parse_windows_transport("HDAUDIO", "AMD High Definition Audio Device"),
            Transport::Pci
        );
        assert_eq!(
            parse_windows_transport("HDAUDIO", "HDMI Audio Output"),
            Transport::Hdmi
        );
        assert_eq!(
            parse_windows_transport("BTHENUM", "Bluetooth Headphones"),
            Transport::Bluetooth
        );
        assert_eq!(
            parse_windows_transport("ROOT", "Virtual Audio Cable"),
            Transport::Virtual
        );
        let candidates = windows_format_candidates();
        assert!(candidates
            .iter()
            .any(|c| c.bits == 24 && c.container_bits == 32 && !c.float));
        assert!(candidates.iter().any(|c| c.bits == 32 && c.float));
        assert_eq!(dsd_note_windows(false).contains("не включён"), true);
        assert_eq!(dsd_note_windows(true).contains("ASIO"), true);
    }

    #[test]
    fn coreaudio_asbd_classification() {
        let pcm = classify_coreaudio_asbd(CoreAudioAsbd {
            format_id: CORE_AUDIO_LINEAR_PCM,
            flags: CORE_AUDIO_FLAG_SIGNED_INTEGER | CORE_AUDIO_FLAG_PACKED,
            bits_per_channel: 24,
            channels_per_frame: 2,
            sample_rate: 192_000.0,
        })
        .expect("24-bit PCM");
        assert_eq!(pcm.bits, 24);
        assert!(pcm.packed_24);
        assert!(!pcm.float);
        assert_eq!(pcm.channels, vec![2]);

        let float = classify_coreaudio_asbd(CoreAudioAsbd {
            format_id: CORE_AUDIO_LINEAR_PCM,
            flags: CORE_AUDIO_FLAG_FLOAT | CORE_AUDIO_FLAG_PACKED,
            bits_per_channel: 32,
            channels_per_frame: 2,
            sample_rate: 48_000.0,
        })
        .expect("float PCM");
        assert!(float.float);
        assert_eq!(float.bits, 32);

        let float64 = classify_coreaudio_asbd(CoreAudioAsbd {
            format_id: CORE_AUDIO_LINEAR_PCM,
            flags: CORE_AUDIO_FLAG_FLOAT,
            bits_per_channel: 64,
            channels_per_frame: 8,
            sample_rate: 48_000.0,
        })
        .expect("float64 PCM");
        assert_eq!(float64.bits, 64);
        assert_eq!(float64.channels, vec![8]);

        assert!(classify_coreaudio_asbd(CoreAudioAsbd {
            format_id: CORE_AUDIO_LINEAR_PCM,
            flags: CORE_AUDIO_FLAG_SIGNED_INTEGER | CORE_AUDIO_FLAG_PACKED,
            bits_per_channel: 16,
            channels_per_frame: 0,
            sample_rate: 48_000.0,
        })
        .is_none());
        assert!(classify_coreaudio_asbd(CoreAudioAsbd {
            format_id: 0x6473_6432, // vendor DSD-like format
            flags: 0,
            bits_per_channel: 1,
            channels_per_frame: 2,
            sample_rate: 2_822_400.0,
        })
        .is_none());
    }

    #[test]
    fn coreaudio_transport_and_dop_rates() {
        assert_eq!(coreaudio_transport_from_u32(0x7573_6220), Transport::Usb);
        assert_eq!(coreaudio_transport_from_u32(0x6864_6d69), Transport::Hdmi);
        assert_eq!(
            coreaudio_transport_from_u32(0x626c_746e),
            Transport::BuiltIn
        );
        assert_eq!(
            coreaudio_transport_from_u32(0x626c_7565),
            Transport::Bluetooth
        );
        assert_eq!(
            coreaudio_transport_from_u32(0x6169_7270),
            Transport::Network
        );
        assert_eq!(
            coreaudio_transport_from_u32(0xdead_beef),
            Transport::Unknown
        );

        let pcm = PcmCapabilities {
            formats: vec![PcmFormatInfo {
                bits: 24,
                float: false,
                packed_24: true,
                channels: vec![2],
            }],
            min_bits: 24,
            max_bits: 24,
            min_rate: 176_400,
            max_rate: 705_600,
            rates: vec![176_400, 352_800, 705_600],
            channels_min: 2,
            channels_max: 2,
            float_supported: false,
        };
        assert_eq!(
            coreaudio_dop_rates_from_pcm(&pcm),
            vec![176_400, 352_800, 705_600]
        );
        let no_24 = PcmCapabilities {
            formats: vec![PcmFormatInfo {
                bits: 16,
                float: false,
                packed_24: false,
                channels: vec![2],
            }],
            rates: vec![176_400],
            ..PcmCapabilities::default()
        };
        assert!(coreaudio_dop_rates_from_pcm(&no_24).is_empty());
    }
}
