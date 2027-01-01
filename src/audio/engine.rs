#[cfg(target_os = "macos")]
mod coreaudio_hog;
mod diagnostics;
mod dop_worker;
mod native_dsd;
mod network_flac;
mod output_stream;
mod pcm;
#[cfg(windows)]
mod wasapi_excl;
#[cfg(any(windows, test))]
mod wasapi_format;
use output_stream::{OutputStream, Plan};

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use cpal::SampleFormat;

use crate::model::Track;

use super::device::{
    choose_dop_config, choose_output_config, format_info, host_display_name, resolve_device,
};
use super::formats::aiff::AiffRawSource;
use super::formats::alac::AlacRawSource;
use super::formats::dsd::{DsdDopSource, DsdRawSource};
use super::formats::flac::FlacRawSource;
use super::formats::segment::SegmentRawSource;
use super::formats::symphonia::SymphoniaRawSource;
use super::formats::synth::SynthRawSource;
use super::formats::wav::WavRawSource;
use super::formats::wavpack::WavPackRawSource;
use super::formats::{Md5Status, RawSource};
use super::pipeline::SourcePlayer;
use super::prefetch::Prefetch;
use super::types::{
    AudioSettings, DopDspPolicy, DsdMode, DsdPcmRatio, DsdRate, EqSettings, OutputFormatSettings,
    OutputInfo, OutputRatePolicy, VolumeSettings,
};

use self::dop_worker::{
    build_dop_stream, new_dop_ring, spawn_dop_worker, DopCommands, DopShared, DopWorker,
};
use self::native_dsd::{build_native_dsd_output, NativeDsdShared};
pub(crate) use self::pcm::EngineStats;
use self::pcm::{
    build_stream, exact_output_bits, new_ring, spawn_worker, EngineShared, PcmWorker,
    RenderCommands,
};
use super::OutputPath;

#[derive(Clone)]
enum EngineBackend {
    Pcm(Arc<EngineShared>),
    Dop(Arc<DopShared>),
    NativeDsd(Arc<NativeDsdShared>),
}

pub struct AudioEngine {
    trace: Option<diagnostics::Trace>,
    backend: EngineBackend,
    stream: OutputStream,
    pcm_worker: Option<PcmWorker>,
    dop_worker: Option<DopWorker>,
    info: OutputInfo,
    duration: f64,
    /// Why DoP was skipped and playback fell back to PCM (when DoP was requested).
    dop_fallback: Option<String>,
    settings: AudioSettings,
    leveling_gain_db: f64,
    source_exact_bits: Option<u8>,
    mp3_bitrate_kbps: Option<u16>,
}

// A decoder may be stuck inside a filesystem read. Signal it immediately,
// but never wait for that read on the UI thread. Finished threads free their
// sources themselves, even if no more tracks are opened.
static STOPPING: Mutex<Vec<std::thread::JoinHandle<()>>> = Mutex::new(Vec::new());
const MAX_STOPPING: usize = 4;

/// A stuck read on a remote mount must not lock out local playback. Only
/// additional remote tracks wait for one of the bounded `STOPPING` slots.
fn stopping_limits_start(pending: usize, track: &Track) -> bool {
    pending >= MAX_STOPPING
        && track
            .path
            .as_deref()
            .is_some_and(crate::model::is_remote_or_fuse_path)
}

fn retire_workers(stopping: &mut Vec<std::thread::JoinHandle<()>>) {
    let mut i = 0;
    while i < stopping.len() {
        if stopping[i].is_finished() {
            let _ = stopping.swap_remove(i).join();
        } else {
            i += 1;
        }
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.trace_pcm(true);
        let mut stopping = STOPPING.lock().unwrap_or_else(|e| e.into_inner());
        retire_workers(&mut stopping);
        if let Some(worker) = self.pcm_worker.as_mut() {
            stopping.extend(worker.request_stop());
        }
        if let Some(worker) = self.dop_worker.as_mut() {
            stopping.extend(worker.request_stop());
        }
    }
}

