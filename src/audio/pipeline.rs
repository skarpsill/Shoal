use std::time::Instant;

use super::dsp::chain::DspChain;
use super::dsp::dither::GainRamp;
use super::dsp::resample::SincResampler;
use super::formats::{Md5Status, RawSource};
use super::types::{AudioSettings, EqSettings};

const DECODE_CHUNK_FRAMES: usize = 2048;
const EXACT_RAMP_MS: f64 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecodeMode {
    Float,
    Exact,
}

pub(crate) struct SourcePlayer {
    raw: Box<dyn RawSource>,
    src_rate: u32,
    target_rate: u32,
    duration: f64,
    /// Absolute source-frame position of the next output frame.
    pos: f64,
    /// Source frames advanced per output frame.
    step: f64,
    /// Decoded stereo frames in f64; `buf[0]` is at absolute source frame `base_idx`.
    buf: Vec<[f64; 2]>,
    base_idx: u64,
    source_eof: bool,
    /// Exact integer frames (left-justified i32, stereo), used by bit-exact bypass.
    exact_buf: Vec<[i32; 2]>,
    exact_base_idx: u64,
    exact_eof: bool,
    decode_mode: DecodeMode,
    pub(crate) finished: bool,
    settings: AudioSettings,
    chain: DspChain,
    sinc: SincResampler,
    tmp: Vec<f64>,
    tmp_exact: Vec<i32>,
    volume_ramp: GainRamp,
    volume_started: bool,
    defer_output_gain: bool,
    decode_ns: u64,
}

impl SourcePlayer {
    /// Legacy constructor: default audio settings with a graphic EQ.
    pub(crate) fn new(
        raw: Box<dyn RawSource>,
        target_rate: u32,
        eq: EqSettings,
        start_secs: f64,
    ) -> Self {
        let mut settings = AudioSettings::default();
        settings.eq = eq;
        Self::with_audio(raw, target_rate, &settings, start_secs)
    }

    pub(crate) fn with_audio(
        raw: Box<dyn RawSource>,
        target_rate: u32,
        settings: &AudioSettings,
        start_secs: f64,
    ) -> Self {
        let src_rate = raw.sample_rate().max(1);
        let target_rate = target_rate.max(1);
        let raw_dur = raw.duration();
        let duration = if raw_dur.is_finite() && raw_dur > 0.0 {
            raw_dur
        } else {
            0.0
        };
        let step = src_rate as f64 / target_rate as f64;
        let start = if start_secs.is_finite() {
            start_secs.clamp(0.0, duration)
        } else {
            0.0
        };
        let start_frame = (start * src_rate as f64).floor() as u64;
        let mut chain = DspChain::new(target_rate);
        chain.update(settings, target_rate);
        let mut player = SourcePlayer {
            raw,
            src_rate,
            target_rate,
            duration,
            pos: start_frame as f64,
            step,
            buf: Vec::new(),
            base_idx: start_frame,
            source_eof: false,
            exact_buf: Vec::new(),
            exact_base_idx: start_frame,
            exact_eof: false,
            decode_mode: DecodeMode::Float,
            finished: false,
            settings: settings.clone(),
            chain,
            sinc: SincResampler::with_quality(
                src_rate,
                target_rate,
                settings.output_format.resampler_quality,
            ),
            tmp: Vec::new(),
            tmp_exact: Vec::new(),
            volume_ramp: GainRamp::new(1.0, EXACT_RAMP_MS, target_rate),
            volume_started: false,
            defer_output_gain: false,
            decode_ns: 0,
        };
        if start_frame > 0 {
            player.raw.seek(start);
        }
        player
    }

    pub(crate) fn position(&self) -> f64 {
        let t = self.pos / self.src_rate as f64;
        let t = if t.is_finite() && t >= 0.0 { t } else { 0.0 };
        if self.duration > 0.0 {
            t.min(self.duration)
        } else {
            t
        }
    }

    /// Nanoseconds spent in raw source reads during the last fill call.
    pub(crate) fn last_decode_ns(&self) -> u64 {
        self.decode_ns
    }

    pub(crate) fn decode_error(&self) -> Option<String> {
        self.raw.decode_error()
    }

    /// Leaves final volume, limiter and clamp to the output callback.
    pub(crate) fn defer_output_gain(&mut self) {
        self.defer_output_gain = true;
    }

    fn last_index(&self) -> Option<u64> {
        if self.buf.is_empty() {
            None
        } else {
            Some(self.base_idx + self.buf.len() as u64 - 1)
        }
    }

    fn exact_last_index(&self) -> Option<u64> {
        if self.exact_buf.is_empty() {
            None
        } else {
            Some(self.exact_base_idx + self.exact_buf.len() as u64 - 1)
        }
    }

