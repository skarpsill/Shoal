//! CoreAudio hog/integer output for macOS.
//!
//! The stream takes hog mode on the selected HAL device, sets an exact
//! physical format and renders through a HAL AudioUnit. DoP is possible only
//! when a matching 24-bit PCM physical format exists; native DSD is never
//! claimed. All unsafe HAL/AudioUnit calls stay in this module.

use std::ptr::{null, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use coreaudio::audio_unit::audio_format::LinearPcmFlags;
use coreaudio::audio_unit::macos_helpers::{
    get_hogging_pid, set_device_sample_rate, toggle_hog_mode,
};
use coreaudio::audio_unit::render_callback::data::Raw;
use coreaudio::audio_unit::{
    AudioUnit, Element, IOType, SampleFormat as CoreSampleFormat, Scope, StreamFormat,
};
use cpal::SampleFormat;
use objc2_audio_toolbox::kAudioOutputUnitProperty_CurrentDevice;
use objc2_core_audio::{
    kAudioDevicePropertyBufferFrameSize, kAudioDevicePropertyDeviceIsAlive, kAudioHardwareNoError,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
    kAudioStreamPropertyPhysicalFormat, AudioObjectGetPropertyData, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectSetPropertyData,
};
use objc2_core_audio_types::AudioStreamBasicDescription;

use super::{dop_worker, pcm, EngineBackend};
use crate::audio::scan::macos::{
    find_output_device_id, output_physical_formats, OutputPhysicalFormat,
};
use crate::audio::OutputBitDepth;

type Status = Result<(SampleFormat, u32), String>;

const LINEAR_PCM: u32 = 0x6c70_636d;
const FLAG_FLOAT: u32 = 1 << 0;
const FLAG_SIGNED_INTEGER: u32 = 1 << 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HogFormat {
    I16,
    I24,
    I32,
    F32,
}

impl HogFormat {
    pub(super) fn candidates(depth: OutputBitDepth, dop: bool) -> &'static [Self] {
        use HogFormat::*;
        if dop {
            return &[I24];
        }
        match depth {
            OutputBitDepth::Auto => &[I24, I32, I16, F32],
            OutputBitDepth::Bits16 => &[I16],
            OutputBitDepth::Bits24 => &[I24],
            OutputBitDepth::Bits32 => &[I32],
            OutputBitDepth::Float32 => &[F32],
        }
    }
    fn sample(self) -> SampleFormat {
        match self {
            Self::I16 => SampleFormat::I16,
            Self::I24 => SampleFormat::I24,
            Self::I32 => SampleFormat::I32,
            Self::F32 => SampleFormat::F32,
        }
    }
    fn core(self) -> CoreSampleFormat {
        match self {
            Self::I16 => CoreSampleFormat::I16,
            Self::I24 => CoreSampleFormat::I24,
            Self::I32 => CoreSampleFormat::I32,
            Self::F32 => CoreSampleFormat::F32,
        }
    }
    fn flags(self) -> LinearPcmFlags {
        match self {
            Self::F32 => LinearPcmFlags::IS_FLOAT | LinearPcmFlags::IS_PACKED,
            _ => LinearPcmFlags::IS_SIGNED_INTEGER | LinearPcmFlags::IS_PACKED,
        }
    }
    fn bytes(self) -> usize {
        match self {
            Self::I16 => 2,
            Self::I24 => 3,
            Self::I32 | Self::F32 => 4,
        }
    }
    fn bits(self) -> u32 {
        match self {
            Self::I16 => 16,
            Self::I24 => 24,
            Self::I32 | Self::F32 => 32,
        }
    }
}

fn choose_physical_format(
    formats: &[OutputPhysicalFormat],
    rate: u32,
    format: HogFormat,
) -> Option<(AudioObjectID, AudioStreamBasicDescription)> {
    let wanted_bits = format.bits();
    let wanted_float = format == HogFormat::F32;
    for item in formats {
        let asbd = item.desc.mFormat;
        if asbd.mFormatID != LINEAR_PCM || asbd.mChannelsPerFrame != 2 {
            continue;
        }
        let is_float = asbd.mFormatFlags & FLAG_FLOAT != 0;
        let is_signed = asbd.mFormatFlags & FLAG_SIGNED_INTEGER != 0;
        if asbd.mBitsPerChannel != wanted_bits
            || is_float != wanted_float
            || (!wanted_float && !is_signed)
        {
            continue;
        }
        let min = item.desc.mSampleRateRange.mMinimum;
        let max = item.desc.mSampleRateRange.mMaximum;
        let target = rate as f64;
        if target + 0.5 < min || target > max + 0.5 {
            continue;
        }
        let mut chosen = asbd;
        chosen.mSampleRate = target;
        return Some((item.stream_id, chosen));
    }
    None
}

