use super::*;

impl ShoalApp {
    fn diagnostics_set_status(&mut self, text: String, kind: ToastKind) {
        self.diagnostics_status = Some(text.clone());
        self.show_toast(text, kind);
    }

    fn diagnostics_export_action(&mut self) -> Option<PathBuf> {
        match crate::diagnostics::export_diagnostics(self.diagnostics_include_audio) {
            Ok(path) => {
                self.diagnostics_last_export = Some(path.clone());
                crate::diagnostics::log_info("diagnostics", "export completed");
                let message = tr!("diagnostics.exported", path = path.display().to_string());
                self.diagnostics_set_status(message, ToastKind::Success);
                Some(path)
            }
            Err(error) => {
                crate::diagnostics::log_error("diagnostics", format!("export failed: {error}"));
                let message = tr!("diagnostics.export_failed", error = error);
                self.diagnostics_set_status(message, ToastKind::Error);
                None
            }
        }
    }

    fn diagnostics_report_action(&mut self, ctx: &Context) {
        let Some(path) = self.diagnostics_export_action() else {
            return;
        };
        let version = crate::version::display();
        let subject = tr!("diagnostics.mail_subject", version = version);
        let body = tr!(
            "diagnostics.mail_body",
            version = version,
            os = std::env::consts::OS,
            arch = std::env::consts::ARCH,
            archive = path.display().to_string()
        );
        let mut template = String::new();
        if let Some(email) = crate::diagnostics::beta_email() {
            template.push_str(&format!("To: {email}\n"));
        }
        template.push_str(&format!("Subject: {subject}\n\n{body}"));
        ctx.copy_text(template);

        if let Some(parent) = path.parent() {
            let _ = crate::diagnostics::open_in_file_manager(parent);
        }
        if let Some(email) = crate::diagnostics::beta_email() {
            let url = crate::diagnostics::mailto_url(email, &subject, &body);
            match crate::diagnostics::open_mailto(&url) {
                Ok(()) => {
                    let message = tr!(
                        "diagnostics.email_opened",
                        path = path.display().to_string()
                    );
                    self.diagnostics_set_status(message, ToastKind::Success);
                }
                Err(_) => {
                    let message = crate::i18n::t("diagnostics.mail_failed").to_owned();
                    self.diagnostics_set_status(message, ToastKind::Warn);
                }
            }
        } else {
            let message = crate::i18n::t("diagnostics.email_missing").to_owned();
            self.diagnostics_set_status(message, ToastKind::Warn);
        }
    }

    fn diagnostics_open_logs_action(&mut self) {
        let dir = crate::diagnostics::log_dir();
        let _ = std::fs::create_dir_all(&dir);
        match crate::diagnostics::open_in_file_manager(&dir) {
            Ok(()) => self.diagnostics_status = None,
            Err(error) => {
                let message = tr!("diagnostics.open_failed", error = error);
                self.diagnostics_set_status(message, ToastKind::Warn);
            }
        }
    }

    fn diagnostics_open_archive_action(&mut self) {
        let Some(path) = self.diagnostics_last_export.as_ref() else {
            return;
        };
        let Some(parent) = path.parent() else {
            return;
        };
        let parent = parent.to_path_buf();
        if let Err(error) = crate::diagnostics::open_in_file_manager(&parent) {
            let message = tr!("diagnostics.open_failed", error = error);
            self.diagnostics_set_status(message, ToastKind::Warn);
        }
    }

    /// Dedicated diagnostics window, styled with the player's theme.
    pub(super) fn draw_diagnostics_window(&mut self, ctx: &Context) {
        let screen = ctx.content_rect();
        let mut close = false;
        let mut export = false;
        let mut report = false;
        let mut open_logs = false;
        let mut open_archive = false;

        egui::Area::new(Id::unique("shoal_diag_dim"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(3, 5, 9, 188));
                if resp.clicked() {
                    close = true;
                }
            });

        let card_w = 620.0_f32.min((screen.width() - 40.0).max(320.0));
        let card_h = 620.0_f32.min((screen.height() - 40.0).max(360.0));
        let pos = Pos2::new(
            screen.center().x - card_w * 0.5,
            screen.center().y - card_h * 0.5,
        );
        let log_path = crate::diagnostics::log_dir().display().to_string();

