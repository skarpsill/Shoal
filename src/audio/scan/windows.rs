//! Windows backend: WASAPI render endpoints, property store metadata and
//! exclusive-mode format probes. Native DSD is never claimed from WASAPI;
//! ASIO devices are reported separately only when built with `--features asio`.
//!
//! Every `unsafe` block below confines COM/FFI calls to this module; callers
//! only receive safe report structs.

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::time::Instant;

use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_DeviceInterface_FriendlyName, PKEY_Device_DeviceDesc, PKEY_Device_DriverDesc,
    PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName,
};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    eRender, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED, AUDCLNT_SHAREMODE_EXCLUSIVE,
    DEVICE_STATE_ACTIVE, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
};
use windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE};
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PROPVARIANT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;

use super::super::types::{
    AudioInterfaceReport, DsdCapabilities, OutputPath, PcmCapabilities, PcmFormatInfo,
    ProbeConfidence, Transport,
};
use super::parse::{dsd_note_windows, parse_windows_transport, windows_format_candidates};

const PROBE_RATES: &[u32] = &[
    44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000, 705_600, 768_000,
];

struct ComGuard {
    initialized: bool,
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: balances the successful CoInitializeEx from `init_com`
            // on the same thread; runs once when the scanner thread exits.
            unsafe { CoUninitialize() };
        }
    }
}

fn init_com() -> ComGuard {
    // SAFETY: COM initialization is required on the scanner thread before
    // creating the MMDeviceEnumerator; S_OK and S_FALSE both need CoUninitialize.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    ComGuard {
        initialized: hr.0 >= 0,
    }
}

unsafe fn get_property_string(store: &IPropertyStore, key: *const PROPERTYKEY) -> Option<String> {
    // SAFETY: `key` is a valid static PROPERTYKEY and the store is live.
    let mut value: PROPVARIANT = unsafe { store.GetValue(key).ok()? };
    let out = unsafe {
        let prop = &value.Anonymous.Anonymous;
        if prop.vt == VT_LPWSTR {
            let ptr = *(&prop.Anonymous as *const _ as *const *const u16);
            if ptr.is_null() {
                None
            } else {
                const MAX_LEN: usize = 32_768;
                let mut len = 0usize;
                while len < MAX_LEN && *ptr.add(len) != 0 {
                    len += 1;
                }
                if len >= MAX_LEN {
                    None
                } else {
                    let slice = std::slice::from_raw_parts(ptr, len);
                    Some(String::from_utf16_lossy(slice))
                }
            }
        } else {
            None
        }
    };
    // SAFETY: clears the PROPVARIANT returned by GetValue, freeing any string.
    let _ = unsafe { PropVariantClear(&mut value) };
    out
}

unsafe fn read_string_prop(store: &IPropertyStore, key: *const PROPERTYKEY) -> Option<String> {
    // SAFETY: delegated helper requires a live property store and static key.
    unsafe { get_property_string(store, key) }
}

struct EndpointMeta {
    name: String,
    driver: Option<String>,
    transport: Transport,
}

unsafe fn read_metadata(device: &IMMDevice) -> EndpointMeta {
    // SAFETY: the device is a live COM endpoint; STGM_READ requests read-only
    // access and the returned store is released when the local goes out of scope.
    let store = unsafe { device.OpenPropertyStore(STGM_READ) }.ok();
    if let Some(store) = store {
        // SAFETY: all keys are static constants and the store is live.
        let friendly = unsafe {
            read_string_prop(&store, &PKEY_Device_FriendlyName as *const _)
                .or_else(|| read_string_prop(&store, &PKEY_Device_DeviceDesc as *const _))
                .or_else(|| {
                    read_string_prop(&store, &PKEY_DeviceInterface_FriendlyName as *const _)
                })
        };
        let driver = unsafe {
            read_string_prop(&store, &PKEY_Device_DriverDesc as *const _)
                .or_else(|| read_string_prop(&store, &PKEY_Device_DeviceDesc as *const _))
        };
        let enumerator =
            unsafe { read_string_prop(&store, &PKEY_Device_EnumeratorName as *const _) }
                .unwrap_or_default();
        let name = friendly.unwrap_or_default();
        let transport = parse_windows_transport(&enumerator, &name);
        return EndpointMeta {
            name,
            driver,
            transport,
        };
    }
    EndpointMeta {
        name: String::new(),
        driver: None,
        transport: Transport::Unknown,
    }
}