/// Use HAL physical ranges, not the shared mix format, for hog mode.
pub(super) fn pcm_rate(uid: &str, desired: u32, depth: OutputBitDepth) -> Result<u32, String> {
    let device = find_output_device_id(uid)
        .ok_or_else(|| "CoreAudio hog: устройство не найдено".to_string())?;
    let formats = output_physical_formats(device);
    let best = formats
        .iter()
        .filter_map(|item| {
            let max = item.desc.mSampleRateRange.mMaximum;
            if !max.is_finite() || max < 1. {
                return None;
            }
            let rate = desired.min(max.floor() as u32);
            HogFormat::candidates(depth, false)
                .iter()
                .any(|format| {
                    choose_physical_format(std::slice::from_ref(item), rate, *format).is_some()
                })
                .then_some(rate)
        })
        .max();
    Ok(best.unwrap_or(desired))
}

struct HogGuard {
    device: AudioObjectID,
    active: bool,
}

impl HogGuard {
    fn acquire(device: AudioObjectID) -> Result<Self, String> {
        let current_pid = std::process::id() as i32;
        let owner = get_hogging_pid(device).map_err(|e| format!("CoreAudio hog: {e}"))?;
        if owner != -1 {
            return Err(if owner == current_pid {
                "CoreAudio hog: устройство уже занято этим приложением".into()
            } else {
                "CoreAudio hog: устройство занято другим приложением".into()
            });
        }
        let owner = toggle_hog_mode(device).map_err(|e| format!("CoreAudio hog: {e}"))?;
        if owner != current_pid {
            return Err("CoreAudio hog: не удалось получить монопольный доступ".into());
        }
        Ok(Self {
            device,
            active: true,
        })
    }
}

impl Drop for HogGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let current_pid = std::process::id() as i32;
        if get_hogging_pid(self.device).ok() == Some(current_pid) {
            let _ = toggle_hog_mode(self.device);
        }
    }
}

