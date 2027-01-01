use crate::model::{Library, Track};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Field {
    AlbumArtist,
    Artist,
    Album,
    Disc,
    Genre,
    Year,
    Format,
    Rate,
    Depth,
    Composer,
    Performer,
    Grouping,
    FileType,
    Bitrate,
    AlbumDisc,
    YearAlbum,
    YearAlbumDisc,
}
use Field::*;
pub const FIELDS: [Field; 17] = [
    AlbumArtist,
    Artist,
    Album,
    Disc,
    Genre,
    Year,
    Format,
    Rate,
    Depth,
    Composer,
    Performer,
    Grouping,
    FileType,
    Bitrate,
    AlbumDisc,
    YearAlbum,
    YearAlbumDisc,
];
pub const PRESETS: [&[Field]; 5] = [
    &[AlbumArtist, Album, Disc],
    &[Artist, Album],
    &[Genre, Year, Album],
    &[Format, Rate, Depth],
    &[Year, Album],
];
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Saved {
    pub name: String,
    pub fields: Vec<Field>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub fields: Vec<Field>,
    pub saved: Vec<Saved>,
}
#[derive(Default)]
pub struct Browser {
    pub active: bool,
    pub prefs: Preferences,
    pub path: Vec<(String, String)>,
    pub name: String,
    pub editing: Option<usize>,
}

impl Field {
    pub fn album(self) -> bool {
        matches!(self, Album | AlbumDisc | YearAlbum | YearAlbumDisc)
    }
    fn parts(self, t: &Track) -> (String, String, String) {
        let num = |v: u32| if v == 0 { "—".into() } else { v.to_string() };
        let disc = t.disc_no.max(1);
        let label = match self {
            AlbumArtist => t.effective_album_artist().into(),
            Artist => t.artist.trim().into(),
            Genre => t.genre.trim().into(),
            Album => t.album.trim().into(),
            Disc => disc.to_string(),
            Year => num(t.year.into()),
            Format => t.format.clone(),
            Rate => format!("{} Hz", t.sample_rate),
            Depth => num(t.bit_depth.into()),
            Bitrate => num(t.bitrate_kbps),
            Composer => t.composer.trim().into(),
            Performer => t.performer.trim().into(),
            Grouping => t.grouping.trim().into(),
            FileType => t
                .path
                .as_ref()
                .and_then(|p| p.extension())
                .map(|x| x.to_string_lossy().to_uppercase())
                .unwrap_or_default(),
            AlbumDisc => format!("{} · CD {}", t.album, disc),
            YearAlbum => format!("{} · {}", num(t.year.into()), t.album),
            YearAlbumDisc => format!("{} · {} · CD {}", num(t.year.into()), t.album, disc),
        };
        let key = if self.album() {
            format!("{}|{}", t.album_key(), label.to_lowercase())
        } else {
            label.to_lowercase()
        };
        let tag = match self {
            Artist => &t.sort_artist,
            AlbumArtist => &t.sort_album_artist,
            _ => &t.sort_album,
        };
        let sort = if self.album() || matches!(self, Artist | AlbumArtist) {
            let text = if tag.trim().is_empty() {
                if self.album() {
                    &t.album
                } else {
                    &label
                }
            } else {
                tag
            };
            let text = text.trim().to_lowercase();
            let title = ["the ", "a ", "an "]
                .iter()
                .find_map(|a| text.strip_prefix(a))
                .unwrap_or(&text);
            let year = if matches!(self, YearAlbum | YearAlbumDisc) {
                t.year
            } else {
                0
            };
            let disk = if matches!(self, AlbumDisc | YearAlbumDisc) {
                disc
            } else {
                0
            };
            format!("{year:05}{title}\0{disk:05}")
        } else if matches!(self, Rate | Depth | Year | Bitrate | Disc) {
            format!(
                "{:010}",
                label
                    .split_whitespace()
                    .next()
                    .and_then(|x| x.parse::<u32>().ok())
                    .unwrap_or(u32::MAX)
            )
        } else {
            key.clone()
        };
        (
            key,
            if label.is_empty() {
                "—".into()
            } else {
                label
            },
            sort,
        )
    }
}

