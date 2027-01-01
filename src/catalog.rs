use crate::{
    i18n::t,
    model::{unix_time, Library, Track},
};
use egui::Ui;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Default, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Filter {
    mode: usize,
    quality: usize,
    cover: usize,
    format: String,
    genre: String,
    rate: u32,
    bits: u8,
    min: u16,
    max: u16,
    days: u32,
    rating: u8,
    missing: [bool; 4],
}
#[derive(Default, Debug, Clone)]
pub struct Results {
    pub ids: HashSet<u64>,
    pub duplicates: Vec<Vec<u64>>,
}
#[derive(Default)]
pub struct State {
    pub prompt: Option<(Vec<u64>, Option<String>)>,
    pub cover_scan: Option<std::sync::mpsc::Receiver<usize>>,
    pub filter: Filter,
    pub results: Option<Arc<Results>>,
    pub revision: u64,
    pub draft: List,
    pub index: Option<usize>,
    pub editor: bool,
    pub smart: Option<(u64, List, Vec<u64>)>,
}
fn norm(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
fn missing(x: &Track) -> [bool; 4] {
    use crate::model::{DEFAULT_ALBUM, DEFAULT_ARTIST, DEFAULT_TITLE};
    [
        x.title_from_filename || x.title.trim().is_empty() || x.title == DEFAULT_TITLE,
        x.artist.trim().is_empty() || x.artist == DEFAULT_ARTIST,
        x.album.trim().is_empty() || x.album == DEFAULT_ALBUM,
        x.year == 0,
    ]
}
fn duplicates(tracks: &[Track]) -> Vec<Vec<u64>> {
    let mut paths = HashMap::new();
    let mut tags = HashMap::new();
    let mut groups: Vec<Vec<u64>> = vec![];
    let mut owner = HashMap::new();
    for x in tracks {
        let meta = [norm(&x.artist), norm(&x.album), norm(&x.title)];
        let a = x
            .path
            .as_ref()
            .and_then(|p| paths.insert((p.clone(), x.start_secs.to_bits()), x.id));
        let b = if !missing(x)[..3].contains(&true) && meta.iter().all(|s| !s.is_empty()) {
            tags.insert(meta, x.id)
        } else {
            None
        };
        let i = groups.len();
        groups.push(vec![x.id]);
        owner.insert(x.id, i);
        for other in [a, b].into_iter().flatten() {
            let mut from = owner[&x.id];
            let mut to = owner[&other];
            if from == to {
                continue;
            }
            if groups[from].len() > groups[to].len() {
                std::mem::swap(&mut from, &mut to)
            }
            for id in std::mem::take(&mut groups[from]) {
                owner.insert(id, to);
                groups[to].push(id);
            }
        }
    }
    groups.retain(|g| g.len() > 1);
    groups
}
impl Filter {
    fn run(&self, lib: &Library) -> Results {
        let mut out = Results::default();
        let covers: HashSet<u64> = if self.cover == 0 {
            Default::default()
        } else {
            std::fs::read_dir(crate::storage::data_dir().join("cache/covers"))
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| e.path().file_stem()?.to_str()?.parse().ok())
                .collect()
        };
        let mut dup = HashSet::new();
        if self.mode == 1 {
            out.duplicates = duplicates(&lib.tracks);
            dup.extend(out.duplicates.iter().flatten().copied());
        }
        let now = unix_time();
        let genre = norm(&self.genre);
        let format = norm(&self.format);
        for x in &lib.tracks {
            if self.mode == 1 && !dup.contains(&x.id) {
                continue;
            }
            if self.mode == 2
                && !missing(x)
                    .iter()
                    .zip(self.missing)
                    .any(|(empty, want)| *empty && want)
            {
                continue;
            }
            if !match self.quality {
                1 => x.is_hires(),
                2 => x.is_lossless(),
                3 => !x.is_lossless() && !x.is_dsd(),
                4 => x.is_dsd(),
                _ => true,
            } {
                continue;
            }
            if self.cover != 0 && (x.art.is_some() || covers.contains(&x.id)) != (self.cover == 1) {
                continue;
            }
            if x.sample_rate < self.rate
                || x.bit_depth < self.bits
                || x.year < self.min
                || (self.max > 0 && x.year > self.max)
                || x.rating < self.rating
            {
                continue;
            }
            if self.days > 0
                && (x.date_added == 0
                    || now.saturating_sub(x.date_added) > self.days as u64 * 86400)
            {
                continue;
            }
            if !genre.is_empty() && !norm(&x.genre).contains(&genre)
                || !format.is_empty() && norm(&x.format) != format
            {
                continue;
            }
            out.ids.insert(x.id);
        }
        out
    }
}
pub fn combo(ui: &mut Ui, id: &str, i: &mut usize, labels: &[&str]) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(labels[*i])
        .show_ui(ui, |ui| {
            for (n, label) in labels.iter().enumerate() {
                ui.selectable_value(i, n, *label);
            }
        });
}
impl State {
    pub fn allows(&self, id: u64) -> bool {
        self.results.as_ref().is_none_or(|r| r.ids.contains(&id))
    }
    pub fn filters(&mut self, ui: &mut Ui, lib: &mut Library) {
        if self
            .cover_scan
            .as_ref()
            .is_some_and(|rx| !matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)))
        {
            self.cover_scan = None;
            self.revision = u64::MAX;
        }
        let f = &mut self.filter;
        let old = f.clone();
        ui.horizontal_wrapped(|ui| {
            ui.menu_button(t("cat.filter"), |ui| {
                ui.horizontal(|ui| {
                    combo(
                        ui,
                        "quality",
                        &mut f.quality,
                        &[t("tracks.filter_all"), "Hi-Res", "Lossless", "Lossy", "DSD"],
                    );
                    combo(
                        ui,
                        "cover",
                        &mut f.cover,
                        &[t("tracks.filter_all"), t("cat.cover"), t("cat.nocover")],
                    );
                });
                egui::Grid::new("facets").show(ui, |ui| {
                    for (key, value) in [
                        ("browse.format", &mut f.format),
                        ("browse.genre", &mut f.genre),
                    ] {
                        ui.label(t(key));
                        ui.text_edit_singleline(value);
                        ui.end_row();
                    }
                    ui.label(t("browse.rate"));
                    ui.add(
                        egui::DragValue::new(&mut f.rate)
                            .prefix("≥ ")
                            .suffix(" Hz")
                            .speed(100),
                    );
                    ui.end_row();
                    ui.label(t("browse.depth"));
                    ui.add(egui::DragValue::new(&mut f.bits).prefix("≥ "));
                    ui.end_row();
                    ui.label(t("browse.year"));
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut f.min).prefix("≥ "));
                        ui.add(egui::DragValue::new(&mut f.max).prefix("≤ "));
                    });
                    ui.end_row();
                    ui.label("★");
                    ui.add(
                        egui::DragValue::new(&mut f.rating)
                            .range(0..=5)
                            .prefix("≥ "),
                    );
                    ui.end_row();
                    ui.label(t("cat.added"));
                    ui.horizontal(|ui| {
                        for d in [0, 1, 7, 30, 90, 365] {
                            ui.selectable_value(
                                &mut f.days,
                                d,
                                if d == 0 { "—".into() } else { d.to_string() },
                            );
                        }
                    });
                    ui.end_row();
                });
            });
            if f.cover != 0 {
                if self.cover_scan.is_some() {
                    ui.spinner();
                } else if ui.button(t("cat.inspect")).clicked() {
                    let files: Vec<_> = lib
                        .tracks
                        .iter()
                        .filter_map(|x| Some((x.id, x.path.clone()?)))
                        .collect();
                    let ctx = ui.ctx().clone();
                    let (tx, rx) = std::sync::mpsc::channel();
                    self.cover_scan = Some(rx);
                    std::thread::spawn(move || {
                        let mut count = 0;
                        for (id, path) in files {
                            if crate::storage::has_cached_cover(id) {
                                continue;
                            }
                            if let Some(art) = crate::model::load_embedded_cover(&path) {
                                crate::storage::cache_if_absent(id, &art);
                                count += 1;
                            }
                        }
                        let _ = tx.send(count);
                        ctx.request_repaint();
                    });
                }
            }
            let last = f.mode;
            combo(
                ui,
                "mode",
                &mut f.mode,
                &[t("tracks.filter_all"), t("cat.dupes"), t("cat.missing")],
            );
            if f.mode == 2 {
                if last != 2 {
                    f.missing = [true; 4];
                }
                for (b, key) in f.missing.iter_mut().zip([
                    "cat.title",
                    "browse.artist",
                    "browse.album",
                    "browse.year",
                ]) {
                    ui.checkbox(b, t(key));
                }
            }
            if *f != Filter::default() || self.results.is_some() {
                if ui.button(t("cat.reset")).clicked() {
                    *f = Filter::default();
                }
                if let Some(r) = &self.results {
                    ui.label(r.ids.len().to_string());
                }
            }
        });
        let revision = lib
            .catalog_revision
            .wrapping_mul(100000000)
            .wrapping_add(if f.days == 0 { 0 } else { unix_time() / 60 });
        if *f != old || self.revision != revision {
            self.revision = revision;
            self.results = (*f != Filter::default()).then(|| Arc::new(f.run(lib)));
            lib.group_page = None;
        }
    }
}

