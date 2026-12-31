use super::*;

impl ShoalApp {
    pub(super) fn audio_tab_output(&mut self, ui: &mut Ui, w: f32, compact: bool) {
        let mut audio = self.audio.clone();
        let mut select_idx: Option<usize> = None;
        let mut scan_requested = false;
        let devices = self.output_devices.clone();
        let selected_device = self.selected_device;

        // Two-column output device inventory
        let scanning = self.interface_scanning;
        let scan_at = self.interface_scan_at;
        let section_h = if compact { 304.0 } else { 322.0 };
        let (section, _) = ui.allocate_exact_size(Vec2::new(w, section_h), Sense::hover());
        let gap = 12.0;
        let left_w = (w * 0.42).clamp(300.0, (w - gap - 260.0).max(300.0));
        let left = Rect::from_min_size(section.min, Vec2::new(left_w, section_h));
        let right = Rect::from_min_max(Pos2::new(left.right() + gap, section.top()), section.max);
        {
            let p = ui.painter();
            for card in [left, right] {
                gradient_round_rect(
                    p,
                    card,
                    18.0,
                    Color32::from_rgb(17, 25, 38),
                    Color32::from_rgb(14, 22, 34),
                    Color32::from_rgb(11, 17, 27),
                    Color32::from_rgb(12, 19, 30),
                );
                p.rect_stroke(card, 18.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
            }
        }
        let left_title_y = left.top() + if compact { 16.0 } else { 18.0 };
        {
            let p = ui.painter();
            p.text(
                Pos2::new(left.left() + 18.0, left_title_y),
                Align2::LEFT_CENTER,
                crate::i18n::t("audio.output.title"),
                medium(13.8),
                TEXT,
            );
            p.text(
                Pos2::new(left.left() + 18.0, left_title_y + 16.0),
                Align2::LEFT_CENTER,
                tr!("scanner.devices_count", count = devices.len()),
                regular(9.8),
                TEXT_DIM,
            );
        }
        let scan_rect = Rect::from_min_size(
            Pos2::new(left.right() - 18.0 - 136.0, left.top() + 8.0),
            Vec2::new(136.0, 30.0),
        );
        {
            let mut sui = ui.new_child(
                UiBuilder::new()
                    .max_rect(scan_rect)
                    .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
            );
            if scanning {
                sui.add(egui::Spinner::new().color(GOLD));
                sui.label(
                    RichText::new(crate::i18n::t("scanner.scanning"))
                        .font(regular(10.2))
                        .color(TEXT_SOFT),
                );
            } else if devices.is_empty() {
                sui.label(RichText::new("—").font(regular(10.2)).color(TEXT_FAINT));
            } else if ghost_button(
                &mut sui,
                crate::i18n::t("scanner.scan_button"),
                Some(Icon::Search),
                false,
                30.0,
            )
            .clicked()
            {
                scan_requested = true;
            }
        }
        let list_rect = Rect::from_min_max(
            Pos2::new(left.left() + 10.0, left.top() + 46.0),
            Pos2::new(left.right() - 10.0, left.bottom() - 10.0),
        );
        {
            let mut list_ui = ui.new_child(UiBuilder::new().max_rect(list_rect));
            ScrollArea::vertical()
                .id_salt("audio_output_devices")
                .max_height(list_rect.height())
                .auto_shrink([false, false])
                .show(&mut list_ui, |ui| {
                    let row_h = if compact { 28.0 } else { 31.0 };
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
                        let rc = Pos2::new(row.left() + 14.0, row.center().y);
                        p.circle_stroke(
                            rc,
                            5.8,
                            Stroke::new(1.4, if selected { GOLD_BRIGHT } else { TEXT_DIM }),
                        );
                        if selected {
                            p.circle_filled(rc, 3.0, GOLD_BRIGHT);
                        }
                        let nf = medium(if compact { 10.2 } else { 10.8 });
                        let badge = if d.is_direct() { "NATIVE" } else { "MIX" };
                        let badge_w = if d.is_direct() { 42.0 } else { 28.0 };
                        p.text(
                            Pos2::new(row.left() + 27.0, row.center().y),
                            Align2::LEFT_CENTER,
                            fit_text(p, &d.display_name, &nf, row.width() - 40.0 - badge_w),
                            nf,
                            if selected { TEXT } else { TEXT_SOFT },
                        );
                        p.text(
                            Pos2::new(row.right() - 9.0, row.center().y),
                            Align2::RIGHT_CENTER,
                            badge,
                            medium(7.2),
                            if d.is_direct() { GOLD_BRIGHT } else { TEXT_DIM },
                        );
                        if r.hovered() && !self.screenshot_mode {
                            r.clone()
                                .on_hover_text(format!("{}\n{}", d.raw_name, d.interface_id));
                        }
                        if r.clicked() && !selected {
                            select_idx = Some(i);
                        }
                    }
                });
        }

        // Right-hand capability panel for the selected device.
        let selected_info = devices.get(selected_device);
        let selected_report = selected_info.and_then(|device| {
            crate::audio::report_for_device(device, &self.interface_reports).cloned()
        });
        let report = selected_report;
        let p = ui.painter();
        p.text(
            Pos2::new(
                right.left() + 18.0,
                right.top() + if compact { 16.0 } else { 18.0 },
            ),
            Align2::LEFT_CENTER,
            crate::i18n::t("scanner.details_title"),
            medium(13.8),
            TEXT,
        );
        let mut y = right.top() + if compact { 42.0 } else { 48.0 };
        let max_w = (right.width() - 36.0).max(120.0);
        let mut line = |text: String, color: Color32, font: egui::FontId| {
            if y > right.bottom() - 16.0 {
                return;
            }
            p.text(
                Pos2::new(right.left() + 18.0, y),
                Align2::LEFT_TOP,
                fit_text(p, &text, &font, max_w),
                font,
                color,
            );
            y += 18.0;
        };
        if let Some(report) = report {
            let route = match report.path {
                crate::audio::OutputPath::Asio => crate::i18n::t("scanner.route_asio").to_string(),
                crate::audio::OutputPath::AlsaHw
                | crate::audio::OutputPath::WasapiExclusive
                | crate::audio::OutputPath::CoreAudioHog => {
                    crate::i18n::t("scanner.route_direct").to_string()
                }
                crate::audio::OutputPath::AlsaPlugin
                | crate::audio::OutputPath::WasapiShared
                | crate::audio::OutputPath::CoreAudioShared => {
                    crate::i18n::t("scanner.route_mixer").to_string()
                }
                crate::audio::OutputPath::Unknown => {
                    crate::i18n::t("scanner.route_unknown").to_string()
                }
            };
            let driver = report
                .driver
                .as_deref()
                .filter(|d| !d.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| "—".to_string());
            let (native, dop) = crate::audio::dsd_summary(&report.dsd);
            line(
                tr!(
                    "scanner.driver",
                    value = format!("{driver} · {}", report.path.label())
                ),
                TEXT_SOFT,
                regular(10.8),
            );
            line(
                tr!(
                    "scanner.bus",
                    value = crate::audio::transport_text(report.transport)
                ),
                TEXT_SOFT,
                regular(10.8),
            );
            line(
                tr!(
                    "scanner.pcm",
                    value = crate::audio::pcm_summary(&report.pcm)
                ),
                TEXT_SOFT,
                regular(10.8),
            );
            line(
                tr!("scanner.native_dsd", value = native),
                TEXT_SOFT,
                regular(10.8),
            );
            line(tr!("scanner.dop", value = dop), TEXT_SOFT, regular(10.8));
            line(
                tr!("scanner.route", value = route),
                TEXT_SOFT,
                regular(10.8),
            );
            line(
                tr!(
                    "scanner.confidence",
                    value = crate::audio::confidence_text(report.confidence)
                ),
                TEXT_DIM,
                regular(10.2),
            );
            if let Some(note) = &report.dsd.note {
                line(note.clone(), TEXT_DIM, regular(9.4));
            }
            if !report.warnings.is_empty() {
                line(
                    tr!("scanner.warnings", value = report.warnings.join(" · ")),
                    GOLD,
                    regular(9.4),
                );
            }
        } else {
            let has_other = selected_info.is_some_and(|device| {
                crate::audio::report_has_other_path(device, &self.interface_reports)
            });
            line(
                if has_other {
                    crate::i18n::t("scanner.no_path_report").to_string()
                } else {
                    crate::i18n::t("scanner.no_report").to_string()
                },
                TEXT_DIM,
                regular(10.8),
            );
            if let Some(device) = selected_info {
                line(
                    format!("{} · {}", device.host_id, device.path.label()),
                    TEXT_SOFT,
                    regular(10.4),
                );
            }
            if let Some(err) = &self.interface_scan_error {
                line(err.clone(), GOLD, regular(9.6));
            }
        }
        if let Some(at) = scan_at {
            let secs = at.elapsed().as_secs();
            p.text(
                Pos2::new(right.right() - 16.0, right.bottom() - 14.0),
                Align2::RIGHT_CENTER,
                tr!("scanner.updated_secs", secs = secs),
                regular(9.0),
                TEXT_FAINT,
            );
        }

        ui.add_space(8.0);
        audio_row_toggle(
            ui,
            &format!(
                "{} · {}",
                crate::i18n::t("audio.output.direct"),
                if cfg!(windows) {
                    "WASAPI exclusive / ASIO"
                } else if cfg!(target_os = "macos") {
                    "CoreAudio hog"
                } else {
                    "ALSA hw"
                }
            ),
            crate::i18n::t("audio.output.native_toggle_subtitle"),
            &mut audio.native_output,
        );

        ui.add_space(10.0);

        if cfg!(windows) || cfg!(target_os = "macos") {
            if devices.get(selected_device).is_some_and(|d| {
                matches!(
                    d.path,
                    crate::audio::OutputPath::WasapiExclusive
                        | crate::audio::OutputPath::CoreAudioHog
                )
            }) {
                ui.label(
                    RichText::new(crate::i18n::t("audio.output.exclusive_warning")).color(GOLD),
                );
            }
            if let Some(reason) = self
                .engine
                .as_ref()
                .and_then(|e| e.info().path_fallback.as_deref())
            {
                let prefix = if cfg!(windows) {
                    "WASAPI shared"
                } else {
                    "CoreAudio shared"
                };
                ui.label(RichText::new(format!("{prefix} · {reason}")).color(GOLD));
            }
            if cfg!(windows) {
                self.asio_card(ui);
            }
            ui.add_space(10.0);
        }
        // Output Format card
        let of_h = if compact { 278.0 } else { 284.0 };
        let rect = allocate_audio_card(
            ui,
            w,
            of_h,
            Icon::Sliders,
            crate::i18n::t("audio.output.format_title"),
            crate::i18n::t("audio.output.format_subtitle"),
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
        section_caption(&mut body, crate::i18n::t("audio.output.sample_rate"));
        let policies = [
            crate::i18n::t("audio.output.rate_source"),
            crate::i18n::t("audio.output.rate_device"),
            crate::i18n::t("audio.output.rate_fixed"),
        ];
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
        section_caption(&mut body, crate::i18n::t("audio.output.bit_depth"));
        let depths = [
            crate::i18n::t("audio.output.bit_auto"),
            crate::i18n::t("audio.output.bit_16"),
            crate::i18n::t("audio.output.bit_24"),
            crate::i18n::t("audio.output.bit_32"),
            crate::i18n::t("audio.output.bit_float"),
        ];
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
        section_caption(&mut body, crate::i18n::t("audio.output.resampler"));
        let q_labels = [
            crate::i18n::t("audio.output.resampler_standard"),
            crate::i18n::t("audio.output.resampler_high"),
        ];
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
            crate::i18n::t("audio.output.dither_title"),
            crate::i18n::t("audio.output.dither_subtitle"),
            &mut audio.output_format.dither,
        );

        ui.add_space(10.0);

        // Read-ahead buffer card
        let buf_h = if compact { 132.0 } else { 140.0 };
        let rect = allocate_audio_card(
            ui,
            w,
            buf_h,
            Icon::Wave,
            crate::i18n::t("audio.output.buffer_title"),
            crate::i18n::t("audio.output.buffer_subtitle"),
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
        section_caption(&mut body, crate::i18n::t("audio.output.buffer_caption"));
        let buffer_options = [50u32, 100, 150, 200, 250, 300, 400, 500];
        let buffer_labels: Vec<String> = buffer_options
            .iter()
            .map(|mb| tr!("audio.output.buffer_mb", mb = mb))
            .collect();
        let buffer_refs: Vec<&str> = buffer_labels.iter().map(String::as_str).collect();
        let current_mb = audio.readahead_mb_clamped();
        let selected = buffer_options
            .iter()
            .position(|mb| *mb == current_mb)
            .or_else(|| {
                buffer_options
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, mb)| (current_mb as i64 - **mb as i64).abs())
                    .map(|(idx, _)| idx)
            })
            .unwrap_or(1);
        if let Some(idx) = chip_row(&mut body, &buffer_refs, selected) {
            audio.readahead_mb = buffer_options[idx];
        }