    /// Set the gain immediately (used by the engine before starting callback
    /// playback).  Subsequent volume changes are ramped.
    pub(crate) fn set_volume_now(&mut self, volume: f64) {
        self.volume_ramp.snap(clamp_unit(volume));
        self.volume_started = true;
    }

    /// Set a new target gain; changes are smoothed over 20 ms.
    pub(crate) fn set_volume(&mut self, volume: f64) {
        if !self.volume_started {
            self.volume_ramp.snap(clamp_unit(volume));
            self.volume_started = true;
        } else {
            self.volume_ramp.set_target(clamp_unit(volume));
        }
    }

    fn update_volume_from_callback(&mut self, volume: f64) {
        if !self.volume_started {
            self.volume_ramp.snap(clamp_unit(volume));
            self.volume_started = true;
        } else {
            self.volume_ramp.set_target(clamp_unit(volume));
        }
    }

    /// Bit-exact bypass is possible only when the source has an exact integer
    /// path, no resampling is needed, all DSP blocks are bypassed and the gain
    /// ramp is settled at unity.
    pub(crate) fn exact_bypass_possible(&self) -> Option<u8> {
        let bits = self.raw.exact_bits()?;
        if bits == 0 || bits > 32 {
            return None;
        }
        if (self.step - 1.0).abs() > 1e-9 {
            return None;
        }
        if !self.chain.is_bypass() {
            return None;
        }
        if !self.defer_output_gain {
            if !self.volume_ramp.is_settled() {
                return None;
            }
            if (self.volume_ramp.current() - 1.0).abs() > 1e-12 {
                return None;
            }
        }
        Some(bits)
    }

    fn switch_decode_mode(&mut self, mode: DecodeMode) {
        if self.decode_mode == mode {
            return;
        }
        let frame = if self.pos.is_finite() && self.pos >= 0.0 {
            self.pos.floor() as u64
        } else {
            0
        };
        // Seek slightly into the target frame so floor(secs * rate) lands on
        // exactly `frame` even with floating-point rounding.  Frame zero is
        // left as an exact t=0 seek so decoders with accurate seeking keep the
        // first packet.
        let secs = if frame == 0 {
            0.0
        } else {
            (frame as f64 + 0.25) / self.src_rate as f64
        };
        self.raw.seek(secs);
        self.buf.clear();
        self.tmp.clear();
        self.exact_buf.clear();
        self.tmp_exact.clear();
        self.base_idx = frame;
        self.exact_base_idx = frame;
        self.source_eof = false;
        self.exact_eof = false;
        self.decode_mode = mode;
        self.chain.reset();
    }

    pub(super) fn buffer_dsd(mut self) -> Result<Self, String> {
        self.raw = Box::new(super::prefetch::Prefetch::new(self.raw)?);
        self.tmp.reserve(DECODE_CHUNK_FRAMES * 2);
        self.buf.reserve(DECODE_CHUNK_FRAMES * 4);
        Ok(self)
    }

    fn ensure(&mut self, upto: u64) -> bool {
        while !self.source_eof {
            match self.last_index() {
                Some(last) if last >= upto => break,
                _ => {}
            }
            self.tmp.clear();
            let started = Instant::now();
            self.raw.read(&mut self.tmp, DECODE_CHUNK_FRAMES);
            self.decode_ns = self.decode_ns.saturating_add(
                started.elapsed().as_nanos().min(u64::MAX as u128) as u64,
            );
            let pairs = self.tmp.len() / 2;
            if pairs == 0 {
                self.tmp.clear();
                if self.raw.pending() {
                    return false;
                }
                self.source_eof = true;
                break;
            }
            self.buf.reserve(pairs);
            for i in 0..pairs {
                self.buf.push([self.tmp[i * 2], self.tmp[i * 2 + 1]]);
            }
        }
        true
    }

    fn ensure_exact(&mut self, upto: u64) {
        while !self.exact_eof {
            match self.exact_last_index() {
                Some(last) if last >= upto => break,
                _ => {}
            }
            self.tmp_exact.clear();
            let started = Instant::now();
            let ok = self
                .raw
                .read_exact_i32(&mut self.tmp_exact, DECODE_CHUNK_FRAMES);
            self.decode_ns = self.decode_ns.saturating_add(
                started.elapsed().as_nanos().min(u64::MAX as u128) as u64,
            );
            if !ok {
                self.tmp_exact.clear();
                self.exact_eof = true;
                break;
            }
            let pairs = self.tmp_exact.len() / 2;
            if pairs == 0 {
                self.tmp_exact.clear();
                self.exact_eof = true;
                break;
            }
            self.exact_buf.reserve(pairs);
            for i in 0..pairs {
                self.exact_buf
                    .push([self.tmp_exact[i * 2], self.tmp_exact[i * 2 + 1]]);
            }
        }
    }