fn set_stream_physical_format(
    stream_id: AudioObjectID,
    format: AudioStreamBasicDescription,
) -> Result<(), String> {
    let addr = AudioObjectPropertyAddress {
        mSelector: kAudioStreamPropertyPhysicalFormat,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    // SAFETY: the stream ID comes from a live device's output stream list and
    // `format` is a fully initialized ASBD copied from that stream's physical
    // format range. Qualifier data is absent and the pointer is valid for the call.
    let status = unsafe {
        AudioObjectSetPropertyData(
            stream_id,
            NonNull::from(&addr),
            0,
            null(),
            std::mem::size_of::<AudioStreamBasicDescription>() as u32,
            NonNull::from(&format).cast(),
        )
    };
    if status != kAudioHardwareNoError {
        return Err(format!(
            "CoreAudio hog: не удалось выбрать формат (OSStatus {status})"
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let mut current: AudioStreamBasicDescription = unsafe { std::mem::zeroed() };
        let mut size = std::mem::size_of::<AudioStreamBasicDescription>() as u32;
        // SAFETY: current is a writable ASBD and size matches its size.
        let status = unsafe {
            AudioObjectGetPropertyData(
                stream_id,
                NonNull::from(&addr),
                0,
                null(),
                NonNull::from(&mut size),
                NonNull::from(&mut current).cast(),
            )
        };
        if status == kAudioHardwareNoError
            && current.mSampleRate as u32 == format.mSampleRate as u32
            && current.mBitsPerChannel == format.mBitsPerChannel
            && current.mChannelsPerFrame == format.mChannelsPerFrame
            && current.mFormatID == format.mFormatID
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("CoreAudio hog: устройство не приняло выбранный формат".into());
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn device_u32(device: AudioObjectID, selector: u32) -> Option<u32> {
    let addr = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: `value` is a writable u32 and the property address is valid.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device,
            NonNull::from(&addr),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    (status == kAudioHardwareNoError && size == 4).then_some(value)
}

fn device_alive(device: AudioObjectID) -> bool {
    device_u32(device, kAudioDevicePropertyDeviceIsAlive).unwrap_or(0) != 0
}

enum Renderer {
    Int {
        format: HogFormat,
        scratch: Vec<i32>,
        render: Box<dyn FnMut(&mut [i32])>,
    },
    Float {
        scratch: Vec<f32>,
        render: Box<dyn FnMut(&mut [f32])>,
    },
}

impl Renderer {
    fn new(
        backend: EngineBackend,
        format: HogFormat,
        dither: bool,
        rate: u32,
    ) -> Result<Self, String> {
        if format == HogFormat::F32 {
            let EngineBackend::Pcm(shared) = backend else {
                return Err("CoreAudio hog: DoP требует 24-битный PCM".into());
            };
            let render: Box<dyn FnMut(&mut [f32])> =
                Box::new(pcm::renderer::<f32>(shared, 2, None, false, rate));
            return Ok(Self::Float {
                scratch: Vec::new(),
                render,
            });
        }
        let render: Box<dyn FnMut(&mut [i32])> = match backend {
            EngineBackend::Pcm(shared) => Box::new(pcm::renderer::<i32>(
                shared,
                2,
                Some(format.bits()),
                dither,
                rate,
            )),
            EngineBackend::Dop(shared) => Box::new(dop_worker::renderer::<i32>(shared)),
            EngineBackend::NativeDsd(_) => {
                return Err("CoreAudio hog не поддерживает Native DSD backend".into())
            }
        };
        Ok(Self::Int {
            format,
            scratch: Vec::new(),
            render,
        })
    }

    fn render(&mut self, frames: usize, out: &mut [u8]) {
        let total = frames * 2;
        match self {
            Self::Int {
                format,
                scratch,
                render,
            } => {
                if scratch.len() < total {
                    scratch.resize(total, 0);
                }
                render(&mut scratch[..total]);
                let bytes = format.bytes();
                for (word, dst) in scratch[..total].iter().zip(out.chunks_exact_mut(bytes)) {
                    let le = word.to_le_bytes();
                    match format {
                        HogFormat::I16 => dst.copy_from_slice(&le[2..4]),
                        HogFormat::I24 => dst.copy_from_slice(&le[1..4]),
                        HogFormat::I32 => dst.copy_from_slice(&le),
                        HogFormat::F32 => {}
                    }
                }
            }
            Self::Float { scratch, render } => {
                if scratch.len() < total {
                    scratch.resize(total, 0.0);
                }
                render(&mut scratch[..total]);
                for (value, dst) in scratch[..total].iter().zip(out.chunks_exact_mut(4)) {
                    dst.copy_from_slice(&value.to_le_bytes());
                }
            }
        }
    }
}

pub(super) struct Stream {
    pub(super) frames: u32,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    status: mpsc::Receiver<Status>,
}

impl Stream {
    pub(super) fn open(
        uid: String,
        rate: u32,
        depth: OutputBitDepth,
        backend: EngineBackend,
        dither: bool,
    ) -> Result<(Self, SampleFormat), String> {
        if uid.is_empty() || !(1..=384_000).contains(&rate) {
            return Err("Некорректный идентификатор или частота CoreAudio".into());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (tx, status) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("Shoal CoreAudio".into())
            .spawn(move || {
                let result = run(&uid, rate, depth, backend, dither, &stopping, &tx);
                if let Err(err) = result {
                    let _ = tx.send(Err(err));
                }
            })
            .map_err(|e| e.to_string())?;
        let mut stream = Self {
            frames: 0,
            stop,
            worker: Some(worker),
            status,
        };
        let (format, frames) = stream
            .status
            .recv()
            .map_err(|_| "Не удалось запустить поток CoreAudio".to_string())??;
        stream.frames = frames;
        Ok((stream, format))
    }

    pub(super) fn failure(&self) -> Option<String> {
        match self.status.try_recv() {
            Ok(Err(err)) => Some(err),
            Err(mpsc::TryRecvError::Disconnected) => Some("Поток CoreAudio остановлен".into()),
            _ => None,
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run(
    uid: &str,
    rate: u32,
    depth: OutputBitDepth,
    backend: EngineBackend,
    dither: bool,
    stop: &AtomicBool,
    tx: &mpsc::Sender<Status>,
) -> Result<(), String> {
    let device_id = find_output_device_id(uid)
        .ok_or_else(|| "CoreAudio hog: устройство не найдено".to_string())?;
    // Keep the guard alive for the whole stream; it releases hog mode on drop.
    let _hog = HogGuard::acquire(device_id)?;

    let dop = matches!(backend, EngineBackend::Dop(_));
    let formats = output_physical_formats(device_id);
    let mut selected = None;
    for format in HogFormat::candidates(depth, dop) {
        if let Some((stream_id, asbd)) = choose_physical_format(&formats, rate, *format) {
            selected = Some((*format, stream_id, asbd));
            break;
        }
    }
    let (format, stream_id, asbd) =
        selected.ok_or_else(|| format!("CoreAudio hog: нет физического формата {rate} Гц"))?;
    set_stream_physical_format(stream_id, asbd)?;
    set_device_sample_rate(device_id, rate as f64)
        .map_err(|e| format!("CoreAudio hog: частота {rate} Гц недоступна: {e}"))?;

    let mut unit = AudioUnit::new_uninitialized(IOType::HalOutput)
        .map_err(|e| format!("CoreAudio hog: AudioUnit: {e}"))?;
    unit.set_property(
        kAudioOutputUnitProperty_CurrentDevice,
        Scope::Global,
        Element::Output,
        Some(&device_id),
    )
    .map_err(|e| format!("CoreAudio hog: выбор устройства: {e}"))?;
    unit.set_stream_format(
        StreamFormat {
            sample_rate: rate as f64,
            sample_format: format.core(),
            flags: format.flags(),
            channels: 2,
        },
        Scope::Input,
        Element::Output,
    )
    .map_err(|e| format!("CoreAudio hog: формат потока: {e}"))?;

    let mut render = Renderer::new(backend, format, dither, rate)?;
    let bytes_per_frame = format.bytes() * 2;
    unit.set_render_callback::<_, Raw>(move |args| {
        let frames = args.num_frames;
        if frames == 0 {
            return Ok(());
        }
        // SAFETY: AudioUnit invokes the render callback with a valid mutable
        // interleaved AudioBufferList for the configured stereo stream format.
        // We only write within mDataByteSize and never retain the pointer.
        unsafe {
            if args.data.data.is_null() {
                return Ok(());
            }
            let list = &mut *args.data.data;
            if list.mNumberBuffers == 0 {
                return Ok(());
            }
            let buffer = &mut list.mBuffers[0];
            let needed = frames * bytes_per_frame;
            if buffer.mData.is_null() || (buffer.mDataByteSize as usize) < needed {
                return Ok(());
            }
            let out = std::slice::from_raw_parts_mut(buffer.mData as *mut u8, needed);
            render.render(frames, out);
        }
        Ok(())
    })
    .map_err(|e| format!("CoreAudio hog: render callback: {e}"))?;

    unit.initialize()
        .map_err(|e| format!("CoreAudio hog: инициализация: {e}"))?;
    let frames = device_u32(device_id, kAudioDevicePropertyBufferFrameSize).unwrap_or(0);
    unit.start()
        .map_err(|e| format!("CoreAudio hog: запуск: {e}"))?;
    let _ = tx.send(Ok((format.sample(), frames)));

    while !stop.load(Ordering::Acquire) {
        if !device_alive(device_id) {
            let _ = unit.stop();
            return Err("CoreAudio hog: аудиоустройство отключено".into());
        }
        thread::park_timeout(Duration::from_millis(20));
    }
    let _ = unit.stop();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dop_uses_24bit_only() {
        for depth in [
            OutputBitDepth::Auto,
            OutputBitDepth::Bits16,
            OutputBitDepth::Bits24,
            OutputBitDepth::Bits32,
            OutputBitDepth::Float32,
        ] {
            assert_eq!(HogFormat::candidates(depth, true), &[HogFormat::I24]);
        }
    }

    fn physical(bits: u32, flags: u32, channels: u32, rate: u32) -> OutputPhysicalFormat {
        OutputPhysicalFormat {
            stream_id: 7,
            desc: objc2_core_audio::AudioStreamRangedDescription {
                mFormat: AudioStreamBasicDescription {
                    mSampleRate: 48_000.0,
                    mFormatID: LINEAR_PCM,
                    mFormatFlags: flags,
                    mBytesPerPacket: 4 * channels,
                    mFramesPerPacket: 1,
                    mBytesPerFrame: 4 * channels,
                    mChannelsPerFrame: channels,
                    mBitsPerChannel: bits,
                    mReserved: 0,
                },
                mSampleRateRange: objc2_core_audio_types::AudioValueRange {
                    mMinimum: rate as f64,
                    mMaximum: rate as f64,
                },
            },
        }
    }

    #[test]
    fn selects_matching_stereo_physical_format_and_rate() {
        let int32 = FLAG_SIGNED_INTEGER | 1 << 3;
        let formats = vec![
            physical(32, int32, 2, 44_100),
            physical(24, int32, 2, 96_000),
            physical(24, FLAG_FLOAT, 2, 96_000),
            physical(24, int32, 8, 96_000),
        ];
        let (stream, asbd) =
            choose_physical_format(&formats, 96_000, HogFormat::I24).expect("24-bit stereo 96k");
        assert_eq!(stream, 7);
        assert_eq!(asbd.mSampleRate, 96_000.0);
        assert_eq!(asbd.mBitsPerChannel, 24);
        assert!(choose_physical_format(&formats, 192_000, HogFormat::I24).is_none());
        assert!(choose_physical_format(&formats, 96_000, HogFormat::F32).is_none());
    }

    #[test]
    fn bit_depth_policy_selects_integer_formats() {
        assert_eq!(
            HogFormat::candidates(OutputBitDepth::Bits16, false),
            &[HogFormat::I16]
        );
        assert_eq!(
            HogFormat::candidates(OutputBitDepth::Bits24, false),
            &[HogFormat::I24]
        );
        assert_eq!(
            HogFormat::candidates(OutputBitDepth::Bits32, false),
            &[HogFormat::I32]
        );
        assert_eq!(
            HogFormat::candidates(OutputBitDepth::Float32, false),
            &[HogFormat::F32]
        );
    }
}
