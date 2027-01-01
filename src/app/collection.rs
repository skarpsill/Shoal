use super::*;

#[derive(Default)]
pub(super) struct Listening {
    id: Option<u64>,
    position: f64,
    heard: f64,
    seeking: bool,
}
impl Listening {
    pub(super) fn align(&mut self, id: u64, pos: f64) {
        if self.id != Some(id) {
            *self = Self {
                id: Some(id),
                ..Default::default()
            };
        }
        self.position = pos;
        self.seeking = false;
    }
    pub(super) fn seek(&mut self, pos: f64) {
        self.position = pos;
        self.seeking = true;
    }
    // A seek is asynchronous. Ignore stale positions until the engine reaches the target.
    pub(super) fn advance(&mut self, id: u64, pos: f64) -> bool {
        if !pos.is_finite() {
            return false;
        }
        if self.id != Some(id) {
            self.align(id, 0.);
        }
        if self.seeking && (pos - self.position).abs() > 1. {
            return false;
        }
        self.seeking = false;
        let delta = pos - self.position;
        self.position = pos;
        if delta <= 0. {
            return false;
        }
        let first = self.heard == 0.;
        self.heard += delta;
        first
    }
    fn skipped(&self, duration: f64) -> bool {
        self.heard > 5. && self.heard < duration * 0.5
    }
}
impl ShoalApp {
    pub(super) fn manual_transition(&mut self) {
        if let Some(id) = self.current_id {
            if self.listening.id == Some(id)
                && self
                    .library
                    .track(id)
                    .is_some_and(|t| self.listening.skipped(t.duration))
            {
                self.library.record_skip(id);
            }
        }
        self.listening = Default::default();
    }
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub(crate) enum Collection {
    #[default]
    All,
    Added,
    Recent,
    Most,
    Unplayed,
    Rated,
}
impl Collection {
    pub(crate) const LIST: [Self; 6] = [
        Self::All,
        Self::Added,
        Self::Recent,
        Self::Most,
        Self::Unplayed,
        Self::Rated,
    ];
    pub(crate) fn label(self) -> &'static str {
        crate::i18n::t(match self {
            Self::All => "tracks.filter_all",
            Self::Added => "playlists.system_recent_name",
            Self::Recent => "collection.recent",
            Self::Most => "collection.most",
            Self::Unplayed => "collection.unplayed",
            Self::Rated => "collection.rated",
        })
    }
    pub(crate) fn apply(self, lib: &Library, ids: &mut Vec<u64>) {
        use std::cmp::Reverse;
        if self == Self::All {
            return;
        }
        ids.retain(|&id| {
            lib.track(id).is_some_and(|t| match self {
                Self::Added => t.date_added > 0,
                Self::Recent => t.last_played.is_some(),
                Self::Most => t.play_count > 0,
                Self::Unplayed => t.play_count == 0,
                Self::Rated => t.rating >= 4,
                Self::All => true,
            })
        });
        if self != Self::Unplayed {
            ids.sort_by_cached_key(|&id| {
                let t = lib.track(id).unwrap();
                Reverse(match self {
                    Self::Added => t.date_added,
                    Self::Recent => t.last_played.unwrap_or_default(),
                    Self::Most => t.play_count as u64,
                    Self::Rated => t.rating as u64,
                    _ => 0,
                })
            });
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Sort {
    Title,
    Album,
    Format,
    Quality,
    Duration,
}
#[derive(Default)]
pub(crate) struct TrackTools {
    pub collection: Collection,
    pub selected: HashSet<u64>,
    pub anchor: Option<u64>,
    pub sort: Option<(Sort, bool)>,
    pub format: String,
}
impl TrackTools {
    pub fn select(&mut self, ids: &[u64], id: u64, toggle: bool, range: bool) {
        if !toggle {
            self.selected.clear();
        }
        if range {
            if let (Some(a), Some(b)) = (
                ids.iter().position(|x| Some(*x) == self.anchor),
                ids.iter().position(|x| *x == id),
            ) {
                self.selected.extend(&ids[a.min(b)..=a.max(b)]);
                return;
            }
        }
        if !self.selected.insert(id) {
            self.selected.remove(&id);
        }
        self.anchor = Some(id);
    }
    pub fn cycle(&mut self, key: Sort) {
        self.sort = match self.sort {
            Some((s, false)) if s == key => Some((key, true)),
            Some((s, true)) if s == key => None,
            _ => Some((key, false)),
        };
    }
    pub fn apply(&mut self, lib: &Library, ids: &mut Vec<u64>) {
        if !self.format.is_empty() {
            ids.retain(|&id| lib.track(id).is_some_and(|t| t.format == self.format));
        }
        self.collection.apply(lib, ids);
        self.sort_only(lib, ids);
        if !self.selected.is_empty() {
            let visible: HashSet<_> = ids.iter().copied().collect();
            self.selected.retain(|id| visible.contains(id));
            self.anchor = self.anchor.filter(|id| visible.contains(id));
        }
    }
    pub fn sort_only(&self, lib: &Library, ids: &mut [u64]) {
        if let Some((sort, desc)) = self.sort {
            let get = |id: &u64| lib.track(*id).unwrap();
            match sort {
                Sort::Title => ids.sort_by_cached_key(|id| get(id).title.to_lowercase()),
                Sort::Album => ids.sort_by_cached_key(|id| {
                    let t = get(id);
                    (t.album.to_lowercase(), t.disc_no, t.track_no)
                }),
                Sort::Format => ids.sort_by_cached_key(|id| get(id).format.clone()),
                Sort::Quality => {
                    ids.sort_by_cached_key(|id| (get(id).sample_rate, get(id).bit_depth))
                }
                Sort::Duration => ids.sort_by(|a, b| get(a).duration.total_cmp(&get(b).duration)),
            }
            if desc {
                ids.reverse();
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn listening_seek_resume_gapless_and_skip_threshold() {
        let mut l = Listening::default();
        l.align(1, 20.);
        assert!(!l.advance(1, 20.));
        assert!(l.advance(1, 25.));
        assert!(!l.skipped(60.));
        l.seek(41.);
        assert!(!l.advance(1, 25.));
        assert!(!l.advance(1, 41.));
        l.align(1, 41.);
        assert!(!l.advance(1, 42.));
        assert!(l.skipped(60.));
        assert!(!l.skipped(12.));
        assert!(l.advance(2, 0.1));
        assert!(!l.advance(2, 0.2));
        assert!(!l.skipped(60.));
    }
    #[test]
    fn collection_selection_filter_and_sort() {
        let mut lib = Library::default();
        for id in 1..=4 {
            lib.tracks.push(Track {
                id,
                title: format!("{}", 5 - id),
                rating: id as u8,
                play_count: (id % 2) as u32,
                last_played: (id % 2 == 1).then_some(id),
                ..Default::default()
            });
        }
        let mut ids = vec![1, 2, 3, 4];
        let mut tools = TrackTools::default();
        tools.select(&ids, 2, false, false);
        tools.select(&ids, 4, false, true);
        tools.select(&ids, 3, true, false);
        assert_eq!(tools.selected, HashSet::from([2, 4]));
        tools.cycle(Sort::Title);
        tools.apply(&lib, &mut ids);
        assert_eq!(ids, [4, 3, 2, 1]);
        tools.cycle(Sort::Title);
        tools.apply(&lib, &mut ids);
        assert_eq!(ids, [1, 2, 3, 4]);
        tools.cycle(Sort::Title);
        tools.collection = Collection::Rated;
        tools.apply(&lib, &mut ids);
        assert_eq!(ids, [4]);
        assert_eq!(tools.selected, HashSet::from([4]));
        let mut ids = vec![1, 2, 3, 4];
        Collection::Recent.apply(&lib, &mut ids);
        assert_eq!(ids, [3, 1]);
    }
}