const FIELDS: [&str; 20] = [
    "cat.title",
    "browse.artist",
    "browse.aa",
    "browse.album",
    "browse.genre",
    "browse.composer",
    "browse.performer",
    "browse.tag",
    "browse.format",
    "view.folders.title",
    "cat.year",
    "cat.stars",
    "cat.plays",
    "cat.skips",
    "cat.duration",
    "browse.rate",
    "browse.depth",
    "cat.added",
    "cat.last",
    "common.favorite",
];
fn text(x: &Track, i: usize) -> &str {
    match i {
        0 => &x.title,
        1 => &x.artist,
        2 => x.effective_album_artist(),
        3 => &x.album,
        4 => &x.genre,
        5 => &x.composer,
        6 => &x.performer,
        7 => &x.grouping,
        8 => &x.format,
        _ => x
            .path
            .as_ref()
            .and_then(|p| p.parent()?.to_str())
            .unwrap_or(""),
    }
}
fn num(x: &Track, i: usize, now: u64) -> Option<u64> {
    Some(match i {
        10 if x.year == 0 => return None,
        10 => x.year.into(),
        11 => x.rating.into(),
        12 => x.play_count.into(),
        13 => x.skip_count.into(),
        14 => x.duration as u64,
        15 => x.sample_rate.into(),
        16 => x.bit_depth.into(),
        17 if x.date_added == 0 => return None,
        17 => now.saturating_sub(x.date_added) / 86400,
        18 => now.saturating_sub(x.last_played?) / 86400,
        _ => x.favorite.into(),
    })
}
#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Rule {
    field: usize,
    op: usize,
    value: String,
}
#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct List {
    pub name: String,
    any: bool,
    rules: Vec<Rule>,
    sort: usize,
    order: usize,
    limit: usize,
}
impl Rule {
    fn valid(&self) -> bool {
        self.field < FIELDS.len()
            && self.op < 10
            && (matches!(self.op, 4 | 5)
                || (!self.value.trim().is_empty()
                    && (self.field < 10
                        || self.op < 4 && self.value.trim().parse::<u64>().is_ok())))
    }
    fn matches(&self, x: &Track, now: u64) -> bool {
        let i = self.field;
        if i >= 10 {
            let n = num(x, i, now);
            if self.op == 4 {
                return n.is_none();
            }
            if self.op == 5 {
                return n.is_some();
            }
            let Some(n) = n else { return false };
            let Ok(v) = self.value.trim().parse::<u64>() else {
                return false;
            };
            return match self.op {
                0 => n == v,
                1 => n != v,
                2 => n > v,
                3 => n < v,
                _ => false,
            };
        }
        let s = norm(text(x, i));
        let v = &self.value;
        match self.op {
            0 => s == *v,
            1 => s != *v,
            2 => s > *v,
            3 => s < *v,
            4 => s.is_empty(),
            5 => !s.is_empty(),
            6 => s.contains(v),
            7 => !s.contains(v),
            8 => s.starts_with(v),
            9 => s.ends_with(v),
            _ => false,
        }
    }
}
impl List {
    fn evaluate(&self, lib: &Library) -> Vec<u64> {
        if self.rules.is_empty() || !self.rules.iter().all(Rule::valid) {
            return vec![];
        }
        let mut rules = self.rules.clone();
        for r in &mut rules {
            r.value = norm(&r.value)
        }
        let now = unix_time();
        let mut items: Vec<_> = lib
            .tracks
            .iter()
            .filter(|x| {
                if self.any {
                    rules.iter().any(|r| r.matches(x, now))
                } else {
                    rules.iter().all(|r| r.matches(x, now))
                }
            })
            .collect();
        let i = self.sort;
        if self.order == 2 {
            use std::hash::{BuildHasher, RandomState};
            let seed = RandomState::new();
            items.sort_by_cached_key(|x| seed.hash_one(x.id));
        } else {
            if i < 10 {
                items.sort_by_cached_key(|x| norm(text(x, i)))
            } else {
                items.sort_by_key(|x| num(x, i, now))
            }
            if self.order == 1 {
                items.reverse()
            }
        }
        if self.limit > 0 {
            items.truncate(self.limit)
        }
        items.iter().map(|x| x.id).collect()
    }
}

