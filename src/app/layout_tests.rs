use super::*;

#[test]
#[ignore = "Run alone with SHOAL_DEMO=1 and system CJK/Arabic fonts"]
fn translated_layouts() {
    use eframe::App;
    assert_eq!(std::env::var("SHOAL_DEMO").as_deref(), Ok("1"));
    let mut failures = std::collections::BTreeSet::new();
    for language in &crate::i18n::LANGUAGES {
        crate::i18n::set(language.code);
        let ctx = Context::default();
        let mut app = ShoalApp::new(
            &CreationContext::_new_kittest(ctx.clone()),
            Some("unused.png".into()),
        );
        let mut frame = eframe::Frame::_new_kittest();
        for (w, h) in [(1180., 760.), (1440., 900.)] {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
            for (view, tab, depth) in [
                View::NowPlaying,
                View::Library,
                View::Albums,
                View::Artists,
                View::Genres,
                View::Tracks,
                View::Folders,
                View::Playlists,
                View::Favorites,
                View::Settings,
            ]
            .into_iter()
            .map(|v| (v, AudioTab::Output, 0))
            .chain([
                (View::Library, AudioTab::Output, 1),
                (View::Artists, AudioTab::Output, 1),
                (View::Artists, AudioTab::Output, 2),
                (View::Genres, AudioTab::Output, 1),
                (View::Genres, AudioTab::Output, 2),
                (View::Albums, AudioTab::Output, 2),
            ])
            .chain(AudioTab::ALL.into_iter().map(|tab| (View::Audio, tab, 0)))
            {
                app.clear_detail_selections();
                app.view = view;
                app.browser.active = view == View::Library && depth == 1;
                if depth > 0 && view != View::Library {
                    let mut idx = 0;
                    if view != View::Albums {
                        let g = if view == View::Artists {
                            &app.library.artists()[0]
                        } else {
                            &app.library.genres()[0]
                        };
                        idx = g.album_indices[0];
                        app.selected_group = Some((g.name.clone(), String::new()));
                    }
                    if depth == 2 {
                        app.selected_album =
                            Some((app.library.albums()[idx].key.clone(), String::new()));
                    }
                }
                app.audio_tab = tab;
                let signal = app.signal_view();
                assert_eq!(signal.out_rate, 0);
                assert!(
                    !signal.bit_perfect
                        && !signal.dop_active
                        && !signal.native_dsd_active
                        && !signal.dsp_active
                );
                let mut draw = || {
                    ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ui| app.ui(ui, &mut frame),
                    )
                };
                draw().textures_delta.clear();
                let mut output = draw();
                output.textures_delta.clear();
                let mut labels = Vec::new();
                if view == View::Settings {
                    ctx.fonts_mut(|fonts| {
                        for lang in &crate::i18n::LANGUAGES {
                            assert!(
                                fonts.has_glyphs(&bold(16.), lang.name),
                                "Missing glyphs for {}",
                                lang.name
                            );
                            assert!(
                                fonts.has_glyphs(&regular(12.), &lang.preview()),
                                "Missing text for {}",
                                lang.name
                            );
                        }
                    });
                }
                for clipped in &output.shapes {
                    let egui::Shape::Text(text) = &clipped.shape else {
                        continue;
                    };
                    let bounds = text.visual_bounding_rect();
                    let label = text.galley.text();
                    let visible = bounds.intersect(clipped.clip_rect).intersect(screen);
                    if !visible.is_positive() || label.trim().is_empty() {
                        continue;
                    }
                    if visible.width() + 4.0 < bounds.width() && visible.height() > 6.0 {
                        failures.insert(format!(
                            "{} clip {label:?} {bounds:?} {visible:?}",
                            language.code
                        ));
                    }
                    for &(other, ref rect) in &labels {
                        let overlap = visible.intersect(*rect);
                        if overlap.width() > 3.0 && overlap.height() > 5.0 {
                            failures.insert(format!(
                                "{} {view:?} {tab:?} overlap {other:?} {label:?} {overlap:?}",
                                language.code
                            ));
                        }
                    }
                    labels.push((label, visible));
                }
                if view == View::Settings && w == 1440.0 {
                    // Open the picker and select a different language through its popup.
                    let next = if language.code == "en" { "ru" } else { "en" };
                    let target = crate::i18n::LANGUAGES
                        .iter()
                        .find(|l| l.code == next)
                        .unwrap();
                    let current = crate::i18n::visual(language.name);
                    let pos = labels
                        .iter()
                        .find(|(s, _)| *s == current)
                        .expect("current language")
                        .1
                        .center();
                    let mut draw_events = |events| {
                        let mut output = ctx.run_ui(
                            egui::RawInput {
                                screen_rect: Some(screen),
                                events,
                                ..Default::default()
                            },
                            |ui| app.ui(ui, &mut frame),
                        );
                        output.textures_delta.clear();
                        output
                    };
                    let click = |pos, pressed| {
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: Default::default(),
                            },
                        ]
                    };
                    for pressed in [true, false] {
                        draw_events(click(pos, pressed));
                    }
                    draw_events(vec![]);
                    let popup = draw_events(vec![]);
                    let pos = popup
                        .shapes
                        .iter()
                        .find_map(|shape| match &shape.shape {
                            egui::Shape::Text(text) if text.galley.text() == target.name => {
                                Some(text.visual_bounding_rect().center())
                            }
                            _ => None,
                        })
                        .expect("language option");
                    for pressed in [true, false] {
                        draw_events(click(pos, pressed));
                    }
                    assert_eq!(crate::i18n::current().code, next);
                    crate::i18n::set(language.code);
                }
            }
        }
    }
    crate::i18n::set("ru");
    for f in &failures {
        eprintln!("layout {f}");
    }
    assert!(failures.is_empty(), "{} layout problems", failures.len());
}

