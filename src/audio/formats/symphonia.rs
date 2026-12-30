use std::collections::VecDeque;
use std::path::Path;

use symphonia::core::audio::sample::{
    i24, u24, Sample as SymphoniaSample, SampleFormat as SymphoniaSampleFormat,
};
use symphonia::core::audio::{Audio as _, AudioBuffer, GenericAudioBufferRef};
use symphonia::core::codecs::audio::well_known as wk;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{TimeBase, Timestamp};

use super::RawSource;
use crate::audio::dsp::channel::{downmix_frame, ChannelLayout};

struct PcmFrame {
    sample: [f64; 2],
    exact: Option<[i32; 2]>,
}

pub(crate) struct SymphoniaRawSource {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    sample_rate: u32,
    duration: f64,
    pending: VecDeque<PcmFrame>,
    eof: bool,
    /// Exact integer bypass is available only for integer, stereo/mono input.
    exact_bits: Option<u8>,
    /// Track timebase ticks per audio sample (usually 1.0).
    time_ticks_per_sample: f64,
    /// Frames to discard after a packet-aligned seek to reach the exact sample.
    skip_frames: u64,
    /// Presentation timestamp offset (CAF priming) in source samples.
    timestamp_delay: i64,
}

impl SymphoniaRawSource {
    pub(crate) fn open(
        path: &Path,
        fallback_duration: f64,
        fallback_sample_rate: u32,
    ) -> Result<Self, String> {
        let file =
            std::fs::File::open(path).map_err(|e| format!("Не удалось открыть файл: {e}"))?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());

        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }

        let mut format_opts = FormatOptions::default();
        format_opts.prebuild_seek_index = true;

        let format = symphonia::default::get_probe()
            .probe(&hint, mss, format_opts, MetadataOptions::default())
            .map_err(|e| format!("Не удалось распознать формат файла: {e}"))?;

        let (
            track_id,
            sample_rate,
            num_frames,
            meta_duration,
            bits_per_sample,
            channels,
            sample_width,
            time_base,
            delay_samples,
        ) = {
            let track = format
                .default_track(TrackType::Audio)
                .ok_or_else(|| "В файле нет аудиодорожки".to_string())?;
            let params = track
                .codec_params
                .as_ref()
                .and_then(|p| p.audio())
                .ok_or_else(|| "Неизвестные параметры аудиокодека".to_string())?;
            let sr = params
                .sample_rate
                .unwrap_or(if fallback_sample_rate > 0 {
                    fallback_sample_rate
                } else {
                    48000
                })
                .max(1);
            let dur = track
                .time_base
                .and_then(|tb| track.duration.and_then(|d| tb.calc_duration(d)))
                .map(|t| t.as_secs_f64());
            let width = params
                .sample_format
                .and_then(integer_sample_width)
                .or_else(|| integer_width_for_codec(params.codec));
            (
                track.id,
                sr,
                track.num_frames,
                dur,
                params.bits_per_sample,
                params.channels.clone(),
                width,
                track.time_base,
                i64::from(track.delay.unwrap_or(0)),
            )
        };

        let time_ticks_per_sample = match time_base {
            Some(TimeBase { numer, denom }) => {
                let ticks = denom.get() as f64 / (numer.get() as f64 * sample_rate as f64);
                if ticks.is_finite() && ticks > 0.0 {
                    ticks
                } else {
                    1.0
                }
            }
            None => 1.0,
        };

        let decoder = {
            let track = format
                .default_track(TrackType::Audio)
                .ok_or_else(|| "В файле нет аудиодорожки".to_string())?;
            let params = track
                .codec_params
                .as_ref()
                .and_then(|p| p.audio())
                .ok_or_else(|| "Неизвестные параметры аудиокодека".to_string())?;
            symphonia::default::get_codecs()
                .make_audio_decoder(params, &AudioDecoderOptions::default())
                .map_err(|e| format!("Неподдерживаемый аудиокодек: {e}"))?
        };

        let mut duration = 0.0f64;
        if let Some(nf) = num_frames {
            if nf > 0 {
                duration = nf as f64 / sample_rate as f64;
            }
        }
        if duration <= 0.0 {
            if let Some(d) = meta_duration {
                if d.is_finite() && d > 0.0 {
                    duration = d;
                }
            }
        }
        if duration <= 0.0 && fallback_duration.is_finite() && fallback_duration > 0.0 {
            duration = fallback_duration;
        }

        let layout = channels
            .as_ref()
            .map(|c| ChannelLayout::from_channel_count(c.count()))
            .unwrap_or(ChannelLayout::Unknown(2));
        let exact_bits = if layout.is_passthrough() {
            sample_width.map(|width| {
                let valid = bits_per_sample
                    .map(|b| b.min(u32::from(width)).max(1))
                    .unwrap_or(u32::from(width));
                valid.min(u32::from(width)) as u8
            })
        } else {
            None
        };

        Ok(Self {
            format,
            decoder,
            track_id,
            sample_rate,
            duration,
            pending: VecDeque::new(),
            eof: false,
            exact_bits,
            time_ticks_per_sample,
            skip_frames: 0,
            timestamp_delay: delay_samples,
        })
    }

    /// Decodes packets until at least one stereo frame is queued in `pending`.
    /// Returns false at EOF (or when no further frames could be produced this call).
    fn decode_next(&mut self) -> bool {
        let want_exact = self.exact_bits.is_some();
        let Self {
            format,
            decoder,
            track_id,
            pending,
            eof,
            ..
        } = self;

        let mut guard = 0u32;
        while guard < 4096 {
            guard += 1;
            let packet = match format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => {
                    *eof = true;
                    return false;
                }
                Err(SymphoniaError::ResetRequired) => {
                    *eof = true;
                    return false;
                }
                Err(SymphoniaError::IoError(ref e)) => {
                    if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        *eof = true;
                        return false;
                    }
                    continue;
                }
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(_) => {
                    *eof = true;
                    return false;
                }
            };

            if packet.track_id != *track_id {
                continue;
            }

            match decoder.decode(&packet) {
                Ok(decoded) => {
                    let frames = decoded.frames();
                    if frames == 0 || decoded.num_planes() == 0 {
                        continue;
                    }
                    let pushed = match decoded {
                        GenericAudioBufferRef::U8(buf) => push_planar(buf, want_exact, pending),
                        GenericAudioBufferRef::U16(buf) => push_planar(buf, want_exact, pending),
                        GenericAudioBufferRef::U24(buf) => push_planar(buf, want_exact, pending),
                        GenericAudioBufferRef::U32(buf) => push_planar(buf, want_exact, pending),
                        GenericAudioBufferRef::S8(buf) => push_planar(buf, want_exact, pending),
                        GenericAudioBufferRef::S16(buf) => push_planar(buf, want_exact, pending),
                        GenericAudioBufferRef::S24(buf) => push_planar(buf, want_exact, pending),
                        GenericAudioBufferRef::S32(buf) => push_planar(buf, want_exact, pending),
                        GenericAudioBufferRef::F32(buf) => push_planar(buf, false, pending),
                        GenericAudioBufferRef::F64(buf) => push_planar(buf, false, pending),
                    };
                    if pushed {
                        return true;
                    }
                }
                Err(SymphoniaError::DecodeError(_)) | Err(SymphoniaError::IoError(_)) => continue,
                Err(_) => {
                    *eof = true;
                    return false;
                }
            }
        }
        false
    }

    fn skip_pending_frames(&mut self) {
        while self.skip_frames > 0 {
            if self.pending.pop_front().is_some() {
                self.skip_frames -= 1;
                continue;
            }
            if self.eof || !self.decode_next() {
                self.skip_frames = 0;
                break;
            }
        }
    }

    /// Sample-accurate seek by absolute source frame.  Symphonia seeks to the
    /// packet containing the timestamp; any frames before the requested frame
    /// are discarded on read.
    pub(crate) fn seek_frames(&mut self, frame: u64) -> bool {
        self.pending.clear();
        self.eof = false;
        self.skip_frames = 0;
        let shifted = frame as i64 - self.timestamp_delay;
        let ticks = (shifted as f64 * self.time_ticks_per_sample).round() as i64;
        let result = self.format.seek(
            SeekMode::Accurate,
            SeekTo::Timestamp {
                ts: Timestamp::new(ticks.max(0)),
                track_id: self.track_id,
            },
        );
        if let Ok(seeked) = result {
            self.decoder.reset();
            let delta = seeked.required_ts.saturating_delta(seeked.actual_ts);
            let skip = if self.time_ticks_per_sample > 1e-12 {
                ((delta.get().max(0) as f64) / self.time_ticks_per_sample).round() as u64
            } else {
                0
            };
            self.skip_frames = skip;
            true
        } else {
            false
        }
    }

    fn drain_pending(&mut self, out: &mut Vec<f64>, need: &mut usize) {
        while *need > 0 {
            let frame = match self.pending.pop_front() {
                Some(f) => f,
                None => break,
            };
            out.push(frame.sample[0]);
            out.push(frame.sample[1]);
            *need -= 1;
        }
    }
}