fn build_waveformat(bits: u16, container_bits: u16, float: bool) -> WAVEFORMATEXTENSIBLE {
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 2 * 48_000 * u32::from(container_bits / 8),
            nBlockAlign: 2 * (container_bits / 8),
            wBitsPerSample: container_bits,
            cbSize: (std::mem::size_of::<WAVEFORMATEXTENSIBLE>()
                - std::mem::size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: bits,
        },
        dwChannelMask: 0x3, // SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT
        SubFormat: if float {
            KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        } else {
            KSDATAFORMAT_SUBTYPE_PCM
        },
    }
}

/// `extensible` must point at an initialized WAVEFORMATEXTENSIBLE whose
/// packed fields are read through unaligned-safe copies.
unsafe fn mix_format_to_pcm(
    mix: &WAVEFORMATEX,
    extensible: Option<&WAVEFORMATEXTENSIBLE>,
) -> PcmCapabilities {
    let tag = mix.wFormatTag as u32;
    let container_bits = mix.wBitsPerSample;
    let (bits, float) = if let Some(ext) = extensible {
        let sub = ext.SubFormat;

        if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
            (container_bits, true)
        } else if sub == KSDATAFORMAT_SUBTYPE_PCM {
            let valid = ext.Samples.wValidBitsPerSample;
            if valid > 0 && valid <= container_bits {
                (valid, false)
            } else {
                (container_bits, false)
            }
        } else {
            (container_bits, false)
        }
    } else if tag == WAVE_FORMAT_IEEE_FLOAT {
        (container_bits, true)
    } else {
        (container_bits, false)
    };
    let packed_24 = !float && bits == 24 && container_bits == 24;
    let channels = if mix.nChannels == 0 {
        Vec::new()
    } else {
        vec![mix.nChannels]
    };
    let rate = mix.nSamplesPerSec;
    PcmCapabilities {
        formats: vec![PcmFormatInfo {
            bits: bits as u8,
            float,
            packed_24,
            channels: channels.clone(),
        }],
        min_bits: bits as u8,
        max_bits: bits as u8,
        min_rate: rate,
        max_rate: rate,
        rates: if rate > 0 { vec![rate] } else { Vec::new() },
        channels_min: mix.nChannels.min(u8::MAX as u16) as u8,
        channels_max: mix.nChannels.min(u8::MAX as u16) as u8,
        float_supported: float,
    }
}

unsafe fn probe_shared(client: &IAudioClient) -> Result<PcmCapabilities, String> {
    // SAFETY: GetMixFormat returns a CoTaskMem-allocated WAVEFORMATEX that we
    // copy and free exactly once.
    let ptr = unsafe { client.GetMixFormat() }.map_err(|e| format!("GetMixFormat: {e}"))?;
    if ptr.is_null() {
        return Err("GetMixFormat вернул пустой указатель".to_string());
    }
    let out = unsafe {
        let base = *ptr;
        let mut ext = None;
        if base.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE
            && base.cbSize as usize
                >= std::mem::size_of::<WAVEFORMATEXTENSIBLE>() - std::mem::size_of::<WAVEFORMATEX>()
        {
            ext = Some(std::ptr::read_unaligned(ptr as *const WAVEFORMATEXTENSIBLE));
        }
        mix_format_to_pcm(&base, ext.as_ref())
    };
    // SAFETY: frees the buffer allocated by GetMixFormat.
    unsafe { CoTaskMemFree(Some(ptr as *const c_void)) };
    Ok(out)
}

struct ExclusiveProbe {
    pcm: PcmCapabilities,
    confidence: ProbeConfidence,
    warnings: Vec<String>,
}

