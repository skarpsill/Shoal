use super::*;

impl ShoalApp {
    // ── Audio settings ────────────────────────────────────────────────
    pub(crate) fn view_audio(&mut self, ui: &mut Ui) {
        let w = ui.available_width();
        let compact = ui.available_height() < 620.0;
        let sv = self.signal_view();
        let dsd_source = self.current_track().map(|t| t.is_dsd()).unwrap_or(false);

        // Top banner row
        let ban_h = if compact { 20.0 } else { 24.0 };
        let (ban, _) = ui.allocate_exact_size(Vec2::new(w, ban_h), Sense::hover());
        {
            let p = ui.painter();
            tracked(
                p,
                Pos2::new(ban.left(), ban.center().y - 5.0),
                crate::i18n::t("audio.overline"),
                medium(if compact { 8.8 } else { 9.2 }),
                GOLD,
                1.7,
            );
            let (msg, col) = if sv.out_rate == 0 {
                (crate::i18n::t("audio.stopped"), TEXT_DIM)
            } else if sv.native_dsd_active {
                (crate::i18n::t("audio.status_native"), MINT)
            } else if sv.dop_active {
                (crate::i18n::t("audio.status_dop"), MINT)
            } else if sv.mp3_enhance_active {
                (crate::i18n::t("audio.status_mp3"), GOLD)
            } else if dsd_source {
                (crate::i18n::t("audio.status_dsd_pcm"), GOLD)
            } else if sv.bit_perfect {
                (crate::i18n::t("audio.status_bit_perfect"), MINT)
            } else if sv.resampled {
                (crate::i18n::t("audio.status_resampled"), GOLD)
            } else if sv.dsp_active {
                (crate::i18n::t("audio.status_dsp"), GOLD)
            } else {
                (crate::i18n::t("audio.status_no_processing"), TEXT_SOFT)
            };
            let f = regular(if compact { 10.4 } else { 11.2 });
            p.text(
                Pos2::new(ban.right() - 12.0, ban.center().y),
                Align2::RIGHT_CENTER,
                msg,
                f,
                col,
            );
        }
        ui.add_space(4.0);

        // Settings tabs
        let mut new_tab: Option<AudioTab> = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            for tab in AudioTab::ALL {
                if ghost_button(
                    ui,
                    tab.label(),
                    None,
                    self.audio_tab == tab,
                    if compact { 26.0 } else { 30.0 },
                )
                .clicked()
                {
                    new_tab = Some(tab);
                }
            }
        });
        if let Some(tab) = new_tab {
            if self.audio_tab != tab {
                self.audio_tab = tab;
                self.persist_session();
            }
        }
        ui.add_space(6.0);

        self.audio_status_strip(ui, w, compact);
        if let Some(stats) = self.engine.as_ref().and_then(|e| e.pcm_stats()) {
            if stats.callbacks > 0 {
                if stats.lock_misses + stats.data_underruns + stats.device_errors > 0 {
                    ui.label(
                        RichText::new(tr!(
                            "audio.pcm_diagnostics",
                            lock = stats.lock_misses,
                            data = stats.data_underruns,
                            device = stats.device_errors
                        ))
                        .font(regular(11.))
                        .color(GOLD),
                    );
                }
                let ms = |ns: u64| format!("{:.1}", ns as f64 / 1_000_000.0);
                ui.label(
                    RichText::new(tr!(
                        "audio.pcm_timings",
                        decode = ms(stats.decode.p95_ns),
                        dsp = ms(stats.dsp.p95_ns),
                        render = ms(stats.render.p95_ns),
                        load = format!("{:.1}", stats.max_render_permille as f64 / 10.0),
                        fill = format!("{:.1}", stats.min_fill_permille as f64 / 10.0)
                    ))
                    .font(regular(11.))
                    .color(TEXT_SOFT),
                );
            }
        }
        ui.add_space(6.0);

        ScrollArea::vertical()
            .id_salt(("aura_audio_tab_scroll", self.audio_tab.key()))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                match self.audio_tab {
                    AudioTab::Output => self.audio_tab_output(ui, w, compact),
                    AudioTab::Equalizer => self.audio_tab_equalizer(ui, w, compact),
                    AudioTab::Volume => self.audio_tab_volume(ui, w, compact),
                    AudioTab::Processing => self.audio_tab_processing(ui, w, compact),
                    AudioTab::Room => self.audio_tab_room(ui, w, compact),
                    AudioTab::Mp3Experimental => self.audio_tab_mp3(ui, w, compact),
                }
                ui.add_space(10.0);
            });
    }

    fn audio_status_strip(&mut self, ui: &mut Ui, w: f32, compact: bool) {
        let sv = self.signal_view();
        let h = if compact { 46.0 } else { 54.0 };
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
        let reset_clicked = resp.clicked();
        let p = ui.painter();
        p.rect_filled(rect, 12.0, Color32::from_rgb(12, 19, 30));
        p.rect_stroke(
            rect,
            12.0,
            Stroke::new(1.0, BORDER_SOFT),
            StrokeKind::Inside,
        );

        let track = self.current_track();
        let src_line = track
            .map(|t| {
                format!(
                    "{} · {} / {}",
                    t.format.to_uppercase(),
                    t.bit_depth_label(),
                    t.rate_khz_label()
                )
            })
            .unwrap_or_else(|| crate::i18n::t("audio.source_none").to_owned());
        let out_line = if sv.out_rate > 0 {
            format!(
                "{} · {} · {}",
                sv.device_name,
                fmt_rate(sv.out_rate),
                sv.format_label
            )
        } else {
            tr!("audio.output_not_open", output = sv.device_name)
        };
        let label_col = TEXT_DIM;
        let value_col = TEXT_SOFT;
        let x0 = rect.left() + 14.0;
        p.text(
            Pos2::new(x0, rect.top() + if compact { 14.0 } else { 17.0 }),
            Align2::LEFT_CENTER,
            fit_text(p, &src_line, &regular(10.0), rect.width() * 0.42),
            regular(10.0),
            value_col,
        );
        p.text(
            Pos2::new(x0, rect.top() + if compact { 31.0 } else { 36.0 }),
            Align2::LEFT_CENTER,
            fit_text(p, &out_line, &regular(9.6), rect.width() * 0.42),
            regular(9.6),
            label_col,
        );

        // Peak L/R meters (the right-hand column is reserved for the clip state)
        let clip_reserve = 66.0;
        let meter_right = rect.right() - 16.0 - clip_reserve;
        let meter_w = if compact { 112.0 } else { 136.0 };
        let meter_left = meter_right - meter_w;
        let peak_to_db = |v: f32| -> f32 {
            if v <= 1e-6 {
                -60.0
            } else {
                (20.0 * v.log10()).clamp(-60.0, 3.0)
            }
        };
        let pl = peak_to_db(self.peak_l);
        let pr = peak_to_db(self.peak_r);
        let bar = |y: f32, val: f32, label: &str| {
            let label_w = 12.0;
            p.text(
                Pos2::new(meter_left, y),
                Align2::LEFT_CENTER,
                label,
                medium(8.2),
                TEXT_DIM,
            );
            let track = Rect::from_min_max(
                Pos2::new(meter_left + label_w, y - 3.0),
                Pos2::new(meter_right - 34.0, y + 3.0),
            );
            p.rect_filled(track, 3.0, Color32::from_rgb(22, 31, 45));
            let frac = ((val + 60.0) / 60.0).clamp(0.0, 1.0);
            if frac > 0.0 {
                let fill = Rect::from_min_max(
                    track.min,
                    Pos2::new(track.left() + track.width() * frac, track.bottom()),
                );
                let col = if val > -0.1 {
                    DANGER
                } else if val > -6.0 {
                    GOLD
                } else {
                    MINT
                };
                p.rect_filled(fill, 3.0, col);
            }
            p.text(
                Pos2::new(meter_right, y),
                Align2::RIGHT_CENTER,
                if val <= -59.5 {
                    "−∞".to_owned()
                } else {
                    format!("{val:.1}")
                },
                regular(8.6),
                if val > -0.1 { DANGER } else { TEXT_DIM },
            );
        };
        let bar_y1 = rect.top() + if compact { 15.0 } else { 18.0 };
        let bar_y2 = rect.top() + if compact { 31.0 } else { 36.0 };
        bar(bar_y1, pl, "L");
        bar(bar_y2, pr, "R");

        // Badges in the middle
        let midpoint = rect.left() + rect.width() * 0.56;
        let mut badge_x = midpoint;
        let badges: Vec<(&str, Color32)> = if sv.out_rate == 0 {
            vec![]
        } else if sv.native_dsd_active {
            vec![("DSD · NATIVE", MINT)]
        } else if sv.dop_active {
            vec![("DOP", MINT)]
        } else if sv.mp3_enhance_active {
            vec![(crate::i18n::t("signal.badge_mp3"), GOLD)]
        } else if sv.bit_perfect {
            vec![(crate::i18n::t("signal.badge_bit_perfect"), MINT)]
        } else if sv.dsp_active {
            vec![("DSP", GOLD)]
        } else if sv.resampled {
            vec![(crate::i18n::t("audio.badge_resampled"), GOLD)]
        } else {
            vec![("PCM", TEXT_SOFT)]
        };
        for (text, col) in badges {
            let f = medium(8.0);
            let tw = tracked_width(p, text, &f, 1.0) + 36.0;
            if badge_x + tw < meter_left - 14.0 {
                let br = Rect::from_min_size(
                    Pos2::new(badge_x, rect.center().y - 12.0),
                    Vec2::new(tw, 24.0),
                );
                pill(
                    p,
                    br,
                    with_alpha(col, 18),
                    with_alpha(col, 90),
                    text,
                    f,
                    col,
                    Some(col),
                    1.0,
                );
                badge_x += tw + 6.0;
            }
        }

        // Clip indicator/reset, vertically centred in its own column
        let clip_text = if self.clip_latched {
            crate::i18n::t("audio.clip_reset")
        } else if self.audio.volume.clip_protection {
            crate::i18n::t("audio.clip_ok")
        } else {
            crate::i18n::t("audio.clip_off")
        };
        let clip_col = if self.clip_latched {
            DANGER
        } else if self.audio.volume.clip_protection {
            MINT
        } else {
            TEXT_FAINT
        };
        p.text(
            Pos2::new(rect.right() - 16.0 - clip_reserve * 0.5, rect.center().y),
            Align2::CENTER_CENTER,
            clip_text,
            medium(7.8),
            clip_col,
        );
        if reset_clicked && self.clip_latched {
            self.clip_latched = false;
            if let Some(engine) = &self.engine {
                engine.clear_clip();
            }
        }
    }
}

