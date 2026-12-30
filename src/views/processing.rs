use super::*;

impl ShoalApp {
    pub(super) fn audio_tab_processing(&mut self, ui: &mut Ui, w: f32, compact: bool) {
        let mut audio = self.audio.clone();
        let sv = self.signal_view();

        // DSP chain status card
        let rows: Vec<(&str, String, Color32)> = {
            let out = if sv.resampled {
                format!(
                    "Ресемплинг {} → {}",
                    fmt_rate(sv.source_rate),
                    fmt_rate(sv.out_rate)
                )
            } else if sv.out_rate > 0 {
                format!("Без изменений · {}", fmt_rate(sv.out_rate))
            } else {
                "Без изменений".to_owned()
            };
            let leveling = match audio.leveling.mode {
                LevelingMode::Off => ("Выравнивание R128", "Выключено".to_owned(), TEXT_FAINT),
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
                        "Выравнивание R128",
                        format!("{} · gain {gain:+.1} дБ", mode.label()),
                        if gain.abs() > 0.01 { GOLD } else { TEXT_DIM },
                    )
                }
            };
            let graphic = if audio.eq.is_active() {
                ("Графический EQ", "Активен · 15 полос".to_owned(), GOLD)
            } else if audio.eq.enabled {
                ("Графический EQ", "Включён, полосы на нуле".to_owned(), MINT)
            } else {
                ("Графический EQ", "Выключен".to_owned(), TEXT_FAINT)
            };
            let peq = if audio.peq.is_active() {
                (
                    "Параметрический EQ",
                    format!(
                        "Активен · {} полос",
                        audio.peq.bands.iter().filter(|b| b.is_active()).count()
                    ),
                    GOLD,
                )
            } else if audio.peq.enabled {
                (
                    "Параметрический EQ",
                    "Включён, активных полос нет".to_owned(),
                    MINT,
                )
            } else {
                ("Параметрический EQ", "Выключен".to_owned(), TEXT_FAINT)
            };
            let preamp = if audio.auto_headroom {
                ("Preamp", "Авто-голова (auto-headroom)".to_owned(), GOLD)
            } else if audio.preamp_db.abs() > 0.05 {
                (
                    "Preamp",
                    format!("{:.1} дБ", audio.preamp_db).replace('.', ","),
                    GOLD,
                )
            } else {
                ("Preamp", "0 дБ".to_owned(), TEXT_FAINT)
            };
            let channel = if audio.channel.is_active() {
                (
                    "Каналы",
                    format!(
                        "Баланс {:+.2} · {}{}",
                        audio.channel.balance,
                        if audio.channel.mono { "Mono" } else { "Stereo" },
                        if audio.channel.invert_left || audio.channel.invert_right {
                            " · фаза"
                        } else {
                            ""
                        }
                    ),
                    GOLD,
                )
            } else {
                ("Каналы", "Стерео · без изменений".to_owned(), TEXT_FAINT)
            };
            let cross = if audio.crossfeed.enabled {
                (
                    "Crossfeed",
                    format!("Включён · {}", audio.crossfeed.preset.label()),
                    GOLD,
                )
            } else {
                ("Crossfeed", "Выключен".to_owned(), TEXT_FAINT)
            };
            let loud = if audio.volume.loudness {
                ("Loudness", "Включена".to_owned(), GOLD)
            } else {
                ("Loudness", "Выключена".to_owned(), TEXT_FAINT)
            };
            let vol = match audio.volume.mode {
                VolumeMode::Disabled => (
                    "Громкость",
                    "Отключена (внешний регулятор)".to_owned(),
                    TEXT_SOFT,
                ),
                VolumeMode::Internal => (
                    "Громкость",
                    if audio.volume.muted {
                        "Mute".to_owned()
                    } else {
                        format!("{:.1} дБ", audio.volume.level_db).replace('.', ",")
                    },
                    if audio.volume_active() { GOLD } else { MINT },
                ),
            };
            let clip = if audio.volume.clip_protection {
                (
                    "Clip protection",
                    "Включена (плавный лимитер)".to_owned(),
                    MINT,
                )
            } else {
                ("Clip protection", "Выключена".to_owned(), TEXT_FAINT)
            };
            let mut out_vec = vec![
                ("Output Format", out, GOLD),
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
                out_vec.push(("DoP", "Активен · DSP обходится".to_owned(), MINT));
            }
            out_vec
        };
        let chain_h = 84.0 + rows.len() as f32 * 31.0;
        let rect = allocate_audio_card(
            ui,
            w,
            chain_h,
            Icon::Shield,
            "DSP-цепочка",
            "Порядок обработки и причины обхода",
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
                .add_enabled(self.clip_latched, egui::Button::new("Сбросить клип"))
                .clicked()
            {
                self.clip_latched = false;
                if let Some(engine) = &self.engine {
                    engine.clear_clip();
                }
            }
            ui.label(
                RichText::new(if self.clip_latched {
                    "Был клиппинг"
                } else {
                    "Клиппинг не зафиксирован"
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
            "Канал и полярность",
            "Баланс, моно-сумма, инверсия фазы L/R",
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
            "Баланс L/R",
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
            "Суммировать L/R в моно",
            &mut audio.channel.mono,
        );
        audio_row_toggle(
            &mut body,
            "Инверсия L",
            "Reverse polarity левого канала",
            &mut audio.channel.invert_left,
        );
        audio_row_toggle(
            &mut body,
            "Инверсия R",
            "Reverse polarity правого канала",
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
            "Crossfeed для наушников",
            "Короткая задержка и НЧ-фильтр противоположного канала",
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
            "Включить Crossfeed",
            "Снижает утомляемость жёсткого стерео в наушниках",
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
            RichText::new(format!(
                "Задержка {:.2} мс · срез {:.0} Гц · mix {:.0}%",
                audio.crossfeed.preset.params().0,
                audio.crossfeed.preset.params().1,
                audio.crossfeed.preset.params().2 * 100.0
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
            "Convolution / Room Correction",
            "Задел на будущее · модуль появится позже",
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
        body.label(RichText::new("Здесь появится загрузка импульсных откликов (WAV/CFG), нормализация громкости фильтра и авторесемплинг под частоту вывода.").font(regular(11.0)).color(TEXT_SOFT));
        body.add_space(8.0);
        let _ = body.add_enabled(false, egui::Button::new("Загрузить импульсный отклик…"));
        body.label(RichText::new("Настройки уже зарезервированы в settings.json (audio.room) — модуль можно включать в следующих этапах без миграции файла.").font(regular(9.4)).color(TEXT_DIM));
    }
}