unsafe fn probe_exclusive(client: &IAudioClient) -> ExclusiveProbe {
    let candidates = windows_format_candidates();
    let mut formats: Vec<PcmFormatInfo> = Vec::new();
    let mut rates: BTreeSet<u32> = BTreeSet::new();
    let mut float_supported = false;
    let mut warnings: Vec<String> = Vec::new();
    let mut blocked = false;

    'outer: for candidate in candidates {
        let mut wf = build_waveformat(
            candidate.bits as u16,
            candidate.container_bits as u16,
            candidate.float,
        );
        let mut format_rates = Vec::new();
        for rate in PROBE_RATES {
            wf.Format.nSamplesPerSec = *rate;
            wf.Format.nAvgBytesPerSec = 2 * *rate * u32::from(wf.Format.wBitsPerSample / 8);
            let ptr = std::ptr::addr_of!(wf) as *const WAVEFORMATEX;
            // SAFETY: exclusive IsFormatSupported borrows the stack format for
            // the duration of the call and we pass None for the closest match.
            let hr = unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, ptr, None) };
            if hr.0 == 0 {
                format_rates.push(*rate);
                rates.insert(*rate);
            } else if hr == AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED {
                warnings.push(
                    "WASAPI exclusive запрещён (AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED): физические форматы недоступны"
                        .to_string(),
                );
                blocked = true;
                break 'outer;
            } else if hr == AUDCLNT_E_DEVICE_IN_USE {
                warnings.push(
                    "WASAPI exclusive: устройство занято другим приложением (AUDCLNT_E_DEVICE_IN_USE)"
                        .to_string(),
                );
                blocked = true;
                break 'outer;
            }
        }
        if !format_rates.is_empty() {
            if candidate.float {
                float_supported = true;
            }
            let packed_24 =
                !candidate.float && candidate.bits == 24 && candidate.container_bits == 24;
            let already = formats.iter().any(|f| {
                f.bits == candidate.bits && f.float == candidate.float && f.packed_24 == packed_24
            });
            if !already {
                formats.push(PcmFormatInfo {
                    bits: candidate.bits,
                    float: candidate.float,
                    packed_24,
                    channels: vec![2],
                });
            }
        }
    }

    let rates_vec: Vec<u32> = rates.into_iter().collect();
    let min_bits = formats.iter().map(|f| f.bits).min().unwrap_or(0);
    let max_bits = formats.iter().map(|f| f.bits).max().unwrap_or(0);
    let confidence = if !blocked && !formats.is_empty() {
        ProbeConfidence::Exact
    } else if blocked {
        ProbeConfidence::Unavailable
    } else {
        ProbeConfidence::DriverReported
    };
    if formats.is_empty() && !blocked {
        warnings.push(
            "WASAPI exclusive: ни один из тестовых форматов/частот не подтверждён".to_string(),
        );
    }
    ExclusiveProbe {
        pcm: PcmCapabilities {
            formats,
            min_bits,
            max_bits,
            min_rate: rates_vec.first().copied().unwrap_or(0),
            max_rate: rates_vec.last().copied().unwrap_or(0),
            rates: rates_vec,
            channels_min: if blocked { 0 } else { 2 },
            channels_max: if blocked { 0 } else { 2 },
            float_supported,
        },
        confidence,
        warnings,
    }
}

fn asio_reports(now: Instant) -> Vec<AudioInterfaceReport> {
    #[cfg(feature = "asio")]
    {
        let mut out = Vec::new();
        for device in super::super::list_output_devices() {
            if device.path != OutputPath::Asio {
                continue;
            }
            let handle = if device.interface_id.is_empty() {
                device.raw_name.clone()
            } else {
                device.interface_id.clone()
            };
            out.push(AudioInterfaceReport {
                handle,
                name: device.display_name.clone(),
                path: OutputPath::Asio,
                driver: Some(device.raw_name.clone()),
                transport: Transport::Unknown,
                confidence: ProbeConfidence::DriverReported,
                pcm: PcmCapabilities::default(),
                dsd: DsdCapabilities {
                    native: Vec::new(),
                    dop_rates: Vec::new(),
                    note: Some(
                        "ASIO: универсального списка форматов нет; native DSD/битность не заявляются без данных драйвера"
                            .to_string(),
                    ),
                },
                warnings: Vec::new(),
                scanned_at: now,
            });
        }
        out
    }
    #[cfg(not(feature = "asio"))]
    {
        let _ = now;
        Vec::new()
    }
}