fn mp3_slider_row(ui: &mut Ui, label: &str, value: &mut f32) -> bool {
    let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), Sense::hover());
    let p = ui.painter();
    p.text(
        Pos2::new(row.left() + 2.0, row.top() + 10.0),
        Align2::LEFT_CENTER,
        label,
        medium(10.8),
        TEXT_SOFT,
    );
    p.text(
        Pos2::new(row.right() - 2.0, row.top() + 10.0),
        Align2::RIGHT_CENTER,
        format!("{:.0}%", value.clamp(0.0, 1.0) * 100.0),
        medium(10.8),
        if *value > 0.0001 {
            GOLD_BRIGHT
        } else {
            TEXT_DIM
        },
    );
    let mut sui = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_size(
                Pos2::new(row.left(), row.top() + 16.0),
                Vec2::new(row.width() - 4.0, 26.0),
            ))
            .layout(Layout::left_to_right(Align::Center)),
    );
    let before = *value;
    if let Some(v) = custom_slider_value(&mut sui, row.width() - 4.0, *value, GOLD) {
        *value = ((v * 100.0).round() / 100.0).clamp(0.0, 1.0);
    }
    (*value - before).abs() > f32::EPSILON
}

fn mp3_ceiling_row(ui: &mut Ui, value: &mut f32) -> bool {
    let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), Sense::hover());
    let p = ui.painter();
    p.text(
        Pos2::new(row.left() + 2.0, row.top() + 10.0),
        Align2::LEFT_CENTER,
        crate::i18n::t("audio.mp3.ceiling"),
        medium(10.8),
        TEXT_SOFT,
    );
    p.text(
        Pos2::new(row.right() - 2.0, row.top() + 10.0),
        Align2::RIGHT_CENTER,
        tr!("units.db_value", value = format!("{:.1}", *value))
            .replace('.', crate::i18n::decimal_point()),
        medium(10.8),
        GOLD_BRIGHT,
    );
    let mut sui = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_size(
                Pos2::new(row.left(), row.top() + 16.0),
                Vec2::new(row.width() - 4.0, 26.0),
            ))
            .layout(Layout::left_to_right(Align::Center)),
    );
    let before = *value;
    let norm = ((*value + 3.0) / 2.9).clamp(0.0, 1.0);
    if let Some(v) = custom_slider_value(&mut sui, row.width() - 4.0, norm, GOLD) {
        *value = ((-3.0 + v * 2.9) * 10.0).round() / 10.0;
        *value = value.clamp(-3.0, -0.1);
    }
    (*value - before).abs() > 1e-6
}

