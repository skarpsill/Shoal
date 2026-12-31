//! ALAC in M4A/MP4/CAF: codec detection, exact integer path and gapless trim.
//!
//! The actual ALAC codec is decoded by Symphonia (`symphonia-codec-alac`).
//! This wrapper identifies ALAC by codec id (not by file extension), reads the
//! ALAC magic cookie for true bit depth/rate/channels, applies container
//! gapless metadata (`iTunSMPB`, CAF packet table delay/padding, MP4 `elst`)
//! and delegates the sample stream to `SymphoniaRawSource`.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use symphonia::core::codecs::audio::well_known::CODEC_ID_ALAC;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use super::symphonia::SymphoniaRawSource;
use super::RawSource;

/// Codec/container probe result for M4A/MP4/CAF/ALAC files.
#[derive(Clone, Debug)]
pub(crate) struct CodecProbe {
    pub is_alac: bool,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u8,
    pub duration: f64,
    pub raw_duration: f64,
    pub trim_start: u64,
    pub valid_frames: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
struct AlacCookie {
    frame_length: u32,
    bit_depth: u8,
    channels: u8,
    sample_rate: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GaplessInfo {
    pub delay: u64,
    pub padding: u64,
    pub valid_frames: u64,
}

fn parse_alac_cookie(data: &[u8]) -> Option<AlacCookie> {
    let mut buf = data;
    // CAF/MP4 magic cookie may be wrapped in `frma` and/or `alac` atoms.
    if buf.len() >= 12 && &buf[4..8] == b"frma" {
        buf = &buf[12..];
    }
    if buf.len() >= 12 && &buf[4..8] == b"alac" {
        buf = &buf[12..];
    }
    if buf.len() != 24 && buf.len() != 48 {
        return None;
    }
    let frame_length = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let bit_depth = buf[5];
    let channels = buf[9];
    let sample_rate = u32::from_be_bytes([buf[20], buf[21], buf[22], buf[23]]);
    if bit_depth == 0
        || bit_depth > 32
        || channels == 0
        || channels > 8
        || sample_rate == 0
        || frame_length == 0
    {
        return None;
    }
    Some(AlacCookie {
        frame_length,
        bit_depth,
        channels,
        sample_rate,
    })
}

/// Probe an AAC/ALAC/C AF container track and identify ALAC by codec id.
pub(crate) fn probe_codec(path: &Path) -> Option<CodecProbe> {
    let file = File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut opts = FormatOptions::default();
    opts.prebuild_seek_index = true;
    let format = symphonia::default::get_probe()
        .probe(&hint, mss, opts, MetadataOptions::default())
        .ok()?;
    let track = format.default_track(TrackType::Audio)?;
    let params = track.codec_params.as_ref()?.audio()?;
    let is_alac = params.codec == CODEC_ID_ALAC;
    let sample_rate = params.sample_rate.unwrap_or(0).max(1);
    if !is_alac {
        let duration = track
            .time_base
            .and_then(|tb| track.duration.and_then(|d| tb.calc_duration(d)))
            .map(|t| t.as_secs_f64())
            .or_else(|| track.num_frames.map(|n| n as f64 / sample_rate as f64))
            .unwrap_or(0.0);
        return Some(CodecProbe {
            is_alac: false,
            sample_rate,
            channels: params.channels.as_ref().map(|c| c.count()).unwrap_or(0) as u16,
            bits_per_sample: params.bits_per_sample.unwrap_or(0).min(255) as u8,
            duration,
            raw_duration: duration,
            trim_start: 0,
            valid_frames: None,
        });
    }

    let cookie = params.extra_data.as_deref().and_then(parse_alac_cookie);
    let cookies_rate = cookie.map(|c| c.sample_rate).unwrap_or(sample_rate);
    let channels = cookie
        .map(|c| c.channels as u16)
        .or_else(|| params.channels.as_ref().map(|c| c.count() as u16))
        .unwrap_or(2);
    let bits = cookie
        .map(|c| c.bit_depth)
        .or_else(|| params.bits_per_sample.map(|b| b.min(32) as u8))
        .unwrap_or(32)
        .max(1);
    let raw_frames = track.num_frames;
    let raw_duration = track
        .time_base
        .and_then(|tb| track.duration.and_then(|d| tb.calc_duration(d)))
        .map(|t| t.as_secs_f64())
        .or_else(|| raw_frames.map(|n| n as f64 / cookies_rate as f64))
        .unwrap_or(0.0);

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let is_caf = ext == "caf";
    let mut trim_start = u64::from(track.delay.unwrap_or(0));
    let padding = u64::from(track.padding.unwrap_or(0));
    let mut valid_frames = None;
    if is_caf {
        // CAF packet table exposes valid frames and priming/remainder separately.
        valid_frames = raw_frames;
    } else if let Some(mp4) = parse_mp4_gapless(path, cookies_rate) {
        trim_start = mp4.delay;
        if mp4.valid_frames > 0 {
            valid_frames = Some(mp4.valid_frames);
        } else if let Some(total) = raw_frames {
            let tail = mp4.padding.min(total.saturating_sub(trim_start));
            valid_frames = Some(total.saturating_sub(trim_start).saturating_sub(tail));
        }
    } else if trim_start > 0 || padding > 0 {
        if let Some(total) = raw_frames {
            valid_frames = Some(total.saturating_sub(trim_start.saturating_add(padding)));
        }
    }
    if let Some(total) = raw_frames {
        if let Some(valid) = valid_frames {
            let capped = valid.min(total);
            valid_frames = if capped > 0 { Some(capped) } else { None };
        }
    }
    let duration = if let Some(valid) = valid_frames {
        valid as f64 / cookies_rate as f64
    } else {
        (raw_duration - trim_start as f64 / cookies_rate as f64).max(0.0)
    };
    Some(CodecProbe {
        is_alac: true,
        sample_rate: cookies_rate,
        channels,
        bits_per_sample: bits,
        duration,
        raw_duration,
        trim_start,
        valid_frames,
    })
}

pub(crate) struct AlacRawSource {
    path: PathBuf,
    inner: SymphoniaRawSource,
    sample_rate: u32,
    exact_bits: Option<u8>,
    duration: f64,
    raw_duration: f64,
    trim_start: u64,
    valid_frames: Option<u64>,
    delivered: u64,
    skip_remaining: u64,
    skip_f64: Vec<f64>,
    skip_i32: Vec<i32>,
}

impl AlacRawSource {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let probe = probe_codec(path).ok_or_else(|| "ALAC: контейнер не распознан".to_string())?;
        if !probe.is_alac {
            return Err("ALAC: аудиодорожка не ALAC".into());
        }
        let mut inner = SymphoniaRawSource::open(path, probe.raw_duration, probe.sample_rate)?;
        let mut skip_remaining = 0;
        if probe.trim_start > 0 && !inner.seek_frames(probe.trim_start) {
            skip_remaining = probe.trim_start;
        }
        let exact_bits = if probe.channels <= 2 {
            Some(probe.bits_per_sample)
        } else {
            None
        };
        Ok(Self {
            path: path.to_path_buf(),
            inner,
            sample_rate: probe.sample_rate,
            exact_bits,
            duration: probe.duration,
            raw_duration: probe.raw_duration,
            trim_start: probe.trim_start,
            valid_frames: probe.valid_frames,
            delivered: 0,
            skip_remaining,
            skip_f64: Vec::new(),
            skip_i32: Vec::new(),
        })
    }

