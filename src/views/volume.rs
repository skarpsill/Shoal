use super::*;

impl ShoalApp {
    pub(super) fn audio_tab_volume(&mut self, ui: &mut Ui, w: f32, compact: bool) {
        let mut audio = self.audio.clone();
        let mut start_analysis = false;

        // Master volume card
        let vol_h = if compact { 344.0 } else { 360.0 };
        let rect = allocate_audio_card(
            ui,
            w,
            vol_h,
            Icon::Volume,
            crate::i18n::t("audio.volume.title"),
            crate::i18n::t("audio.volume.subtitle"),
            compact,
        );
        let body_rect = Rect::from_min_max(
            Pos2::new(
                rect.left() + 20.0,
                rect.top() + if compact { 48.0 } else { 60.0 },
            ),
            Pos2::new(rect.right() - 20.0, rect.bottom() - 10.0),
        );
        let mut body = ui.new_child(
            UiBuilder::new()
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );
        body.set_width(body_rect.width());
        body.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
        section_caption(&mut body, crate::i18n::t("audio.volume.mode_caption"));
        let modes = [
            crate::i18n::t("audio.volume.mode_internal"),
            crate::i18n::t("audio.volume.mode_disabled"),
        ];
        let cur_mode = if audio.volume.mode == VolumeMode::Disabled {
            1
        } else {
            0
        };
        if let Some(idx) = chip_row(&mut body, &modes, cur_mode) {
            audio.volume.mode = if idx == 1 {
                VolumeMode::Disabled
            } else {
                VolumeMode::Internal
            };
        }
        // Current volume slider
        let (row, _) =
            body.allocate_exact_size(Vec2::new(body.available_width(), 42.0), Sense::hover());
        let p = body.painter();
        let db = audio.volume.level_db;
        let pct = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        p.text(
            Pos2::new(row.left(), row.center().y - 9.0),
            Align2::LEFT_CENTER,
            crate::i18n::t("audio.volume.level"),
            medium(11.0),
            TEXT_SOFT,
        );
        p.text(
            Pos2::new(row.right(), row.center().y - 9.0),
            Align2::RIGHT_CENTER,
            if audio.volume.muted {
                crate::i18n::t("units.db_off").to_owned()
            } else if db <= -59.5 {
                crate::i18n::t("units.db_neg_inf").to_owned()
            } else {
                tr!("units.db_value", value = format!("{:.1}", db))
                    .replace('.', crate::i18n::decimal_point())
            },
            medium(11.0),
            if audio.volume.muted {
                TEXT_DIM
            } else {
                GOLD_BRIGHT
            },
        );
        let sl_x = row.left();
        let sl_w = row.width() - 4.0;
        let mut sui = body.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_size(
                    Pos2::new(sl_x, row.top() + 15.0),
                    Vec2::new(sl_w, 26.0),
                ))
                .layout(Layout::left_to_right(Align::Center)),
        );
        if let Some(v) = custom_slider_value(&mut sui, sl_w, pct, GOLD) {
            let target = v * 60.0 - 60.0;
            let protected = audio.volume.protected_target(db, target);
            audio.volume.level_db = protected;
            if protected > -59.9 {
                audio.volume.muted = false;
            }
        }
        let mut muted = audio.volume.muted;
        let mute_label = if muted {
            crate::i18n::t("audio.volume.mute_on")
        } else {
            crate::i18n::t("audio.volume.mute_off")
        };
        if ghost_button(&mut body, mute_label, None, muted, 26.0).clicked() {
            muted = !muted;
            audio.volume.muted = muted;
        }
        // Startup volume
        let startup_pct = ((audio.volume.startup_db + 60.0) / 60.0).clamp(0.0, 1.0);
        let (srow, _) =
            body.allocate_exact_size(Vec2::new(body.available_width(), 28.0), Sense::hover());
        body.painter().text(
            Pos2::new(srow.left(), srow.center().y),
            Align2::LEFT_CENTER,
            crate::i18n::t("audio.volume.startup"),
            medium(10.2),
            TEXT_SOFT,
        );
        let sx = srow.left() + 140.0;
        let sw = (srow.width() - 190.0).max(80.0);
        let mut sui = body.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_size(
                    Pos2::new(sx, srow.center().y - 13.0),
                    Vec2::new(sw, 26.0),
                ))
                .layout(Layout::left_to_right(Align::Center)),
        );
        if let Some(v) = custom_slider_value(&mut sui, sw, startup_pct, GOLD) {
            audio.volume.startup_db = (v * 60.0 - 60.0).clamp(-60.0, 0.0);
        }
        body.painter().text(
            Pos2::new(srow.right(), srow.center().y),
            Align2::RIGHT_CENTER,
            tr!(
                "units.db_value",
                value = format!("{:.0}", audio.volume.startup_db)
            ),
            regular(9.6),
            TEXT_DIM,
        );
        audio_row_toggle(
            &mut body,
            crate::i18n::t("audio.volume.protection_title"),
            crate::i18n::t("audio.volume.protection_subtitle"),
            &mut audio.volume.protection,
        );
        audio_row_toggle(
            &mut body,
            crate::i18n::t("audio.volume.clip_title"),
            crate::i18n::t("audio.volume.clip_subtitle"),
            &mut audio.volume.clip_protection,
        );
        audio_row_toggle(
            &mut body,
            crate::i18n::t("audio.volume.loudness_title"),
            crate::i18n::t("audio.volume.loudness_subtitle"),
            &mut audio.volume.loudness,
        );

        ui.add_space(10.0);

        // R128 / Volume Leveling card
        let lvl_h = if compact { 258.0 } else { 272.0 };
        let rect = allocate_audio_card(
            ui,
            w,
            lvl_h,
            Icon::Wave,
            crate::i18n::t("audio.volume.r128_title"),
            crate::i18n::t("audio.volume.r128_subtitle"),
            compact,
        );
        let body_rect = Rect::from_min_max(
            Pos2::new(
                rect.left() + 20.0,
                rect.top() + if compact { 48.0 } else { 60.0 },
            ),
            Pos2::new(rect.right() - 20.0, rect.bottom() - 10.0),
        );
        let mut body = ui.new_child(
            UiBuilder::new()
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );
        body.set_width(body_rect.width());
        body.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
        section_caption(&mut body, crate::i18n::t("audio.volume.leveling_caption"));
        let lvl_modes = [
            crate::i18n::t("audio.volume.leveling_off"),
            crate::i18n::t("audio.volume.leveling_track"),
            crate::i18n::t("audio.volume.leveling_album"),
        ];
        let cur_lvl = match audio.leveling.mode {
            LevelingMode::Off => 0,
            LevelingMode::Track => 1,
            LevelingMode::Album => 2,
        };
        if let Some(idx) = chip_row(&mut body, &lvl_modes, cur_lvl) {
            audio.leveling.mode = match idx {
                1 => LevelingMode::Track,
                2 => LevelingMode::Album,
                _ => LevelingMode::Off,
            };
        }
        let (trow, _) =
            body.allocate_exact_size(Vec2::new(body.available_width(), 28.0), Sense::hover());
        body.painter().text(
            Pos2::new(trow.left(), trow.center().y),
            Align2::LEFT_CENTER,
            crate::i18n::t("audio.volume.target"),
            medium(10.2),
            TEXT_SOFT,
        );
        let tx = trow.left() + 160.0;
        let tw = (trow.width() - 220.0).max(80.0);
        let mut sui = body.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_size(
                    Pos2::new(tx, trow.center().y - 13.0),
                    Vec2::new(tw, 26.0),
                ))
                .layout(Layout::left_to_right(Align::Center)),
        );
        if let Some(v) = custom_slider_value(
            &mut sui,
            tw,
            (audio.leveling.target_lufs + 30.0) / 16.0,
            GOLD,
        ) {
            audio.leveling.target_lufs = (v * 16.0 - 30.0).clamp(-30.0, -14.0);
        }
        body.painter().text(
            Pos2::new(trow.right(), trow.center().y),
            Align2::RIGHT_CENTER,
            format!("{:.1} LUFS", audio.leveling.target_lufs)
                .replace('.', crate::i18n::decimal_point()),
            regular(9.6),
            text_gold_or_soft(),
        );
        audio_row_toggle(
            &mut body,
            crate::i18n::t("audio.volume.peak_title"),
            crate::i18n::t("audio.volume.peak_subtitle"),
            &mut audio.leveling.prevent_clipping,
        );
        let analyzed = self
            .library
            .tracks
            .iter()
            .filter(|t| t.loudness_lufs.is_some())
            .count();
        let with_path = self
            .library
            .tracks
            .iter()
            .filter(|t| t.path.is_some())
            .count();
        let status_line = if self.analysis_running {
            tr!(
                "audio.volume.analysis_progress",
                done = self.analysis_done,
                total = self.analysis_total.max(1),
                remaining = self.analysis_total.saturating_sub(self.analysis_done)
            )
        } else {
            tr!(
                "audio.volume.analyzed",
                analyzed = analyzed,
                total = with_path
            )
        };
        body.label(RichText::new(status_line).font(regular(10.0)).color(
            if self.analysis_running {
                GOLD
            } else {
                TEXT_SOFT
            },
        ));
        if self.analysis_running {
            let frac = if self.analysis_total > 0 {
                self.analysis_done as f32 / self.analysis_total as f32
            } else {
                0.0
            };
            let (bar, _) =
                body.allocate_exact_size(Vec2::new(body.available_width(), 8.0), Sense::hover());
            let p = body.painter();
            p.rect_filled(bar, 4.0, Color32::from_rgb(24, 34, 48));
            p.rect_filled(
                Rect::from_min_max(
                    bar.min,
                    Pos2::new(bar.left() + bar.width() * frac, bar.bottom()),
                ),
                4.0,
                GOLD,
            );
        }
        let mut analysis_clicked = false;
        ui.horizontal(|_ui| {});
        // Use body manually for button
        if body
            .add_enabled(
                !self.analysis_running,
                egui::Button::new(if self.analysis_running {
                    crate::i18n::t("audio.volume.analyzing")
                } else {
                    crate::i18n::t("audio.volume.analyze")
                }),
            )
            .clicked()
        {
            analysis_clicked = true;
        }
        if let Some(track) = self.current_track() {
            let info = match (track.loudness_lufs, track.peak_level) {
                (Some(l), Some(p)) => tr!(
                    "audio.volume.current_measured",
                    lufs = format!("{:.1}", l),
                    peak = format!("{:.2}", 20.0 * p.max(1e-6).log10())
                )
                .replace('.', crate::i18n::decimal_point()),
                _ => crate::i18n::t("audio.volume.current_unmeasured").to_owned(),
            };
            let gain = leveling_gain_db(
                &self.library,
                track,
                audio.leveling.mode,
                audio.leveling.target_lufs,
                audio.leveling.prevent_clipping,
            );
            let gain_line = if audio.leveling.mode == LevelingMode::Off {
                String::new()
            } else {
                tr!("audio.volume.gain_suffix", gain = format!("{:+.1}", gain))
                    .replace('.', crate::i18n::decimal_point())
            };
            body.label(
                RichText::new(format!("{info}{gain_line}"))
                    .font(regular(9.6))
                    .color(TEXT_DIM),
            );
        }
        let _ = start_analysis;
        if analysis_clicked {
            start_analysis = true;
        }

        if audio != self.audio {
            self.apply_audio_processing(audio);
        }
        if start_analysis {
            self.start_loudness_analysis();
        }
    }
}
