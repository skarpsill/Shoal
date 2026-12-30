use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{Device, FromSample, SampleFormat, SizedSample, Stream, StreamConfig, I24};

use crate::audio::dsp::clamp_volume;
use crate::audio::dsp::dither::{quantize_f64_to_i32_mode, DitherMode, DitherRng};
use crate::audio::pipeline::SourcePlayer;

pub(crate) struct EngineShared {
    pub(crate) player: Mutex<SourcePlayer>,
    pub(crate) playing: AtomicBool,
    pub(crate) finished: AtomicBool,
    pub(crate) volume_bits: AtomicU32,
    pub(crate) peak_l_bits: AtomicU32,
    pub(crate) peak_r_bits: AtomicU32,
    pub(crate) clip_flag: AtomicBool,
}

fn integer_bits_for(format: SampleFormat) -> Option<u32> {
    match format {
        SampleFormat::I8 | SampleFormat::U8 => Some(8),
        SampleFormat::I16 | SampleFormat::U16 => Some(16),
        SampleFormat::I24 | SampleFormat::U24 => Some(24),
        SampleFormat::I32 | SampleFormat::U32 => Some(32),
        SampleFormat::I64 | SampleFormat::U64 => Some(64),
        _ => None,
    }
}

pub(crate) fn build_stream(
    device: &Device,
    config: &StreamConfig,
    sample_format: SampleFormat,
    shared: Arc<EngineShared>,
    dither: bool,
) -> Result<Stream, String> {
    let integer_bits = integer_bits_for(sample_format);
    match sample_format {
        SampleFormat::F32 => build_typed_stream::<f32>(device, config, shared, None, false),
        SampleFormat::F64 => build_typed_stream::<f64>(device, config, shared, None, false),
        SampleFormat::I16 => {
            build_typed_stream::<i16>(device, config, shared, integer_bits, dither)
        }
        SampleFormat::I24 => {
            build_typed_stream::<I24>(device, config, shared, integer_bits, dither)
        }
        SampleFormat::I32 => {
            build_typed_stream::<i32>(device, config, shared, integer_bits, dither)
        }
        SampleFormat::I64 => {
            build_typed_stream::<i64>(device, config, shared, integer_bits, dither)
        }
        SampleFormat::I8 => build_typed_stream::<i8>(device, config, shared, integer_bits, dither),
        SampleFormat::U8 => build_typed_stream::<u8>(device, config, shared, integer_bits, dither),
        SampleFormat::U16 => {
            build_typed_stream::<u16>(device, config, shared, integer_bits, dither)
        }
        SampleFormat::U32 => {
            build_typed_stream::<u32>(device, config, shared, integer_bits, dither)
        }
        SampleFormat::U64 => {
            build_typed_stream::<u64>(device, config, shared, integer_bits, dither)
        }
        _ => Err("Неподдерживаемый формат аудиопотока".to_string()),
    }
}

