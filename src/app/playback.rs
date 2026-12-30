use super::*;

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
        self.queue = std::mem::take(&mut valid);
        self.queue_pos = 0;
        self.start_track(first, 0.0, true);
    }

    pub(crate) fn play_track_in_queue(&mut self, id: u64, queue: Vec<u64>) {
        let valid: Vec<u64> = queue
            .into_iter()
            .filter(|q| self.library.track(*q).is_some())
            .collect();
        if self.library.track(id).is_none() {
            return;
        }
        if let Some(pos) = valid.iter().position(|q| *q == id) {
            self.queue = valid;
            self.queue_pos = pos;
        } else {
            self.queue = valid;
            self.queue.push(id);
            self.queue_pos = self.queue.len() - 1;
        }
        self.start_track(id, 0.0, true);
    }

    pub(crate) fn start_track(&mut self, id: u64, start_pos: f64, autoplay: bool) {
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
        let dop_requested = track.is_dsd() && self.audio.dsd_mode == DsdMode::Dop;
        // Do not silently move DoP playback onto a system mixer: markers and the
        // exact DoP carrier rate are destroyed there. Only non-DoP playback may
        // fall back to a non-native output.
        if result.is_err() && selected_native && !dop_requested {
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
                let dop_fallback = track.is_dsd()
                    && self.audio.dsd_mode == DsdMode::Dop
                    && !engine.info().dop_active;
                let dop_reason = if dop_fallback {
                    engine.dop_fallback().map(ToOwned::to_owned)
                } else {
                    None
                };
                self.engine = Some(engine);
                self.engine_error = None;
                self.using_fallback = false;
                self.is_playing = autoplay;
                if native_fallback {
                    self.show_toast(
                        "Нативное устройство недоступно или занято — включён системный вывод.",
                        ToastKind::Warn,
                    );
                } else if dop_fallback {
                    let msg = match dop_reason {
                        Some(reason) => format!(
                            "DoP недоступен: {reason}. DSD декодируется в PCM без потерь."
                        ),
                        None => "DoP недоступен для этого ЦАП или файла — DSD декодируется в PCM без потерь.".to_string(),
                    };
                    self.show_toast(msg, ToastKind::Info);
                }
            }
            Err(err) => {
                self.engine = None;
                self.engine_error = Some(err);
                self.using_fallback = true;
                self.is_playing = autoplay;
                self.sim_last_tick = Instant::now();
                self.show_toast(
                    "Звуковое устройство недоступно — включён режим предпросмотра.",
                    ToastKind::Warn,
                );
            }
        }
        self.persist_session();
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
        let duration = self.current_track().map(|t| t.duration).unwrap_or(0.0);
        let pos = if duration > 0.0 {
            secs.clamp(0.0, (duration - 0.05).max(0.0))
        } else {
            0.0
        };
        self.position = pos;
        if let Some(engine) = &self.engine {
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

    pub(crate) fn cycle_repeat(&mut self) {
        self.repeat = match self.repeat {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        };
    }

    pub(crate) fn toggle_shuffle(&mut self) {
        self.shuffle = !self.shuffle;
    }

    pub(crate) fn toggle_favorite(&mut self, id: u64) {
        if let Some(track) = self.library.track_mut(id) {
            track.favorite = !track.favorite;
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

    /// Turn direct hardware output on/off. Enabling selects the first native
    /// device (ASIO on Windows when built with `--features asio`, ALSA `hw:` on
    /// Linux); disabling returns to the default desktop output.
    pub(crate) fn set_native_output(&mut self, direct: bool) {
        if self.audio.native_output == direct {
            return;
        }
        let target = self
            .output_devices
            .iter()
            .enumerate()
            .filter(|(_, d)| d.is_direct() == direct)
            .min_by_key(|(_, d)| !d.is_default)
            .map(|(idx, _)| idx);
        if let Some(idx) = target {
            self.select_device(idx);
        } else {
            self.show_toast(
                if direct {
                    "Прямой вывод недоступен."
                } else {
                    "Системный вывод недоступен."
                },
                ToastKind::Warn,
            );
        }
    }

    pub(crate) fn set_dsd_dop(&mut self, value: bool) {
        let mode = if value { DsdMode::Dop } else { DsdMode::Pcm };
        if mode == self.audio.dsd_mode {
            return;
        }
        self.audio.dsd_mode = mode;
        self.mark_settings_dirty();
        self.restart_current_if_active();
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
        self.queue = queue;
        self.queue_pos = 0;
        self.start_track(first, 0.0, true);
    }

    /// Remove a track from the library, playlists, queue and current playback.
    pub(crate) fn remove_track(&mut self, id: u64) {
        if !self.library.remove_track(id) {
            return;
        }
        self.library.rebuild_folder_tree();
        self.textures.remove(&id);
        self.cover_misses.remove(&id);
        let was_current = self.current_id == Some(id);
        let was_playing = self.is_playing;
        self.queue.retain(|q| *q != id);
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
        self.show_toast("Трек удалён из медиатеки и плейлистов.", ToastKind::Info);
    }

    pub(crate) fn clear_detail_selections(&mut self) {
        self.selected_playlist = None;
        self.selected_smart = None;
        self.selected_folder = None;
    }

    pub(crate) fn random_index(&mut self, n: usize) -> usize {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        (x % n.max(1) as u64) as usize
    }

    fn next_queue_id(&mut self, auto: bool) -> Option<u64> {
        let valid: Vec<u64> = self
            .queue
            .iter()
            .copied()
            .filter(|id| self.library.track(*id).is_some())
            .collect();
        if valid.is_empty() {
            return None;
        }
        let current = self.current_id;
        if self.shuffle {
            if valid.len() == 1 {
                return Some(valid[0]);
            }
            let mut idx = self.random_index(valid.len());
            if Some(valid[idx]) == current {
                idx = (idx + 1) % valid.len();
            }
            return Some(valid[idx]);
        }
        let cur_pos = current
            .and_then(|c| valid.iter().position(|v| *v == c))
            .unwrap_or(self.queue_pos.min(valid.len().saturating_sub(1)));
        let next = cur_pos + 1;
        if next < valid.len() {
            Some(valid[next])
        } else if auto {
            if self.repeat == RepeatMode::All {
                Some(valid[0])
            } else {
                None
            }
        } else {
            Some(valid[0])
        }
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
        if self.shuffle && valid.len() > 1 {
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
        if let Some(next) = self.next_queue_id(false) {
            self.start_track(next, 0.0, true);
        }
    }

    pub(crate) fn prev_track(&mut self) {
        if self.position > 3.0 {
            self.seek_current(0.0);
            return;
        }
        if let Some(prev) = self.prev_queue_id() {
            self.start_track(prev, 0.0, self.is_playing);
        }
    }

    fn on_track_finished(&mut self) {
        let Some(current) = self.current_id else {
            self.is_playing = false;
            return;
        };
        if self.repeat == RepeatMode::One {
            self.start_track(current, 0.0, true);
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
            self.show_toast(
                "Контрольная сумма MD5 не совпадает — файл повреждён",
                ToastKind::Warn,
            );
        }
        if let Some(engine) = &self.engine {
            if engine.is_finished() && self.is_playing {
                self.on_track_finished();
            } else if !self.scrubbing {
                let pos = engine.position_secs();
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

        if let Some(toast) = &self.toast {
            if toast.at.elapsed() > Duration::from_millis(5200) {
                self.toast = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(120));
            }
        }
    }
}
