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
            for (view, tab) in [
                View::NowPlaying,
                View::Library,
                View::Albums,
                View::Artists,
                View::Tracks,
                View::Folders,
                View::Playlists,
                View::Favorites,
                View::Settings,
            ]
            .into_iter()
            .map(|v| (v, AudioTab::Output))
            .chain(AudioTab::ALL.into_iter().map(|tab| (View::Audio, tab)))
            {
                app.view = view;
                app.audio_tab = tab;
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
                    // Activate another language through the actual card hit box.
                    let next = if language.code == "en" { "ru" } else { "en" };
                    let target = crate::i18n::LANGUAGES
                        .iter()
                        .find(|l| l.code == next)
                        .unwrap();
                    let pos = labels
                        .iter()
                        .find(|(s, _)| *s == target.name)
                        .unwrap()
                        .1
                        .center();
                    for pressed in [true, false] {
                        let events = vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: Default::default(),
                            },
                        ];
                        ctx.run_ui(
                            egui::RawInput {
                                screen_rect: Some(screen),
                                events,
                                ..Default::default()
                            },
                            |ui| app.ui(ui, &mut frame),
                        )
                        .textures_delta
                        .clear();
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