    fn allowed(&self, wanted: usize) -> usize {
        let remaining = match self.valid_frames {
            Some(valid) => valid.saturating_sub(self.delivered),
            None => u64::MAX,
        };
        (wanted as u64).min(remaining) as usize
    }

    fn skip_f64(&mut self) {
        while self.skip_remaining > 0 {
            let chunk = (self.skip_remaining as usize).min(512);
            self.skip_f64.clear();
            self.inner.read(&mut self.skip_f64, chunk);
            let frames = self.skip_f64.len() / 2;
            if frames == 0 {
                self.skip_remaining = 0;
                break;
            }
            self.skip_remaining = self.skip_remaining.saturating_sub(frames as u64);
        }
    }

    fn skip_i32(&mut self) {
        while self.skip_remaining > 0 {
            let chunk = (self.skip_remaining as usize).min(512);
            self.skip_i32.clear();
            if !self.inner.read_exact_i32(&mut self.skip_i32, chunk) {
                self.skip_remaining = 0;
                break;
            }
            let frames = self.skip_i32.len() / 2;
            if frames == 0 {
                self.skip_remaining = 0;
                break;
            }
            self.skip_remaining = self.skip_remaining.saturating_sub(frames as u64);
        }
    }
}

impl RawSource for AlacRawSource {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn duration(&self) -> f64 {
        self.duration
    }

    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        if wanted_frames == 0 {
            return;
        }
        let allow = self.allowed(wanted_frames);
        if allow == 0 {
            return;
        }
        self.skip_f64();
        let before = out.len();
        self.inner.read(out, allow);
        let frames = (out.len() - before) / 2;
        self.delivered = self.delivered.saturating_add(frames as u64);
    }