pub(crate) fn scan_output_interfaces() -> Vec<AudioInterfaceReport> {
    let now = Instant::now();
    let _com = init_com();
    let has_asio = cfg!(feature = "asio");
    let mut out = Vec::new();

    // SAFETY: CoCreateInstance creates the MMDeviceEnumerator COM object on
    // this scanner thread which has COM initialized by `_com`.
    let enumerator: Result<IMMDeviceEnumerator, _> =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) };
    let enumerator = match enumerator {
        Ok(e) => e,
        Err(_) => {
            out.extend(asio_reports(now));
            return out;
        }
    };
    // SAFETY: eRender restricts enumeration to output endpoints; the collection
    // and every item are COM objects released when they go out of scope.
    let collection = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) };
    let Ok(collection) = collection else {
        out.extend(asio_reports(now));
        return out;
    };
    // SAFETY: valid collection; GetCount returns the endpoint count.
    let count = unsafe { collection.GetCount() }.unwrap_or(0);

    for idx in 0..count {
        // SAFETY: idx < count returned by GetCount.
        let Ok(device) = (unsafe { collection.Item(idx) }) else {
            continue;
        };
        // SAFETY: GetId returns a CoTaskMem-allocated PWSTR; freed below once.
        let id_pwstr = unsafe { device.GetId() };
        let handle = match id_pwstr {
            Ok(pwstr) => {
                let text = unsafe { pwstr.to_string() }.unwrap_or_default();
                // SAFETY: frees the CoTaskMem string returned by GetId.
                unsafe { CoTaskMemFree(Some(pwstr.0 as *const c_void)) };
                text
            }
            Err(_) => continue,
        };
        if handle.is_empty() {
            continue;
        }
        // SAFETY: `device` is a live endpoint COM object.
        let meta = unsafe { read_metadata(&device) };
        let name = if meta.name.is_empty() {
            handle.clone()
        } else {
            meta.name.clone()
        };
        // SAFETY: Activate returns a live IAudioClient for this render endpoint.
        let client: Result<IAudioClient, _> =
            unsafe { device.Activate::<IAudioClient>(CLSCTX_ALL, None) };
        let client = match client {
            Ok(c) => Some(c),
            Err(_) => None,
        };

        let shared = match &client {
            Some(client) => {
                // SAFETY: client is live; shared probe only reads the mix format.
                unsafe { probe_shared(client) }
            }
            None => Err("не удалось активировать IAudioClient: endpoint недоступен".to_string()),
        };
        let shared = match shared {
            Ok(pcm) => pcm,
            Err(err) => {
                out.push(AudioInterfaceReport {
                    handle: handle.clone(),
                    name: name.clone(),
                    path: OutputPath::WasapiShared,
                    driver: meta.driver.clone(),
                    transport: meta.transport,
                    confidence: ProbeConfidence::Unavailable,
                    pcm: PcmCapabilities::default(),
                    dsd: DsdCapabilities {
                        native: Vec::new(),
                        dop_rates: Vec::new(),
                        note: Some(dsd_note_windows(has_asio)),
                    },
                    warnings: vec![err.clone()],
                    scanned_at: now,
                });
                out.push(AudioInterfaceReport {
                    handle,
                    name,
                    path: OutputPath::WasapiExclusive,
                    driver: meta.driver,
                    transport: meta.transport,
                    confidence: ProbeConfidence::Unavailable,
                    pcm: PcmCapabilities::default(),
                    dsd: DsdCapabilities {
                        native: Vec::new(),
                        dop_rates: Vec::new(),
                        note: Some(dsd_note_windows(has_asio)),
                    },
                    warnings: vec![err],
                    scanned_at: now,
                });
                continue;
            }
        };

        let mut shared_warnings =
            vec!["WASAPI shared: маршрут через микшер, физические возможности скрыты".to_string()];
        if shared.max_rate == 0 {
            shared_warnings.push("GetMixFormat не сообщил частоту/формат".to_string());
        }
        out.push(AudioInterfaceReport {
            handle: handle.clone(),
            name: name.clone(),
            path: OutputPath::WasapiShared,
            driver: meta.driver.clone(),
            transport: meta.transport,
            confidence: ProbeConfidence::ViaMixer,
            pcm: shared,
            dsd: DsdCapabilities {
                native: Vec::new(),
                dop_rates: Vec::new(),
                note: Some(format!(
                    "{}; WASAPI shared: DoP недоступен через микшер",
                    dsd_note_windows(has_asio)
                )),
            },
            warnings: shared_warnings,
            scanned_at: now,
        });

        let exclusive = match &client {
            Some(client) => {
                // SAFETY: client is live; exclusive probes borrow only the stack format.
                unsafe { probe_exclusive(client) }
            }
            None => ExclusiveProbe {
                pcm: PcmCapabilities::default(),
                confidence: ProbeConfidence::Unavailable,
                warnings: vec!["IAudioClient недоступен".to_string()],
            },
        };
        let mut warnings = exclusive.warnings;
        if !has_asio {
            warnings.push(
                "ASIO не включён в сборку: native DSD через ASIO/вендорский драйвер недоступен"
                    .to_string(),
            );
        }
        let dop_rates = super::parse::dop_rates_from_pcm(&exclusive.pcm);
        let mut note = dsd_note_windows(has_asio);
        if !dop_rates.is_empty() {
            note.push_str(
                "; WASAPI exclusive DoP: кандидат по 24-bit PCM и частоте DSD/16, поддержку ЦАП проверить на устройстве",
            );
        }
        out.push(AudioInterfaceReport {
            handle,
            name,
            path: OutputPath::WasapiExclusive,
            driver: meta.driver,
            transport: meta.transport,
            confidence: exclusive.confidence,
            pcm: exclusive.pcm,
            dsd: DsdCapabilities {
                native: Vec::new(),
                dop_rates,
                note: Some(note),
            },
            warnings,
            scanned_at: now,
        });
    }

    finish(out, now)
}