impl RawSource for SymphoniaRawSource {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn duration(&self) -> f64 {
        self.duration
    }

    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        if wanted_frames == 0 {
            return;
        }
        let mut need = wanted_frames;
        self.skip_pending_frames();
        self.drain_pending(out, &mut need);
        while need > 0 && !self.eof {
            let produced = self.decode_next();
            self.skip_pending_frames();
            self.drain_pending(out, &mut need);
            if !produced && self.skip_frames == 0 {
                break;
            }
        }
    }

    fn read_exact_i32(&mut self, out: &mut Vec<i32>, wanted_frames: usize) -> bool {
        if self.exact_bits.is_none() {
            return false;
        }
        if wanted_frames == 0 {
            return true;
        }
        let mut need = wanted_frames;
        self.skip_pending_frames();
        while need > 0 {
            while let Some(frame) = self.pending.front() {
                let Some(exact) = frame.exact else {
                    return false;
                };
                out.push(exact[0]);
                out.push(exact[1]);
                self.pending.pop_front();
                need -= 1;
                if need == 0 {
                    return true;
                }
            }
            if self.eof {
                break;
            }
            let produced = self.decode_next();
            self.skip_pending_frames();
            if !produced && self.pending.is_empty() && self.skip_frames == 0 {
                break;
            }
        }
        true
    }

    fn exact_bits(&self) -> Option<u8> {
        self.exact_bits
    }

    fn seek(&mut self, secs: f64) {
        let secs = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
        let frame = (secs * self.sample_rate as f64).floor() as u64;
        if !self.seek_frames(frame) {
            self.pending.clear();
            self.eof = true;
        }
    }
}