impl crate::app::ShoalApp {
    pub(crate) fn custom_lists(&mut self, ui: &mut Ui) -> bool {
        let state = &mut self.catalog;
        let lists = &mut self.library.user_lists;
        let mut save = false;
        ui.horizontal_wrapped(|ui| {
            if ui.button(format!("＋ {}", t("cat.smart"))).clicked() {
                state.draft = List {
                    rules: vec![Rule::default()],
                    ..Default::default()
                };
                state.index = None;
                state.editor = true;
            }
            for (i, item) in lists.iter().enumerate() {
                if ui
                    .selectable_label(state.index == Some(i), &item.name)
                    .clicked()
                {
                    state.draft = item.clone();
                    state.index = Some(i);
                    state.editor = false;
                }
            }
        });
        if !state.editor && state.index.is_none() {
            return false;
        }
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            close = ui.button(t("common.close")).clicked();
            if !state.editor && ui.button(t("browse.edit")).clicked() {
                state.editor = true
            }
            if state.editor && ui.button(t("common.cancel")).clicked() {
                if let Some(i) = state.index {
                    state.draft = lists[i].clone();
                    state.editor = false;
                } else {
                    close = true
                }
            }
        });
        if close {
            state.index = None;
            state.editor = false;
            state.smart = None;
            return true;
        }
        let d = &mut state.draft;
        let labels = FIELDS.map(t);
        let mut remove = false;
        if state.editor {
            egui::ScrollArea::vertical()
                .id_salt("rules")
                .max_height(225.)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut d.name)
                                .hint_text(t("browse.name"))
                                .char_limit(64),
                        );
                        ui.selectable_value(&mut d.any, false, t("cat.all"));
                        ui.selectable_value(&mut d.any, true, t("cat.any"));
                        if ui.button("＋").clicked() {
                            d.rules.push(Rule::default());
                        }
                    });
                    let mut drop = None;
                    for (i, r) in d.rules.iter_mut().enumerate() {
                        ui.push_id(i, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                r.field = r.field.min(labels.len() - 1);
                                combo(ui, "field", &mut r.field, &labels);
                                let ops = [
                                    "=",
                                    "≠",
                                    ">",
                                    "<",
                                    "∅",
                                    "≠ ∅",
                                    t("cat.contains"),
                                    t("cat.excludes"),
                                    t("cat.starts"),
                                    t("cat.ends"),
                                ];
                                let ops = if r.field >= 10 { &ops[..6] } else { &ops[..] };
                                if r.op >= ops.len() {
                                    r.op = 0
                                }
                                combo(ui, "op", &mut r.op, ops);
                                if !matches!(r.op, 4 | 5) {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut r.value)
                                            .desired_width(135.),
                                    );
                                }
                                if r.field == 19 {
                                    ui.label("0 / 1");
                                }
                                if ui.button("×").clicked() {
                                    drop = Some(i)
                                }
                            })
                        });
                    }
                    if let Some(i) = drop {
                        d.rules.remove(i);
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.label(t("cat.sort"));
                        d.sort = d.sort.min(labels.len() - 1);
                        combo(ui, "sort", &mut d.sort, &labels);
                        d.order = d.order.min(2);
                        combo(ui, "order", &mut d.order, &["↑", "↓", t("common.shuffle")]);
                        ui.label(t("cat.limit"));
                        ui.add(egui::DragValue::new(&mut d.limit).range(0..=1_000_000));
                    });
                    let name = norm(&d.name);
                    let distinct = !lists
                        .iter()
                        .enumerate()
                        .any(|(i, x)| Some(i) != state.index && norm(&x.name) == name);
                    if !distinct {
                        ui.label(t("cat.duplicate_name"));
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                distinct
                                    && !name.is_empty()
                                    && !d.rules.is_empty()
                                    && d.rules.iter().all(Rule::valid),
                                egui::Button::new(t(if state.index.is_some() {
                                    "browse.update"
                                } else {
                                    "browse.save"
                                })),
                            )
                            .clicked()
                        {
                            if let Some(i) = state.index {
                                lists[i] = d.clone()
                            } else {
                                state.index = Some(lists.len());
                                lists.push(d.clone());
                            }
                            state.editor = false;
                            save = true;
                        }
                        if let Some(i) = state.index {
                            if ui.button(t("browse.delete")).clicked() {
                                lists.remove(i);
                                remove = true;
                                save = true;
                            }
                        }
                    });
                });
        }
        if remove {
            state.editor = false;
            state.index = None;
            self.persist_library();
            return true;
        }
        let version = self
            .library
            .catalog_revision
            .wrapping_mul(100000000)
            .wrapping_add(if d.rules.iter().any(|r| matches!(r.field, 17 | 18)) {
                unix_time() / 60
            } else {
                0
            });
        if !state
            .smart
            .as_ref()
            .is_some_and(|(v, l, _)| *v == version && l == d)
        {
            state.smart = Some((version, d.clone(), d.evaluate(&self.library)));
        }
        let ids = state.smart.as_ref().unwrap().2.clone();
        if save {
            self.persist_library();
        }
        ui.horizontal(|ui| {
            ui.label(ids.len().to_string());
            if !ids.is_empty() && ui.button(t("collection.play")).clicked() {
                self.play_collection(&ids);
            }
        });
        egui::ScrollArea::vertical()
            .id_salt("smart_results")
            .show(ui, |ui| self.track_table(ui, &ids));
        true
    }
}