        ui.add_space(10.0);

        // DSD / DoP card
        let dsd_h = if compact { 232.0 } else { 238.0 };
        let rect = allocate_audio_card(
            ui,
            w,
            dsd_h,
            Icon::Wave,
            crate::i18n::t("audio.output.dsd_title"),
            crate::i18n::t("audio.output.dsd_subtitle"),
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
            crate::i18n::t("audio.output.dop_title"),
            crate::i18n::t("audio.output.dop_hint"),
            &mut dop,
        ) {
            audio.dsd_mode = if dop { DsdMode::Dop } else { DsdMode::Pcm };
        }
        let mut native = audio.dsd_mode == DsdMode::Native;
        if audio_row_toggle(
            &mut body,
            crate::i18n::t("audio.output.native_dsd_title"),
            crate::i18n::t("audio.output.native_dsd_hint"),
            &mut native,
        ) {
            audio.dsd_mode = if native {
                DsdMode::Native
            } else {
                DsdMode::Pcm
            };
        }
        section_caption(&mut body, crate::i18n::t("audio.output.decimation_caption"));
        let ratio_labels = [
            crate::i18n::t("audio.output.ratio_16"),
            crate::i18n::t("audio.output.ratio_8"),
        ];
        let cur_ratio = if audio.dsd_pcm_ratio.is_x8() { 1 } else { 0 };
        if let Some(idx) = chip_row(&mut body, &ratio_labels, cur_ratio) {
            audio.dsd_pcm_ratio = if idx == 1 {
                DsdPcmRatio::X8
            } else {
                DsdPcmRatio::X16
            };
        }
        section_caption(&mut body, crate::i18n::t("audio.output.dop_policy_caption"));
        let pol_labels = [
            crate::i18n::t("audio.output.dop_policy_auto"),
            crate::i18n::t("audio.output.dop_policy_pure"),
        ];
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

        if scan_requested {
            self.start_interface_scan();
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
        egui::Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(12.0)
            .inner_margin(16)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(crate::i18n::t("asio.title"))
                        .font(bold(15.0))
                        .color(TEXT),
                );
                ui.label(RichText::new(self.asio_state.status()).color(TEXT_SOFT));
                if matches!(self.asio_state, Host::Unsupported | Host::Installing) {
                    return;
                }
                if let Host::Ready(drivers) = &self.asio_state {
                    for d in drivers {
                        ui.label(d.label()).on_hover_text(&d.description);
                    }
                }
                ui.add_space(5.0);
                ui.horizontal_wrapped(|ui| {
                    if self.asio_state.can_install()
                        && ui.button(crate::i18n::t("asio.install")).clicked()
                    {
                        self.asio_confirm = true;
                    }
                    if ui.button(crate::i18n::t("asio.check")).clicked() {
                        self.refresh_output_devices();
                    }
                    ui.hyperlink_to(crate::i18n::t("asio.site"), SITE);
                });
                ui.collapsing(crate::i18n::t("asio.vendor"), |ui| {
                    ui.label(crate::i18n::t("asio.find"));
                    ui.label(crate::i18n::t("asio.connect"));
                });
            });
    }
}
