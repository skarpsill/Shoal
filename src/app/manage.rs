mod files;
mod lookup;
use super::ShoalApp;
use crate::{
    i18n::t,
    model::{CoverArt, Track},
    storage,
};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const KEYS: [&str; 13] = [
    "cat.title",
    "browse.artist",
    "browse.album",
    "browse.aa",
    "browse.year",
    "cat.track",
    "browse.disc",
    "browse.genre",
    "browse.composer",
    "browse.performer",
    "browse.tag",
    "cat.comment",
    "cat.stars",
];
enum Response {
    Matches(Vec<lookup::Candidate>),
    Art(CoverArt),
    Plan(Vec<PathBuf>),
    Done(Vec<Track>, Vec<String>),
    Covers(Vec<u64>),
}
#[derive(Default)]
pub(crate) struct Manager {
    tracks: Vec<Track>,
    mode: usize,
    changes: [String; 13],
    matches: Vec<lookup::Candidate>,
    key: String,
    art: Option<(CoverArt, egui::TextureHandle)>,
    destination: String,
    template: String,
    moving: bool,
    plan: Vec<PathBuf>,
    preview: bool,
    task: Option<Receiver<std::result::Result<Response, String>>>,
    message: String,
    completed: bool,
}
impl Manager {
    pub(super) fn busy(&self) -> bool {
        self.task.is_some()
    }
    fn run(
        &mut self,
        ctx: &egui::Context,
        job: impl FnOnce() -> Result<Response> + Send + 'static,
    ) {
        if self.task.is_some() {
            return;
        }
        self.message.clear();
        let (tx, rx) = mpsc::channel();
        self.task = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(job().map_err(|e| e.to_string()));
            ctx.request_repaint();
        });
    }
    fn form(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let x = self.tracks[0].clone();
        ui.label(format!("{} ×  {}", self.tracks.len(), x.title));
        if self.mode == 2 {
            ui.horizontal(|ui| {
                if ui
                    .selectable_value(&mut self.moving, false, t("cat.copy"))
                    .changed()
                {
                    self.plan.clear();
                }
                if ui
                    .selectable_value(&mut self.moving, true, t("cat.move"))
                    .changed()
                {
                    self.plan.clear();
                }
            });
            ui.horizontal(|ui| {
                if ui.button(t("modal.choose_folder")).clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        self.destination = p.display().to_string();
                        self.plan.clear();
                    }
                }
                if ui.text_edit_singleline(&mut self.destination).changed() {
                    self.plan.clear();
                }
            });
            ui.label("{album_artist}  {artist}  {album}  {year}  {disc}  {track}  {title}");
            if ui.text_edit_singleline(&mut self.template).changed() {
                self.plan.clear();
            }
            if ui
                .add_enabled(
                    !self.destination.is_empty() && !self.template.is_empty(),
                    egui::Button::new(t("cat.preview")),
                )
                .clicked()
            {
                self.plan.clear();
                let root = PathBuf::from(&self.destination);
                let template = self.template.clone();
                let tracks = self.tracks.clone();
                self.run(&ctx, move || {
                    Ok(Response::Plan(files::plan(&tracks, &root, &template)?))
                });
            }
            for (x, p) in self.tracks.iter().zip(&self.plan) {
                ui.label(format!(
                    "{} → {}",
                    x.path.as_deref().unwrap_or(Path::new("")).display(),
                    p.display()
                ));
            }
        } else {
            if self.mode == 1 {
                ui.horizontal_wrapped(|ui| {
                    if ui.button(t("cat.local")).clicked() {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("Image", &["png", "jpg", "jpeg", "webp"])
                            .pick_file()
                        {
                            self.run(&ctx, move || {
                                if p.metadata()?.len() > 16000000 {
                                    return Err("16 MB".into());
                                }
                                lookup::picture(std::fs::read(p)?)
                            });
                        }
                    }
                    ui.menu_button(t("cat.embedded"), |ui| {
                        let mut chosen = None;
                        egui::ScrollArea::vertical()
                            .max_height(220.)
                            .show(ui, |ui| {
                                for item in &self.tracks {
                                    if ui.button(&item.title).clicked() {
                                        chosen = item.path.clone();
                                        ui.close();
                                    }
                                }
                            });
                        if chosen.is_some() {
                            let path = chosen;
                            self.run(&ctx, move || {
                                Ok(Response::Art(
                                    crate::model::load_embedded_cover(&path.ok_or("File")?)
                                        .ok_or("No picture")?,
                                ))
                            });
                        }
                    });
                });
                if let Some((_, tex)) = &self.art {
                    ui.image((tex.id(), egui::vec2(165., 165.)));
                }
            } else {
                ui.label(t("cat.unchanged"));
                egui::Grid::new("tag-form").show(ui, |ui| {
                    for (i, (value, old)) in
                        self.changes.iter_mut().zip(files::fields(&x)).enumerate()
                    {
                        ui.label(t(KEYS[i]));
                        if ui
                            .add(egui::TextEdit::singleline(value).hint_text(old))
                            .changed()
                        {
                            self.preview = false;
                        }
                        ui.end_row();
                    }
                });
            }
            ui.horizontal_wrapped(|ui| {
                if (self.mode == 1 || self.tracks.len() == 1)
                    && ui
                        .button(if self.mode == 1 {
                            "MusicBrainz · Cover Art Archive"
                        } else {
                            "MusicBrainz"
                        })
                        .clicked()
                {
                    let cover = self.mode == 1;
                    let item = x.clone();
                    self.run(&ctx, move || {
                        lookup::search(&item, cover, false, String::new())
                    });
                }
                if self.mode == 0 && self.tracks.len() == 1 {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.key)
                            .password(true)
                            .hint_text("AcoustID API key")
                            .desired_width(135.),
                    );
                    if ui.button("AcoustID · fpcalc").clicked() {
                        let key = self.key.clone();
                        self.run(&ctx, move || lookup::search(&x, false, true, key));
                    }
                }
            });
            let mut fetch = None;
            for c in &self.matches {
                if ui
                    .button(format!(
                        "{} · {} · {} {}",
                        c.artist, c.title, c.album, c.year
                    ))
                    .clicked()
                {
                    if self.mode == 1 {
                        fetch = Some(c.release.clone())
                    } else {
                        for (i, v) in [(0, &c.title), (1, &c.artist), (2, &c.album), (4, &c.year)] {
                            if !v.is_empty() {
                                self.changes[i] = v.clone();
                            }
                        }
                        self.preview = false;
                    }
                }
            }
            if let Some(id) = fetch {
                self.run(&ctx, move || lookup::download(id));
            }
            if self.mode == 0 && self.changes.iter().any(|s| !s.is_empty()) {
                if ui.button(t("cat.preview")).clicked() {
                    self.preview = true;
                }
                if self.preview {
                    for x in &self.tracks {
                        ui.strong(
                            x.path
                                .as_deref()
                                .unwrap_or(Path::new(""))
                                .display()
                                .to_string(),
                        );
                        for (i, (old, new)) in
                            files::fields(x).iter().zip(&self.changes).enumerate()
                        {
                            if !new.is_empty() {
                                ui.label(format!("{}   {} → {}", t(KEYS[i]), old, new));
                            }
                        }
                    }
                }
            }
        }
        let confirm = if self.mode == 2 {
            format!(
                "{} · {}",
                t("cat.confirm"),
                t(if self.moving { "cat.move" } else { "cat.copy" })
            )
        } else {
            t("cat.confirm").to_string()
        };
        if (self.preview || self.art.is_some() || !self.plan.is_empty())
            && ui.button(confirm).clicked()
        {
            let tracks = self.tracks.clone();
            let paths = self.plan.clone();
            let moving = self.moving;
            let edits = self.changes.clone();
            let art = self.art.as_ref().map(|a| a.0.clone());
            self.run(&ctx, move || {
                if let Some(art) = art {
                    let mut ids = vec![];
                    for x in tracks {
                        storage::save_cached_cover_to(&storage::data_dir(), x.id, &art)?;
                        ids.push(x.id);
                    }
                    return Ok(Response::Covers(ids));
                }
                let mut done = vec![];
                let mut errors = vec![];
                for (i, x) in tracks.iter().enumerate() {
                    let result = if paths.is_empty() {
                        files::write(x, &edits)
                    } else {
                        files::organize(x, &paths[i], moving)
                    };
                    match result {
                        Ok(y) => done.push(y),
                        Err(e) => errors.push(format!("{} — {}", x.title, e)),
                    }
                }
                Ok(Response::Done(done, errors))
            });
        }
    }
}
impl ShoalApp {
    pub(crate) fn manage(&mut self, ids: &[u64], mode: usize) {
        if self.manager.task.is_some() || self.scanning {
            self.show_toast(t("cat.busy"), crate::app::ToastKind::Info);
            return;
        }
        let mut seen = std::collections::HashSet::new();
        let tracks: Vec<_> = ids
            .iter()
            .filter(|id| seen.insert(**id))
            .filter_map(|id| self.library.track(*id).cloned())
            .collect();
        if mode != 1 {
            let shared: std::collections::HashSet<_> = self
                .library
                .tracks
                .iter()
                .filter(|x| x.is_segment())
                .filter_map(|x| x.path.as_ref())
                .collect();
            if tracks
                .iter()
                .any(|x| x.path.as_ref().is_some_and(|p| shared.contains(p)))
            {
                self.show_toast("CUE", crate::app::ToastKind::Info);
                return;
            }
        }
        self.manager = Manager {
            tracks,
            mode,
            template: "{album_artist}/{album}/{track} - {title}".into(),
            ..Default::default()
        };
    }
    pub(super) fn draw_manager(&mut self, ctx: &egui::Context) {
        if self.manager.tracks.is_empty() {
            return;
        }
        let m = &mut self.manager;
        if let Some(rx) = &m.task {
            let result = match rx.try_recv() {
                Ok(r) => Some(r),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(_) => Some(Err("Worker stopped".into())),
            };
            if let Some(r) = result {
                m.task = None;
                match r {
                    Err(e) => m.message = e,
                    Ok(Response::Matches(list)) => {
                        if list.is_empty() {
                            m.message = t("tracks.empty_title").into();
                        }
                        m.matches = list;
                    }
                    Ok(Response::Art(art)) => {
                        let tex = ctx.load_texture(
                            "preview",
                            egui::ColorImage::from_rgba_unmultiplied(art.size, &art.rgba),
                            Default::default(),
                        );
                        m.art = Some((art, tex));
                    }
                    Ok(Response::Plan(paths)) => m.plan = paths,
                    Ok(Response::Covers(ids)) => {
                        for id in &ids {
                            self.cover_cache.remove(*id);
                            if let Some(x) = self.library.track_mut(*id) {
                                x.art = None;
                            }
                        }
                        self.library.catalog_revision += 1;
                        m.completed = true;
                        m.message = format!("✓ {}", ids.len());
                    }
                    Ok(Response::Done(tracks, errors)) => {
                        m.message = format!("✓ {}\n{}", tracks.len(), errors.join("\n"));
                        m.completed = true;
                        let copy = m.mode == 2 && !m.moving;
                        let mut next = self.library.next_id.max(
                            self.library
                                .tracks
                                .iter()
                                .map(|x| x.id)
                                .max()
                                .unwrap_or(0)
                                .saturating_add(1),
                        );
                        for mut track in tracks {
                            if copy {
                                let original = track.id;
                                track.id = next;
                                next = next.saturating_add(1);
                                self.library.next_id = next;
                                track.date_added = crate::model::unix_time();
                                if let Some(art) = storage::load_cached_cover(original) {
                                    storage::save_cached_cover(track.id, &art)
                                }
                                self.library.tracks.push(track);
                            } else if let Some(old) = self.library.track_mut(track.id) {
                                let rating = track.rating;
                                track.inherit_history(old);
                                if !m.changes[12].is_empty() {
                                    track.rating = rating
                                }
                                *old = track;
                            }
                        }
                        self.cancel_prepared_next();
                        self.library.rebuild_folder_tree();
                        self.persist_library();
                        self.persist_session();
                    }
                }
            }
        }
        let m = &mut self.manager;
        let mut open = true;
        let busy = m.task.is_some();
        let stale = m.tracks.iter().any(|x| {
            self.library
                .track(x.id)
                .is_none_or(|live| live.path != x.path || live.file_stamp() != x.file_stamp())
        });
        egui::Window::new(t(["cat.tags", "cat.art", "cat.organize"][m.mode]))
            .id(egui::Id::unique("manage"))
            .default_width(505.)
            .vscroll(true)
            .show(ctx, |ui| {
                if busy {
                    ui.spinner();
                } else {
                    if !m.completed {
                        if stale || self.scanning {
                            ui.label(t("cat.busy"));
                        } else {
                            m.form(ui);
                        }
                    }
                    if !m.message.is_empty() {
                        ui.label(&m.message);
                    }
                    if ui.button(t("common.close")).clicked() {
                        open = false;
                    }
                }
            });
        if !open {
            self.manager = Default::default();
        }
    }
}