    fn sample_at(&self, idx: u64) -> [f64; 2] {
        if self.buf.is_empty() {
            return [0.0, 0.0];
        }
        let rel = idx.saturating_sub(self.base_idx) as usize;
        if rel < self.buf.len() {
            self.buf[rel]
        } else if let Some(last) = self.buf.last() {
            *last
        } else {
            [0.0, 0.0]
        }
    }

    fn exact_sample_at(&self, idx: u64) -> [i32; 2] {
        if self.exact_buf.is_empty() {
            return [0, 0];
        }
        let rel = idx.saturating_sub(self.exact_base_idx) as usize;
        if rel < self.exact_buf.len() {
            self.exact_buf[rel]
        } else if let Some(last) = self.exact_buf.last() {
            *last
        } else {
            [0, 0]
        }
    }

    /// Appends exact left-justified stereo samples to `out` (interleaved).
    /// Returns false when exact bypass is not possible.
    pub(crate) fn read_exact_i32(&mut self, out: &mut Vec<i32>, wanted_frames: usize) -> bool {
        if self.exact_bypass_possible().is_none() {
            return false;
        }
        self.decode_ns = 0;
        self.switch_decode_mode(DecodeMode::Exact);
        let mut produced = 0usize;
        while produced < wanted_frames && !self.finished {
            let i0 = if self.pos <= 0.0 {
                0
            } else {
                self.pos.floor() as u64
            };
            self.ensure_exact(i0.saturating_add(1));
            let last = match self.exact_last_index() {
                Some(last) => last,
                None => {
                    self.finished = true;
                    break;
                }
            };
            if self.exact_eof && i0 > last {
                self.finished = true;
                break;
            }
            let s = self.exact_sample_at(i0);
            out.push(s[0]);
            out.push(s[1]);
            produced += 1;
            self.pos += 1.0;
        }
        self.prune_exact_buffer();
        true
    }

    /// Fills a fixed slice with exact interleaved stereo samples for the audio
    /// callback.  Returns `None` when exact bypass is not currently possible.
    pub(crate) fn fill_exact_i32_into(
        &mut self,
        out: &mut [i32],
        max_frames: usize,
    ) -> Option<(usize, bool)> {
        if self.exact_bypass_possible().is_none() {
            return None;
        }
        self.decode_ns = 0;
        out.fill(0);
        let max_frames = max_frames.min(out.len() / 2);
        if max_frames == 0 {
            return Some((0, self.finished));
        }
        self.switch_decode_mode(DecodeMode::Exact);
        let mut written = 0usize;
        while written < max_frames && !self.finished {
            let i0 = if self.pos <= 0.0 {
                0
            } else {
                self.pos.floor() as u64
            };
            self.ensure_exact(i0.saturating_add(1));
            let last = match self.exact_last_index() {
                Some(last) => last,
                None => {
                    self.finished = true;
                    break;
                }
            };
            if self.exact_eof && i0 > last {
                self.finished = true;
                break;
            }
            let s = self.exact_sample_at(i0);
            out[written * 2] = s[0];
            out[written * 2 + 1] = s[1];
            written += 1;
            self.pos += 1.0;
        }
        self.prune_exact_buffer();
        Some((written, self.finished))
    }

    fn prune_exact_buffer(&mut self) {
        let keep_from = self.pos.floor() - 2.0;
        if keep_from > self.exact_base_idx as f64 && !self.exact_buf.is_empty() {
            let drop_n =
                ((keep_from - self.exact_base_idx as f64) as usize).min(self.exact_buf.len());
            if drop_n >= 32 {
                self.exact_buf.drain(..drop_n);
                self.exact_base_idx += drop_n as u64;
            }
        }
    }