    fn read_exact_i32(&mut self, out: &mut Vec<i32>, wanted_frames: usize) -> bool {
        if self.exact_bits.is_none() {
            return false;
        }
        if wanted_frames == 0 {
            return true;
        }
        let allow = self.allowed(wanted_frames);
        if allow == 0 {
            return true;
        }
        self.skip_i32();
        let before = out.len();
        let ok = self.inner.read_exact_i32(out, allow);
        let frames = (out.len() - before) / 2;
        self.delivered = self.delivered.saturating_add(frames as u64);
        ok
    }

    fn exact_bits(&self) -> Option<u8> {
        self.exact_bits
    }

    fn seek(&mut self, secs: f64) {
        let secs = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
        let mut target = (secs * self.sample_rate as f64).floor() as u64;
        if let Some(valid) = self.valid_frames {
            target = target.min(valid);
        }
        let abs_frame = self.trim_start.saturating_add(target);
        self.delivered = target;
        self.skip_remaining = 0;
        if self.inner.seek_frames(abs_frame) {
            return;
        }
        // Symphonia's CAF demuxer cannot seek once its packet cursor is at EOF
        // (`current_packet_index == packets.len()`), so reopen the container
        // and retry from a fresh cursor before falling back to discard-from-start.
        if let Ok(mut fresh) =
            SymphoniaRawSource::open(&self.path, self.raw_duration, self.sample_rate)
        {
            if fresh.seek_frames(abs_frame) {
                self.inner = fresh;
            } else {
                self.inner = fresh;
                self.skip_remaining = abs_frame;
            }
        }
    }
}

/// Parse the textual value of an `iTunSMPB` freeform tag:
/// `00000000 <delay> <padding> <valid_frames> ...` (all fields in hex).
fn parse_itunsmpb_text(text: &str) -> Option<GaplessInfo> {
    let clean: String = text
        .chars()
        .take_while(|c| *c != '\0')
        .filter(|c| c.is_ascii_hexdigit() || c.is_whitespace())
        .collect();
    let parts: Vec<&str> = clean.split_whitespace().collect();
    if parts.len() < 4 {
        return None;
    }
    let delay = u64::from_str_radix(parts[1], 16).ok()?;
    let padding = u64::from_str_radix(parts[2], 16).ok()?;
    let valid_frames = u64::from_str_radix(parts[3], 16).ok()?;
    Some(GaplessInfo {
        delay,
        padding,
        valid_frames,
    })
}

/// Parse an `iTunSMPB` freeform context (starting at the name bytes):
/// `mean`, `name`, then a `data` atom containing the hex field string.
#[cfg(test)]
pub(crate) fn parse_itunsmpb_context(ctx: &[u8]) -> Option<GaplessInfo> {
    if !ctx.starts_with(b"iTunSMPB") {
        return None;
    }
    let data_at = ctx
        .windows(4)
        .position(|w| w == b"data")
        .filter(|pos| *pos >= 7 && *pos + 16 <= ctx.len())?;
    let value_start = data_at + 12;
    if value_start >= ctx.len() {
        return None;
    }
    let text = String::from_utf8_lossy(&ctx[value_start..]);
    parse_itunsmpb_text(&text)
}

#[derive(Clone, Copy, Debug)]
struct Mp4Box {
    typ: [u8; 4],
    start: u64,
    payload_start: u64,
    payload_len: u64,
}

impl Mp4Box {
    fn end(&self) -> u64 {
        self.payload_start + self.payload_len
    }
}

fn read_mp4_box(file: &mut File, pos: u64, limit: u64) -> Option<Mp4Box> {
    if pos.checked_add(8)? > limit {
        return None;
    }
    file.seek(SeekFrom::Start(pos)).ok()?;
    let mut hdr = [0u8; 8];
    file.read_exact(&mut hdr).ok()?;
    let size32 = u64::from(u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]));
    let typ = [hdr[4], hdr[5], hdr[6], hdr[7]];
    let (header_len, size) = if size32 == 1 {
        if pos.checked_add(16)? > limit {
            return None;
        }
        let mut ext = [0u8; 8];
        file.read_exact(&mut ext).ok()?;
        (16u64, u64::from_be_bytes(ext))
    } else if size32 == 0 {
        (8u64, limit - pos)
    } else {
        (8u64, size32)
    };
    if size < header_len || pos.checked_add(size)? > limit {
        return None;
    }
    Some(Mp4Box {
        typ,
        start: pos,
        payload_start: pos + header_len,
        payload_len: size - header_len,
    })
}

