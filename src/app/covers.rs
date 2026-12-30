//! Bounded decoded-cover and GPU-texture cache with LRU eviction.
//!
//! Large libraries can reference thousands of albums; keeping every decoded
//! RGBA image and every texture uploaded to egui would grow without bound.
//! Both layers are capped by bytes and only thumbnails for visible rows are
//! requested by the views.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use egui::{Context, TextureHandle, TextureId, TextureOptions};

use crate::model::{CoverArt, Track};
use crate::storage;

pub(crate) const DEFAULT_COVER_SIDE: u32 = 384;
const DECODED_BUDGET_BYTES: usize = 32 * 1024 * 1024;
const TEXTURE_BUDGET_BYTES: usize = 48 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct CoverKey {
    id: u64,
    side: u32,
}

struct Entry<T> {
    value: T,
    bytes: usize,
    used: u64,
}

pub(crate) struct CoverCache {
    decoded: HashMap<CoverKey, Entry<CoverArt>>,
    textures: HashMap<CoverKey, Entry<TextureHandle>>,
    misses: HashSet<u64>,
    clock: u64,
    decoded_bytes: usize,
    texture_bytes: usize,
    decoded_budget: usize,
    texture_budget: usize,
}

impl Default for CoverCache {
    fn default() -> Self {
        Self::new()
    }
}

impl CoverCache {
    pub(crate) fn new() -> Self {
        Self::with_budgets(DECODED_BUDGET_BYTES, TEXTURE_BUDGET_BYTES)
    }

    pub(crate) fn with_budgets(decoded_budget: usize, texture_budget: usize) -> Self {
        Self {
            decoded: HashMap::new(),
            textures: HashMap::new(),
            misses: HashSet::new(),
            clock: 0,
            decoded_bytes: 0,
            texture_bytes: 0,
            decoded_budget,
            texture_budget,
        }
    }

    #[cfg(test)]
    pub(crate) fn decoded_bytes(&self) -> usize {
        self.decoded_bytes
    }

    #[cfg(test)]
    pub(crate) fn texture_bytes(&self) -> usize {
        self.texture_bytes
    }

    #[cfg(test)]
    pub(crate) fn decoded_len(&self) -> usize {
        self.decoded.len()
    }

