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
            let (msg, col) = if sv.dop_active {
                (crate::i18n::t("audio.status_dop"), MINT)
            } else if dsd_source && !self.audio.dsp_active() {
                (crate::i18n::t("audio.status_dsd_pcm"), GOLD)
            } else if sv.bit_perfect {
                (crate::i18n::t("audio.status_bit_perfect"), MINT)
            } else if sv.resampled {
                (crate::i18n::t("audio.status_resampled"), GOLD)
            } else if sv.eq_active {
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
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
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
            self.audio_tab = tab;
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
        let badges: Vec<(&str, Color32)> = if sv.dop_active {
            vec![("DOP", MINT)]
        } else if sv.bit_perfect {
            vec![(crate::i18n::t("signal.badge_bit_perfect"), MINT)]
        } else if self.audio.dsp_active() {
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
