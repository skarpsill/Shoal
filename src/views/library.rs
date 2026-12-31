use super::*;

impl ShoalApp {
    // ── Library overview ──────────────────────────────────────────────
    pub(crate) fn view_library(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        ScrollArea::vertical()
            .id_salt("aura_library_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let stats = self.stats();

                // Stat tiles
                let (srect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 78.0), Sense::hover());
                {
                    let p = ui.painter();
                    let gap = 12.0;
                    let tw = ((srect.width() - gap * 3.0) / 4.0).max(100.0);
                    let tiles: [(&str, String, Icon, Color32); 4] = [
                        (
                            crate::i18n::t("library.stat_tracks"),
                            stats.tracks.to_string(),
                            Icon::MusicNote,
                            GOLD,
                        ),
                        (
                            crate::i18n::t("library.stat_albums"),
                            stats.albums.to_string(),
                            Icon::Album,
                            VIOLET,
                        ),
                        (
                            crate::i18n::t("library.stat_artists"),
                            stats.artists.to_string(),
                            Icon::Artist,
                            BLUE,
                        ),
                        (
                            crate::i18n::t("library.stat_listening"),
                            total_duration_label(stats.total_duration),
                            Icon::Clock,
                            MINT,
                        ),
                    ];
                    for (i, (label, value, icon, accent)) in tiles.iter().enumerate() {
                        let r = Rect::from_min_size(
                            Pos2::new(srect.left() + (tw + gap) * i as f32, srect.top()),
                            Vec2::new(tw, 78.0),
                        );
                        gradient_round_rect(
                            p,
                            r,
                            15.0,
                            Color32::from_rgb(18, 27, 40),
                            Color32::from_rgb(13, 20, 31),
                            Color32::from_rgb(11, 17, 27),
                            Color32::from_rgb(14, 22, 34),
                        );
                        p.rect_stroke(r, 15.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
                        let ic = Rect::from_center_size(
                            Pos2::new(r.left() + 35.0, r.center().y),
                            Vec2::splat(34.0),
                        );
                        p.circle_filled(ic.center(), 17.0, with_alpha(*accent, 24));
                        paint_icon(p, ic.center(), 17.0, *icon, *accent, 1.7);
                        p.text(
                            Pos2::new(r.left() + 62.0, r.top() + 22.0),
                            Align2::LEFT_CENTER,
                            value,
                            bold(21.0),
                            TEXT,
                        );
                        tracked(
                            p,
                            Pos2::new(r.left() + 62.0, r.top() + 43.0),
                            label,
                            medium(8.2),
                            TEXT_DIM,
                            1.3,
                        );
                    }
                }
                ui.add_space(18.0);

                // Albums
                let albums: Vec<Album> = self.library.albums().iter().take(8).cloned().collect();
                let mut open_albums = false;
                if section_header(
                    ui,
                    crate::i18n::t("library.albums"),
                    crate::i18n::t("library.all_albums"),
                ) {
                    open_albums = true;
                }
                let gap = 18.0;
                let cols = if ui.available_width() >= 780.0 {
                    4
                } else if ui.available_width() >= 560.0 {
                    3
                } else {
                    2
                };
                let cw =
                    ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).max(120.0);
                let mut row_ui_count = 0usize;
                let mut col = 0usize;
                let mut row_rect: Option<Rect> = None;
                for album in &albums {
                    if col == 0 {
                        let h = cw + 62.0;
                        let (r, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), h),
                            Sense::hover(),
                        );
                        row_rect = Some(r);
                        row_ui_count += 1;
                    }
                    let base = row_rect.unwrap();
                    let cell = Rect::from_min_size(
                        Pos2::new(base.left() + (cw + gap) * col as f32, base.top()),
                        Vec2::new(cw, cw + 62.0),
                    );
                    if self.album_card(ui, cell, album, &ctx) {
                        self.play_collection(&album.track_ids);
                    }
                    col += 1;
                    if col >= cols {
                        col = 0;
                    }
                }
                if col != 0 {
                    ui.add_space(6.0);
                }
                let _ = row_ui_count;

                ui.add_space(10.0);
                let mut show_all_tracks = false;
                if section_header(
                    ui,
                    crate::i18n::t("library.tracks"),
                    crate::i18n::t("library.all_tracks"),
                ) {
                    show_all_tracks = true;
                }
                let visible = self.filtered_ids_limited(crate::app::TrackFilter::All, Some(6));
                self.track_table(ui, &visible);
                ui.add_space(14.0);
                if open_albums {
                    self.view = crate::app::View::Albums;
                    self.clear_detail_selections();
                }
                if show_all_tracks {
                    self.view = crate::app::View::Tracks;
                    self.clear_detail_selections();
                }
            });
    }

    fn album_card(&mut self, ui: &mut Ui, rect: Rect, album: &Album, ctx: &Context) -> bool {
        let resp = ui.interact(
            rect,
            Id::unique(("aura_album_card", &album.title, &album.artist)),
            Sense::click(),
        );
        let hovered = resp.hovered();
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let t = ui.ctx().animate_bool(resp.id, hovered);
        let art_rect = Rect::from_min_size(rect.min, Vec2::splat(rect.width()));
        let cover_track = self.library.track(album.cover_track_id).cloned();
        let tex = match &cover_track {
            Some(track) => self.cover_texture_thumb(ctx, track, 256),
            None => None,
        };
        if let Some(track) = &cover_track {
            let p = ui.painter();
            if t > 0.01 {
                radial_glow(
                    p,
                    art_rect.center(),
                    art_rect.width() * 0.74,
                    with_alpha(GOLD, 70),
                    0.4 * t,
                );
            }
            let lifted = art_rect.translate(Vec2::new(0.0, -3.0 * t));
            p.rect_filled(
                lifted.translate(Vec2::new(0.0, 10.0)).shrink(4.0),
                24.0,
                Color32::from_black_alpha((70.0 + 45.0 * t) as u8),
            );
            paint_cover(
                p,
                lifted,
                album.color_seed as u64,
                &album.title,
                &album.artist,
                tex,
            );
            if album.hires {
                let f = medium(8.2);
                let label = "HI-RES";
                let w = tracked_width(p, label, &f, 1.2) + 36.0;
                let br = Rect::from_min_size(
                    Pos2::new(lifted.left() + 11.0, lifted.top() + 11.0),
                    Vec2::new(w, 22.0),
                );
                pill(
                    p,
                    br,
                    Color32::from_rgba_unmultiplied(10, 14, 22, 170),
                    with_alpha(GOLD, 120),
                    label,
                    f,
                    GOLD_BRIGHT,
                    Some(GOLD_BRIGHT),
                    1.2,
                );
            }
            // hover play circle
            if t > 0.01 {
                let c = Pos2::new(lifted.right() - 27.0, lifted.bottom() - 27.0);
                p.circle_filled(
                    c,
                    19.0 * t + 2.0,
                    Color32::from_rgba_unmultiplied(12, 17, 25, (210.0 * t) as u8),
                );
                p.circle_filled(c, 18.0, with_alpha(GOLD_BRIGHT, (230.0 * t) as u8));
                paint_icon(
                    p,
                    c,
                    14.0,
                    Icon::Play,
                    Color32::from_rgba_unmultiplied(18, 20, 24, (255.0 * t) as u8),
                    1.6,
                );
            }
            // text
            let ty = art_rect.bottom() + 12.0;
            let tf = medium(13.5);
            let title = fit_text(
                p,
                crate::model::display_tag(&album.title),
                &tf,
                rect.width() - 4.0,
            );
            p.text(
                Pos2::new(rect.left() + 1.0, ty),
                Align2::LEFT_TOP,
                title,
                tf,
                if hovered { GOLD_BRIGHT } else { TEXT },
            );
            let sf = regular(11.2);
            let mut sub = crate::model::display_tag(&album.artist).to_owned();
            if album.year > 0 {
                sub.push_str(&format!(" · {}", album.year));
            }
            let sub = fit_text(p, &sub, &sf, rect.width() - 4.0);
            p.text(
                Pos2::new(rect.left() + 1.0, ty + 21.0),
                Align2::LEFT_TOP,
                sub,
                sf,
                TEXT_DIM,
            );
            let _ = &track.title;
        }
        resp.clicked()
    }

    // ── Albums ────────────────────────────────────────────────────────
    pub(crate) fn view_albums(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        ScrollArea::vertical()
            .id_salt("aura_albums_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let query = self.search.trim().to_lowercase();
                let indices: Vec<usize> = {
                    let albums = self.library.albums();
                    if query.is_empty() {
                        (0..albums.len()).collect()
                    } else {
                        albums
                            .iter()
                            .enumerate()
                            .filter(|(_, a)| {
                                a.title.to_lowercase().contains(&query)
                                    || a.artist.to_lowercase().contains(&query)
                            })
                            .map(|(idx, _)| idx)
                            .collect()
                    }
                };
                if indices.is_empty() {
                    let _ = empty_state(
                        ui,
                        Icon::Album,
                        crate::i18n::t("albums.empty_title"),
                        crate::i18n::t("albums.empty_hint"),
                        None,
                    );
                    return;
                }
                let (top, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::hover());
                ui.painter().text(
                    Pos2::new(top.left(), top.top() + 2.0),
                    Align2::LEFT_TOP,
                    tr!(
                        "albums.count",
                        albums = indices.len(),
                        artists = self.library.artists().len()
                    ),
                    regular(11.5),
                    TEXT_DIM,
                );
                ui.add_space(10.0);
                let gap = 18.0;
                let cols = if ui.available_width() >= 780.0 {
                    4
                } else if ui.available_width() >= 560.0 {
                    3
                } else {
                    2
                };
                let cw =
                    ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).max(120.0);
                let row_h = cw + 66.0;
                let rows = indices.len().div_ceil(cols);
                let list_top = ui.cursor().top();
                let clip = ui.clip_rect();
                let first_row = if clip.top() <= list_top {
                    0
                } else {
                    (((clip.top() - list_top) / row_h).floor() as isize).max(0) as usize
                }
                .min(rows);
                let last_row = if clip.bottom() <= list_top {
                    first_row
                } else {
                    ((((clip.bottom() - list_top) / row_h).ceil() as isize) + 1)
                        .clamp(0, rows as isize) as usize
                }
                .max(first_row);
                if first_row > 0 {
                    ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), first_row as f32 * row_h),
                        Sense::hover(),
                    );
                }
                for row in first_row..last_row {
                    let (base, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), row_h),
                        Sense::hover(),
                    );
                    let start = row * cols;
                    let end = (start + cols).min(indices.len());
                    let visible: Vec<Album> = indices[start..end]
                        .iter()
                        .map(|idx| self.library.albums()[*idx].clone())
                        .collect();
                    for (col, album) in visible.iter().enumerate() {
                        let cell = Rect::from_min_size(
                            Pos2::new(base.left() + (cw + gap) * col as f32, base.top()),
                            Vec2::new(cw, cw + 66.0),
                        );
                        if self.album_card(ui, cell, album, &ctx) {
                            self.play_collection(&album.track_ids);
                        }
                    }
                }
                if last_row < rows {
                    let current = ui.cursor().top();
                    let target_end = list_top + rows as f32 * row_h;
                    if target_end > current {
                        ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), target_end - current),
                            Sense::hover(),
                        );
                    }
                }
                ui.add_space(8.0);
            });
    }

    // ── Artists ───────────────────────────────────────────────────────
    pub(crate) fn view_artists(&mut self, ui: &mut Ui) {
        ScrollArea::vertical()
            .id_salt("aura_artists_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let mut artists: Vec<Artist> = self.library.artists().to_vec();
                if !self.search.trim().is_empty() {
                    let q = self.search.trim().to_lowercase();
                    artists.retain(|a| a.name.to_lowercase().contains(&q));
                }
                if artists.is_empty() {
                    let _ = empty_state(
                        ui,
                        Icon::Artist,
                        crate::i18n::t("artists.empty_title"),
                        crate::i18n::t("artists.empty_hint"),
                        None,
                    );
                    return;
                }
                let gap = 14.0;
                let cols = if ui.available_width() >= 760.0 { 2 } else { 1 };
                let cw =
                    ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).max(240.0);
                let mut col = 0usize;
                let mut row_rect: Option<Rect> = None;
                let mut play_artist: Option<String> = None;
                for artist in &artists {
                    if col == 0 {
                        let (r, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 84.0),
                            Sense::hover(),
                        );
                        row_rect = Some(r);
                    }
                    let base = row_rect.unwrap();
                    let cell = Rect::from_min_size(
                        Pos2::new(base.left() + (cw + gap) * col as f32, base.top()),
                        Vec2::new(cw, 84.0),
                    );
                    let resp = ui.interact(
                        cell,
                        Id::unique(("aura_artist_card", &artist.name)),
                        Sense::click(),
                    );
                    let hovered = resp.hovered();
                    if hovered {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let p = ui.painter();
                    p.rect(
                        cell,
                        15.0,
                        if hovered { CARD_HOVER } else { CARD },
                        Stroke::new(
                            1.0,
                            if hovered {
                                with_alpha(GOLD, 85)
                            } else {
                                BORDER
                            },
                        ),
                        StrokeKind::Inside,
                    );
                    let ac = Pos2::new(cell.left() + 42.0, cell.center().y);
                    paint_avatar(p, ac, 27.0, artist.color_seed as u64, &artist.name);
                    let tx = cell.left() + 82.0;
                    let tf = medium(15.0);
                    let name = fit_text(
                        p,
                        crate::model::display_tag(&artist.name),
                        &tf,
                        cell.width() - 190.0,
                    );
                    p.text(
                        Pos2::new(tx, cell.center().y - 16.0),
                        Align2::LEFT_CENTER,
                        name,
                        tf,
                        TEXT,
                    );
                    let sf = regular(11.2);
                    let sub = tr!(
                        "artists.meta",
                        tracks = artist.track_count,
                        albums = artist.album_count
                    );
                    p.text(
                        Pos2::new(tx, cell.center().y + 7.0),
                        Align2::LEFT_CENTER,
                        sub,
                        sf,
                        TEXT_DIM,
                    );
                    if artist.hires {
                        let f = medium(8.2);
                        let label = "HI-RES";
                        let w = tracked_width(p, label, &f, 1.0) + 28.0;
                        let br = Rect::from_min_size(
                            Pos2::new(tx, cell.center().y + 21.0),
                            Vec2::new(w, 19.0),
                        );
                        pill(
                            p,
                            br,
                            with_alpha(GOLD, 20),
                            with_alpha(GOLD, 90),
                            label,
                            f,
                            GOLD_BRIGHT,
                            None,
                            1.0,
                        );
                    }
                    // Listen cue
                    paint_icon(
                        p,
                        Pos2::new(cell.right() - 44.0, cell.center().y),
                        15.0,
                        Icon::Play,
                        if hovered { GOLD_BRIGHT } else { TEXT_DIM },
                        1.6,
                    );
                    paint_icon(
                        p,
                        Pos2::new(cell.right() - 22.0, cell.center().y),
                        13.0,
                        Icon::ChevronRight,
                        if hovered { GOLD_BRIGHT } else { TEXT_FAINT },
                        1.7,
                    );
                    if resp.clicked() {
                        play_artist = Some(artist.name.clone());
                    }
                    col += 1;
                    if col >= cols {
                        col = 0;
                    }
                }
                if let Some(name) = play_artist {
                    let tokens = crate::model::search_tokens(&self.search);
                    let ids: Vec<u64> = self
                        .library
                        .tracks
                        .iter()
                        .filter(|t| {
                            t.artist == name && self.library.matches_search_tokens(t.id, &tokens)
                        })
                        .map(|t| t.id)
                        .collect();
                    self.play_collection(&ids);
                }
                ui.add_space(8.0);
            });
    }

    // ── Tracks ────────────────────────────────────────────────────────
    pub(crate) fn view_tracks(&mut self, ui: &mut Ui) {
        ScrollArea::vertical()
            .id_salt("aura_tracks_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let filter_labels = [
                    (
                        crate::app::TrackFilter::All,
                        crate::i18n::t("tracks.filter_all"),
                    ),
                    (
                        crate::app::TrackFilter::Hires,
                        crate::i18n::t("tracks.filter_hires"),
                    ),
                    (
                        crate::app::TrackFilter::Lossless,
                        crate::i18n::t("tracks.filter_lossless"),
                    ),
                    (
                        crate::app::TrackFilter::Favorites,
                        crate::i18n::t("tracks.filter_favorites"),
                    ),
                ];
                let mut new_filter = None;
                let mut ids = self.filtered_ids(self.track_filter);
                ui.horizontal(|ui| {
                    for (f, label) in filter_labels {
                        if ghost_button(ui, label, None, self.track_filter == f, 30.0).clicked() {
                            new_filter = Some(f);
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(tr!("tracks.found", count = ids.len()))
                                .font(regular(11.0))
                                .color(TEXT_DIM),
                        );
                    });
                });
                if let Some(f) = new_filter {
                    self.track_filter = f;
                    ids = self.filtered_ids(self.track_filter);
                }
                ui.add_space(10.0);
                if ids.is_empty() {
                    let sub = if self.track_filter == crate::app::TrackFilter::Favorites {
                        crate::i18n::t("tracks.favorites_hint")
                    } else if !self.search.trim().is_empty() {
                        crate::i18n::t("tracks.empty_search")
                    } else {
                        crate::i18n::t("tracks.empty_library")
                    };
                    let _ = empty_state(
                        ui,
                        if self.track_filter == crate::app::TrackFilter::Favorites {
                            Icon::Heart
                        } else {
                            Icon::Tracks
                        },
                        crate::i18n::t("tracks.empty_title"),
                        sub,
                        None,
                    );
                } else {
                    self.track_table(ui, &ids);
                }
                ui.add_space(10.0);
            });
    }

    pub(crate) fn view_favorites(&mut self, ui: &mut Ui) {
        ScrollArea::vertical()
            .id_salt("aura_favorites_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let ids = self.filtered_ids(crate::app::TrackFilter::Favorites);
                let (top, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::hover());
                ui.painter().text(
                    Pos2::new(top.left(), top.center().y),
                    Align2::LEFT_CENTER,
                    tr!("favorites.count", count = ids.len()),
                    regular(11.5),
                    TEXT_SOFT,
                );
                ui.add_space(8.0);
                if ids.is_empty() {
                    let _ = empty_state(
                        ui,
                        Icon::Heart,
                        crate::i18n::t("favorites.empty_title"),
                        crate::i18n::t("favorites.empty_hint"),
                        None,
                    );
                } else {
                    self.track_table(ui, &ids);
                }
                ui.add_space(10.0);
            });
    }

    /// Draw a list of tracks as a table. `ids` is also used as the play queue.
    pub(crate) fn track_table(&mut self, ui: &mut Ui, ids: &[u64]) {
        self.track_table_with_queue(ui, ids, None);
    }

    /// Track table with an optional playback queue override (used by folder
    /// playback so clicking any track keeps automatic switching to next folders).
    pub(crate) fn track_table_with_queue(
        &mut self,
        ui: &mut Ui,
        ids: &[u64],
        queue_override: Option<Vec<u64>>,
    ) {
        if ids.is_empty() {
            return;
        }
        let ctx = ui.ctx().clone();
        ui.spacing_mut().item_spacing.y = 0.0;
        let w = ui.available_width();
        let pad = 12.0;
        let album_w = if w >= 900.0 {
            190.0
        } else if w >= 720.0 {
            138.0
        } else {
            0.0
        };
        let fmt_w = 54.0;
        let qual_w = 72.0;
        let dur_w = 44.0;
        let heart_w = 32.0;
        let trash_w = 28.0;
        let col_gap = 10.0;
        let right_w = fmt_w + qual_w + dur_w + heart_w + trash_w + col_gap * 4.0;
        let title_x = pad + 34.0;
        let title_w = (w
            - title_x
            - album_w
            - right_w
            - if album_w > 0.0 { col_gap + 12.0 } else { 0.0 }
            - 12.0)
            .max(120.0);
        let album_x = title_x + title_w + 12.0;
        let fmt_x = if album_w > 0.0 {
            album_x + album_w + col_gap
        } else {
            title_x + title_w + 12.0
        };
        let qual_x = fmt_x + fmt_w + col_gap;
        let dur_x = qual_x + qual_w + col_gap;
        let heart_cx = dur_x + dur_w + col_gap + heart_w * 0.5;
        let trash_cx = dur_x + dur_w + col_gap + heart_w + col_gap + trash_w * 0.5;

        // header
        let (hrect, _) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::hover());
        {
            let p = ui.painter();
            let hf = medium(8.6);
            tracked(
                p,
                Pos2::new(hrect.left() + pad + 4.0, hrect.center().y - 5.0),
                crate::i18n::t("track_table.number"),
                hf.clone(),
                TEXT_FAINT,
                1.1,
            );
            tracked(
                p,
                Pos2::new(hrect.left() + title_x, hrect.center().y - 5.0),
                crate::i18n::t("track_table.title"),
                hf.clone(),
                TEXT_FAINT,
                1.1,
            );
            if album_w > 0.0 {
                tracked(
                    p,
                    Pos2::new(hrect.left() + album_x, hrect.center().y - 5.0),
                    crate::i18n::t("track_table.album"),
                    hf.clone(),
                    TEXT_FAINT,
                    1.1,
                );
            }
            tracked(
                p,
                Pos2::new(hrect.left() + fmt_x, hrect.center().y - 5.0),
                crate::i18n::t("track_table.format"),
                hf.clone(),
                TEXT_FAINT,
                1.1,
            );
            tracked(
                p,
                Pos2::new(hrect.left() + qual_x, hrect.center().y - 5.0),
                crate::i18n::t("track_table.quality"),
                hf.clone(),
                TEXT_FAINT,
                1.1,
            );
            tracked(
                p,
                Pos2::new(hrect.left() + dur_x, hrect.center().y - 5.0),
                crate::i18n::t("track_table.time"),
                hf.clone(),
                TEXT_FAINT,
                1.1,
            );
            hairline(
                p,
                hrect.bottom(),
                hrect.left() + 4.0,
                hrect.right() - 4.0,
                BORDER_SOFT,
            );
        }
        ui.add_space(2.0);

        let mut play_id: Option<u64> = None;
        let mut fav_toggle: Option<u64> = None;
        let mut remove_id: Option<u64> = None;
        let time = ctx.input(|i| i.time) as f32;

        let row_count = ids.len();
        let row_step = 49.0;
        let list_top = ui.cursor().top();
        let clip = ui.clip_rect();
        let first_row = if clip.top() <= list_top {
            0
        } else {
            (((clip.top() - list_top) / row_step).floor() as isize).max(0) as usize
        }
        .min(row_count);
        let last_row = if clip.bottom() <= list_top {
            0
        } else {
            ((((clip.bottom() - list_top) / row_step).ceil() as isize) + 1)
                .clamp(0, row_count as isize) as usize
        }
        .max(first_row);
        if row_count > 0 && first_row >= row_count {
            ui.allocate_exact_size(
                Vec2::new(w, (row_count as f32 * row_step - 2.0).max(0.0)),
                Sense::hover(),
            );
        } else if row_count > 0 {
            if first_row > 0 {
                ui.allocate_exact_size(Vec2::new(w, first_row as f32 * row_step), Sense::hover());
            }
            let library = &self.library;
            let current_id = self.current_id;
            let is_playing = self.is_playing;
            for i in first_row..last_row {
                let Some(track) = library.track(ids[i]) else {
                    continue;
                };
                let (row, resp) = ui.allocate_exact_size(Vec2::new(w, 47.0), Sense::click());
                let active = Some(track.id) == current_id;
                let hovered = resp.hovered();
                let hc = Pos2::new(row.left() + heart_cx, row.center().y);
                let hrect = Rect::from_center_size(hc, Vec2::splat(28.0));
                let hresp = ui.interact(
                    hrect,
                    Id::unique(("aura_tbl_fav", track.id)),
                    Sense::click(),
                );
                let tc = Pos2::new(row.left() + trash_cx, row.center().y);
                let trect = Rect::from_center_size(tc, Vec2::splat(28.0));
                let tresp = ui.interact(
                    trect,
                    Id::unique(("shoal_tbl_remove", track.id)),
                    Sense::click(),
                );
                if resp.hovered() || hresp.hovered() || tresp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                let hov = hovered || hresp.hovered() || tresp.hovered();
                {
                    let p = ui.painter();
                    if active {
                        gradient_h_round_rect(
                            p,
                            row.shrink2(Vec2::new(0.0, 2.0)),
                            10.0,
                            with_alpha(GOLD, 22),
                            Color32::from_rgb(15, 23, 35),
                        );
                        p.rect_stroke(
                            row.shrink2(Vec2::new(0.0, 2.0)),
                            10.0,
                            Stroke::new(1.0, with_alpha(GOLD, 62)),
                            StrokeKind::Inside,
                        );
                        p.rect_filled(
                            Rect::from_min_size(
                                Pos2::new(row.left() + 1.0, row.center().y - 11.0),
                                Vec2::new(3.0, 22.0),
                            ),
                            1.5,
                            GOLD,
                        );
                    } else if hov {
                        p.rect_filled(
                            row.shrink2(Vec2::new(0.0, 2.0)),
                            10.0,
                            Color32::from_rgba_unmultiplied(255, 255, 255, 8),
                        );
                    }
                    // number / play / eq
                    let num_pos = Pos2::new(row.left() + pad + 9.0, row.center().y);
                    if active {
                        for b in 0..3 {
                            let phase = time * (5.0 + b as f32 * 1.1) + b as f32 * 1.7;
                            let h = if is_playing {
                                4.0 + 8.0 * (0.5 + 0.5 * phase.sin())
                            } else {
                                7.0 - b as f32 * 1.5
                            };
                            p.rect_filled(
                                Rect::from_center_size(
                                    num_pos + Vec2::new((b as f32 - 1.0) * 4.2, 0.0),
                                    Vec2::new(2.4, h),
                                ),
                                1.2,
                                GOLD_BRIGHT,
                            );
                        }
                    } else if hov {
                        paint_icon(p, num_pos, 13.0, Icon::Play, GOLD_BRIGHT, 1.4);
                    } else {
                        p.text(
                            num_pos,
                            Align2::CENTER_CENTER,
                            format!(
                                "{}",
                                if track.track_no > 0 {
                                    track.track_no
                                } else {
                                    i as u16 + 1
                                }
                            ),
                            regular(11.0),
                            TEXT_DIM,
                        );
                    }
                    // title + artist
                    let tf = medium(12.8);
                    let title = fit_text(
                        p,
                        crate::model::display_tag(&track.title),
                        &tf,
                        title_w - 2.0,
                    );
                    p.text(
                        Pos2::new(row.left() + title_x, row.center().y - 15.0),
                        Align2::LEFT_CENTER,
                        title,
                        tf,
                        if active { GOLD_BRIGHT } else { TEXT },
                    );
                    let af = regular(10.6);
                    let artist = fit_text(
                        p,
                        crate::model::display_tag(&track.artist),
                        &af,
                        title_w - 2.0,
                    );
                    p.text(
                        Pos2::new(row.left() + title_x, row.center().y + 8.0),
                        Align2::LEFT_CENTER,
                        artist,
                        af,
                        if active {
                            with_alpha(GOLD_BRIGHT, 170)
                        } else {
                            TEXT_DIM
                        },
                    );
                    if album_w > 0.0 {
                        let albf = regular(11.2);
                        let alb = fit_text(
                            p,
                            crate::model::display_tag(&track.album),
                            &albf,
                            album_w - 4.0,
                        );
                        p.text(
                            Pos2::new(row.left() + album_x, row.center().y),
                            Align2::LEFT_CENTER,
                            alb,
                            albf,
                            TEXT_SOFT,
                        );
                    }
                    // format pill
                    let ff = medium(9.2);
                    let fmt = track.format.to_uppercase();
                    let fw = text_width(p, &fmt, &ff) + 14.0;
                    let frect = Rect::from_center_size(
                        Pos2::new(row.left() + fmt_x + fmt_w * 0.5, row.center().y),
                        Vec2::new(fw.min(fmt_w), 20.0),
                    );
                    p.rect(
                        frect,
                        10.0,
                        Color32::from_rgb(18, 27, 40),
                        Stroke::new(1.0, BORDER),
                        StrokeKind::Inside,
                    );
                    p.text(frect.center(), Align2::CENTER_CENTER, fmt, ff, TEXT_SOFT);
                    // quality
                    let qf = medium(10.6);
                    let qual = fit_text(p, &track.format_short(), &qf, qual_w - 2.0);
                    p.text(
                        Pos2::new(row.left() + qual_x, row.center().y),
                        Align2::LEFT_CENTER,
                        qual,
                        qf,
                        if track.is_hires() {
                            GOLD_BRIGHT
                        } else {
                            TEXT_SOFT
                        },
                    );
                    // duration
                    p.text(
                        Pos2::new(row.left() + dur_x + dur_w * 0.5, row.center().y),
                        Align2::CENTER_CENTER,
                        fmt_time(track.duration),
                        regular(11.0),
                        TEXT_DIM,
                    );
                    // heart
                    if hresp.hovered() {
                        p.circle_filled(
                            hc,
                            14.0,
                            Color32::from_rgba_unmultiplied(255, 255, 255, 16),
                        );
                    }
                    paint_icon(
                        p,
                        hc,
                        15.0,
                        if track.favorite {
                            Icon::HeartFilled
                        } else {
                            Icon::Heart
                        },
                        if track.favorite {
                            GOLD_BRIGHT
                        } else if hresp.hovered() {
                            TEXT
                        } else {
                            TEXT_DIM
                        },
                        1.6,
                    );
                    // remove from library
                    if tresp.hovered() {
                        p.circle_filled(tc, 14.0, with_alpha(DANGER, 26));
                    }
                    paint_icon(
                        p,
                        tc,
                        14.0,
                        Icon::Trash,
                        if tresp.hovered() { DANGER } else { TEXT_FAINT },
                        1.5,
                    );
                }
                let pointer = ui.ctx().input(|i| i.pointer.interact_pos());
                let pointer_in_trash = pointer.map(|p| trect.contains(p)).unwrap_or(false);
                let pointer_in_heart = pointer.map(|p| hrect.contains(p)).unwrap_or(false);
                if tresp.clicked() || (resp.clicked() && pointer_in_trash) {
                    remove_id = Some(track.id);
                } else if hresp.clicked() || (resp.clicked() && pointer_in_heart) {
                    fav_toggle = Some(track.id);
                } else if resp.clicked() {
                    play_id = Some(track.id);
                }
                if i + 1 < row_count {
                    ui.add_space(2.0);
                }
            }
            if last_row < row_count {
                let target_end =
                    list_top + row_count as f32 * 47.0 + row_count.saturating_sub(1) as f32 * 2.0;
                let current = ui.cursor().top();
                if target_end > current {
                    ui.allocate_exact_size(Vec2::new(w, target_end - current), Sense::hover());
                }
            }
        }

        if let Some(id) = remove_id {
            self.remove_track(id);
        }
        if let Some(id) = fav_toggle {
            self.toggle_favorite(id);
        }
        if let Some(id) = play_id {
            if Some(id) == self.current_id {
                self.toggle_play();
            } else {
                let q = queue_override.unwrap_or_else(|| ids.to_vec());
                self.play_track_in_queue(id, q);
            }
        }
    }
}
