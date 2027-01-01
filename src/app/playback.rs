use super::*;
use crate::audio::{OutputInfo, OutputPath};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NextChoice {
    id: u64,
    rng_after: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PreparedNext {
    id: u64,
    for_current: Option<u64>,
    rng_after: u64,
}

const GAPLESS_PREPARE_LEAD_SECS: f64 = 1.5;

fn decoded_source_rate(track: &Track, settings: &AudioSettings) -> u32 {
    if track.is_dsd() {
        (track.sample_rate / settings.dsd_pcm_ratio.decimation()).max(1)
    } else {
        track.sample_rate.max(1)
    }
}

/// Whether the next queue item can share the current output callback/stream.
/// Mixed-format folders must classify each transition: different source rates,
/// DoP-only stereo DSD or PCM↔DoP go through the reopen fallback instead.
fn gapless_track_compatible(
    info: &OutputInfo,
    current: &Track,
    next: &Track,
    settings: &AudioSettings,
) -> bool {
    // The experimental MP3 enhancer is per-track (bitrate/cutoff/state) and
    // must never leak across a gapless boundary in either direction.
    if settings.mp3_enhance.enabled && (current.is_mp3() || next.is_mp3()) {
        return false;
    }
    let current_source_rate = info.source_rate.max(1);
    if info.dop_active {
        !next.is_segment()
            && next.is_dsd()
            && matches!(next.channels, 0 | 2)
            && next.sample_rate == current_source_rate
    } else {
        decoded_source_rate(next, settings) == current_source_rate
    }
}

fn advance_rng(mut state: u64) -> u64 {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    state
}

fn next_random_index(state: u64, n: usize) -> (usize, u64) {
    let next = advance_rng(state);
    ((next % n.max(1) as u64) as usize, next)
}

#[allow(clippy::too_many_arguments)]
fn next_queue_choice(
    queue: &[u64],
    current_id: Option<u64>,
    queue_pos: usize,
    mode: PlaybackMode,
    rng_state: u64,
    auto: bool,
    exists: impl Fn(u64) -> bool,
) -> Option<NextChoice> {
    if auto && mode == PlaybackMode::RepeatOne {
        return current_id.filter(|id| exists(*id)).map(|id| NextChoice {
            id,
            rng_after: rng_state,
        });
    }
    let valid: Vec<u64> = queue.iter().copied().filter(|id| exists(*id)).collect();
    if valid.is_empty() {
        return None;
    }
    if mode == PlaybackMode::Shuffle {
        if valid.len() == 1 {
            return Some(NextChoice {
                id: valid[0],
                rng_after: rng_state,
            });
        }
        let (mut idx, rng_after) = next_random_index(rng_state, valid.len());
        if Some(valid[idx]) == current_id {
            idx = (idx + 1) % valid.len();
        }
        return Some(NextChoice {
            id: valid[idx],
            rng_after,
        });
    }
    let cur_pos = current_id
        .and_then(|current| valid.iter().position(|id| *id == current))
        .unwrap_or(queue_pos.min(valid.len().saturating_sub(1)));
    let next = cur_pos + 1;
    if next < valid.len() {
        Some(NextChoice {
            id: valid[next],
            rng_after: rng_state,
        })
    } else if auto {
        if mode == PlaybackMode::RepeatAll {
            Some(NextChoice {
                id: valid[0],
                rng_after: rng_state,
            })
        } else {
            None
        }
    } else {
        Some(NextChoice {
            id: valid[0],
            rng_after: rng_state,
        })
    }
}

impl ShoalApp {
    // ── Playback orchestration ─────────────────────────────────────────
    pub(crate) fn play_collection(&mut self, ids: &[u64]) {
        let mut valid: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|id| self.library.track(*id).is_some())
            .collect();
        if valid.is_empty() {
            return;
        }
        let first = valid[0];
        self.restore_queue_modes();
        self.play_next.clear();
        self.queue = std::mem::take(&mut valid);
        self.queue_pos = 0;
        self.manual_transition();
        self.start_track(first, 0.0, true);
    }

    pub(crate) fn play_track_in_queue(&mut self, id: u64, queue: Vec<u64>) {
        if self.library.track(id).is_none() {
            return;
        }
        self.restore_queue_modes();
        self.start_in_queue(id, queue);
    }

    pub(super) fn restore_queue_modes(&mut self) {
        if let Some(mode) = self.prior_modes.take() {
            self.mode = mode;
        }
    }

    pub(crate) fn shuffle_collection(&mut self) {
        self.restore_queue_modes();
        self.mode = PlaybackMode::Shuffle;
    }

    pub(crate) fn play_browse_track(&mut self, id: u64, queue: Vec<u64>) {
        if !queue.contains(&id) || self.library.track(id).is_none() {
            return;
        }
        self.prior_modes.get_or_insert(self.mode);
        self.mode = PlaybackMode::RepeatAll;
        self.start_in_queue(id, queue);
    }

    fn start_in_queue(&mut self, id: u64, queue: Vec<u64>) {
        let valid: Vec<u64> = queue
            .into_iter()
            .filter(|q| self.library.track(*q).is_some())
            .collect();
        if self.library.track(id).is_none() {
            return;
        }
        self.play_next.clear();
        if let Some(pos) = valid.iter().position(|q| *q == id) {
            self.queue = valid;
            self.queue_pos = pos;
        } else {
            self.queue = valid;
            self.queue.push(id);
            self.queue_pos = self.queue.len() - 1;
        }
        self.manual_transition();
        self.start_track(id, 0.0, true);
    }

    pub(crate) fn start_track(&mut self, id: u64, start_pos: f64, autoplay: bool) {
        self.cancel_prepared_next();
        self.gapless_engine_armed_for = None;
        self.gapless_prepare_failed_for = None;
        let Some(track) = self.library.track(id).cloned() else {
            return;
        };
        if let Some(pos) = self.queue.iter().position(|q| *q == id) {
            self.queue_pos = pos;
        }
        self.current_id = Some(id);
        self.scrubbing = false;
        let max_pos = (track.duration - 0.05).max(0.0);
        let start_pos = if track.duration > 0.0 {
            start_pos.clamp(0.0, max_pos)
        } else {
            0.0
        };
        self.listening.align(id, start_pos);
        self.position = start_pos;

        if self.screenshot_mode {
            self.engine = None;
            self.engine_error = None;
            self.using_fallback = true;
            self.is_playing = autoplay;
            self.sim_last_tick = Instant::now();
            return;
        }

        let selected = self
            .output_devices
            .get(self.selected_device)
            .filter(|d| !d.host_id.is_empty());
        let wasapi = selected.is_some_and(|d| {
            matches!(
                d.path,
                OutputPath::WasapiShared | OutputPath::WasapiExclusive
            )
        });
        let coreaudio_hog = selected.is_some_and(|d| d.path == OutputPath::CoreAudioHog);
        // Release the previous client before trying to acquire the same endpoint.
        if wasapi
            || coreaudio_hog
            || self.engine.as_ref().is_some_and(|e| {
                matches!(
                    e.info().path,
                    OutputPath::WasapiExclusive | OutputPath::CoreAudioHog | OutputPath::AlsaHw
                )
            })
        {
            self.engine = None;
        }
        let leveling_gain = leveling_gain_db(
            &self.library,
            &track,
            self.audio.leveling.mode,
            self.audio.leveling.target_lufs,
            self.audio.leveling.prevent_clipping,
        );
        let mut result = AudioEngine::start_with_settings(
            &track,
            selected,
            start_pos,
            &self.audio,
            autoplay,
            leveling_gain,
        );
        let mut native_fallback = false;
        let selected_native = selected.is_some_and(OutputDevice::is_direct);
        let dop_requested =
            track.is_dsd() && matches!(self.audio.dsd_mode, DsdMode::Dop | DsdMode::Native);
        // Do not silently move DoP playback onto a system mixer: markers and the
        // exact DoP carrier rate are destroyed there. Only non-DoP playback may
        // fall back to a non-native output.
        if result.is_err() && selected_native && !wasapi && !dop_requested {
            // A native ALSA hw / ASIO device can be busy or exclusive. Fall back
            // to the normal desktop output rather than leaving the user with
            // silent preview mode.
            if let Some(fb) = self.output_devices.iter().position(|d| !d.is_direct()) {
                if let Ok(engine) = AudioEngine::start_with_settings(
                    &track,
                    self.output_devices.get(fb),
                    start_pos,
                    &self.audio,
                    autoplay,
                    leveling_gain,
                ) {
                    result = Ok(engine);
                    self.selected_device = fb;
                    self.audio.native_output = false;
                    self.mark_settings_dirty();
                    native_fallback = true;
                }
            }
        }
        match result {
            Ok(engine) => {
                let dsd_fallback = track.is_dsd()
                    && match self.audio.dsd_mode {
                        DsdMode::Dop => !engine.info().dop_active,
                        DsdMode::Native => !engine.info().native_dsd_active,
                        DsdMode::Pcm => false,
                    };
                let dsd_reason = if dsd_fallback {
                    engine.dsd_fallback().map(ToOwned::to_owned)
                } else {
                    None
                };
                let dop_fallback = dsd_fallback;
                let path_reason = engine.info().path_fallback.clone();
                let info = engine.info().clone();
                if path_reason.is_some() {
                    if let Some(shared) =
                        self.output_devices
                            .get(self.selected_device)
                            .and_then(|d| match d.path {
                                OutputPath::WasapiExclusive => {
                                    d.wasapi_variant(OutputPath::WasapiShared)
                                }
                                OutputPath::CoreAudioHog => {
                                    d.coreaudio_variant(OutputPath::CoreAudioShared)
                                }
                                _ => None,
                            })
                    {
                        if let Some(idx) = self
                            .output_devices
                            .iter()
                            .position(|d| d.key() == shared.key())
                        {
                            self.selected_device = idx;
                            self.audio.native_output = false;
                            self.audio.device_key = shared.key();
                            self.mark_settings_dirty();
                        }
                    }
                }
                crate::diagnostics::log_info(
                    "audio",
                    format!(
                        "output started path={} output_hz={} source_hz={} format={} resampled={} dop={} native_dsd={} mp3_dsp={}",
                        info.path.key(),
                        info.sample_rate,
                        info.source_rate,
                        info.format_label,
                        info.resampled,
                        info.dop_active,
                        info.native_dsd_active,
                        info.mp3_enhance_active
                    ),
                );
                if let Some(reason) = &path_reason {
                    crate::diagnostics::log_warn(
                        "audio",
                        format!("output path fallback: {reason}"),
                    );
                }
                if let Some(reason) = &dsd_reason {
                    crate::diagnostics::log_warn("audio", format!("DSD fallback: {reason}"));
                }
                if native_fallback {
                    crate::diagnostics::log_warn(
                        "audio",
                        "native output unavailable; using system output",
                    );
                }
                self.engine = Some(engine);
                self.engine_error = None;
                self.using_fallback = false;
                self.is_playing = autoplay;
                if let Some(reason) = path_reason {
                    let dsd = if dop_fallback { " DSD → PCM." } else { "" };
                    self.show_toast(
                        format!("{reason}. {}{dsd}", crate::i18n::t("audio.shared_fallback")),
                        ToastKind::Warn,
                    );
                } else if native_fallback {
                    self.show_toast(
                        crate::i18n::t("toast.native_fallback_busy"),
                        ToastKind::Warn,
                    );
                } else if dop_fallback {
                    let msg = match dsd_reason {
                        Some(reason) => {
                            tr!("toast.dop_unavailable_reason", reason = reason)
                        }
                        None => crate::i18n::t("toast.dop_unavailable_generic").to_string(),
                    };
                    self.show_toast(msg, ToastKind::Info);
                }
            }
            Err(err) if wasapi => self.stop_output_error(err),
            Err(err) => {
                crate::diagnostics::log_error("audio", format!("output start failed: {err}"));
                self.engine = None;
                self.engine_error = Some(err);
                self.using_fallback = true;
                self.is_playing = autoplay;
                self.sim_last_tick = Instant::now();
                self.show_toast(
                    crate::i18n::t("toast.audio_device_unavailable"),
                    ToastKind::Warn,
                );
            }
        }
        if self.is_playing && self.engine.is_some() {
            self.maybe_prepare_gapless();
        }
        self.persist_session();
    }

    fn stop_output_error(&mut self, err: String) {
        crate::diagnostics::log_error("audio", format!("output stopped with error: {err}"));
        self.engine = None;
        self.gapless_engine_armed_for = None;
        self.engine_prepared_next = None;
        self.is_playing = false;
        self.using_fallback = false;
        self.engine_error = Some(err.clone());
        self.refresh_output_devices();
        self.show_toast(
            format!("{}. {err}", crate::i18n::t("audio.stopped")),
            ToastKind::Error,
        );
    }

    pub(crate) fn toggle_play(&mut self) {
        if self.current_id.is_none() {
            let first = self
                .queue
                .first()
                .copied()
                .or_else(|| self.library.tracks.first().map(|t| t.id));
            if let Some(id) = first {
                self.start_track(id, 0.0, true);
            }
            return;
        }
        let Some(id) = self.current_id else { return };
        let duration = self.current_track().map(|t| t.duration).unwrap_or(0.0);

        if self.is_playing {
            self.is_playing = false;
            if let Some(engine) = &self.engine {
                engine.set_playing(false);
            }
            self.sim_last_tick = Instant::now();
        } else if self.engine.is_none() && !self.using_fallback {
            self.start_track(id, self.position, true);
        } else {
            if self.using_fallback && duration > 0.0 && self.position >= duration - 0.05 {
                self.position = 0.0;
            }
            self.is_playing = true;
            if let Some(engine) = &self.engine {
                engine.set_playing(true);
            }
            self.sim_last_tick = Instant::now();
        }
    }

    pub(crate) fn seek_current(&mut self, secs: f64) {
        let was_prepared =
            self.engine_prepared_next.is_some() || self.gapless_engine_armed_for.is_some();
        self.cancel_prepared_next();
        self.gapless_prepare_failed_for = None;
        let duration = self.current_track().map(|t| t.duration).unwrap_or(0.0);
        let pos = if duration > 0.0 {
            secs.clamp(0.0, (duration - 0.05).max(0.0))
        } else {
            0.0
        };
        self.listening.seek(pos);
        self.position = pos;
        if was_prepared {
            if let Some(id) = self.current_id {
                let playing = self.is_playing;
                self.start_track(id, pos, playing);
            }
        } else if let Some(engine) = &self.engine {
            engine.seek(pos);
        } else if self.using_fallback {
            self.sim_last_tick = Instant::now();
        }
    }

    pub(crate) fn seek_by(&mut self, delta: f64) {
        self.seek_current(self.position + delta);
    }

    /// Set volume in dB with optional Volume Protection (limits jumps).
    pub(crate) fn set_volume_db(&mut self, target_db: f32) {
        let current = self.audio.volume.level_db;
        let db = self.audio.volume.protected_target(current, target_db);
        self.audio.volume.level_db = db;
        if db > -59.9 {
            self.audio.volume.muted = false;
        }
        if let Some(engine) = &mut self.engine {
            engine.set_audio_settings(&self.audio);
        }
        self.mark_settings_dirty();
    }

    pub(crate) fn set_volume(&mut self, v: f32) {
        let v = if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let db = if v <= 0.0001 { -60.0 } else { 20.0 * v.log10() };
        self.set_volume_db(db);
    }

    pub(crate) fn toggle_mute(&mut self) {
        self.audio.volume.muted = !self.audio.volume.muted;
        if let Some(engine) = &mut self.engine {
            engine.set_audio_settings(&self.audio);
        }
        self.mark_settings_dirty();
    }

    pub(crate) fn cycle_playback_mode(&mut self) {
        self.cancel_prepared_next();
        self.mode = self.mode.next();
    }

    pub(crate) fn toggle_favorite(&mut self, id: u64) {
        let Some(track) = self.library.track(id) else {
            return;
        };
        let favorite = !track.favorite;
        if self.library.set_favorite(id, favorite) {
            self.persist_library();
        }
    }

    pub(crate) fn toggle_favorite_current(&mut self) {
        if let Some(id) = self.current_id {
            self.toggle_favorite(id);
        }
    }

    pub(crate) fn set_prefer_source_rate(&mut self, value: bool) {
        let policy = if value {
            crate::audio::OutputRatePolicy::SourceRate
        } else {
            crate::audio::OutputRatePolicy::DeviceDefault
        };
        if self.audio.output_format.rate_policy == policy {
            return;
        }
        self.audio.output_format.rate_policy = policy;
        self.mark_settings_dirty();
        self.restart_current_if_active();
    }

    pub(crate) fn apply_eq(&mut self) {
        if let Some(engine) = &mut self.engine {
            engine.set_audio_settings(&self.audio);
        }
        self.mark_settings_dirty();
    }

    pub(crate) fn select_device(&mut self, idx: usize) {
        if idx >= self.output_devices.len() || idx == self.selected_device {
            return;
        }
        self.selected_device = idx;
        let device = &self.output_devices[idx];
        self.audio.native_output = device.is_direct();
        self.audio.device_key = device.key();
        if matches!(
            device.path,
            OutputPath::WasapiExclusive | OutputPath::CoreAudioHog
        ) {
            self.show_toast(
                crate::i18n::t("audio.output.exclusive_warning"),
                ToastKind::Warn,
            );
        }
        self.mark_settings_dirty();
        self.restart_current_if_active();
    }

    pub(super) fn restart_current_if_active(&mut self) {
        if self.engine.is_some() || (self.using_fallback && !self.screenshot_mode) {
            if let Some(id) = self.current_id {
                let pos = self.position;
                let playing = self.is_playing;
                self.start_track(id, pos, playing);
            }
        }
    }

    /// Prefer switching modes on the same endpoint over changing devices.
    pub(crate) fn set_native_output(&mut self, direct: bool) {
        if self.audio.native_output == direct {
            return;
        }
        let target = self
            .output_devices
            .iter()
            .enumerate()
            .filter(|(_, d)| d.is_direct() == direct)
            .min_by_key(|(_, d)| {
                let selected = &self.output_devices[self.selected_device];
                let same = d.host_id == selected.host_id && d.interface_id == selected.interface_id;
                (!same, !d.is_default)
            })
            .map(|(idx, _)| idx);
        if let Some(idx) = target {
            self.select_device(idx);
        } else {
            self.show_toast(
                if direct {
                    crate::i18n::t("audio.direct_unavailable")
                } else {
                    crate::i18n::t("audio.shared_unavailable")
                },
                ToastKind::Warn,
            );
        }
    }

    pub(crate) fn set_dsd_mode(&mut self, mode: DsdMode) {
        if mode == self.audio.dsd_mode {
            return;
        }
        self.audio.dsd_mode = mode;
        self.mark_settings_dirty();
        self.restart_current_if_active();
    }

    #[allow(dead_code)]
    pub(crate) fn set_dsd_dop(&mut self, value: bool) {
        self.set_dsd_mode(if value { DsdMode::Dop } else { DsdMode::Pcm });
    }

    pub(crate) fn set_dsd_pcm_ratio(&mut self, ratio: DsdPcmRatio) {
        if ratio == self.audio.dsd_pcm_ratio {
            return;
        }
        self.audio.dsd_pcm_ratio = ratio;
        self.mark_settings_dirty();
        self.restart_current_if_active();
    }

    /// Play a folder and automatically continue into the following folders.
    /// If `from_track` is given, playback starts at that track inside the folder.
    pub(crate) fn play_folder(&mut self, folder: &Path, from_track: Option<u64>) {
        let queue = self.library.folder_playback_queue(folder, from_track);
        if queue.is_empty() {
            return;
        }
        let first = queue[0];
        self.restore_queue_modes();
        self.play_next.clear();
        self.queue = queue;
        self.queue_pos = 0;
        self.manual_transition();
        self.start_track(first, 0.0, true);
    }

    /// Remove a track from the library, playlists, queue and current playback.
    pub(crate) fn remove_track(&mut self, id: u64) {
        self.remove_many(&[id]);
    }
    pub(crate) fn remove_many(&mut self, values: &[u64]) {
        let ids: std::collections::HashSet<_> = values.iter().copied().collect();
        if self.manager.busy() || self.encoding_window.writing.is_some() {
            self.show_toast(crate::i18n::t("cat.busy"), ToastKind::Info);
            return;
        }
        self.cancel_prepared_next();
        if !self.library.remove_many(&ids) {
            return;
        }
        self.library.rebuild_folder_tree();
        for &id in &ids {
            self.cover_cache.remove(id);
            self.tools.selected.remove(&id);
        }
        self.play_next.retain(|id| !ids.contains(id));
        self.tools.anchor = self.tools.anchor.filter(|id| !ids.contains(id));
        let was_current = self.current_id.is_some_and(|id| ids.contains(&id));
        let was_playing = self.is_playing;
        let before = self
            .queue
            .iter()
            .take(self.queue_pos)
            .filter(|id| ids.contains(id))
            .count();
        self.queue_pos = self.queue_pos.saturating_sub(before);
        self.queue.retain(|q| !ids.contains(q));
        if self.queue.is_empty() {
            self.restore_queue_modes();
        }
        if self.queue_pos >= self.queue.len() {
            self.queue_pos = self.queue.len().saturating_sub(1);
        }
        if self
            .selected_playlist
            .is_some_and(|i| i >= self.library.playlists.len())
        {
            self.selected_playlist = None;
        }
        if was_current {
            self.engine = None;
            self.gapless_engine_armed_for = None;
            self.is_playing = false;
            self.position = 0.0;
            self.current_id = self.queue.get(self.queue_pos).copied();
            if let Some(next) = self.current_id {
                if was_playing {
                    self.start_track(next, 0.0, true);
                }
            }
        }
        if self.library.tracks.is_empty() {
            self.current_id = None;
            self.queue.clear();
            self.queue_pos = 0;
            self.engine = None;
            self.is_playing = false;
            self.position = 0.0;
            self.view = View::Folders;
        }
        self.persist_session();
        self.persist_library();
        self.show_toast(crate::i18n::t("toast.track_removed"), ToastKind::Info);
    }

    pub(crate) fn clear_detail_selections(&mut self) {
        self.tools.selected.clear();
        self.tools.anchor = None;
        self.selected_group = None;
        self.selected_album = None;
        self.selected_playlist = None;
        self.selected_smart = None;
        self.selected_folder = None;
    }

    pub(crate) fn random_index(&mut self, n: usize) -> usize {
        let (idx, next) = next_random_index(self.rng_state, n);
        self.rng_state = next;
        idx
    }

    pub(crate) fn cancel_prepared_next(&mut self) {
        let had_prepared =
            self.engine_prepared_next.is_some() || self.gapless_engine_armed_for.is_some();
        self.prepared_next = None;
        self.engine_prepared_next = None;
        if let Some(engine) = &self.engine {
            engine.cancel_prepared_next();
        }
        // The worker may already have spliced the cancelled source into its
        // ring.  Block re-arming for this track; a seek restarts the engine and
        // an unexpected transition resynchronises playback.
        if had_prepared {
            if let Some(current) = self.current_id {
                self.gapless_prepare_failed_for = Some(current);
            }
        }
    }

    pub(crate) fn enqueue_tracks(&mut self, ids: &[u64], next: bool) {
        let mut chosen = HashSet::new();
        let ordered: Vec<_> = ids
            .iter()
            .copied()
            .filter(|id| {
                Some(*id) != self.current_id
                    && self.library.track(*id).is_some()
                    && chosen.insert(*id)
            })
            .collect();
        if ordered.is_empty() {
            return;
        }
        self.cancel_prepared_next();
        self.queue.retain(|id| !chosen.contains(id));
        self.play_next.retain(|id| !chosen.contains(id));
        self.queue_pos = self
            .current_id
            .and_then(|id| self.queue.iter().position(|x| *x == id))
            .unwrap_or(0);
        let at = if next && self.current_id.is_some() {
            (self.queue_pos + 1).min(self.queue.len())
        } else if next {
            0
        } else {
            self.queue.len()
        };
        if next {
            for id in ordered.iter().rev() {
                self.play_next.push_front(*id);
            }
        }
        self.queue.splice(at..at, ordered);
        if self.current_id.is_none() {
            self.current_id = self.queue.first().copied();
            if next {
                self.play_next.pop_front();
            }
        }
        self.persist_session();
    }

    fn consume_requested(&mut self, id: u64) {
        while self
            .play_next
            .front()
            .is_some_and(|n| self.library.track(*n).is_none())
        {
            self.play_next.pop_front();
        }
        if self.play_next.front() == Some(&id) {
            self.play_next.pop_front();
        }
    }

    fn peek_next_choice(&self, auto: bool) -> Option<NextChoice> {
        // An explicit request takes precedence over shuffle/repeat until consumed.
        if let Some(&id) = self
            .play_next
            .iter()
            .find(|&&id| self.library.track(id).is_some() && self.queue.contains(&id))
        {
            return Some(NextChoice {
                id,
                rng_after: self.rng_state,
            });
        }
        next_queue_choice(
            &self.queue,
            self.current_id,
            self.queue_pos,
            self.mode,
            self.rng_state,
            auto,
            |id| self.library.track(id).is_some(),
        )
    }

    /// Resolves the next track without changing `current_id`, `queue_pos` or
    /// the shuffle generator state. Calling it repeatedly returns the same ID.
    pub(crate) fn prepare_next_track(&mut self) -> Option<u64> {
        self.prepared_next = None;
        let current = self.current_id?;
        let choice = self.peek_next_choice(true)?;
        self.prepared_next = Some(PreparedNext {
            id: choice.id,
            for_current: Some(current),
            rng_after: choice.rng_after,
        });
        Some(choice.id)
    }

    fn prepared_choice(&self, auto: bool) -> Option<NextChoice> {
        let prepared = self.prepared_next?;
        if !auto || prepared.for_current != self.current_id {
            return None;
        }
        let choice = self.peek_next_choice(true)?;
        (choice.id == prepared.id && choice.rng_after == prepared.rng_after).then_some(choice)
    }

    fn maybe_prepare_gapless(&mut self) {
        if !self.is_playing {
            return;
        }
        let Some(engine) = self.engine.as_ref() else {
            return;
        };
        let info = engine.info().clone();
        let Some(current) = self.current_id else {
            return;
        };
        if self.gapless_prepare_failed_for == Some(current) {
            return;
        }
        let duration = self.current_track().map(|t| t.duration).unwrap_or(0.0);
        if duration > 0.0 && duration - self.position > GAPLESS_PREPARE_LEAD_SECS {
            return;
        }
        let Some(next_id) = self.prepare_next_track() else {
            return;
        };
        if self.engine_prepared_next == Some(next_id) {
            return;
        }
        let Some(next_track) = self.library.track(next_id).cloned() else {
            return;
        };
        let Some(current_track) = self.current_track().cloned() else {
            return;
        };
        if !gapless_track_compatible(&info, &current_track, &next_track, &self.audio) {
            self.gapless_prepare_failed_for = Some(current);
            return;
        }
        let gain = leveling_gain_db(
            &self.library,
            &next_track,
            self.audio.leveling.mode,
            self.audio.leveling.target_lufs,
            self.audio.leveling.prevent_clipping,
        );
        let result = self
            .engine
            .as_ref()
            .map(|engine| engine.prepare_next(&next_track, &self.audio, gain));
        match result {
            Some(Ok(())) => {
                self.engine_prepared_next = Some(next_id);
                self.gapless_engine_armed_for = Some(current);
            }
            Some(Err(err)) => {
                self.gapless_prepare_failed_for = Some(current);
                self.gapless_engine_armed_for = None;
                if !err.starts_with("gapless:") {
                    self.show_toast(
                        tr!("toast.gapless_prepare_failed", error = err),
                        ToastKind::Warn,
                    );
                }
            }
            None => {}
        }
    }

    fn apply_gapless_transition(&mut self) {
        let prepared = self.prepared_next.take();
        self.gapless_engine_armed_for = None;
        let Some(prepared) = prepared else {
            self.resync_after_unexpected_transition();
            return;
        };
        let valid = prepared.for_current == self.current_id
            && self.peek_next_choice(true).is_some_and(|choice| {
                choice.id == prepared.id && choice.rng_after == prepared.rng_after
            });
        let Some(track) = self.library.track(prepared.id).cloned() else {
            self.resync_after_unexpected_transition();
            return;
        };
        if !valid {
            self.resync_after_unexpected_transition();
            return;
        }
        self.consume_requested(prepared.id);
        self.rng_state = prepared.rng_after;
        self.listening = Default::default();
        self.current_id = Some(track.id);
        if let Some(pos) = self.queue.iter().position(|q| *q == track.id) {
            self.queue_pos = pos;
        }
        self.position = 0.0;
        self.engine_prepared_next = None;
        self.gapless_prepare_failed_for = None;
        self.md5_warn_id = None;
        let gain = self.current_leveling_gain();
        if let Some(engine) = &mut self.engine {
            engine.set_duration(track.duration);
            engine.set_leveling_gain_db(gain);
        }
        self.persist_session();
    }

    /// The worker already crossed into a track whose preparation was cancelled
    /// or became stale. Replace the engine with the state-consistent choice so
    /// audio and UI cannot stay on different tracks.
    fn resync_after_unexpected_transition(&mut self) {
        self.engine_prepared_next = None;
        self.gapless_engine_armed_for = None;
        if let Some(next) = self.next_queue_id(true) {
            self.start_track(next, 0.0, true);
        } else {
            self.engine = None;
            self.is_playing = false;
            self.position = self.current_track().map(|t| t.duration).unwrap_or(0.0);
            self.persist_session();
        }
    }

    fn next_queue_id(&mut self, auto: bool) -> Option<u64> {
        let choice = if auto {
            if let Some(choice) = self.prepared_choice(true) {
                self.prepared_next = None;
                choice
            } else {
                self.prepared_next = None;
                self.peek_next_choice(true)?
            }
        } else {
            self.prepared_next = None;
            self.peek_next_choice(false)?
        };
        self.consume_requested(choice.id);
        self.rng_state = choice.rng_after;
        Some(choice.id)
    }

    fn prev_queue_id(&mut self) -> Option<u64> {
        let valid: Vec<u64> = self
            .queue
            .iter()
            .copied()
            .filter(|id| self.library.track(*id).is_some())
            .collect();
        if valid.is_empty() {
            return None;
        }
        if self.mode == PlaybackMode::Shuffle && valid.len() > 1 {
            let mut idx = self.random_index(valid.len());
            if Some(valid[idx]) == self.current_id {
                idx = (idx + 1) % valid.len();
            }
            return Some(valid[idx]);
        }
        let cur_pos = self
            .current_id
            .and_then(|c| valid.iter().position(|v| *v == c))
            .unwrap_or(0);
        if cur_pos == 0 {
            Some(valid[valid.len() - 1])
        } else {
            Some(valid[cur_pos - 1])
        }
    }

    pub(crate) fn next_track_manual(&mut self) {
        self.cancel_prepared_next();
        if let Some(next) = self.next_queue_id(false) {
            self.manual_transition();
            self.start_track(next, 0.0, true);
        }
    }

    pub(crate) fn prev_track(&mut self) {
        self.cancel_prepared_next();
        if self.position > 3.0 {
            self.seek_current(0.0);
            return;
        }
        if let Some(prev) = self.prev_queue_id() {
            self.manual_transition();
            self.start_track(prev, 0.0, self.is_playing);
        }
    }

    fn on_track_finished(&mut self) {
        self.listening = Default::default();
        if self.current_id.is_none() {
            self.is_playing = false;
            return;
        }
        if let Some(next) = self.next_queue_id(true) {
            self.start_track(next, 0.0, true);
        } else {
            self.is_playing = false;
            self.position = self.current_track().map(|t| t.duration).unwrap_or(0.0);
            if let Some(engine) = &self.engine {
                engine.set_playing(false);
            }
        }
    }

    pub(super) fn poll_playback(&mut self, ctx: &Context) {
        self.poll_loudness_analysis();
        if let Some(engine) = &mut self.engine {
            engine.trace_pcm(false);
        }
        if let Some(err) = self.engine.as_ref().and_then(AudioEngine::stream_failure) {
            self.stop_output_error(err);
            self.persist_session();
        } else if let Some(err) = self.engine.as_ref().and_then(AudioEngine::decoder_error) {
            self.stop_output_error(err);
            self.persist_session();
        }
        if self.engine.is_some() {
            if let Some(err) = self
                .engine
                .as_ref()
                .and_then(AudioEngine::take_prepare_error)
            {
                self.engine_prepared_next = None;
                self.gapless_engine_armed_for = None;
                self.gapless_prepare_failed_for = self.current_id;
                if !err.starts_with("gapless:") {
                    self.show_toast(
                        tr!("toast.gapless_prepare_failed", error = err),
                        ToastKind::Warn,
                    );
                }
            }
            let transitions = self
                .engine
                .as_ref()
                .map(AudioEngine::take_track_transition)
                .unwrap_or(0);
            for _ in 0..transitions {
                self.apply_gapless_transition();
            }
        }
        if let Some(engine) = &self.engine {
            let (pl, pr, clip) = engine.peak_levels();
            self.peak_l = (self.peak_l * 0.78).max(pl);
            self.peak_r = (self.peak_r * 0.78).max(pr);
            if clip {
                self.clip_latched = true;
            }
        } else {
            self.peak_l *= 0.78;
            self.peak_r *= 0.78;
        }
        if self.analysis_running {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        let md5_mismatch = self.engine.as_ref().is_some_and(|engine| {
            engine.md5_status() == crate::audio::formats::Md5Status::Mismatch
        });
        if md5_mismatch && self.md5_warn_id != self.current_id {
            self.md5_warn_id = self.current_id;
            self.show_toast(crate::i18n::t("toast.md5_mismatch"), ToastKind::Warn);
        }
        if let Some(engine) = &self.engine {
            let pos = engine.position_secs();
            if self.is_playing && !self.scrubbing {
                if let Some(id) = self.current_id {
                    if self.listening.advance(id, pos) {
                        self.library.record_play(id);
                    }
                }
            }
            if engine.is_finished() && self.is_playing {
                self.on_track_finished();
            } else if !self.scrubbing {
                if pos.is_finite() {
                    self.position = pos;
                }
            }
        } else if self.using_fallback && self.is_playing && !self.scrubbing {
            let now = Instant::now();
            let dt = now.duration_since(self.sim_last_tick).as_secs_f64();
            self.sim_last_tick = now;
            let duration = self.current_track().map(|t| t.duration).unwrap_or(0.0);
            // Keep simulated preview smooth even if the app was paused/backgrounded.
            let step = if self.screenshot_mode {
                dt
            } else {
                dt.min(0.5)
            };
            self.position += step;
            if duration > 0.0 && self.position >= duration {
                self.on_track_finished();
            }
        }
        if self.is_playing && self.engine.is_some() {
            self.maybe_prepare_gapless();
        }

        if let Some(toast) = &self.toast {
            if toast.at.elapsed() > Duration::from_millis(5200) {
                self.toast = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(120));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(
        queue: &[u64],
        current: Option<u64>,
        pos: usize,
        mode: PlaybackMode,
        rng: u64,
        auto: bool,
    ) -> Option<NextChoice> {
        next_queue_choice(queue, current, pos, mode, rng, auto, |_| true)
    }

    #[test]
    fn next_queue_choice_respects_order_repeat_and_manual_wrap() {
        assert_eq!(
            choice(&[1, 2, 3], Some(2), 1, PlaybackMode::Order, 7, true),
            Some(NextChoice {
                id: 3,
                rng_after: 7
            })
        );
        assert_eq!(
            choice(&[1, 2, 3], Some(3), 2, PlaybackMode::Order, 7, true),
            None
        );
        assert_eq!(
            choice(&[1, 2, 3], Some(3), 2, PlaybackMode::RepeatAll, 7, true),
            Some(NextChoice {
                id: 1,
                rng_after: 7
            })
        );
        assert_eq!(
            choice(&[1, 2, 3], Some(3), 2, PlaybackMode::Order, 7, false),
            Some(NextChoice {
                id: 1,
                rng_after: 7
            })
        );
    }

    #[test]
    fn repeat_one_restarts_the_current_track_without_shuffle() {
        assert_eq!(
            choice(&[1, 2, 3], Some(2), 1, PlaybackMode::RepeatOne, 99, true),
            Some(NextChoice {
                id: 2,
                rng_after: 99
            })
        );
    }

    #[test]
    fn mode_cycle_and_legacy_sessions() {
        use PlaybackMode::*;
        let mut mode = Order;
        for expected in [RepeatAll, RepeatOne, Shuffle, Order] {
            mode = mode.next();
            assert_eq!(mode, expected);
            assert_eq!(
                PlaybackMode::restore(mode == Shuffle, mode.repeat_key()),
                mode
            );
        }
        assert_eq!(PlaybackMode::restore(true, "one"), RepeatOne);
        assert_eq!(PlaybackMode::restore(true, "all"), Shuffle);
    }

    #[test]
    fn shuffle_choice_is_stable_without_mutating_rng_state() {
        let rng = 0x1234_5678_9ABC_DEF0;
        let first = choice(
            &[10, 20, 30, 40],
            Some(20),
            1,
            PlaybackMode::Shuffle,
            rng,
            true,
        )
        .unwrap();
        let second = choice(
            &[10, 20, 30, 40],
            Some(20),
            1,
            PlaybackMode::Shuffle,
            rng,
            true,
        )
        .unwrap();
        assert_eq!(first, second);
        assert_ne!(first.id, 20);
        assert_ne!(first.rng_after, rng);
        assert_eq!(first.rng_after, advance_rng(rng));
        let len = 4usize;
        let mut idx = (first.rng_after % len as u64) as usize;
        if [10, 20, 30, 40][idx] == 20 {
            idx = (idx + 1) % len;
        }
        assert_eq!(first.id, [10, 20, 30, 40][idx]);
    }

    #[test]
    fn next_queue_choice_skips_missing_library_tracks() {
        let result =
            next_queue_choice(&[1, 2, 3], Some(1), 0, PlaybackMode::Order, 0, true, |id| {
                id != 2
            });
        assert_eq!(
            result,
            Some(NextChoice {
                id: 3,
                rng_after: 0
            })
        );
    }

    #[test]
    fn single_item_shuffle_does_not_advance_rng() {
        assert_eq!(
            choice(&[5], Some(5), 0, PlaybackMode::Shuffle, 42, true),
            Some(NextChoice {
                id: 5,
                rng_after: 42
            })
        );
    }
    fn compat_track(format: &str, rate: u32, channels: u8) -> Track {
        Track {
            id: 1,
            title: "t".into(),
            artist: "a".into(),
            album: "b".into(),
            genre: "g".into(),
            year: 0,
            track_no: 0,
            duration: 1.0,
            sample_rate: rate,
            bit_depth: if format.starts_with("DSD") { 1 } else { 16 },
            channels,
            format: format.into(),
            lossless: Some(true),
            bitrate_kbps: 0,
            path: None,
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

    fn compat_info(dop_active: bool, dsd_or_pcm_rate: u32) -> OutputInfo {
        OutputInfo {
            device_name: "test".into(),
            sample_rate: if dop_active {
                dsd_or_pcm_rate / 16
            } else {
                dsd_or_pcm_rate
            },
            channels: 2,
            format_label: "test".into(),
            format_bits: 24,
            source_rate: dsd_or_pcm_rate,
            source_bit_depth: if dop_active { 1 } else { 16 },
            resampled: false,
            bit_perfect: false,
            dop_active,
            native_dsd_active: false,
            mp3_enhance_active: false,
            path: OutputPath::AlsaHw,
            path_fallback: None,
            integer_format: true,
        }
    }

    #[test]
    fn dop_rejects_cue_segments() {
        let mut next = compat_track("DSD64", 2822400, 2);
        next.playlist_path = Some("album.cue".into());
        next.start_secs = 30.;
        let current = compat_track("DSD64", 2822400, 2);
        assert!(next.is_segment());
        assert!(!gapless_track_compatible(
            &compat_info(true, 2822400),
            &current,
            &next,
            &AudioSettings::default()
        ));
    }

    #[test]
    fn gapless_compatibility_classifies_mixed_folder_transitions() {
        let settings = AudioSettings::default();
        let flac = compat_track("FLAC", 48_000, 2);
        // PCM output at 48 kHz accepts same-rate PCM files of any format.
        let pcm48 = compat_info(false, 48_000);
        assert!(gapless_track_compatible(
            &pcm48,
            &flac,
            &compat_track("FLAC", 48_000, 2),
            &settings
        ));
        assert!(gapless_track_compatible(
            &pcm48,
            &flac,
            &compat_track("WAV", 48_000, 6),
            &settings
        ));
        assert!(!gapless_track_compatible(
            &pcm48,
            &flac,
            &compat_track("ALAC", 44_100, 2),
            &settings
        ));
        // Decoded DSD64 at X16 is 176.4 kHz PCM, so a 44.1 kHz PCM file is not
        // compatible, while a 176.4 kHz PCM file shares the same callback.
        assert!(!gapless_track_compatible(
            &pcm48,
            &flac,
            &compat_track("DSD64", 2_822_400, 2),
            &settings
        ));
        let pcm176 = compat_info(false, 176_400);
        assert!(gapless_track_compatible(
            &pcm176,
            &flac,
            &compat_track("DSD64", 2_822_400, 2),
            &settings
        ));
        assert!(gapless_track_compatible(
            &pcm176,
            &flac,
            &compat_track("FLAC", 176_400, 2),
            &settings
        ));
        // DoP source_rate is the native DSD bit rate, not the /16 carrier.
        let dop = compat_info(true, 2_822_400);
        assert!(gapless_track_compatible(
            &dop,
            &flac,
            &compat_track("DSD64", 2_822_400, 2),
            &settings
        ));
        assert!(!gapless_track_compatible(
            &dop,
            &flac,
            &compat_track("DSD128", 5_644_800, 2),
            &settings
        ));
        assert!(!gapless_track_compatible(
            &dop,
            &flac,
            &compat_track("DSD64", 2_822_400, 1),
            &settings
        ));
        assert!(!gapless_track_compatible(
            &dop,
            &flac,
            &compat_track("FLAC", 176_400, 2),
            &settings
        ));
        // Only the enabled enhancer requires per-track setup.
        let mp3 = compat_track("MP3", 48_000, 2);
        let mut settings = settings;
        settings.mp3_enhance.enabled = false;
        assert!(gapless_track_compatible(&pcm48, &mp3, &flac, &settings));
        assert!(gapless_track_compatible(&pcm48, &flac, &mp3, &settings));
        assert!(gapless_track_compatible(&pcm48, &mp3, &mp3, &settings));
        settings.mp3_enhance.enabled = true;
        assert!(!gapless_track_compatible(&pcm48, &mp3, &flac, &settings));
        assert!(!gapless_track_compatible(&pcm48, &flac, &mp3, &settings));
        assert!(!gapless_track_compatible(&pcm48, &mp3, &mp3, &settings));
    }
}
