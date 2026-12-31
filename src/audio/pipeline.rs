use std::collections::VecDeque;
use std::time::Instant;

use super::dsp::chain::DspChain;
use super::dsp::dither::GainRamp;
use super::dsp::mp3_enhance::Mp3Enhancer;
use super::dsp::resample::SincResampler;
use super::formats::{Md5Status, RawSource};
use super::types::{AudioSettings, EqSettings, Mp3EnhanceSettings};

const DECODE_CHUNK_FRAMES: usize = 2048;
const EXACT_RAMP_MS: f64 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecodeMode {
    Float,
    Exact,
}

struct QueuedSource {
    raw: Box<dyn RawSource>,
    leveling_gain_db: f64,
}

struct TrackBoundary {
    source_index: u64,
    leveling_gain_db: f64,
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
    buf: VecDeque<[f64; 2]>,
    base_idx: u64,
    source_eof: bool,
    /// Exact integer frames (left-justified i32, stereo), used by bit-exact bypass.
    exact_buf: VecDeque<[i32; 2]>,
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
    mp3: Option<Mp3Enhancer>,
    mp3_bitrate_kbps: u16,
    mp3_skip: usize,
    mp3_draining: bool,
    decode_ns: u64,
    next_sources: VecDeque<QueuedSource>,
    track_boundaries: VecDeque<TrackBoundary>,
    output_boundaries: Vec<usize>,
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
            buf: VecDeque::new(),
            base_idx: start_frame,
            source_eof: false,
            exact_buf: VecDeque::new(),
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
            mp3: None,
            mp3_bitrate_kbps: 0,
            mp3_skip: 0,
            mp3_draining: false,
            decode_ns: 0,
            next_sources: VecDeque::new(),
            track_boundaries: VecDeque::new(),
            output_boundaries: Vec::new(),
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

    pub(crate) fn waiting_for_storage(&self) -> bool {
        self.raw.waiting_for_storage()
    }

    /// Nanoseconds spent in raw source reads during the last fill call.
    pub(crate) fn last_decode_ns(&self) -> u64 {
        self.decode_ns
    }

    pub(crate) fn decode_error(&self) -> Option<String> {
        self.raw.decode_error()
    }

    /// Appends a compatible source to be decoded seamlessly after the current
    /// one, preserving resampler and DSP state across the boundary.
    pub(crate) fn queue_next_source(
        &mut self,
        raw: Box<dyn RawSource>,
        leveling_gain_db: f64,
        require_same_exactness: bool,
    ) -> Result<(), String> {
        if self.raw.decode_error().is_some() {
            return Err("gapless: current source has a decoder error".into());
        }
        if raw.sample_rate().max(1) != self.src_rate {
            return Err(format!(
                "gapless: source rate {} != {}",
                raw.sample_rate(),
                self.src_rate
            ));
        }
        if require_same_exactness {
            let expected = self
                .next_sources
                .back()
                .map(|queued| queued.raw.exact_bits())
                .unwrap_or_else(|| self.raw.exact_bits());
            if raw.exact_bits() != expected {
                return Err("gapless: source exactness differs".into());
            }
        }
        self.next_sources.push_back(QueuedSource {
            raw,
            leveling_gain_db,
        });
        // The producer may already have decoded right up to EOF and marked
        // itself finished while its final frames are still in the output ring.
        // Adopt the queued source at the end of the existing buffer so short
        // tracks still splice seamlessly instead of falling back to a reopen.
        if self.finished || self.source_eof || self.exact_eof {
            let boundary = if self.decode_mode == DecodeMode::Exact {
                self.exact_base_idx + self.exact_buf.len() as u64
            } else {
                self.base_idx + self.buf.len() as u64
            };
            if self.switch_to_queued_source(boundary) {
                self.finished = false;
                self.source_eof = false;
                self.exact_eof = false;
            }
        }
        Ok(())
    }

    pub(crate) fn has_pending_next(&self) -> bool {
        !self.next_sources.is_empty() || !self.track_boundaries.is_empty()
    }

    pub(crate) fn clear_next_sources(&mut self) {
        // Only sources that have not been spliced into the decoded buffer can
        // be cancelled.  A boundary that was already committed must stay so the
        // callback can report the transition and the app can resynchronise.
        self.next_sources.clear();
        self.output_boundaries.clear();
    }