impl AudioEngine {
    /// Starts (or repositions) playback for `track`.
    ///
    /// `device_index` is an index into `list_output_devices()`; `None` selects the system default.
    /// When `prefer_source_rate` is true the output stream tries to match the source sample rate
    /// (preferring 2 channels and a hi-res format); when false the device's default output
    /// format/rate is preferred.
    ///
    /// For DSD files and `DsdMode::Dop`, the engine first tries a native DoP stream
    /// (24-bit PCM frames at DSD rate / 16 with 0x05/0xFA markers). If the DAC cannot
    /// do that, it falls back to FIR-decoded PCM. A DSD file never fails merely because
    /// DoP was requested but unsupported.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        track: &Track,
        device_index: Option<usize>,
        start_secs: f64,
        volume: f32,
        eq: EqSettings,
        prefer_source_rate: bool,
        playing: bool,
        dsd_mode: DsdMode,
        dsd_pcm_ratio: DsdPcmRatio,
    ) -> Result<Self, String> {
        // Compatibility wrapper for the old API/tests: map the linear volume
        // to dB and keep the default settings otherwise.
        let mut settings = AudioSettings::default();
        settings.eq = eq;
        settings.dsd_mode = dsd_mode;
        settings.dsd_pcm_ratio = dsd_pcm_ratio;
        settings.output_format.rate_policy = if prefer_source_rate {
            OutputRatePolicy::SourceRate
        } else {
            OutputRatePolicy::DeviceDefault
        };
        let vol = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        settings.volume.muted = vol <= 0.0001;
        settings.volume.level_db = if vol > 1e-6 {
            (20.0 * vol.log10()).clamp(-60.0, 0.0)
        } else {
            -60.0
        };
        settings.volume.startup_db = settings.volume.level_db;
        settings.volume.protection = false;
        let selected = device_index
            .map(|i| {
                super::list_output_devices()
                    .into_iter()
                    .nth(i)
                    .ok_or_else(|| "Устройство недоступно".to_string())
            })
            .transpose()?;
        Self::start_with_settings(
            track,
            selected.as_ref(),
            start_secs,
            &settings,
            playing,
            0.0,
        )
    }

    /// Starts playback with the full persistent audio settings and an optional
    /// R128 leveling gain computed for the current track/album.
    pub fn start_with_settings(
        track: &Track,
        selected: Option<&super::OutputDevice>,
        start_secs: f64,
        settings: &AudioSettings,
        playing: bool,
        leveling_gain_db: f64,
    ) -> Result<Self, String> {
        let open = |device: Option<&super::OutputDevice>| {
            Self::start_on(
                track,
                device,
                start_secs,
                settings,
                playing,
                leveling_gain_db,
            )
        };
        let result = open(selected);
        match (selected, result) {
            (Some(d), Err(reason)) if d.path == super::OutputPath::WasapiExclusive => {
                let shared = d
                    .wasapi_variant(super::OutputPath::WasapiShared)
                    .ok_or_else(|| reason.clone())?;
                let mut engine = open(Some(&shared))
                    .map_err(|e| format!("WASAPI exclusive: {reason}. Shared: {e}"))?;
                engine.info.path_fallback = Some(reason);
                Ok(engine)
            }
            (Some(d), Err(reason)) if d.path == super::OutputPath::CoreAudioHog => {
                let shared = d
                    .coreaudio_variant(super::OutputPath::CoreAudioShared)
                    .ok_or_else(|| reason.clone())?;
                let mut engine = open(Some(&shared))
                    .map_err(|e| format!("CoreAudio hog: {reason}. Shared: {e}"))?;
                engine.info.path_fallback = Some(reason);
                Ok(engine)
            }
            (_, result) => result,
        }
    }

    pub(crate) fn waiting_for_storage(&self) -> bool {
        match &self.backend {
            EngineBackend::Pcm(shared) => shared.storage_wait.load(Ordering::Relaxed),
            EngineBackend::NativeDsd(shared) => shared.waiting.load(Ordering::Relaxed),
            EngineBackend::Dop(_) => false,
        }
    }

    pub fn stream_failure(&self) -> Option<String> {
        if let Some(err) = self.stream.failure() {
            return Some(err);
        }
        match &self.backend {
            EngineBackend::Pcm(shared) => shared.device_error(),
            EngineBackend::Dop(shared) => shared.device_error(),
            EngineBackend::NativeDsd(shared) => shared.error.get(),
        }
    }

    pub(crate) fn decoder_error(&self) -> Option<String> {
        match &self.backend {
            EngineBackend::Pcm(shared) => shared.decoder_error(),
            EngineBackend::Dop(shared) => shared.decoder_error(),
            EngineBackend::NativeDsd(_) => None,
        }
    }

    pub(crate) fn prepare_next(
        &self,
        track: &Track,
        settings: &AudioSettings,
        leveling_gain_db: f64,
    ) -> Result<(), String> {
        match &self.backend {
            EngineBackend::Pcm(shared) => {
                shared.prepare_next(track, settings, leveling_gain_db);
                Ok(())
            }
            EngineBackend::Dop(shared) => {
                if track.is_dsd() && !track.is_segment() {
                    shared.prepare_next(track);
                    Ok(())
                } else {
                    Err("gapless: DoP requires a whole DSD track".into())
                }
            }
            EngineBackend::NativeDsd(_) => {
                Err("gapless: Native DSD next track is not supported".into())
            }
        }
    }

    pub(crate) fn cancel_prepared_next(&self) {
        match &self.backend {
            EngineBackend::Pcm(shared) => shared.cancel_prepared_next(),
            EngineBackend::Dop(shared) => shared.cancel_prepared_next(),
            EngineBackend::NativeDsd(_) => {}
        }
    }

    pub(crate) fn take_prepare_error(&self) -> Option<String> {
        match &self.backend {
            EngineBackend::Pcm(shared) => shared.take_prepare_error(),
            EngineBackend::Dop(shared) => shared.take_prepare_error(),
            EngineBackend::NativeDsd(_) => None,
        }
    }

    pub(crate) fn take_track_transition(&self) -> u64 {
        match &self.backend {
            EngineBackend::Pcm(shared) => shared.take_track_transitions(),
            EngineBackend::Dop(shared) => shared.take_track_transitions(),
            EngineBackend::NativeDsd(_) => 0,
        }
    }

    pub(crate) fn set_duration(&mut self, duration: f64) {
        if duration.is_finite() && duration > 0.0 {
            self.duration = duration;
        } else {
            self.duration = 0.0;
        }
    }

    fn start_on(
        track: &Track,
        selected: Option<&super::OutputDevice>,
        start_secs: f64,
        settings: &AudioSettings,
        playing: bool,
        leveling_gain_db: f64,
    ) -> Result<Self, String> {
        {
            let mut stopping = STOPPING.lock().unwrap_or_else(|e| e.into_inner());
            retire_workers(&mut stopping);
            if stopping_limits_start(stopping.len(), track) {
                return Err(crate::i18n::t("audio.waiting_for_reads").to_owned());
            }
        }
        let leveling_gain_db = if leveling_gain_db.is_finite() {
            leveling_gain_db.clamp(-36.0, 24.0)
        } else {
            0.0
        };
        let (device, raw_name, pcm_id, output_path) = resolve_device(selected)?;
        let device_name = host_display_name(output_path, &raw_name);

        let processing_requested =
            settings.dsp_active() || leveling_gain_db.abs() > 0.01 || settings.volume_active();

        // DSD attempt order: Native (ALSA hw DSD_U32_BE) → DoP → PCM.
        let mut fallback_notes: Vec<String> = Vec::new();
        let wants_native = settings.dsd_mode == DsdMode::Native;
        let wants_dop = matches!(settings.dsd_mode, DsdMode::Dop | DsdMode::Native);
        if track.is_dsd() && wants_native {
            if processing_requested && settings.dop_dsp_policy == DopDspPolicy::AutoPcm {
                fallback_notes.push(format!(
                    "Native DSD: {}",
                    crate::i18n::t("error.dop_dsp_active")
                ));
            } else if let Some(path) = track.path.as_deref() {
                if output_path != OutputPath::AlsaHw || !pcm_id.starts_with("hw:") {
                    fallback_notes
                        .push("Native DSD: нужен ALSA hw: (не микшер и не системный вывод)".into());
                } else {
                    // Use the scan for negotiation. The reader validates the actual
                    // stream before any payload reaches the device.
                    let dsd_rate = track.sample_rate;
                    if track.channels != 2 || DsdRate::from_native_hz(dsd_rate).is_none() {
                        fallback_notes.push(format!(
                            "Native DSD: нужен стерео DSD с известной частотой ({dsd_rate} Гц)"
                        ));
                    } else {
                        let word_rate = dsd_rate / 32;
                        let duration = track.duration.max(0.0);
                        let start = clamp_start_secs(start_secs, duration);
                        let start_word = (start * word_rate as f64).floor() as u64;
                        let muted = settings.volume.muted
                            || (settings.volume.mode == super::types::VolumeMode::Internal
                                && settings.volume.level_db <= -59.9);
                        let mut state = NativeDsdShared::new(start_word, muted);
                        if track.is_segment() {
                            state = state.with_segment(track.start_secs, duration, word_rate);
                        }
                        let shared = Arc::new(state);
                        match build_native_dsd_output(
                            &pcm_id,
                            word_rate,
                            shared.clone(),
                            path.to_owned(),
                        ) {
                            Ok(handle) => {
                                shared.playing.store(playing, Ordering::Relaxed);
                                let info = OutputInfo {
                                    device_name: device_name.clone(),
                                    sample_rate: word_rate,
                                    channels: 2,
                                    format_label: "Native DSD · DSD_U32_BE".into(),
                                    format_bits: 32,
                                    source_rate: dsd_rate,
                                    source_bit_depth: 1,
                                    resampled: false,
                                    bit_perfect: true,
                                    dop_active: false,
                                    native_dsd_active: true,
                                    mp3_enhance_active: false,
                                    path: output_path,
                                    path_fallback: None,
                                    integer_format: true,
                                };
                                return Ok(Self {
                                    backend: EngineBackend::NativeDsd(shared),
                                    stream: output_stream::OutputStream::NativeDsd(handle),
                                    pcm_worker: None,
                                    dop_worker: None,
                                    info,
                                    duration,
                                    dop_fallback: None,
                                    settings: settings.clone(),
                                    leveling_gain_db,
                                    source_exact_bits: None,
                                    trace: None,
                                    mp3_bitrate_kbps: None,
                                });
                            }
                            Err(err) => {
                                fallback_notes.push(format!("Native DSD: {err}"));
                            }
                        }
                    }
                }
            } else {
                fallback_notes.push(format!(
                    "Native DSD: {}",
                    crate::i18n::t("error.dop_no_dsd_file")
                ));
            }
        }

        // DoP is a bit-exact DSD carrier. With active DSP/volume we either
        // fall back to DSD→PCM (AutoPcm policy) or keep DoP and bypass DSP.
        let mut dop_error: Option<String> = None;
        let dop_allowed = wants_dop
            && track.is_dsd()
            && !track.is_segment()
            && !(processing_requested && settings.dop_dsp_policy == DopDspPolicy::AutoPcm);
        if !dop_allowed
            && wants_dop
            && track.is_dsd()
            && processing_requested
            && settings.dop_dsp_policy == DopDspPolicy::AutoPcm
        {
            dop_error = Some(crate::i18n::t("error.dop_dsp_active").to_string());
        }
        if dop_allowed {
            match (track.path.as_deref(), output_path.dop_error()) {
                (None, _) => {
                    dop_error = Some(crate::i18n::t("error.dop_no_dsd_file").to_string());
                }
                (Some(_), Some(reason)) => dop_error = Some(reason.to_owned()),
                (Some(path), None) => match DsdDopSource::open(path) {
                    Err(err) => dop_error = Some(err),
                    Ok(mut source) => {
                        let dsd_rate = source.dsd_rate;
                        let dop_rate = source.sample_rate;
                        match Plan::choose(
                            &device,
                            selected,
                            dop_rate,
                            &settings.output_format,
                            true,
                        ) {
                            Err(err) => dop_error = Some(err),
                            Ok(plan) => {
                                let raw_duration = source.duration;
                                let duration = if raw_duration.is_finite() && raw_duration > 0.0 {
                                    raw_duration
                                } else if track.duration.is_finite() && track.duration > 0.0 {
                                    track.duration
                                } else {
                                    0.0
                                };
                                let start = clamp_start_secs(start_secs, duration);
                                source.seek(start);
                                let start_frame = (start * dop_rate as f64).floor() as u64;
                                let doped_volume = settings.volume.muted
                                    || (settings.volume.mode == super::types::VolumeMode::Internal
                                        && settings.volume.level_db <= -59.9);
                                let commands = Arc::new(Mutex::new(DopCommands::default()));
                                let buffer_mb = settings.readahead_mb_clamped();
                                let (producer, consumer) = new_dop_ring(dop_rate, buffer_mb);
                                let shared = Arc::new(DopShared::new(
                                    start_frame,
                                    doped_volume,
                                    commands.clone(),
                                    consumer,
                                ));
                                let backend = EngineBackend::Dop(shared.clone());
                                match plan.start(&device, &backend, false) {
                                    Ok((stream, _)) => {
                                        match spawn_dop_worker(
                                            Box::new(source),
                                            producer,
                                            shared.clone(),
                                            commands,
                                            dop_rate,
                                        ) {
                                            Ok(dop_worker) => {
                                                shared.playing.store(playing, Ordering::Relaxed);
                                                let info = OutputInfo {
                                                    device_name: device_name.clone(),
                                                    sample_rate: dop_rate,
                                                    channels: 2,
                                                    format_label: crate::i18n::t(
                                                        "common.dop_24bit",
                                                    )
                                                    .to_string(),
                                                    format_bits: 24,
                                                    source_rate: dsd_rate,
                                                    source_bit_depth: 1,
                                                    resampled: false,
                                                    bit_perfect: !processing_requested
                                                        || settings.dop_dsp_policy
                                                            == DopDspPolicy::BlockDsp,
                                                    dop_active: true,
                                                    native_dsd_active: false,
                                                    mp3_enhance_active: false,
                                                    path: output_path,
                                                    path_fallback: None,
                                                    integer_format: true,
                                                };
                                                return Ok(Self {
                                                    backend,
                                                    stream,
                                                    pcm_worker: None,
                                                    dop_worker: Some(dop_worker),
                                                    info,
                                                    duration,
                                                    dop_fallback: None,
                                                    settings: settings.clone(),
                                                    leveling_gain_db,
                                                    source_exact_bits: None,
                                                    trace: None,
                                                    mp3_bitrate_kbps: None,
                                                });
                                            }
                                            Err(err) => dop_error = Some(err),
                                        }
                                    }
                                    Err(err) => dop_error = Some(err),
                                }
                            }
                        }
                    }
                },
            }
        }
        if let Some(err) = dop_error {
            fallback_notes.push(format!("DoP: {err}"));
        }
        let dop_fallback = (!fallback_notes.is_empty()).then(|| fallback_notes.join("; "));

        let raw = open_raw_source(track, settings)?;

        let source_rate = raw.sample_rate().max(1);
        let source_exact_bits = raw.exact_bits();
        let raw_duration = raw.duration();
        let duration = if raw_duration.is_finite() && raw_duration > 0.0 {
            raw_duration
        } else if track.duration.is_finite() && track.duration > 0.0 {
            track.duration
        } else {
            0.0
        };

        let plan = Plan::choose(
            &device,
            selected,
            source_rate,
            &settings.output_format,
            false,
        )
        .map_err(|err| match &dop_fallback {
            Some(reason) => format!("{reason}; PCM: {err}"),
            None => err,
        })?;
        let (out_rate, out_channels) = plan.layout();
        let start = clamp_start_secs(start_secs, duration);
        let mut player = SourcePlayer::with_audio(raw, out_rate, settings, start);
        let inline_mp3 = track.is_mp3() && settings.mp3_enhance.enabled;
        let mp3_bitrate = if inline_mp3 {
            let b = track.bitrate_kbps.min(u16::MAX as u32) as u16;
            player.set_mp3_enhancer(settings.mp3_enhance, b, out_rate);
            Some(b)
        } else {
            None
        };
        let mp3_enhance_active =
            mp3_bitrate.is_some_and(|b| settings.mp3_enhance.active_for(b, out_rate));
        // For MP3 the final volume must run before the look-ahead limiter, so
        // SourcePlayer owns output gain and the callback stays at unity.
        if !inline_mp3 {
            player.defer_output_gain();
        }
        player.set_volume_now(settings.volume_linear() as f64);
        player.set_leveling_gain_db(leveling_gain_db);

        let source_bit_depth = track.bit_depth;
        let resampled = out_rate != source_rate;
        let commands = Arc::new(Mutex::new(RenderCommands::default()));
        // Each attempt owns a fresh consumer: building a CPAL stream moves
        // the consumer into its callback even when the device rejects it.
        let open = |plan: Plan, period: usize| {
            let (producer, consumer) = new_ring(out_rate, period);
            let shared = Arc::new(EngineShared::from_player(
                &player,
                settings.volume_linear(),
                settings.volume.clip_protection,
                commands.clone(),
                consumer,
            ));
            shared.set_inline_output_gain(inline_mp3);
            let backend = EngineBackend::Pcm(shared.clone());
            let (stream, format) = plan.start(&device, &backend, settings.output_format.dither)?;
            Ok::<_, String>((producer, shared, backend, stream, format))
        };
        // Only direct ALSA should request a device period. Never change the
        // CoreAudio device's global buffer size or an ASIO driver's settings.
        #[cfg(target_os = "linux")]
        let fixed = if let (OutputPath::AlsaHw, Plan::Cpal(config, format)) = (output_path, &plan) {
            let mut config = config.clone();
            config.buffer_size = cpal::BufferSize::Fixed(pcm::alsa_period(out_rate));
            Some(Plan::Cpal(config, *format))
        } else {
            None
        };
        #[cfg(not(target_os = "linux"))]
        let fixed: Option<Plan> = None;
        let mut selected = fixed.unwrap_or_else(|| plan.clone());
        let mut reserve = 0;
        let (producer, shared, backend, stream, sample_format) = loop {
            let result = match open(selected.clone(), reserve) {
                Ok(result) => result,
                Err(_)
                    if reserve == 0
                        && matches!(&selected,Plan::Cpal(c,_) if matches!(c.buffer_size,cpal::BufferSize::Fixed(_))) =>
                {
                    selected = plan.clone();
                    open(selected.clone(), reserve)?
                }
                Err(e) => return Err(e),
            };
            let actual = result.3.pcm_period()? as usize;
            let capacity = result.0.buffer().capacity();
            if !(1..=65536).contains(&actual) {
                return Err(format!("{output_path:?}: invalid PCM period {actual}"));
            }
            if actual * 2 <= capacity {
                if std::env::var("SHOAL_PCM_TRACE").as_deref() == Ok("1") {
                    let event =
                        if matches!(output_path, OutputPath::AlsaHw | OutputPath::AlsaPlugin) {
                            "alsa_config"
                        } else {
                            "pcm_config"
                        };
                    crate::diagnostics::pcm_trace(&format!(
                        "shoal-pcm event={event} path={output_path:?} rate={out_rate} period_frames={actual} ring_frames={capacity}"
                    ));
                }
                break result;
            }
            if reserve != 0 {
                return Err(format!(
                    "{output_path:?}: PCM period {actual} exceeds queue reserve {capacity}"
                ));
            }
            // Release exclusive ownership before the single retry.
            drop(result);
            reserve = actual;
        };
        let pcm_worker = spawn_worker(
            player,
            producer,
            shared.clone(),
            commands,
            out_rate,
            exact_output_bits(sample_format),
        )?;
        let (format_label, format_bits) = format_info(sample_format);
        let integer_format = is_integer_format(sample_format);
        let info = OutputInfo {
            device_name,
            sample_rate: out_rate,
            channels: out_channels,
            format_label,
            format_bits,
            source_rate,
            source_bit_depth,
            resampled,
            bit_perfect: bit_perfect_flag(
                resampled,
                settings,
                leveling_gain_db,
                format_bits,
                source_exact_bits,
                output_path.is_direct(),
                integer_format,
                mp3_enhance_active,
            ),
            dop_active: false,
            native_dsd_active: false,
            mp3_enhance_active,
            path: output_path,
            path_fallback: None,
            integer_format,
        };

        shared.playing.store(playing, Ordering::Relaxed);

        Ok(Self {
            backend,
            stream,
            trace: diagnostics::Trace::start(track, &info, settings),
            pcm_worker: Some(pcm_worker),
            dop_worker: None,
            info,
            duration,
            dop_fallback,
            settings: settings.clone(),
            leveling_gain_db,
            source_exact_bits,
            mp3_bitrate_kbps: mp3_bitrate,
        })
    }

    pub fn position_secs(&self) -> f64 {
        match &self.backend {
            EngineBackend::Pcm(shared) => {
                let pos = f64::from_bits(shared.position.load(Ordering::Relaxed));
                if pos.is_finite() {
                    if self.duration > 0.0 {
                        pos.clamp(0.0, self.duration)
                    } else {
                        pos.max(0.0)
                    }
                } else {
                    0.0
                }
            }
            EngineBackend::Dop(shared) => {
                let frames = shared.frames.load(Ordering::Relaxed) as f64;
                let rate = self.info.sample_rate.max(1) as f64;
                let pos = frames / rate;
                if pos.is_finite() {
                    if self.duration > 0.0 {
                        pos.min(self.duration)
                    } else {
                        pos.max(0.0)
                    }
                } else {
                    0.0
                }
            }
            EngineBackend::NativeDsd(shared) => {
                let frames = shared.frames.load(Ordering::Relaxed) as f64;
                let rate = self.info.sample_rate.max(1) as f64;
                let pos = frames / rate;
                if pos.is_finite() {
                    if self.duration > 0.0 {
                        pos.min(self.duration)
                    } else {
                        pos.max(0.0)
                    }
                } else {
                    0.0
                }
            }
        }
    }

    pub(crate) fn pcm_stats(&self) -> Option<EngineStats> {
        match &self.backend {
            EngineBackend::Pcm(shared) => Some(shared.stats()),
            EngineBackend::Dop(_) | EngineBackend::NativeDsd(_) => None,
        }
    }
    pub fn is_finished(&self) -> bool {
        match &self.backend {
            EngineBackend::Pcm(shared) => shared.finished.load(Ordering::Relaxed),
            EngineBackend::Dop(shared) => shared.finished.load(Ordering::Relaxed),
            EngineBackend::NativeDsd(shared) => shared.finished.load(Ordering::Relaxed),
        }
    }

    pub fn set_playing(&self, playing: bool) {
        match &self.backend {
            EngineBackend::Pcm(shared) => {
                shared.playing.store(playing, Ordering::Relaxed);
            }
            EngineBackend::Dop(shared) => {
                shared.playing.store(playing, Ordering::Relaxed);
            }
            EngineBackend::NativeDsd(shared) => {
                shared.playing.store(playing, Ordering::Relaxed);
            }
        }
    }

    pub fn set_volume(&self, volume: f32) {
        // DoP is a bit-exact DSD carrier: level must be controlled by the DAC.
        // Only full mute is handled here (by pausing the DSD source and sending
        // the idle DoP pattern).
        let clamped = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        match &self.backend {
            EngineBackend::Pcm(shared) => {
                shared.set_volume_linear(clamped);
            }
            EngineBackend::Dop(shared) => {
                shared.muted.store(clamped <= 0.0001, Ordering::Relaxed);
            }
            EngineBackend::NativeDsd(shared) => {
                shared.muted.store(clamped <= 0.0001, Ordering::Relaxed);
            }
        }
    }

    pub fn seek(&self, secs: f64) {
        let target = if secs.is_finite() {
            if self.duration > 0.0 {
                secs.clamp(0.0, self.duration)
            } else {
                secs.max(0.0)
            }
        } else {
            0.0
        };
        match &self.backend {
            EngineBackend::Pcm(shared) => {
                shared.request_seek(target);
            }
            EngineBackend::Dop(shared) => {
                shared.request_seek(target, self.info.sample_rate.max(1));
            }
            EngineBackend::NativeDsd(shared) => {
                shared.request_seek(target, self.info.sample_rate.max(1));
            }
        }
    }

    pub fn set_eq(&mut self, eq: EqSettings) {
        self.settings.eq = eq;
        if let EngineBackend::Pcm(shared) = &self.backend {
            shared.update_eq(eq);
            self.refresh_bit_perfect();
        }
    }

    pub(crate) fn set_audio_settings(&mut self, settings: &AudioSettings) {
        self.settings = settings.clone();
        match &self.backend {
            EngineBackend::Pcm(shared) => {
                shared.update_audio_settings(settings);
                self.info.mp3_enhance_active = self
                    .mp3_bitrate_kbps
                    .is_some_and(|b| settings.mp3_enhance.active_for(b, self.info.sample_rate));
                self.refresh_bit_perfect();
            }
            EngineBackend::Dop(shared) => {
                let mute = settings.volume.muted
                    || (settings.volume.mode == super::types::VolumeMode::Internal
                        && settings.volume.level_db <= -59.9);
                shared.muted.store(mute, Ordering::Relaxed);
            }
            EngineBackend::NativeDsd(shared) => {
                let mute = settings.volume.muted
                    || (settings.volume.mode == super::types::VolumeMode::Internal
                        && settings.volume.level_db <= -59.9);
                shared.muted.store(mute, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn set_leveling_gain_db(&mut self, gain_db: f64) {
        self.leveling_gain_db = if gain_db.is_finite() {
            gain_db.clamp(-36.0, 24.0)
        } else {
            0.0
        };
        if let EngineBackend::Pcm(shared) = &self.backend {
            shared.update_leveling_gain_db(self.leveling_gain_db);
            self.refresh_bit_perfect();
        }
    }

    pub(crate) fn peak_levels(&self) -> (f32, f32, bool) {
        match &self.backend {
            EngineBackend::Pcm(shared) => (
                f32::from_bits(shared.peak_l_bits.load(Ordering::Relaxed)),
                f32::from_bits(shared.peak_r_bits.load(Ordering::Relaxed)),
                shared.clip_flag.load(Ordering::Relaxed),
            ),
            EngineBackend::Dop(_) | EngineBackend::NativeDsd(_) => (0.0, 0.0, false),
        }
    }

    pub(crate) fn md5_status(&self) -> Md5Status {
        match &self.backend {
            EngineBackend::Pcm(shared) => match shared.md5.load(Ordering::Relaxed) {
                1 => Md5Status::Verified,
                2 => Md5Status::Mismatch,
                _ => Md5Status::NotVerified,
            },
            EngineBackend::Dop(_) | EngineBackend::NativeDsd(_) => Md5Status::NotVerified,
        }
    }

    pub(crate) fn clear_clip(&self) {
        if let EngineBackend::Pcm(shared) = &self.backend {
            shared.clip_flag.store(false, Ordering::Relaxed);
        }
    }

    fn refresh_bit_perfect(&mut self) {
        self.info.bit_perfect = bit_perfect_flag(
            self.info.resampled,
            &self.settings,
            self.leveling_gain_db,
            self.info.format_bits,
            self.source_exact_bits,
            self.info.path.is_direct(),
            self.info.integer_format,
            self.info.mp3_enhance_active,
        );
    }

    pub fn info(&self) -> &OutputInfo {
        &self.info
    }

    /// When DoP was requested for a DSD track but playback fell back to PCM,
    /// returns the concrete reason (unsupported device, rate, format, etc.).
    pub fn dop_fallback(&self) -> Option<&str> {
        self.dop_fallback.as_deref()
    }

    pub fn dsd_fallback(&self) -> Option<&str> {
        self.dop_fallback.as_deref()
    }
}

pub(super) fn open_raw_source(
    track: &Track,
    settings: &AudioSettings,
) -> Result<Box<dyn RawSource>, String> {
    let source_duration_hint = if track.is_cue_track() {
        track.start_secs.max(0.0) + track.duration.max(0.0)
    } else {
        track.duration
    };
    let is_dsd_path = track
        .path
        .as_deref()
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("dsf") || e.eq_ignore_ascii_case("dff"))
        .unwrap_or(false);
    let is_wavpack_path = track
        .path
        .as_deref()
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("wv"))
        .unwrap_or(false);
    let is_alac_container_path = track
        .path
        .as_deref()
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "m4a" | "mp4" | "m4b" | "caf" | "alac"
            )
        })
        .unwrap_or(false);
    let is_aiff_path = track
        .path
        .as_deref()
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "aiff" | "aif" | "aifc"))
        .unwrap_or(false);
    let is_flac_path = track
        .path
        .as_deref()
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("flac"))
        .unwrap_or(false);
    let is_wav_path = track
        .path
        .as_deref()
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "wav" | "wave" | "rf64" | "bwf" | "bw64" | "w64"
            )
        })
        .unwrap_or(false);
    let raw: Box<dyn RawSource> = match track.path.as_ref() {
        None => Box::new(SynthRawSource::new(track)),
        Some(_) if track.is_demo => Box::new(SynthRawSource::new(track)),
        Some(path) if is_dsd_path => {
            let raw = DsdRawSource::open(path, settings.dsd_pcm_ratio)?;
            Box::new(Prefetch::new(Box::new(raw))?)
        }
        Some(path) if is_wavpack_path => {
            let source = WavPackRawSource::open_with_ratio(path, settings.dsd_pcm_ratio)?;
            if matches!(source, WavPackRawSource::Dsd(_)) {
                Box::new(Prefetch::new(Box::new(source))?)
            } else {
                Box::new(source)
            }
        }
        Some(path)
            if is_flac_path
                && track.sample_rate > 0
                && matches!(track.channels, 1 | 2)
                && (4..=32).contains(&track.bit_depth)
                && crate::model::is_remote_or_fuse_path(path) =>
        {
            Box::new(network_flac::NetworkFlac::open(
                path.clone(),
                track.sample_rate,
                track.bit_depth,
                source_duration_hint,
            )?)
        }
        Some(path) if is_flac_path => Box::new(FlacRawSource::open(path)?),
        Some(path) if is_aiff_path => Box::new(AiffRawSource::open(path)?),
        Some(path) if is_alac_container_path => match AlacRawSource::open(path) {
            Ok(source) => Box::new(source),
            Err(_) => Box::new(SymphoniaRawSource::open(
                path,
                source_duration_hint,
                track.sample_rate,
            )?),
        },
        Some(path) if is_wav_path => match WavRawSource::open(path) {
            Ok(source) => Box::new(source),
            Err(_) => Box::new(SymphoniaRawSource::open(
                path,
                source_duration_hint,
                track.sample_rate,
            )?),
        },
        Some(path) => Box::new(SymphoniaRawSource::open(
            path,
            source_duration_hint,
            track.sample_rate,
        )?),
    };
    if track.is_cue_track() {
        Ok(Box::new(SegmentRawSource::new(
            raw,
            track.start_secs,
            track.duration,
        )?))
    } else {
        Ok(raw)
    }
}