        egui::Area::new(Id::unique("shoal_diag_window"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(Color32::from_rgb(15, 22, 33))
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(20)
                    .inner_margin(Margin::same(24))
                    .show(ui, |ui| {
                        ui.set_width(card_w - 48.0);
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);

                        ui.horizontal(|ui| {
                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(42.0), Sense::hover());
                            let p = ui.painter();
                            gradient_round_rect(
                                p,
                                ir,
                                12.0,
                                GOLD_BRIGHT,
                                GOLD,
                                GOLD_DEEP,
                                Color32::from_rgb(57, 217, 196),
                            );
                            paint_icon(
                                p,
                                ir.center(),
                                19.0,
                                Icon::Shield,
                                Color32::from_rgb(8, 26, 34),
                                2.1,
                            );
                            ui.add_space(4.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                let text_width = card_w - 48.0 - 42.0 - 34.0 - 12.0;
                                ui.set_max_width(text_width.max(120.0));
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(crate::i18n::t("diagnostics.title"))
                                            .font(bold(20.0))
                                            .color(TEXT),
                                    )
                                    .wrap(),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(crate::i18n::t("diagnostics.subtitle"))
                                            .font(regular(12.0))
                                            .color(TEXT_DIM),
                                    )
                                    .wrap(),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if icon_button(
                                    ui,
                                    Icon::Close,
                                    30.0,
                                    TEXT_DIM,
                                    TEXT,
                                    crate::i18n::t("common.close"),
                                )
                                .clicked()
                                {
                                    close = true;
                                }
                            });
                        });
                        ui.add_space(10.0);

                        let body_height = (card_h - 48.0 - 86.0).max(180.0);
                        ScrollArea::vertical()
                            .id_salt("shoal_diag_scroll")
                            .max_height(body_height)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                Frame::new()
                                    .fill(Color32::from_rgb(11, 17, 26))
                                    .stroke(Stroke::new(1.0, BORDER_SOFT))
                                    .corner_radius(12)
                                    .inner_margin(Margin::same(12))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(crate::i18n::t("diagnostics.logs_title"))
                                                .font(medium(11.0))
                                                .color(GOLD),
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(tr!(
                                                    "diagnostics.logs_path",
                                                    path = log_path.clone()
                                                ))
                                                .font(regular(11.0))
                                                .color(TEXT_SOFT),
                                            )
                                            .wrap(),
                                        );
                                        ui.add_space(2.0);
                                        ui.horizontal_wrapped(|ui| {
                                            if ghost_button(
                                                ui,
                                                crate::i18n::t("diagnostics.open_logs"),
                                                Some(Icon::Folder),
                                                false,
                                                30.0,
                                            )
                                            .clicked()
                                            {
                                                open_logs = true;
                                            }
                                            if self.diagnostics_last_export.is_some()
                                                && ghost_button(
                                                    ui,
                                                    crate::i18n::t("diagnostics.open_archive"),
                                                    Some(Icon::Folder),
                                                    false,
                                                    30.0,
                                                )
                                                .clicked()
                                            {
                                                open_archive = true;
                                            }
                                        });
                                    });

                                if let Some(file) = &self.diagnostics_last_crash {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(tr!(
                                                "diagnostics.crash_found",
                                                file = file.clone()
                                            ))
                                            .font(medium(11.2))
                                            .color(GOLD_BRIGHT),
                                        )
                                        .wrap(),
                                    );
                                }

                                ui.add_space(2.0);
                                crate::views::audio_row_toggle(
                                    ui,
                                    crate::i18n::t("diagnostics.include_audio"),
                                    "",
                                    &mut self.diagnostics_include_audio,
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(crate::i18n::t(
                                            "diagnostics.include_audio_hint",
                                        ))
                                        .font(regular(10.5))
                                        .color(TEXT_DIM),
                                    )
                                    .wrap(),
                                );

                                ui.add_space(4.0);
                                Frame::new()
                                    .fill(Color32::from_rgb(11, 17, 26))
                                    .stroke(Stroke::new(1.0, BORDER_SOFT))
                                    .corner_radius(11)
                                    .inner_margin(Margin::same(11))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(crate::i18n::t(
                                                    "diagnostics.privacy",
                                                ))
                                                .font(regular(10.8))
                                                .color(TEXT_DIM),
                                            )
                                            .wrap(),
                                        );
                                    });

                                if let Some(status) = &self.diagnostics_status {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(status)
                                                .font(medium(11.2))
                                                .color(GOLD_BRIGHT),
                                        )
                                        .wrap(),
                                    );
                                }

                                if let Some(path) = &self.diagnostics_last_export {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(path.display().to_string())
                                                .font(regular(10.5))
                                                .color(TEXT_FAINT),
                                        )
                                        .wrap(),
                                    );
                                }

                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    if gold_button(
                                        ui,
                                        crate::i18n::t("diagnostics.export"),
                                        Some(Icon::Folder),
                                        36.0,
                                    )
                                    .clicked()
                                    {
                                        export = true;
                                    }
                                    if gold_button(
                                        ui,
                                        crate::i18n::t("diagnostics.report"),
                                        None,
                                        36.0,
                                    )
                                    .clicked()
                                    {
                                        report = true;
                                    }
                                });
                            });
                    });
            });

        if export {
            self.diagnostics_export_action();
        }
        if report {
            self.diagnostics_report_action(ctx);
        }
        if open_logs {
            self.diagnostics_open_logs_action();
        }
        if open_archive {
            self.diagnostics_open_archive_action();
        }
        if close {
            self.diagnostics_open = false;
        }
    }
}