    /// Fills `out` (interleaved stereo f64) with up to `out.len() / 2` frames.
    /// Returns `(frames_written, finished)`.
    pub(crate) fn fill_stereo(&mut self, out: &mut [f64], volume: f32) -> (usize, bool) {
        self.decode_ns = 0;
        out.fill(0.0);
        let max_frames = out.len() / 2;
        self.update_volume_from_callback(volume as f64);
        if max_frames == 0 {
            return (0, self.finished);
        }
        if self.decode_mode != DecodeMode::Float {
            self.switch_decode_mode(DecodeMode::Float);
        }
        let target_gain = self.volume_ramp.target();
        let volume_db = if target_gain > 1e-6 {
            (20.0 * target_gain.log10()).clamp(-60.0, 0.0)
        } else {
            -60.0
        };
        let unity_rate = (self.step - 1.0).abs() < 1e-9;
        let half = self.sinc.half();
        let mut written = 0usize;
        self.chain.reset_block_stats();

        while written < max_frames {
            if self.finished {
                break;
            }
            let pos = self.pos;
            let i0 = if pos <= 0.0 { 0 } else { pos.floor() as u64 };
            let frac = pos - i0 as f64;

            let lookahead = if unity_rate { 1 } else { half as u64 };
            if !self.ensure(i0.saturating_add(lookahead)) {
                // Silence the remainder without advancing transport or DSP state.
                break;
            }

            let last = match self.last_index() {
                Some(l) => l,
                None => {
                    self.finished = true;
                    break;
                }
            };
            if self.source_eof && i0 > last {
                self.finished = true;
                break;
            }

            let (l, r) = if unity_rate {
                let s = self.sample_at(i0);
                (s[0], s[1])
            } else {
                let (row0, row1, weight) = self.sinc.coeff_rows(frac);
                let mut l = 0.0f64;
                let mut r = 0.0f64;
                for j in 0..row0.len() {
                    let coeff = row0[j] + (row1[j] - row0[j]) * weight;
                    let offset = j as i64 - (half as i64 - 1);
                    let idx_i = i0 as i64 + offset;
                    let idx = if idx_i < 0 { 0 } else { idx_i as u64 };
                    let s = self.sample_at(idx);
                    l += s[0] * coeff;
                    r += s[1] * coeff;
                }
                (l, r)
            };

            let (ol, or) = if self.defer_output_gain {
                self.chain.process_dsp(l, r, volume_db)
            } else {
                let gain = self.volume_ramp.next();
                self.chain.process(l, r, gain, volume_db)
            };
            out[written * 2] = ol;
            out[written * 2 + 1] = or;
            written += 1;
            self.pos += self.step;
        }

        // Drop old decoded frames far behind the play position.
        let history = if unity_rate { 2.0 } else { half as f64 + 2.0 };
        let keep_from = self.pos.floor() - history;
        if keep_from > self.base_idx as f64 && !self.buf.is_empty() {
            let drop_n = ((keep_from - self.base_idx as f64) as usize).min(self.buf.len());
            if drop_n >= 32 {
                self.buf.drain(..drop_n);
                self.base_idx += drop_n as u64;
            }
        }

        (written, self.finished)
    }

    pub(crate) fn seek(&mut self, secs: f64) {
        let target = if secs.is_finite() {
            if self.duration > 0.0 {
                secs.clamp(0.0, self.duration)
            } else {
                secs.max(0.0)
            }
        } else {
            0.0
        };
        let target_frame = (target * self.src_rate as f64).floor() as u64;
        self.buf.clear();
        self.tmp.clear();
        self.exact_buf.clear();
        self.tmp_exact.clear();
        self.base_idx = target_frame;
        self.exact_base_idx = target_frame;
        self.pos = target_frame as f64;
        self.source_eof = false;
        self.exact_eof = false;
        self.finished = false;
        self.chain.reset();
        self.raw.seek(target);
    }

    pub(crate) fn set_eq(&mut self, eq: EqSettings, sample_rate: u32) {
        self.settings.eq = eq;
        self.chain.update(&self.settings, sample_rate.max(1));
    }

    pub(crate) fn set_audio_settings(&mut self, settings: &AudioSettings, sample_rate: u32) {
        let sr = sample_rate.max(1);
        let quality_changed = settings.output_format.resampler_quality
            != self.settings.output_format.resampler_quality;
        self.settings = settings.clone();
        if quality_changed {
            self.sinc = SincResampler::with_quality(
                self.src_rate,
                self.target_rate,
                settings.output_format.resampler_quality,
            );
        }
        self.chain.update(settings, sr);
    }

    pub(crate) fn set_leveling_gain_db(&mut self, gain_db: f64) {
        self.chain.set_leveling_gain_db(gain_db);
    }

    pub(crate) fn peak_levels(&self) -> (f32, f32, bool) {
        let (l, r, clip) = self.chain.block_peak();
        (l as f32, r as f32, clip || self.chain.clip_latched())
    }

    pub(crate) fn clear_clip(&mut self) {
        self.chain.clear_clip();
    }

    pub(crate) fn preamp_db(&self) -> f64 {
        if self.chain.is_bypass() {
            0.0
        } else {
            self.settings.preamp_db as f64
        }
    }

    pub(crate) fn md5_status(&self) -> Md5Status {
        self.raw.md5_status()
    }
}

#[inline]
fn clamp_unit(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}
