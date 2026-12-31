use super::*;

impl ShoalApp {
    // ── Window chrome ─────────────────────────────────────────────────
    pub(super) fn sidebar(&mut self, ui: &mut Ui) {
        let width = ui.available_width();
        ui.spacing_mut().item_spacing.y = 0.0;
        // Brand
        let (brand_rect, _) = ui.allocate_exact_size(Vec2::new(width, 48.0), Sense::hover());
        {
            let painter = ui.painter();
            let logo_rect = Rect::from_min_size(
                Pos2::new(brand_rect.left() + 2.0, brand_rect.top() + 4.0),
                Vec2::splat(38.0),
            );
            paint_logo(painter, logo_rect);
            tracked(
                painter,
                Pos2::new(logo_rect.right() + 12.0, logo_rect.top() + 1.0),
                "SHOAL",
                bold(19.0),
                TEXT,
                2.6,
            );
            tracked(
                painter,
                Pos2::new(logo_rect.right() + 12.5, logo_rect.top() + 28.0),
                crate::i18n::t("brand.tagline"),
                medium(8.2),
                SHOAL_MINT,
                1.8,
            );
        }

        ui.add_space(18.0);
        section_label(ui, crate::i18n::t("sidebar.section_library"));
        ui.add_space(2.0);

        let stats = self.stats();
        let fav_count = stats.favorites;
        let folder_count = stats.folders;
        let mut nav: Vec<(View, Icon, &str, Option<usize>)> = vec![
            (
                View::NowPlaying,
                Icon::Wave,
                crate::i18n::t("view.now_playing.title"),
                None,
            ),
            (
                View::Library,
                Icon::Library,
                crate::i18n::t("view.library.title"),
                None,
            ),
            (
                View::Albums,
                Icon::Album,
                crate::i18n::t("view.albums.title"),
                Some(stats.albums),
            ),
            (
                View::Artists,
                Icon::Artist,
                crate::i18n::t("view.artists.title"),
                Some(stats.artists),
            ),
            (
                View::Tracks,
                Icon::Tracks,
                crate::i18n::t("view.tracks.title"),
                Some(stats.tracks),
            ),
            (
                View::Folders,
                Icon::Folder,
                crate::i18n::t("view.folders.title"),
                Some(folder_count),
            ),
            (
                View::Playlists,
                Icon::Playlist,
                crate::i18n::t("view.playlists.title"),
                Some(self.library.playlists.len()),
            ),
            (
                View::Favorites,
                Icon::Heart,
                crate::i18n::t("view.favorites.title"),
                Some(fav_count),
            ),
        ];
        if self.library.tracks.is_empty() {
            nav.retain(|(view, _, _, _)| *view != View::NowPlaying);
        }
        let mut go_view = None;
        for (view, icon, label, badge) in nav {
            if self.nav_item(ui, view, icon, label, badge) {
                go_view = Some(view);
            }
        }
        ui.add_space(12.0);
        section_label(ui, crate::i18n::t("sidebar.section_sound"));
        ui.add_space(2.0);
        let eq_marker = if self.audio.dsp_active() {
            Some("DSP")
        } else {
            None
        };
        if self.nav_item(
            ui,
            View::Audio,
            Icon::Sliders,
            crate::i18n::t("nav.audio_path"),
            None,
        ) {
            go_view = Some(View::Audio);
        }
        let _ = eq_marker;
        if let Some(v) = go_view {
            if v != self.view {
                self.clear_detail_selections();
            }
            self.view = v;
        }

        if self.show_quality {
            // Quality summary card
            ui.add_space(14.0);
            let (qrect, _) = ui.allocate_exact_size(Vec2::new(width, 112.0), Sense::hover());
            {
                let painter = ui.painter();
                gradient_round_rect(
                    painter,
                    qrect,
                    15.0,
                    Color32::from_rgb(20, 28, 40),
                    Color32::from_rgb(15, 21, 31),
                    Color32::from_rgb(12, 17, 26),
                    Color32::from_rgb(13, 19, 28),
                );
                painter.rect_stroke(
                    qrect,
                    15.0,
                    Stroke::new(1.0, with_alpha(GOLD, 42)),
                    StrokeKind::Inside,
                );
                radial_glow(
                    painter,
                    Pos2::new(qrect.right() - 14.0, qrect.top() + 10.0),
                    86.0,
                    with_alpha(GOLD, 70),
                    0.35,
                );
                tracked(
                    painter,
                    Pos2::new(qrect.left() + 14.0, qrect.top() + 13.0),
                    crate::i18n::t("sidebar.collection_quality"),
                    medium(8.6),
                    TEXT_DIM,
                    1.5,
                );
                let big = tr!(
                    "sidebar.quality_count",
                    hires = stats.hires,
                    total = stats.tracks
                );
                painter.text(
                    Pos2::new(qrect.left() + 14.0, qrect.top() + 30.0),
                    Align2::LEFT_TOP,
                    &big,
                    bold(21.0),
                    TEXT,
                );
                painter.text(
                    Pos2::new(qrect.left() + 14.0, qrect.top() + 58.0),
                    Align2::LEFT_TOP,
                    crate::i18n::t("sidebar.tracks_in_hires"),
                    regular(11.0),
                    TEXT_SOFT,
                );
                // quality bar
                let bar = Rect::from_min_max(
                    Pos2::new(qrect.left() + 14.0, qrect.bottom() - 28.0),
                    Pos2::new(qrect.right() - 14.0, qrect.bottom() - 22.0),
                );
                painter.rect_filled(bar, 3.0, Color32::from_rgb(32, 45, 62));
                if stats.tracks > 0 {
                    let frac = stats.hires as f32 / stats.tracks as f32;
                    let fill = Rect::from_min_max(
                        bar.min,
                        Pos2::new(bar.left() + bar.width() * frac, bar.bottom()),
                    );
                    gradient_h_round_rect(painter, fill, 3.0, GOLD_DEEP, GOLD_BRIGHT);
                }
                // legend
                let ly = qrect.bottom() - 14.0;
                painter.circle_filled(Pos2::new(qrect.left() + 18.0, ly), 2.6, GOLD);
                painter.text(
                    Pos2::new(qrect.left() + 25.0, ly),
                    Align2::LEFT_CENTER,
                    tr!("sidebar.hires_legend", count = stats.hires),
                    regular(10.0),
                    TEXT_SOFT,
                );
                painter.circle_filled(Pos2::new(qrect.left() + 92.0, ly), 2.6, BLUE);
                painter.text(
                    Pos2::new(qrect.left() + 99.0, ly),
                    Align2::LEFT_CENTER,
                    tr!("sidebar.other_legend", count = stats.non_hires),
                    regular(10.0),
                    TEXT_SOFT,
                );
            }
        }
        // Keep app preferences reachable even before any music is imported.
        ui.add_space((ui.available_height() - 117.0).max(4.0));
        if self.nav_item(
            ui,
            View::Settings,
            Icon::Settings,
            crate::i18n::t("view.settings.title"),
            None,
        ) {
            self.view = View::Settings;
            self.clear_detail_selections();
        }
        // Output card pinned to the bottom
        let card_h = 72.0;
        let avail = ui.available_height();
        if avail > card_h + 8.0 {
            ui.add_space(avail - card_h);
        } else {
            ui.add_space(8.0);
        }
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, card_h), Sense::click());
        let hovered = resp.hovered();
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let sv = self.signal_view();
        {
            let painter = ui.painter();
            let fill = if hovered { CARD_HOVER } else { CARD };
            painter.rect(
                rect,
                14.0,
                fill,
                Stroke::new(
                    1.0,
                    if hovered {
                        with_alpha(GOLD, 80)
                    } else {
                        BORDER
                    },
                ),
                StrokeKind::Inside,
            );
            // icon tile
            let ic = Rect::from_center_size(
                Pos2::new(rect.left() + 28.0, rect.center().y),
                Vec2::splat(32.0),
            );
            painter.circle_filled(ic.center(), 16.0, with_alpha(GOLD, 22));
            paint_icon(painter, ic.center(), 17.0, Icon::Device, GOLD_BRIGHT, 1.7);
            let text_x = rect.left() + 52.0;
            tracked(
                painter,
                Pos2::new(text_x, rect.top() + 12.0),
                crate::i18n::t("sidebar.sound_output"),
                medium(8.2),
                TEXT_DIM,
                1.4,
            );
            let name_font = medium(12.5);
            let name = fit_text(painter, &sv.device_name, &name_font, rect.width() - 64.0);
            painter.text(
                Pos2::new(text_x, rect.top() + 26.0),
                Align2::LEFT_TOP,
                name,
                name_font,
                TEXT,
            );
            let rate_txt = if sv.out_rate > 0 {
                format!(
                    "{} · {}",
                    fmt_rate_short(sv.out_rate),
                    sv.format_label
                        .replace(crate::i18n::t("audio.output.bit_float"), "32-bit")
                )
            } else {
                crate::i18n::t("common.no_active_output").to_owned()
            };
            painter.circle_filled(
                Pos2::new(text_x + 4.0, rect.bottom() - 17.0),
                3.0,
                if sv.bit_perfect { MINT } else { GOLD },
            );
            painter.circle_filled(
                Pos2::new(text_x + 4.0, rect.bottom() - 17.0),
                6.0,
                with_alpha(if sv.bit_perfect { MINT } else { GOLD }, 36),
            );
            let tail_font = regular(10.5);
            let tail = fit_text(painter, &rate_txt, &tail_font, rect.width() - 74.0);
            painter.text(
                Pos2::new(text_x + 13.0, rect.bottom() - 17.0),
                Align2::LEFT_CENTER,
                tail,
                tail_font,
                if sv.bit_perfect { MINT } else { TEXT_SOFT },
            );
        }
        if resp.clicked() {
            self.view = View::Audio;
            self.clear_detail_selections();
        }
    }

    fn nav_item(
        &mut self,
        ui: &mut Ui,
        view: View,
        icon: Icon,
        label: &str,
        badge: Option<usize>,
    ) -> bool {
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 37.0), Sense::click());
        let active = self.view == view;
        let rtl = crate::i18n::current().code == "ar";
        let hovered = resp.hovered();
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let painter = ui.painter();
        if active {
            gradient_h_round_rect(
                painter,
                rect,
                10.0,
                with_alpha(GOLD, 26),
                Color32::from_rgba_unmultiplied(31, 42, 58, 90),
            );
            painter.rect_stroke(
                rect,
                10.0,
                Stroke::new(1.0, with_alpha(GOLD, 45)),
                StrokeKind::Inside,
            );
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(
                        if rtl {
                            rect.right() - 4.0
                        } else {
                            rect.left() + 1.0
                        },
                        rect.center().y - 9.0,
                    ),
                    Vec2::new(3.0, 18.0),
                ),
                1.5,
                GOLD,
            );
        } else if hovered {
            painter.rect_filled(rect, 10.0, with_alpha(Color32::WHITE, 9));
        }
        let fg = if active {
            GOLD_BRIGHT
        } else if hovered {
            TEXT
        } else {
            TEXT_SOFT
        };
        paint_icon(
            painter,
            Pos2::new(
                if rtl {
                    rect.right() - 22.0
                } else {
                    rect.left() + 22.0
                },
                rect.center().y,
            ),
            17.0,
            icon,
            fg,
            1.7,
        );
        painter.text(
            Pos2::new(
                if rtl {
                    rect.right() - 40.0
                } else {
                    rect.left() + 40.0
                },
                rect.center().y,
            ),
            if rtl {
                Align2::RIGHT_CENTER
            } else {
                Align2::LEFT_CENTER
            },
            fit_text(
                painter,
                label,
                &medium(13.0),
                rect.width()
                    - 50.0
                    - badge.map_or(0.0, |n| {
                        text_width(painter, &n.to_string(), &medium(10.0)) + 16.0
                    }),
            ),
            if active { medium(13.0) } else { regular(13.0) },
            fg,
        );
        if let Some(count) = badge {
            let txt = count.to_string();
            let font = medium(10.0);
            let w = text_width(painter, &txt, &font) + 14.0;
            let badge_rect = Rect::from_center_size(
                Pos2::new(
                    if rtl {
                        rect.left() + w * 0.5 + 2.0
                    } else {
                        rect.right() - w * 0.5 - 2.0
                    },
                    rect.center().y,
                ),
                Vec2::new(w, 19.0),
            );
            painter.rect_filled(
                badge_rect,
                9.5,
                if active {
                    with_alpha(GOLD, 35)
                } else {
                    Color32::from_rgb(20, 29, 42)
                },
            );
            painter.text(
                badge_rect.center(),
                Align2::CENTER_CENTER,
                txt,
                font,
                if active { GOLD_BRIGHT } else { TEXT_DIM },
            );
        }
        resp.clicked()
    }

    pub(super) fn topbar(&mut self, ui: &mut Ui) {
        let rect = ui.max_rect();
        let gap = 12.0;
        let scan_view = self.scan_progress_view();
        let add_w = if scan_view.is_some() {
            286.0
        } else {
            text_width(
                ui.painter(),
                crate::i18n::t("topbar.add_music"),
                &bold(13.5),
            ) + 58.0
        };
        let search_w = (rect.width() * 0.25).clamp(190.0, 262.0);
        let toolbar_left = rect.right() - search_w - gap - add_w;
        let y = rect.center().y - 19.0;
        let painter = ui.painter();
        let heading_w = toolbar_left - rect.left() - gap;
        let rtl = crate::i18n::current().code == "ar";
        let title_x = if rtl {
            rect.left() + heading_w
        } else {
            rect.left()
        };
        let title_align = if rtl {
            Align2::RIGHT_TOP
        } else {
            Align2::LEFT_TOP
        };
        let title = self.view.title();
        let subtitle = self.view.subtitle();
        painter.text(
            Pos2::new(title_x, rect.top() + 6.0),
            title_align,
            fit_text(painter, title, &bold(24.0), heading_w),
            bold(24.0),
            TEXT,
        );
        let stats = self.stats();
        let sub = match self.view {
            View::NowPlaying if stats.tracks == 0 => {
                crate::i18n::t("topbar.empty_library").to_string()
            }
            View::NowPlaying => tr!(
                "topbar.collection_subtitle",
                collection = if self.library.tracks.iter().any(|t| t.is_demo) {
                    crate::i18n::raw("topbar.demo_collection")
                } else {
                    crate::i18n::raw("topbar.local_collection")
                },
                tracks = stats.tracks,
                hires = stats.hires
            ),
            _ => subtitle.to_owned(),
        };
        painter.text(
            Pos2::new(title_x, rect.top() + 39.0),
            title_align,
            fit_text(painter, &sub, &regular(12.0), heading_w),
            regular(12.0),
            TEXT_DIM,
        );

        // right toolbar
        let search_rect =
            Rect::from_min_size(Pos2::new(toolbar_left, y), Vec2::new(search_w, 38.0));
        let mut search_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(search_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        let search_resp = search_field(&mut search_ui, &mut self.search, search_w);
        if search_resp.lost_focus()
            && !self.search.trim().is_empty()
            && ui.input(|i| i.key_pressed(Key::Enter))
        {
            self.view = View::Tracks;
            self.clear_detail_selections();
        }

        let add_rect = Rect::from_min_size(
            Pos2::new(toolbar_left + search_w + gap, y),
            Vec2::new(add_w, 38.0),
        );
        let mut add_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(add_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        let add_clicked = if let Some(progress) = scan_view {
            let (rect, resp) = add_ui.allocate_exact_size(Vec2::new(add_w, 38.0), Sense::click());
            if resp.hovered() {
                add_ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let clicked = resp.clicked();
            let time = add_ui.ctx().input(|i| i.time) as f32;
            {
                let p = add_ui.painter();
                p.rect(
                    rect,
                    11.0,
                    with_alpha(GOLD, 18),
                    Stroke::new(1.0, with_alpha(GOLD, 90)),
                    StrokeKind::Inside,
                );
                let bar = Rect::from_min_size(
                    Pos2::new(rect.left() + 12.0, rect.bottom() - 11.0),
                    Vec2::new(rect.width() - 24.0, 5.0),
                );
                p.rect_filled(bar, 2.5, Color32::from_rgb(26, 36, 50));
                let text_y = rect.center().y - 5.0;
                if progress.preparing {
                    let text = tr!("topbar.scan_preparing", found = progress.discovered);
                    let f = medium(10.6);
                    p.text(
                        Pos2::new(rect.left() + 12.0, text_y),
                        Align2::LEFT_CENTER,
                        fit_text(p, &text, &f, rect.width() - 24.0),
                        f,
                        GOLD_BRIGHT,
                    );
                    let seg_w = bar.width() * 0.28;
                    let pos = (time * 0.7).rem_euclid(1.0);
                    let seg = Rect::from_min_size(
                        Pos2::new(bar.left() + pos * (bar.width() - seg_w), bar.top()),
                        Vec2::new(seg_w, bar.height()),
                    );
                    p.rect_filled(seg, 2.5, GOLD_BRIGHT);
                } else {
                    let processed = progress.processed.min(progress.total);
                    let left = tr!(
                        "topbar.scan_progress",
                        percent = progress.percent,
                        processed = processed,
                        total = progress.total
                    );
                    let eta = progress
                        .eta_secs
                        .map(|secs| tr!("topbar.scan_eta", time = fmt_time(secs)));
                    let eta_f = regular(9.4);
                    let eta_w = eta
                        .as_ref()
                        .map(|s| text_width(p, s, &eta_f))
                        .unwrap_or(0.0);
                    let left_f = medium(10.4);
                    let max_left =
                        (rect.width() - 24.0 - if eta.is_some() { eta_w + 8.0 } else { 0.0 })
                            .max(40.0);
                    p.text(
                        Pos2::new(rect.left() + 12.0, text_y),
                        Align2::LEFT_CENTER,
                        fit_text(p, &left, &left_f, max_left),
                        left_f,
                        GOLD_BRIGHT,
                    );
                    if let Some(eta) = eta {
                        p.text(
                            Pos2::new(rect.right() - 12.0, text_y),
                            Align2::RIGHT_CENTER,
                            eta,
                            eta_f,
                            TEXT_DIM,
                        );
                    }
                    let frac = if progress.total > 0 {
                        processed as f32 / progress.total as f32
                    } else {
                        0.0
                    };
                    let fill_w = bar.width() * frac.clamp(0.0, 1.0);
                    if fill_w > 0.0 {
                        p.rect_filled(
                            Rect::from_min_size(bar.min, Vec2::new(fill_w, bar.height())),
                            2.5,
                            GOLD_BRIGHT,
                        );
                    }
                }
            }
            if resp.hovered() {
                let _ = resp.on_hover_text(crate::i18n::t("topbar.scan_cancel_hint"));
            }
            clicked
        } else {
            gold_button(
                &mut add_ui,
                crate::i18n::t("topbar.add_music"),
                Some(Icon::Plus),
                38.0,
            )
            .clicked()
        };
        if add_clicked {
            if self.scanning {
                self.cancel_scan();
            } else {
                self.add_modal_open = true;
                self.add_error = None;
            }
        }
        // hairline at the bottom of the panel
        hairline(
            ui.painter(),
            rect.bottom() + 4.0,
            ui.max_rect().left() - 28.0,
            ui.max_rect().right() + 28.0,
            BORDER_SOFT,
        );
    }

    pub(super) fn queue_panel(&mut self, ui: &mut Ui) {
        let rect = ui.max_rect();
        let ctx = ui.ctx().clone();
        let width = ui.available_width();
        // header
        let (header_rect, _) = ui.allocate_exact_size(Vec2::new(width, 34.0), Sense::hover());
        let count = self.queue.len();
        let active_pos = self
            .current_id
            .and_then(|c| self.queue.iter().position(|q| *q == c))
            .map(|p| p + 1)
            .unwrap_or(0);
        {
            let painter = ui.painter();
            painter.text(
                Pos2::new(header_rect.left(), header_rect.top() + 3.0),
                Align2::LEFT_TOP,
                crate::i18n::t("queue.title"),
                bold(18.0),
                TEXT,
            );
            painter.text(
                Pos2::new(header_rect.left(), header_rect.top() + 24.0),
                Align2::LEFT_TOP,
                tr!("queue.position", active = active_pos, total = count),
                regular(10.5),
                TEXT_DIM,
            );
        }
        let mut shuffle_clicked = false;
        let btn_rect = Rect::from_center_size(
            Pos2::new(header_rect.right() - 16.0, header_rect.center().y + 2.0),
            Vec2::splat(32.0),
        );
        let mut btn_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(btn_rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        if square_button(
            &mut btn_ui,
            Icon::Shuffle,
            30.0,
            self.shuffle,
            crate::i18n::t("queue.shuffle_tooltip"),
        )
        .clicked()
        {
            shuffle_clicked = true;
        }
        if shuffle_clicked {
            self.toggle_shuffle();
        }
        ui.add_space(12.0);

        let row_count = self.queue.len().max(1);
        let gaps = 6.0 * (row_count.saturating_sub(1)) as f32;
        let row_h = ((ui.available_height() - 4.0 - gaps) / row_count as f32).clamp(50.0, 62.0);
        let compact_row = row_h < 57.0;
        let total_rows = self.queue.len();
        let mut to_play: Option<(u64, usize)> = None;
        ScrollArea::vertical()
            .id_salt("aura_queue_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if total_rows == 0 {
                    ui.add_space(24.0);
                    let painter = ui.painter();
                    let r = ui.available_rect_before_wrap();
                    painter.text(
                        Pos2::new(r.center().x, r.top() + 40.0),
                        Align2::CENTER_CENTER,
                        crate::i18n::t("queue.empty_title"),
                        medium(13.0),
                        TEXT_SOFT,
                    );
                    painter.text(
                        Pos2::new(r.center().x, r.top() + 62.0),
                        Align2::CENTER_CENTER,
                        crate::i18n::t("queue.empty_hint"),
                        regular(11.0),
                        TEXT_DIM,
                    );
                    return;
                }
                let step = row_h + 6.0;
                let list_top = ui.cursor().top();
                let clip = ui.clip_rect();
                let first_row = if clip.top() <= list_top {
                    0
                } else {
                    (((clip.top() - list_top) / step).floor() as isize).max(0) as usize
                }
                .min(total_rows);
                let last_row = if clip.bottom() <= list_top {
                    first_row
                } else {
                    ((((clip.bottom() - list_top) / step).ceil() as isize) + 1)
                        .clamp(0, total_rows as isize) as usize
                }
                .max(first_row);
                if first_row > 0 {
                    ui.allocate_exact_size(
                        Vec2::new(width, first_row as f32 * step),
                        Sense::hover(),
                    );
                }
                let current_id = self.current_id;
                let is_playing = self.is_playing;
                for idx in first_row..last_row {
                    let queue_idx = idx;
                    let id = self.queue[idx];
                    let Some(track) = self.library.track(id).cloned() else {
                        continue;
                    };
                    let active = Some(id) == current_id;
                    let tex = self.cover_texture_thumb(&ctx, &track, 64);
                    let (row_rect, resp) =
                        ui.allocate_exact_size(Vec2::new(width, row_h), Sense::click());
                    let hovered = resp.hovered();
                    if hovered {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    {
                        let painter = ui.painter();
                        let fill = if active {
                            Color32::from_rgb(22, 31, 45)
                        } else if hovered {
                            CARD
                        } else {
                            Color32::from_rgb(12, 18, 27)
                        };
                        let border = if active {
                            with_alpha(GOLD, 88)
                        } else if hovered {
                            with_alpha(GOLD, 36)
                        } else {
                            Color32::from_rgb(21, 30, 43)
                        };
                        painter.rect(
                            row_rect,
                            13.0,
                            fill,
                            Stroke::new(1.0, border),
                            StrokeKind::Inside,
                        );
                        if active {
                            gradient_h_round_rect(
                                painter,
                                row_rect,
                                13.0,
                                with_alpha(GOLD, 22),
                                Color32::TRANSPARENT,
                            );
                            painter.rect_filled(
                                Rect::from_min_size(
                                    Pos2::new(row_rect.left() + 1.0, row_rect.center().y - 13.0),
                                    Vec2::new(3.0, 26.0),
                                ),
                                1.5,
                                GOLD,
                            );
                        }
                        // cover
                        let thumb = if compact_row { 38.0 } else { 44.0 };
                        let art = Rect::from_min_size(
                            Pos2::new(row_rect.left() + 9.0, row_rect.center().y - thumb * 0.5),
                            Vec2::splat(thumb),
                        );
                        paint_cover(
                            painter,
                            art,
                            track.color_seed as u64,
                            &track.album,
                            &track.artist,
                            tex,
                        );
                        if hovered && !active {
                            painter.circle_filled(
                                art.center(),
                                13.0,
                                Color32::from_black_alpha(130),
                            );
                            paint_icon(
                                painter,
                                art.center(),
                                12.0,
                                Icon::Play,
                                Color32::WHITE,
                                1.5,
                            );
                        }
                        if active {
                            painter.circle_filled(
                                art.center(),
                                14.0,
                                Color32::from_black_alpha(110),
                            );
                            paint_icon(
                                painter,
                                art.center(),
                                if is_playing { 13.0 } else { 12.0 },
                                if is_playing { Icon::Pause } else { Icon::Play },
                                GOLD_BRIGHT,
                                1.7,
                            );
                        }
                        let tx = art.right() + 11.0;
                        let right_w = 58.0;
                        let title_font = medium(if compact_row { 12.0 } else { 12.6 });
                        let title = fit_text(
                            painter,
                            crate::model::display_tag(&track.title),
                            &title_font,
                            row_rect.width() - 9.0 - thumb - 10.0 - right_w - 8.0,
                        );
                        let title_y = if compact_row {
                            row_rect.center().y - 17.0
                        } else {
                            row_rect.top() + 14.0
                        };
                        painter.text(
                            Pos2::new(tx, title_y),
                            Align2::LEFT_TOP,
                            title,
                            title_font,
                            if active {
                                TEXT
                            } else {
                                Color32::from_rgb(224, 231, 241)
                            },
                        );
                        let artist_font = regular(if compact_row { 10.2 } else { 10.8 });
                        let artist = fit_text(
                            painter,
                            crate::model::display_tag(&track.artist),
                            &artist_font,
                            row_rect.width() - 9.0 - thumb - 10.0 - right_w - 8.0,
                        );
                        painter.text(
                            Pos2::new(
                                tx,
                                if compact_row {
                                    row_rect.center().y + 2.0
                                } else {
                                    row_rect.top() + 35.0
                                },
                            ),
                            Align2::LEFT_TOP,
                            artist,
                            artist_font,
                            if active {
                                with_alpha(GOLD_BRIGHT, 175)
                            } else {
                                TEXT_DIM
                            },
                        );
                        // right column
                        let fmt_font = medium(9.5);
                        let fmt = track.format_short();
                        let fw = text_width(painter, &fmt, &fmt_font) + 12.0;
                        let frect = Rect::from_min_size(
                            Pos2::new(
                                row_rect.right() - fw - 10.0,
                                if compact_row {
                                    row_rect.center().y - 20.0
                                } else {
                                    row_rect.top() + 13.0
                                },
                            ),
                            Vec2::new(fw, 18.0),
                        );
                        painter.rect_filled(
                            frect,
                            9.0,
                            if track.is_hires() {
                                with_alpha(GOLD, 20)
                            } else {
                                Color32::from_rgb(22, 31, 45)
                            },
                        );
                        painter.text(
                            frect.center(),
                            Align2::CENTER_CENTER,
                            fmt,
                            fmt_font,
                            if track.is_hires() {
                                GOLD_BRIGHT
                            } else {
                                TEXT_SOFT
                            },
                        );
                        painter.text(
                            Pos2::new(
                                row_rect.right() - 11.0,
                                if compact_row {
                                    row_rect.center().y + 3.0
                                } else {
                                    row_rect.top() + 39.0
                                },
                            ),
                            Align2::RIGHT_TOP,
                            fmt_time(track.duration),
                            regular(10.2),
                            TEXT_DIM,
                        );
                    }
                    if resp.clicked() {
                        if active {
                            self.toggle_play();
                        } else {
                            to_play = Some((id, queue_idx));
                        }
                    }
                    let _ = idx;
                    if idx + 1 < total_rows {
                        ui.add_space(6.0);
                    }
                }
                if last_row < total_rows {
                    let target_end = list_top + total_rows as f32 * step - 6.0;
                    let current = ui.cursor().top();
                    if target_end > current {
                        ui.allocate_exact_size(
                            Vec2::new(width, target_end - current),
                            Sense::hover(),
                        );
                    }
                }
            });
        if let Some((id, qpos)) = to_play {
            self.queue_pos = qpos;
            self.start_track(id, 0.0, true);
        }
        // subtle vertical separator
        vline(
            ui.painter(),
            rect.left() - 1.0,
            rect.top() - 18.0,
            rect.bottom() + 18.0,
            BORDER_SOFT,
        );
    }

    pub(super) fn transport(&mut self, ui: &mut Ui) {
        let rect = ui.max_rect();
        let ctx = ui.ctx().clone();
        // top hairline
        hairline(
            ui.painter(),
            rect.top() - 12.0,
            rect.left() - 22.0,
            rect.right() + 22.0,
            BORDER_SOFT,
        );

        let left_w = 252.0;
        let right_w = 240.0;
        let gap = 22.0;
        let center_x0 = rect.left() + left_w;
        let center_x1 = (rect.right() - right_w).max(center_x0 + 200.0);

        // Left: mini now playing
        let track = self.current_track().cloned();
        let (left, _) = {
            let lrect = Rect::from_min_size(rect.min, Vec2::new(left_w - 14.0, rect.height()));
            let resp = ui.interact(lrect, Id::unique("aura_mini_track"), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if resp.clicked() {
                self.view = View::NowPlaying;
                self.clear_detail_selections();
            }
            let painter = ui.painter();
            if let Some(track) = &track {
                let art = Rect::from_center_size(
                    Pos2::new(lrect.left() + 30.0, lrect.center().y),
                    Vec2::splat(58.0),
                );
                let tex = self.cover_texture_thumb(&ctx, track, 96);
                radial_glow(painter, art.center(), 54.0, with_alpha(GOLD, 50), 0.35);
                paint_cover(
                    painter,
                    art,
                    track.color_seed as u64,
                    &track.album,
                    &track.artist,
                    tex,
                );
                let tx = art.right() + 12.0;
                let max_w = lrect.width() - 58.0 - 14.0;
                let tf = medium(13.0);
                let t = fit_text(painter, crate::model::display_tag(&track.title), &tf, max_w);
                painter.text(
                    Pos2::new(tx, lrect.center().y - 26.0),
                    Align2::LEFT_TOP,
                    t,
                    tf,
                    TEXT,
                );
                let af = regular(11.2);
                let a = fit_text(
                    painter,
                    crate::model::display_tag(&track.artist),
                    &af,
                    max_w,
                );
                painter.text(
                    Pos2::new(tx, lrect.center().y - 5.0),
                    Align2::LEFT_TOP,
                    a,
                    af,
                    TEXT_DIM,
                );
                // hi-res marker
                let f = medium(8.5);
                let tag = format!("{} · {}", track.format.to_uppercase(), track.format_short());
                painter.circle_filled(
                    Pos2::new(tx + 3.0, lrect.center().y + 22.0),
                    2.4,
                    if track.is_hires() { GOLD } else { BLUE },
                );
                painter.text(
                    Pos2::new(tx + 10.0, lrect.center().y + 22.0),
                    Align2::LEFT_CENTER,
                    tag,
                    f,
                    if track.is_hires() { GOLD } else { TEXT_SOFT },
                );
            } else {
                let painter = ui.painter();
                painter.text(
                    lrect.center(),
                    Align2::CENTER_CENTER,
                    crate::i18n::t("transport.nothing_playing"),
                    medium(13.0),
                    TEXT_DIM,
                );
            }
            (lrect, resp)
        };
        let _ = left;

        // Right: volume + output pill
        let rleft = center_x1 + gap;
        // volume row (dB scale with Volume Protection)
        let vol_y = rect.top() + 12.0;
        let muted = self.audio.volume.muted;
        let vol_db_now = self.audio.volume.level_db;
        let dsd_bypass = self
            .engine
            .as_ref()
            .is_some_and(|e| e.info().is_direct_dsd());
        let mute_clicked = {
            let brect = Rect::from_min_size(Pos2::new(rleft, vol_y), Vec2::splat(30.0));
            let mut bui = ui.new_child(
                UiBuilder::new()
                    .max_rect(brect)
                    .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
            );
            icon_button(
                &mut bui,
                if muted || vol_db_now <= -59.9 {
                    Icon::VolumeMute
                } else {
                    Icon::Volume
                },
                28.0,
                TEXT_SOFT,
                GOLD_BRIGHT,
                crate::i18n::t("transport.mute_tooltip"),
            )
            .clicked()
        };
        if mute_clicked {
            self.toggle_mute();
        }
        let slider_x = rleft + 34.0;
        let pct_w = 58.0;
        let slider_w = (rect.right() - slider_x - pct_w - 4.0).max(60.0);
        let srect =
            Rect::from_min_size(Pos2::new(slider_x, vol_y - 3.0), Vec2::new(slider_w, 34.0));
        let mut sui = ui.new_child(
            UiBuilder::new()
                .max_rect(srect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        let vol = if muted {
            0.0
        } else if dsd_bypass {
            1.0
        } else {
            db_to_slider(vol_db_now)
        };
        let so = slider(
            &mut sui,
            slider_w,
            vol,
            GOLD,
            Color32::from_rgb(35, 47, 65),
            26.0,
        );
        if !dsd_bypass && (so.response.clicked() || so.response.dragged()) {
            if let Some(pos) = so.response.interact_pointer_pos() {
                let pad = 7.0;
                let usable = (slider_w - pad * 2.0).max(1.0);
                let v = ((pos.x - srect.left() - pad) / usable).clamp(0.0, 1.0);
                let db = slider_to_db(v);
                if muted && db <= -59.9 {
                    // Keep mute until the user moves away from the bottom.
                } else {
                    self.set_volume_db(db);
                }
            }
        }
        let vol_label = if self.audio.volume.muted {
            crate::i18n::t("units.db_off").to_owned()
        } else if dsd_bypass {
            crate::i18n::t("units.volume_dac").to_owned()
        } else if self.audio.volume.mode == crate::audio::VolumeMode::Disabled {
            crate::i18n::t("units.db_zero").to_owned()
        } else if self.audio.volume.level_db <= -59.5 {
            crate::i18n::t("units.db_neg_inf").to_owned()
        } else {
            tr!(
                "units.db_value",
                value = format!("{:.1}", self.audio.volume.level_db)
            )
            .replace('.', crate::i18n::decimal_point())
        };
        ui.painter().text(
            Pos2::new(rect.right(), vol_y + 12.0),
            Align2::RIGHT_CENTER,
            vol_label,
            regular(10.5),
            if self.audio.volume.muted {
                TEXT_DIM
            } else {
                TEXT_SOFT
            },
        );
        let _ = so.changed;

        // output pill
        let sv = self.signal_view();
        let pill_rect = Rect::from_min_size(
            Pos2::new(rleft, vol_y + 38.0),
            Vec2::new(rect.right() - rleft, 30.0),
        );
        let pr = ui.interact(pill_rect, Id::unique("aura_output_pill"), Sense::click());
        if pr.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        {
            let painter = ui.painter();
            painter.rect(
                pill_rect,
                9.0,
                if pr.hovered() { CARD_HOVER } else { CARD },
                Stroke::new(
                    1.0,
                    if pr.hovered() {
                        with_alpha(GOLD, 80)
                    } else {
                        BORDER
                    },
                ),
                StrokeKind::Inside,
            );
            let dot_col = if sv.bit_perfect { MINT } else { GOLD };
            painter.circle_filled(
                Pos2::new(pill_rect.left() + 13.0, pill_rect.center().y),
                3.0,
                dot_col,
            );
            painter.circle_filled(
                Pos2::new(pill_rect.left() + 13.0, pill_rect.center().y),
                6.0,
                with_alpha(dot_col, 32),
            );
            let text = if sv.out_rate > 0 {
                if sv.mp3_enhance_active {
                    format!(
                        "{} · {} · {}",
                        crate::i18n::t("signal.badge_mp3"),
                        sv.device_name,
                        fmt_rate_short(sv.out_rate)
                    )
                } else {
                    format!("{} · {}", sv.device_name, fmt_rate_short(sv.out_rate))
                }
            } else {
                sv.device_name.clone()
            };
            let font = medium(10.6);
            let t = fit_text(painter, &text, &font, pill_rect.width() - 48.0);
            painter.text(
                Pos2::new(pill_rect.left() + 24.0, pill_rect.center().y),
                Align2::LEFT_CENTER,
                t,
                font,
                if sv.bit_perfect {
                    Color32::from_rgb(186, 238, 222)
                } else {
                    TEXT_SOFT
                },
            );
            paint_icon(
                painter,
                Pos2::new(pill_rect.right() - 15.0, pill_rect.center().y),
                12.0,
                Icon::ChevronRight,
                TEXT_DIM,
                1.7,
            );
        }
        if pr.clicked() {
            self.view = View::Audio;
            self.clear_detail_selections();
        }

        // Center: transport controls
        let cx = (center_x0 + center_x1) * 0.5;
        let ctrl_y = rect.top() + 13.0;
        let btn_positions: [(f32, f32, u8); 5] = [
            (-92.0, 32.0, 0),
            (-50.0, 36.0, 1),
            (0.0, 52.0, 2),
            (50.0, 36.0, 3),
            (92.0, 32.0, 4),
        ];
        let mut actions: Vec<u8> = Vec::new();
        for (off, size, action) in btn_positions {
            let center = Pos2::new(cx + off, ctrl_y + 26.0);
            let brect = Rect::from_center_size(center, Vec2::splat(size.max(32.0) + 6.0));
            let mut bui = ui.new_child(
                UiBuilder::new()
                    .max_rect(brect)
                    .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
            );
            let clicked = match action {
                0 => icon_button(
                    &mut bui,
                    Icon::Shuffle,
                    32.0,
                    if self.shuffle { GOLD_BRIGHT } else { TEXT_DIM },
                    GOLD_BRIGHT,
                    crate::i18n::t("transport.shuffle_tooltip"),
                )
                .clicked(),
                1 => icon_button(
                    &mut bui,
                    Icon::Prev,
                    36.0,
                    TEXT,
                    GOLD_BRIGHT,
                    crate::i18n::t("transport.prev_tooltip"),
                )
                .clicked(),
                2 => play_button(&mut bui, self.is_playing, 50.0).clicked(),
                3 => icon_button(
                    &mut bui,
                    Icon::Next,
                    36.0,
                    TEXT,
                    GOLD_BRIGHT,
                    crate::i18n::t("transport.next_tooltip"),
                )
                .clicked(),
                _ => {
                    let icon = if self.repeat == RepeatMode::One {
                        Icon::RepeatOne
                    } else {
                        Icon::Repeat
                    };
                    icon_button(
                        &mut bui,
                        icon,
                        32.0,
                        if self.repeat != RepeatMode::Off {
                            GOLD_BRIGHT
                        } else {
                            TEXT_DIM
                        },
                        GOLD_BRIGHT,
                        crate::i18n::t("transport.repeat_tooltip"),
                    )
                    .clicked()
                }
            };
            if clicked {
                actions.push(action);
            }
        }
        for action in actions {
            match action {
                0 => self.toggle_shuffle(),
                1 => self.prev_track(),
                2 => self.toggle_play(),
                3 => self.next_track_manual(),
                _ => self.cycle_repeat(),
            }
        }

        // progress row
        let duration = track.as_ref().map(|t| t.duration).unwrap_or(0.0);
        let frac = if duration > 0.0 {
            (self.position / duration).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let prog_y = rect.top() + 64.0;
        let time_w = 36.0;
        let sx0 = center_x0 + time_w + 10.0;
        let sx1 = center_x1 - time_w - 10.0;
        let sw = (sx1 - sx0).max(100.0);
        ui.painter().text(
            Pos2::new(sx0 - 10.0, prog_y + 12.0),
            Align2::RIGHT_CENTER,
            fmt_time(self.position),
            regular(10.8),
            TEXT_SOFT,
        );
        ui.painter().text(
            Pos2::new(sx1 + 10.0, prog_y + 12.0),
            Align2::LEFT_CENTER,
            fmt_time(duration),
            regular(10.8),
            TEXT_DIM,
        );
        let prect = Rect::from_min_size(Pos2::new(sx0, prog_y - 4.0), Vec2::new(sw, 32.0));
        let mut pui = ui.new_child(
            UiBuilder::new()
                .max_rect(prect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        let so = slider(
            &mut pui,
            sw,
            frac,
            GOLD,
            Color32::from_rgb(33, 45, 62),
            28.0,
        );
        if so.response.clicked() || so.response.dragged() {
            if let Some(pos) = so.response.interact_pointer_pos() {
                let pad = 7.0;
                let usable = (sw - pad * 2.0).max(1.0);
                let f = ((pos.x - prect.left() - pad) / usable).clamp(0.0, 1.0);
                self.scrubbing = true;
                self.position = f as f64 * duration;
                if so.response.drag_stopped() || so.response.clicked() {
                    self.scrubbing = false;
                    self.seek_current(self.position);
                }
            }
        } else if self.scrubbing {
            self.scrubbing = false;
            self.seek_current(self.position);
        }
    }
}