fn read_mp4_children(file: &mut File, start: u64, end: u64) -> Vec<Mp4Box> {
    let mut boxes = Vec::new();
    let mut pos = start;
    while pos + 8 <= end {
        let Some(b) = read_mp4_box(file, pos, end) else {
            break;
        };
        let next = b.start + 8 + b.payload_len;
        if next <= pos {
            break;
        }
        boxes.push(b);
        pos = next;
    }
    boxes
}

fn read_mp4_payload(file: &mut File, b: &Mp4Box) -> Option<Vec<u8>> {
    let len = usize::try_from(b.payload_len).ok()?;
    if len > 4 * 1024 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; len];
    file.seek(SeekFrom::Start(b.payload_start)).ok()?;
    file.read_exact(&mut buf).ok()?;
    Some(buf)
}

/// Timescale from an `mvhd`/`mdhd` payload (version 0 and 1 layouts share the
/// same field positions after version/flags except for the 64-bit timestamps).
fn parse_timescale(payload: &[u8]) -> Option<u32> {
    if payload.len() < 4 {
        return None;
    }
    let off = if payload[0] == 1 { 20 } else { 12 };
    if payload.len() < off + 4 {
        return None;
    }
    Some(u32::from_be_bytes([
        payload[off],
        payload[off + 1],
        payload[off + 2],
        payload[off + 3],
    ]))
}

fn parse_elst(payload: &[u8]) -> Option<(u64, i64)> {
    if payload.len() < 8 {
        return None;
    }
    let version = payload[0];
    let count = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
    let mut off = 8usize;
    for _ in 0..count.min(64) {
        let (segment_duration, media_time) = if version == 1 {
            if off + 20 > payload.len() {
                return None;
            }
            let seg = u64::from_be_bytes(payload[off..off + 8].try_into().ok()?);
            let mt = i64::from_be_bytes(payload[off + 8..off + 16].try_into().ok()?);
            let rate = i16::from_be_bytes(payload[off + 16..off + 18].try_into().ok()?);
            off += 20;
            if rate < 0 {
                continue;
            }
            (seg, mt)
        } else {
            if off + 12 > payload.len() {
                return None;
            }
            let seg = u64::from(u32::from_be_bytes(payload[off..off + 4].try_into().ok()?));
            let mt = i64::from(i32::from_be_bytes(
                payload[off + 4..off + 8].try_into().ok()?,
            ));
            let rate = i16::from_be_bytes(payload[off + 8..off + 10].try_into().ok()?);
            off += 12;
            if rate < 0 {
                continue;
            }
            (seg, mt)
        };
        // Empty edits (media_time == -1) only shift the movie timeline.
        if media_time < 0 {
            continue;
        }
        return Some((segment_duration, media_time));
    }
    None
}

#[derive(Clone, Copy, Debug)]
struct TrackTiming {
    is_audio: bool,
    media_timescale: u32,
    edit: Option<(u64, i64)>,
}

