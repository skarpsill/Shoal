use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{Device, SampleFormat, SizedSample, Stream, StreamConfig, I24};

use crate::audio::dop::dop_word_i32;
use crate::audio::formats::dsd::DsdDopSource;

/// Writes a signed 24-bit DoP word into the integer sample type of the
/// output stream without an intermediate float conversion.
trait DopSample: SizedSample {
    fn from_dop_word(word: i32) -> Self;
}

impl DopSample for I24 {
    #[inline]
    fn from_dop_word(word: i32) -> Self {
        I24::new_unchecked(word)
    }
}

impl DopSample for i32 {
    #[inline]
    fn from_dop_word(word: i32) -> Self {
        word << 8
    }
}

pub(crate) struct DopShared {
    pub(crate) source: Mutex<DsdDopSource>,
    pub(crate) playing: AtomicBool,
    pub(crate) finished: AtomicBool,
    /// DoP is full-scale by design; muting stops the source and emits the
    /// DSD idle pattern instead of attempting PCM gain.
    pub(crate) muted: AtomicBool,
    pub(crate) frames: AtomicU64,
}

pub(crate) fn build_dop_stream(
    device: &Device,
    config: &StreamConfig,
    sample_format: SampleFormat,
    shared: Arc<DopShared>,
) -> Result<Stream, String> {
    match sample_format {
        SampleFormat::I24 => build_dop_typed_stream::<I24>(device, config, shared),
        SampleFormat::I32 => build_dop_typed_stream::<i32>(device, config, shared),
        _ => Err("DoP требует 24- или 32-битный целочисленный поток".to_string()),
    }
}

fn build_dop_typed_stream<T>(
    device: &Device,
    config: &StreamConfig,
    shared: Arc<DopShared>,
) -> Result<Stream, String>
where
    T: DopSample + 'static,
{
    let channels = config.channels as usize;
    if channels != 2 {
        return Err("DoP в этой версии работает только со стереовыходом".to_string());
    }
    let mut marker_fa = false;
    let mut scratch: Vec<[i32; 2]> = vec![[0; 2]; 2048];

    let stream = device
        .build_output_stream::<T, _, _>(
            config.clone(),
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let frames_total = data.len() / channels;
                if frames_total == 0 {
                    return;
                }
                if scratch.len() < frames_total {
                    scratch.resize(frames_total, [0; 2]);
                }
                let playing = shared.playing.load(Ordering::Relaxed);
                let muted = shared.muted.load(Ordering::Relaxed);
                let mut finished = shared.finished.load(Ordering::Relaxed);
                let mut written = 0usize;
                let mut payload = [[0u8; 2]; 2];

                if playing && !finished && !muted {
                    if let Ok(mut source) = shared.source.try_lock() {
                        for _ in 0..frames_total {
                            if source.read_frame(&mut payload) {
                                scratch[written] = [
                                    dop_word_i32(marker_fa, payload[0]),
                                    dop_word_i32(marker_fa, payload[1]),
                                ];
                                marker_fa = !marker_fa;
                                written += 1;
                            } else {
                                finished = true;
                                break;
                            }
                        }
                    }
                }
                if finished {
                    shared.finished.store(true, Ordering::Relaxed);
                    shared.playing.store(false, Ordering::Relaxed);
                }
                // Keep DoP markers running during pause/end-of-file with the
                // standard DSD idle pattern so a DoP DAC stays locked in DSD mode.
                for slot in scratch.iter_mut().take(frames_total).skip(written) {
                    let idle = dop_word_i32(marker_fa, [0x69, 0x96]);
                    *slot = [idle, idle];
                    marker_fa = !marker_fa;
                }
                for (f, frame) in data.chunks_mut(channels).take(frames_total).enumerate() {
                    frame[0] = T::from_dop_word(scratch[f][0]);
                    frame[1] = T::from_dop_word(scratch[f][1]);
                }
                if written > 0 {
                    shared.frames.fetch_add(written as u64, Ordering::Relaxed);
                }
            },
            move |err| {
                eprintln!("DoP stream error: {err}");
            },
            None,
        )
        .map_err(|e| format!("Не удалось открыть DoP-поток: {e}"))?;

    stream
        .play()
        .map_err(|e| format!("Не удалось запустить DoP-поток: {e}"))?;
    Ok(stream)
}
