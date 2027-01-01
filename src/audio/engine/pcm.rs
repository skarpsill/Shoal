use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{Device, FromSample, SampleFormat, SizedSample, Stream, StreamConfig, I24};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::audio::dsp::clamp_volume;
use crate::audio::dsp::dither::{quantize_f64_to_i32_mode, DitherMode, DitherRng, GainRamp};
use crate::audio::formats::Md5Status;
use crate::audio::pipeline::SourcePlayer;
use crate::audio::{AudioSettings, EqSettings};

const TIMING_WINDOW: usize = 256;
const RING_CHUNK_FRAMES: usize = 512;
const RING_POLL: Duration = Duration::from_millis(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TimingSummary {
    pub p95_ns: u64,
    pub p99_ns: u64,
    pub max_ns: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EngineStats {
    pub callbacks: u64,
    pub last_block_frames: u64,
    pub max_block_frames: u64,
    pub lock_misses: u64,
    pub data_underruns: u64,
    pub device_errors: u64,
    /// Minimum share of an active callback block that was filled, 0..=1000.
    pub min_fill_permille: u64,
    /// Maximum render time as per-mille of the block period.
    pub max_render_permille: u64,
    pub decode: TimingSummary,
    pub dsp: TimingSummary,
    pub render: TimingSummary,
}

struct TimingWindow {
    samples: [AtomicU64; TIMING_WINDOW],
    next: AtomicU64,
}

impl TimingWindow {
    fn new() -> Self {
        Self {
            samples: std::array::from_fn(|_| AtomicU64::new(0)),
            next: AtomicU64::new(0),
        }
    }

    fn record(&self, ns: u64) {
        let index = (self.next.fetch_add(1, Ordering::Relaxed) as usize) % TIMING_WINDOW;
        self.samples[index].store(ns, Ordering::Relaxed);
    }

    fn count(&self) -> u64 {
        self.next.load(Ordering::Relaxed)
    }

    fn summary(&self) -> TimingSummary {
        let next = self.count();
        let len = (next as usize).min(TIMING_WINDOW);
        if len == 0 {
            return TimingSummary::default();
        }
        let start = if next <= TIMING_WINDOW as u64 {
            0
        } else {
            (next as usize) % TIMING_WINDOW
        };
        let mut values = Vec::with_capacity(len);
        for i in 0..len {
            let index = (start + i) % TIMING_WINDOW;
            values.push(self.samples[index].load(Ordering::Relaxed));
        }
        values.sort_unstable();
        TimingSummary {
            p95_ns: percentile(&values, 95),
            p99_ns: percentile(&values, 99),
            max_ns: values.last().copied().unwrap_or(0),
        }
    }
}

fn percentile(sorted: &[u64], percent: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((percent * sorted.len() + 99) / 100).max(1);
    sorted[(rank - 1).min(sorted.len() - 1)]
}

fn elapsed_ns(started: Instant) -> u64 {
    started.elapsed().as_nanos().min(u64::MAX as u128) as u64
}

fn md5_code(status: Md5Status) -> u32 {
    match status {
        Md5Status::Verified => 1,
        Md5Status::Mismatch => 2,
        Md5Status::NotVerified => 0,
    }
}

#[derive(Clone, Copy)]
enum FrameData {
    Float([f64; 2]),
    Exact([i32; 2]),
}

#[derive(Clone, Copy)]
pub(super) struct RenderedFrame {
    generation: u64,
    track_seq: u64,
    data: FrameData,
}

// Only keep about 80 ms of already processed audio. The decoder owns
// the user-configured read-ahead budget before EQ and preamp.
fn ring_capacity(sample_rate: u32) -> usize {
    (sample_rate as usize * 80 / 1000)
        .max(RING_CHUNK_FRAMES * 4)
        .next_multiple_of(RING_CHUNK_FRAMES)
}

// ALSA hw: defaults can exceed the entire 80 ms queue. Target roughly
// 10–20 ms per period. Keep room for two callbacks even after rounding.
#[cfg(target_os = "linux")]
pub(super) fn alsa_period(rate: u32) -> u32 {
    rate.div_ceil(100).clamp(256, 4096).next_power_of_two()
}

pub(super) fn new_ring(
    sample_rate: u32,
    period: usize,
) -> (Producer<RenderedFrame>, Consumer<RenderedFrame>) {
    let minimum = (period * 2).next_multiple_of(RING_CHUNK_FRAMES);
    RingBuffer::new(ring_capacity(sample_rate).max(minimum))
}

pub(super) struct PrepareNext {
    track: crate::model::Track,
    settings: AudioSettings,
    leveling_gain_db: f64,
}

#[derive(Default)]
pub(super) struct RenderCommands {
    seek: Option<f64>,
    audio_settings: Option<AudioSettings>,
    eq: Option<EqSettings>,
    leveling_gain_db: Option<f64>,
    prepare_next: Option<PrepareNext>,
    cancel_next: bool,
    stop: bool,
}

pub(crate) struct PcmWorker {
    commands: Arc<Mutex<RenderCommands>>,
    thread: Option<JoinHandle<()>>,
}

impl PcmWorker {
    pub(super) fn request_stop(&mut self) -> Option<JoinHandle<()>> {
        let thread = self.thread.take()?;
        let mut commands = self
            .commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        commands.stop = true;
        drop(commands);
        thread.thread().unpark();
        Some(thread)
    }
}

impl Drop for PcmWorker {
    fn drop(&mut self) {
        if let Some(thread) = self.request_stop() {
            let _ = thread.join();
        }
    }
}

struct OutputStage {
    gain: GainRamp,
    gain_started: bool,
    limiter_gain: f64,
    release_coeff: f64,
    block_peak_l: f64,
    block_peak_r: f64,
    clip_event: bool,
}

impl OutputStage {
    fn new(sample_rate: u32) -> Self {
        let sample_rate = sample_rate.max(1);
        Self {
            gain: GainRamp::new(1.0, 20.0, sample_rate),
            gain_started: false,
            limiter_gain: 1.0,
            release_coeff: 1.0 - (-1.0 / (0.12 * sample_rate as f64)).exp(),
            block_peak_l: 0.0,
            block_peak_r: 0.0,
            clip_event: false,
        }
    }

    fn set_volume(&mut self, volume: f64) {
        if !self.gain_started {
            self.gain.snap(volume);
            self.gain_started = true;
        } else {
            self.gain.set_target(volume);
        }
    }

    fn snap_volume(&mut self, volume: f64) {
        self.gain.snap(volume);
        self.gain_started = true;
    }

    fn reset_block(&mut self) {
        self.block_peak_l = 0.0;
        self.block_peak_r = 0.0;
        self.clip_event = false;
    }

    fn reset_after_seek(&mut self) {
        self.limiter_gain = 1.0;
        self.reset_block();
    }

    fn can_pass_exact(&self, clip_protection: bool) -> bool {
        self.gain_started
            && self.gain.is_settled()
            && (self.gain.current() - 1.0).abs() <= 1e-12
            && (!clip_protection || self.limiter_gain >= 1.0 - 1e-12)
    }

    fn record_exact(&mut self, l: i32, r: i32) {
        let la = (l as f64 / 2_147_483_648.0).abs();
        let ra = (r as f64 / 2_147_483_648.0).abs();
        if la > self.block_peak_l {
            self.block_peak_l = la;
        }
        if ra > self.block_peak_r {
            self.block_peak_r = ra;
        }
        if la > 1.0 || ra > 1.0 {
            self.clip_event = true;
        }
    }

    fn process(&mut self, l: f64, r: f64, clip_protection: bool) -> (f64, f64) {
        let gain = self.gain.next();
        let mut yl = l * gain;
        let mut yr = r * gain;
        if !yl.is_finite() {
            yl = 0.0;
        }
        if !yr.is_finite() {
            yr = 0.0;
        }
        let peak = yl.abs().max(yr.abs());
        if yl.abs() > self.block_peak_l {
            self.block_peak_l = yl.abs();
        }
        if yr.abs() > self.block_peak_r {
            self.block_peak_r = yr.abs();
        }
        if peak > 1.0 {
            self.clip_event = true;
        }
        if clip_protection {
            if peak > 1.0 {
                let target = 1.0 / peak;
                if target < self.limiter_gain {
                    self.limiter_gain = target;
                }
            } else {
                self.limiter_gain += (1.0 - self.limiter_gain) * self.release_coeff;
            }
            if self.limiter_gain < 1.0 {
                yl *= self.limiter_gain;
                yr *= self.limiter_gain;
            }
        }
        (yl.clamp(-1.0, 1.0), yr.clamp(-1.0, 1.0))
    }

    fn block_peak(&self) -> (f64, f64, bool) {
        (self.block_peak_l, self.block_peak_r, self.clip_event)
    }
}

pub(crate) struct EngineShared {
    pub(super) position: AtomicU64,
    pub(super) md5: AtomicU32,
    pub(super) lock_misses: AtomicU64,
    pub(super) storage_wait: AtomicBool,
    pub(super) data_underruns: AtomicU64,
    pub(super) device_errors: AtomicU64,
    pub(super) track_transitions: AtomicU64,
    pub(super) min_fill_permille: AtomicU64,
    pub(super) max_render_permille: AtomicU64,
    decode_timing: TimingWindow,
    dsp_timing: TimingWindow,
    last_block_frames: AtomicU64,
    max_block_frames: AtomicU64,
    render_timing: TimingWindow,
    device_error: Mutex<Option<String>>,
    decoder_error: Mutex<Option<String>>,
    prepare_error: Mutex<Option<String>>,
    consumer: Mutex<Option<Consumer<RenderedFrame>>>,
    commands: Arc<Mutex<RenderCommands>>,
    generation: AtomicU64,
    anchor_secs: AtomicU64,
    producer_eof: AtomicBool,
    pub(super) clip_protection: AtomicBool,
    /// MP3 tracks apply final output gain inside SourcePlayer before the
    /// look-ahead limiter; the callback must not apply it a second time.
    pub(super) inline_output_gain: AtomicBool,
    pub(crate) playing: AtomicBool,
    pub(crate) finished: AtomicBool,
    pub(crate) volume_bits: AtomicU32,
    pub(crate) peak_l_bits: AtomicU32,
    pub(crate) peak_r_bits: AtomicU32,
    pub(crate) clip_flag: AtomicBool,
}

impl EngineShared {
    pub(super) fn new(
        position: f64,
        md5: u32,
        volume: f32,
        clip_protection: bool,
        commands: Arc<Mutex<RenderCommands>>,
        consumer: Consumer<RenderedFrame>,
    ) -> Self {
        Self {
            position: AtomicU64::new(position.to_bits()),
            md5: AtomicU32::new(md5),
            lock_misses: AtomicU64::new(0),
            storage_wait: AtomicBool::new(false),
            data_underruns: AtomicU64::new(0),
            device_errors: AtomicU64::new(0),
            track_transitions: AtomicU64::new(0),
            min_fill_permille: AtomicU64::new(1000),
            max_render_permille: AtomicU64::new(0),
            decode_timing: TimingWindow::new(),
            dsp_timing: TimingWindow::new(),
            last_block_frames: AtomicU64::new(0),
            max_block_frames: AtomicU64::new(0),
            render_timing: TimingWindow::new(),
            device_error: Mutex::new(None),
            decoder_error: Mutex::new(None),
            prepare_error: Mutex::new(None),
            consumer: Mutex::new(Some(consumer)),
            commands,
            generation: AtomicU64::new(0),
            anchor_secs: AtomicU64::new(position.to_bits()),
            producer_eof: AtomicBool::new(false),
            clip_protection: AtomicBool::new(clip_protection),
            inline_output_gain: AtomicBool::new(false),
            playing: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            volume_bits: AtomicU32::new(volume.to_bits()),
            peak_l_bits: AtomicU32::new(0),
            peak_r_bits: AtomicU32::new(0),
            clip_flag: AtomicBool::new(false),
        }
    }

    pub(super) fn from_player(
        player: &SourcePlayer,
        volume: f32,
        clip_protection: bool,
        commands: Arc<Mutex<RenderCommands>>,
        consumer: Consumer<RenderedFrame>,
    ) -> Self {
        Self::new(
            player.position(),
            md5_code(player.md5_status()),
            volume,
            clip_protection,
            commands,
            consumer,
        )
    }

    fn take_consumer(&self) -> Option<Consumer<RenderedFrame>> {
        self.consumer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    fn publish_md5(&self, player: &SourcePlayer) {
        self.md5
            .store(md5_code(player.md5_status()), Ordering::Relaxed);
    }

    pub(super) fn request_seek(&self, target: f64) {
        let mut commands = self
            .commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.anchor_secs.store(target.to_bits(), Ordering::Release);
        self.position.store(target.to_bits(), Ordering::Relaxed);
        self.finished.store(false, Ordering::Relaxed);
        self.producer_eof.store(false, Ordering::Relaxed);
        self.md5.store(0, Ordering::Relaxed);
        self.track_transitions.store(0, Ordering::Release);
        commands.prepare_next = None;
        commands.cancel_next = true;
        commands.seek = Some(target);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn prepare_next(
        &self,
        track: &crate::model::Track,
        settings: &AudioSettings,
        leveling_gain_db: f64,
    ) {
        let mut commands = self
            .commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        commands.prepare_next = Some(PrepareNext {
            track: track.clone(),
            settings: settings.clone(),
            leveling_gain_db,
        });
    }

    pub(super) fn cancel_prepared_next(&self) {
        let mut commands = self
            .commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        commands.prepare_next = None;
        commands.cancel_next = true;
    }

    pub(super) fn record_prepare_error(&self, message: String) {
        let mut slot = self
            .prepare_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if slot.is_none() {
            *slot = Some(message);
        }
    }

    pub(super) fn take_prepare_error(&self) -> Option<String> {
        self.prepare_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    pub(super) fn take_track_transitions(&self) -> u64 {
        self.track_transitions.swap(0, Ordering::AcqRel)
    }

    pub(super) fn update_audio_settings(&self, settings: &AudioSettings) {
        self.clip_protection
            .store(settings.volume.clip_protection, Ordering::Relaxed);
        self.volume_bits
            .store(settings.volume_linear().to_bits(), Ordering::Relaxed);
        let mut commands = self
            .commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        commands.audio_settings = Some(settings.clone());
    }

    pub(super) fn update_eq(&self, eq: EqSettings) {
        let mut commands = self
            .commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        commands.eq = Some(eq);
    }

    pub(super) fn update_leveling_gain_db(&self, gain_db: f64) {
        let mut commands = self
            .commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        commands.leveling_gain_db = Some(gain_db);
    }

    pub(super) fn set_volume_linear(&self, volume: f32) {
        self.volume_bits.store(volume.to_bits(), Ordering::Relaxed);
    }

    pub(super) fn set_inline_output_gain(&self, inline: bool) {
        self.inline_output_gain.store(inline, Ordering::Relaxed);
    }

    pub(super) fn stats(&self) -> EngineStats {
        let callbacks = self.render_timing.count();
        EngineStats {
            callbacks,
            last_block_frames: self.last_block_frames.load(Ordering::Relaxed),
            max_block_frames: self.max_block_frames.load(Ordering::Relaxed),
            lock_misses: self.lock_misses.load(Ordering::Relaxed),
            data_underruns: self.data_underruns.load(Ordering::Relaxed),
            device_errors: self.device_errors.load(Ordering::Relaxed),
            min_fill_permille: if callbacks == 0 {
                0
            } else {
                self.min_fill_permille.load(Ordering::Relaxed).min(1000)
            },
            max_render_permille: self.max_render_permille.load(Ordering::Relaxed),
            decode: self.decode_timing.summary(),
            dsp: self.dsp_timing.summary(),
            render: self.render_timing.summary(),
        }
    }

    pub(super) fn record_device_error(&self, message: String) {
        self.device_errors.fetch_add(1, Ordering::Relaxed);
        let mut slot = self
            .device_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if slot.is_none() {
            *slot = Some(message);
        }
    }

    pub(super) fn device_error(&self) -> Option<String> {
        self.device_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(super) fn record_decoder_error(&self, message: String) {
        let mut slot = self
            .decoder_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if slot.is_none() {
            *slot = Some(message);
        }
    }

    pub(super) fn decoder_error(&self) -> Option<String> {
        self.decoder_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

pub(super) fn spawn_worker(
    mut player: SourcePlayer,
    mut producer: Producer<RenderedFrame>,
    shared: Arc<EngineShared>,
    commands: Arc<Mutex<RenderCommands>>,
    sample_rate: u32,
    exact_output_bits: Option<u8>,
) -> Result<PcmWorker, String> {
    let worker_commands = commands.clone();
    let panic_shared = shared.clone();
    let worker = thread::Builder::new()
        .name("Shoal PCM render".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut float_buf = vec![0.0f64; RING_CHUNK_FRAMES * 2];
                let mut exact_buf = vec![0i32; RING_CHUNK_FRAMES * 2];
                let mut worker_track_seq = 0u64;
                loop {
                    let (pending, generation) = {
                        let mut guard = worker_commands
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        let pending = std::mem::take(&mut *guard);
                        (pending, shared.generation.load(Ordering::Acquire))
                    };
                    if pending.stop {
                        break;
                    }
                    if let Some(settings) = &pending.audio_settings {
                        player.set_audio_settings(settings, sample_rate);
                    }
                    if let Some(eq) = pending.eq {
                        player.set_eq(eq, sample_rate);
                    }
                    if let Some(gain) = pending.leveling_gain_db {
                        player.set_leveling_gain_db(gain);
                    }
                    let seeked = if let Some(target) = pending.seek {
                        player.seek(target);
                        shared.publish_md5(&player);
                        shared.producer_eof.store(false, Ordering::Relaxed);
                        worker_track_seq = 0;
                        true
                    } else {
                        false
                    };
                    if pending.cancel_next {
                        player.clear_next_sources();
                    }
                    if !seeked {
                        if let Some(prepare) = pending.prepare_next {
                            if shared.finished.load(Ordering::Relaxed) {
                                shared.record_prepare_error(
                                    "gapless: current track already finished".into(),
                                );
                            } else if player.has_pending_next() {
                                shared.record_prepare_error(
                                    "gapless: next source already queued".into(),
                                );
                            } else {
                                match super::open_raw_source(&prepare.track, &prepare.settings) {
                                    Ok(raw) => {
                                        if let Err(err) = player.queue_next_source(
                                            raw,
                                            prepare.leveling_gain_db,
                                            exact_output_bits.is_some(),
                                        ) {
                                            shared.record_prepare_error(err);
                                        } else {
                                            // The producer may have reached A's EOF
                                            // while A's frames are still in the ring.
                                            // Re-open the output state for the queued B.
                                            shared.producer_eof.store(false, Ordering::Relaxed);
                                        }
                                    }
                                    Err(err) => shared.record_prepare_error(err),
                                }
                            }
                        }
                    }
                    let volume =
                        clamp_volume(f32::from_bits(shared.volume_bits.load(Ordering::Relaxed)));
                    player.set_volume(volume as f64);
                    if shared.producer_eof.load(Ordering::Relaxed) {
                        thread::park_timeout(RING_POLL);
                        continue;
                    }
                    if producer.slots() < RING_CHUNK_FRAMES {
                        let started = Instant::now();
                        let advanced = player.read_ahead_block();
                        if let Some(err) = player.decode_error() {
                            shared.record_decoder_error(err);
                            break;
                        }
                        if advanced {
                            shared.decode_timing.record(elapsed_ns(started));
                        } else {
                            thread::park_timeout(RING_POLL);
                        }
                        continue;
                    }
                    let exact = exact_output_bits.is_some_and(|bits| {
                        player
                            .exact_bypass_possible()
                            .is_some_and(|source_bits| source_bits <= bits)
                    });
                    let started = Instant::now();
                    let (written, fin) = if exact {
                        match player.fill_exact_i32_into(
                            &mut exact_buf[..RING_CHUNK_FRAMES * 2],
                            RING_CHUNK_FRAMES,
                        ) {
                            Some(result) => result,
                            None => continue,
                        }
                    } else {
                        player.fill_stereo(&mut float_buf[..RING_CHUNK_FRAMES * 2], volume as f32)
                    };
                    let fill_ns = elapsed_ns(started);
                    // Prefetch stalls alone do not imply a playback stall.
                    shared.storage_wait.store(
                        written == 0 && !fin && player.waiting_for_storage(),
                        Ordering::Relaxed,
                    );
                    let decode_ns = player.last_decode_ns().min(fill_ns);
                    shared.decode_timing.record(decode_ns);
                    shared.dsp_timing.record(fill_ns.saturating_sub(decode_ns));
                    shared.publish_md5(&player);
                    let decode_error = player.decode_error();
                    let boundaries = player.take_output_boundaries();
                    let mut boundary_index = 0usize;
                    let mut push_frame = |seq: u64, i: usize| {
                        let frame = RenderedFrame {
                            generation,
                            track_seq: seq,
                            data: if exact {
                                FrameData::Exact([exact_buf[i * 2], exact_buf[i * 2 + 1]])
                            } else {
                                FrameData::Float([float_buf[i * 2], float_buf[i * 2 + 1]])
                            },
                        };
                        let _ = producer.push(frame);
                    };
                    for i in 0..written {
                        while boundary_index < boundaries.len() && i >= boundaries[boundary_index] {
                            worker_track_seq = worker_track_seq.saturating_add(1);
                            boundary_index += 1;
                        }
                        push_frame(worker_track_seq, i);
                    }
                    if let Some(err) = decode_error {
                        shared.record_decoder_error(err);
                        break;
                    }
                    if fin {
                        shared.producer_eof.store(true, Ordering::Relaxed);
                        thread::park_timeout(RING_POLL);
                    } else if written == 0 {
                        thread::park_timeout(RING_POLL);
                    }
                }
            }));
            if result.is_err() {
                panic_shared.record_decoder_error("PCM decoder worker stopped unexpectedly".into());
            }
        })
        .map_err(|e| format!("PCM worker: {e}"))?;
    Ok(PcmWorker {
        commands,
        thread: Some(worker),
    })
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

pub(super) fn exact_output_bits(format: SampleFormat) -> Option<u8> {
    integer_bits_for(format).map(|bits| bits.min(32) as u8)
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
        _ => Err(crate::i18n::t("error.audio_stream_unsupported").to_string()),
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
        return Err(crate::i18n::t("error.invalid_channel_count").to_string());
    }
    let error_shared = shared.clone();
    let mut render = renderer::<T>(
        shared,
        channels,
        integer_bits,
        dither,
        config.sample_rate.max(1),
    );
    let stream = device
        .build_output_stream::<T, _, _>(
            config.clone(),
            move |data, _| render(data),
            move |err| {
                error_shared.record_device_error(format!("audio stream error: {err}"));
            },
            None,
        )
        .map_err(|e| tr!("error.open_stream_failed", error = e))?;

    stream
        .play()
        .map_err(|e| tr!("error.start_stream_failed", error = e))?;
    Ok(stream)
}

fn write_float_frame<T>(
    out: &mut [T],
    l: f64,
    r: f64,
    channels: usize,
    quantize_bits: Option<u32>,
    dither: bool,
    dither_rng: &mut DitherRng,
    zero: T,
) where
    T: SizedSample + FromSample<f64> + FromSample<i32>,
{
    let (lq, rq) = match quantize_bits {
        Some(qbits) => {
            let mode = if dither && qbits < 32 {
                DitherMode::Tpdf
            } else {
                DitherMode::None
            };
            (
                Some(quantize_f64_to_i32_mode(l, qbits as u8, mode, dither_rng)),
                Some(quantize_f64_to_i32_mode(r, qbits as u8, mode, dither_rng)),
            )
        }
        None => (None, None),
    };
    match channels {
        1 => {
            out[0] = if let (Some(li), Some(ri)) = (lq, rq) {
                T::from_sample(((li as i64 + ri as i64) / 2) as i32)
            } else {
                T::from_sample((l + r) * 0.5)
            };
        }
        2 => {
            if let (Some(li), Some(ri)) = (lq, rq) {
                out[0] = T::from_sample(li);
                out[1] = T::from_sample(ri);
            } else {
                out[0] = T::from_sample(l);
                out[1] = T::from_sample(r);
            }
        }
        _ => {
            if let (Some(li), Some(ri)) = (lq, rq) {
                out[0] = T::from_sample(li);
                out[1] = T::from_sample(ri);
            } else {
                out[0] = T::from_sample(l);
                out[1] = T::from_sample(r);
            }
            for sample in &mut out[2..] {
                *sample = zero;
            }
        }
    }
}

fn write_exact_frame<T>(out: &mut [T], l: i32, r: i32, channels: usize, zero: T)
where
    T: SizedSample + FromSample<f64> + FromSample<i32>,
{
    match channels {
        1 => out[0] = T::from_sample(((l as i64 + r as i64) / 2) as i32),
        2 => {
            out[0] = T::from_sample(l);
            out[1] = T::from_sample(r);
        }
        _ => {
            out[0] = T::from_sample(l);
            out[1] = T::from_sample(r);
            for sample in &mut out[2..] {
                *sample = zero;
            }
        }
    }
}

pub(super) fn renderer<T: SizedSample + FromSample<f64> + FromSample<i32>>(
    shared: Arc<EngineShared>,
    channels: usize,
    integer_bits: Option<u32>,
    dither: bool,
    sample_rate: u32,
) -> impl FnMut(&mut [T]) {
    let quantize_bits = integer_bits.map(|bits| bits.min(32));
    let mut consumer = shared
        .take_consumer()
        .expect("PCM renderer consumer already taken");
    let mut stage = OutputStage::new(sample_rate);
    let mut dither_rng = DitherRng::from_entropy();
    let mut generation = shared.generation.load(Ordering::Acquire);
    let mut anchor_secs = f64::from_bits(shared.anchor_secs.load(Ordering::Acquire));
    let mut played_frames = 0u64;
    let mut current_track_seq: Option<u64> = None;
    let mut started = false;

    move |data: &mut [T]| {
        let callback_started = Instant::now();
        let frames_total = data.len() / channels;
        if frames_total == 0 {
            return;
        }
        let playing = shared.playing.load(Ordering::Relaxed);
        let finished = shared.finished.load(Ordering::Relaxed);
        let active = playing && !finished;

        let current_generation = shared.generation.load(Ordering::Acquire);
        if current_generation != generation {
            generation = current_generation;
            anchor_secs = f64::from_bits(shared.anchor_secs.load(Ordering::Acquire));
            played_frames = 0;
            current_track_seq = None;
            started = false;
            stage.reset_after_seek();
        }
        super::discard_stale(&mut consumer, generation, |frame| frame.generation);

        stage.reset_block();
        let mut written = 0usize;
        let zero = T::from_sample(0i32);
        if active {
            let volume = if shared.inline_output_gain.load(Ordering::Relaxed) {
                1.0
            } else {
                clamp_volume(f32::from_bits(shared.volume_bits.load(Ordering::Relaxed)))
            };
            stage.set_volume(volume as f64);
            let clip_protection = shared.clip_protection.load(Ordering::Relaxed);
            let mut frames = data.chunks_mut(channels).take(frames_total);
            for _ in 0..frames_total {
                let Some(out) = frames.next() else {
                    break;
                };
                let rendered = match consumer.peek() {
                    Ok(frame) if frame.generation == generation => consumer.pop().ok(),
                    _ => None,
                };
                let Some(rendered) = rendered else {
                    for sample in out.iter_mut() {
                        *sample = zero;
                    }
                    continue;
                };
                written += 1;
                if current_track_seq.is_some_and(|seq| seq != rendered.track_seq) {
                    shared.track_transitions.fetch_add(1, Ordering::Relaxed);
                    played_frames = 0;
                    anchor_secs = 0.0;
                }
                current_track_seq = Some(rendered.track_seq);
                played_frames += 1;
                match rendered.data {
                    FrameData::Exact([l, r]) => {
                        if integer_bits.is_some() && stage.can_pass_exact(clip_protection) {
                            stage.record_exact(l, r);
                            write_exact_frame(out, l, r, channels, zero);
                        } else {
                            let l = l as f64 / 2_147_483_648.0;
                            let r = r as f64 / 2_147_483_648.0;
                            let (l, r) = stage.process(l, r, clip_protection);
                            write_float_frame(
                                out,
                                l,
                                r,
                                channels,
                                quantize_bits,
                                dither,
                                &mut dither_rng,
                                zero,
                            );
                        }
                    }
                    FrameData::Float([l, r]) => {
                        let (l, r) = stage.process(l, r, clip_protection);
                        write_float_frame(
                            out,
                            l,
                            r,
                            channels,
                            quantize_bits,
                            dither,
                            &mut dither_rng,
                            zero,
                        );
                    }
                }
            }
        } else {
            let volume = if shared.inline_output_gain.load(Ordering::Relaxed) {
                1.0
            } else {
                clamp_volume(f32::from_bits(shared.volume_bits.load(Ordering::Relaxed)))
            };
            stage.snap_volume(volume as f64);
            for sample in data.iter_mut() {
                *sample = zero;
            }
        }

        let (peak_l, peak_r, clip) = stage.block_peak();
        if active {
            shared
                .peak_l_bits
                .store((peak_l as f32).to_bits(), Ordering::Relaxed);
            shared
                .peak_r_bits
                .store((peak_r as f32).to_bits(), Ordering::Relaxed);
            if clip {
                shared.clip_flag.store(true, Ordering::Relaxed);
            }
        } else {
            shared.peak_l_bits.store(0, Ordering::Relaxed);
            shared.peak_r_bits.store(0, Ordering::Relaxed);
        }

        if active {
            if written > 0 {
                started = true;
            }
            let generation_unchanged = shared.generation.load(Ordering::Acquire) == generation;
            if generation_unchanged {
                let eof_now = shared.producer_eof.load(Ordering::Acquire)
                    && !matches!(consumer.peek(), Ok(frame) if frame.generation == generation);
                if eof_now {
                    shared.finished.store(true, Ordering::Relaxed);
                    shared.playing.store(false, Ordering::Relaxed);
                } else if started && written < frames_total {
                    shared.data_underruns.fetch_add(1, Ordering::Relaxed);
                }
                let pos = anchor_secs + played_frames as f64 / sample_rate.max(1) as f64;
                shared.position.store(pos.to_bits(), Ordering::Relaxed);
                if started {
                    let fill_permille = written as u64 * 1000 / frames_total as u64;
                    shared
                        .min_fill_permille
                        .fetch_min(fill_permille, Ordering::Relaxed);
                }
            }
            let render_ns = elapsed_ns(callback_started);
            shared
                .last_block_frames
                .store(frames_total as u64, Ordering::Relaxed);
            shared
                .max_block_frames
                .fetch_max(frames_total as u64, Ordering::Relaxed);
            shared.render_timing.record(render_ns);
            let period_ns = (frames_total as u128 * 1_000_000_000u128) / sample_rate.max(1) as u128;
            if period_ns > 0 {
                let ratio = (render_ns as u128 * 1000 / period_ns).min(u64::MAX as u128) as u64;
                shared
                    .max_render_permille
                    .fetch_max(ratio, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{formats::RawSource, AudioSettings, EqSettings};
    use cpal::{FromSample, SizedSample};
    use std::time::Duration;

    struct ConstantSource {
        l: f64,
        r: f64,
        pos: usize,
        total: usize,
    }
    impl ConstantSource {
        fn new(l: f64, r: f64) -> Self {
            Self {
                l,
                r,
                pos: 0,
                total: 48000 * 5,
            }
        }
    }
    impl RawSource for ConstantSource {
        fn sample_rate(&self) -> u32 {
            48000
        }
        fn duration(&self) -> f64 {
            self.total as f64 / 48000.
        }
        fn read(&mut self, out: &mut Vec<f64>, wanted: usize) {
            let end = (self.pos + wanted).min(self.total);
            for _ in self.pos..end {
                out.extend([self.l, self.r]);
            }
            self.pos = end;
        }
        fn seek(&mut self, secs: f64) {
            self.pos = ((secs * 48000.) as usize).min(self.total);
        }
    }

    struct PositionSource {
        pos: usize,
        total: usize,
    }
    impl RawSource for PositionSource {
        fn sample_rate(&self) -> u32 {
            48000
        }
        fn duration(&self) -> f64 {
            self.total as f64 / 48000.
        }
        fn read(&mut self, out: &mut Vec<f64>, wanted: usize) {
            let end = (self.pos + wanted).min(self.total);
            for i in self.pos..end {
                let v = i as f64 / self.total as f64 * 0.5;
                out.extend([v, -v]);
            }
            self.pos = end;
        }
        fn seek(&mut self, secs: f64) {
            self.pos = ((secs * 48000.) as usize).min(self.total);
        }
    }

    struct ExactConstant {
        pos: usize,
        total: usize,
    }
    impl ExactConstant {
        const L: i32 = 0x1234_5678;
        const R: i32 = -0x0ABC_DEF0;
    }
    impl RawSource for ExactConstant {
        fn sample_rate(&self) -> u32 {
            48000
        }
        fn duration(&self) -> f64 {
            self.total as f64 / 48000.
        }
        fn read(&mut self, out: &mut Vec<f64>, wanted: usize) {
            let end = (self.pos + wanted).min(self.total);
            for _ in self.pos..end {
                out.extend([
                    Self::L as f64 / 2_147_483_648.0,
                    Self::R as f64 / 2_147_483_648.0,
                ]);
            }
            self.pos = end;
        }
        fn read_exact_i32(&mut self, out: &mut Vec<i32>, wanted: usize) -> bool {
            let end = (self.pos + wanted).min(self.total);
            for _ in self.pos..end {
                out.extend([Self::L, Self::R]);
            }
            self.pos = end;
            true
        }
        fn exact_bits(&self) -> Option<u8> {
            Some(32)
        }
        fn seek(&mut self, secs: f64) {
            self.pos = ((secs * 48000.) as usize).min(self.total);
        }
    }

    struct TestRig<T> {
        shared: Arc<EngineShared>,
        worker: PcmWorker,
        render: Box<dyn FnMut(&mut [T])>,
    }

    fn make_rig<T>(
        mut player: SourcePlayer,
        rate: u32,
        integer_bits: Option<u32>,
        exact_bits: Option<u8>,
        dither: bool,
    ) -> TestRig<T>
    where
        T: SizedSample + FromSample<f64> + FromSample<i32> + 'static,
    {
        player.defer_output_gain();
        let commands = Arc::new(Mutex::new(RenderCommands::default()));
        let (producer, consumer) = RingBuffer::new(ring_capacity(rate));
        let position = player.position();
        let md5 = md5_code(player.md5_status());
        let shared = Arc::new(EngineShared::new(
            position,
            md5,
            1.0,
            true,
            commands.clone(),
            consumer,
        ));
        let worker =
            spawn_worker(player, producer, shared.clone(), commands, rate, exact_bits).unwrap();
        let render = Box::new(renderer::<T>(shared.clone(), 2, integer_bits, dither, rate));
        TestRig {
            shared,
            worker,
            render,
        }
    }

    fn empty_shared() -> Arc<EngineShared> {
        let commands = Arc::new(Mutex::new(RenderCommands::default()));
        let (_producer, consumer) = RingBuffer::new(16);
        Arc::new(EngineShared::new(0.0, 0, 1.0, true, commands, consumer))
    }

    fn wait_for_output<T, F>(rig: &mut TestRig<T>, buf: &mut [T], mut ready: F)
    where
        F: FnMut(&[T]) -> bool,
    {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            (rig.render)(buf);
            if ready(buf) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("worker did not produce expected audio");
    }

    #[test]
    fn callback_uses_prefetched_float_ring_without_lock() {
        let mut rig = make_rig::<f32>(
            SourcePlayer::new(
                Box::new(ConstantSource::new(0.25, 0.5)),
                48000,
                EqSettings::default(),
                0.,
            ),
            48000,
            None,
            None,
            false,
        );
        rig.shared.playing.store(true, Ordering::Relaxed);
        let mut buf = [0.0f32; 2];
        wait_for_output(&mut rig, &mut buf, |b| b[0] != 0.0);
        assert!((buf[0] - 0.25).abs() < 1e-6);
        assert!((buf[1] - 0.5).abs() < 1e-6);
        assert_eq!(rig.shared.lock_misses.load(Ordering::Relaxed), 0);
        assert_eq!(rig.shared.stats().data_underruns, 0);
    }

    #[test]
    fn volume_changes_apply_while_ring_is_prefilled() {
        let mut rig = make_rig::<f32>(
            SourcePlayer::new(
                Box::new(ConstantSource::new(0.25, -0.25)),
                48000,
                EqSettings::default(),
                0.,
            ),
            48000,
            None,
            None,
            false,
        );
        rig.shared.playing.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(50));
        let mut warm = vec![0.0f32; 256 * 2];
        (rig.render)(&mut warm);
        assert!((warm[warm.len() - 2] - 0.25).abs() < 1e-6);

        rig.shared
            .volume_bits
            .store(0.5f32.to_bits(), Ordering::Relaxed);
        let mut changed = vec![0.0f32; 480 * 2];
        (rig.render)(&mut changed);
        assert!(changed[0] < 0.25, "volume must ramp immediately");
        assert!(changed[0] > 0.12);
        let mut settled = vec![0.0f32; 960 * 2];
        (rig.render)(&mut settled);
        assert!((settled[settled.len() - 2] - 0.125).abs() < 1e-4);

        rig.shared
            .volume_bits
            .store(0.0f32.to_bits(), Ordering::Relaxed);
        let mut muted = vec![0.0f32; 960 * 2];
        (rig.render)(&mut muted);
        assert!(muted[muted.len() - 2].abs() < 1e-5);

        rig.shared
            .volume_bits
            .store(1.0f32.to_bits(), Ordering::Relaxed);
        let mut unmuted = vec![0.0f32; 960 * 2];
        (rig.render)(&mut unmuted);
        assert!((unmuted[unmuted.len() - 2] - 0.25).abs() < 1e-4);
    }

    #[test]
    fn exact_ring_preserves_i32_samples() {
        let mut rig = make_rig::<i32>(
            SourcePlayer::new(
                Box::new(ExactConstant {
                    pos: 0,
                    total: 48000,
                }),
                48000,
                EqSettings::default(),
                0.,
            ),
            48000,
            Some(32),
            Some(32),
            true,
        );
        rig.shared.playing.store(true, Ordering::Relaxed);
        let mut buf = [0i32; 2];
        wait_for_output(&mut rig, &mut buf, |b| b[0] != 0);
        assert_eq!(buf, [ExactConstant::L, ExactConstant::R]);
    }

    #[test]
    fn seek_discards_old_ring_generation() {
        let mut rig = make_rig::<f32>(
            SourcePlayer::new(
                Box::new(PositionSource {
                    pos: 0,
                    total: 96000,
                }),
                48000,
                EqSettings::default(),
                0.,
            ),
            48000,
            None,
            None,
            false,
        );
        rig.shared.playing.store(true, Ordering::Relaxed);
        let mut buf = [0.0f32; 2];
        wait_for_output(&mut rig, &mut buf, |b| b[0] > 0.0);
        assert!(buf[0] < 0.1);
        rig.shared.request_seek(1.0);
        wait_for_output(&mut rig, &mut buf, |b| b[0] > 0.2);
        assert!((buf[0] - 0.25).abs() < 0.02);
        let pos = f64::from_bits(rig.shared.position.load(Ordering::Relaxed));
        assert!(pos >= 1.0);
    }

    #[test]
    fn settings_update_applies_with_full_ring() {
        for mb in [50, 100, 500] {
            let mut settings = AudioSettings::default();
            settings.readahead_mb = mb;
            let player = SourcePlayer::with_audio(
                Box::new(ConstantSource::new(0.25, 0.5)),
                48000,
                &settings,
                0.,
            );
            let mut rig = make_rig::<f32>(player, 48000, None, None, false);
            std::thread::sleep(Duration::from_millis(50));
            settings.volume.level_db = 0.0;
            settings.volume.startup_db = 0.0;
            settings.volume.muted = false;
            settings.preamp_db = 6.0;
            settings.auto_headroom = false;
            rig.shared.update_audio_settings(&settings);
            rig.shared.playing.store(true, Ordering::Relaxed);
            let preamp = 10f64.powf(6.0 / 20.0);
            let expected_l = (0.25 * preamp) as f32;
            let expected_r = (0.5 * preamp) as f32;
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut buf = vec![0.0f32; 128 * 2];
            let mut old_frames = 0;
            loop {
                (rig.render)(&mut buf);
                if buf
                    .chunks_exact(2)
                    .any(|p| (p[0] - expected_l).abs() < 1e-3 && (p[1] - expected_r).abs() < 1e-3)
                {
                    break;
                }
                old_frames += buf.chunks_exact(2).filter(|f| f[0] != 0.0).count();
                assert!(old_frames <= 4800, "preamp delayed by {old_frames} frames");
                assert!(Instant::now() < deadline, "EQ preamp update never applied");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
    #[test]
    fn callback_applies_clip_protection_and_peak_meter() {
        let mut settings = AudioSettings::default();
        settings.volume.level_db = 0.0;
        settings.volume.startup_db = 0.0;
        settings.volume.muted = false;
        settings.preamp_db = 6.0;
        settings.auto_headroom = false;
        let player = SourcePlayer::with_audio(
            Box::new(ConstantSource::new(0.6, 0.6)),
            48000,
            &settings,
            0.,
        );
        let mut rig = make_rig::<f32>(player, 48000, None, None, false);
        rig.shared.playing.store(true, Ordering::Relaxed);
        let mut buf = [0.0f32; 2];
        wait_for_output(&mut rig, &mut buf, |b| (b[0] - 1.0).abs() < 0.01);
        assert!(buf[0] <= 1.0 && buf[0] >= 0.99);
        assert!(rig.shared.clip_flag.load(Ordering::Relaxed));
        let peak = f32::from_bits(rig.shared.peak_l_bits.load(Ordering::Relaxed));
        assert!(peak > 1.15, "peak meter must show pre-limiter peak: {peak}");
    }

    #[test]
    fn worker_reports_decoder_error_separately_from_device() {
        struct Failing {
            failed: bool,
        }
        impl RawSource for Failing {
            fn sample_rate(&self) -> u32 {
                48000
            }
            fn duration(&self) -> f64 {
                1.
            }
            fn read(&mut self, out: &mut Vec<f64>, _: usize) {
                out.extend([0.25, -0.25]);
                self.failed = true;
            }
            fn decode_error(&self) -> Option<String> {
                self.failed.then(|| "decode failed".to_string())
            }
            fn seek(&mut self, _: f64) {}
        }
        let rig = make_rig::<f32>(
            SourcePlayer::new(
                Box::new(Failing { failed: false }),
                48000,
                EqSettings::default(),
                0.,
            ),
            48000,
            None,
            None,
            false,
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while rig.shared.decoder_error().is_none() {
            assert!(Instant::now() < deadline, "decoder error was not reported");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(rig.shared.decoder_error().as_deref(), Some("decode failed"));
        assert_eq!(rig.shared.device_error(), None);
        assert_eq!(rig.shared.stats().device_errors, 0);
    }

    #[test]
    fn pcm_workers_stop_and_drop_sources_on_repeated_close() {
        struct Tracked {
            alive: Arc<std::sync::atomic::AtomicUsize>,
        }
        impl Drop for Tracked {
            fn drop(&mut self) {
                self.alive.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
            }
        }
        impl RawSource for Tracked {
            fn sample_rate(&self) -> u32 {
                48000
            }
            fn duration(&self) -> f64 {
                1.
            }
            fn read(&mut self, _: &mut Vec<f64>, _: usize) {}
            fn seek(&mut self, _: f64) {}
        }
        for _ in 0..8 {
            let alive = Arc::new(std::sync::atomic::AtomicUsize::new(1));
            let player = SourcePlayer::new(
                Box::new(Tracked {
                    alive: alive.clone(),
                }),
                48000,
                EqSettings::default(),
                0.,
            );
            let commands = Arc::new(Mutex::new(RenderCommands::default()));
            let (producer, consumer) = new_ring(48000, 0);
            let shared = Arc::new(EngineShared::new(
                0.,
                0,
                1.0,
                true,
                commands.clone(),
                consumer,
            ));
            let worker = spawn_worker(player, producer, shared, commands, 48000, None).unwrap();
            assert_eq!(alive.load(std::sync::atomic::Ordering::Acquire), 1);
            drop(worker);
            assert_eq!(
                alive.load(std::sync::atomic::Ordering::Acquire),
                0,
                "PCM worker must be joined and its source dropped"
            );
        }
    }

    fn synth_track(rate: u32, duration: f64) -> crate::model::Track {
        crate::model::Track {
            id: 9001,
            title: "next".into(),
            artist: "test".into(),
            album: "test".into(),
            genre: "test".into(),
            year: 0,
            track_no: 0,
            duration,
            sample_rate: rate,
            bit_depth: 24,
            channels: 2,
            format: "SYNTH".into(),
            lossless: None,
            bitrate_kbps: 0,
            path: None,
            start_secs: 0.0,
            playlist_path: None,
            art: None,
            is_demo: true,
            favorite: false,
            color_seed: 7,
            loudness_lufs: None,
            peak_level: None,
            file_size: 0,
            file_mtime_secs: 0,
            file_mtime_nanos: 0,
            file_identity: None,
            ..Default::default()
        }
    }

    #[test]
    fn worker_prepares_next_after_short_track_eof_without_gap() {
        let player = SourcePlayer::new(
            Box::new(ConstantSource {
                l: 0.25,
                r: -0.25,
                pos: 0,
                total: 3000,
            }),
            48000,
            EqSettings::default(),
            0.,
        );
        let mut rig = make_rig::<f32>(player, 48000, None, None, false);
        rig.shared.playing.store(true, Ordering::Relaxed);
        let track = synth_track(48000, 0.2);
        rig.shared
            .prepare_next(&track, &AudioSettings::default(), 0.0);
        let mut buf = vec![0.0f32; 512 * 2];
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut transitions = 0;
        while transitions == 0 {
            (rig.render)(&mut buf);
            transitions += rig.shared.take_track_transitions();
            assert!(
                Instant::now() < deadline,
                "short track did not splice queued next source"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(rig.shared.take_prepare_error(), None);
        let pos = f64::from_bits(rig.shared.position.load(Ordering::Relaxed));
        assert!(pos < 0.15, "position did not reset into track B: {pos}");
    }

    #[test]
    fn worker_rejects_rate_change_without_breaking_current_track() {
        let player = SourcePlayer::new(
            Box::new(ConstantSource::new(0.25, -0.25)),
            48000,
            EqSettings::default(),
            0.,
        );
        let mut rig = make_rig::<f32>(player, 48000, None, None, false);
        rig.shared.playing.store(true, Ordering::Relaxed);
        let mut track = synth_track(96000, 0.2);
        track.title = "high rate".into();
        rig.shared
            .prepare_next(&track, &AudioSettings::default(), 0.0);
        let deadline = Instant::now() + Duration::from_secs(2);
        let error = loop {
            if let Some(err) = rig.shared.take_prepare_error() {
                break err;
            }
            assert!(Instant::now() < deadline, "rate mismatch was not reported");
            std::thread::sleep(Duration::from_millis(1));
        };
        assert!(
            error.starts_with("gapless:"),
            "incompatibility is internal: {error}"
        );
        assert_eq!(rig.shared.take_track_transitions(), 0);
        let mut buf = vec![0.0f32; 128 * 2];
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            (rig.render)(&mut buf);
            if buf.iter().any(|s| (*s - 0.25).abs() < 1e-6) {
                break;
            }
            assert!(Instant::now() < deadline, "current track stopped");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(buf.chunks_exact(2).all(|f| (f[0] - 0.25).abs() < 1e-6));
    }

    #[test]
    fn worker_prepare_error_keeps_current_track_playing() {
        let player = SourcePlayer::new(
            Box::new(ConstantSource::new(0.25, -0.25)),
            48000,
            EqSettings::default(),
            0.,
        );
        let mut rig = make_rig::<f32>(player, 48000, None, None, false);
        rig.shared.playing.store(true, Ordering::Relaxed);
        let mut bad = synth_track(48000, 0.2);
        bad.is_demo = false;
        bad.path = Some(std::path::PathBuf::from(
            "/definitely/missing/shoal_next.wav",
        ));
        rig.shared
            .prepare_next(&bad, &AudioSettings::default(), 0.0);
        let deadline = Instant::now() + Duration::from_secs(2);
        let error = loop {
            if let Some(err) = rig.shared.take_prepare_error() {
                break err;
            }
            assert!(Instant::now() < deadline, "prepare error was not reported");
            std::thread::sleep(Duration::from_millis(1));
        };
        assert!(
            !error.starts_with("gapless:"),
            "real error must be visible: {error}"
        );
        assert_eq!(rig.shared.take_track_transitions(), 0);
        let mut buf = vec![0.0f32; 256 * 2];
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            (rig.render)(&mut buf);
            if buf.iter().any(|s| (*s - 0.25).abs() < 1e-6) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "current track stopped after B prepare error"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            buf.chunks_exact(2).all(|f| (f[0] - 0.25).abs() < 1e-6),
            "A must keep playing after B open failure"
        );
    }

    #[test]
    fn callback_marks_gapless_transition_and_resets_position() {
        let mut player = SourcePlayer::new(
            // Keep A longer than the position assertion but short enough for slow timers.
            Box::new(ConstantSource {
                total: 12_000,
                ..ConstantSource::new(0.25, -0.25)
            }),
            48000,
            EqSettings::default(),
            0.,
        );
        player
            .queue_next_source(Box::new(ConstantSource::new(0.5, -0.5)), 0.0, false)
            .unwrap();
        let mut rig = make_rig::<f32>(player, 48000, None, None, false);
        rig.shared.playing.store(true, Ordering::Relaxed);
        let mut buf = vec![0.0f32; 256 * 2];
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            (rig.render)(&mut buf);
            if buf.iter().any(|s| (*s - 0.5).abs() < 1e-6) {
                break;
            }
            assert!(Instant::now() < deadline, "gapless transition not rendered");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(rig.shared.take_track_transitions(), 1);
        assert_eq!(rig.shared.take_track_transitions(), 0);
        let pos = f64::from_bits(rig.shared.position.load(Ordering::Relaxed));
        assert!(pos < 0.2, "position should restart in track B: {pos}");
    }

    #[test]
    fn timing_window_reports_percentiles() {
        let window = TimingWindow::new();
        for i in 1..=100u64 {
            window.record(i * 1_000);
        }
        let summary = window.summary();
        assert_eq!(
            summary,
            TimingSummary {
                p95_ns: 95_000,
                p99_ns: 99_000,
                max_ns: 100_000,
            }
        );
    }

    #[test]
    fn device_errors_are_latched() {
        let shared = empty_shared();
        assert_eq!(shared.device_error(), None);
        shared.record_device_error("first".into());
        shared.record_device_error("second".into());
        assert_eq!(shared.stats().device_errors, 2);
        assert_eq!(shared.device_error().as_deref(), Some("first"));
    }
    #[test]
    #[ignore = "stress run: DSD->PCM playback alongside library search/import work"]
    fn dsd_pcm_playback_has_no_dropouts_during_library_work() {
        use crate::audio::formats::RawSource;
        use crate::audio::prefetch::Prefetch;
        use crate::model::{Library, Playlist, Track};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        struct FakeDsdPcm {
            rate: u32,
            total: u64,
            pos: u64,
        }
        impl RawSource for FakeDsdPcm {
            fn sample_rate(&self) -> u32 {
                self.rate
            }
            fn duration(&self) -> f64 {
                self.total as f64 / self.rate as f64
            }
            fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
                let n = (self.total - self.pos).min(wanted_frames as u64) as usize;
                for i in 0..n {
                    let idx = (self.pos + i as u64) as f64;
                    let v = (idx * 0.000_7).sin() * 0.4;
                    out.push(v);
                    out.push(-v * 0.5);
                }
                self.pos += n as u64;
            }
            fn seek(&mut self, secs: f64) {
                let frame = (secs.max(0.0) * self.rate as f64).floor() as u64;
                self.pos = frame.min(self.total);
            }
        }
        let raw = Prefetch::new(Box::new(FakeDsdPcm {
            rate: 176_400,
            total: 176_400 * 3,
            pos: 0,
        }))
        .expect("prefetch");
        let mut player = SourcePlayer::new(Box::new(raw), 48_000, EqSettings::default(), 0.);
        player.defer_output_gain();
        let mut rig = make_rig::<f32>(player, 48_000, None, None, false);
        rig.shared.playing.store(true, Ordering::Relaxed);

        // Build a 15k-record library and exercise search/import-like reconciliation
        // on another thread while the render callback consumes DSD->PCM blocks.
        let done = Arc::new(AtomicBool::new(false));
        let worker_done = done.clone();
        let worker = std::thread::spawn(move || {
            let mut tracks: Vec<Track> = (0..15_000u64)
                .map(|i| Track {
                    id: i + 1,
                    title: format!("Трек {} — 夜 — أغنية", i),
                    artist: format!("Artist {}", i % 97),
                    album: format!("Album {}", i / 12),
                    genre: if i % 2 == 0 {
                        "Эмбиент".into()
                    } else {
                        "Jazz".into()
                    },
                    year: 2000 + (i % 25) as u16,
                    track_no: (i % 20 + 1) as u16,
                    duration: 240.0,
                    sample_rate: 96_000,
                    bit_depth: 24,
                    channels: 2,
                    format: "FLAC".into(),
                    lossless: Some(true),
                    bitrate_kbps: 2500,
                    path: Some(format!("/music/album-{}/track-{i}.flac", i / 12).into()),
                    start_secs: 0.0,
                    playlist_path: None,
                    art: None,
                    is_demo: false,
                    favorite: i % 7 == 0,
                    color_seed: (i % 64) as u32,
                    loudness_lufs: None,
                    peak_level: None,
                    file_size: 0,
                    file_mtime_secs: 0,
                    file_mtime_nanos: 0,
                    file_identity: None,
                    ..Default::default()
                })
                .collect();
            let library = Library {
                tracks: std::mem::take(&mut tracks),
                next_id: 15_001,
                playlists: vec![Playlist {
                    name: "All".into(),
                    description: String::new(),
                    track_ids: (1..=15_000).collect(),
                    seed: 1,
                }],
                roots: Vec::new(),
                folder_tree: Vec::new(),
                ..Library::default()
            };
            while !worker_done.load(Ordering::Relaxed) {
                for query in [
                    "",
                    "ночь",
                    "夜",
                    "أغنية",
                    "Artist 17",
                    "album-12",
                    "flac 24",
                ] {
                    let ids = library.search_ids(query);
                    std::hint::black_box(ids.len());
                }
                // Simulate a tag-only update/reconciliation path during playback.
                let mut update = library.search_ids("трек");
                std::hint::black_box(update.len());
                update.clear();
            }
        });

        let mut buf = vec![0.0f32; 480 * 2]; // 10 ms at 48 kHz
        let period = Duration::from_millis(10);
        let mut next = Instant::now() + period;
        for _ in 0..120 {
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
            next += period;
            (rig.render)(&mut buf);
        }
        done.store(true, Ordering::Relaxed);
        worker.join().expect("library worker");
        let stats = rig.shared.stats();
        assert_eq!(
            stats.data_underruns, 0,
            "DSD playback dropped under library work"
        );
        assert!(stats.callbacks >= 100);
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn alsa_96k_period_keeps_continuous_pcm() {
        assert_eq!(alsa_period(96_000), 1024);
        for rate in [44100, 48000, 96000, 192000, 352800, 768000] {
            let period = alsa_period(rate) as usize;
            assert!(period * 2 <= ring_capacity(rate));
            check_pcm_blocks(rate, period);
        }
        // Observed ALC897 default period at 96 kHz.
        check_pcm_blocks(96_000, 16384);
    }

    #[test]
    fn pcm_large_device_blocks_preserve_every_frame() {
        assert!(ring_capacity(44100) < 4096);
        for (rate, frames) in [(44100, 4096), (48000, 8192), (96000, 16384), (48000, 480)] {
            check_pcm_blocks(rate, frames);
        }
    }

    fn check_pcm_blocks(rate: u32, period: usize) {
        let (mut producer, consumer) = new_ring(rate, period);
        assert!(producer.buffer().capacity() >= 2 * period);
        let shared = Arc::new(EngineShared::new(
            0.,
            0,
            1.,
            false,
            Arc::new(Mutex::new(RenderCommands::default())),
            consumer,
        ));
        shared.playing.store(true, Ordering::Relaxed);
        let mut render = renderer::<i32>(shared.clone(), 2, Some(32), false, rate);
        let mut block = vec![0; period * 2];
        let mut next = 1i32;
        for index in 0..6 {
            // The decoder can completely refill between callbacks, but
            // cannot be relied upon to run while this callback is executing.
            while producer.slots() > 0 {
                assert!(producer
                    .push(RenderedFrame {
                        generation: shared.generation.load(Ordering::Acquire),
                        track_seq: 0,
                        data: FrameData::Exact([next, -next])
                    })
                    .is_ok());
                next += 1;
            }
            render(&mut block);
            let silent = block.chunks_exact(2).filter(|f| f[0] == 0).count();
            assert_eq!(
                silent,
                0,
                "period={period}, ring={}, underruns={}",
                producer.buffer().capacity(),
                shared.stats().data_underruns
            );
            for (offset, pair) in block.chunks_exact(2).enumerate() {
                let sample = (index * period + offset + 1) as i32;
                assert_eq!(pair, [sample, -sample]);
            }
        }
        assert_eq!(shared.stats().max_block_frames, period as u64);
        render(&mut block[..period]);
        assert_eq!(shared.stats().last_block_frames, period as u64 / 2);
        assert_eq!(shared.stats().max_block_frames, period as u64);
        assert_eq!(shared.stats().data_underruns, 0);
    }

    #[test]
    fn rendered_queue_is_bounded_in_time() {
        for rate in [44100, 48000, 96000, 192000, 352800] {
            assert!(ring_capacity(rate) <= rate as usize / 10);
        }
    }
}
