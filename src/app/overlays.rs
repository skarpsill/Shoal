use super::*;

impl ShoalApp {
    // ── Add-music modal ───────────────────────────────────────────────
    pub(super) fn draw_add_modal(&mut self, ctx: &Context) {
        let screen = ctx.content_rect();
        let mut close = false;
        egui::Area::new(Id::unique("aura_modal_dim"))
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

        let card_w = 588.0;
        let card_h = 490.0;
        let pos = Pos2::new(
            screen.center().x - card_w * 0.5,
            screen.center().y - card_h * 0.5,
        );
        let mut scan_requested = false;
        let mut pick_folder = false;
        let mut remove_root: Option<PathBuf> = None;
        egui::Area::new(Id::unique("aura_add_modal"))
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
                        ui.set_height(card_h - 48.0);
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
                                18.0,
                                Icon::Plus,
                                Color32::from_rgb(8, 26, 34),
                                2.2,
                            );
                            ui.add_space(4.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.label(
                                    RichText::new(crate::i18n::t("modal.title"))
                                        .font(bold(20.0))
                                        .color(TEXT),
                                );
                                ui.label(
                                    RichText::new(crate::i18n::t("modal.subtitle"))
                                        .font(regular(12.0))
                                        .color(TEXT_DIM),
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
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(crate::i18n::t("modal.library_folders"))
                                    .font(medium(10.5))
                                    .color(TEXT_DIM),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if gold_button(
                                    ui,
                                    crate::i18n::t("modal.choose_folder"),
                                    Some(Icon::Folder),
                                    32.0,
                                )
                                .clicked()
                                {
                                    pick_folder = true;
                                }
                            });
                        });
                        let roots = self.library.roots.clone();
                        if roots.is_empty() {
                            ui.label(
                                RichText::new(crate::i18n::t("modal.no_folders"))
                                    .font(regular(11.0))
                                    .color(TEXT_FAINT),
                            );
                        } else {
                            ScrollArea::vertical()
                                .id_salt("shoal_add_roots")
                                .max_height(84.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    for root in &roots {
                                        let (row, _) = ui.allocate_exact_size(
                                            Vec2::new(ui.available_width(), 30.),
                                            Sense::hover(),
                                        );
                                        let button = Rect::from_center_size(
                                            Pos2::new(row.right() - 15., row.center().y),
                                            Vec2::splat(26.),
                                        );
                                        let label = fit_text(
                                            ui.painter(),
                                            &root.display().to_string(),
                                            &regular(11.5),
                                            (button.left() - row.left() - 8.).max(0.),
                                        );
                                        ui.painter().text(
                                            row.left_center(),
                                            Align2::LEFT_CENTER,
                                            label,
                                            regular(11.5),
                                            TEXT_SOFT,
                                        );
                                        let mut trash = ui.new_child(
                                            egui::UiBuilder::new()
                                                .max_rect(button)
                                                .layout(Layout::left_to_right(Align::Center)),
                                        );
                                        if icon_button(
                                            &mut trash,
                                            Icon::Trash,
                                            26.,
                                            TEXT_DIM,
                                            DANGER,
                                            crate::i18n::t("modal.remove_folder_tooltip"),
                                        )
                                        .clicked()
                                        {
                                            remove_root = Some(root.clone());
                                        }
                                    }
                                });
                        }
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(crate::i18n::t("modal.path_label"))
                                .font(medium(10.5))
                                .color(TEXT_DIM),
                        );
                        Frame::new()
                            .fill(PANEL)
                            .stroke(Stroke::new(1.0, BORDER))
                            .corner_radius(11)
                            .inner_margin(Margin::symmetric(10, 7))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (ir, _) =
                                        ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                                    paint_icon(
                                        ui.painter(),
                                        ir.center(),
                                        15.0,
                                        Icon::Folder,
                                        TEXT_DIM,
                                        1.7,
                                    );
                                    let resp = ui.add(
                                        TextEdit::singleline(&mut self.add_path)
                                            .id(Id::unique("aura_add_path"))
                                            .frame(Frame::NONE)
                                            .hint_text(
                                                RichText::new(crate::i18n::t("modal.path_hint"))
                                                    .color(TEXT_FAINT)
                                                    .size(13.0),
                                            )
                                            .font(regular(13.0))
                                            .text_color(TEXT)
                                            .desired_width(f32::INFINITY)
                                            .margin(Margin::symmetric(4, 4)),
                                    );
                                    if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
                                    {
                                        scan_requested = true;
                                    }
                                });
                            });
                        if let Some(err) = &self.add_error {
                            ui.label(RichText::new(err).font(regular(11.5)).color(DANGER));
                        }
                        ui.add_space(4.0);
                        Frame::new()
                            .fill(Color32::from_rgb(11, 17, 26))
                            .stroke(Stroke::new(1.0, BORDER_SOFT))
                            .corner_radius(11)
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(crate::i18n::t("modal.formats_title"))
                                        .font(medium(11.0))
                                        .color(GOLD),
                                );
                                ui.label(
                                    RichText::new(crate::i18n::t("modal.formats_body"))
                                        .font(regular(11.0))
                                        .color(TEXT_DIM),
                                );
                            });
                        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(crate::i18n::t("modal.drag_hint"))
                                        .font(regular(10.5))
                                        .color(TEXT_FAINT),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if let Some(progress) = self.scan_progress_view() {
                                        ui.add(egui::Spinner::new().color(GOLD));
                                        let text = if progress.preparing {
                                            tr!(
                                                "topbar.scan_preparing",
                                                found = progress.discovered
                                            )
                                        } else {
                                            tr!(
                                                "topbar.scan_progress",
                                                percent = progress.percent,
                                                processed = progress.processed.min(progress.total),
                                                total = progress.total
                                            )
                                        };
                                        ui.label(
                                            RichText::new(text).font(medium(12.0)).color(TEXT_SOFT),
                                        );
                                    } else if gold_button(
                                        ui,
                                        crate::i18n::t("modal.scan"),
                                        Some(Icon::Search),
                                        36.0,
                                    )
                                    .clicked()
                                    {
                                        scan_requested = true;
                                    }
                                    if ghost_button(
                                        ui,
                                        crate::i18n::t("common.cancel"),
                                        None,
                                        false,
                                        36.0,
                                    )
                                    .clicked()
                                    {
                                        close = true;
                                    }
                                });
                            });
                        });
                    });
            });

        if let Some(root) = remove_root {
            self.remove_library_root(&root);
        }
        if pick_folder {
            self.pick_folders_via_dialog();
        }
        if scan_requested {
            let raw = self.add_path.trim().to_owned();
            if raw.is_empty() {
                self.add_error = Some(crate::i18n::t("modal.error_path_required").to_owned());
            } else {
                let path = expand_tilde(&raw);
                if !crate::model::is_remote_or_fuse_path(&path) && !path.exists() {
                    self.add_error = Some(crate::i18n::t("modal.error_path_not_found").to_owned());
                } else {
                    self.add_error = None;
                    let label = path
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.display().to_string());
                    self.start_scan(vec![path], label);
                }
            }
        }
        if close {
            self.add_modal_open = false;
            self.add_error = None;
        }
    }

    pub(super) fn draw_toast(&mut self, ctx: &Context) {
        let Some(toast) = &self.toast else { return };
        let accent = match toast.kind {
            ToastKind::Info => TEXT_SOFT,
            ToastKind::Success => MINT,
            ToastKind::Warn => GOLD,
            ToastKind::Error => DANGER,
        };
        egui::Area::new(Id::unique("aura_toast"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_BOTTOM, [0.0, -128.0])
            .show(ctx, |ui| {
                ui.set_max_width(520.0);
                Frame::new()
                    .fill(Color32::from_rgb(19, 28, 41))
                    .stroke(Stroke::new(1.0, with_alpha(accent, 120)))
                    .corner_radius(12)
                    .inner_margin(Margin::symmetric(16, 10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                            ui.painter().circle_filled(r.center(), 3.5, accent);
                            ui.label(RichText::new(&toast.text).font(regular(12.5)).color(TEXT));
                        });
                    });
            });
    }

    pub(super) fn draw_drop_overlay(&self, ctx: &Context) {
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if !hovering {
            return;
        }
        let rect = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            Id::unique("aura_drop_overlay"),
        ));
        let painter = &painter;
        painter.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(4, 7, 12, 215));
        let inner = rect.shrink(26.0);
        painter.rect(
            inner,
            22.0,
            Color32::from_rgba_unmultiplied(15, 23, 35, 235),
            Stroke::new(2.0, with_alpha(GOLD, 180)),
            StrokeKind::Inside,
        );
        radial_glow(painter, inner.center(), 260.0, with_alpha(GOLD, 70), 0.4);
        let c = inner.center();
        painter.circle_filled(c - Vec2::new(0.0, 26.0), 42.0, with_alpha(GOLD, 26));
        paint_icon(
            painter,
            c - Vec2::new(0.0, 26.0),
            34.0,
            Icon::Plus,
            GOLD_BRIGHT,
            2.0,
        );
        painter.text(
            c + Vec2::new(0.0, 38.0),
            Align2::CENTER_CENTER,
            crate::i18n::t("modal.drop_title"),
            bold(22.0),
            TEXT,
        );
        painter.text(
            c + Vec2::new(0.0, 68.0),
            Align2::CENTER_CENTER,
            crate::i18n::t("modal.drop_subtitle"),
            regular(12.5),
            TEXT_SOFT,
        );
    }
}
