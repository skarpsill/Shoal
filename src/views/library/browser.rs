use super::*;
use crate::grouping::{Field, Query, Saved, FIELDS, PRESETS};
fn label(f: Field) -> &'static str {
    t([
        "browse.aa",
        "browse.artist",
        "browse.album",
        "browse.disc",
        "browse.genre",
        "browse.year",
        "browse.format",
        "browse.rate",
        "browse.depth",
        "browse.composer",
        "browse.performer",
        "browse.tag",
        "browse.type",
        "browse.bitrate",
        "browse.ad",
        "browse.ya",
        "browse.yad",
    ][f as usize])
}
fn title(fields: &[Field]) -> String {
    fields
        .iter()
        .copied()
        .map(label)
        .collect::<Vec<_>>()
        .join(" → ")
}
impl ShoalApp {
    pub(super) fn group_browser(&mut self, ui: &mut Ui) {
        let b = &mut self.browser;
        let prefs = &mut b.prefs;
        if prefs.fields.is_empty() || prefs.fields.len() > 3 {
            prefs.fields = PRESETS[0].to_vec();
        }
        let before = prefs.fields.clone();
        let mut dirty = false;
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("group_presets")
                .selected_text(title(&prefs.fields))
                .show_ui(ui, |ui| {
                    for fields in PRESETS {
                        if ui
                            .selectable_label(prefs.fields == fields, title(fields))
                            .clicked()
                        {
                            prefs.fields = fields.to_vec();
                            b.name.clear();
                            b.editing = None;
                        }
                    }
                    if !prefs.saved.is_empty() {
                        ui.separator();
                    }
                    for (i, s) in prefs.saved.iter().enumerate() {
                        if ui.selectable_label(b.editing == Some(i), &s.name).clicked() {
                            prefs.fields = s.fields.clone();
                            b.name = s.name.clone();
                            b.editing = Some(i);
                        }
                    }
                });
            ui.menu_button(t("browse.edit"), |ui| {
                for i in 0..3 {
                    if i > prefs.fields.len() {
                        break;
                    }
                    let mut value = prefs.fields.get(i).copied();
                    egui::ComboBox::from_id_salt(("level", i))
                        .selected_text(value.map(label).unwrap_or("—"))
                        .show_ui(ui, |ui| {
                            if i > 0 {
                                ui.selectable_value(&mut value, None, "—");
                            }
                            for f in FIELDS {
                                if !prefs.fields.contains(&f) || Some(f) == value {
                                    ui.selectable_value(&mut value, Some(f), label(f));
                                }
                            }
                        });
                    if let Some(f) = value {
                        if i == prefs.fields.len() {
                            prefs.fields.push(f)
                        } else {
                            prefs.fields[i] = f
                        }
                    } else {
                        prefs.fields.truncate(i);
                        break;
                    }
                }
                ui.add(
                    egui::TextEdit::singleline(&mut b.name)
                        .hint_text(t("browse.name"))
                        .char_limit(40),
                );
                let name = b.name.trim();
                let duplicate = prefs
                    .saved
                    .iter()
                    .position(|s| s.name.to_lowercase() == name.to_lowercase());
                if ui
                    .add_enabled(
                        !name.is_empty() && duplicate.is_none(),
                        egui::Button::new(t("browse.save")),
                    )
                    .clicked()
                {
                    b.editing = Some(prefs.saved.len());
                    prefs.saved.push(Saved {
                        name: name.into(),
                        fields: prefs.fields.clone(),
                    });
                    dirty = true;
                    ui.close();
                }
                if let Some(i) = b.editing {
                    if ui
                        .add_enabled(
                            !name.is_empty() && (duplicate.is_none() || duplicate == Some(i)),
                            egui::Button::new(t("browse.update")),
                        )
                        .clicked()
                    {
                        prefs.saved[i] = Saved {
                            name: name.into(),
                            fields: prefs.fields.clone(),
                        };
                        dirty = true;
                        ui.close();
                    }
                    if ui.button(t("browse.delete")).clicked() {
                        prefs.saved.remove(i);
                        b.editing = None;
                        b.name.clear();
                        dirty = true;
                        ui.close();
                    }
                }
            });
        });
        if prefs.fields != before {
            b.path.clear();
            dirty = true;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.link(t("tracks.filter_all")).clicked() {
                b.path.clear();
            }
            let mut depth = b.path.len();
            for (i, (_, name)) in b.path.iter().enumerate() {
                ui.label("›");
                if ui.link(name).clicked() {
                    depth = i + 1;
                }
            }
            b.path.truncate(depth);
        });
        let field = prefs.fields.get(b.path.len()).copied();
        let query = Query(
            prefs.fields.clone(),
            b.path.iter().map(|p| p.0.clone()).collect(),
            self.search.clone(),
        );
        if dirty {
            self.mark_settings_dirty();
        }
        let page = match &self.library.group_page {
            Some((key, page)) if key == &query => page.clone(),
            _ => {
                let page = std::sync::Arc::new(query.filtered(&self.library, &self.catalog));
                self.library.group_page = Some((query.clone(), page.clone()));
                page
            }
        };
        if page.rows.is_empty() && page.ids.is_empty() {
            ui.label(t("tracks.empty_title"));
            return;
        }
        let scroll = ScrollArea::vertical()
            .id_salt(("group_page", query))
            .auto_shrink([false, false]);
        if let Some(f) = field {
            let mut action = None;
            let mut detail = None;
            scroll.show_rows(ui, 36., page.rows.len(), |ui, range| {
                for i in range {
                    let row = &page.rows[i];
                    let (rect, resp) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 36.), Sense::click());
                    let p = ui.painter();
                    if resp.hovered() {
                        p.rect_filled(rect, 6., CARD_HOVER);
                    }
                    let mut x = rect.left() + 8.;
                    if f.album() {
                        if let Some(track) = self.library.track(row.ids[0]).cloned() {
                            let tex = self.cover_texture_thumb(ui.ctx(), &track, 64);
                            paint_cover(
                                p,
                                Rect::from_min_size(rect.min + Vec2::new(4., 2.), Vec2::splat(32.)),
                                track.color_seed as u64,
                                &track.album,
                                &track.artist,
                                tex,
                            );
                            x += 38.;
                        }
                    }
                    let text = if f.album() {
                        format!(
                            "{}  ·  {}",
                            row.label,
                            self.library
                                .track(row.ids[0])
                                .unwrap()
                                .effective_album_artist()
                        )
                    } else {
                        row.label.clone()
                    };
                    p.text(
                        Pos2::new(x, rect.center().y),
                        Align2::LEFT_CENTER,
                        fit_text(p, &text, &medium(13.), (rect.right() - x - 90.).max(1.)),
                        medium(13.),
                        TEXT,
                    );
                    p.text(
                        rect.right_center() - Vec2::new(8., 0.),
                        Align2::RIGHT_CENTER,
                        format!("{}   ›", row.ids.len()),
                        regular(12.),
                        TEXT_DIM,
                    );
                    if resp.clicked() {
                        self.browser.path.push((row.key.clone(), row.label.clone()));
                    }
                    resp.context_menu(|ui| {
                        let destination = if f.album() {
                            Some(t("view.albums.title"))
                        } else if matches!(f, Field::Artist | Field::AlbumArtist) {
                            Some(t("view.artists.title"))
                        } else {
                            None
                        };
                        if let Some(name) = destination {
                            if ui.button(format!("{}  ›", name)).clicked() {
                                detail = Some(i);
                                ui.close();
                            }
                            ui.separator();
                        }
                        let mut a = None;
                        actions(ui, &self.library.playlists, &mut a);
                        if let Some(a) = a {
                            action = Some((i, a));
                        }
                    });
                }
            });
            if let Some(i) = detail {
                let row = &page.rows[i];
                if f.album() {
                    if let Some(album) = self
                        .library
                        .albums()
                        .iter()
                        .find(|a| a.track_ids.contains(&row.ids[0]))
                        .cloned()
                    {
                        self.open_album(&album);
                    }
                } else if let Some(group) = self
                    .library
                    .artists()
                    .iter()
                    .find(|g| g.name.to_lowercase() == row.key)
                    .map(|g| g.name.clone())
                {
                    self.clear_detail_selections();
                    self.view = View::Artists;
                    self.selected_group = Some((group, std::mem::take(&mut self.search)));
                }
            }
            if let Some((i, a)) = action {
                self.act_on_tracks(&page.rows[i].ids, a);
            }
        } else {
            scroll.show(ui, |ui| self.track_table(ui, &page.ids));
        }
    }
}
