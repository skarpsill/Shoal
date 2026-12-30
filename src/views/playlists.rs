use super::*;

impl ShoalApp {
    // ── Playlists ─────────────────────────────────────────────────────
    pub(crate) fn view_playlists(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if self.selected_smart.is_some() && self.selected_playlist.is_none() {
            self.view_smart_playlist(ui);
            return;
        }
        let Some(idx) = self.selected_playlist else {
            ScrollArea::vertical()
                .id_salt("aura_playlists_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let (top, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::hover());
                    ui.painter().text(
                        Pos2::new(top.left(), top.top() + 2.0),
                        Align2::LEFT_TOP,
                        tr!("playlists.count", count = self.library.playlists.len()),
                        regular(11.5),
                        TEXT_DIM,
                    );
                    ui.add_space(10.0);
                    let gap = 14.0;
                    let cols = if ui.available_width() >= 800.0 { 2 } else { 1 };
                    let cw = ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32)
                        .max(240.0);
                    let mut col = 0usize;
                    let mut row_rect: Option<Rect> = None;
                    let mut select: Option<usize> = None;
                    let playlists = self.library.playlists.clone();
                    for (i, playlist) in playlists.iter().enumerate() {
                        if col == 0 {
                            let (r, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 142.0),
                                Sense::hover(),
                            );
                            row_rect = Some(r);
                        }
                        let base = row_rect.unwrap();
                        let cell = Rect::from_min_size(
                            Pos2::new(base.left() + (cw + gap) * col as f32, base.top()),
                            Vec2::new(cw, 142.0),
                        );
                        let resp = ui.interact(
                            cell,
                            Id::unique(("aura_playlist_card", i)),
                            Sense::click(),
                        );
                        let hovered = resp.hovered();
                        if hovered {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        let t = ui.ctx().animate_bool(resp.id, hovered);
                        let p = ui.painter();
                        gradient_round_rect(
                            p,
                            cell,
                            17.0,
                            Color32::from_rgb(21, 30, 44),
                            Color32::from_rgb(16, 24, 37),
                            Color32::from_rgb(13, 20, 31),
                            Color32::from_rgb(15, 22, 34),
                        );
                        p.rect_stroke(
                            cell,
                            17.0,
                            Stroke::new(1.0, with_alpha(GOLD, (40.0 + 70.0 * t) as u8)),
                            StrokeKind::Inside,
                        );
                        let art = Rect::from_min_size(
                            Pos2::new(cell.left() + 16.0, cell.top() + 16.0),
                            Vec2::splat(110.0),
                        );
                        paint_cover(
                            p,
                            art,
                            (playlist.seed as u64) * 7 + 3,
                            playlist.display_name(),
                            crate::i18n::t("playlists.cover_label"),
                            None,
                        );
                        if t > 0.01 {
                            let c = art.center();
                            p.circle_filled(
                                c,
                                18.0,
                                Color32::from_rgba_unmultiplied(10, 14, 20, (170.0 * t) as u8),
                            );
                            paint_icon(
                                p,
                                c,
                                15.0,
                                Icon::Play,
                                with_alpha(GOLD_BRIGHT, (240.0 * t) as u8),
                                1.5,
                            );
                        }
                        let tx = art.right() + 16.0;
                        let tw = cell.right() - tx - 34.0;
                        let tf = bold(16.0);
                        let name = fit_text(p, playlist.display_name(), &tf, tw);
                        p.text(
                            Pos2::new(tx, cell.top() + 25.0),
                            Align2::LEFT_TOP,
                            name,
                            tf,
                            TEXT,
                        );
                        let df = regular(11.3);
                        let desc_lines = wrap_lines(p, playlist.display_description(), &df, tw, 2);
                        for (li, line) in desc_lines.iter().enumerate() {
                            p.text(
                                Pos2::new(tx, cell.top() + 52.0 + li as f32 * 15.0),
                                Align2::LEFT_TOP,
                                line,
                                df.clone(),
                                TEXT_DIM,
                            );
                        }
                        let count = playlist
                            .track_ids
                            .iter()
                            .filter(|id| self.library.track(**id).is_some())
                            .count();
                        let dur: f64 = playlist
                            .track_ids
                            .iter()
                            .filter_map(|id| self.library.track(*id))
                            .map(|t| t.duration)
                            .sum();
                        let meta = tr!(
                            "playlists.meta",
                            count = count,
                            duration = if dur > 0.0 {
                                fmt_time(dur)
                            } else {
                                "—".to_owned()
                            }
                        );
                        p.text(
                            Pos2::new(tx, cell.bottom() - 25.0),
                            Align2::LEFT_CENTER,
                            meta,
                            regular(10.8),
                            if hovered { GOLD_BRIGHT } else { TEXT_SOFT },
                        );
                        paint_icon(
                            p,
                            Pos2::new(cell.right() - 22.0, cell.center().y),
                            14.0,
                            Icon::ChevronRight,
                            if hovered { GOLD_BRIGHT } else { TEXT_FAINT },
                            1.8,
                        );
                        if resp.clicked() {
                            select = Some(i);
                        }
                        col += 1;
                        if col >= cols {
                            col = 0;
                        }
                    }
                    if let Some(i) = select {
                        self.selected_playlist = Some(i);
                        self.selected_smart = None;
                    }

                    // Metadata-driven smart playlists (artist / genre).
                    ui.add_space(14.0);
                    let smarts = self.library.smart_playlists();
                    let (hr, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::hover());
                    {
                        let p = ui.painter();
                        p.text(
                            Pos2::new(hr.left(), hr.center().y),
                            Align2::LEFT_CENTER,
                            crate::i18n::t("playlists.smart_section"),
                            bold(16.0),
                            TEXT,
                        );
                        p.text(
                            Pos2::new(hr.right() - 10.0, hr.center().y),
                            Align2::RIGHT_CENTER,
                            crate::i18n::t("playlists.smart_hint"),
                            regular(10.2),
                            TEXT_DIM,
                        );
                    }
                    if smarts.is_empty() {
                        ui.label(
                            RichText::new(crate::i18n::t("playlists.smart_empty"))
                                .font(regular(11.5))
                                .color(TEXT_DIM),
                        );
                    } else {
                        let gap = 10.0;
                        let cols = if ui.available_width() >= 820.0 {
                            3
                        } else if ui.available_width() >= 560.0 {
                            2
                        } else {
                            1
                        };
                        let cw = ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32)
                            .max(210.0);
                        let card_h = 76.0;
                        let mut col = 0usize;
                        let mut row_rect: Option<Rect> = None;
                        let mut smart_select: Option<SmartPlaylist> = None;
                        for (i, sp) in smarts.iter().enumerate() {
                            if col == 0 {
                                let (r, _) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), card_h + 10.0),
                                    Sense::hover(),
                                );
                                row_rect = Some(r);
                            }
                            let base = row_rect.unwrap();
                            let cell = Rect::from_min_size(
                                Pos2::new(base.left() + (cw + gap) * col as f32, base.top()),
                                Vec2::new(cw, card_h),
                            );
                            let resp = ui.interact(
                                cell,
                                Id::unique(("shoal_smart_card", i)),
                                Sense::click(),
                            );
                            let hovered = resp.hovered();
                            if hovered {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }
                            let accent = match sp.kind {
                                SmartKind::Artist => BLUE,
                                SmartKind::Genre => VIOLET,
                            };
                            let count = sp
                                .track_ids
                                .iter()
                                .filter(|id| self.library.track(**id).is_some())
                                .count();
                            let kind_label = match sp.kind {
                                SmartKind::Artist => crate::i18n::t("playlists.kind_artist"),
                                SmartKind::Genre => crate::i18n::t("playlists.kind_genre"),
                            };
                            let p = ui.painter();
                            p.rect(
                                cell,
                                14.0,
                                if hovered {
                                    Color32::from_rgb(22, 31, 46)
                                } else {
                                    Color32::from_rgb(15, 23, 36)
                                },
                                Stroke::new(
                                    1.0,
                                    if hovered {
                                        with_alpha(accent, 130)
                                    } else {
                                        BORDER
                                    },
                                ),
                                StrokeKind::Inside,
                            );
                            let ic = Pos2::new(cell.left() + 27.0, cell.center().y);
                            p.circle_filled(ic, 16.0, with_alpha(accent, 26));
                            paint_icon(
                                p,
                                ic,
                                16.0,
                                match sp.kind {
                                    SmartKind::Artist => Icon::Artist,
                                    SmartKind::Genre => Icon::Sparkle,
                                },
                                accent,
                                1.7,
                            );
                            let tx = cell.left() + 52.0;
                            let tw = cell.right() - tx - 34.0;
                            let nf = medium(12.6);
                            let name = fit_text(p, &sp.name, &nf, tw);
                            p.text(
                                Pos2::new(tx, cell.top() + 17.0),
                                Align2::LEFT_TOP,
                                name,
                                nf,
                                if hovered { TEXT } else { TEXT_SOFT },
                            );
                            let meta =
                                tr!("playlists.smart_meta", count = count, kind = kind_label);
                            let mf = regular(10.2);
                            p.text(
                                Pos2::new(tx, cell.bottom() - 24.0),
                                Align2::LEFT_CENTER,
                                fit_text(p, &meta, &mf, tw),
                                mf,
                                if hovered { GOLD_BRIGHT } else { TEXT_DIM },
                            );
                            if hovered {
                                paint_icon(
                                    p,
                                    Pos2::new(cell.right() - 20.0, cell.center().y),
                                    14.0,
                                    Icon::Play,
                                    GOLD_BRIGHT,
                                    1.5,
                                );
                            }
                            if resp.clicked() {
                                smart_select = Some(sp.clone());
                            }
                            col += 1;
                            if col >= cols {
                                col = 0;
                            }
                        }
                        if col != 0 {
                            ui.add_space(4.0);
                        }
                        if let Some(sp) = smart_select {
                            self.selected_smart = Some(sp);
                            self.selected_playlist = None;
                        }
                    }
                    ui.add_space(10.0);
                });
            return;
        };

        // Playlist detail
        if idx >= self.library.playlists.len() {
            self.selected_playlist = None;
            return;
        }
        let playlist = self.library.playlists[idx].clone();
        let ids: Vec<u64> = playlist
            .track_ids
            .iter()
            .copied()
            .filter(|id| self.library.track(*id).is_some())
            .filter(|id| {
                self.library
                    .track(*id)
                    .map(|t| track_matches(t, &self.search))
                    .unwrap_or(false)
            })
            .collect();
        ScrollArea::vertical()
            .id_salt("aura_playlist_detail_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let (top, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::hover());
                let back_rect = Rect::from_min_size(
                    Pos2::new(top.left(), top.top() + 1.0),
                    Vec2::new(138.0, 30.0),
                );
                let mut bui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(back_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                let back = ghost_button(
                    &mut bui,
                    crate::i18n::t("playlists.back"),
                    Some(Icon::ArrowLeft),
                    false,
                    30.0,
                )
                .clicked();
                let _ = ctx;

                let dur: f64 = ids
                    .iter()
                    .filter_map(|id| self.library.track(*id))
                    .map(|t| t.duration)
                    .sum();
                let (hero, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 168.0), Sense::hover());
                let art = Rect::from_min_size(
                    Pos2::new(hero.left(), hero.top() + 4.0),
                    Vec2::splat(148.0),
                );
                {
                    let p = ui.painter();
                    radial_glow(p, art.center(), 130.0, with_alpha(GOLD, 60), 0.35);
                    paint_cover(
                        p,
                        art,
                        (playlist.seed as u64) * 7 + 3,
                        playlist.display_name(),
                        crate::i18n::t("playlists.cover_label"),
                        None,
                    );
                    let tx = art.right() + 24.0;
                    tracked(
                        p,
                        Pos2::new(tx, hero.top() + 15.0),
                        crate::i18n::t("playlists.overline"),
                        medium(9.0),
                        GOLD,
                        1.7,
                    );
                    let tf = bold(27.0);
                    let title = fit_text(p, playlist.display_name(), &tf, hero.right() - tx - 4.0);
                    p.text(
                        Pos2::new(tx, hero.top() + 34.0),
                        Align2::LEFT_TOP,
                        title,
                        tf,
                        TEXT,
                    );
                    let desc = fit_text(
                        p,
                        playlist.display_description(),
                        &regular(12.2),
                        hero.right() - tx - 4.0,
                    );
                    p.text(
                        Pos2::new(tx, hero.top() + 74.0),
                        Align2::LEFT_TOP,
                        desc,
                        regular(12.2),
                        TEXT_SOFT,
                    );
                    p.text(
                        Pos2::new(tx, hero.top() + 97.0),
                        Align2::LEFT_TOP,
                        tr!(
                            "playlists.meta",
                            count = ids.len(),
                            duration = if dur > 0.0 {
                                fmt_time(dur)
                            } else {
                                "—".to_owned()
                            }
                        ),
                        regular(11.2),
                        TEXT_DIM,
                    );
                }
                let btn_y = hero.top() + 124.0;
                let play_rect = Rect::from_min_size(
                    Pos2::new(art.right() + 24.0, btn_y),
                    Vec2::new(156.0, 38.0),
                );
                let mut pui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(play_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                let play_all = gold_button(
                    &mut pui,
                    crate::i18n::t("playlists.play_all"),
                    Some(Icon::Play),
                    38.0,
                )
                .clicked();
                let shuffle_rect = Rect::from_min_size(
                    Pos2::new(play_rect.right() + 10.0, btn_y),
                    Vec2::new(150.0, 38.0),
                );
                let mut sui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(shuffle_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                let shuffle_all = ghost_button(
                    &mut sui,
                    crate::i18n::t("common.shuffle"),
                    Some(Icon::Shuffle),
                    false,
                    38.0,
                )
                .clicked();
                ui.add_space(12.0);

                if ids.is_empty() {
                    let _ = empty_state(
                        ui,
                        Icon::Playlist,
                        crate::i18n::t("playlists.empty_title"),
                        crate::i18n::t("playlists.empty_hint"),
                        None,
                    );
                } else {
                    self.track_table(ui, &ids);
                }
                ui.add_space(10.0);

                if back {
                    self.selected_playlist = None;
                }
                if play_all && !ids.is_empty() {
                    self.play_track_in_queue(ids[0], ids.clone());
                }
                if shuffle_all && !ids.is_empty() {
                    self.shuffle = true;
                    let start = self.random_index(ids.len());
                    self.play_track_in_queue(ids[start], ids.clone());
                }
            });
    }

    fn view_smart_playlist(&mut self, ui: &mut Ui) {
        let Some(selected) = self.selected_smart.clone() else {
            return;
        };
        let Some(playlist) = self
            .library
            .smart_playlists()
            .into_iter()
            .find(|p| p.kind == selected.kind && p.key == selected.key)
        else {
            self.selected_smart = None;
            return;
        };

        let ids: Vec<u64> = playlist
            .track_ids
            .iter()
            .copied()
            .filter(|id| self.library.track(*id).is_some())
            .filter(|id| {
                self.library
                    .track(*id)
                    .map(|t| track_matches(t, &self.search))
                    .unwrap_or(false)
            })
            .collect();
        let kind_label = match playlist.kind {
            SmartKind::Artist => crate::i18n::t("playlists.kind_artist"),
            SmartKind::Genre => crate::i18n::t("playlists.kind_genre"),
        };
        let accent = match playlist.kind {
            SmartKind::Artist => BLUE,
            SmartKind::Genre => VIOLET,
        };
        let mut back_clicked = false;
        let mut play_all = false;
        let mut shuffle_all = false;

        ScrollArea::vertical()
            .id_salt("shoal_smart_detail_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let (top, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::hover());
                let back_rect = Rect::from_min_size(
                    Pos2::new(top.left(), top.top() + 1.0),
                    Vec2::new(138.0, 30.0),
                );
                let mut bui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(back_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                back_clicked = ghost_button(
                    &mut bui,
                    crate::i18n::t("playlists.back"),
                    Some(Icon::ArrowLeft),
                    false,
                    30.0,
                )
                .clicked();

                let dur: f64 = ids
                    .iter()
                    .filter_map(|id| self.library.track(*id))
                    .map(|t| t.duration)
                    .sum();
                let (hero, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 168.0), Sense::hover());
                let art = Rect::from_min_size(
                    Pos2::new(hero.left(), hero.top() + 4.0),
                    Vec2::splat(148.0),
                );
                {
                    let p = ui.painter();
                    radial_glow(p, art.center(), 130.0, with_alpha(accent, 64), 0.35);
                    paint_cover(
                        p,
                        art,
                        (playlist.seed as u64) * 7 + 3,
                        &playlist.key,
                        crate::i18n::t("playlists.smart_cover_label"),
                        None,
                    );
                    let tx = art.right() + 24.0;
                    tracked(
                        p,
                        Pos2::new(tx, hero.top() + 15.0),
                        &tr!("playlists.smart_overline", kind = kind_label),
                        medium(9.0),
                        accent,
                        1.7,
                    );
                    let tf = bold(27.0);
                    let title = fit_text(p, &playlist.key, &tf, hero.right() - tx - 4.0);
                    p.text(
                        Pos2::new(tx, hero.top() + 34.0),
                        Align2::LEFT_TOP,
                        title,
                        tf,
                        TEXT,
                    );
                    let desc = fit_text(
                        p,
                        &playlist.description,
                        &regular(12.2),
                        hero.right() - tx - 4.0,
                    );
                    p.text(
                        Pos2::new(tx, hero.top() + 74.0),
                        Align2::LEFT_TOP,
                        desc,
                        regular(12.2),
                        TEXT_SOFT,
                    );
                    p.text(
                        Pos2::new(tx, hero.top() + 97.0),
                        Align2::LEFT_TOP,
                        tr!(
                            "playlists.smart_meta_detail",
                            count = ids.len(),
                            duration = if dur > 0.0 {
                                fmt_time(dur)
                            } else {
                                "—".to_owned()
                            }
                        ),
                        regular(11.2),
                        TEXT_DIM,
                    );
                }
                let btn_y = hero.top() + 124.0;
                let play_rect = Rect::from_min_size(
                    Pos2::new(art.right() + 24.0, btn_y),
                    Vec2::new(156.0, 38.0),
                );
                let mut pui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(play_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                play_all = gold_button(
                    &mut pui,
                    crate::i18n::t("playlists.play_all"),
                    Some(Icon::Play),
                    38.0,
                )
                .clicked();
                let shuffle_rect = Rect::from_min_size(
                    Pos2::new(play_rect.right() + 10.0, btn_y),
                    Vec2::new(150.0, 38.0),
                );
                let mut sui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(shuffle_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                shuffle_all = ghost_button(
                    &mut sui,
                    crate::i18n::t("common.shuffle"),
                    Some(Icon::Shuffle),
                    false,
                    38.0,
                )
                .clicked();
                ui.add_space(12.0);

                if ids.is_empty() {
                    let _ = empty_state(
                        ui,
                        Icon::Sparkle,
                        crate::i18n::t("playlists.empty_title"),
                        crate::i18n::t("playlists.smart_empty_hint"),
                        None,
                    );
                } else {
                    self.track_table(ui, &ids);
                }
                ui.add_space(10.0);
            });

        if back_clicked {
            self.selected_smart = None;
        }
        if play_all && !ids.is_empty() {
            self.play_track_in_queue(ids[0], ids.clone());
        }
        if shuffle_all && !ids.is_empty() {
            self.shuffle = true;
            let start = self.random_index(ids.len());
            self.play_track_in_queue(ids[start], ids.clone());
        }
    }
}
