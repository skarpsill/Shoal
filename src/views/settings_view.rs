//! Application preferences are independent from the audio signal path.
use super::*;
use crate::i18n::{self, t};

impl ShoalApp {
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
                line(ui, "settings.language", bold(18.0), TEXT);
                line(ui, "settings.hint", regular(12.0), TEXT_SOFT);
                ui.add_space(6.0);
                let cols = if width > 1000.0 { 4 } else { 3 };
                let gap = 10.0;
                let cell_width = (width - gap * (cols - 1) as f32) / cols as f32;
                for row in i18n::LANGUAGES.chunks(cols) {
                    let (line, _) = ui.allocate_exact_size(Vec2::new(width, 76.0), Sense::hover());
                    for (i, lang) in row.iter().enumerate() {
                        let col = if rtl { cols - 1 - i } else { i };
                        let rect = Rect::from_min_size(
                            line.min + Vec2::new(col as f32 * (cell_width + gap), 0.0),
                            Vec2::new(cell_width, line.height()),
                        );
                        let resp = ui
                            .interact(rect, ui.scope_id().with(lang.code), Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand);
                        let active = lang.code == i18n::current().code;
                        let p = ui.painter();
                        p.rect(
                            rect,
                            13.,
                            if active {
                                with_alpha(GOLD, 23)
                            } else if resp.hovered() || resp.has_focus() {
                                CARD_HIGH
                            } else {
                                CARD
                            },
                            Stroke::new(
                                1.0,
                                if active {
                                    GOLD
                                } else if resp.hovered() || resp.has_focus() {
                                    TEXT_DIM
                                } else {
                                    BORDER
                                },
                            ),
                            StrokeKind::Inside,
                        );
                        let right = lang.code == "ar";
                        let x = if right {
                            rect.right() - 16.
                        } else {
                            rect.left() + 16.
                        };
                        let align = if right {
                            Align2::RIGHT_CENTER
                        } else {
                            Align2::LEFT_CENTER
                        };
                        p.text(
                            Pos2::new(x, rect.top() + 24.),
                            align,
                            i18n::visual(lang.name),
                            bold(16.),
                            if active { GOLD_BRIGHT } else { TEXT },
                        );
                        let sample = fit_text(p, &lang.preview(), &regular(11.5), cell_width - 32.);
                        p.text(
                            Pos2::new(x, rect.top() + 51.),
                            align,
                            sample,
                            regular(11.5),
                            TEXT_SOFT,
                        );
                        let center = Pos2::new(
                            if right {
                                rect.left() + 24.
                            } else {
                                rect.right() - 24.
                            },
                            rect.top() + 24.,
                        );
                        if active {
                            p.circle_filled(center, 10., GOLD);
                            paint_icon(p, center, 14., Icon::Check, BG, 1.8);
                        } else {
                            p.circle_stroke(center, 8., Stroke::new(1., TEXT_FAINT));
                        }
                        if resp.clicked() && !active {
                            select = Some(lang.code);
                        }
                    }
                }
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