fn finish(mut out: Vec<AudioInterfaceReport>, now: Instant) -> Vec<AudioInterfaceReport> {
    out.extend(asio_reports(now));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::types::DsdCapabilities;
    use windows::Win32::Media::Audio::WAVE_FORMAT_PCM;

    #[test]
    fn windows_mix_format_maps_to_pcm_caps() {
        let mix = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 2 * 48_000 * 2,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        // SAFETY: `mix` is a fully initialized stack WAVEFORMATEX; no extensible part.
        let pcm = unsafe { mix_format_to_pcm(&mix, None) };
        assert_eq!(pcm.min_bits, 16);
        assert_eq!(pcm.max_bits, 16);
        assert_eq!(pcm.max_rate, 48_000);
        assert!(!pcm.float_supported);
        assert_eq!(pcm.formats[0].channels, vec![2]);
    }

    #[test]
    fn windows_exclusive_probe_failure_keeps_warning() {
        // Pure contract check: a report built for an unavailable exclusive path
        // carries a warning and never claims native DSD.
        let report = AudioInterfaceReport {
            handle: "endpoint".into(),
            name: "DAC".into(),
            path: OutputPath::WasapiExclusive,
            driver: Some("driver".into()),
            transport: Transport::Usb,
            confidence: ProbeConfidence::Unavailable,
            pcm: PcmCapabilities::default(),
            dsd: DsdCapabilities {
                native: Vec::new(),
                dop_rates: Vec::new(),
                note: Some(dsd_note_windows(false)),
            },
            warnings: vec!["WASAPI exclusive: устройство занято".into()],
            scanned_at: Instant::now(),
        };
        assert!(report.dsd.native.is_empty());
        assert!(report.warnings.iter().any(|w| w.contains("занято")));
        assert!(report
            .dsd
            .note
            .as_deref()
            .unwrap_or("")
            .contains("native DSD"));
    }

    #[test]
    fn windows_native_dsd_not_claimed_from_wasapi() {
        let report = AudioInterfaceReport {
            handle: "endpoint".into(),
            name: "DAC".into(),
            path: OutputPath::WasapiExclusive,
            driver: None,
            transport: Transport::Unknown,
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
                min_rate: 176_400,
                max_rate: 176_400,
                rates: vec![176_400],
                channels_min: 2,
                channels_max: 2,
                float_supported: false,
            },
            dsd: DsdCapabilities {
                native: Vec::new(),
                dop_rates: vec![176_400],
                note: Some(dsd_note_windows(false)),
            },
            warnings: Vec::new(),
            scanned_at: Instant::now(),
        };
        assert!(report.dsd.native.is_empty());
        assert_eq!(report.dsd.dop_rates, vec![176_400]);
    }
}
