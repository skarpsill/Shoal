//! macOS backend: CoreAudio HAL device/stream inventory and physical formats.
//!
//! CoreAudio is PCM-only by default: native DSD is never reported here, only
//! DoP candidates derived from physical 24-bit PCM formats. Every CoreAudio
//! call below lives in an `unsafe` block inside this module; callers receive
//! safe report structs.

use std::collections::BTreeSet;
use std::ptr::{null, null_mut, NonNull};
use std::time::Instant;

use objc2_core_audio::{
    kAudioDevicePropertyDeviceUID, kAudioDevicePropertyStreamConfiguration,
    kAudioDevicePropertyStreams, kAudioDevicePropertyTransportType, kAudioHardwareNoError,
    kAudioHardwarePropertyDevices, kAudioObjectPropertyElementMain, kAudioObjectPropertyName,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject,
    kAudioStreamPropertyAvailablePhysicalFormats, AudioDeviceID, AudioObjectGetPropertyData,
    AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectPropertyScope, AudioObjectPropertySelector, AudioStreamRangedDescription,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioValueRange,
};
use objc2_core_foundation::{CFRetained, CFString};

use super::super::types::{
    AudioInterfaceReport, DsdCapabilities, OutputPath, PcmCapabilities, ProbeConfidence, Transport,
};
use super::parse::{
    classify_coreaudio_asbd, coreaudio_dop_rates_from_pcm, coreaudio_transport_from_u32,
    CoreAudioAsbd,
};

const PROBE_RATES: &[u32] = &[
    44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000, 705_600, 768_000,
];

unsafe fn get_array<T: Copy>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Option<Vec<T>> {
    let addr = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut size = 0u32;
    // SAFETY: property address is valid for the call; size receives byte count.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            object,
            NonNull::from(&addr),
            0,
            null(),
            NonNull::from(&mut size),
        )
    };
    if status != kAudioHardwareNoError || size == 0 {
        return None;
    }
    let elem = std::mem::size_of::<T>();
    if elem == 0 || (size as usize) % elem != 0 {
        return None;
    }
    let count = size as usize / elem;
    let mut buf: Vec<T> = Vec::with_capacity(count);
    let mut data_size = size;
    // SAFETY: `buf` has capacity for `count` elements; the HAL writes at most
    // `data_size` bytes into it and we only set_len after a successful call.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&addr),
            0,
            null(),
            NonNull::from(&mut data_size),
            NonNull::new(buf.as_mut_ptr()).unwrap().cast(),
        )
    };
    if status != kAudioHardwareNoError {
        return None;
    }
    let written = (data_size as usize / elem).min(count);
    // SAFETY: HAL initialized `written` elements of T.
    unsafe { buf.set_len(written) };
    Some(buf)
}

unsafe fn get_cfstring(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Option<String> {
    let addr = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut value: *mut CFString = null_mut();
    let mut size = std::mem::size_of::<*mut CFString>() as u32;
    // SAFETY: the HAL writes a retained CFString pointer for name/UID selectors.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&addr),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    if status != kAudioHardwareNoError {
        return None;
    }
    let ptr = NonNull::new(value)?;
    // SAFETY: AudioObjectGetPropertyData returns a +1 CFString reference under
    // the create rule; CFRetained takes ownership and releases it on drop.
    let text = unsafe { CFRetained::from_raw(ptr) }.to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

unsafe fn output_channel_count(device: AudioDeviceID) -> usize {
    let addr = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyStreamConfiguration,
        mScope: kAudioObjectPropertyScopeOutput,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut size = 0u32;
    // SAFETY: property address is valid; size receives the buffer-list length.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            device as AudioObjectID,
            NonNull::from(&addr),
            0,
            null(),
            NonNull::from(&mut size),
        )
    };
    if status != kAudioHardwareNoError || size == 0 {
        return 0;
    }
    let mut buf = vec![0u8; size as usize];
    let mut data_size = size;
    // SAFETY: `buf` has `size` bytes; the HAL writes an AudioBufferList.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device as AudioObjectID,
            NonNull::from(&addr),
            0,
            null(),
            NonNull::from(&mut data_size),
            NonNull::new(buf.as_mut_ptr()).unwrap().cast(),
        )
    };
    if status != kAudioHardwareNoError {
        return 0;
    }
    // SAFETY: `buf` contains an AudioBufferList; read it unaligned like cpal
    // does because the byte buffer has alignment 1.
    unsafe {
        let list = buf.as_ptr() as *const AudioBufferList;
        let n_buffers = std::ptr::addr_of!((*list).mNumberBuffers).read_unaligned() as usize;
        if n_buffers == 0 || n_buffers > 1024 {
            return 0;
        }
        let first = std::ptr::addr_of!((*list).mBuffers) as *const AudioBuffer;
        let mut channels = 0usize;
        for i in 0..n_buffers {
            let buffer = std::ptr::read_unaligned(first.add(i));
            channels += buffer.mNumberChannels as usize;
        }
        channels
    }
}