#[test]
#[ignore = "Run alone with SHOAL_DEMO=1"]
fn browse_clicks_and_queue_scope() {
    use eframe::App;
    assert_eq!(std::env::var("SHOAL_DEMO").as_deref(), Ok("1"));
    let ctx = Context::default();
    let mut app = ShoalApp::new(
        &CreationContext::_new_kittest(ctx.clone()),
        Some("unused.png".into()),
    );
    let mut frame = eframe::Frame::_new_kittest();
    app.library = Library::default();
    for (id, album, genre) in [
        (1, "Alpha", "Jazz"),
        (2, "Alpha", "Rock"),
        (3, "Bravo", "Rock"),
        (4, "Bravo", "Jazz"),
    ] {
        app.library.tracks.push(crate::model::Track {
            id,
            artist: "Testband".into(),
            album: album.into(),
            genre: genre.into(),
            title: format!("Song{id}"),
            track_no: id as u16,
            duration: 120.,
            is_demo: true,
            ..Default::default()
        });
    }
    app.mode = PlaybackMode::RepeatOne;
    app.queue = vec![1];
    app.current_id = Some(1);
    app.is_playing = false;
    let mut time = 0.0;
    let mut draw = |app: &mut ShoalApp, events: Vec<egui::Event>| {
        time += if events.is_empty() { 0.4 } else { 0.05 };
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1440., 900.))),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ui| app.ui(ui, &mut frame),
        );
        output.textures_delta.clear();
        output
    };
    // Transport is centered in the area to the right of the sidebar.
    draw(&mut app, vec![]);
    let pos = Pos2::new((1440. + SIDEBAR_W) * 0.5 + 6. + 92., 900. - BOTTOM_H + 51.);
    for expected in [
        PlaybackMode::Shuffle,
        PlaybackMode::Order,
        PlaybackMode::RepeatAll,
        PlaybackMode::RepeatOne,
    ] {
        for pressed in [true, false] {
            draw(
                &mut app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert_eq!(app.mode, expected);
        assert_eq!(app.current_id, Some(1));
        assert!(!app.is_playing);
    }
    let mut click = |app: &mut ShoalApp, label: &str, count: usize| {
        draw(app, vec![]);
        let output = draw(app, vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t)
                    if t.galley.text() == label
                        && t.pos.x > 245.
                        && t.pos.y > 74.
                        && t.pos.y < 780. =>
                {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing {label} in {:?}", app.view));
        for _ in 0..count {
            for pressed in [true, false] {
                draw(
                    app,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
        }
    };
    for (view, group, expected) in [
        (View::Artists, Some("Testband"), vec![1, 2, 3, 4]),
        (View::Albums, None, vec![3, 4]),
        (View::Genres, Some("Jazz"), vec![1, 4]),
    ] {
        app.clear_detail_selections();
        app.view = view;
        let before = (app.current_id, app.queue.clone(), app.is_playing);
        if let Some(name) = group {
            click(&mut app, name, 1);
        }
        click(&mut app, "Bravo", 1);
        assert!(app.selected_album.is_some());
        assert_eq!((app.current_id, app.queue.clone(), app.is_playing), before);
        click(&mut app, "Song4", 2);
        assert_eq!(app.queue, expected);
        assert_eq!(app.current_id, Some(4));
        assert!(app.is_playing);
        assert_eq!(app.prepare_next_track(), Some(expected[0]));
        app.next_track_manual();
        assert_eq!(app.current_id, Some(expected[0]));
        app.prev_track();
        assert_eq!(app.current_id, Some(4));
        click(&mut app, crate::i18n::t("library.back"), 1);
        assert!(app.selected_album.is_none());
        assert_eq!(app.selected_group.is_some(), group.is_some());
        assert_eq!(app.queue, expected);
    }
    app.play_track_in_queue(1, vec![1, 2]);
    assert_eq!(app.mode, PlaybackMode::RepeatOne);
    app.clear_detail_selections();
    app.view = View::Tracks;
    click(&mut app, "Song2", 1);
    assert_eq!(app.tools.selected, HashSet::from([2]));
    assert_eq!(app.current_id, Some(1));
    // Letter-spaced headers paint one glyph per shape.
    let first = crate::i18n::t("track_table.title")
        .chars()
        .next()
        .unwrap()
        .to_string();
    click(&mut app, &first, 1);
    assert_eq!(app.tools.sort, Some((collection::Sort::Title, false)));
    assert_eq!(app.queue, [1, 2]);
    app.enqueue_tracks(&[4, 3, 4, 1], true);
    assert_eq!(app.queue, [1, 4, 3, 2]);
    assert_eq!(app.prepare_next_track(), Some(4));
    assert_eq!(app.prepare_next_track(), Some(4));
    app.next_track_manual();
    assert_eq!(app.current_id, Some(4));
    assert_eq!(app.prepare_next_track(), Some(3));
    app.next_track_manual();
    assert_eq!(app.current_id, Some(3));
    assert_eq!(app.prepare_next_track(), Some(3));
    assert_eq!(app.library.track(3).unwrap().play_count, 0);
}

#[test]
#[ignore = "Run alone with SHOAL_DEMO=1 and system CJK/Arabic fonts"]
fn diagnostics_window_translated_layouts() {
    use eframe::App;
    assert_eq!(std::env::var("SHOAL_DEMO").as_deref(), Ok("1"));
    let mut failures = std::collections::BTreeSet::new();
    for language in &crate::i18n::LANGUAGES {
        crate::i18n::set(language.code);
        let ctx = Context::default();
        let mut app = ShoalApp::new(
            &CreationContext::_new_kittest(ctx.clone()),
            Some("unused.png".into()),
        );
        let mut frame = eframe::Frame::_new_kittest();
        app.diagnostics_open = true;
        app.diagnostics_last_crash = Some("crash-20270101-131830.txt".into());
        app.diagnostics_last_export = Some(PathBuf::from(
            "/home/example/Documents/Shoal/diagnostics/shoal-diagnostics-0.6.0-20270101-131830.zip",
        ));
        app.diagnostics_status = Some(crate::i18n::format(
            "diagnostics.exported",
            &[(
                "path",
                "/home/example/Documents/Shoal/diagnostics/shoal-diagnostics-0.6.0-20270101-131830.zip"
                    .into(),
            )],
        ));
        for (w, h) in [(1180., 760.), (1440., 900.)] {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
            let mut draw = || {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| app.ui(ui, &mut frame),
                );
                output.textures_delta.clear();
                output
            };
            draw();
            let output = draw();
            // Only inspect the diagnostics card itself; the player remains visible
            // behind the dimmed backdrop. The modal title is its first text run.
            let title = crate::i18n::t("diagnostics.title");
            let card_index = output
                .shapes
                .iter()
                .position(|clipped| {
                    matches!(&clipped.shape, egui::Shape::Text(text)
                        if text.galley.text() == title)
                })
                .expect("diagnostics window title");
            let mut labels = Vec::new();
            for clipped in &output.shapes[card_index..] {
                let egui::Shape::Text(text) = &clipped.shape else {
                    continue;
                };
                let bounds = text.visual_bounding_rect();
                let label = text.galley.text();
                let visible = bounds.intersect(clipped.clip_rect).intersect(screen);
                if !visible.is_positive() || label.trim().is_empty() {
                    continue;
                }
                if visible.width() + 4.0 < bounds.width() && visible.height() > 6.0 {
                    failures.insert(format!(
                        "{} clip {label:?} {bounds:?} {visible:?}",
                        language.code
                    ));
                }
                for &(other, ref rect) in &labels {
                    let overlap = visible.intersect(*rect);
                    if overlap.width() > 3.0 && overlap.height() > 5.0 {
                        failures.insert(format!(
                            "{} diagnostics overlap {other:?} {label:?} {overlap:?}",
                            language.code
                        ));
                    }
                }
                labels.push((label, visible));
            }
        }
    }
    crate::i18n::set("ru");
    for f in &failures {
        eprintln!("layout {f}");
    }
    assert!(failures.is_empty(), "{} layout problems", failures.len());
}

#[test]
#[ignore = "Run alone with SHOAL_DEMO=1"]
fn settings_feedback_button_opens_diagnostics() {
    use eframe::App;
    assert_eq!(std::env::var("SHOAL_DEMO").as_deref(), Ok("1"));
    crate::i18n::set("ru");
    let ctx = Context::default();
    let mut app = ShoalApp::new(
        &CreationContext::_new_kittest(ctx.clone()),
        Some("unused.png".into()),
    );
    let mut frame = eframe::Frame::_new_kittest();
    app.view = View::Settings;
    app.diagnostics_open = false;
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1440., 900.));
    let mut draw = |events: Vec<egui::Event>| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| app.ui(ui, &mut frame),
        );
        output.textures_delta.clear();
        output
    };
    draw(vec![]);
    let output = draw(vec![]);
    let label = crate::i18n::t("settings.feedback_open");
    let pos = output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
        .expect("beta launch button label");
    for pressed in [true, false] {
        draw(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ]);
    }
    let output = draw(vec![]);
    assert!(
        app.diagnostics_open,
        "beta launch button must open the diagnostics window"
    );
    let title = crate::i18n::t("diagnostics.title");
    assert!(
        output.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text() == title)
        }),
        "diagnostics window must be visible after the click"
    );
    crate::i18n::set("ru");
}
