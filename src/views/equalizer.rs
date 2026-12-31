use super::*;

impl ShoalApp {
    pub(super) fn audio_tab_equalizer(&mut self, ui: &mut Ui, w: f32, compact: bool) {
        let mut audio = self.audio.clone();

        // Shared EQ mode + preamp card (height follows its actual content)
        let content_top = if compact { 48.0 } else { 60.0 };
        let preamp_block = if audio.auto_headroom { 22.0 } else { 32.0 };
        let top_h = content_top + 3.0 * 38.0 + 4.0 + preamp_block + 12.0;
        let rect = allocate_audio_card(
            ui,
            w,
            top_h,
            Icon::Equalizer,
            crate::i18n::t("audio.eq.title"),
            crate::i18n::t("audio.eq.subtitle"),
            compact,
        );
        let body_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 20.0, rect.top() + content_top),
            Pos2::new(rect.right() - 20.0, rect.bottom() - 10.0),
        );
        let mut body = ui.new_child(
            UiBuilder::new()
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );
        body.set_width(body_rect.width());
        body.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
        audio_row_toggle(
            &mut body,
            crate::i18n::t("audio.eq.graphic_title"),
            crate::i18n::t("audio.eq.graphic_subtitle"),
            &mut audio.eq.enabled,
        );
        audio_row_toggle(
            &mut body,
            crate::i18n::t("audio.eq.parametric_title"),
            crate::i18n::t("audio.eq.parametric_subtitle"),
            &mut audio.peq.enabled,
        );
        let mut preamp_auto = audio.auto_headroom;
        if audio_row_toggle(
            &mut body,
            crate::i18n::t("audio.eq.auto_preamp_title"),
            crate::i18n::t("audio.eq.auto_preamp_subtitle"),
            &mut preamp_auto,
        ) {
            audio.auto_headroom = preamp_auto;
        }
        if !audio.auto_headroom {
            let mut preamp = audio.preamp_db as f32;
            let row = body
                .allocate_exact_size(Vec2::new(body.available_width(), 28.0), Sense::hover())
                .0;
            {
                let p = body.painter();
                p.text(
                    Pos2::new(row.left(), row.center().y),
                    Align2::LEFT_CENTER,
                    crate::i18n::t("audio.eq.preamp"),
                    medium(10.2),
                    TEXT_SOFT,
                );
            }
            let sl_x = row.left() + 54.0;
            let sl_w = (row.width() - 126.0).max(80.0);
            let mut sui = body.new_child(
                UiBuilder::new()
                    .max_rect(Rect::from_min_size(
                        Pos2::new(sl_x, row.center().y - 13.0),
                        Vec2::new(sl_w, 26.0),
                    ))
                    .layout(Layout::left_to_right(Align::Center)),
            );
            if let Some(v) = custom_slider_value(&mut sui, sl_w, (preamp + 24.0) / 36.0, GOLD) {
                preamp = (v * 36.0 - 24.0).clamp(-24.0, 12.0);
                audio.preamp_db = preamp;
            }
            body.painter().text(
                Pos2::new(row.right(), row.center().y),
                Align2::RIGHT_CENTER,
                tr!("units.db_value", value = format!("{:+.1}", preamp))
                    .replace('.', crate::i18n::decimal_point()),
                regular(9.6),
                GOLD,
            );
        } else {
            body.add_space(2.0);
            let sr = self
                .current_track()
                .map(|t| t.sample_rate.max(1))
                .unwrap_or(48_000);
            let auto_db = effective_preamp_db(&audio, sr);
            let text = tr!(
                "audio.eq.auto_preamp_value",
                value = format!("{:+.1}", auto_db)
            )
            .replace('.', crate::i18n::decimal_point());
            body.label(RichText::new(text).font(regular(9.2)).color(TEXT_DIM));
        }

        ui.add_space(10.0);

        // Graphic 15-band card
        let eq_h = if compact { 414.0 } else { 464.0 };
        let rect = allocate_audio_card(
            ui,
            w,
            eq_h,
            Icon::Equalizer,
            crate::i18n::t("audio.eq.graphic_title"),
            crate::i18n::t("audio.eq.bitperfect_note"),
            compact,
        );
        let header_y = rect.top() + if compact { 26.0 } else { 34.0 };
        let sw_rect = Rect::from_center_size(
            Pos2::new(rect.right() - 40.0, header_y),
            Vec2::new(42.0, 24.0),
        );
        let mut sw_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(sw_rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        let mut eq_enabled = audio.eq.enabled;
        if toggle_switch(&mut sw_ui, &mut eq_enabled) {
            audio.eq.enabled = eq_enabled;
        }
        ui.painter().text(
            Pos2::new(rect.right() - 70.0, header_y),
            Align2::RIGHT_CENTER,
            if audio.eq.enabled {
                crate::i18n::t("common.on")
            } else {
                crate::i18n::t("common.off")
            },
            medium(11.0),
            if audio.eq.enabled { MINT } else { TEXT_DIM },
        );

        // Preset chips
        let chips_top = rect.top() + if compact { 44.0 } else { 54.0 };
        let chips_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 20.0, chips_top),
            Pos2::new(
                rect.right() - 16.0,
                chips_top + if compact { 26.0 } else { 28.0 },
            ),
        );
        {
            let mut cui = ui.new_child(
                UiBuilder::new()
                    .max_rect(chips_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            cui.spacing_mut().item_spacing.x = 7.0;
            for (i, name) in EQ_PRESET_NAMES.iter().enumerate() {
                let name = &crate::i18n::t(name);
                if ghost_button(
                    &mut cui,
                    name,
                    None,
                    audio.eq_preset == i,
                    if compact { 24.0 } else { 27.0 },
                )
                .clicked()
                {
                    if i == 0 {
                        audio.eq.gains_db = [0.0; EQ_BAND_COUNT];
                        audio.eq.enabled = false;
                    } else {
                        audio.eq.gains_db = EqSettings::preset(i);
                        audio.eq.enabled = true;
                    }
                    audio.eq_preset = i;
                }
            }
        }

        let chart_pad_x = 20.0;
        let chart_top_off = if compact { 76.0 } else { 88.0 };
        let chart_bottom_off = if compact { 24.0 } else { 26.0 };
        let chart = Rect::from_min_max(
            Pos2::new(rect.left() + chart_pad_x, rect.top() + chart_top_off),
            Pos2::new(rect.right() - chart_pad_x, rect.bottom() - chart_bottom_off),
        );
        let freq_label_h = if compact { 14.0 } else { 16.0 };
        let table = Rect::from_min_max(
            chart.min,
            Pos2::new(chart.right(), chart.bottom() - freq_label_h),
        );
        let group_h = if compact { 20.0 } else { 23.0 };
        let zone_h = if compact { 74.0 } else { 84.0 };
        let plot = Rect::from_min_max(
            Pos2::new(table.left(), table.top() + group_h),
            Pos2::new(table.right(), table.bottom() - zone_h),
        );
        let zone_strip = Rect::from_min_max(Pos2::new(table.left(), plot.bottom()), table.max);
        let gain_label_h = if compact { 14.0 } else { 16.0 };
        let track_top = plot.top() + gain_label_h + 10.0;
        let track_bottom = plot.bottom() - 10.0;
        let max_db = 12.0_f32;
        let cy = (track_top + track_bottom) * 0.5;
        let half = (track_bottom - track_top) * 0.5;
        let col_w = chart.width() / EQ_BAND_COUNT as f32;
        let zone_tints = [GOLD, BLUE, MINT];
        {
            let p = ui.painter();
            let enabled = audio.eq.enabled;
            p.rect_filled(table, 9.0, Color32::from_rgb(10, 17, 27));
            for (zi, (_, start, end)) in EQ_ZONES.iter().enumerate() {
                let x0 = chart.left() + col_w * *start as f32;
                let x1 = chart.left() + col_w * *end as f32;
                let tint = zone_tints[(*start / 5).min(2)];
                let zr =
                    Rect::from_min_max(Pos2::new(x0, plot.top()), Pos2::new(x1, plot.bottom()));
                p.rect_filled(zr, 0.0, with_alpha(tint, if zi % 2 == 0 { 7 } else { 12 }));
                let zl = Rect::from_min_max(
                    Pos2::new(x0, zone_strip.top()),
                    Pos2::new(x1, zone_strip.bottom()),
                );
                p.rect_filled(
                    zl,
                    CornerRadius {
                        nw: 0,
                        ne: 0,
                        sw: if *start == 0 { 9 } else { 0 },
                        se: if *end == 15 { 9 } else { 0 },
                    },
                    with_alpha(tint, if zi % 2 == 0 { 9 } else { 14 }),
                );
                if zi > 0 {
                    p.line_segment(
                        [Pos2::new(x0, plot.top()), Pos2::new(x0, plot.bottom())],
                        Stroke::new(1.0, with_alpha(tint, 28)),
                    );
                    p.line_segment(
                        [
                            Pos2::new(x0, zone_strip.top()),
                            Pos2::new(x0, zone_strip.bottom()),
                        ],
                        Stroke::new(1.0, with_alpha(tint, 34)),
                    );
                }
            }
            for factor in [-0.5f32, 0.0, 0.5] {
                let y = cy - factor * half;
                hairline(
                    p,
                    y,
                    plot.left() + 10.0,
                    plot.right() - 10.0,
                    if factor == 0.0 {
                        Color32::from_rgb(30, 43, 62)
                    } else {
                        Color32::from_rgb(21, 31, 46)
                    },
                );
            }
            for (name, start, end) in EQ_ZONES.iter() {
                let name = &crate::i18n::t(name);
                let x0 = chart.left() + col_w * *start as f32;
                let x1 = chart.left() + col_w * *end as f32;
                let tint = zone_tints[(*start / 5).min(2)];
                let lf = regular(if compact { 7.0 } else { 7.4 });
                let lcol = with_alpha(mix(TEXT_SOFT, tint, 0.45), if enabled { 165 } else { 95 });
                let galley = p.layout_no_wrap((*name).to_owned(), lf, lcol);
                p.add(
                    egui::epaint::TextShape::new(
                        Pos2::new((x0 + x1) * 0.5, zone_strip.center().y),
                        galley,
                        lcol,
                    )
                    .with_angle_and_anchor(-std::f32::consts::FRAC_PI_2, Align2::CENTER_CENTER),
                );
            }
            for (gi, (label, start, end)) in EQ_GROUPS.iter().enumerate() {
                let label = &crate::i18n::t(label);
                let tint = zone_tints[gi];
                let x0 = chart.left() + col_w * *start as f32;
                let x1 = chart.left() + col_w * *end as f32;
                let gr = Rect::from_min_max(
                    Pos2::new(x0 + 3.0, table.top() + 3.0),
                    Pos2::new(x1 - 3.0, table.top() + group_h - 3.0),
                );
                p.rect_filled(gr, 5.0, with_alpha(tint, if gi == 1 { 12 } else { 16 }));
                p.rect_stroke(
                    gr,
                    5.0,
                    Stroke::new(1.0, with_alpha(tint, 72)),
                    StrokeKind::Inside,
                );
                let gf = medium(if compact { 7.6 } else { 8.2 });
                let tw = tracked_width(p, label, &gf, 1.4);
                tracked(
                    p,
                    Pos2::new(
                        gr.center().x - tw * 0.5,
                        gr.center().y - gf.size * 0.5 - 0.5,
                    ),
                    label,
                    gf,
                    mix(TEXT, tint, 0.30),
                    1.4,
                );
            }
            p.rect_stroke(
                table,
                9.0,
                Stroke::new(1.0, Color32::from_rgb(26, 38, 54)),
                StrokeKind::Inside,
            );
        }
        let mut custom_gain: Option<(usize, f32)> = None;
        {
            let enabled = audio.eq.enabled;
            let gain_label_y = plot.top() + gain_label_h * 0.5;
            let freq_label_y = chart.bottom() - freq_label_h * 0.5;
            for i in 0..EQ_BAND_COUNT {
                let cx = chart.left() + col_w * (i as f32 + 0.5);
                let hit = Rect::from_min_max(
                    Pos2::new(cx - col_w * 0.46, plot.top()),
                    Pos2::new(cx + col_w * 0.46, chart.bottom()),
                );
                let resp = ui.interact(
                    hit,
                    Id::unique(("audio_eq_band", i)),
                    Sense::click_and_drag(),
                );
                let hovered = resp.hovered();
                if hovered && enabled {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
                }
                if (resp.clicked() || resp.dragged()) && enabled {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        let db = ((cy - pos.y) / half.max(1.0) * max_db).clamp(-max_db, max_db);
                        let db = (db * 2.0).round() / 2.0;
                        if (db - audio.eq.gains_db[i]).abs() > 0.001 {
                            audio.eq.gains_db[i] = db;
                            custom_gain = Some((i, db));
                        }
                    }
                }
                let p = ui.painter();
                let gain = audio.eq.gains_db[i];
                let accent = if gain >= 0.0 {
                    GOLD_BRIGHT
                } else {
                    Color32::from_rgb(126, 170, 255)
                };
                let tr = Rect::from_center_size(
                    Pos2::new(cx, cy),
                    Vec2::new(4.0, track_bottom - track_top),
                );
                p.rect_filled(
                    tr,
                    2.0,
                    if enabled {
                        Color32::from_rgb(32, 45, 63)
                    } else {
                        Color32::from_rgb(24, 33, 46)
                    },
                );
                let yg = cy - gain / max_db * half;
                let fill = Rect::from_min_max(
                    Pos2::new(cx - 2.0, yg.min(cy)),
                    Pos2::new(cx + 2.0, yg.max(cy)),
                );
                if fill.height() > 0.5 {
                    p.rect_filled(
                        fill,
                        2.0,
                        if enabled {
                            accent
                        } else {
                            with_alpha(accent, 70)
                        },
                    );
                }
                let kr = if compact { 4.4 } else { 4.9 };
                if enabled {
                    p.circle_filled(
                        Pos2::new(cx, yg),
                        if hovered || resp.dragged() {
                            kr + 4.6
                        } else {
                            kr + 2.3
                        },
                        with_alpha(accent, 28),
                    );
                }
                p.circle_filled(
                    Pos2::new(cx, yg),
                    kr,
                    if enabled {
                        Color32::from_rgb(248, 246, 240)
                    } else {
                        Color32::from_rgb(128, 140, 158)
                    },
                );
                p.circle_stroke(
                    Pos2::new(cx, yg),
                    kr,
                    Stroke::new(1.4, if enabled { accent } else { TEXT_DIM }),
                );
                let gf = medium(if compact { 7.8 } else { 8.4 });
                let gtxt = if gain.abs() < 0.05 {
                    "0".to_owned()
                } else if gain > 0.0 {
                    format!("+{gain:.1}")
                } else {
                    format!("{gain:.1}")
                };
                p.text(
                    Pos2::new(cx, gain_label_y),
                    Align2::CENTER_CENTER,
                    gtxt,
                    gf,
                    if !enabled {
                        TEXT_FAINT
                    } else if gain.abs() > 0.05 {
                        accent
                    } else {
                        TEXT_DIM
                    },
                );
                p.text(
                    Pos2::new(cx, freq_label_y),
                    Align2::CENTER_CENTER,
                    EQ_FREQ_LABELS[i],
                    regular(if compact { 7.2 } else { 7.9 }),
                    if enabled { TEXT_DIM } else { TEXT_FAINT },
                );
            }
            if custom_gain.is_some() {
                audio.eq_preset = 99;
            }
        }

        ui.add_space(10.0);

        // Parametric EQ card, sized from its rows and wrapped user-preset chips
        let preset_rows = if audio.presets.is_empty() {
            0
        } else {
            let avail = (w - 40.0).max(120.0);
            let mut rows = 1usize;
            let mut used = 0.0f32;
            for preset in &audio.presets {
                let item_w = text_width(ui.painter(), &preset.name, &medium(12.5)) + 26.0 + 34.0;
                if used > 0.0 && used + item_w > avail {
                    rows += 1;
                    used = item_w;
                } else {
                    used += item_w;
                }
            }
            rows
        };
        let peq_h = 176.0
            + audio.peq.bands.len() as f32 * 40.0
            + if preset_rows > 0 {
                4.0 + preset_rows as f32 * 28.0
            } else {
                0.0
            };
        let rect = allocate_audio_card(
            ui,
            w,
            peq_h,
            Icon::Sliders,
            crate::i18n::t("audio.eq.parametric_title"),
            crate::i18n::t("audio.eq.parametric_card_subtitle"),
            compact,
        );
        let body_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 18.0, rect.top() + 56.0),
            Pos2::new(rect.right() - 18.0, rect.bottom() - 10.0),
        );
        let mut body = ui.new_child(
            UiBuilder::new()
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );
        body.set_width(body_rect.width());
        body.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
        let mut peq_on = audio.peq.enabled;
        if audio_row_toggle(
            &mut body,
            crate::i18n::t("audio.eq.parametric_enable"),
            crate::i18n::t("audio.eq.parametric_enable_subtitle"),
            &mut peq_on,
        ) {
            audio.peq.enabled = peq_on;
        }
        let mut remove_idx: Option<usize> = None;
        for (idx, band) in audio.peq.bands.iter_mut().enumerate() {
            let (row, _) =
                body.allocate_exact_size(Vec2::new(body.available_width(), 36.0), Sense::hover());
            body.painter()
                .rect_filled(row, 8.0, Color32::from_rgb(12, 19, 30));
            body.painter()
                .rect_stroke(row, 8.0, Stroke::new(1.0, BORDER_SOFT), StrokeKind::Inside);
            let mut rui = body.new_child(
                UiBuilder::new()
                    .max_rect(row.shrink2(Vec2::new(8.0, 4.0)))
                    .layout(Layout::left_to_right(Align::Center)),
            );
            rui.spacing_mut().item_spacing.x = 6.0;
            rui.checkbox(&mut band.enabled, "");
            egui::ComboBox::from_id_salt(("peq_kind", idx))
                .width(86.0)
                .selected_text(band.kind.label())
                .show_ui(&mut rui, |ui| {
                    for kind in [
                        PeqFilterKind::Peaking,
                        PeqFilterKind::LowShelf,
                        PeqFilterKind::HighShelf,
                        PeqFilterKind::HighPass,
                        PeqFilterKind::LowPass,
                    ] {
                        ui.selectable_value(&mut band.kind, kind, kind.label());
                    }
                });
            rui.add(
                egui::DragValue::new(&mut band.freq_hz)
                    .speed(5.0)
                    .range(20.0..=20000.0)
                    .suffix(crate::i18n::t("units.hz_suffix")),
            );
            if band.kind.uses_gain() {
                rui.add(
                    egui::DragValue::new(&mut band.gain_db)
                        .speed(0.2)
                        .range(-24.0..=24.0)
                        .suffix(crate::i18n::t("units.db_suffix")),
                );
            } else {
                egui::ComboBox::from_id_salt(("peq_slope", idx))
                    .width(66.0)
                    .selected_text(tr!("units.per_oct", slope = band.slope_db_oct))
                    .show_ui(&mut rui, |ui| {
                        for slope in [6u8, 12, 24, 36, 48] {
                            ui.selectable_value(
                                &mut band.slope_db_oct,
                                slope,
                                tr!("units.db_per_oct", slope = slope),
                            );
                        }
                    });
            }
            if band.kind.uses_q() {
                rui.add(
                    egui::DragValue::new(&mut band.q)
                        .speed(0.05)
                        .range(0.1..=10.0)
                        .prefix("Q "),
                );
            }
            egui::ComboBox::from_id_salt(("peq_ch", idx))
                .width(52.0)
                .selected_text(band.channel.label())
                .show_ui(&mut rui, |ui| {
                    for ch in [PeqChannel::Both, PeqChannel::Left, PeqChannel::Right] {
                        ui.selectable_value(&mut band.channel, ch, ch.label());
                    }
                });
            if rui.small_button("×").clicked() {
                remove_idx = Some(idx);
            }
        }
        if let Some(idx) = remove_idx {
            audio.peq.bands.remove(idx);
        }
        if body.button(crate::i18n::t("audio.eq.add_band")).clicked() {
            audio.peq.bands.push(PeqBand {
                enabled: true,
                ..PeqBand::default()
            });
        }

        // User presets row
        {
            body.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let te = egui::TextEdit::singleline(&mut self.eq_preset_name)
                    .hint_text(crate::i18n::t("audio.eq.preset_name_hint"))
                    .desired_width(170.0);
                ui.add(te);
                if ui
                    .add_enabled(
                        !self.eq_preset_name.trim().is_empty(),
                        egui::Button::new(crate::i18n::t("audio.eq.save_preset")),
                    )
                    .clicked()
                {
                    let name = self.eq_preset_name.trim().to_string();
                    let preset = EqPreset {
                        name: name.clone(),
                        eq: audio.eq,
                        peq: audio.peq.clone(),
                        preamp_db: audio.preamp_db,
                        auto_headroom: audio.auto_headroom,
                    };
                    if let Some(existing) = audio.presets.iter_mut().find(|p| p.name == name) {
                        *existing = preset;
                    } else {
                        audio.presets.push(preset);
                    }
                }
            });
            if !audio.presets.is_empty() {
                let mut load_idx: Option<usize> = None;
                let mut remove_idx: Option<usize> = None;
                body.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                    for (idx, preset) in audio.presets.iter().enumerate() {
                        if ghost_button(ui, &preset.name, None, false, 24.0).clicked() {
                            load_idx = Some(idx);
                        }
                        if ui.small_button("×").clicked() {
                            remove_idx = Some(idx);
                        }
                    }
                });
                if let Some(idx) = load_idx {
                    if let Some(p) = audio.presets.get(idx).cloned() {
                        audio.eq = p.eq;
                        audio.peq = p.peq;
                        audio.preamp_db = p.preamp_db;
                        audio.auto_headroom = p.auto_headroom;
                        audio.eq_preset = 99;
                    }
                }
                if let Some(idx) = remove_idx {
                    audio.presets.remove(idx);
                }
            }
        }

        if audio != self.audio {
            self.apply_audio_processing(audio);
        }
    }
}
