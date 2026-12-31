use super::*;

impl ShoalApp {
    // ── Now Playing ───────────────────────────────────────────────────
    pub(crate) fn view_now_playing(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let avail_w = ui.available_width();
        let Some(track) = self.current_track().cloned() else {
            if let Some(resp) = empty_state(
                ui,
                Icon::MusicNote,
                crate::i18n::t("now_playing.empty_title"),
                crate::i18n::t("now_playing.empty_hint"),
                Some((crate::i18n::t("topbar.add_music"), Icon::Plus)),
            ) {
                if resp.clicked() {
                    self.add_modal_open = true;
                }
            }
            return;
        };

        let avail_h = ui.available_height();
        let compact = avail_h < 585.0;
        let sig_h = if compact { 132.0 } else { 140.0 };
        let gap_after_row = if compact { 8.0 } else { 10.0 };
        let gap_hero_sig = if compact { 12.0 } else { 18.0 };
        let gap_sig_hint = if compact { 6.0 } else { 12.0 };
        let hint_h = if compact { 16.0 } else { 20.0 };
        let row_h = if compact { 18.0 } else { 20.0 };

        // Top overline
        let (row_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, row_h), Sense::hover());
        {
            let painter = ui.painter();
            tracked(
                painter,
                Pos2::new(row_rect.left(), row_rect.center().y - 6.0),
                crate::i18n::t("now_playing.overline"),
                medium(9.5),
                GOLD,
                1.9,
            );
            let status = if self.is_playing {
                crate::i18n::t("now_playing.playing")
            } else {
                crate::i18n::t("now_playing.paused")
            };
            let font = medium(9.2);
            let w = tracked_width(painter, status, &font, 1.4);
            let right_x = row_rect.right();
            tracked(
                painter,
                Pos2::new(right_x - w, row_rect.center().y - 6.0),
                status,
                font,
                if self.is_playing { MINT } else { TEXT_SOFT },
                1.4,
            );
            let dot_col = if self.is_playing { MINT } else { TEXT_DIM };
            let dx = right_x - w - 12.0;
            painter.circle_filled(Pos2::new(dx, row_rect.center().y), 2.8, dot_col);
            if self.is_playing {
                let pulse = 0.5 + 0.5 * (ctx.input(|i| i.time) * 2.4).sin() as f32;
                painter.circle_filled(
                    Pos2::new(dx, row_rect.center().y),
                    6.0,
                    with_alpha(MINT, (18.0 + 34.0 * pulse) as u8),
                );
            }
            painter.text(
                Pos2::new(dx - 14.0, row_rect.center().y),
                Align2::RIGHT_CENTER,
                if track.is_demo {
                    crate::i18n::t("now_playing.demo_track")
                } else {
                    crate::i18n::t("now_playing.local_file")
                },
                regular(10.5),
                TEXT_DIM,
            );
        }
        ui.add_space(gap_after_row);

