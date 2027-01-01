use super::*;

impl ShoalApp {
    // ── Folders ───────────────────────────────────────────────────────
    pub(crate) fn view_folders(&mut self, ui: &mut Ui) {
        if let Some(selected) = self.selected_folder.clone() {
            let folder = self
                .library
                .folders()
                .iter()
                .find(|f| f.path == selected)
                .cloned();
            if let Some(folder) = folder {
                self.view_folder_detail(ui, &folder);
                return;
            }
            self.selected_folder = None;
        }

        let current_id = self.current_id;
        let mut pick_folder = false;
        let mut toggle: Option<PathBuf> = None;
        let mut play: Option<(u64, Vec<u64>)> = None;
        let mut remove_root: Option<PathBuf> = None;

        let folders_count = self.library.folder_tree.len();
        let files_count = self
            .library
            .folder_tree
            .iter()
            .map(FolderNode::track_count)
            .sum::<usize>();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr!(
                    "folders.stats",
                    folders = folders_count,
                    files = files_count
                ))
                .font(regular(11.5))
                .color(TEXT_DIM),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ghost_button(
                    ui,
                    crate::i18n::t("modal.choose_folder"),
                    Some(Icon::Folder),
                    false,
                    30.0,
                )
                .clicked()
                {
                    pick_folder = true;
                }
            });
        });
        let mut reveal = false;
        if folders_count > 0 {
            ui.horizontal_wrapped(|ui| {
                if ghost_button(
                    ui,
                    crate::i18n::t("folders.collapse_all"),
                    None,
                    false,
                    23.0,
                )
                .clicked()
                {
                    self.expanded_folders.clear();
                    self.persist_session();
                }
                if let Some(id) = current_id {
                    if ghost_button(
                        ui,
                        crate::i18n::t("folders.reveal_current"),
                        Some(Icon::MusicNote),
                        false,
                        23.0,
                    )
                    .clicked()
                    {
                        reveal = expand_track_branch(
                            &self.library.folder_tree,
                            id,
                            &mut self.expanded_folders,
                        );
                        if !reveal {
                            self.show_toast(
                                crate::i18n::t("folders.track_missing"),
                                crate::app::ToastKind::Info,
                            );
                        }
                    }
                }
            });
            ui.add_space(5.0);
        }
        ScrollArea::vertical()
            .id_salt("shoal_folders_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());

                if self.library.folder_tree.is_empty() {
                    if let Some(resp) = empty_state(
                        ui,
                        Icon::Folder,
                        crate::i18n::t("folders.empty_title"),
                        crate::i18n::t("folders.empty_hint"),
                        Some((crate::i18n::t("modal.choose_folder"), Icon::Folder)),
                    ) {
                        if resp.clicked() {
                            pick_folder = true;
                        }
                    }
                    return;
                }

                for root in &self.library.folder_tree {
                    let root_ids = root.track_ids();
                    draw_folder_node(
                        ui,
                        root,
                        0,
                        &self.expanded_folders,
                        &self.library,
                        current_id,
                        &mut reveal,
                        &root_ids,
                        &mut toggle,
                        &mut play,
                        &mut remove_root,
                    );
                }
            });

        if let Some(path) = toggle {
            if !self.expanded_folders.remove(&path) {
                self.expanded_folders.insert(path);
            }
        }
        if let Some((id, queue)) = play {
            self.play_track_in_queue(id, queue);
        }
        if let Some(root) = remove_root {
            self.remove_library_root(&root);
        }
        if pick_folder {
            self.pick_folders_via_dialog();
        }
    }

    fn view_folder_detail(&mut self, ui: &mut Ui, folder: &FolderGroup) {
        let ids = folder.track_ids.clone();
        let auto_queue = self.library.folder_playback_queue(&folder.path, None);
        let mut back_clicked = false;
        let mut play_all = false;
        let mut shuffle_all = false;
        let mut remove_library = false;

        ScrollArea::vertical()
            .id_salt("shoal_folder_detail_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let (top, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::hover());
                let back_rect = Rect::from_min_size(
                    Pos2::new(top.left(), top.top() + 1.0),
                    Vec2::new(126.0, 30.0),
                );
                let mut bui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(back_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                back_clicked = ghost_button(
                    &mut bui,
                    crate::i18n::t("folder.back"),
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
                    radial_glow(p, art.center(), 130.0, with_alpha(GOLD, 60), 0.35);
                    gradient_round_rect(
                        p,
                        art,
                        22.0,
                        Color32::from_rgb(34, 43, 58),
                        Color32::from_rgb(24, 33, 48),
                        Color32::from_rgb(15, 23, 36),
                        Color32::from_rgb(21, 30, 44),
                    );
                    p.rect_stroke(
                        art,
                        22.0,
                        Stroke::new(1.0, with_alpha(GOLD, 70)),
                        StrokeKind::Inside,
                    );
                    paint_icon(p, art.center(), 56.0, Icon::Folder, GOLD_BRIGHT, 2.0);
                    let tx = art.right() + 24.0;
                    tracked(
                        p,
                        Pos2::new(tx, hero.top() + 15.0),
                        crate::i18n::t("folder.overline"),
                        medium(9.0),
                        GOLD,
                        1.7,
                    );
                    let tf = bold(27.0);
                    let title = fit_text(p, &folder.name, &tf, hero.right() - tx - 4.0);
                    p.text(
                        Pos2::new(tx, hero.top() + 34.0),
                        Align2::LEFT_TOP,
                        title,
                        tf,
                        TEXT,
                    );
                    let path_txt = fit_text(
                        p,
                        &folder.path.display().to_string(),
                        &regular(11.4),
                        hero.right() - tx - 4.0,
                    );
                    p.text(
                        Pos2::new(tx, hero.top() + 73.0),
                        Align2::LEFT_TOP,
                        path_txt,
                        regular(11.4),
                        TEXT_SOFT,
                    );
                    p.text(
                        Pos2::new(tx, hero.top() + 96.0),
                        Align2::LEFT_TOP,
                        tr!(
                            "folder.meta",
                            tracks = ids.len(),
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
                    crate::i18n::t("folder.play"),
                    Some(Icon::Play),
                    38.0,
                )
                .clicked();
                let shuf_rect = Rect::from_min_size(
                    Pos2::new(play_rect.right() + 10.0, btn_y),
                    Vec2::new(150.0, 38.0),
                );
                let mut sui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(shuf_rect)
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
                let rm_rect = Rect::from_min_size(
                    Pos2::new(shuf_rect.right() + 10.0, btn_y),
                    Vec2::new(214.0, 38.0),
                );
                let mut rui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(rm_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                remove_library = ghost_button(
                    &mut rui,
                    crate::i18n::t("folder.remove_library"),
                    Some(Icon::Trash),
                    false,
                    38.0,
                )
                .clicked();

                ui.add_space(8.0);
                ui.label(
                    RichText::new(crate::i18n::t("folder.note"))
                        .font(regular(10.8))
                        .color(TEXT_DIM),
                );
                ui.add_space(8.0);

                if ids.is_empty() {
                    let _ = empty_state(
                        ui,
                        Icon::MusicNote,
                        crate::i18n::t("folder.empty_title"),
                        crate::i18n::t("folder.empty_hint"),
                        None,
                    );
                } else {
                    self.track_table_with_queue(ui, &ids, Some(auto_queue));
                }
                ui.add_space(10.0);
            });

        if back_clicked {
            self.selected_folder = None;
        }
        if play_all {
            self.play_folder(&folder.path, None);
        }
        if shuffle_all && !ids.is_empty() {
            self.shuffle_collection();
            let start = self.random_index(ids.len());
            self.play_folder(&folder.path, Some(ids[start]));
        }
        if remove_library {
            let root = self
                .library
                .roots
                .iter()
                .find(|root| folder.path.starts_with(root) || folder.path == **root)
                .cloned()
                .unwrap_or_else(|| folder.path.clone());
            self.remove_library_root(&root);
        }
    }
}

// Follow the displayed tree, including virtual playlist and CUE folders.
fn expand_track_branch(nodes: &[FolderNode], id: u64, expanded: &mut HashSet<PathBuf>) -> bool {
    for node in nodes {
        if expand_track_branch(&node.dirs, id, expanded)
            || node.files.iter().any(|file| file.track_id == id)
        {
            expanded.insert(node.path.clone());
            return true;
        }
    }
    false
}

#[test]
fn reveal_only_opens_the_first_matching_branch() {
    let album = FolderNode {
        path: "music/album".into(),
        files: vec![FolderFile {
            track_id: 42,
            ..Default::default()
        }],
        ..Default::default()
    };
    let roots = [
        FolderNode {
            path: "music".into(),
            dirs: vec![album.clone()],
            ..Default::default()
        },
        FolderNode {
            path: "playlist".into(),
            ..album
        },
    ];
    let mut expanded = HashSet::from([PathBuf::from("other")]);
    assert!(!expand_track_branch(&roots, 7, &mut expanded));
    assert_eq!(expanded.len(), 1);
    assert!(expand_track_branch(&roots, 42, &mut expanded));
    assert_eq!(
        expanded,
        HashSet::from(["other", "music", "music/album"].map(PathBuf::from))
    );
}