impl State {
    pub fn show_duplicates(&self, ui: &mut Ui, lib: &Library, ids: &[u64]) -> Option<u64> {
        if self.filter.mode != 1 {
            return None;
        }
        let result = self.results.as_ref()?;
        let included: HashSet<_> = ids.iter().copied().collect();
        let mut remove = None;
        for group in &result.duplicates {
            let Some(first) = group
                .iter()
                .find(|id| included.contains(id))
                .and_then(|id| lib.track(*id))
            else {
                continue;
            };
            ui.push_id(first.id, |ui| {
                ui.collapsing(
                    format!("{} · {} × {}", first.artist, first.title, group.len()),
                    |ui| {
                        for id in group {
                            if let Some(x) = lib.track(*id) {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(format!(
                                        "{} · {} Hz · {} bit · {} kbps · {:.1} s",
                                        x.format,
                                        x.sample_rate,
                                        x.bit_depth,
                                        x.bitrate_kbps,
                                        x.duration
                                    ));
                                    if let Some(p) = &x.path {
                                        if ui.link(p.display().to_string()).clicked() {
                                            if let Some(parent) = p.parent() {
                                                let _ = crate::diagnostics::open_in_file_manager(
                                                    parent,
                                                );
                                            }
                                        }
                                    }
                                    if ui.button(t("cat.remove")).clicked() {
                                        remove = Some(*id);
                                    }
                                });
                            }
                        }
                    },
                )
            });
        }
        remove
    }
}

