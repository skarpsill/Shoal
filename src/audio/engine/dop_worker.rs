use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{Device, SampleFormat, SizedSample, Stream, StreamConfig, I24};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::audio::dop::dop_word_i32;
use crate::audio::formats::dsd::DsdDopSource;

const DOP_CHUNK_FRAMES: usize = 1024;
const DOP_POLL: Duration = Duration::from_millis(1);

/// Writes a signed 24-bit DoP word into the integer sample type of the
/// output stream without an intermediate float conversion.
pub(super) trait DopSample: SizedSample {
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

pub(super) trait DopPayloadSource: Send {
    fn read_frame(&mut self, out: &mut [[u8; 2]; 2]) -> bool;
    fn seek(&mut self, secs: f64);
    fn sample_rate(&self) -> u32;
    fn decode_error(&self) -> Option<String> {
        None
    }
}

impl DopPayloadSource for DsdDopSource {
    fn read_frame(&mut self, out: &mut [[u8; 2]; 2]) -> bool {
        DsdDopSource::read_frame(self, out)
    }

    fn seek(&mut self, secs: f64) {
        DsdDopSource::seek(self, secs)
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn decode_error(&self) -> Option<String> {
        DsdDopSource::decode_error(self)
    }
}

#[derive(Clone, Copy)]
pub(super) struct DopFrame {
    generation: u64,
    track_seq: u64,
    payload: [[u8; 2]; 2],
}

#[derive(Default)]
pub(super) struct DopCommands {
    seek: Option<f64>,
    prepare_next: Option<crate::model::Track>,
    cancel_next: bool,
    stop: bool,
}

fn dop_ring_capacity(_sample_rate: u32, buffer_mb: u32) -> usize {
    let bytes = (buffer_mb.max(1) as usize).saturating_mul(1024 * 1024);
    let frames = bytes.div_ceil(std::mem::size_of::<DopFrame>());
    frames.max(DOP_CHUNK_FRAMES * 4)
}

pub(super) fn new_dop_ring(
    sample_rate: u32,
    buffer_mb: u32,
) -> (Producer<DopFrame>, Consumer<DopFrame>) {
    RingBuffer::new(dop_ring_capacity(sample_rate, buffer_mb))
}

pub(crate) struct DopWorker {
    commands: Arc<Mutex<DopCommands>>,
    thread: Option<JoinHandle<()>>,
}

impl DopWorker {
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

impl Drop for DopWorker {
    fn drop(&mut self) {
        if let Some(thread) = self.request_stop() {
            let _ = thread.join();
        }
    }
}

pub(crate) struct DopShared {
    pub(crate) playing: AtomicBool,
    pub(crate) finished: AtomicBool,
    /// DoP is full-scale by design; muting stops the source and emits the
    /// DSD idle pattern instead of attempting PCM gain.
    pub(crate) muted: AtomicBool,
    pub(crate) frames: AtomicU64,
    pub(crate) device_errors: AtomicU64,
    pub(crate) device_error: Mutex<Option<String>>,
    decoder_error: Mutex<Option<String>>,
    prepare_error: Mutex<Option<String>>,
    track_transitions: AtomicU64,
    consumer: Mutex<Option<Consumer<DopFrame>>>,
    commands: Arc<Mutex<DopCommands>>,
    generation: AtomicU64,
    producer_eof: AtomicBool,
}

impl DopShared {
    pub(super) fn new(
        frames: u64,
        muted: bool,
        commands: Arc<Mutex<DopCommands>>,
        consumer: Consumer<DopFrame>,
    ) -> Self {
        Self {
            playing: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            muted: AtomicBool::new(muted),
            frames: AtomicU64::new(frames),
            device_errors: AtomicU64::new(0),
            device_error: Mutex::new(None),
            decoder_error: Mutex::new(None),
            prepare_error: Mutex::new(None),
            track_transitions: AtomicU64::new(0),
            consumer: Mutex::new(Some(consumer)),
            commands,
            generation: AtomicU64::new(0),
            producer_eof: AtomicBool::new(false),
        }
    }