    pub(crate) fn take_output_boundaries(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.output_boundaries)
    }

    fn switch_to_queued_source(&mut self, boundary_index: u64) -> bool {
        let Some(next) = self.next_sources.pop_front() else {
            return false;
        };
        let next_duration = next.raw.duration();
        self.raw = next.raw;
        self.duration = if next_duration.is_finite() && next_duration > 0.0 {
            next_duration
        } else {
            0.0
        };
        self.track_boundaries.push_back(TrackBoundary {
            source_index: boundary_index,
            leveling_gain_db: next.leveling_gain_db,
        });
        true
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
        if self.mp3.as_ref().is_some_and(|m| m.is_active()) {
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
        self.buf = VecDeque::new();
        self.tmp.clear();
        self.exact_buf = VecDeque::new();
        self.tmp_exact.clear();
        self.base_idx = frame;
        self.exact_base_idx = frame;
        self.source_eof = false;
        self.exact_eof = false;
        self.decode_mode = mode;
        self.output_boundaries.clear();
        self.chain.reset();
    }

    pub(super) fn buffer_dsd(mut self) -> Result<Self, String> {
        self.raw = Box::new(super::prefetch::Prefetch::new(self.raw)?);
        self.tmp.reserve(DECODE_CHUNK_FRAMES * 2);
        self.buf.reserve(DECODE_CHUNK_FRAMES * 4);
        Ok(self)
    }

    /// Decode at most one block while the output queue is full. Keep the
    /// large reservoir upstream of DSP so live settings affect buffered audio.
    pub(crate) fn read_ahead_block(&mut self) -> bool {
        if self.finished || self.has_pending_next() {
            return false;
        }
        let bytes = self.settings.readahead_bytes();
        match self.decode_mode {
            DecodeMode::Float => {
                let n = self.buf.len();
                if self.source_eof
                    || n + DECODE_CHUNK_FRAMES > bytes / std::mem::size_of::<[f64; 2]>()
                {
                    return false;
                }
                self.ensure(self.base_idx + n as u64);
                self.buf.len() > n
            }
            DecodeMode::Exact => {
                let n = self.exact_buf.len();
                if self.exact_eof
                    || n + DECODE_CHUNK_FRAMES > bytes / std::mem::size_of::<[i32; 2]>()
                {
                    return false;
                }
                self.ensure_exact(self.exact_base_idx + n as u64);
                self.exact_buf.len() > n
            }
        }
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
            self.decode_ns = self
                .decode_ns
                .saturating_add(started.elapsed().as_nanos().min(u64::MAX as u128) as u64);
            let pairs = self.tmp.len() / 2;
            if pairs == 0 {
                self.tmp.clear();
                if self.raw.pending() {
                    return false;
                }
                if self.raw.decode_error().is_some() {
                    self.source_eof = true;
                    break;
                }
                let boundary_index = self.base_idx + self.buf.len() as u64;
                if self.switch_to_queued_source(boundary_index) {
                    continue;
                }
                self.source_eof = true;
                break;
            }
            self.buf.reserve(pairs);
            for i in 0..pairs {
                self.buf.push_back([self.tmp[i * 2], self.tmp[i * 2 + 1]]);
            }
        }
        true
    }

    fn ensure_exact(&mut self, upto: u64) -> bool {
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
            self.decode_ns = self
                .decode_ns
                .saturating_add(started.elapsed().as_nanos().min(u64::MAX as u128) as u64);
            if self.tmp_exact.is_empty() && self.raw.pending() {
                return false;
            }
            if !ok {
                self.tmp_exact.clear();
                if self.raw.decode_error().is_some() {
                    self.exact_eof = true;
                    break;
                }
                let boundary_index = self.exact_base_idx + self.exact_buf.len() as u64;
                if self.switch_to_queued_source(boundary_index) {
                    continue;
                }
                self.exact_eof = true;
                break;
            }
            let pairs = self.tmp_exact.len() / 2;
            if pairs == 0 {
                self.tmp_exact.clear();
                if self.raw.decode_error().is_some() {
                    self.exact_eof = true;
                    break;
                }
                let boundary_index = self.exact_base_idx + self.exact_buf.len() as u64;
                if self.switch_to_queued_source(boundary_index) {
                    continue;
                }
                self.exact_eof = true;
                break;
            }
            self.exact_buf.reserve(pairs);
            for i in 0..pairs {
                self.exact_buf
                    .push_back([self.tmp_exact[i * 2], self.tmp_exact[i * 2 + 1]]);
            }
        }
        true
    }

    fn sample_at(&self, idx: u64) -> [f64; 2] {
        if self.buf.is_empty() {
            return [0.0, 0.0];
        }
        let rel = idx.saturating_sub(self.base_idx) as usize;
        if rel < self.buf.len() {
            self.buf[rel]
        } else if let Some(last) = self.buf.back() {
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
        } else if let Some(last) = self.exact_buf.back() {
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
        self.output_boundaries.clear();
        self.switch_decode_mode(DecodeMode::Exact);
        let mut produced = 0usize;
        while produced < wanted_frames && !self.finished {
            let i0 = if self.pos <= 0.0 {
                0
            } else {
                self.pos.floor() as u64
            };
            if !self.ensure_exact(i0.saturating_add(1)) {
                break;
            }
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
            self.consume_exact_boundaries(None);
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
        self.output_boundaries.clear();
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
            if !self.ensure_exact(i0.saturating_add(1)) {
                break;
            }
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
            self.consume_exact_boundaries(Some(written));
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

    fn consume_exact_boundaries(&mut self, output_offset: Option<usize>) {
        while self
            .track_boundaries
            .front()
            .is_some_and(|boundary| self.pos >= boundary.source_index as f64)
        {
            self.track_boundaries.pop_front();
            if let Some(offset) = output_offset {
                self.output_boundaries.push(offset);
            }
        }
    }

    /// Fills `out` (interleaved stereo f64) with up to `out.len() / 2` frames.
    /// Returns `(frames_written, finished)`.
    pub(crate) fn fill_stereo(&mut self, out: &mut [f64], volume: f32) -> (usize, bool) {
        self.decode_ns = 0;
        self.output_boundaries.clear();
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
            if self.mp3_draining {
                let pending = if let Some(mp3) = &mut self.mp3 {
                    let n = mp3.drain_tail_into(&mut out[written * 2..], max_frames - written);
                    written += n;
                    mp3.has_tail()
                } else {
                    false
                };
                if pending {
                    break;
                }
                self.mp3_draining = false;
                if written >= max_frames {
                    break;
                }
            }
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
                let tail_pending = if let Some(mp3) = &mut self.mp3 {
                    let n = mp3.drain_tail_into(&mut out[written * 2..], max_frames - written);
                    written += n;
                    mp3.has_tail()
                } else {
                    false
                };
                if !tail_pending {
                    self.finished = true;
                }
                break;
            }
            while self
                .track_boundaries
                .front()
                .is_some_and(|boundary| self.pos >= boundary.source_index as f64)
            {
                let boundary = self.track_boundaries.pop_front().unwrap();
                self.chain.set_leveling_gain_db(boundary.leveling_gain_db);
                self.output_boundaries.push(written);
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

            let (l, r) = if let Some(mp3) = &mut self.mp3 {
                mp3.process_pre(l, r)
            } else {
                (l, r)
            };
            let (ol, or) = if self.defer_output_gain {
                self.chain.process_dsp(l, r, volume_db)
            } else {
                let gain = self.volume_ramp.next();
                self.chain.process(l, r, gain, volume_db)
            };
            let (ol, or) = if let Some(mp3) = &mut self.mp3 {
                mp3.process_post(ol, or)
            } else {
                (ol, or)
            };
            if self.mp3_skip > 0 {
                // The look-ahead limiter's first L outputs are initial
                // latency zeros; skip them so a file's total output length is
                // preserved once the tail is flushed at EOF.
                self.mp3_skip -= 1;
                self.pos += self.step;
                continue;
            }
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
        self.next_sources.clear();
        self.track_boundaries.clear();
        self.output_boundaries.clear();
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
        if let Some(mp3) = &mut self.mp3 {
            mp3.reset();
        }
        self.mp3_skip = self.mp3.as_ref().map_or(0, |mp3| mp3.latency_frames());
        self.mp3_draining = false;
        self.raw.seek(target);
    }

    pub(crate) fn set_mp3_enhancer(
        &mut self,
        settings: Mp3EnhanceSettings,
        bitrate_kbps: u16,
        sample_rate: u32,
    ) {
        self.mp3_bitrate_kbps = bitrate_kbps;
        let cutoff = settings.cutoff_hz_or_auto(bitrate_kbps);
        let mut effective = settings;
        effective.enabled = settings.active_for(bitrate_kbps, sample_rate.max(1));
        let was_active = self.mp3.as_ref().is_some_and(|mp3| mp3.is_active());
        if let Some(mp3) = &mut self.mp3 {
            mp3.set_settings(effective, cutoff);
        } else {
            self.mp3 = Some(Mp3Enhancer::new(sample_rate.max(1), cutoff, effective));
        }
        let now_active = self.mp3.as_ref().is_some_and(|mp3| mp3.is_active());
        if was_active && !now_active {
            self.mp3_skip = 0;
            self.mp3_draining = self.mp3.as_ref().is_some_and(|mp3| mp3.has_tail());
        } else {
            self.mp3_skip = if now_active {
                self.mp3.as_ref().map_or(0, |mp3| mp3.latency_frames())
            } else {
                0
            };
            if now_active {
                self.mp3_draining = false;
            }
        }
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
        let mp3_transition = if let Some(mp3) = &mut self.mp3 {
            let cutoff = settings
                .mp3_enhance
                .cutoff_hz_or_auto(self.mp3_bitrate_kbps);
            let mut effective = settings.mp3_enhance;
            effective.enabled = effective.active_for(self.mp3_bitrate_kbps, sr);
            let was_active = mp3.is_active();
            mp3.set_settings(effective, cutoff);
            let now_active = mp3.is_active();
            Some((was_active, now_active, mp3.latency_frames(), mp3.has_tail()))
        } else {
            None
        };
        if let Some((was_active, now_active, latency, has_tail)) = mp3_transition {
            if was_active && !now_active {
                // Finish the already delayed limiter frames (catching up to the
                // live bypass) and stop skipping startup latency.
                self.mp3_skip = 0;
                self.mp3_draining = has_tail;
            } else if !was_active && now_active {
                // Newly enabled live: discard the limiter's initial latency
                // zeros just like at track start so output stays continuous
                // and the total frame count stays unchanged.
                self.mp3_skip = latency;
                self.mp3_draining = false;
            }
        }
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