fn clamp_start_secs(start_secs: f64, duration: f64) -> f64 {
    let dur = if duration.is_finite() && duration > 0.0 {
        duration
    } else {
        0.0
    };
    let max_start = (dur - 0.05).max(0.0);
    if start_secs.is_finite() {
        start_secs.clamp(0.0, max_start)
    } else {
        0.0
    }
}

fn is_integer_format(format: SampleFormat) -> bool {
    !matches!(format, SampleFormat::F32 | SampleFormat::F64)
}

pub(crate) fn bit_perfect_flag(
    resampled: bool,
    settings: &AudioSettings,
    leveling_gain_db: f64,
    format_bits: u8,
    source_exact_bits: Option<u8>,
    direct: bool,
    integer_format: bool,
    mp3_enhance_active: bool,
) -> bool {
    !resampled
        && !settings.dsp_active()
        && !settings.volume_active()
        && leveling_gain_db.abs() < 0.01
        && source_exact_bits.is_some_and(|bits| bits > 0 && bits <= format_bits)
        && direct
        && integer_format
        && !mp3_enhance_active
}

// Silence unused import warning when compiling without the legacy start()
// wrapper in downstream refactors.
#[allow(dead_code)]
fn _legacy_settings_marker(_: OutputFormatSettings, _: VolumeSettings) {}