impl crate::app::ShoalApp {
    pub(crate) fn draw_catalog_prompt(&mut self, ctx: &egui::Context) {
        let Some((mut ids, mut name)) = self.catalog.prompt.take() else {
            return;
        };
        let mut accept = false;
        let mut cancel = false;
        egui::Window::new(t(if name.is_some() {
            "collection.new"
        } else {
            "cat.remove"
        }))
        .collapsible(false)
        .show(ctx, |ui| {
            ids.retain(|id| self.library.track(*id).is_some());
            ui.label(
                crate::i18n::t("view.tracks.title").to_owned() + " · " + &ids.len().to_string(),
            );
            let mut valid = !ids.is_empty();
            if let Some(text) = &mut name {
                ui.text_edit_singleline(text);
                if self
                    .library
                    .playlists
                    .iter()
                    .any(|p| norm(&p.name) == norm(text))
                {
                    ui.label(t("cat.duplicate_name"));
                    valid = false;
                }
                valid &= !text.trim().is_empty();
            } else {
                egui::ScrollArea::vertical().max_height(160.).show_rows(
                    ui,
                    20.,
                    ids.len(),
                    |ui, range| {
                        for i in range {
                            if let Some(x) = self.library.track(ids[i]) {
                                ui.label(format!("{} · {}", x.artist, x.title));
                            }
                        }
                    },
                );
            }
            ui.horizontal(|ui| {
                accept = ui
                    .add_enabled(valid, egui::Button::new(t("cat.confirm")))
                    .clicked();
                cancel = ui.button(t("common.cancel")).clicked();
            });
        });
        if accept {
            if let Some(name) = name {
                self.library.playlists.push(crate::model::Playlist {
                    name: name.trim().to_owned(),
                    description: String::new(),
                    seed: ids[0] as u32,
                    track_ids: ids,
                });
                self.persist_library();
            } else {
                self.remove_many(&ids)
            }
        } else if !cancel {
            self.catalog.prompt = Some((ids, name));
        }
    }
}
