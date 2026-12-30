use super::*;

impl ShoalApp {
    pub(super) fn audio_tab_output(&mut self, ui: &mut Ui, w: f32, compact: bool) {
        let mut audio = self.audio.clone();
        let mut select_idx: Option<usize> = None;
        let devices = self.output_devices.clone();
        let selected_device = self.selected_device;

        // Device card
        let dev_h = if compact { 252.0 } else { 286.0 };
        let rect = allocate_audio_card(
            ui,
            w,
            dev_h,
            Icon::Device,
            "Устройство вывода",
            "Полный список устройств · нативный путь",
            compact,
        );
        let body_rect = Rect::from_min_max(
            Pos2::new(
                rect.left() + 18.0,
                rect.top() + if compact { 46.0 } else { 58.0 },
            ),
            Pos2::new(rect.right() - 18.0, rect.bottom() - 10.0),
        );
        let mut body = ui.new_child(
            UiBuilder::new()
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );
        body.set_width(body_rect.width());
        body.spacing_mut().item_spacing = Vec2::new(0.0, 3.0);
        let list_max = if compact { 144.0 } else { 166.0 };
        ScrollArea::vertical()
            .id_salt("audio_output_devices")
            .max_height(list_max)
            .auto_shrink([false, true])
            .show(&mut body, |ui| {
                let row_h = if compact { 27.0 } else { 30.0 };
                for (i, d) in devices.iter().enumerate() {
                    let selected = i == selected_device && !d.raw_name.is_empty();
                    let (row, r) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), row_h),
                        Sense::click(),
                    );
                    let hovered = r.hovered();
                    if hovered {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let p = ui.painter();
                    p.rect(
                        row,
                        8.0,
                        if selected {
                            with_alpha(GOLD, 20)
                        } else if hovered {
                            CARD_HOVER
                        } else {
                            Color32::from_rgb(12, 18, 28)
                        },
                        Stroke::new(
                            1.0,
                            if selected {
                                with_alpha(GOLD, 100)
                            } else if hovered {
                                with_alpha(GOLD, 50)
                            } else {
                                BORDER_SOFT
                            },
                        ),
                        StrokeKind::Inside,
                    );
                    let rc = Pos2::new(row.left() + 16.0, row.center().y);
                    p.circle_stroke(
                        rc,
                        6.2,
                        Stroke::new(1.4, if selected { GOLD_BRIGHT } else { TEXT_DIM }),
                    );
                    if selected {
                        p.circle_filled(rc, 3.2, GOLD_BRIGHT);
                    }
                    let nf = medium(if compact { 10.8 } else { 11.4 });
                    p.text(
                        Pos2::new(row.left() + 31.0, row.center().y),
                        Align2::LEFT_CENTER,
                        fit_text(p, &d.display_name, &nf, row.width() - 110.0),
                        nf,
                        if selected { TEXT } else { TEXT_SOFT },
                    );
                    if d.is_direct() {
                        p.text(
                            Pos2::new(row.right() - 10.0, row.center().y),
                            Align2::RIGHT_CENTER,
                            "DIRECT",
                            medium(7.2),
                            GOLD_BRIGHT,
                        );
                    } else if d.is_default {
                        p.text(
                            Pos2::new(row.right() - 10.0, row.center().y),
                            Align2::RIGHT_CENTER,
                            "DEFAULT",
                            medium(7.2),
                            TEXT_DIM,
                        );
                    }
                    if r.hovered() && !self.screenshot_mode {
                        r.clone()
                            .on_hover_text(format!("{}\n{}", d.raw_name, d.interface_id));
                    }
                    if r.clicked() && !selected {
                        select_idx = Some(i);
                    }
                }
            });
        body.add_space(4.0);
        audio_row_toggle(
            &mut body,
            "Нативный вывод · ASIO / ALSA hw",
            "Прямой путь к ЦАП в обход микшера ОС",
            &mut audio.native_output,
        );

        ui.add_space(10.0);

        if cfg!(windows) {
            self.asio_card(ui);
            ui.add_space(10.0);
        }
        // Output Format card
        let of_h = if compact { 278.0 } else { 284.0 };
        let rect = allocate_audio_card(
            ui,
            w,
            of_h,
            Icon::Sliders,
            "Output Format",
            "Частота, разрядность, ресемплер и dither",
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
        section_caption(&mut body, "ЧАСТОТА ДИСКРЕТИЗАЦИИ");
        let policies = ["Частота источника", "Частота устройства", "Фиксированная"];
        let cur_policy = match audio.output_format.rate_policy {
            OutputRatePolicy::SourceRate => 0,
            OutputRatePolicy::DeviceDefault => 1,
            OutputRatePolicy::Fixed => 2,
        };
        if let Some(idx) = chip_row(&mut body, &policies, cur_policy) {
            audio.output_format.rate_policy = match idx {
                0 => OutputRatePolicy::SourceRate,
                1 => OutputRatePolicy::DeviceDefault,
                _ => OutputRatePolicy::Fixed,
            };
        }
        if audio.output_format.rate_policy == OutputRatePolicy::Fixed {
            let rates = [44100u32, 48000, 88200, 96000, 176400, 192000, 352800];
            let labels: Vec<String> = rates.iter().map(|r| fmt_rate(*r)).collect();
            let labels_ref: Vec<&str> = labels.iter().map(String::as_str).collect();
            let selected = rates
                .iter()
                .position(|r| *r == audio.output_format.fixed_rate)
                .unwrap_or(1);
            if let Some(idx) = chip_row(&mut body, &labels_ref, selected) {
                audio.output_format.fixed_rate = rates[idx];
            }
        }
        body.add_space(2.0);
        section_caption(&mut body, "РАЗРЯДНОСТЬ ВЫВОДА");
        let depths = ["Авто", "16 бит", "24 бит", "32 бит", "32-bit float"];
        let cur_depth = match audio.output_format.bit_depth {
            OutputBitDepth::Auto => 0,
            OutputBitDepth::Bits16 => 1,
            OutputBitDepth::Bits24 => 2,
            OutputBitDepth::Bits32 => 3,
            OutputBitDepth::Float32 => 4,
        };
        if let Some(idx) = chip_row(&mut body, &depths, cur_depth) {
            audio.output_format.bit_depth = match idx {
                1 => OutputBitDepth::Bits16,
                2 => OutputBitDepth::Bits24,
                3 => OutputBitDepth::Bits32,
                4 => OutputBitDepth::Float32,
                _ => OutputBitDepth::Auto,
            };
        }
        body.add_space(2.0);
        section_caption(&mut body, "РЕСЕМПЛЕР");
        let q_labels = ["Стандарт · 16 тапов", "Высокое · 32 тапа"];
        let cur_q = match audio.output_format.resampler_quality {
            ResamplerQuality::Standard => 0,
            ResamplerQuality::High => 1,
        };
        if let Some(idx) = chip_row(&mut body, &q_labels, cur_q) {
            audio.output_format.resampler_quality = if idx == 1 {
                ResamplerQuality::High
            } else {
                ResamplerQuality::Standard
            };
        }
        audio_row_toggle(
            &mut body,
            "TPDF dither",
            "Добавляется только при целочисленном выводе и снижении разрядности",
            &mut audio.output_format.dither,
        );

        ui.add_space(10.0);

        // DSD / DoP card
        let dsd_h = if compact { 202.0 } else { 208.0 };
        let rect = allocate_audio_card(
            ui,
            w,
            dsd_h,
            Icon::Wave,
            "DSD и DoP",
            "Как воспроизводить DSF/DFF и WavPack DSD",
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
        let mut dop = audio.dsd_mode == DsdMode::Dop;
        if audio_row_toggle(
            &mut body,
            "DSD через DoP",
            "DSD в PCM-контейнере для совместимого ЦАП (ALSA hw / ASIO)",
            &mut dop,
        ) {
            audio.dsd_mode = if dop { DsdMode::Dop } else { DsdMode::Pcm };
        }
        section_caption(&mut body, "DSD → PCM: КОЭФФИЦИЕНТ ДЕЦИМАЦИИ");
        let ratio_labels = [
            "16× · совместимость (176,4 кГц)",
            "8× · качество (352,8 кГц)",
        ];
        let cur_ratio = if audio.dsd_pcm_ratio.is_x8() { 1 } else { 0 };
        if let Some(idx) = chip_row(&mut body, &ratio_labels, cur_ratio) {
            audio.dsd_pcm_ratio = if idx == 1 {
                DsdPcmRatio::X8
            } else {
                DsdPcmRatio::X16
            };
        }
        section_caption(&mut body, "ПОЛИТИКА DoP ↔ DSP");
        let pol_labels = ["Авто: DSP → DSD→PCM", "Только чистый DoP"];
        let cur_pol = if audio.dop_dsp_policy == DopDspPolicy::BlockDsp {
            1
        } else {
            0
        };
        if let Some(idx) = chip_row(&mut body, &pol_labels, cur_pol) {
            audio.dop_dsp_policy = if idx == 1 {
                DopDspPolicy::BlockDsp
            } else {
                DopDspPolicy::AutoPcm
            };
        }

        if let Some(idx) = select_idx {
            self.select_device(idx);
            return;
        }
        if audio.native_output != self.audio.native_output {
            self.set_native_output(audio.native_output);
            return;
        }
        if audio != self.audio {
            self.apply_audio_output(audio);
        }
    }
}

