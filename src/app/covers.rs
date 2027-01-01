//! Bounded decoded-cover and GPU-texture cache with LRU eviction.
//!
//! Large libraries can reference thousands of albums; keeping every decoded
//! RGBA image and every texture uploaded to egui would grow without bound.
//! Both layers are capped by bytes and only thumbnails for visible rows are
//! requested by the views.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;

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

struct CoverJob {
    key: CoverKey,
    token: u64,
    path: PathBuf,
}

struct CoverDone {
    key: CoverKey,
    token: u64,
    art: Option<CoverArt>,
}

fn resize_art(source: &CoverArt, side: u32) -> Option<CoverArt> {
    let side = side.clamp(1, 2048);
    let [width, height] = source.size;
    if width == 0 || height == 0 || source.rgba.len() != width.saturating_mul(height) * 4 {
        return None;
    }
    if width <= side as usize && height <= side as usize {
        return Some(source.clone());
    }
    let image =
        image::RgbaImage::from_raw(width as u32, height as u32, source.rgba.as_ref().clone())?;
    let scale = side as f64 / width.max(height) as f64;
    let nw = ((width as f64 * scale).round() as u32).max(1);
    let nh = ((height as f64 * scale).round() as u32).max(1);
    let resized = image::imageops::resize(&image, nw, nh, image::imageops::FilterType::Triangle);
    Some(CoverArt {
        rgba: Arc::new(resized.into_raw()),
        size: [nw as usize, nh as usize],
    })
}

fn spawn_cover_workers() -> (Vec<Sender<CoverJob>>, Receiver<CoverDone>) {
    let (done_tx, done_rx) = mpsc::channel::<CoverDone>();
    let mut senders = Vec::new();
    for worker in 0..2usize {
        let (job_tx, job_rx) = mpsc::channel::<CoverJob>();
        let done: Sender<CoverDone> = done_tx.clone();
        let _ = thread::Builder::new()
            .name(format!("Shoal cover {worker}"))
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    let art = crate::model::load_embedded_cover(&job.path).and_then(|full| {
                        storage::save_cached_cover(job.key.id, &full);
                        resize_art(&full, job.key.side)
                    });
                    if done
                        .send(CoverDone {
                            key: job.key,
                            token: job.token,
                            art,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
        senders.push(job_tx);
    }
    (senders, done_rx)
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
    pending: HashMap<CoverKey, u64>,
    next_token: u64,
    job_tx: Vec<Sender<CoverJob>>,
    next_worker: usize,
    done_rx: Receiver<CoverDone>,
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
        let (job_tx, done_rx) = spawn_cover_workers();
        Self {
            decoded: HashMap::new(),
            textures: HashMap::new(),
            misses: HashSet::new(),
            pending: HashMap::new(),
            next_token: 1,
            job_tx,
            next_worker: 0,
            done_rx,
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
        self.pending.retain(|key, _| key.id != id);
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

    fn poll_results(&mut self) {
        while let Ok(done) = self.done_rx.try_recv() {
            if self.pending.get(&done.key) != Some(&done.token) {
                continue;
            }
            self.pending.remove(&done.key);
            match done.art {
                Some(art) => {
                    self.misses.remove(&done.key.id);
                    self.insert_decoded(done.key, art);
                }
                None => {
                    self.misses.insert(done.key.id);
                }
            }
        }
    }

    fn request_load(&mut self, key: CoverKey, path: PathBuf) {
        if self.pending.contains_key(&key) || self.pending.len() >= 256 {
            return;
        }
        let token = self.next_token;
        self.next_token = self.next_token.wrapping_add(1);
        self.pending.insert(key, token);
        if self.job_tx.is_empty() {
            return;
        }
        let worker = self.next_worker % self.job_tx.len();
        self.next_worker = self.next_worker.wrapping_add(1);
        let _ = self.job_tx[worker].send(CoverJob { key, token, path });
    }

    pub(crate) fn texture(&mut self, ctx: &Context, track: &Track, side: u32) -> Option<TextureId> {
        self.poll_results();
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
        let art = if let Some(entry) = self.decoded.get_mut(&key) {
            entry.used = used;
            entry.value.clone()
        } else {
            let source = if let Some(art) = track.art.clone() {
                Some(art)
            } else {
                storage::load_cached_cover(track.id)
            };
            if let Some(source) = source {
                let Some(art) = resize_art(&source, key.side) else {
                    self.misses.insert(track.id);
                    return None;
                };
                self.insert_decoded(key, art.clone());
                art
            } else if let Some(path) = track.path.as_ref() {
                // Never touch the audio file from the UI thread: remote/FUSE
                // metadata reads can block indefinitely. Decode off-thread and
                // paint the generated placeholder until it arrives.
                self.request_load(key, path.clone());
                return None;
            } else {
                self.misses.insert(track.id);
                return None;
            }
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
            start_secs: 0.0,
            playlist_path: None,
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
            file_identity: None,
            ..Default::default()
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
    #[test]
    fn missing_cover_load_is_nonblocking_and_marks_miss_after_worker() {
        let ctx = Context::default();
        let mut cache = CoverCache::with_budgets(1024 * 1024, 1024 * 1024);
        let mut track = cover_track(42, 4);
        track.art = None;
        track.path = Some(PathBuf::from("/definitely/missing/shoal_cover_test.flac"));
        let started = std::time::Instant::now();
        assert!(cache.texture(&ctx, &track, 4).is_none());
        assert!(started.elapsed() < std::time::Duration::from_millis(100));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            cache.poll_results();
            if cache.misses.contains(&42) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "worker did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(cache.pending.is_empty());
        assert!(cache.decoded_len() == 0);
    }
}