fn integer_sample_width(format: SymphoniaSampleFormat) -> Option<u8> {
    match format {
        SymphoniaSampleFormat::U8 | SymphoniaSampleFormat::S8 => Some(8),
        SymphoniaSampleFormat::U16 | SymphoniaSampleFormat::S16 => Some(16),
        SymphoniaSampleFormat::U24 | SymphoniaSampleFormat::S24 => Some(24),
        SymphoniaSampleFormat::U32 | SymphoniaSampleFormat::S32 => Some(32),
        SymphoniaSampleFormat::F32 | SymphoniaSampleFormat::F64 => None,
    }
}

/// Infer the decoded integer sample container from the codec id when the
/// container did not set `AudioCodecParameters::sample_format` (Symphonia
/// 0.6 leaves it unset for WAV/AIFF/FLAC/ALAC demuxers).
fn integer_width_for_codec(codec: symphonia::core::codecs::audio::AudioCodecId) -> Option<u8> {
    match codec {
        wk::CODEC_ID_PCM_S32LE
        | wk::CODEC_ID_PCM_S32LE_PLANAR
        | wk::CODEC_ID_PCM_S32BE
        | wk::CODEC_ID_PCM_S32BE_PLANAR
        | wk::CODEC_ID_PCM_U32LE
        | wk::CODEC_ID_PCM_U32LE_PLANAR
        | wk::CODEC_ID_PCM_U32BE
        | wk::CODEC_ID_PCM_U32BE_PLANAR
        // FLAC and ALAC decoders always emit i32 left-justified samples.
        | wk::CODEC_ID_FLAC
        | wk::CODEC_ID_ALAC => Some(32),
        wk::CODEC_ID_PCM_S24LE
        | wk::CODEC_ID_PCM_S24LE_PLANAR
        | wk::CODEC_ID_PCM_S24BE
        | wk::CODEC_ID_PCM_S24BE_PLANAR
        | wk::CODEC_ID_PCM_U24LE
        | wk::CODEC_ID_PCM_U24LE_PLANAR
        | wk::CODEC_ID_PCM_U24BE
        | wk::CODEC_ID_PCM_U24BE_PLANAR => Some(24),
        wk::CODEC_ID_PCM_S16LE
        | wk::CODEC_ID_PCM_S16LE_PLANAR
        | wk::CODEC_ID_PCM_S16BE
        | wk::CODEC_ID_PCM_S16BE_PLANAR
        | wk::CODEC_ID_PCM_U16LE
        | wk::CODEC_ID_PCM_U16LE_PLANAR
        | wk::CODEC_ID_PCM_U16BE
        | wk::CODEC_ID_PCM_U16BE_PLANAR => Some(16),
        wk::CODEC_ID_PCM_S8
        | wk::CODEC_ID_PCM_S8_PLANAR
        | wk::CODEC_ID_PCM_U8
        | wk::CODEC_ID_PCM_U8_PLANAR => Some(8),
        _ => None,
    }
}