    fn take_consumer(&self) -> Option<Consumer<DopFrame>> {
        self.consumer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    pub(super) fn request_seek(&self, target: f64, sample_rate: u32) {
        let mut commands = self
            .commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let frame = (target * sample_rate as f64).floor() as u64;
        self.frames.store(frame, Ordering::Relaxed);
        self.finished.store(false, Ordering::Relaxed);
        self.producer_eof.store(false, Ordering::Relaxed);
        self.track_transitions.store(0, Ordering::Release);
        commands.prepare_next = None;
        commands.cancel_next = true;
        commands.seek = Some(target);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn prepare_next(&self, track: &crate::model::Track) {
        let mut commands = self
            .commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        commands.prepare_next = Some(track.clone());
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

    pub(crate) fn record_device_error(&self, message: String) {
        self.device_errors.fetch_add(1, Ordering::Relaxed);
        let mut slot = self
            .device_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if slot.is_none() {
            *slot = Some(message);
        }
    }

    pub(crate) fn device_error(&self) -> Option<String> {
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

pub(super) fn spawn_dop_worker(
    mut source: Box<dyn DopPayloadSource>,
    mut producer: Producer<DopFrame>,
    shared: Arc<DopShared>,
    commands: Arc<Mutex<DopCommands>>,
    sample_rate: u32,
) -> Result<DopWorker, String> {
    let worker_commands = commands.clone();
    let panic_shared = shared.clone();
    let worker = thread::Builder::new()
        .name("Shoal DoP decode".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut payload = [[0u8; 2]; 2];
                let mut next_sources: VecDeque<Box<dyn DopPayloadSource>> = VecDeque::new();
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
                    let seeked = if let Some(target) = pending.seek {
                        source.seek(target);
                        shared.producer_eof.store(false, Ordering::Relaxed);
                        next_sources.clear();
                        worker_track_seq = 0;
                        true
                    } else {
                        false
                    };
                    if pending.cancel_next {
                        next_sources.clear();
                    }
                    if !seeked {
                        if let Some(track) = pending.prepare_next {
                            if shared.finished.load(Ordering::Relaxed) {
                                shared.record_prepare_error(
                                    "gapless: DoP current track already finished".into(),
                                );
                            } else if !next_sources.is_empty() {
                                shared.record_prepare_error(
                                    "gapless: DoP next source already queued".into(),
                                );
                            } else if !track.is_dsd() {
                                shared.record_prepare_error(
                                    "gapless: DoP next track is not DSD".into(),
                                );
                            } else if let Some(path) = track.path.as_ref() {
                                match DsdDopSource::open(path) {
                                    Ok(next) if next.sample_rate == sample_rate => {
                                        next_sources.push_back(Box::new(next));
                                        // A might already be at EOF while its final
                                        // payload frames are still in the ring.
                                        shared.producer_eof.store(false, Ordering::Relaxed);
                                    }
                                    Ok(_) => shared.record_prepare_error(
                                        "gapless: DoP source rate differs".into(),
                                    ),
                                    Err(err) => shared.record_prepare_error(err),
                                }
                            } else {
                                shared.record_prepare_error(
                                    "gapless: DoP next track has no path".into(),
                                );
                            }
                        }
                    }
                    if shared.producer_eof.load(Ordering::Relaxed) {
                        thread::park_timeout(DOP_POLL);
                        continue;
                    }
                    if producer.slots() < DOP_CHUNK_FRAMES {
                        thread::park_timeout(DOP_POLL);
                        continue;
                    }
                    let mut read = 0usize;
                    let mut eof = false;
                    let mut fatal = false;
                    while read < DOP_CHUNK_FRAMES {
                        if source.read_frame(&mut payload) {
                            let _ = producer.push(DopFrame {
                                generation,
                                track_seq: worker_track_seq,
                                payload,
                            });
                            read += 1;
                            continue;
                        }
                        if let Some(err) = source.decode_error() {
                            shared.record_decoder_error(err);
                            fatal = true;
                            break;
                        }
                        if let Some(next) = next_sources.pop_front() {
                            source = next;
                            worker_track_seq = worker_track_seq.saturating_add(1);
                            continue;
                        }
                        eof = true;
                        break;
                    }
                    if fatal {
                        break;
                    }
                    if eof {
                        shared.producer_eof.store(true, Ordering::Relaxed);
                        thread::park_timeout(DOP_POLL);
                    } else if read == 0 {
                        thread::park_timeout(DOP_POLL);
                    }
                }
            }));
            if result.is_err() {
                panic_shared.record_decoder_error("DoP decoder worker stopped unexpectedly".into());
            }
        })
        .map_err(|e| format!("DoP worker: {e}"))?;
    Ok(DopWorker {
        commands,
        thread: Some(worker),
    })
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
        _ => Err(crate::i18n::t("error.dop_requires_int").to_string()),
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
        return Err(crate::i18n::t("error.dop_stereo_only").to_string());
    }
    let error_shared = shared.clone();
    let mut render = renderer::<T>(shared);
    let stream = device
        .build_output_stream::<T, _, _>(
            config.clone(),
            move |data, _| render(data),
            move |err| {
                error_shared.record_device_error(format!("DoP stream error: {err}"));
            },
            None,
        )
        .map_err(|e| tr!("error.open_dop_stream_failed", error = e))?;

