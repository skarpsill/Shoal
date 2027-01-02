//! Application preferences are independent from the audio signal path.
use super::*;
use crate::i18n::{self, t};

impl ShoalApp {
    pub(crate) fn update_notice(&mut self, ctx: &Context) {
        if !self.updates.notify {
            return;
        }
        if self.view == crate::app::View::Settings {
            self.updates.notify = false;
            return;
        }
        egui::Area::new(Id::unique("shoal_update_notice"))
            .anchor(Align2::RIGHT_TOP, [-18., 68.])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(CARD)
                    .stroke(Stroke::new(1., BORDER))
                    .corner_radius(13.)
                    .inner_margin(16)
                    .show(ui, |ui| {
                        ui.set_width(334.);
                        self.release_controls(ui, true);
                    });
            });
    }

    fn release_controls(&mut self, ui: &mut Ui, popup: bool) {
        let busy = self.updates.busy();
        let mut download = false;
        let state = self.updates.status;
        if let Some(offer) = &self.updates.offer {
            let label = match state {
                "updates.available" => tr!("updates.available", version = offer.label),
                "updates.latest" => tr!("updates.latest", version = offer.label),
                "updates.current" => t("updates.current").to_string(),
                _ => offer.label.clone(),
            };
            ui.label(RichText::new(label).font(medium(14.)).color(GOLD_BRIGHT));
            if state != "updates.current" {
                let asset = &offer.assets[self.updates.selected];
                ui.add_enabled_ui(!busy, |ui| {
                    if offer.assets.len() > 1 {
                        egui::ComboBox::from_id_salt("shoal_package")
                            .selected_text(&asset.name)
                            .width(ui.available_width().min(360.))
                            .show_ui(ui, |ui| {
                                for (index, a) in offer.assets.iter().enumerate() {
                                    if ui
                                        .selectable_value(
                                            &mut self.updates.selected,
                                            index,
                                            &a.name,
                                        )
                                        .changed()
                                    {
                                        self.updates.saved = None;
                                        if !matches!(state, "updates.available" | "updates.latest")
                                        {
                                            self.updates.status = "";
                                        }
                                    }
                                }
                            });
                    } else {
                        ui.label(&asset.name);
                    }
                });
                if self.updates.downloading {
                    ui.add(egui::ProgressBar::new(self.updates.progress()).show_percentage());
                    if popup && ui.button("×").clicked() {
                        self.updates.notify = false;
                    }
                } else {
                    ui.horizontal_wrapped(|ui| {
                        let size = offer.assets[self.updates.selected].size as f64 / 1048576.;
                        if self.updates.saved.is_none() {
                            download = ui
                                .button(
                                    RichText::new(format!(
                                        "{} · {size:.1} MiB",
                                        t("updates.download")
                                    ))
                                    .color(GOLD_BRIGHT),
                                )
                                .clicked();
                        }
                        if popup && ui.button(t("updates.later")).clicked() {
                            self.updates.notify = false;
                        }
                    });
                }
            }
        }
        if !matches!(
            state,
            "" | "updates.available" | "updates.latest" | "updates.current"
        ) {
            ui.label(RichText::new(t(state)).color(TEXT_SOFT));
        }
        if let Some(saved) = &self.updates.saved {
            ui.label(saved.display().to_string());
        }
        if download {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                self.updates.start_download(dir);
                ui.ctx().request_repaint();
            }
        }
    }

    fn update_settings(&mut self, ui: &mut Ui, width: f32) {
        egui::Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1., BORDER))
            .corner_radius(13.)
            .inner_margin(16)
            .show(ui, |ui| {
                ui.set_width(width - 34.);
                let busy = self.updates.busy();
                if audio_row_toggle(
                    ui,
                    t("updates.auto"),
                    t("updates.hint"),
                    &mut self.updates.prefs.auto,
                ) {
                    self.mark_settings_dirty();
                }
                ui.add_enabled_ui(!busy, |ui| {
                    if audio_row_toggle(
                        ui,
                        t("updates.beta"),
                        t("updates.beta_hint"),
                        &mut self.updates.prefs.beta,
                    ) {
                        self.updates.clear();
                        self.mark_settings_dirty();
                    }
                });
                ui.separator();
                self.release_controls(ui, false);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            !busy,
                            egui::Button::new(RichText::new(t("updates.check")).color(GOLD_BRIGHT))
                                .min_size(Vec2::new(0., 30.)),
                        )
                        .clicked()
                    {
                        self.updates.check();
                        ui.ctx().request_repaint();
                    }
                    if busy {
                        ui.spinner();
                    }
                    ui.label(
                        RichText::new("GitHub · skarpsill/Shoal")
                            .color(TEXT_SOFT)
                            .font(regular(11.)),
                    );
                });
            });
    }

    fn feedback_banner(&mut self, ui: &mut Ui, width: f32, rtl: bool) {
        let pad = 18.0_f32;
        let icon_size = 46.0_f32;
        let gap_icon = 14.0_f32;
        let gap_button = 22.0_f32;
        let button_h = 44.0_f32;
        let button_label = t("settings.feedback_open");
        let button_w = text_width(ui.painter(), button_label, &bold(13.5)) + 22.0 + 34.0;
        let content_w = (width - pad * 2.0).max(120.0);
        let inline = content_w - icon_size - gap_icon - gap_button - button_w >= 230.0;
        let text_w = if inline {
            content_w - icon_size - gap_icon - gap_button - button_w
        } else {
            content_w - icon_size - gap_icon
        };

        let badge = t("settings.feedback_badge");
        let invite = t("settings.feedback_invite");
        let hint = t("settings.feedback_hint");
        let badge_font = bold(9.5);
        let invite_font = medium(13.2);
        let hint_font = regular(11.0);
        let invite_color = Color32::from_rgb(235, 252, 247);
        let hint_color = Color32::from_rgb(171, 211, 211);
        let badge_w = text_width(ui.painter(), badge, &badge_font) + 24.0;
        let badge_h = 22.0_f32;

        let wrap_job = |text: &str, font: egui::FontId, color: Color32| {
            let mut job =
                egui::text::LayoutJob::simple(text.to_owned(), font, color, text_w.max(120.0));
            job.halign = if rtl { Align::RIGHT } else { Align::LEFT };
            job
        };
        let invite_galley = ui
            .painter()
            .layout_job(wrap_job(invite, invite_font, invite_color));
        let hint_galley = ui
            .painter()
            .layout_job(wrap_job(hint, hint_font, hint_color));
        let crash_text = self
            .diagnostics_last_crash
            .as_ref()
            .map(|file| tr!("diagnostics.crash_found", file = file.clone()));
        let crash_galley = crash_text.as_deref().map(|text| {
            ui.painter()
                .layout_job(wrap_job(text, medium(10.8), GOLD_BRIGHT))
        });
        let text_h = badge_h
            + 7.0
            + invite_galley.size().y
            + 6.0
            + hint_galley.size().y
            + crash_galley
                .as_ref()
                .map(|g| 6.0 + g.size().y)
                .unwrap_or(0.0);
        let card_h = if inline {
            pad * 2.0 + text_h.max(icon_size).max(button_h)
        } else {
            pad * 2.0 + icon_size.max(text_h) + 14.0 + button_h
        };

        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, card_h), Sense::hover());
        let p = ui.painter().clone();
        let radius = 17.0;

        // Luminous deep-sea callout with a bright beta accent.
        gradient_round_rect(
            &p,
            rect,
            radius,
            Color32::from_rgb(16, 82, 96),
            Color32::from_rgb(21, 62, 92),
            Color32::from_rgb(12, 28, 50),
            Color32::from_rgb(9, 48, 58),
        );
        radial_glow(
            &p,
            Pos2::new(
                rect.left() + rect.width() * 0.12,
                rect.top() + rect.height() * 0.15,
            ),
            rect.height() * 1.5,
            with_alpha(GOLD, 95),
            0.38,
        );
        radial_glow(
            &p,
            Pos2::new(rect.right() - rect.width() * 0.14, rect.bottom()),
            rect.height() * 1.3,
            with_alpha(BLUE, 50),
            0.30,
        );
        p.rect_stroke(
            rect,
            radius,
            Stroke::new(1.3, with_alpha(GOLD_BRIGHT, 110)),
            StrokeKind::Inside,
        );
        let stripe_x = if rtl {
            rect.right() - 6.0
        } else {
            rect.left() + 3.0
        };
        p.rect_filled(
            Rect::from_min_size(
                Pos2::new(stripe_x, rect.top() + 16.0),
                Vec2::new(3.0, (rect.height() - 32.0).max(0.0)),
            ),
            1.5,
            GOLD_BRIGHT,
        );

        let icon_x = if rtl {
            rect.right() - pad - icon_size
        } else {
            rect.left() + pad
        };
        let icon_y = if inline {
            rect.center().y - icon_size * 0.5
        } else {
            rect.top() + pad
        };
        let icon_rect = Rect::from_min_size(Pos2::new(icon_x, icon_y), Vec2::splat(icon_size));
        radial_glow(
            &p,
            icon_rect.center(),
            icon_size * 1.2,
            with_alpha(GOLD_BRIGHT, 95),
            0.5,
        );
        gradient_round_rect(
            &p,
            icon_rect,
            14.0,
            GOLD_BRIGHT,
            GOLD,
            GOLD_DEEP,
            Color32::from_rgb(57, 217, 196),
        );
        p.rect_stroke(
            icon_rect,
            14.0,
            Stroke::new(1.0, with_alpha(Color32::WHITE, 80)),
            StrokeKind::Inside,
        );
        paint_icon(
            &p,
            icon_rect.center(),
            24.0,
            Icon::Shield,
            Color32::from_rgb(8, 26, 34),
            2.0,
        );

        let text_left = if rtl {
            rect.right() - pad - icon_size - gap_icon - text_w
        } else {
            rect.left() + pad + icon_size + gap_icon
        };
        let text_origin_x = if rtl { text_left + text_w } else { text_left };
        let text_top = if inline {
            rect.center().y - text_h * 0.5
        } else {
            rect.top() + pad
        };
        let badge_rect = Rect::from_min_size(
            Pos2::new(
                if rtl {
                    text_left + text_w - badge_w
                } else {
                    text_left
                },
                text_top,
            ),
            Vec2::new(badge_w, badge_h),
        );
        p.rect(
            badge_rect,
            badge_h * 0.5,
            with_alpha(GOLD_BRIGHT, 36),
            Stroke::new(1.0, with_alpha(GOLD_BRIGHT, 140)),
            StrokeKind::Inside,
        );
        p.text(
            badge_rect.center(),
            Align2::CENTER_CENTER,
            badge,
            badge_font,
            GOLD_BRIGHT,
        );
        let invite_y = badge_rect.bottom() + 7.0;
        let invite_size = invite_galley.size();
        p.galley(
            Pos2::new(text_origin_x, invite_y),
            invite_galley,
            invite_color,
        );
        let hint_y = invite_y + invite_size.y + 6.0;
        let hint_size = hint_galley.size();
        p.galley(Pos2::new(text_origin_x, hint_y), hint_galley, hint_color);
        if let Some(crash) = crash_galley {
            p.galley(
                Pos2::new(text_origin_x, hint_y + hint_size.y + 6.0),
                crash,
                GOLD_BRIGHT,
            );
        }

        let (button_cx, button_cy) = if inline {
            (
                if rtl {
                    rect.left() + pad + button_w * 0.5
                } else {
                    rect.right() - pad - button_w * 0.5
                },
                rect.center().y,
            )
        } else {
            (rect.center().x, rect.bottom() - pad - button_h * 0.5)
        };
        let button_rect = Rect::from_center_size(
            Pos2::new(button_cx, button_cy),
            Vec2::new(button_w, button_h),
        );
        radial_glow(
            &p,
            button_rect.center(),
            button_w * 0.56 + 8.0,
            with_alpha(GOLD_BRIGHT, 85),
            0.45,
        );
        let mut button_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(button_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        if gold_button(&mut button_ui, button_label, Some(Icon::Shield), button_h).clicked() {
            self.diagnostics_open = true;
        }
    }

    pub(crate) fn view_settings(&mut self, ui: &mut Ui) {
        let rtl = i18n::current().code == "ar";
        let mut select = None;
        ScrollArea::vertical()
            .id_salt("app_settings")
            .show(ui, |ui| {
                let width = ui.available_width();
                let line = |ui: &mut Ui, key, font: egui::FontId, color| {
                    let (rect, _) =
                        ui.allocate_exact_size(Vec2::new(width, font.size + 5.0), Sense::hover());
                    let (pos, align) = if rtl {
                        (rect.right_center(), Align2::RIGHT_CENTER)
                    } else {
                        (rect.left_center(), Align2::LEFT_CENTER)
                    };
                    ui.painter().text(pos, align, t(key), font, color);
                };
                let (row, _) = ui.allocate_exact_size(Vec2::new(width, 48.), Sense::hover());
                let (x, align, layout) = if rtl {
                    (
                        row.right(),
                        Align2::RIGHT_CENTER,
                        Layout::left_to_right(Align::Center),
                    )
                } else {
                    (
                        row.left(),
                        Align2::LEFT_CENTER,
                        Layout::right_to_left(Align::Center),
                    )
                };
                ui.painter().text(
                    Pos2::new(x, row.top() + 12.),
                    align,
                    t("settings.language"),
                    bold(18.),
                    TEXT,
                );
                ui.painter().text(
                    Pos2::new(x, row.top() + 36.),
                    align,
                    t("settings.hint"),
                    regular(12.),
                    TEXT_SOFT,
                );
                let mut picker = ui.new_child(UiBuilder::new().max_rect(row).layout(layout));
                picker.spacing_mut().interact_size.y = 34.;
                let current = i18n::current();
                egui::ComboBox::from_id_salt("shoal_language")
                    .width(206.)
                    .height(320.)
                    .selected_text(
                        RichText::new(i18n::visual(current.name))
                            .font(medium(14.))
                            .color(GOLD_BRIGHT),
                    )
                    .show_ui(&mut picker, |ui| {
                        for lang in &i18n::LANGUAGES {
                            let active = lang.code == current.code;
                            let label = RichText::new(i18n::visual(lang.name)).font(regular(14.));
                            if ui.selectable_label(active, label).clicked() && !active {
                                select = Some(lang.code);
                            }
                        }
                    });
                ui.add_space(14.);
                line(ui, "settings.feedback", bold(18.), TEXT);
                ui.add_space(6.);
                self.feedback_banner(ui, width, rtl);
                ui.add_space(14.);
                line(ui, "settings.interface", bold(18.0), TEXT);
                egui::Frame::new()
                    .fill(CARD)
                    .stroke(Stroke::new(1., BORDER))
                    .corner_radius(13.)
                    .inner_margin(16)
                    .show(ui, |ui| {
                        ui.set_width(width - 34.);
                        if audio_row_toggle(
                            ui,
                            t("settings.quality"),
                            t("settings.quality_hint"),
                            &mut self.show_quality,
                        ) {
                            self.mark_settings_dirty();
                        }
                        ui.separator();
                        if audio_row_toggle(
                            ui,
                            t("settings.tips"),
                            t("settings.tips_hint"),
                            &mut self.button_tips,
                        ) {
                            set_tooltips_enabled(self.button_tips && !self.screenshot_mode);
                            self.mark_settings_dirty();
                        }
                    });
                ui.add_space(14.);
                line(ui, "settings.about", bold(18.), TEXT);
                egui::Frame::new()
                    .fill(CARD)
                    .stroke(Stroke::new(1., BORDER))
                    .corner_radius(13.)
                    .inner_margin(16)
                    .show(ui, |ui| {
                        ui.set_width(width - 34.);
                        let fields = [
                            ("settings.version", crate::version::VERSION),
                            ("settings.channel", crate::version::CHANNEL),
                            (
                                "settings.build",
                                crate::version::BUILD.unwrap_or_else(|| t("settings.local")),
                            ),
                        ];
                        for (i, (key, value)) in fields.into_iter().enumerate() {
                            if i != 0 {
                                ui.separator();
                            }
                            ui.horizontal(|ui| {
                                let label =
                                    RichText::new(t(key)).font(regular(12.)).color(TEXT_SOFT);
                                let data =
                                    RichText::new(value).font(medium(13.)).color(GOLD_BRIGHT);
                                let (left, right) = if rtl { (data, label) } else { (label, data) };
                                ui.label(left);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(right);
                                });
                            });
                        }
                    });
                ui.add_space(14.);
                line(ui, "updates.title", bold(18.), TEXT);
                ui.collapsing(t("encoding.title"), |ui| {
                    ui.label(t("encoding.subtitle"));
                    let before = self.decoding;
                    ui.checkbox(&mut self.decoding.auto, t("cat.repair"));
                    for (k, value) in [
                        ("CUE", &mut self.decoding.cue),
                        ("M3U / PLS", &mut self.decoding.playlist),
                    ] {
                        ui.horizontal(|ui| {
                            ui.label(k);
                            *value = (*value).min(4);
                            crate::catalog::combo(ui, k, value, &crate::settings::ENCODINGS);
                        });
                    }
                    if before != self.decoding {
                        self.decoding.install();
                        self.mark_settings_dirty();
                    }
                    if ui.button(t("encoding.title")).clicked() {
                        self.encoding_window.scope.clear();
                        self.encoding_window.plan = None;
                        self.encoding_window.open = true;
                        self.encoding_window.auto_started = false;
                    }
                });
                self.update_settings(ui, width);
            });
        if let Some(code) = select {
            i18n::set(code);
            self.invalidate_interface_scan();
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Title(
                i18n::raw("app.window_title").into(),
            ));
            self.mark_settings_dirty();
            ui.ctx().request_repaint();
        }
    }
}