fn parse_trak_timing(file: &mut File, trak: &Mp4Box) -> Option<TrackTiming> {
    let children = read_mp4_children(file, trak.payload_start, trak.end());
    let mut is_audio = false;
    let mut media_timescale = 0u32;
    let mut edit = None;
    for child in &children {
        match &child.typ {
            b"mdia" => {
                for mdia_child in read_mp4_children(file, child.payload_start, child.end()) {
                    match &mdia_child.typ {
                        b"mdhd" => {
                            if let Some(payload) = read_mp4_payload(file, &mdia_child) {
                                media_timescale = parse_timescale(&payload).unwrap_or(0);
                            }
                        }
                        b"hdlr" => {
                            if let Some(payload) = read_mp4_payload(file, &mdia_child) {
                                if payload.len() >= 12 && &payload[8..12] == b"soun" {
                                    is_audio = true;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            b"edts" => {
                for edts_child in read_mp4_children(file, child.payload_start, child.end()) {
                    if &edts_child.typ == b"elst" {
                        if let Some(payload) = read_mp4_payload(file, &edts_child) {
                            edit = parse_elst(&payload);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Some(TrackTiming {
        is_audio,
        media_timescale,
        edit,
    })
}

fn parse_ilst_itunsmpb(file: &mut File, ilst: &Mp4Box) -> Option<GaplessInfo> {
    for item in read_mp4_children(file, ilst.payload_start, ilst.end()) {
        if &item.typ != b"----" {
            continue;
        }
        let mut is_itunsmpb = false;
        let mut info = None;
        for part in read_mp4_children(file, item.payload_start, item.end()) {
            match &part.typ {
                b"name" => {
                    if let Some(payload) = read_mp4_payload(file, &part) {
                        // Freeform `name` is a FullBox: 4 bytes version/flags
                        // followed by the UTF-8 name. Tolerate writers that
                        // omit the version/flags prefix.
                        let raw = if payload.starts_with(&[0, 0, 0, 0]) && payload.len() > 4 {
                            &payload[4..]
                        } else {
                            &payload[..]
                        };
                        let value = raw.split(|b| *b == 0).next().unwrap_or(&[]);
                        is_itunsmpb = value == b"iTunSMPB";
                    }
                }
                b"data" => {
                    if let Some(payload) = read_mp4_payload(file, &part) {
                        if payload.len() >= 8 {
                            let text = String::from_utf8_lossy(&payload[8..]);
                            info = parse_itunsmpb_text(&text);
                        }
                    }
                }
                _ => {}
            }
        }
        if is_itunsmpb {
            if let Some(info) = info {
                return Some(info);
            }
        }
    }
    None
}

fn find_itunsmpb_in_udta(file: &mut File, udta: &Mp4Box) -> Option<GaplessInfo> {
    for child in read_mp4_children(file, udta.payload_start, udta.end()) {
        match &child.typ {
            b"meta" => {
                // `meta` is a FullBox: 4 bytes version/flags before child atoms.
                let start = child.payload_start + 4;
                if start < child.end() {
                    for meta_child in read_mp4_children(file, start, child.end()) {
                        if &meta_child.typ == b"ilst" {
                            if let Some(info) = parse_ilst_itunsmpb(file, &meta_child) {
                                return Some(info);
                            }
                        }
                    }
                }
            }
            b"ilst" => {
                if let Some(info) = parse_ilst_itunsmpb(file, &child) {
                    return Some(info);
                }
            }
            _ => {}
        }
    }
    None
}

/// Parse MP4 gapless metadata (`iTunSMPB` freeform tag first, then `elst`).
/// The walker only follows box headers and never scans media payloads.
fn parse_mp4_gapless(path: &Path, sample_rate: u32) -> Option<GaplessInfo> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let top = read_mp4_children(&mut file, 0, file_len);
    let moov = top.iter().find(|b| &b.typ == b"moov")?;
    let moov_children = read_mp4_children(&mut file, moov.payload_start, moov.end());
    let mut movie_timescale = 0u32;
    let mut audio_track: Option<TrackTiming> = None;
    let mut fallback_track: Option<TrackTiming> = None;
    let mut itunsmpb: Option<GaplessInfo> = None;
    for child in &moov_children {
        match &child.typ {
            b"mvhd" => {
                if let Some(payload) = read_mp4_payload(&mut file, child) {
                    movie_timescale = parse_timescale(&payload).unwrap_or(0);
                }
            }
            b"trak" => {
                if let Some(timing) = parse_trak_timing(&mut file, child) {
                    if timing.is_audio && audio_track.is_none() {
                        audio_track = Some(timing);
                    } else if fallback_track.is_none() {
                        fallback_track = Some(timing);
                    }
                }
            }
            b"udta" => {
                if itunsmpb.is_none() {
                    itunsmpb = find_itunsmpb_in_udta(&mut file, child);
                }
            }
            _ => {}
        }
    }

    if let Some(info) = itunsmpb {
        if info.valid_frames > 0 || info.delay > 0 || info.padding > 0 {
            return Some(info);
        }
    }

    let timing = audio_track.or(fallback_track)?;
    let (segment_duration, media_time) = timing.edit?;
    let movie_timescale = if movie_timescale > 0 {
        movie_timescale
    } else {
        sample_rate
    };
    let media_timescale = if timing.media_timescale > 0 {
        timing.media_timescale
    } else {
        sample_rate
    };
    let delay = if media_timescale == sample_rate {
        media_time.max(0) as u64
    } else {
        ((media_time.max(0) as u128 * sample_rate as u128) / media_timescale as u128) as u64
    };
    let mut valid_frames = if segment_duration == 0 || movie_timescale == 0 {
        0
    } else {
        ((segment_duration as u128 * sample_rate as u128) / movie_timescale as u128) as u64
    };
    if valid_frames == 0 && delay == 0 {
        return None;
    }
    if valid_frames == 0 {
        // `segment_duration == 0` means "play to the end"; the caller falls
        // back to the container frame count minus delay/padding.
        valid_frames = 0;
    }
    Some(GaplessInfo {
        delay,
        padding: 0,
        valid_frames,
    })
}