    stream
        .play()
        .map_err(|e| tr!("error.start_dop_stream_failed", error = e))?;
    Ok(stream)
}

pub(super) fn renderer<T: DopSample>(shared: Arc<DopShared>) -> impl FnMut(&mut [T]) {
    let mut consumer = shared
        .take_consumer()
        .expect("DoP renderer consumer already taken");
    let mut marker_fa = false;
    let mut generation = shared.generation.load(Ordering::Acquire);
    let mut played_frames = shared.frames.load(Ordering::Relaxed);
    let mut current_track_seq: Option<u64> = None;

    move |data: &mut [T]| {
        let frames_total = data.len() / 2;
        if frames_total == 0 {
            return;
        }
        let current_generation = shared.generation.load(Ordering::Acquire);
        if current_generation != generation {
            generation = current_generation;
            played_frames = shared.frames.load(Ordering::Relaxed);
            current_track_seq = None;
        }
        super::discard_stale(&mut consumer, generation, |frame| frame.generation);

        let playing = shared.playing.load(Ordering::Relaxed);
        let muted = shared.muted.load(Ordering::Relaxed);
        let finished = shared.finished.load(Ordering::Relaxed);
        let active = playing && !finished && !muted;
        let mut written = 0usize;
        for frame in data.chunks_mut(2).take(frames_total) {
            let payload = if active {
                match consumer.peek() {
                    Ok(frame) if frame.generation == generation => consumer.pop().ok(),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(rendered) = payload {
                if current_track_seq.is_some_and(|seq| seq != rendered.track_seq) {
                    shared.track_transitions.fetch_add(1, Ordering::Relaxed);
                    played_frames = 0;
                }
                current_track_seq = Some(rendered.track_seq);
                played_frames += 1;
                frame[0] = T::from_dop_word(dop_word_i32(marker_fa, rendered.payload[0]));
                frame[1] = T::from_dop_word(dop_word_i32(marker_fa, rendered.payload[1]));
                written += 1;
            } else {
                // Keep DoP markers running during pause/end-of-file with the
                // standard DSD idle pattern so a DoP DAC stays locked in DSD mode.
                let idle = dop_word_i32(marker_fa, [0x69, 0x96]);
                frame[0] = T::from_dop_word(idle);
                frame[1] = T::from_dop_word(idle);
            }
            marker_fa = !marker_fa;
        }
        if active && shared.generation.load(Ordering::Acquire) == generation {
            let eof_now = shared.producer_eof.load(Ordering::Acquire)
                && !matches!(consumer.peek(), Ok(frame) if frame.generation == generation);
            if eof_now {
                shared.finished.store(true, Ordering::Relaxed);
                shared.playing.store(false, Ordering::Relaxed);
            }
            if written > 0 {
                shared.frames.store(played_frames, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::dop::dop_word_i32;
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    fn payload_word(marker_fa: bool, payload: [u8; 2]) -> i32 {
        dop_word_i32(marker_fa, payload) << 8
    }

    fn idle_word(marker_fa: bool) -> i32 {
        dop_word_i32(marker_fa, [0x69, 0x96]) << 8
    }

    fn payload_bits(word: i32) -> u32 {
        ((word as u32) >> 8) & 0xFFFF
    }

    fn make_shared(rate: u32) -> (Arc<DopShared>, Producer<DopFrame>) {
        let commands = Arc::new(Mutex::new(DopCommands::default()));
        let (producer, consumer) = new_dop_ring(rate, 1);
        let shared = Arc::new(DopShared::new(0, false, commands, consumer));
        (shared, producer)
    }

    #[test]
    fn renderer_gapless_transition_resets_position_and_keeps_marker_phase() {
        let (shared, mut producer) = make_shared(176_400);
        for (seq, payload) in [
            (0u64, [[0x11, 0x22], [0x33, 0x44]]),
            (1u64, [[0x55, 0x66], [0x77, 0x88]]),
        ] {
            let _ = producer.push(DopFrame {
                generation: 0,
                track_seq: seq,
                payload,
            });
        }
        let mut render = renderer::<i32>(shared.clone());
        shared.playing.store(true, Ordering::Relaxed);
        let mut out = [0i32; 4];
        render(&mut out);
        // The marker bit alternates strictly frame by frame across the track
        // boundary: 0, 1, 0, 1, never resetting the DSD carrier phase.
        assert_eq!(out[0], payload_word(false, [0x11, 0x22]));
        assert_eq!(out[1], payload_word(false, [0x33, 0x44]));
        assert_eq!(out[2], payload_word(true, [0x55, 0x66]));
        assert_eq!(out[3], payload_word(true, [0x77, 0x88]));
        assert_eq!(shared.take_track_transitions(), 1);
        assert_eq!(shared.take_track_transitions(), 0);
        // Track B position restarts at its first frame, not at A+B length.
        assert_eq!(shared.frames.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn renderer_marks_odd_blocks_and_idle_frames() {
        let (shared, mut producer) = make_shared(176_400);
        for payload in [
            [[0x11, 0x22], [0x33, 0x44]],
            [[0x55, 0x66], [0x77, 0x88]],
            [[0x99, 0xAA], [0xBB, 0xCC]],
        ] {
            let _ = producer.push(DopFrame {
                generation: 0,
                track_seq: 0,
                payload,
            });
        }
        let mut render = renderer::<i32>(shared.clone());
        shared.playing.store(true, Ordering::Relaxed);

        let mut first = [0i32; 4];
        render(&mut first);
        assert_eq!(
            first,
            [
                payload_word(false, [0x11, 0x22]),
                payload_word(false, [0x33, 0x44]),
                payload_word(true, [0x55, 0x66]),
                payload_word(true, [0x77, 0x88]),
            ]
        );

        let mut second = [0i32; 2];
        render(&mut second);
        assert_eq!(
            second,
            [
                payload_word(false, [0x99, 0xAA]),
                payload_word(false, [0xBB, 0xCC]),
            ]
        );

        let mut idle = [0i32; 4];
        render(&mut idle);
        assert_eq!(
            idle,
            [
                idle_word(true),
                idle_word(true),
                idle_word(false),
                idle_word(false),
            ]
        );
    }

    #[test]
    fn pause_resume_keeps_marker_phase_and_payload_position() {
        let (shared, mut producer) = make_shared(176_400);
        for payload in [[[0x01, 0x02], [0x03, 0x04]], [[0x05, 0x06], [0x07, 0x08]]] {
            let _ = producer.push(DopFrame {
                generation: 0,
                track_seq: 0,
                payload,
            });
        }
        let mut render = renderer::<i32>(shared.clone());
        shared.playing.store(true, Ordering::Relaxed);

        let mut first = [0i32; 2];
        render(&mut first);
        assert_eq!(
            first,
            [
                payload_word(false, [0x01, 0x02]),
                payload_word(false, [0x03, 0x04]),
            ]
        );

        shared.playing.store(false, Ordering::Relaxed);
        let mut paused = [0i32; 4];
        render(&mut paused);
        assert_eq!(
            paused,
            [
                idle_word(true),
                idle_word(true),
                idle_word(false),
                idle_word(false),
            ]
        );

        shared.playing.store(true, Ordering::Relaxed);
        let mut resumed = [0i32; 2];
        render(&mut resumed);
        assert_eq!(
            resumed,
            [
                payload_word(true, [0x05, 0x06]),
                payload_word(true, [0x07, 0x08]),
            ]
        );
    }

    #[test]
    fn seek_discards_old_generation_and_keeps_marker_phase() {
        let (shared, mut producer) = make_shared(176_400);
        let _ = producer.push(DopFrame {
            generation: 0,
            track_seq: 0,
            payload: [[0x01, 0x01], [0x02, 0x02]],
        });
        let mut render = renderer::<i32>(shared.clone());
        shared.playing.store(true, Ordering::Relaxed);

        shared.request_seek(1.0, 176_400);
        let generation = shared.generation.load(Ordering::Acquire);
        let _ = producer.push(DopFrame {
            generation,
            track_seq: 0,
            payload: [[0xA1, 0xA2], [0xB1, 0xB2]],
        });
        let mut out = [0i32; 2];
        render(&mut out);
        assert_eq!(
            out,
            [
                payload_word(false, [0xA1, 0xA2]),
                payload_word(false, [0xB1, 0xB2]),
            ]
        );
        assert_eq!(shared.frames.load(Ordering::Relaxed), 176_401);
    }

    #[test]
    fn eof_finishes_after_last_payload_and_keeps_idle_markers() {
        let (shared, mut producer) = make_shared(176_400);
        let _ = producer.push(DopFrame {
            generation: 0,
            track_seq: 0,
            payload: [[0x10, 0x20], [0x30, 0x40]],
        });
        shared.producer_eof.store(true, Ordering::Relaxed);
        let mut render = renderer::<i32>(shared.clone());
        shared.playing.store(true, Ordering::Relaxed);
        let mut last = [0i32; 2];
        render(&mut last);
        assert_eq!(
            last,
            [
                payload_word(false, [0x10, 0x20]),
                payload_word(false, [0x30, 0x40]),
            ]
        );
        assert!(shared.finished.load(Ordering::Relaxed));
        assert!(!shared.playing.load(Ordering::Relaxed));
        let mut idle = [0i32; 2];
        render(&mut idle);
        assert_eq!(idle, [idle_word(true), idle_word(true)]);
    }

    struct FakeDopSource {
        pos: usize,
        total: usize,
        rate: u32,
    }
    impl DopPayloadSource for FakeDopSource {
        fn read_frame(&mut self, out: &mut [[u8; 2]; 2]) -> bool {
            if self.pos >= self.total {
                return false;
            }
            let p = self.pos as u16;
            out[0] = [(p >> 8) as u8, p as u8];
            out[1] = [0x80, (p ^ 0x55) as u8];
            self.pos += 1;
            true
        }
        fn seek(&mut self, secs: f64) {
            self.pos = ((secs * self.rate as f64).floor() as usize).min(self.total);
        }
        fn sample_rate(&self) -> u32 {
            self.rate
        }
    }

    #[test]
    fn dop_workers_stop_and_drop_sources_on_repeated_close() {
        struct Tracked {
            alive: Arc<std::sync::atomic::AtomicUsize>,
        }
        impl Drop for Tracked {
            fn drop(&mut self) {
                self.alive.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
            }
        }
        impl DopPayloadSource for Tracked {
            fn read_frame(&mut self, _: &mut [[u8; 2]; 2]) -> bool {
                false
            }
            fn seek(&mut self, _: f64) {}
            fn sample_rate(&self) -> u32 {
                176_400
            }
        }
        for _ in 0..8 {
            let alive = Arc::new(std::sync::atomic::AtomicUsize::new(1));
            let commands = Arc::new(Mutex::new(DopCommands::default()));
            let (producer, consumer) = new_dop_ring(176_400, 1);
            let shared = Arc::new(DopShared::new(0, false, commands.clone(), consumer));
            let worker = spawn_dop_worker(
                Box::new(Tracked {
                    alive: alive.clone(),
                }),
                producer,
                shared,
                commands,
                176_400,
            )
            .unwrap();
            assert_eq!(alive.load(std::sync::atomic::Ordering::Acquire), 1);
            drop(worker);
            assert_eq!(
                alive.load(std::sync::atomic::Ordering::Acquire),
                0,
                "DoP worker must be joined and its source dropped"
            );
        }
    }

    #[test]
    fn dop_worker_reports_decoder_error_separately() {
        struct FailingDopSource;
        impl DopPayloadSource for FailingDopSource {
            fn read_frame(&mut self, _: &mut [[u8; 2]; 2]) -> bool {
                false
            }
            fn seek(&mut self, _: f64) {}
            fn sample_rate(&self) -> u32 {
                176_400
            }
            fn decode_error(&self) -> Option<String> {
                Some("dop decode failed".into())
            }
        }
        let commands = Arc::new(Mutex::new(DopCommands::default()));
        let (producer, consumer) = new_dop_ring(176_400, 1);
        let shared = Arc::new(DopShared::new(0, false, commands.clone(), consumer));
        let _worker = spawn_dop_worker(
            Box::new(FailingDopSource),
            producer,
            shared.clone(),
            commands,
            176_400,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while shared.decoder_error().is_none() {
            assert!(
                Instant::now() < deadline,
                "DoP decoder error was not reported"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(shared.decoder_error().as_deref(), Some("dop decode failed"));
        assert_eq!(shared.device_error(), None);
    }

    #[test]
    fn dop_worker_streams_and_seeks_payload() {
        let rate = 176_400;
        let commands = Arc::new(Mutex::new(DopCommands::default()));
        let (producer, consumer) = new_dop_ring(rate, 1);
        let shared = Arc::new(DopShared::new(0, false, commands.clone(), consumer));
        let _worker = spawn_dop_worker(
            Box::new(FakeDopSource {
                pos: 0,
                total: 4_000_000,
                rate,
            }),
            producer,
            shared.clone(),
            commands,
            rate,
        )
        .unwrap();
        let mut render = renderer::<i32>(shared.clone());
        shared.playing.store(true, Ordering::Relaxed);
        let mut buf = [0i32; 2];
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            render(&mut buf);
            if buf[0] != idle_word(false) && buf[0] != idle_word(true) {
                break;
            }
            assert!(Instant::now() < deadline, "worker produced no payload");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(payload_bits(buf[0]), 0);
        assert_eq!(payload_bits(buf[1]), 0x8055);
        assert!(
            buf[0] == payload_word(false, [0x00, 0x00])
                || buf[0] == payload_word(true, [0x00, 0x00])
        );

        shared.request_seek(1.0, rate);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            render(&mut buf);
            if buf[0] != idle_word(false) && buf[0] != idle_word(true) {
                break;
            }
            assert!(Instant::now() < deadline, "worker did not seek");
            std::thread::sleep(Duration::from_millis(1));
        }
        let pos = (rate as u16) & 0xffff;
        let payload = ((buf[0] as u32) >> 8) & 0xFFFF;
        assert_eq!(
            payload,
            u32::from(u16::from_be_bytes([(pos >> 8) as u8, pos as u8]))
        );
    }
    fn write_temp_dsf(tag: &str, left_byte: u8, right_byte: u8) -> std::path::PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "shoal_dop_{}_{}_{}.dsf",
            tag,
            std::process::id(),
            unique
        ));
        let block_size: u32 = 4096;
        let channels: u32 = 2;
        let sample_rate: u32 = 2_822_400;
        let blocks: u32 = 2;
        let sample_count: u64 = u64::from(blocks) * u64::from(block_size) * 8;
        let data_bytes = u64::from(blocks) * u64::from(block_size) * u64::from(channels);
        let data_chunk_size = 12 + data_bytes;
        let total_size = 28 + 52 + data_chunk_size;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"DSD ");
        bytes.extend_from_slice(&28u64.to_le_bytes());
        bytes.extend_from_slice(&total_size.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&52u64.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&sample_count.to_le_bytes());
        bytes.extend_from_slice(&block_size.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_chunk_size.to_le_bytes());
        for _ in 0..blocks {
            bytes.resize(bytes.len() + block_size as usize, left_byte);
            bytes.resize(bytes.len() + block_size as usize, right_byte);
        }
        std::fs::write(&path, bytes).expect("write temp dsf");
        path
    }

    fn dsd_track(path: &std::path::Path) -> crate::model::Track {
        crate::model::Track {
            id: 77,
            title: "dsd".into(),
            artist: "test".into(),
            album: "test".into(),
            genre: "test".into(),
            year: 0,
            track_no: 0,
            duration: 0.05,
            sample_rate: 2_822_400,
            bit_depth: 1,
            channels: 2,
            format: "DSD64".into(),
            lossless: Some(true),
            bitrate_kbps: 0,
            path: Some(path.to_path_buf()),
            start_secs: 0.0,
            playlist_path: None,
            art: None,
            is_demo: false,
            favorite: false,
            color_seed: 0,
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
    fn dop_worker_gapless_queue_after_short_track_eof_switches_source() {
        let path_a = write_temp_dsf("gapless_a", 0xFF, 0x00);
        let path_b = write_temp_dsf("gapless_b", 0x00, 0xFF);
        let rate = 176_400;
        let commands = Arc::new(Mutex::new(DopCommands::default()));
        let (producer, consumer) = new_dop_ring(rate, 1);
        let shared = Arc::new(DopShared::new(0, false, commands.clone(), consumer));
        let source = DsdDopSource::open(&path_a).expect("open dsf A");
        let _worker =
            spawn_dop_worker(Box::new(source), producer, shared.clone(), commands, rate).unwrap();
        // Keep the consumer paused until A ends and B has actually entered the ring.
        let buffered = || shared.consumer.lock().unwrap().as_mut().unwrap().slots();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !shared.producer_eof.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "A did not reach EOF");
            std::thread::sleep(Duration::from_millis(1));
        }
        let frames_a = buffered();
        assert!(frames_a > 0);
        shared.prepare_next(&dsd_track(&path_b));
        while buffered() <= frames_a {
            assert_eq!(shared.take_prepare_error(), None);
            assert!(Instant::now() < deadline, "B did not enter the ring");
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut render = renderer::<i32>(shared.clone());
        shared.playing.store(true, Ordering::Relaxed);
        let mut out = [0i32; 512];
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut transitions = 0u64;
        let mut saw_b_payload = false;
        let mut saw_payload = false;
        while !(transitions > 0 && saw_b_payload) {
            render(&mut out);
            transitions += shared.take_track_transitions();
            for pair in out.chunks_exact(2) {
                let l = ((pair[0] as u32) >> 8) & 0xFFFF;
                if l == 0 {
                    saw_b_payload = true;
                }
                if l != 0x6996 {
                    saw_payload = true;
                }
            }
            if let Some(err) = shared.take_prepare_error() {
                panic!("prepare failed: {err}");
            }
            assert!(
                Instant::now() < deadline,
                "DoP worker did not splice queued DSD source (transitions={transitions} saw_b={saw_b_payload})"
            );
            if !saw_payload {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        assert_eq!(shared.take_prepare_error(), None);
        let _ = std::fs::remove_file(path_a);
        let _ = std::fs::remove_file(path_b);
    }
    #[test]
    fn dop_ring_capacity_scales_with_configured_megabytes() {
        let small = dop_ring_capacity(176_400, 50);
        let large = dop_ring_capacity(176_400, 500);
        let frame = std::mem::size_of::<DopFrame>();
        assert!(large > small);
        assert!(small * frame >= 50 * 1024 * 1024);
        assert!(small * frame < 50 * 1024 * 1024 + frame);
        assert!(large * frame <= 500 * 1024 * 1024 + frame);
        assert!(large * frame > 499 * 1024 * 1024);
    }
    #[test]
    fn variable_block_renderer_matches_single_block_and_wasapi_packing() {
        let frames: Vec<[[u8; 2]; 2]> = (0..11u8)
            .map(|i| [[0x10 + i, 0x20 + i], [0x30 + i, 0x40 + i]])
            .collect();
        let render_blocks = |blocks: &[usize]| -> Vec<i32> {
            let (shared, mut producer) = make_shared(176_400);
            for payload in &frames {
                let _ = producer.push(DopFrame {
                    generation: 0,
                    track_seq: 0,
                    payload: *payload,
                });
            }
            let mut render = renderer::<i32>(shared.clone());
            shared.playing.store(true, Ordering::Relaxed);
            let mut out = Vec::new();
            for &frames_in_block in blocks {
                let mut buf = vec![0i32; frames_in_block * 2];
                render(&mut buf);
                out.extend_from_slice(&buf);
            }
            out
        };
        let single = render_blocks(&[11]);
        let variable = render_blocks(&[1, 3, 2, 5]);
        assert_eq!(
            variable, single,
            "DoP output must not depend on block splits"
        );
        // 11 stereo frames = 22 left/right DoP words; markers alternate per frame.
        for frame in 0..11usize {
            let expected = payload_word(frame % 2 == 1, frames[frame][0]);
            assert_eq!(single[frame * 2], expected, "left frame {frame}");
            assert_eq!(
                single[frame * 2 + 1],
                payload_word(frame % 2 == 1, frames[frame][1])
            );
        }
        // Pack the rendered i32 words through the WASAPI Valid24/Packed24 paths.
        use super::super::wasapi_format::Format;
        let mut valid = [0u8; 8];
        Format::Valid24.pack(&single[..2], &mut valid);
        assert_eq!(valid, [0x00, 0x20, 0x10, 0x05, 0x00, 0x40, 0x30, 0x05]);
        let mut packed = [0u8; 6];
        Format::Packed24.pack(&single[..2], &mut packed);
        assert_eq!(packed, [0x20, 0x10, 0x05, 0x40, 0x30, 0x05]);
    }
}