fn mp3_cutoff_row(ui: &mut Ui, cutoff_hz: &mut u32) -> bool {
    let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), Sense::hover());
    let p = ui.painter();
    p.text(
        Pos2::new(row.left() + 2.0, row.top() + 10.0),
        Align2::LEFT_CENTER,
        crate::i18n::t("audio.mp3.cutoff"),
        medium(10.8),
        TEXT_SOFT,
    );
    let khz =
        format!("{:.1}", *cutoff_hz as f32 / 1000.0).replace('.', crate::i18n::decimal_point());
    p.text(
        Pos2::new(row.right() - 2.0, row.top() + 10.0),
        Align2::RIGHT_CENTER,
        tr!("units.khz", value = khz),
        medium(10.8),
        GOLD_BRIGHT,
    );
    let mut sui = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_size(
                Pos2::new(row.left(), row.top() + 16.0),
                Vec2::new(row.width() - 4.0, 26.0),
            ))
            .layout(Layout::left_to_right(Align::Center)),
    );
    let before = *cutoff_hz;
    let norm = (((*cutoff_hz).saturating_sub(8_000)) as f32 / 12_000.0).clamp(0.0, 1.0);
    if let Some(v) = custom_slider_value(&mut sui, row.width() - 4.0, norm, GOLD) {
        *cutoff_hz = (8_000.0 + v * 12_000.0).round() as u32;
        *cutoff_hz = (*cutoff_hz).clamp(8_000, 20_000);
    }
    *cutoff_hz != before
}