trait DecodedSample: Copy {
    fn exact_i32(self) -> Option<i32>;
    fn as_f64(self) -> f64;
}

fn integer_to_f64(v: i32) -> f64 {
    v as f64 / 2_147_483_648.0
}

impl DecodedSample for i8 {
    fn exact_i32(self) -> Option<i32> {
        Some((self as i32) << 24)
    }
    fn as_f64(self) -> f64 {
        integer_to_f64((self as i32) << 24)
    }
}
impl DecodedSample for u8 {
    fn exact_i32(self) -> Option<i32> {
        Some(((self as i32) - 128) << 24)
    }
    fn as_f64(self) -> f64 {
        integer_to_f64(((self as i32) - 128) << 24)
    }
}
impl DecodedSample for i16 {
    fn exact_i32(self) -> Option<i32> {
        Some((self as i32) << 16)
    }
    fn as_f64(self) -> f64 {
        integer_to_f64((self as i32) << 16)
    }
}
impl DecodedSample for u16 {
    fn exact_i32(self) -> Option<i32> {
        Some(((self as i32) - 32_768) << 16)
    }
    fn as_f64(self) -> f64 {
        integer_to_f64(((self as i32) - 32_768) << 16)
    }
}
impl DecodedSample for i24 {
    fn exact_i32(self) -> Option<i32> {
        Some(self.0.wrapping_shl(8))
    }
    fn as_f64(self) -> f64 {
        integer_to_f64(self.0.wrapping_shl(8))
    }
}
impl DecodedSample for u24 {
    fn exact_i32(self) -> Option<i32> {
        Some((self.0 as i32 - 0x80_0000).wrapping_shl(8))
    }
    fn as_f64(self) -> f64 {
        integer_to_f64((self.0 as i32 - 0x80_0000).wrapping_shl(8))
    }
}
impl DecodedSample for i32 {
    fn exact_i32(self) -> Option<i32> {
        Some(self)
    }
    fn as_f64(self) -> f64 {
        integer_to_f64(self)
    }
}
impl DecodedSample for u32 {
    fn exact_i32(self) -> Option<i32> {
        Some(self.wrapping_sub(0x8000_0000) as i32)
    }
    fn as_f64(self) -> f64 {
        integer_to_f64(self.wrapping_sub(0x8000_0000) as i32)
    }
}
impl DecodedSample for f32 {
    fn exact_i32(self) -> Option<i32> {
        None
    }
    fn as_f64(self) -> f64 {
        self as f64
    }
}
impl DecodedSample for f64 {
    fn exact_i32(self) -> Option<i32> {
        None
    }
    fn as_f64(self) -> f64 {
        self
    }
}

fn push_planar<T>(buf: &AudioBuffer<T>, want_exact: bool, pending: &mut VecDeque<PcmFrame>) -> bool
where
    T: SymphoniaSample + DecodedSample,
{
    let frames = buf.frames();
    let channels = buf.num_planes();
    if frames == 0 || channels == 0 {
        return false;
    }
    let before = pending.len();
    if channels <= 2 {
        let Some(p0) = buf.plane(0) else {
            return false;
        };
        let p1 = if channels == 2 { buf.plane(1) } else { None };
        for f in 0..frames {
            let a = p0[f];
            let b = p1.map(|p| p[f]).unwrap_or(a);
            let (ex_a, ex_b) = if want_exact {
                (a.exact_i32(), b.exact_i32())
            } else {
                (None, None)
            };
            let sample = [
                ex_a.map(integer_to_f64).unwrap_or_else(|| a.as_f64()),
                ex_b.map(integer_to_f64).unwrap_or_else(|| b.as_f64()),
            ];
            let exact = match (ex_a, ex_b) {
                (Some(l), Some(r)) => Some([l, r]),
                _ => None,
            };
            pending.push_back(PcmFrame { sample, exact });
        }
    } else {
        let layout = ChannelLayout::from_channel_count(channels);
        let planes: Vec<&[T]> = (0..channels).filter_map(|c| buf.plane(c)).collect();
        if planes.len() < 2 {
            return false;
        }
        let mut values = vec![0.0f64; planes.len()];
        for f in 0..frames {
            for (c, plane) in planes.iter().enumerate() {
                values[c] = plane.get(f).copied().map(|v| v.as_f64()).unwrap_or(0.0);
            }
            let [l, r] = downmix_frame(&values, layout);
            pending.push_back(PcmFrame {
                sample: [l, r],
                exact: None,
            });
        }
    }
    pending.len() > before
}