        let fixed = row_h + gap_after_row + gap_hero_sig + sig_h + gap_sig_hint + hint_h;
        // Leave a little air above the transport bar so the hint line is never clipped.
        let hero_h = (avail_h - fixed - 16.0).clamp(284.0, 352.0);
        let art_size = (avail_w * 0.42)
            .clamp(210.0, 330.0)
            .min(hero_h - if compact { 14.0 } else { 10.0 });
        let info_w = (avail_w - art_size - 34.0).max(240.0);
        let (hero_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, hero_h), Sense::hover());
        let art_rect = Rect::from_min_size(
            Pos2::new(
                hero_rect.left(),
                hero_rect.top() + (hero_h - art_size) * 0.5,
            ),
            Vec2::splat(art_size),
        );
        let tex = self.cover_texture(&ctx, &track);
        {
            let painter = ui.painter();
            radial_glow(
                painter,
                art_rect.center() + Vec2::new(0.0, 12.0),
                art_size * 0.74,
                with_alpha(GOLD, 80),
                0.42,
            );
            painter.rect_filled(
                art_rect.translate(Vec2::new(0.0, 12.0)).shrink(5.0),
                30.0,
                Color32::from_black_alpha(112),
            );
            paint_cover(
                painter,
                art_rect,
                track.color_seed as u64,
                &track.album,
                &track.artist,
                tex,
            );
        }

        let info_rect = Rect::from_min_max(
            Pos2::new(art_rect.right() + 34.0, hero_rect.top() + 4.0),
            Pos2::new(hero_rect.right(), hero_rect.bottom() - 2.0),
        );
        let mut info = ui.new_child(
            UiBuilder::new()
                .max_rect(info_rect)
                .layout(Layout::top_down(Align::LEFT)),
        );
        info.spacing_mut().item_spacing = Vec2::new(0.0, 0.0);
        info.set_width(info_w);

        // Badge row + favourite button
        let mut fav_clicked = false;
        let (pill_row, _) = info.allocate_exact_size(Vec2::new(info_w, 28.0), Sense::hover());
        {
            let painter = info.painter();
            let mut x = pill_row.left();
            if track.is_hires() {
                let label = crate::i18n::t("now_playing.badge_hires");
                let font = medium(9.4);
                let w = tracked_width(painter, label, &font, 1.3) + 36.0;
                let r = Rect::from_min_size(Pos2::new(x, pill_row.top()), Vec2::new(w, 26.0));
                pill(
                    painter,
                    r,
                    with_alpha(GOLD, 26),
                    with_alpha(GOLD, 140),
                    label,
                    font,
                    GOLD_BRIGHT,
                    Some(GOLD_BRIGHT),
                    1.3,
                );
                x = r.right() + 8.0;
            } else {
                let label = crate::i18n::t("now_playing.badge_cd");
                let font = medium(9.4);
                let w = tracked_width(painter, label, &font, 1.3) + 24.0;
                let r = Rect::from_min_size(Pos2::new(x, pill_row.top()), Vec2::new(w, 26.0));
                pill(
                    painter,
                    r,
                    Color32::from_rgb(17, 25, 37),
                    BORDER,
                    label,
                    font,
                    TEXT_SOFT,
                    None,
                    1.3,
                );
                x = r.right() + 8.0;
            }
            // format pill
            let fmt = track.format.to_uppercase();
            let font = medium(9.4);
            let w = text_width(painter, &fmt, &font) + 22.0;
            let r = Rect::from_min_size(Pos2::new(x, pill_row.top()), Vec2::new(w, 26.0));
            painter.rect(
                r,
                13.0,
                Color32::from_rgb(19, 28, 41),
                Stroke::new(1.0, BORDER),
                StrokeKind::Inside,
            );
            painter.text(r.center(), Align2::CENTER_CENTER, fmt, font, TEXT_SOFT);
        }
        let heart_rect = Rect::from_center_size(
            Pos2::new(pill_row.right() - 16.0, pill_row.center().y),
            Vec2::splat(30.0),
        );
        let mut heart_ui = info.new_child(
            UiBuilder::new()
                .max_rect(heart_rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        if icon_button(
            &mut heart_ui,
            if track.favorite {
                Icon::HeartFilled
            } else {
                Icon::Heart
            },
            30.0,
            if track.favorite {
                GOLD_BRIGHT
            } else {
                TEXT_DIM
            },
            GOLD_BRIGHT,
            crate::i18n::t("now_playing.favorite_tooltip"),
        )
        .clicked()
        {
            fav_clicked = true;
        }

        info.add_space(if compact { 8.0 } else { 10.0 });
        let title_size = if compact {
            if info_w > 390.0 {
                31.0
            } else {
                26.0
            }
        } else if info_w > 390.0 {
            34.0
        } else {
            28.0
        };
        let title_font = bold(title_size);
        let title_lines = wrap_lines(
            info.painter(),
            crate::model::display_tag(&track.title),
            &title_font,
            info_w - 2.0,
            2,
        );
        let title_line_h = (title_size * 1.18).round();
        let title_h = (title_lines.len() as f32 * title_line_h).max(38.0);
        let (title_rect, _) = info.allocate_exact_size(Vec2::new(info_w, title_h), Sense::hover());
        for (line_idx, line) in title_lines.iter().enumerate() {
            info.painter().text(
                Pos2::new(
                    title_rect.left(),
                    title_rect.top() + title_line_h * (line_idx as f32 + 0.5),
                ),
                Align2::LEFT_CENTER,
                line,
                title_font.clone(),
                TEXT,
            );
        }
        info.add_space(4.0);

        let (artist_rect, _) = info.allocate_exact_size(Vec2::new(info_w, 26.0), Sense::hover());
        {
            let p = info.painter();
            let font = medium(17.5);
            let text = fit_text(
                p,
                crate::model::display_tag(&track.artist),
                &font,
                info_w - 2.0,
            );
            p.text(
                Pos2::new(artist_rect.left(), artist_rect.center().y),
                Align2::LEFT_CENTER,
                text,
                font,
                Color32::from_rgb(205, 214, 228),
            );
        }
        info.add_space(2.0);
        let (meta_rect, _) = info.allocate_exact_size(Vec2::new(info_w, 18.0), Sense::hover());
        {
            let p = info.painter();
            let mut meta = tr!(
                "now_playing.album_label",
                album = crate::model::display_tag(&track.album)
            );
            if track.year > 0 {
                meta.push_str(&format!(" · {}", track.year));
            }
            if track.track_no > 0 {
                meta.push_str(&format!(
                    " · {}",
                    tr!("now_playing.track_number", number = track.track_no)
                ));
            }
            let meta = fit_text(p, &meta, &regular(11.8), info_w - 2.0);
            p.text(
                Pos2::new(meta_rect.left(), meta_rect.center().y),
                Align2::LEFT_CENTER,
                meta,
                regular(11.8),
                TEXT_DIM,
            );
        }
        info.add_space(if compact { 8.0 } else { 12.0 });

        // Waveform
        let (wave_rect, _) = info.allocate_exact_size(
            Vec2::new(info_w, if compact { 42.0 } else { 50.0 }),
            Sense::hover(),
        );
        {
            let dur = track.duration.max(0.001);
            let progress = (self.position / dur).clamp(0.0, 1.0) as f32;
            let time = ctx.input(|i| i.time) as f32;
            paint_waveform(
                info.painter(),
                wave_rect,
                track.color_seed as u64,
                progress,
                self.is_playing,
                time,
                GOLD_BRIGHT,
            );
        }
        info.add_space(if compact { 8.0 } else { 12.0 });

        // Technical tiles
        let tiles_h = if compact { 56.0 } else { 62.0 };
        let (tiles_rect, _) = info.allocate_exact_size(Vec2::new(info_w, tiles_h), Sense::hover());
        {
            let p = info.painter();
            let gap = 8.0;
            let tile_w = ((info_w - gap * 3.0) / 4.0).max(44.0);
            let tiles = [
                (
                    crate::i18n::t("now_playing.tech_format"),
                    track.format.to_uppercase(),
                    GOLD,
                ),
                (
                    crate::i18n::t("now_playing.tech_bit_depth"),
                    track.bit_depth_label(),
                    VIOLET,
                ),
                (
                    crate::i18n::t("now_playing.tech_rate"),
                    track.rate_khz_label(),
                    MINT,
                ),
                (
                    crate::i18n::t("now_playing.tech_channels"),
                    track.channels_label(),
                    BLUE,
                ),
            ];
            for (i, (label, value, accent)) in tiles.iter().enumerate() {
                let r = Rect::from_min_size(
                    Pos2::new(
                        tiles_rect.left() + (tile_w + gap) * i as f32,
                        tiles_rect.top(),
                    ),
                    Vec2::new(tile_w, tiles_h),
                );
                gradient_round_rect(
                    p,
                    r,
                    12.0,
                    Color32::from_rgb(19, 28, 41),
                    Color32::from_rgb(14, 21, 32),
                    Color32::from_rgb(12, 18, 28),
                    Color32::from_rgb(15, 22, 34),
                );
                p.rect_stroke(r, 12.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
                let pad_x = if tile_w < 80.0 { 8.0 } else { 11.0 };
                p.rect_filled(
                    Rect::from_min_size(
                        Pos2::new(r.left() + pad_x, r.top() + 10.0),
                        Vec2::new(12.0, 2.0),
                    ),
                    1.0,
                    *accent,
                );
                let caption_font = medium(if tile_w < 80.0 { 6.9 } else { 7.8 });
                let max = tile_w - pad_x * 2.0;
                let full = *label;
                let label = if tracked_width(p, full, &caption_font, 0.8) > max {
                    match i {
                        1 => crate::i18n::t("now_playing.bits_short"),
                        2 => crate::i18n::t("now_playing.rate_short"),
                        _ => full,
                    }
                } else {
                    full
                };
                let tracking = if tracked_width(p, label, &caption_font, 1.15) <= max {
                    1.15
                } else {
                    0.0
                };
                tracked(
                    p,
                    Pos2::new(
                        r.left() + pad_x,
                        r.top() + if compact { 14.0 } else { 17.0 },
                    ),
                    &fit_text(p, label, &caption_font, max),
                    caption_font,
                    TEXT_DIM,
                    tracking,
                );
                info.interact(r, info.scope_id().with(("tech", i)), Sense::hover())
                    .on_hover_text(format!("{full} · {value}"));
                let mut vf = medium(if tile_w < 74.0 {
                    12.6
                } else if tile_w < 90.0 {
                    14.5
                } else {
                    17.0
                });
                while vf.size > 10.0 && text_width(p, value, &vf) > max {
                    vf.size -= 0.5;
                }
                let val = fit_text(p, value, &vf, max);
                p.text(
                    Pos2::new(
                        r.left() + pad_x,
                        r.bottom() - if compact { 15.0 } else { 18.0 },
                    ),
                    Align2::LEFT_CENTER,
                    val,
                    vf,
                    TEXT,
                );
            }
        }
        info.add_space(if compact { 4.0 } else { 7.0 });
        let (detail_rect, _) = info.allocate_exact_size(
            Vec2::new(info_w, if compact { 14.0 } else { 16.0 }),
            Sense::hover(),
        );
        {
            let p = info.painter();
            let mut parts = vec![track.format.to_uppercase()];
            if track.bitrate_kbps > 0 {
                parts.push(tr!("now_playing.bitrate", bitrate = track.bitrate_kbps));
            }
            parts.push(fmt_time(track.duration));
            parts.push(if track.is_lossless() {
                crate::i18n::t("now_playing.lossless").to_owned()
            } else {
                crate::i18n::t("now_playing.compressed").to_owned()
            });
            let line = fit_text(p, &parts.join("  ·  "), &regular(10.8), info_w - 2.0);
            p.text(
                Pos2::new(detail_rect.left(), detail_rect.center().y),
                Align2::LEFT_CENTER,
                line,
                regular(10.8),
                TEXT_DIM,
            );
        }

        if fav_clicked {
            self.toggle_favorite(track.id);
        }

        ui.add_space(gap_hero_sig);
        let (sig_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, sig_h), Sense::hover());
        self.paint_signal_card(ui, sig_rect);

        let remaining = ui.available_height();
        let hint_gap = (remaining - hint_h - 2.0).max(gap_sig_hint);
        ui.add_space(hint_gap);
        let (hint_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, hint_h), Sense::hover());
        {
            let p = ui.painter();
            let hint = crate::i18n::t("now_playing.shortcuts_hint");
            p.text(
                Pos2::new(hint_rect.left() + 2.0, hint_rect.center().y),
                Align2::LEFT_CENTER,
                hint,
                regular(10.3),
                TEXT_FAINT,
            );
        }
    }

    fn paint_signal_card(&self, ui: &Ui, rect: Rect) {
        let p = ui.painter();
        let sv = self.signal_view();
        let track = self.current_track();
        let dsd_source = track.map(|t| t.is_dsd()).unwrap_or(false);
        let dsd_pcm = dsd_source && !sv.dop_active && !sv.native_dsd_active && !sv.fallback;
        let mp3_active = sv.mp3_enhance_active;
        let state_good = sv.bit_perfect && !dsd_pcm;
        gradient_round_rect(
            p,
            rect,
            18.0,
            Color32::from_rgb(17, 25, 38),
            Color32::from_rgb(14, 22, 34),
            Color32::from_rgb(11, 17, 27),
            Color32::from_rgb(12, 19, 30),
        );
        p.rect_stroke(
            rect,
            18.0,
            Stroke::new(
                1.0,
                if state_good {
                    with_alpha(MINT, 42)
                } else {
                    BORDER
                },
            ),
            StrokeKind::Inside,
        );
        radial_glow(
            p,
            Pos2::new(rect.right() - 70.0, rect.top() + 8.0),
            150.0,
            with_alpha(if state_good { MINT } else { GOLD }, 45),
            0.32,
        );

        tracked(
            p,
            Pos2::new(rect.left() + 18.0, rect.top() + 14.0),
            crate::i18n::t("signal.title"),
            medium(8.8),
            TEXT_DIM,
            1.6,
        );
        // badge
        let (badge_text, badge_col) = if sv.native_dsd_active {
            (crate::i18n::t("signal.badge_dsd_native"), MINT)
        } else if sv.dop_active {
            (crate::i18n::t("signal.badge_dsd_dop"), MINT)
        } else if dsd_pcm {
            (crate::i18n::t("signal.badge_dsd_pcm"), GOLD)
        } else if mp3_active {
            (crate::i18n::t("signal.badge_mp3"), GOLD)
        } else if sv.bit_perfect {
            (crate::i18n::t("signal.badge_bit_perfect"), MINT)
        } else if sv.resampled {
            (crate::i18n::t("signal.badge_resampling"), GOLD)
        } else if sv.eq_active {
            (crate::i18n::t("signal.badge_dsp_eq"), GOLD)
        } else {
            (crate::i18n::t("signal.badge_no_processing"), TEXT_SOFT)
        };
        let bfont = medium(8.8);
        let bw = tracked_width(p, badge_text, &bfont, 1.2) + 34.0;
        let brect = Rect::from_min_size(
            Pos2::new(rect.right() - bw - 16.0, rect.top() + 10.0),
            Vec2::new(bw, 24.0),
        );
        pill(
            p,
            brect,
            with_alpha(badge_col, 20),
            with_alpha(badge_col, 105),
            badge_text,
            bfont,
            badge_col,
            Some(badge_col),
            1.2,
        );

        // nodes
        let dense = rect.height() < 136.0;
        let nodes_top = rect.top() + if dense { 40.0 } else { 46.0 };
        let nodes_h = if dense { 54.0 } else { 58.0 };
        let inner_w = rect.width() - 36.0;
        let conn = 20.0;
        let node_w = ((inner_w - conn * 3.0) / 4.0).max(70.0);
        let eq_active = sv.eq_active;
        let src_title = track
            .map(|t| {
                if t.is_dsd() {
                    t.format.to_uppercase()
                } else {
                    format!("{} {}", t.format.to_uppercase(), t.format_short())
                }
            })
            .unwrap_or_else(|| "—".to_owned());
        let src_sub = track
            .map(|t| format!("{} · {}", t.bit_depth_label(), t.rate_khz_label()))
            .unwrap_or_else(|| crate::i18n::t("signal.source").to_owned());
        let dev_short = sv.device_name.clone();
        let nodes: [(Icon, String, String, Color32); 4] = [
            (Icon::Disc, src_title, src_sub, GOLD),
            (
                if dsd_pcm || mp3_active {
                    Icon::Wave
                } else if eq_active {
                    Icon::Equalizer
                } else {
                    Icon::Shield
                },
                if dsd_pcm {
                    crate::i18n::t("signal.badge_dsd_pcm").to_owned()
                } else if mp3_active {
                    crate::i18n::t("signal.badge_mp3").to_owned()
                } else if eq_active {
                    crate::i18n::t("signal.eq_15_bands").to_owned()
                } else {
                    crate::i18n::t("signal.no_processing_node").to_owned()
                },
                if dsd_pcm {
                    crate::i18n::t("signal.fir_filter").to_owned()
                } else if mp3_active {
                    crate::i18n::t("audio.mp3.node_sub").to_owned()
                } else if eq_active {
                    crate::i18n::t("signal.dsp_enabled").to_owned()
                } else {
                    crate::i18n::t("signal.direct_signal").to_owned()
                },
                if dsd_pcm || mp3_active || eq_active {
                    GOLD
                } else {
                    MINT
                },
            ),
            (
                Icon::Device,
                dev_short,
                crate::i18n::t("signal.device_output").to_owned(),
                BLUE,
            ),
            (
                Icon::Wave,
                if sv.out_rate > 0 {
                    fmt_rate(sv.out_rate)
                } else {
                    "—".to_owned()
                },
                if sv.format_label == "—" {
                    crate::i18n::t("signal.no_signal").to_owned()
                } else {
                    tr!("signal.output_rate", rate = sv.format_label)
                },
                if state_good { MINT } else { GOLD },
            ),
        ];

        let time = ui.ctx().input(|i| i.time) as f32;
        for (i, (icon, title, sub, accent)) in nodes.iter().enumerate() {
            let x = rect.left() + 18.0 + (node_w + conn) * i as f32;
            let nr = Rect::from_min_size(Pos2::new(x, nodes_top), Vec2::new(node_w, nodes_h));
            let node_fill = if i == 1 && (eq_active || dsd_pcm || mp3_active) {
                Color32::from_rgb(24, 30, 38)
            } else {
                Color32::from_rgb(14, 21, 32)
            };
            p.rect(
                nr,
                11.0,
                node_fill,
                Stroke::new(
                    1.0,
                    if i == 1 || i == 3 {
                        with_alpha(*accent, 60)
                    } else {
                        BORDER
                    },
                ),
                StrokeKind::Inside,
            );
            let narrow = node_w < 128.0;
            let ic = Pos2::new(nr.left() + if narrow { 15.0 } else { 18.0 }, nr.center().y);
            p.circle_filled(
                ic,
                if narrow { 11.0 } else { 12.0 },
                with_alpha(*accent, 26),
            );
            paint_icon(p, ic, if narrow { 12.0 } else { 13.0 }, *icon, *accent, 1.5);
            let tx = nr.left() + if narrow { 30.0 } else { 35.0 };
            let tw = nr.width() - if narrow { 34.0 } else { 39.0 };
            let tf = medium(if narrow { 10.0 } else { 11.0 });
            let title_fit = fit_text(p, title, &tf, tw.max(18.0));
            p.text(
                Pos2::new(tx, nr.center().y - 9.0),
                Align2::LEFT_CENTER,
                title_fit,
                tf,
                TEXT,
            );
            let sf = regular(if narrow { 8.5 } else { 9.1 });
            let sub_fit = fit_text(p, sub, &sf, tw.max(18.0));
            p.text(
                Pos2::new(tx, nr.center().y + 8.5),
                Align2::LEFT_CENTER,
                sub_fit,
                sf,
                TEXT_DIM,
            );

            if i < 3 {
                let x0 = nr.right() + 5.0;
                let x1 = nr.right() + conn - 5.0;
                let y = nr.center().y;
                let line_col = with_alpha(if state_good { MINT } else { GOLD }, 105);
                p.line_segment(
                    [Pos2::new(x0, y), Pos2::new(x1, y)],
                    Stroke::new(1.4, line_col),
                );
                // arrow head
                p.line_segment(
                    [Pos2::new(x1 - 4.0, y - 3.5), Pos2::new(x1, y)],
                    Stroke::new(1.4, line_col),
                );
                p.line_segment(
                    [Pos2::new(x1 - 4.0, y + 3.5), Pos2::new(x1, y)],
                    Stroke::new(1.4, line_col),
                );
                if self.is_playing {
                    let t = (time * 0.45 + i as f32 * 0.33).fract();
                    let dot_x = x0 + (x1 - x0) * t;
                    p.circle_filled(Pos2::new(dot_x, y), 2.3, GOLD_BRIGHT);
                }
            }
        }

        // footer explanation
        let footer = if dsd_pcm {
            tr!(
                "signal.footer_dsd_pcm",
                source = track
                    .map(|t| t.rate_khz_label())
                    .unwrap_or_else(|| "DSD".to_owned()),
                output = if sv.out_rate > 0 {
                    fmt_rate(sv.out_rate)
                } else {
                    "—".to_owned()
                }
            )
        } else if sv.resampled {
            tr!(
                "signal.footer_resampled",
                source = fmt_rate(sv.source_rate),
                output = fmt_rate(sv.out_rate)
            )
        } else if eq_active {
            tr!(
                "signal.footer_eq",
                source = fmt_rate(sv.source_rate),
                output = if sv.out_rate > 0 {
                    fmt_rate(sv.out_rate)
                } else {
                    "—".to_owned()
                }
            )
        } else {
            tr!(
                "signal.footer_preserved",
                source = fmt_rate(sv.source_rate),
                output = if sv.out_rate > 0 {
                    fmt_rate(sv.out_rate)
                } else {
                    "—".to_owned()
                }
            )
        };
        let footer = if sv.fallback {
            if self.using_fallback {
                format!("{footer}{}", crate::i18n::t("signal.footer_demo_suffix"))
            } else {
                self.engine_error
                    .clone()
                    .unwrap_or_else(|| crate::i18n::t("audio.stopped").into())
            }
        } else {
            footer
        };
        let ff = regular(10.0);
        let fit = fit_text(p, &footer, &ff, rect.width() - 36.0);
        p.text(
            Pos2::new(
                rect.left() + 18.0,
                rect.bottom() - if dense { 14.0 } else { 17.0 },
            ),
            Align2::LEFT_CENTER,
            fit,
            ff,
            if state_good && !sv.fallback {
                with_alpha(MINT, 185)
            } else {
                TEXT_DIM
            },
        );
    }
}
