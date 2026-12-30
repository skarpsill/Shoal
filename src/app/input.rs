use super::*;

impl ShoalApp {
    pub(super) fn handle_shortcuts(&mut self, ctx: &Context) {
        // The screenshot mode is a pure render pass: external keys must not alter the picture.
        if self.screenshot_mode {
            return;
        }
        if self.add_modal_open {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.add_modal_open = false;
            }
            return;
        }
        let search_focused = ctx.memory(|m| m.has_focus(Id::unique("aura_search")));
        if search_focused {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.search.clear();
                ctx.memory_mut(|m| m.surrender_focus(Id::unique("aura_search")));
            }
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::O)) {
            self.add_modal_open = true;
            self.add_error = None;
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space)) {
            self.toggle_play();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
            self.seek_by(5.0);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft)) {
            self.seek_by(-5.0);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::M)) {
            self.toggle_mute();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F)) {
            self.toggle_favorite_current();
        }
    }

    pub(super) fn handle_dropped(&mut self, ctx: &Context) {
        if self.screenshot_mode {
            return;
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| {
                    let p = f.path();
                    if p.as_os_str().is_empty() {
                        None
                    } else {
                        Some(p.to_path_buf())
                    }
                })
                .collect()
        });
        if dropped.is_empty() {
            return;
        }
        let label = if dropped.len() == 1 {
            dropped[0]
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| crate::i18n::t("drop.added_files").to_owned())
        } else {
            tr!("drop.objects", count = dropped.len())
        };
        self.start_scan(dropped, label);
    }
}