#[derive(Debug)]
pub struct Row {
    pub key: String,
    pub label: String,
    sort: String,
    pub ids: Vec<u64>,
}
#[derive(Debug, Default)]
pub struct Page {
    pub rows: Vec<Row>,
    pub ids: Vec<u64>,
}
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Query(pub Vec<Field>, pub Vec<String>, pub String);
impl Query {
    #[cfg(test)]
    pub fn build(&self, lib: &Library) -> Page {
        self.filtered(lib, &Default::default())
    }
    pub fn filtered(&self, lib: &Library, state: &crate::catalog::State) -> Page {
        let mut page = Page::default();
        let mut index = HashMap::new();
        let tokens = crate::model::search_tokens(&self.2);
        for (i, t) in lib.tracks.iter().enumerate() {
            if !state.allows(t.id) || !tokens.is_empty() && !lib.matches_search_at(i, &tokens) {
                continue;
            }
            if self
                .0
                .iter()
                .zip(&self.1)
                .any(|(field, key)| field.parts(t).0 != *key)
            {
                continue;
            }
            if let Some(field) = self.0.get(self.1.len()) {
                let (key, label, sort) = field.parts(t);
                let row = *index.entry(key.clone()).or_insert_with(|| {
                    page.rows.push(Row {
                        key,
                        label,
                        sort,
                        ids: vec![],
                    });
                    page.rows.len() - 1
                });
                page.rows[row].ids.push(t.id);
            } else {
                page.ids.push(t.id);
            }
        }
        page.rows
            .sort_by(|a, b| (&a.sort, &a.key).cmp(&(&b.sort, &b.key)));
        if self.0.iter().take(self.1.len() + 1).any(|x| x.album()) {
            let order = |id: &u64| lib.track(*id).map(|t| (t.disc_no.max(1), t.track_no));
            page.ids.sort_by_key(order);
            for row in &mut page.rows {
                row.ids.sort_by_key(order);
            }
        }
        page
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn groups_separate_albums_and_order_discs() {
        let mut lib = Library::new_demo();
        lib.tracks.truncate(3);
        for (i, t) in lib.tracks.iter_mut().enumerate() {
            t.album_artist = if i == 2 { "Other" } else { "Band" }.into();
            t.album = "Live".into();
            t.disc_no = if i == 0 { 2 } else { 1 };
            t.sample_rate = if i == 0 { 192000 } else { 44100 };
            t.title = format!("songunique{i}");
        }
        let groups = Query(vec![Album], vec![], String::new()).build(&lib);
        assert_eq!(groups.rows.len(), 2);
        let row = groups.rows.iter().find(|r| r.ids.len() == 2).unwrap();
        assert_eq!(row.ids, [lib.tracks[1].id, lib.tracks[0].id]);
        let leaf = Query(vec![Album], vec![row.key.clone()], "songunique0".into()).build(&lib);
        assert_eq!(leaf.ids, [lib.tracks[0].id]);
        let rates = Query(vec![Rate], vec![], String::new()).build(&lib);
        assert_eq!(rates.rows[0].label, "44100 Hz");
    }
    #[test]
    fn saved_groups_roundtrip_and_old_settings_load() {
        let mut s: crate::settings::AppSettings = serde_json::from_str("{}").unwrap();
        assert!(s.grouping.saved.is_empty());
        s.grouping.fields = PRESETS[3].to_vec();
        s.grouping.saved.push(Saved {
            name: "Audio".into(),
            fields: s.grouping.fields.clone(),
        });
        let decoded: crate::settings::AppSettings =
            serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(decoded.grouping.saved[0].fields, PRESETS[3]);
        assert_eq!(decoded.grouping.saved[0].name, "Audio");
    }
}

#[test]
#[ignore = "100k collection benchmark"]
fn grouping_100k() {
    let mut lib = Library::default();
    let mut track = Library::new_demo().tracks.remove(0);
    track.art = None;
    for id in 1..=100000 {
        track.id = id;
        track.album_artist = format!("Artist {}", id % 1000);
        track.album = format!("Album {}", id / 10);
        lib.tracks.push(track.clone());
    }
    for fields in PRESETS {
        let start = std::time::Instant::now();
        let page = Query(fields.to_vec(), vec![], String::new()).build(&lib);
        assert_eq!(page.rows.iter().map(|r| r.ids.len()).sum::<usize>(), 100000);
        eprintln!("100k {:?} {:?}", fields, start.elapsed());
    }
}