// Generations are published in increasing order by a single producer.
// Search both slices of the ring, then publish the new head only once.
// A newer seek may already be queued while this callback is running.
fn discard_stale<T: Copy>(
    consumer: &mut rtrb::Consumer<T>,
    generation: u64,
    seq: impl Fn(&T) -> u64,
) {
    if !matches!(consumer.peek(),Ok(f) if seq(f)<generation) {
        return;
    }
    let count = consumer.slots();
    if let Ok(chunk) = consumer.read_chunk(count) {
        let (a, b) = chunk.as_slices();
        let mut n = a.partition_point(|f| seq(f) < generation);
        if n == a.len() {
            n += b.partition_point(|f| seq(f) < generation);
        }
        chunk.commit(n);
    }
}

#[test]
fn stale_seek_frames_across_wrap_preserve_later_generation() {
    let (mut tx, mut rx) = rtrb::RingBuffer::new(6);
    for _ in 0..5 {
        tx.push(0u64).unwrap();
    }
    for _ in 0..4 {
        rx.pop().unwrap();
    }
    for seq in [1, 1, 2, 2, 3] {
        tx.push(seq).unwrap();
    }
    discard_stale(&mut rx, 2, |s| *s);
    assert_eq!(rx.slots(), 3);
    assert_eq!(rx.pop(), Ok(2));
    discard_stale(&mut rx, 2, |s| *s);
    assert_eq!(rx.pop(), Ok(2));
    assert_eq!(rx.pop(), Ok(3));
}