fn build_pcm(
    formats: Vec<crate::audio::types::PcmFormatInfo>,
    rates: BTreeSet<u32>,
    channels: usize,
) -> PcmCapabilities {
    let rates: Vec<u32> = rates.into_iter().collect();
    let min_bits = formats.iter().map(|f| f.bits).min().unwrap_or(0);
    let max_bits = formats.iter().map(|f| f.bits).max().unwrap_or(0);
    let float_supported = formats.iter().any(|f| f.float);
    PcmCapabilities {
        formats,
        min_bits,
        max_bits,
        min_rate: rates.first().copied().unwrap_or(0),
        max_rate: rates.last().copied().unwrap_or(0),
        rates,
        channels_min: channels.min(u8::MAX as usize) as u8,
        channels_max: channels.min(u8::MAX as usize) as u8,
        float_supported,
    }
}

unsafe fn read_physical_formats(
    streams: &[u32],
) -> (Vec<crate::audio::types::PcmFormatInfo>, BTreeSet<u32>, bool) {
    let mut formats: Vec<crate::audio::types::PcmFormatInfo> = Vec::new();
    let mut rates: BTreeSet<u32> = BTreeSet::new();
    let mut read_any = false;
    for stream in streams {
        // SAFETY: stream IDs come from kAudioDevicePropertyStreams on a live device.
        let Some(descs) = (unsafe {
            get_array::<AudioStreamRangedDescription>(
                *stream as AudioObjectID,
                kAudioStreamPropertyAvailablePhysicalFormats,
                kAudioObjectPropertyScopeGlobal,
            )
        }) else {
            continue;
        };
        read_any = true;
        for desc in descs {
            let asbd: AudioStreamBasicDescription = desc.mFormat;
            let range: AudioValueRange = desc.mSampleRateRange;
            let Some(info) = classify_coreaudio_asbd(CoreAudioAsbd {
                format_id: asbd.mFormatID,
                flags: asbd.mFormatFlags,
                bits_per_channel: asbd.mBitsPerChannel,
                channels_per_frame: asbd.mChannelsPerFrame,
                sample_rate: asbd.mSampleRate,
            }) else {
                continue;
            };
            if !formats.contains(&info) {
                formats.push(info);
            }
            if range.mMaximum > 0.0 && (range.mMaximum - range.mMinimum).abs() < 0.5 {
                let rate = range.mMinimum.round();
                if rate > 0.0 && rate <= u32::MAX as f64 {
                    rates.insert(rate as u32);
                }
            } else {
                for rate in PROBE_RATES {
                    if *rate as f64 >= range.mMinimum && *rate as f64 <= range.mMaximum {
                        rates.insert(*rate);
                    }
                }
                if rates.is_empty() {
                    for edge in [range.mMinimum, range.mMaximum] {
                        let rate = edge.round();
                        if rate > 0.0 && rate <= u32::MAX as f64 {
                            rates.insert(rate as u32);
                        }
                    }
                }
            }
        }
    }
    (formats, rates, read_any)
}

pub(crate) struct OutputPhysicalFormat {
    pub stream_id: AudioObjectID,
    pub desc: AudioStreamRangedDescription,
}

/// Resolve a CoreAudio device UID (cpal `DeviceId`) to its live output device ID.
pub(crate) fn find_output_device_id(uid: &str) -> Option<AudioDeviceID> {
    // SAFETY: read-only HAL device enumeration and property queries.
    let devices = unsafe {
        get_array::<AudioDeviceID>(
            kAudioObjectSystemObject as AudioObjectID,
            kAudioHardwarePropertyDevices,
            kAudioObjectPropertyScopeGlobal,
        )
    }?;
    for device in devices {
        // SAFETY: output scope query on a device from the live device list.
        if unsafe { output_channel_count(device) } == 0 {
            continue;
        }
        // SAFETY: UID is a static property on a live device.
        let Some(device_uid) = (unsafe {
            get_cfstring(
                device as AudioObjectID,
                kAudioDevicePropertyDeviceUID,
                kAudioObjectPropertyScopeGlobal,
            )
        }) else {
            continue;
        };
        if device_uid == uid {
            return Some(device);
        }
    }
    None
}

