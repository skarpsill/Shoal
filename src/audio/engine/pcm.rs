use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{Device, FromSample, SampleFormat, SizedSample, Stream, StreamConfig, I24};

use crate::audio::dsp::clamp_volume;
use crate::audio::dsp::dither::{quantize_f64_to_i32_mode, DitherMode, DitherRng};
use crate::audio::formats::Md5Status;
use crate::audio::pipeline::SourcePlayer;

const TIMING_WINDOW: usize = 256;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TimingSummary {
    pub p95_ns: u64,
    pub p99_ns: u64,
    pub max_ns: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EngineStats {
    pub callbacks: u64,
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

pub(crate) struct EngineShared {
    pub(super) position: AtomicU64,
    pub(super) md5: AtomicU32,
    pub(super) lock_misses: AtomicU64,
    pub(super) data_underruns: AtomicU64,
    pub(super) device_errors: AtomicU64,
    pub(super) min_fill_permille: AtomicU64,
    pub(super) max_render_permille: AtomicU64,
    decode_timing: TimingWindow,
    dsp_timing: TimingWindow,
    render_timing: TimingWindow,
    device_error: Mutex<Option<String>>,
    pub(crate) player: Mutex<SourcePlayer>,
    pub(crate) playing: AtomicBool,
    pub(crate) finished: AtomicBool,
    pub(crate) volume_bits: AtomicU32,
    pub(crate) peak_l_bits: AtomicU32,
    pub(crate) peak_r_bits: AtomicU32,
    pub(crate) clip_flag: AtomicBool,
}

impl EngineShared {
    pub(super) fn new(player: SourcePlayer, volume: f32) -> Self {
        let position = player.position();
        let md5 = md5_code(player.md5_status());
        Self {
            position: AtomicU64::new(position.to_bits()),
            md5: AtomicU32::new(md5),
            lock_misses: AtomicU64::new(0),
            data_underruns: AtomicU64::new(0),
            device_errors: AtomicU64::new(0),
            min_fill_permille: AtomicU64::new(1000),
            max_render_permille: AtomicU64::new(0),
            decode_timing: TimingWindow::new(),
            dsp_timing: TimingWindow::new(),
            render_timing: TimingWindow::new(),
            device_error: Mutex::new(None),
            player: Mutex::new(player),
            playing: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            volume_bits: AtomicU32::new(volume.to_bits()),
            peak_l_bits: AtomicU32::new(0),
            peak_r_bits: AtomicU32::new(0),
            clip_flag: AtomicBool::new(false),
        }
    }

    pub(super) fn publish(&self, player: &SourcePlayer) {
        self.position
            .store(player.position().to_bits(), Ordering::Relaxed);
        self.md5
            .store(md5_code(player.md5_status()), Ordering::Relaxed);
    }

    pub(super) fn stats(&self) -> EngineStats {
        let callbacks = self.render_timing.count();
        EngineStats {
            callbacks,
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

pub(super) fn renderer<T: SizedSample + FromSample<f64> + FromSample<i32>>(
    shared: Arc<EngineShared>,
    channels: usize,
    integer_bits: Option<u32>,
    dither: bool,
    sample_rate: u32,
) -> impl FnMut(&mut [T]) {
    let quantize_bits = integer_bits.map(|bits| bits.min(32));
    let mut f64_scratch: Vec<f64> = vec![0.0; 8192 * 2];
    let mut i32_scratch: Vec<i32> = vec![0; 8192 * 2];
    let mut dither_rng = DitherRng::from_entropy();

    move |data: &mut [T]| {
        let callback_started = Instant::now();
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
        let active = playing && !finished;
        if active {
            let volume_f = f32::from_bits(shared.volume_bits.load(Ordering::Relaxed));
            let volume = clamp_volume(volume_f) as f64;
            let mut player_locked = false;
            if let Ok(mut player) = shared.player.try_lock() {
                player_locked = true;
                player.set_volume(volume);
                let exact_bits = match integer_bits {
                    Some(bits) => player
                        .exact_bypass_possible()
                        .filter(|src_bits| u32::from(*src_bits) <= bits),
                    None => None,
                };
                if exact_bits.is_some() {
                    let fill_started = Instant::now();
                    if let Some((w, fin)) =
                        player.fill_exact_i32_into(&mut i32_scratch[..needed], frames_total)
                    {
                        let fill_ns = elapsed_ns(fill_started);
                        let decode_ns = player.last_decode_ns().min(fill_ns);
                        shared.decode_timing.record(decode_ns);
                        shared
                            .dsp_timing
                            .record(fill_ns.saturating_sub(decode_ns));
                        written = w;
                        use_i32 = true;
                        let mut peak_l = 0.0f32;
                        let mut peak_r = 0.0f32;
                        for f in 0..written {
                            let l = (i32_scratch[f * 2] as f64 / 2_147_483_648.0).abs() as f32;
                            let r = (i32_scratch[f * 2 + 1] as f64 / 2_147_483_648.0).abs() as f32;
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
                    let fill_started = Instant::now();
                    let (w, fin) = player.fill_stereo(&mut f64_scratch[..needed], volume as f32);
                    let fill_ns = elapsed_ns(fill_started);
                    let decode_ns = player.last_decode_ns().min(fill_ns);
                    shared.decode_timing.record(decode_ns);
                    shared
                        .dsp_timing
                        .record(fill_ns.saturating_sub(decode_ns));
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
                shared.publish(&player);
            } else {
                shared.lock_misses.fetch_add(1, Ordering::Relaxed);
            }
            if player_locked
                && written < frames_total
                && !shared.finished.load(Ordering::Relaxed)
                && shared.playing.load(Ordering::Relaxed)
            {
                shared.data_underruns.fetch_add(1, Ordering::Relaxed);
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
        if active {
            let render_ns = elapsed_ns(callback_started);
            let fill_permille = written as u64 * 1000 / frames_total as u64;
            shared
                .min_fill_permille
                .fetch_min(fill_permille, Ordering::Relaxed);
            shared.render_timing.record(render_ns);
            let period_ns = (frames_total as u128 * 1_000_000_000u128)
                / sample_rate.max(1) as u128;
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
    use crate::audio::{formats::RawSource, EqSettings};
    use std::time::Duration;

    struct OneFrame(bool);
    impl RawSource for OneFrame {
        fn duration(&self) -> f64 {
            1. / 48000.
        }
        fn sample_rate(&self) -> u32 {
            48000
        }
        fn read(&mut self, out: &mut Vec<f64>, _: usize) {
            if !self.0 {
                self.0 = true;
                out.extend([0.25, -0.25]);
            }
        }
        fn seek(&mut self, _: f64) {
            self.0 = false;
        }
    }

    struct Starved;
    impl RawSource for Starved {
        fn sample_rate(&self) -> u32 {
            48000
        }
        fn duration(&self) -> f64 {
            1.
        }
        fn read(&mut self, _: &mut Vec<f64>, _: usize) {}
        fn pending(&self) -> bool {
            true
        }
        fn seek(&mut self, _: f64) {}
    }

    struct SlowSource {
        left: usize,
        slept: bool,
    }
    impl RawSource for SlowSource {
        fn sample_rate(&self) -> u32 {
            48000
        }
        fn duration(&self) -> f64 {
            1.
        }
        fn read(&mut self, out: &mut Vec<f64>, wanted: usize) {
            if !self.slept {
                self.slept = true;
                std::thread::sleep(Duration::from_millis(1));
            }
            let n = wanted.min(self.left);
            for _ in 0..n {
                out.extend([0.25, -0.25]);
            }
            self.left -= n;
        }
        fn seek(&mut self, _: f64) {}
    }

    fn make_shared(player: SourcePlayer) -> Arc<EngineShared> {
        Arc::new(EngineShared::new(player, 1.0))
    }

    #[test]
    fn callback_separates_lock_misses_from_data_shortages() {
        let shared = make_shared(SourcePlayer::new(
            Box::new(OneFrame(false)),
            48000,
            EqSettings::default(),
            0.,
        ));
        let mut render = renderer::<f32>(shared.clone(), 2, None, false, 48_000);
        let mut samples = [1.; 4];
        render(&mut samples);
        assert_eq!(samples, [0.; 4]);
        assert_eq!(shared.lock_misses.load(Ordering::Relaxed), 0);
        assert_eq!(shared.data_underruns.load(Ordering::Relaxed), 0);

        shared.playing.store(true, Ordering::Relaxed);
        let guard = shared.player.lock().unwrap();
        render(&mut samples);
        assert_eq!(samples, [0.; 4]);
        assert_eq!(shared.lock_misses.load(Ordering::Relaxed), 1);
        assert_eq!(shared.data_underruns.load(Ordering::Relaxed), 0);
        assert_eq!(
            f64::from_bits(shared.position.load(Ordering::Relaxed)),
            0.0
        );
        drop(guard);

        render(&mut samples);
        assert_eq!(samples, [0.25, -0.25, 0., 0.]);
        assert!(shared.finished.load(Ordering::Relaxed));
        assert_eq!(shared.lock_misses.load(Ordering::Relaxed), 1);
        assert_eq!(shared.data_underruns.load(Ordering::Relaxed), 0);
        assert_eq!(
            f64::from_bits(shared.position.load(Ordering::Relaxed)),
            1. / 48000.
        );

        let starved = make_shared(SourcePlayer::new(
            Box::new(Starved),
            48000,
            EqSettings::default(),
            0.,
        ));
        starved.playing.store(true, Ordering::Relaxed);
        let mut render_starved = renderer::<f32>(starved.clone(), 2, None, false, 48_000);
        let mut samples = [1.; 4];
        render_starved(&mut samples);
        assert_eq!(samples, [0.; 4]);
        assert_eq!(starved.lock_misses.load(Ordering::Relaxed), 0);
        assert_eq!(starved.data_underruns.load(Ordering::Relaxed), 1);
        assert_eq!(starved.stats().min_fill_permille, 0);
    }

    #[test]
    fn callback_records_timing_and_min_fill() {
        let shared = make_shared(SourcePlayer::new(
            Box::new(SlowSource {
                left: 4096,
                slept: false,
            }),
            48000,
            EqSettings::default(),
            0.,
        ));
        shared.playing.store(true, Ordering::Relaxed);
        let mut render = renderer::<f32>(shared.clone(), 2, None, false, 48_000);
        let mut samples = vec![0.0; 480 * 2];
        render(&mut samples);
        assert!(samples.iter().all(|s| *s == 0.25 || *s == -0.25));
        let stats = shared.stats();
        assert_eq!(stats.callbacks, 1);
        assert_eq!(stats.lock_misses, 0);
        assert_eq!(stats.data_underruns, 0);
        assert_eq!(stats.min_fill_permille, 1000);
        assert!(
            stats.decode.p95_ns >= 1_000_000,
            "decode p95: {:?}",
            stats.decode
        );
        assert!(stats.render.p95_ns >= stats.decode.p95_ns);
        assert!(stats.max_render_permille > 0);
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
        let shared = make_shared(SourcePlayer::new(
            Box::new(Starved),
            48000,
            EqSettings::default(),
            0.,
        ));
        assert_eq!(shared.device_error(), None);
        shared.record_device_error("first".into());
        shared.record_device_error("second".into());
        assert_eq!(shared.stats().device_errors, 2);
        assert_eq!(shared.device_error().as_deref(), Some("first"));
    }
}