#[test]
fn pending_read_does_not_block_retirement() {
    let (release, wait) = std::sync::mpsc::channel();
    let mut stopping = vec![std::thread::spawn(move || {
        let _ = wait.recv_timeout(std::time::Duration::from_secs(5));
    })];
    retire_workers(&mut stopping);
    assert_eq!(stopping.len(), 1);
    release.send(()).unwrap();
    stopping.pop().unwrap().join().unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track_with_path(path: &str) -> Track {
        Track {
            id: 1,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            genre: String::new(),
            year: 0,
            track_no: 0,
            duration: 1.0,
            sample_rate: 44_100,
            bit_depth: 16,
            channels: 2,
            format: "FLAC".into(),
            lossless: None,
            bitrate_kbps: 0,
            path: Some(std::path::PathBuf::from(path)),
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
    fn stuck_remote_reads_do_not_block_local_playback() {
        let remote = track_with_path("smb://nas/music/a.flac");
        let local = track_with_path("/music/a.flac");
        assert!(stopping_limits_start(MAX_STOPPING, &remote));
        assert!(!stopping_limits_start(MAX_STOPPING - 1, &remote));
        assert!(!stopping_limits_start(MAX_STOPPING, &local));
        let mut no_path = track_with_path("unused");
        no_path.path = None;
        assert!(!stopping_limits_start(MAX_STOPPING, &no_path));
    }
}