    #[cfg(test)]
    pub(crate) fn texture_len(&self) -> usize {
        self.textures.len()
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    pub(crate) fn remove(&mut self, id: u64) {
        let keys: Vec<CoverKey> = self
            .decoded
            .keys()
            .chain(self.textures.keys())
            .filter(|key| key.id == id)
            .copied()
            .collect();
        for key in keys {
            if let Some(entry) = self.decoded.remove(&key) {
                self.decoded_bytes = self.decoded_bytes.saturating_sub(entry.bytes);
            }
            if let Some(entry) = self.textures.remove(&key) {
                self.texture_bytes = self.texture_bytes.saturating_sub(entry.bytes);
            }
        }
        self.misses.remove(&id);
    }

    fn insert_decoded(&mut self, key: CoverKey, art: CoverArt) {
        let bytes = art.rgba.len();
        let used = self.tick();
        if let Some(old) = self.decoded.insert(
            key,
            Entry {
                value: art,
                bytes,
                used,
            },
        ) {
            self.decoded_bytes = self.decoded_bytes.saturating_sub(old.bytes);
        }
        self.decoded_bytes = self.decoded_bytes.saturating_add(bytes);
        while self.decoded_bytes > self.decoded_budget && self.decoded.len() > 1 {
            let victim = self
                .decoded
                .iter()
                .filter(|(candidate, _)| **candidate != key)
                .min_by_key(|(_, entry)| entry.used)
                .map(|(candidate, _)| *candidate);
            let Some(victim) = victim else { break };
            if let Some(entry) = self.decoded.remove(&victim) {
                self.decoded_bytes = self.decoded_bytes.saturating_sub(entry.bytes);
            }
        }
    }

    fn insert_texture(&mut self, key: CoverKey, handle: TextureHandle, bytes: usize) {
        let used = self.tick();
        if let Some(old) = self.textures.insert(
            key,
            Entry {
                value: handle,
                bytes,
                used,
            },
        ) {
            self.texture_bytes = self.texture_bytes.saturating_sub(old.bytes);
        }
        self.texture_bytes = self.texture_bytes.saturating_add(bytes);
        while self.texture_bytes > self.texture_budget && self.textures.len() > 1 {
            let victim = self
                .textures
                .iter()
                .filter(|(candidate, _)| **candidate != key)
                .min_by_key(|(_, entry)| entry.used)
                .map(|(candidate, _)| *candidate);
            let Some(victim) = victim else { break };
            if let Some(entry) = self.textures.remove(&victim) {
                self.texture_bytes = self.texture_bytes.saturating_sub(entry.bytes);
            }
        }
    }

    fn thumbnail(track: &Track, side: u32) -> Option<CoverArt> {
        let side = side.clamp(1, 2048);
        let source = if let Some(art) = track.art.clone() {
            art
        } else if let Some(art) = storage::load_cached_cover(track.id) {
            art
        } else {
            let path = track.path.as_deref()?;
            let art = crate::model::load_embedded_cover(path)?;
            storage::save_cached_cover(track.id, &art);
            art
        };
        let [width, height] = source.size;
        if width == 0 || height == 0 || source.rgba.len() != width.saturating_mul(height) * 4 {
            return None;
        }
        if width <= side as usize && height <= side as usize {
            return Some(source);
        }
        let image =
            image::RgbaImage::from_raw(width as u32, height as u32, source.rgba.as_ref().clone())?;
        let scale = side as f64 / width.max(height) as f64;
        let nw = ((width as f64 * scale).round() as u32).max(1);
        let nh = ((height as f64 * scale).round() as u32).max(1);
        let resized =
            image::imageops::resize(&image, nw, nh, image::imageops::FilterType::Triangle);
        Some(CoverArt {
            rgba: Arc::new(resized.into_raw()),
            size: [nw as usize, nh as usize],
        })
    }

    pub(crate) fn texture(&mut self, ctx: &Context, track: &Track, side: u32) -> Option<TextureId> {
        let key = CoverKey {
            id: track.id,
            side: side.clamp(1, 2048),
        };
        let used = self.tick();
        if let Some(entry) = self.textures.get_mut(&key) {
            entry.used = used;
            if let Some(decoded) = self.decoded.get_mut(&key) {
                decoded.used = used;
            }
            return Some(entry.value.id());
        }
        if self.misses.contains(&track.id) {
            return None;
        }
        let used = self.tick();
        let art = if let Some(entry) = self.decoded.get_mut(&key) {
            entry.used = used;
            entry.value.clone()
        } else {
            let Some(art) = Self::thumbnail(track, key.side) else {
                self.misses.insert(track.id);
                return None;
            };
            self.insert_decoded(key, art.clone());
            art
        };
        let bytes = art.rgba.len();
        let image = egui::ColorImage::from_rgba_unmultiplied(art.size, &art.rgba);
        let handle = ctx.load_texture(
            format!("shoal_cover_{}_{}", track.id, key.side),
            image,
            TextureOptions::LINEAR,
        );
        let id = handle.id();
        self.insert_texture(key, handle, bytes);
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Track;

    fn cover_track(id: u64, side: usize) -> Track {
        let rgba = vec![(id as u8).wrapping_mul(17); side * side * 4];
        Track {
            id,
            title: format!("Cover {id}"),
            artist: "Artist".into(),
            album: "Album".into(),
            genre: String::new(),
            year: 0,
            track_no: 0,
            duration: 1.0,
            sample_rate: 48_000,
            bit_depth: 16,
            channels: 2,
            format: "FLAC".into(),
            lossless: Some(true),
            bitrate_kbps: 0,
            path: None,
            art: Some(CoverArt {
                rgba: Arc::new(rgba),
                size: [side, side],
            }),
            is_demo: false,
            favorite: false,
            color_seed: 1,
            loudness_lufs: None,
            peak_level: None,
            file_size: 0,
            file_mtime_secs: 0,
            file_mtime_nanos: 0,
        }
    }

    #[test]
    fn decoded_and_texture_caches_evict_by_bytes_with_lru_order() {
        // 4×4 RGBA = 64 bytes per thumbnail. Budget fits two entries.
        let ctx = Context::default();
        let mut cache = CoverCache::with_budgets(128, 128);
        let a = cover_track(1, 4);
        let b = cover_track(2, 4);
        let c = cover_track(3, 4);
        assert!(cache.texture(&ctx, &a, 4).is_some());
        assert!(cache.texture(&ctx, &b, 4).is_some());
        assert_eq!(cache.decoded_len(), 2);
        assert_eq!(cache.texture_len(), 2);
        assert_eq!(cache.decoded_bytes(), 128);
        assert_eq!(cache.texture_bytes(), 128);
        // Touch A so B becomes the least recently used.
        assert!(cache.texture(&ctx, &a, 4).is_some());
        assert!(cache.texture(&ctx, &c, 4).is_some());
        assert_eq!(cache.decoded_len(), 2);
        assert_eq!(cache.texture_len(), 2);
        assert!(cache.decoded_bytes() <= 128);
        assert!(cache.texture_bytes() <= 128);
        // A and C remain; B was evicted and reloads cleanly.
        assert!(cache.decoded.contains_key(&CoverKey { id: 1, side: 4 }));
        assert!(cache.decoded.contains_key(&CoverKey { id: 3, side: 4 }));
        assert!(!cache.decoded.contains_key(&CoverKey { id: 2, side: 4 }));
        assert!(cache.texture(&ctx, &b, 4).is_some());
        assert!(cache.decoded_bytes() <= 128);
        assert!(cache.texture_bytes() <= 128);
    }

    #[test]
    fn oversized_single_entry_is_kept_but_bounded() {
        let ctx = Context::default();
        let mut cache = CoverCache::with_budgets(16, 16);
        let huge = cover_track(9, 8); // 256 bytes
        assert!(cache.texture(&ctx, &huge, 8).is_some());
        assert_eq!(cache.decoded_len(), 1);
        assert_eq!(cache.texture_len(), 1);
        assert_eq!(cache.decoded_bytes(), 256);
        assert_eq!(cache.texture_bytes(), 256);
    }

    #[test]
    fn different_sizes_are_cached_separately_and_remove_drops_all_sizes() {
        let ctx = Context::default();
        let mut cache = CoverCache::with_budgets(1024 * 1024, 1024 * 1024);
        let track = cover_track(5, 64);
        let small = cache.texture(&ctx, &track, 16).expect("small thumb");
        let large = cache.texture(&ctx, &track, 384).expect("large thumb");
        assert_ne!(small, large);
        assert_eq!(cache.decoded_len(), 2);
        cache.remove(5);
        assert_eq!(cache.decoded_len(), 0);
        assert_eq!(cache.texture_len(), 0);
        assert_eq!(cache.decoded_bytes(), 0);
        assert_eq!(cache.texture_bytes(), 0);
    }
}
