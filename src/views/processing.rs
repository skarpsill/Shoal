use super::*;

impl ShoalApp {
    pub(super) fn audio_tab_processing(&mut self, ui: &mut Ui, w: f32, compact: bool) {
        let mut audio = self.audio.clone();
        let sv = self.signal_view();

        // DSP chain status card
        let rows: Vec<(&str, String, Color32)> = {
            let out = if sv.resampled {
                tr!(
                    "audio.processing.out_resampling",
                    source = fmt_rate(sv.source_rate),
                    output = fmt_rate(sv.out_rate)
                )
            } else if sv.out_rate > 0 {
                tr!(
                    "audio.processing.out_unchanged_rate",
                    rate = fmt_rate(sv.out_rate)
                )
            } else {
                crate::i18n::t("audio.processing.out_unchanged").to_owned()
            };
            let leveling = match audio.leveling.mode {
                LevelingMode::Off => (
                    crate::i18n::t("audio.processing.row_leveling"),
                    crate::i18n::t("common.disabled").to_owned(),
                    TEXT_FAINT,
                ),
                mode => {
                    let gain = self
                        .current_track()
                        .map(|t| {
                            leveling_gain_db(
                                &self.library,
                                t,
                                mode,
                                audio.leveling.target_lufs,
                                audio.leveling.prevent_clipping,
                            )
                        })
                        .unwrap_or(0.0);
                    (
                        crate::i18n::t("audio.processing.row_leveling"),
                        tr!(
                            "audio.processing.leveling_gain",
                            mode = mode.label(),
                            gain = format!("{:+.1}", gain)
                        ),
                        if gain.abs() > 0.01 { GOLD } else { TEXT_DIM },
                    )
                }
            };
            let graphic = if audio.eq.is_active() {
                (
                    crate::i18n::t("audio.processing.row_graphic"),
                    crate::i18n::t("audio.processing.graph_active").to_owned(),
                    GOLD,
                )
            } else if audio.eq.enabled {
                (
                    crate::i18n::t("audio.processing.row_graphic"),
                    crate::i18n::t("audio.processing.graph_flat").to_owned(),
                    MINT,
                )
            } else {
                (
                    crate::i18n::t("audio.processing.row_graphic"),
                    crate::i18n::t("common.disabled").to_owned(),
                    TEXT_FAINT,
                )
            };
            let peq = if audio.peq.is_active() {
                (
                    crate::i18n::t("audio.processing.row_parametric"),
                    tr!(
                        "audio.processing.param_active",
                        count = audio.peq.bands.iter().filter(|b| b.is_active()).count()
                    ),
                    GOLD,
                )
            } else if audio.peq.enabled {
                (
                    crate::i18n::t("audio.processing.row_parametric"),
                    crate::i18n::t("audio.processing.param_empty").to_owned(),
                    MINT,
                )
            } else {
                (
                    crate::i18n::t("audio.processing.row_parametric"),
                    crate::i18n::t("common.disabled").to_owned(),
                    TEXT_FAINT,
                )
            };
            let preamp = if audio.auto_headroom {
                (
                    crate::i18n::t("audio.processing.row_preamp"),
                    crate::i18n::t("audio.processing.preamp_auto").to_owned(),
                    GOLD,
                )
            } else if audio.preamp_db.abs() > 0.05 {
                (
                    crate::i18n::t("audio.processing.row_preamp"),
                    tr!("units.db_value", value = format!("{:.1}", audio.preamp_db))
                        .replace('.', crate::i18n::decimal_point()),
                    GOLD,
                )
            } else {
                (
                    crate::i18n::t("audio.processing.row_preamp"),
                    crate::i18n::t("units.db_zero_short").to_owned(),
                    TEXT_FAINT,
                )
            };
            let channel = if audio.channel.is_active() {
                (
                    crate::i18n::t("audio.processing.row_channels"),
                    format!(
                        "{}{}",
                        tr!(
                            "audio.processing.channels_active",
                            balance = format!("{:+.2}", audio.channel.balance),
                            mode = if audio.channel.mono {
                                crate::i18n::raw("common.mono")
                            } else {
                                crate::i18n::raw("common.stereo")
                            }
                        ),
                        if audio.channel.invert_left || audio.channel.invert_right {
                            crate::i18n::t("audio.processing.phase_suffix")
                        } else {
                            ""
                        }
                    ),
                    GOLD,
                )
            } else {
                (
                    crate::i18n::t("audio.processing.row_channels"),
                    crate::i18n::t("audio.processing.channels_unchanged").to_owned(),
                    TEXT_FAINT,
                )
            };
            let cross = if audio.crossfeed.enabled {
                (
                    crate::i18n::t("audio.processing.row_crossfeed"),
                    tr!(
                        "audio.processing.crossfeed_active",
                        preset = audio.crossfeed.preset.label()
                    ),
                    GOLD,
                )
            } else {
                (
                    crate::i18n::t("audio.processing.row_crossfeed"),
                    crate::i18n::t("common.disabled").to_owned(),
                    TEXT_FAINT,
                )
            };
            let loud = if audio.volume.loudness {
                (
                    crate::i18n::t("audio.processing.row_loudness"),
                    crate::i18n::t("common.enabled").to_owned(),
                    GOLD,
                )
            } else {
                (
                    crate::i18n::t("audio.processing.row_loudness"),
                    crate::i18n::t("audio.processing.state_off").to_owned(),
                    TEXT_FAINT,
                )
            };
            let vol = match audio.volume.mode {
                VolumeMode::Disabled => (
                    crate::i18n::t("audio.processing.row_volume"),
                    crate::i18n::t("audio.volume.mode_disabled").to_owned(),
                    TEXT_SOFT,
                ),
                VolumeMode::Internal => (
                    crate::i18n::t("audio.processing.row_volume"),
                    if audio.volume.muted {
                        crate::i18n::t("audio.processing.volume_mute").to_owned()
                    } else {
                        tr!(
                            "units.db_value",
                            value = format!("{:.1}", audio.volume.level_db)
                        )
                        .replace('.', crate::i18n::decimal_point())
                    },
                    if audio.volume_active() { GOLD } else { MINT },
                ),
            };
            let clip = if audio.volume.clip_protection {
                (
                    crate::i18n::t("audio.processing.row_clip"),
                    crate::i18n::t("audio.processing.clip_active").to_owned(),
                    MINT,
                )
            } else {
                (
                    crate::i18n::t("audio.processing.row_clip"),
                    crate::i18n::t("audio.processing.state_off").to_owned(),
                    TEXT_FAINT,
                )
            };
            let mut out_vec = vec![
                (crate::i18n::t("audio.processing.row_output"), out, GOLD),
                leveling,
                graphic,
                peq,
                preamp,
                channel,
                cross,
                loud,
                vol,
                clip,
            ];
            if sv.dop_active {
                out_vec.push((
                    "DoP",
                    crate::i18n::t("audio.processing.dop_active").to_owned(),
                    MINT,
                ));
            }
            out_vec
        };
        let chain_h = 84.0 + rows.len() as f32 * 31.0;
        let rect = allocate_audio_card(
            ui,
            w,
            chain_h,
            Icon::Shield,
            crate::i18n::t("audio.processing.title"),
            crate::i18n::t("audio.processing.subtitle"),
            compact,
        );
        let body_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 20.0, rect.top() + 54.0),
            Pos2::new(rect.right() - 20.0, rect.bottom() - 8.0),
        );
        let mut body = ui.new_child(
            UiBuilder::new()
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );
        body.set_width(body_rect.width());
        body.spacing_mut().item_spacing = Vec2::new(0.0, 0.0);
        for (label, value, col) in rows {
            let (r, _) =
                body.allocate_exact_size(Vec2::new(body.available_width(), 30.0), Sense::hover());
            let p = body.painter();
            p.text(
                Pos2::new(r.left(), r.center().y),
                Align2::LEFT_CENTER,
                label,
                regular(10.4),
                TEXT_DIM,
            );
            p.text(
                Pos2::new(r.right(), r.center().y),
                Align2::RIGHT_CENTER,
                fit_text(p, &value, &medium(10.4), r.width() * 0.7),
                medium(10.4),
                col,
            );
            hairline(
                p,
                r.bottom(),
                r.left(),
                r.right(),
                Color32::from_rgb(20, 29, 42),
            );
        }
        body.horizontal(|ui| {
            if ui
                .add_enabled(
                    self.clip_latched,
                    egui::Button::new(crate::i18n::t("audio.processing.reset_clip")),
                )
                .clicked()
            {
                self.clip_latched = false;
                if let Some(engine) = &self.engine {
                    engine.clear_clip();
                }
            }
            ui.label(
                RichText::new(if self.clip_latched {
                    crate::i18n::t("audio.processing.clipping_detected")
                } else {
                    crate::i18n::t("audio.processing.clipping_none")
                })
                .font(regular(9.6))
                .color(if self.clip_latched { DANGER } else { TEXT_DIM }),
            );
        });

        ui.add_space(10.0);

        // Channel card
        let ch_h = 232.0;
        let rect = allocate_audio_card(
            ui,
            w,
            ch_h,
            Icon::Sliders,
            crate::i18n::t("audio.channel.title"),
            crate::i18n::t("audio.channel.subtitle"),
            compact,
        );
        let body_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 20.0, rect.top() + 56.0),
            Pos2::new(rect.right() - 20.0, rect.bottom() - 10.0),
        );
        let mut body = ui.new_child(
            UiBuilder::new()
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );
        body.set_width(body_rect.width());
        body.spacing_mut().item_spacing = Vec2::new(0.0, 4.0);
        let (brow, _) =
            body.allocate_exact_size(Vec2::new(body.available_width(), 30.0), Sense::hover());
        body.painter().text(
            Pos2::new(brow.left(), brow.center().y),
            Align2::LEFT_CENTER,
            crate::i18n::t("audio.channel.balance"),
            medium(10.4),
            TEXT_SOFT,
        );
        let bx = brow.left() + 90.0;
        let bw = (brow.width() - 160.0).max(80.0);
        let mut sui = body.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_size(
                    Pos2::new(bx, brow.center().y - 13.0),
                    Vec2::new(bw, 26.0),
                ))
                .layout(Layout::left_to_right(Align::Center)),
        );
        if let Some(v) =
            custom_slider_value(&mut sui, bw, (audio.channel.balance + 1.0) * 0.5, GOLD)
        {
            audio.channel.balance = (v * 2.0 - 1.0).clamp(-1.0, 1.0);
        }
        body.painter().text(
            Pos2::new(brow.right(), brow.center().y),
            Align2::RIGHT_CENTER,
            format!("{:+.2}", audio.channel.balance),
            regular(9.6),
            TEXT_DIM,
        );
        audio_row_toggle(
            &mut body,
            "Mono",
            crate::i18n::t("audio.channel.mono_subtitle"),
            &mut audio.channel.mono,
        );
        audio_row_toggle(
            &mut body,
            crate::i18n::t("audio.channel.invert_l_title"),
            crate::i18n::t("audio.channel.invert_l_subtitle"),
            &mut audio.channel.invert_left,
        );
        audio_row_toggle(
            &mut body,
            crate::i18n::t("audio.channel.invert_r_title"),
            crate::i18n::t("audio.channel.invert_r_subtitle"),
            &mut audio.channel.invert_right,
        );

        ui.add_space(10.0);

        // Crossfeed card
        let cf_h = 172.0;
        let rect = allocate_audio_card(
            ui,
            w,
            cf_h,
            Icon::Volume,
            crate::i18n::t("audio.crossfeed.title"),
            crate::i18n::t("audio.crossfeed.subtitle"),
            compact,
        );
        let body_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 20.0, rect.top() + 56.0),
            Pos2::new(rect.right() - 20.0, rect.bottom() - 10.0),
        );
        let mut body = ui.new_child(
            UiBuilder::new()
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );
        body.set_width(body_rect.width());
        body.spacing_mut().item_spacing = Vec2::new(4.0, 6.0);
        audio_row_toggle(
            &mut body,
            crate::i18n::t("audio.crossfeed.enable_title"),
            crate::i18n::t("audio.crossfeed.enable_subtitle"),
            &mut audio.crossfeed.enabled,
        );
        let presets = CrossfeedPreset::ALL;
        let labels: Vec<&str> = presets.iter().map(|p| p.label()).collect();
        let cur = presets
            .iter()
            .position(|p| *p == audio.crossfeed.preset)
            .unwrap_or(1);
        if let Some(idx) = chip_row(&mut body, &labels, cur) {
            audio.crossfeed.preset = presets[idx];
        }
        body.label(
            RichText::new(tr!(
                "audio.crossfeed.params",
                delay = format!("{:.2}", audio.crossfeed.preset.params().0),
                cutoff = format!("{:.0}", audio.crossfeed.preset.params().1),
                mix = format!("{:.0}", audio.crossfeed.preset.params().2 * 100.0)
            ))
            .font(regular(9.4))
            .color(TEXT_DIM),
        );

        if audio != self.audio {
            self.apply_audio_processing(audio);
        }
    }

    pub(super) fn audio_tab_room(&mut self, ui: &mut Ui, w: f32, compact: bool) {
        let rect = allocate_audio_card(
            ui,
            w,
            230.0,
            Icon::Sparkle,
            crate::i18n::t("audio.room.title"),
            crate::i18n::t("audio.room.subtitle"),
            compact,
        );
        let body_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 22.0, rect.top() + 62.0),
            Pos2::new(rect.right() - 22.0, rect.bottom() - 14.0),
        );
        let mut body = ui.new_child(
            UiBuilder::new()
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );
        body.set_width(body_rect.width());
        body.add_space(4.0);
        body.label(
            RichText::new(crate::i18n::t("audio.room.body"))
                .font(regular(11.0))
                .color(TEXT_SOFT),
        );
        body.add_space(8.0);
        let _ = body.add_enabled(false, egui::Button::new(crate::i18n::t("audio.room.load")));
        body.label(
            RichText::new(crate::i18n::t("audio.room.note"))
                .font(regular(9.4))
                .color(TEXT_DIM),
        );
    }
}