impl ShoalApp {
    fn asio_card(&mut self, ui: &mut Ui) {
        use crate::audio::asio::{Host, SITE};
        egui::Frame::new().fill(CARD).stroke(Stroke::new(1.0,BORDER)).corner_radius(12.0).inner_margin(16).show(ui,|ui|{
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Драйверы ASIO").font(bold(15.0)).color(TEXT));
            ui.label(RichText::new(self.asio_state.status()).color(TEXT_SOFT));
            if matches!(self.asio_state,Host::Unsupported|Host::Installing){return;}
            if let Host::Ready(drivers)=&self.asio_state {
                for d in drivers {
                    ui.label(d.label()).on_hover_text(&d.description);
                }
            }
            ui.add_space(5.0);
            ui.horizontal_wrapped(|ui|{
                if self.asio_state.can_install() && ui.button("Установить ASIO4ALL").clicked(){
                    self.asio_confirm=true;
                }
                if ui.button("Проверить снова").clicked(){self.refresh_output_devices();}
                ui.hyperlink_to("Открыть сайт ASIO4ALL",SITE);
            });
            ui.collapsing("Драйвер производителя ЦАПа",|ui|{
                ui.label("Найдите точную модель ЦАПа на сайте производителя.");
                ui.label("Установите его ASIO-драйвер для Windows x64, подключите ЦАП и нажмите «Проверить снова».");
            });
        });
    }
}