/// All available physical formats of the live output streams, with stream IDs
/// needed for `kAudioStreamPropertyPhysicalFormat`.
pub(crate) fn output_physical_formats(device: AudioDeviceID) -> Vec<OutputPhysicalFormat> {
    // SAFETY: stream enumeration is a read-only query on a live output device.
    let streams = unsafe {
        get_array::<u32>(
            device as AudioObjectID,
            kAudioDevicePropertyStreams,
            kAudioObjectPropertyScopeOutput,
        )
    }
    .unwrap_or_default();
    let mut out = Vec::new();
    for stream in streams {
        // SAFETY: read-only physical format query on a live output stream.
        let Some(descs) = (unsafe {
            get_array::<AudioStreamRangedDescription>(
                stream as AudioObjectID,
                kAudioStreamPropertyAvailablePhysicalFormats,
                kAudioObjectPropertyScopeGlobal,
            )
        }) else {
            continue;
        };
        for desc in descs {
            out.push(OutputPhysicalFormat {
                stream_id: stream as AudioObjectID,
                desc,
            });
        }
    }
    out
}

pub(crate) fn scan_output_interfaces() -> Vec<AudioInterfaceReport> {
    let now = Instant::now();
    let mut out = Vec::new();
    // SAFETY: read-only HAL call; returns the list of audio device object IDs.
    let Some(devices) = (unsafe {
        get_array::<AudioDeviceID>(
            kAudioObjectSystemObject as AudioObjectID,
            kAudioHardwarePropertyDevices,
            kAudioObjectPropertyScopeGlobal,
        )
    }) else {
        return out;
    };

    for device in devices {
        // SAFETY: output scope configuration determines whether the device has
        // any playback channels. Capture-only devices yield 0 and are skipped.
        let channels = unsafe { output_channel_count(device) };
        if channels == 0 {
            continue;
        }
        // SAFETY: UID is a static CoreAudio property on a live device.
        let handle = unsafe {
            get_cfstring(
                device as AudioObjectID,
                kAudioDevicePropertyDeviceUID,
                kAudioObjectPropertyScopeGlobal,
            )
        };
        let Some(handle) = handle else { continue };
        // SAFETY: name/manufacturer/transport are static device properties.
        let name = unsafe {
            get_cfstring(
                device as AudioObjectID,
                kAudioObjectPropertyName,
                kAudioObjectPropertyScopeGlobal,
            )
        }
        .unwrap_or_else(|| handle.clone());
        let manufacturer = unsafe {
            get_cfstring(
                device as AudioObjectID,
                objc2_core_audio::kAudioObjectPropertyManufacturer,
                kAudioObjectPropertyScopeGlobal,
            )
        };
        let transport_kind = unsafe {
            get_array::<u32>(
                device as AudioObjectID,
                kAudioDevicePropertyTransportType,
                kAudioObjectPropertyScopeGlobal,
            )
            .and_then(|v| v.first().copied())
        };
        let transport: Transport = transport_kind
            .map(coreaudio_transport_from_u32)
            .unwrap_or(Transport::Unknown);
        // SAFETY: stream list is a static property of the live output device.
        let streams = unsafe {
            get_array::<u32>(
                device as AudioObjectID,
                kAudioDevicePropertyStreams,
                kAudioObjectPropertyScopeOutput,
            )
            .unwrap_or_default()
        };
        // SAFETY: physical format queries are read-only HAL calls on live streams.
        let (formats, rates, read_any) = unsafe { read_physical_formats(&streams) };
        let pcm = build_pcm(formats, rates, channels);
        let mut warnings = Vec::new();
        if !read_any || !pcm.has_data() {
            warnings.push(crate::i18n::t("scanner.no_formats").to_string());
        }
        let dop_rates = coreaudio_dop_rates_from_pcm(&pcm);
        let mut note = crate::i18n::t("scanner.coreaudio").to_string();
        if !dop_rates.is_empty() {
            note.push_str(". ");
            note.push_str(crate::i18n::t("scanner.dop_candidate"));
        }
        let confidence = if read_any && pcm.has_data() {
            ProbeConfidence::Exact
        } else {
            ProbeConfidence::DriverReported
        };
        let driver = manufacturer.or_else(|| Some("CoreAudio HAL".to_string()));
        out.push(AudioInterfaceReport {
            handle: handle.clone(),
            name: name.clone(),
            path: OutputPath::CoreAudioHog,
            driver: driver.clone(),
            transport,
            confidence,
            pcm,
            dsd: DsdCapabilities {
                native: Vec::new(),
                dop_rates,
                note: Some(note),
            },
            warnings: warnings.clone(),
            scanned_at: now,
        });
        out.push(AudioInterfaceReport {
            handle,
            name,
            path: OutputPath::CoreAudioShared,
            driver,
            transport,
            confidence: ProbeConfidence::ViaMixer,
            pcm: PcmCapabilities::default(),
            dsd: DsdCapabilities {
                native: Vec::new(),
                dop_rates: Vec::new(),
                note: Some(crate::i18n::t("scanner.no_dop").to_string()),
            },
            warnings: Vec::new(),
            scanned_at: now,
        });
    }
    out
}