fn build_typed_stream<T>(
    device: &Device,
    config: &StreamConfig,
    shared: Arc<EngineShared>,
    integer_bits: Option<u32>,
    dither: bool,
) -> Result<Stream, String>
where
    T: SizedSample + FromSample<f64> + FromSample<i32> + 'static,
{
    let channels = config.channels as usize;
    if channels == 0 {
        return Err("Некорректное число каналов устройства".to_string());
    }
    let quantize_bits = integer_bits.map(|bits| bits.min(32));
    let mut f64_scratch: Vec<f64> = vec![0.0; 8192 * 2];
    let mut i32_scratch: Vec<i32> = vec![0; 8192 * 2];
    let mut dither_rng = DitherRng::from_entropy();

    let stream = device
        .build_output_stream::<T, _, _>(
            config.clone(),
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let frames_total = data.len() / channels;
                if frames_total == 0 {
                    return;
                }
                let needed = frames_total * 2;
                if f64_scratch.len() < needed {
                    f64_scratch.resize(needed, 0.0);
                }
                if i32_scratch.len() < needed {
                    i32_scratch.resize(needed, 0);
                }

                let mut written = 0usize;
                let mut use_i32 = false;
                let playing = shared.playing.load(Ordering::Relaxed);
                let finished = shared.finished.load(Ordering::Relaxed);
                if playing && !finished {
                    let volume_f = f32::from_bits(shared.volume_bits.load(Ordering::Relaxed));
                    let volume = clamp_volume(volume_f) as f64;
                    if let Ok(mut player) = shared.player.try_lock() {
                        player.set_volume(volume);
                        let exact_bits = match integer_bits {
                            Some(bits) => player
                                .exact_bypass_possible()
                                .filter(|src_bits| u32::from(*src_bits) <= bits),
                            None => None,
                        };
                        if exact_bits.is_some() {
                            if let Some((w, fin)) =
                                player.fill_exact_i32_into(&mut i32_scratch[..needed], frames_total)
                            {
                                written = w;
                                use_i32 = true;
                                let mut peak_l = 0.0f32;
                                let mut peak_r = 0.0f32;
                                for f in 0..written {
                                    let l =
                                        (i32_scratch[f * 2] as f64 / 2_147_483_648.0).abs() as f32;
                                    let r = (i32_scratch[f * 2 + 1] as f64 / 2_147_483_648.0).abs()
                                        as f32;
                                    if l > peak_l {
                                        peak_l = l;
                                    }
                                    if r > peak_r {
                                        peak_r = r;
                                    }
                                }
                                shared
                                    .peak_l_bits
                                    .store(peak_l.to_bits(), Ordering::Relaxed);
                                shared
                                    .peak_r_bits
                                    .store(peak_r.to_bits(), Ordering::Relaxed);
                                if fin {
                                    shared.finished.store(true, Ordering::Relaxed);
                                    shared.playing.store(false, Ordering::Relaxed);
                                }
                            }
                        }
                        if !use_i32 {
                            let (w, fin) =
                                player.fill_stereo(&mut f64_scratch[..needed], volume as f32);
                            let (pl, pr, clip) = player.peak_levels();
                            shared.peak_l_bits.store(pl.to_bits(), Ordering::Relaxed);
                            shared.peak_r_bits.store(pr.to_bits(), Ordering::Relaxed);
                            if clip {
                                shared.clip_flag.store(true, Ordering::Relaxed);
                            }
                            written = w;
                            if let Some(qbits) = quantize_bits {
                                let mode = if dither && qbits < 32 {
                                    DitherMode::Tpdf
                                } else {
                                    DitherMode::None
                                };
                                for idx in 0..written * 2 {
                                    i32_scratch[idx] = quantize_f64_to_i32_mode(
                                        f64_scratch[idx],
                                        qbits as u8,
                                        mode,
                                        &mut dither_rng,
                                    );
                                }
                                use_i32 = true;
                            }
                            if fin {
                                shared.finished.store(true, Ordering::Relaxed);
                                shared.playing.store(false, Ordering::Relaxed);
                            }
                        }
                    }
                } else {
                    shared.peak_l_bits.store(0, Ordering::Relaxed);
                    shared.peak_r_bits.store(0, Ordering::Relaxed);
                }
                if written > frames_total {
                    written = frames_total;
                }

                let zero = T::from_sample(0i32);
                for (f, frame) in data.chunks_mut(channels).take(frames_total).enumerate() {
                    if f >= written {
                        for sample in frame.iter_mut() {
                            *sample = zero;
                        }
                        continue;
                    }
                    if use_i32 {
                        let l = i32_scratch[f * 2];
                        let r = i32_scratch[f * 2 + 1];
                        match channels {
                            1 => {
                                frame[0] = T::from_sample(((l as i64 + r as i64) / 2) as i32);
                            }
                            2 => {
                                frame[0] = T::from_sample(l);
                                frame[1] = T::from_sample(r);
                            }
                            _ => {
                                frame[0] = T::from_sample(l);
                                frame[1] = T::from_sample(r);
                                for sample in &mut frame[2..] {
                                    *sample = zero;
                                }
                            }
                        }
                    } else {
                        let l = f64_scratch[f * 2];
                        let r = f64_scratch[f * 2 + 1];
                        match channels {
                            1 => {
                                frame[0] = T::from_sample((l + r) * 0.5);
                            }
                            2 => {
                                frame[0] = T::from_sample(l);
                                frame[1] = T::from_sample(r);
                            }
                            _ => {
                                frame[0] = T::from_sample(l);
                                frame[1] = T::from_sample(r);
                                for sample in &mut frame[2..] {
                                    *sample = zero;
                                }
                            }
                        }
                    }
                }
            },
            move |err| {
                eprintln!("audio stream error: {err}");
            },
            None,
        )
        .map_err(|e| format!("Не удалось открыть аудиопоток: {e}"))?;

    stream
        .play()
        .map_err(|e| format!("Не удалось запустить аудиопоток: {e}"))?;
    Ok(stream)
}