impl ShoalApp {
    pub(super) fn audio_tab_mp3(&mut self, ui: &mut Ui, w: f32, compact: bool) {
        let mut audio = self.audio.clone();
        let mut s = audio.mp3_enhance;
        let rect = allocate_audio_card(
            ui,
            w,
            if compact { 596.0 } else { 624.0 },
            Icon::Sliders,
            crate::i18n::t("audio.mp3.title"),
            crate::i18n::t("audio.mp3.warning"),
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

        audio_row_toggle(
            &mut body,
            crate::i18n::t("audio.mp3.enable"),
            crate::i18n::t("audio.mp3.enable_hint"),
            &mut s.enabled,
        );

        let track = self.current_track().cloned();
        let out_rate = self
            .engine
            .as_ref()
            .map(|e| e.info().sample_rate)
            .filter(|r| *r > 0)
            .or_else(|| track.as_ref().map(|t| t.sample_rate))
            .unwrap_or(48_000);
        let bitrate = track
            .as_ref()
            .map(|t| t.bitrate_kbps.min(u16::MAX as u32) as u16)
            .unwrap_or(0);
        let estimated_cutoff = estimated_mp3_cutoff_hz(bitrate);
        let active_on_stream = self
            .engine
            .as_ref()
            .is_some_and(|e| e.info().mp3_enhance_active);

        // Status line for the current source and gate hint.
        let status = if let Some(track) = &track {
            if track.is_mp3() {
                let cutoff = s.cutoff_hz.unwrap_or(estimated_cutoff);
                tr!(
                    "audio.mp3.status_track",
                    kbps = bitrate,
                    rate = out_rate,
                    hz = cutoff
                )
            } else {
                crate::i18n::t("audio.mp3.status_not_mp3").to_owned()
            }
        } else {
            crate::i18n::t("audio.mp3.status_no_track").to_owned()
        };
        body.label(
            RichText::new(status)
                .font(regular(10.2))
                .color(if active_on_stream { MINT } else { TEXT_SOFT }),
        );
        if let Some(track) = &track {
            if track.is_mp3() && s.enabled && s.cutoff_hz.is_none() && bitrate > 160 {
                body.label(
                    RichText::new(crate::i18n::t("audio.mp3.gate_hint"))
                        .font(regular(9.8))
                        .color(GOLD),
                );
            }
        }
        if s.enabled {
            let state = if active_on_stream {
                (crate::i18n::t("audio.mp3.status_active"), MINT)
            } else {
                (crate::i18n::t("audio.mp3.status_waiting"), TEXT_DIM)
            };
            body.label(RichText::new(state.0).font(regular(9.8)).color(state.1));
        }
        ui.allocate_space(Vec2::new(0.0, 2.0));

        section_caption(&mut body, crate::i18n::t("audio.mp3.preset_caption"));
        let selected_preset = if !s.enabled {
            Some(0usize)
        } else if s == {
            let mut soft = Mp3EnhanceSettings::soft();
            soft.enabled = true;
            soft
        } {
            Some(1usize)
        } else if s == Mp3EnhanceSettings::medium() {
            Some(2usize)
        } else {
            None
        };
        body.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            let presets = [
                (0usize, crate::i18n::t("audio.mp3.preset_off")),
                (1usize, crate::i18n::t("audio.mp3.preset_soft")),
                (2usize, crate::i18n::t("audio.mp3.preset_medium")),
            ];
            for (idx, label) in presets {
                if ghost_button(ui, label, None, selected_preset == Some(idx), 26.0).clicked() {
                    s = match idx {
                        0 => Mp3EnhanceSettings::default(),
                        1 => Mp3EnhanceSettings::soft(),
                        _ => Mp3EnhanceSettings::medium(),
                    };
                }
            }
        });

        section_caption(&mut body, crate::i18n::t("audio.mp3.tools_caption"));
        mp3_slider_row(
            &mut body,
            crate::i18n::t("audio.mp3.mix"),
            &mut s.master_mix,
        );
        mp3_slider_row(&mut body, crate::i18n::t("audio.mp3.air"), &mut s.air);
        mp3_slider_row(
            &mut body,
            crate::i18n::t("audio.mp3.softness"),
            &mut s.softness,
        );
        mp3_slider_row(&mut body, crate::i18n::t("audio.mp3.drive"), &mut s.drive);

        // Cutoff mode: automatic per-bitrate estimate or manual 8..20 kHz.
        let mut manual = s.cutoff_hz.is_some();
        let auto_label = crate::i18n::t("audio.mp3.cutoff_auto_short");
        let manual_label = crate::i18n::t("audio.mp3.cutoff_manual");
        if let Some(idx) = chip_row(&mut body, &[auto_label, manual_label], usize::from(manual)) {
            manual = idx == 1;
            if manual {
                s.cutoff_hz = Some(estimated_cutoff.clamp(8_000, 20_000));
            } else {
                s.cutoff_hz = None;
            }
        }
        if let Some(cutoff) = &mut s.cutoff_hz {
            mp3_cutoff_row(&mut body, cutoff);
        } else {
            body.label(
                RichText::new(tr!(
                    "audio.mp3.cutoff_auto",
                    hz = estimated_cutoff,
                    kbps = bitrate
                ))
                .font(regular(10.2))
                .color(TEXT_SOFT),
            );
        }
        mp3_ceiling_row(&mut body, &mut s.limiter_ceiling_db);

        if s != audio.mp3_enhance {
            audio.mp3_enhance = s;
            self.apply_audio_processing(audio);
        }
    }
}
