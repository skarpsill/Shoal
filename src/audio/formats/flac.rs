//! Bit-exact FLAC decoder (pure Rust, RFC 9639).
//!
//! Supports 4–32-bit integer PCM, 1–8 channels, independent / left-side /
//! right-side / mid-side channel assignments, fixed and LPC predictors,
//! Rice/Rice2 (and escape) residual coding, variable block sizes, STREAMINFO,
//! SEEKTABLE, VORBIS_COMMENT (MQA marker) and incremental MD5 validation.
//! 32-bit stereo side channels are decoded in 33-bit `i64` arithmetic so the
//! side subframe never overflows `i32`.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use super::RawSource;
use crate::audio::dsp::channel::{downmix_frame, ChannelLayout};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Md5Status {
    NotVerified,
    Verified,
    Mismatch,
}

#[derive(Clone, Debug)]
pub(crate) struct FlacInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u8,
    pub total_samples: Option<u64>,
    pub duration: f64,
    pub md5: Option<[u8; 16]>,
    pub is_mqa: bool,
    pub layout: ChannelLayout,
    pub audio_offset: u64,
}

#[derive(Clone, Copy, Debug)]
struct SeekPoint {
    sample_number: u64,
    stream_offset: u64,
}

struct ParsedFlac {
    info: FlacInfo,
    seek_points: Vec<SeekPoint>,
}

/// Probe FLAC metadata (STREAMINFO/VORBIS_COMMENT) for the scanner.
pub(crate) fn probe_flac(path: &Path) -> Result<FlacInfo, String> {
    let file = File::open(path).map_err(|e| format!("FLAC: {e}"))?;
    let mut reader = BufReader::new(file);
    parse_flac_metadata(&mut reader).map(|parsed| parsed.info)
}

fn parse_flac_metadata(reader: &mut BufReader<File>) -> Result<ParsedFlac, String> {
    let file_len = reader
        .seek(SeekFrom::End(0))
        .map_err(|e| format!("FLAC: seek error: {e}"))?;
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| format!("FLAC: seek error: {e}"))?;
    if file_len < 4 {
        return Err("FLAC: файл слишком короткий".into());
    }
    let mut magic = [0u8; 4];
    reader
        .read_exact(&mut magic)
        .map_err(|e| format!("FLAC: {e}"))?;
    if &magic != b"fLaC" {
        return Err("FLAC: нет сигнатуры fLaC".into());
    }

    let mut stream: Option<(u32, u16, u8, Option<u64>, Option<[u8; 16]>)> = None;
    let mut is_mqa = false;
    let mut seek_points = Vec::new();
    let mut first_block = true;
    loop {
        let mut header = [0u8; 4];
        reader
            .read_exact(&mut header)
            .map_err(|_| "FLAC: обрезанный metadata header".to_string())?;
        let last = header[0] & 0x80 != 0;
        let block_type = header[0] & 0x7f;
        let len = ((header[1] as usize) << 16) | ((header[2] as usize) << 8) | header[3] as usize;
        let payload_start = reader
            .stream_position()
            .map_err(|e| format!("FLAC: seek error: {e}"))?;
        let payload_end = payload_start
            .checked_add(len as u64)
            .ok_or_else(|| "FLAC: переполнение metadata block".to_string())?;
        if payload_end > file_len {
            return Err("FLAC: metadata block выходит за конец файла".into());
        }
        if first_block && (block_type != 0 || len != 34) {
            return Err("FLAC: первый metadata block должен быть STREAMINFO".into());
        }
        match block_type {
            0 => {
                if len != 34 {
                    return Err("FLAC: неверная длина STREAMINFO".into());
                }
                let mut data = [0u8; 34];
                reader
                    .read_exact(&mut data)
                    .map_err(|e| format!("FLAC: обрезан STREAMINFO: {e}"))?;
                let min_block = u16::from_be_bytes([data[0], data[1]]);
                let max_block = u16::from_be_bytes([data[2], data[3]]);
                if min_block == 0 || max_block == 0 {
                    return Err("FLAC: некорректный размер блока в STREAMINFO".into());
                }
                let packed = u64::from_be_bytes([
                    data[10], data[11], data[12], data[13], data[14], data[15], data[16], data[17],
                ]);
                let sample_rate = ((packed >> 44) & 0x000f_ffff) as u32;
                let channels = (((packed >> 41) & 0x7) + 1) as u16;
                let bits_per_sample = (((packed >> 36) & 0x1f) + 1) as u8;
                let total_raw = packed & 0x0000_000f_ffff_ffff;
                let total_samples = if total_raw == 0 {
                    None
                } else {
                    Some(total_raw)
                };
                if sample_rate == 0 || sample_rate > 1_048_575 {
                    return Err("FLAC: некорректная частота в STREAMINFO".into());
                }
                if !(1..=8).contains(&channels) {
                    return Err("FLAC: некорректное число каналов в STREAMINFO".into());
                }
                if !(4..=32).contains(&bits_per_sample) {
                    return Err("FLAC: неподдерживаемая разрядность в STREAMINFO".into());
                }
                let mut md5 = [0u8; 16];
                md5.copy_from_slice(&data[18..34]);
                let md5 = if md5.iter().all(|b| *b == 0) {
                    None
                } else {
                    Some(md5)
                };
                stream = Some((sample_rate, channels, bits_per_sample, total_samples, md5));
            }
            3 => {
                if len % 18 != 0 {
                    return Err("FLAC: неверная длина SEEKTABLE".into());
                }
                let mut data = vec![0u8; len];
                reader
                    .read_exact(&mut data)
                    .map_err(|e| format!("FLAC: обрезан SEEKTABLE: {e}"))?;
                for chunk in data.chunks_exact(18) {
                    let sample_number = u64::from_be_bytes(chunk[0..8].try_into().unwrap());
                    let stream_offset = u64::from_be_bytes(chunk[8..16].try_into().unwrap());
                    if sample_number != u64::MAX {
                        seek_points.push(SeekPoint {
                            sample_number,
                            stream_offset,
                        });
                    }
                }
            }
            4 => {
                if len > 4_000_000 {
                    return Err("FLAC: слишком большой VORBIS_COMMENT".into());
                }
                let mut data = vec![0u8; len];
                reader
                    .read_exact(&mut data)
                    .map_err(|e| format!("FLAC: обрезан VORBIS_COMMENT: {e}"))?;
                if parse_vorbis_comment_mqa(&data)? {
                    is_mqa = true;
                }
            }
            _ => {
                reader
                    .seek(SeekFrom::Start(payload_end))
                    .map_err(|e| format!("FLAC: seek error: {e}"))?;
            }
        }
        first_block = false;
        if last {
            break;
        }
    }
    let Some((sample_rate, channels, bits_per_sample, total_samples, md5)) = stream else {
        return Err("FLAC: нет STREAMINFO".into());
    };
    let audio_offset = reader
        .stream_position()
        .map_err(|e| format!("FLAC: seek error: {e}"))?;
    let duration = total_samples.unwrap_or(0) as f64 / sample_rate as f64;
    seek_points.sort_by_key(|p| p.sample_number);
    let info = FlacInfo {
        sample_rate,
        channels,
        bits_per_sample,
        total_samples,
        duration,
        md5,
        is_mqa,
        layout: ChannelLayout::from_channel_count(channels as usize),
        audio_offset,
    };
    Ok(ParsedFlac { info, seek_points })
}

fn parse_vorbis_comment_mqa(data: &[u8]) -> Result<bool, String> {
    let mut pos = 0usize;
    let read_u32 = |pos: &mut usize| -> Result<u32, String> {
        if *pos + 4 > data.len() {
            return Err("FLAC: обрезан VORBIS_COMMENT".into());
        }
        let v = u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]]);
        *pos += 4;
        Ok(v)
    };
    let vendor_len = read_u32(&mut pos)? as usize;
    if pos + vendor_len > data.len() {
        return Err("FLAC: обрезан vendor в VORBIS_COMMENT".into());
    }
    pos += vendor_len;
    let count = read_u32(&mut pos)? as usize;
    if count > 100_000 {
        return Err("FLAC: слишком много комментариев".into());
    }
    let mut is_mqa = false;
    for _ in 0..count {
        let len = read_u32(&mut pos)? as usize;
        if pos + len > data.len() {
            return Err("FLAC: обрезан комментарий".into());
        }
        let comment = String::from_utf8_lossy(&data[pos..pos + len]);
        pos += len;
        if let Some((key, _value)) = comment.split_once('=') {
            let key = key.trim();
            if key.eq_ignore_ascii_case("MQAENCODER") || key.eq_ignore_ascii_case("MQA") {
                is_mqa = true;
            }
        }
    }
    Ok(is_mqa)
}

pub(crate) struct FlacRawSource {
    file: BufReader<File>,
    info: FlacInfo,
    seek_points: Vec<SeekPoint>,
    next_decode_sample: u64,
    current: Option<DecodedFrame>,
    eof: bool,
    md5: Md5,
    md5_expected: Option<[u8; 16]>,
    md5_decoded_samples: u64,
    md5_sequential: bool,
    md5_finalized: bool,
    md5_status: Md5Status,
    decode_error: Option<String>,
}

struct DecodedFrame {
    frames: usize,
    pcm: Vec<f64>,
    exact: Option<Vec<i32>>,
    offset: usize,
}

impl FlacRawSource {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("FLAC: {e}"))?;
        Self::from_file(file)
    }

    pub(crate) fn from_file(file: File) -> Result<Self, String> {
        let mut reader = BufReader::new(file);
        let parsed = parse_flac_metadata(&mut reader)?;
        reader
            .seek(SeekFrom::Start(parsed.info.audio_offset))
            .map_err(|e| format!("FLAC: seek error: {e}"))?;
        let md5_expected = parsed.info.md5;
        Ok(Self {
            file: reader,
            info: parsed.info,
            seek_points: parsed.seek_points,
            next_decode_sample: 0,
            current: None,
            eof: false,
            md5: Md5::new(),
            md5_expected,
            md5_decoded_samples: 0,
            md5_sequential: true,
            md5_finalized: false,
            md5_status: Md5Status::NotVerified,
            decode_error: None,
        })
    }

    pub(crate) fn md5_status(&self) -> Md5Status {
        self.md5_status
    }

    pub(crate) fn decode_error(&self) -> Option<&str> {
        self.decode_error.as_deref()
    }

    fn finalize_md5(&mut self) {
        if self.md5_finalized {
            return;
        }
        self.md5_finalized = true;
        if let Some(expected) = self.md5_expected {
            let digest = self.md5.clone().finalize();
            self.md5_status = if digest == expected {
                Md5Status::Verified
            } else {
                Md5Status::Mismatch
            };
        }
    }

    fn load_next_frame(&mut self) -> bool {
        if self.eof {
            return false;
        }
        if let Some(total) = self.info.total_samples {
            if self.next_decode_sample >= total {
                self.eof = true;
                if self.md5_sequential
                    && self.md5_expected.is_some()
                    && self.md5_decoded_samples >= total
                {
                    self.finalize_md5();
                }
                return false;
            }
        }
        match decode_next_frame(&mut self.file, &self.info) {
            Ok(Some(data)) => {
                let frames = data.block_samples;
                let start = self.next_decode_sample;
                let want_md5 = self.md5_sequential && self.md5_expected.is_some();
                if want_md5 {
                    let bytes = data.md5_bytes();
                    self.md5.update(&bytes);
                    self.md5_decoded_samples =
                        self.md5_decoded_samples.saturating_add(frames as u64);
                }
                let decoded = data.into_decoded();
                self.next_decode_sample = start.saturating_add(frames as u64);
                self.current = Some(decoded);
                if let Some(total) = self.info.total_samples {
                    if want_md5 && !self.md5_finalized && self.md5_decoded_samples >= total {
                        self.finalize_md5();
                    }
                }
                true
            }
            Ok(None) => {
                self.eof = true;
                if self
                    .info
                    .total_samples
                    .is_some_and(|total| self.next_decode_sample < total)
                {
                    self.decode_error = Some("FLAC: unexpected end of stream".into());
                    return false;
                }
                if self.md5_sequential
                    && self.md5_expected.is_some()
                    && self.md5_decoded_samples > 0
                {
                    self.finalize_md5();
                }
                false
            }
            Err(err) => {
                self.decode_error = Some(err);
                self.eof = true;
                false
            }
        }
    }
}

impl RawSource for FlacRawSource {
    fn sample_rate(&self) -> u32 {
        self.info.sample_rate
    }

    fn duration(&self) -> f64 {
        self.info.duration
    }

    fn decode_error(&self) -> Option<String> {
        self.decode_error.clone()
    }

    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        let mut produced = 0usize;
        while produced < wanted_frames {
            if self.decode_error.is_some() {
                break;
            }
            if self.current.is_none() && !self.load_next_frame() {
                break;
            }
            let Some(frame) = self.current.as_mut() else {
                break;
            };
            let remaining = frame.frames.saturating_sub(frame.offset);
            if remaining == 0 {
                self.current = None;
                continue;
            }
            let take = (wanted_frames - produced).min(remaining);
            let start = frame.offset * 2;
            out.extend_from_slice(&frame.pcm[start..start + take * 2]);
            frame.offset += take;
            produced += take;
            if frame.offset >= frame.frames {
                self.current = None;
            }
        }
    }

    fn read_exact_i32(&mut self, out: &mut Vec<i32>, wanted_frames: usize) -> bool {
        let exact_bits = if self.info.channels <= 2 {
            Some(self.info.bits_per_sample)
        } else {
            None
        };
        if exact_bits.is_none() {
            return false;
        }
        let mut produced = 0usize;
        while produced < wanted_frames {
            if self.decode_error.is_some() {
                break;
            }
            if self.current.is_none() && !self.load_next_frame() {
                break;
            }
            let Some(frame) = self.current.as_mut() else {
                break;
            };
            let remaining = frame.frames.saturating_sub(frame.offset);
            if remaining == 0 {
                self.current = None;
                continue;
            }
            let take = (wanted_frames - produced).min(remaining);
            let Some(exact) = frame.exact.as_ref() else {
                return false;
            };
            let start = frame.offset * 2;
            out.extend_from_slice(&exact[start..start + take * 2]);
            frame.offset += take;
            produced += take;
            if frame.offset >= frame.frames {
                self.current = None;
            }
        }
        true
    }

    fn exact_bits(&self) -> Option<u8> {
        if self.info.channels <= 2 {
            Some(self.info.bits_per_sample)
        } else {
            None
        }
    }

    fn md5_status(&self) -> Md5Status {
        FlacRawSource::md5_status(self)
    }

    fn seek(&mut self, secs: f64) {
        let secs = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
        self.seek_to_frame((secs * self.info.sample_rate as f64).floor() as u64);
    }

    fn seek_to_frame(&mut self, mut target: u64) {
        if let Some(total) = self.info.total_samples {
            target = target.min(total);
        }
        self.current = None;
        self.decode_error = None;
        self.eof = false;
        self.next_decode_sample = 0;
        self.md5_status = Md5Status::NotVerified;
        self.md5_finalized = false;
        if target == 0 {
            if let Err(err) = self.file.seek(SeekFrom::Start(self.info.audio_offset)) {
                self.decode_error = Some(format!("FLAC: seek: {err}"));
                self.eof = true;
                return;
            }
            self.next_decode_sample = 0;
            self.md5 = Md5::new();
            self.md5_decoded_samples = 0;
            self.md5_sequential = true;
            return;
        }
        self.md5_sequential = false;
        self.md5_decoded_samples = 0;
        if let Some(total) = self.info.total_samples {
            if target >= total {
                self.eof = true;
                self.next_decode_sample = target;
                return;
            }
        }
        let point = self
            .seek_points
            .iter()
            .rev()
            .find(|p| p.sample_number <= target)
            .copied();
        let (start_sample, file_offset) = if let Some(point) = point {
            (
                point.sample_number,
                self.info.audio_offset.saturating_add(point.stream_offset),
            )
        } else {
            (0, self.info.audio_offset)
        };
        if self.file.seek(SeekFrom::Start(file_offset)).is_err() {
            self.decode_error = Some("FLAC: ошибка seek".into());
            self.eof = true;
            return;
        }
        self.next_decode_sample = start_sample;
        loop {
            if let Some(total) = self.info.total_samples {
                if self.next_decode_sample >= total {
                    self.eof = true;
                    break;
                }
            }
            match decode_next_frame(&mut self.file, &self.info) {
                Ok(Some(data)) => {
                    let start = self.next_decode_sample;
                    let frames = data.block_samples as u64;
                    let end = start.saturating_add(frames);
                    if target < end {
                        let skip = (target - start) as usize;
                        let mut decoded = data.into_decoded();
                        decoded.offset = skip.min(decoded.frames);
                        self.next_decode_sample = end;
                        self.current = Some(decoded);
                        break;
                    }
                    self.next_decode_sample = end;
                    if target == end {
                        break;
                    }
                }
                Ok(None) => {
                    self.eof = true;
                    if self
                        .info
                        .total_samples
                        .is_some_and(|total| self.next_decode_sample < total)
                    {
                        self.decode_error =
                            Some("FLAC: unexpected end of stream during seek".into());
                    }
                    break;
                }
                Err(err) => {
                    self.decode_error = Some(err);
                    self.eof = true;
                    break;
                }
            }
        }
    }
}

struct FrameData {
    block_samples: usize,
    bits_per_sample: u32,
    channels: Vec<Vec<i64>>,
}

impl FrameData {
    fn md5_bytes(&self) -> Vec<u8> {
        let width = ((self.bits_per_sample as usize) + 7) / 8;
        let total = self.block_samples * self.channels.len() * width;
        let mut out = Vec::with_capacity(total);
        for i in 0..self.block_samples {
            for channel in &self.channels {
                let bytes = channel[i].to_le_bytes();
                out.extend_from_slice(&bytes[..width]);
            }
        }
        out
    }

    fn into_decoded(self) -> DecodedFrame {
        let frames = self.block_samples;
        let bps = self.bits_per_sample;
        let ch_count = self.channels.len();
        let mut pcm = Vec::with_capacity(frames * 2);
        let mut exact = if ch_count <= 2 {
            Some(Vec::with_capacity(frames * 2))
        } else {
            None
        };
        if ch_count <= 2 {
            for i in 0..frames {
                let l = left_justified(self.channels[0][i], bps);
                let r = if ch_count == 1 {
                    l
                } else {
                    left_justified(self.channels[1][i], bps)
                };
                pcm.push(l as f64 / 2_147_483_648.0);
                pcm.push(r as f64 / 2_147_483_648.0);
                if let Some(exact) = &mut exact {
                    exact.push(l);
                    exact.push(r);
                }
            }
        } else {
            let layout = ChannelLayout::from_channel_count(ch_count);
            let denom = (1u64 << (bps - 1)) as f64;
            for i in 0..frames {
                let mut values = [0.0f64; 8];
                for (c, channel) in self.channels.iter().enumerate().take(8) {
                    values[c] = channel[i] as f64 / denom;
                }
                let [l, r] = downmix_frame(&values[..ch_count.min(8)], layout);
                pcm.push(l);
                pcm.push(r);
            }
        }
        DecodedFrame {
            frames,
            pcm,
            exact,
            offset: 0,
        }
    }
}

fn left_justified(sample: i64, bits: u32) -> i32 {
    let v = sample as i32;
    if bits >= 32 {
        v
    } else {
        (v as u32).wrapping_shl(32 - bits) as i32
    }
}

fn decode_next_frame(
    reader: &mut BufReader<File>,
    info: &FlacInfo,
) -> Result<Option<FrameData>, String> {
    let Some((sync0, sync1)) = find_frame_sync(reader)? else {
        return Ok(None);
    };
    let blocking_strategy = sync1 & 1;
    let mut br = BitReader::new(reader);
    br.start_frame(sync0, sync1);
    let header = read_frame_header(&mut br, info, blocking_strategy)?;
    let frame_bps = header.bits_per_sample;
    let block_samples = header.block_samples as usize;
    let channels = match header.channel_assignment {
        ChannelAssignment::Independent(n) => n as usize,
        ChannelAssignment::LeftSide | ChannelAssignment::RightSide | ChannelAssignment::MidSide => {
            2
        }
    };
    if channels != info.channels as usize {
        return Err("FLAC: число каналов в кадре не совпадает с STREAMINFO".into());
    }
    let mut channel_bufs: Vec<Vec<i64>> = Vec::with_capacity(channels);
    match header.channel_assignment {
        ChannelAssignment::Independent(n) => {
            for _ in 0..n {
                let mut buf = Vec::new();
                decode_subframe(&mut br, frame_bps, block_samples, &mut buf)?;
                channel_bufs.push(buf);
            }
        }
        ChannelAssignment::LeftSide => {
            let mut left = Vec::new();
            let mut side = Vec::new();
            decode_subframe(&mut br, frame_bps, block_samples, &mut left)?;
            decode_subframe(&mut br, frame_bps + 1, block_samples, &mut side)?;
            for i in 0..block_samples {
                side[i] = left[i].wrapping_sub(side[i]);
            }
            channel_bufs.push(left);
            channel_bufs.push(side);
        }
        ChannelAssignment::RightSide => {
            let mut side = Vec::new();
            let mut right = Vec::new();
            decode_subframe(&mut br, frame_bps + 1, block_samples, &mut side)?;
            decode_subframe(&mut br, frame_bps, block_samples, &mut right)?;
            for i in 0..block_samples {
                side[i] = side[i].wrapping_add(right[i]);
            }
            channel_bufs.push(side);
            channel_bufs.push(right);
        }
        ChannelAssignment::MidSide => {
            let mut mid = Vec::new();
            let mut side = Vec::new();
            decode_subframe(&mut br, frame_bps, block_samples, &mut mid)?;
            decode_subframe(&mut br, frame_bps + 1, block_samples, &mut side)?;
            for i in 0..block_samples {
                let m = mid[i];
                let s = side[i];
                let mid2 = (m << 1) | (s & 1);
                mid[i] = (mid2 + s) >> 1;
                side[i] = (mid2 - s) >> 1;
            }
            channel_bufs.push(mid);
            channel_bufs.push(side);
        }
    }
    br.finish_crc16()?;

    let min = -(1i64 << (frame_bps - 1));
    let max = (1i64 << (frame_bps - 1)) - 1;
    for channel in &channel_bufs {
        for &sample in channel {
            if sample < min || sample > max {
                return Err("FLAC: декодированный сэмпл вне диапазона".into());
            }
        }
    }
    Ok(Some(FrameData {
        block_samples,
        bits_per_sample: frame_bps,
        channels: channel_bufs,
    }))
}

fn find_frame_sync(reader: &mut BufReader<File>) -> Result<Option<(u8, u8)>, String> {
    let mut prev: Option<u8> = None;
    loop {
        let mut b = [0u8; 1];
        match reader.read_exact(&mut b) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(format!("FLAC: {e}")),
        }
        let cur = b[0];
        if let Some(p) = prev {
            if p == 0xff && (cur & 0xfe) == 0xf8 {
                return Ok(Some((p, cur)));
            }
        }
        prev = Some(cur);
    }
}

#[derive(Clone, Copy, Debug)]
enum ChannelAssignment {
    Independent(u32),
    LeftSide,
    RightSide,
    MidSide,
}

struct FrameHeader {
    block_samples: u32,
    channel_assignment: ChannelAssignment,
    bits_per_sample: u32,
    sample_rate: u32,
}

fn read_frame_header(
    br: &mut BitReader<'_>,
    info: &FlacInfo,
    blocking_strategy: u8,
) -> Result<FrameHeader, String> {
    let desc = br.read_bits(16)? as u16;
    let block_code = ((desc >> 12) & 0xf) as u8;
    let rate_code = ((desc >> 8) & 0xf) as u8;
    let channel_code = ((desc >> 4) & 0xf) as u8;
    let bps_code = ((desc >> 1) & 0x7) as u8;
    if desc & 1 != 0 {
        return Err("FLAC: reserved bit кадра не равен нулю".into());
    }
    let sequence = br.read_utf8()?;
    if blocking_strategy == 0 && sequence > 0x7fff_ffff {
        return Err("FLAC: номер кадра превышает 31 бит".into());
    }
    if blocking_strategy != 0 && sequence > 0x000f_ffff_ffff {
        return Err("FLAC: номер сэмпла превышает 36 бит".into());
    }
    let block_samples = match block_code {
        0 => return Err("FLAC: reserved block size code".into()),
        1 => 192,
        2..=5 => 576u32 << (block_code - 2),
        6 => br.read_bits(8)? as u32 + 1,
        7 => br.read_bits(16)? as u32 + 1,
        8..=15 => 256u32 << (block_code - 8),
        _ => unreachable!(),
    };
    if block_samples == 0 || block_samples > 65535 {
        return Err("FLAC: некорректный размер блока кадра".into());
    }
    let sample_rate = match rate_code {
        0 => info.sample_rate,
        1 => 88_200,
        2 => 176_400,
        3 => 192_000,
        4 => 8_000,
        5 => 16_000,
        6 => 22_050,
        7 => 24_000,
        8 => 32_000,
        9 => 44_100,
        10 => 48_000,
        11 => 96_000,
        12 => (br.read_bits(8)? as u32) * 1000,
        13 => br.read_bits(16)? as u32,
        14 => (br.read_bits(16)? as u32) * 10,
        _ => return Err("FLAC: reserved sample rate code".into()),
    };
    if sample_rate == 0 || sample_rate > 1_048_575 {
        return Err("FLAC: некорректная частота кадра".into());
    }
    if sample_rate != info.sample_rate {
        return Err("FLAC: частота кадра не совпадает с STREAMINFO".into());
    }
    let bits_per_sample = match bps_code {
        0 => info.bits_per_sample as u32,
        1 => 8,
        2 => 12,
        3 => return Err("FLAC: reserved sample size code".into()),
        4 => 16,
        5 => 20,
        6 => 24,
        7 => 32,
        _ => unreachable!(),
    };
    if bits_per_sample != info.bits_per_sample as u32 {
        return Err("FLAC: разрядность кадра не совпадает с STREAMINFO".into());
    }
    let channel_assignment = match channel_code {
        0..=7 => {
            let channels = u32::from(channel_code) + 1;
            if channels != info.channels as u32 {
                return Err("FLAC: channel assignment не совпадает с STREAMINFO".into());
            }
            ChannelAssignment::Independent(channels)
        }
        8 => {
            if info.channels != 2 {
                return Err("FLAC: left/side требует 2 канала".into());
            }
            ChannelAssignment::LeftSide
        }
        9 => {
            if info.channels != 2 {
                return Err("FLAC: right/side требует 2 канала".into());
            }
            ChannelAssignment::RightSide
        }
        10 => {
            if info.channels != 2 {
                return Err("FLAC: mid/side требует 2 канала".into());
            }
            ChannelAssignment::MidSide
        }
        _ => return Err("FLAC: reserved channel assignment".into()),
    };
    let crc8_calc = br.crc8_value();
    br.crc8_disable();
    let crc8_expected = br.read_bits(8)? as u8;
    if crc8_calc != crc8_expected {
        return Err("FLAC: CRC8 заголовка кадра не совпадает".into());
    }
    Ok(FrameHeader {
        block_samples,
        channel_assignment,
        bits_per_sample,
        sample_rate,
    })
}

fn decode_subframe(
    br: &mut BitReader<'_>,
    frame_bps: u32,
    block_samples: usize,
    out: &mut Vec<i64>,
) -> Result<(), String> {
    if frame_bps == 0 || frame_bps > 33 {
        return Err("FLAC: неподдерживаемая разрядность subframe".into());
    }
    if br.read_bits(1)? != 0 {
        return Err("FLAC: padding bit subframe не равен нулю".into());
    }
    let subframe_type = br.read_bits(6)? as u8;
    let wasted = if br.read_bits(1)? != 0 {
        br.read_unary_zeros()?.saturating_add(1)
    } else {
        0
    };
    if wasted > u64::from(frame_bps) {
        return Err("FLAC: wasted bits больше разрядности".into());
    }
    let wasted = wasted as u32;
    let bps = frame_bps - wasted;
    if bps == 0 || bps > 33 {
        return Err("FLAC: некорректная разрядность после wasted bits".into());
    }
    out.clear();
    out.resize(block_samples, 0);
    match subframe_type {
        0 => {
            let value = br.read_signed(bps)?;
            out.fill(value);
        }
        1 => {
            for slot in out.iter_mut() {
                *slot = br.read_signed(bps)?;
            }
        }
        8..=12 => {
            let order = (subframe_type - 8) as usize;
            if order > block_samples {
                return Err("FLAC: fixed predictor order больше блока".into());
            }
            for slot in out.iter_mut().take(order) {
                *slot = br.read_signed(bps)?;
            }
            decode_residual(br, order, out)?;
            fixed_predict(order, out);
        }
        32..=63 => {
            let order = (subframe_type & 0x1f) as usize + 1;
            if order > block_samples {
                return Err("FLAC: LPC order больше блока".into());
            }
            for slot in out.iter_mut().take(order) {
                *slot = br.read_signed(bps)?;
            }
            let precision = br.read_bits(4)? as u32 + 1;
            if precision > 15 {
                return Err("FLAC: reserved QLP precision".into());
            }
            let shift = br.read_signed(5)? as i32;
            let mut coeffs = Vec::with_capacity(order);
            for _ in 0..order {
                coeffs.push(br.read_signed(precision)?);
            }
            decode_residual(br, order, out)?;
            lpc_predict(order, &coeffs, shift, out);
        }
        _ => return Err("FLAC: reserved тип subframe".into()),
    }
    if wasted > 0 {
        for sample in out.iter_mut() {
            *sample = sample.wrapping_shl(wasted);
        }
    }
    Ok(())
}

fn decode_residual(
    br: &mut BitReader<'_>,
    predictor_order: usize,
    buf: &mut [i64],
) -> Result<(), String> {
    let method = br.read_bits(2)? as u32;
    let param_bits = match method {
        0 => 4,
        1 => 5,
        _ => return Err("FLAC: reserved residual coding method".into()),
    };
    let partition_order = br.read_bits(4)? as u32;
    let partitions = 1usize
        .checked_shl(partition_order)
        .ok_or_else(|| "FLAC: слишком большой partition order".to_string())?;
    if partitions == 0 || buf.len() % partitions != 0 {
        return Err("FLAC: размер блока не делится на partitions".into());
    }
    let partition_samples = buf.len() / partitions;
    if partition_samples < predictor_order {
        return Err("FLAC: partition меньше predictor order".into());
    }
    let escape = (1u32 << param_bits) - 1;
    let mut idx = predictor_order;
    for partition in 0..partitions {
        let count = if partition == 0 {
            partition_samples - predictor_order
        } else {
            partition_samples
        };
        let param = br.read_bits(param_bits)? as u32;
        if param == escape {
            let width = br.read_bits(5)? as u32;
            if width > 32 {
                return Err("FLAC: escape residual шире 32 бит".into());
            }
            for i in 0..count {
                buf[idx + i] = if width == 0 {
                    0
                } else {
                    br.read_signed(width)?
                };
            }
        } else {
            for i in 0..count {
                let q = br.read_unary_zeros()?;
                let r = br.read_bits(param)?;
                if param < 64 && q > (u64::MAX >> param) {
                    return Err("FLAC: переполнение Rice residual".into());
                }
                let u = (q << param) | r;
                buf[idx + i] = if u & 1 == 0 {
                    (u >> 1) as i64
                } else {
                    -(((u >> 1) as i64).wrapping_add(1))
                };
            }
        }
        idx += count;
    }
    Ok(())
}

fn fixed_predict(order: usize, buf: &mut [i64]) {
    match order {
        0 => {}
        1 => {
            for i in 1..buf.len() {
                buf[i] = buf[i].wrapping_add(buf[i - 1]);
            }
        }
        2 => {
            for i in 2..buf.len() {
                let pred = buf[i - 1].wrapping_mul(2).wrapping_sub(buf[i - 2]);
                buf[i] = buf[i].wrapping_add(pred);
            }
        }
        3 => {
            for i in 3..buf.len() {
                let pred = buf[i - 1]
                    .wrapping_mul(3)
                    .wrapping_sub(buf[i - 2].wrapping_mul(3))
                    .wrapping_add(buf[i - 3]);
                buf[i] = buf[i].wrapping_add(pred);
            }
        }
        4 => {
            for i in 4..buf.len() {
                let pred = buf[i - 1]
                    .wrapping_mul(4)
                    .wrapping_sub(buf[i - 2].wrapping_mul(6))
                    .wrapping_add(buf[i - 3].wrapping_mul(4))
                    .wrapping_sub(buf[i - 4]);
                buf[i] = buf[i].wrapping_add(pred);
            }
        }
        _ => {}
    }
}

fn lpc_predict(order: usize, coeffs: &[i64], shift: i32, buf: &mut [i64]) {
    for i in order..buf.len() {
        let mut pred = 0i64;
        for (j, &coeff) in coeffs.iter().enumerate().take(order) {
            pred = pred.wrapping_add(coeff.wrapping_mul(buf[i - 1 - j]));
        }
        let delta = if shift >= 0 {
            pred >> shift
        } else {
            pred.wrapping_shl((-shift) as u32)
        };
        buf[i] = buf[i].wrapping_add(delta);
    }
}

struct BitReader<'a> {
    reader: &'a mut BufReader<File>,
    bitbuf: u64,
    bits: u32,
    crc8: u8,
    crc16: u16,
    crc8_on: bool,
    crc16_on: bool,
}

impl<'a> BitReader<'a> {
    fn new(reader: &'a mut BufReader<File>) -> Self {
        Self {
            reader,
            bitbuf: 0,
            bits: 0,
            crc8: 0,
            crc16: 0,
            crc8_on: false,
            crc16_on: false,
        }
    }

    fn start_frame(&mut self, b0: u8, b1: u8) {
        self.bitbuf = 0;
        self.bits = 0;
        self.crc8 = crc8_update(crc8_update(0, b0), b1);
        self.crc16 = crc16_update(crc16_update(0, b0), b1);
        self.crc8_on = true;
        self.crc16_on = true;
    }

    fn crc8_value(&self) -> u8 {
        self.crc8
    }

    fn crc8_disable(&mut self) {
        self.crc8_on = false;
    }

    fn raw_byte(&mut self) -> Result<u8, String> {
        let mut b = [0u8; 1];
        self.reader
            .read_exact(&mut b)
            .map_err(|_| "FLAC: неожиданный конец файла".to_string())?;
        let value = b[0];
        if self.crc8_on {
            self.crc8 = crc8_update(self.crc8, value);
        }
        if self.crc16_on {
            self.crc16 = crc16_update(self.crc16, value);
        }
        Ok(value)
    }

    fn ensure_bits(&mut self, need: u32) -> Result<(), String> {
        if need > 56 {
            return Err("FLAC: запрос слишком широкого битового поля".into());
        }
        while self.bits < need {
            let value = self.raw_byte()?;
            self.bitbuf = (self.bitbuf << 8) | u64::from(value);
            self.bits += 8;
        }
        Ok(())
    }

    fn read_bits(&mut self, n: u32) -> Result<u64, String> {
        if n == 0 {
            return Ok(0);
        }
        if n > 56 {
            return Err("FLAC: запрос слишком широкого битового поля".into());
        }
        self.ensure_bits(n)?;
        let shift = self.bits - n;
        let mask = (1u64 << n) - 1;
        let value = (self.bitbuf >> shift) & mask;
        self.bits -= n;
        Ok(value)
    }

    fn read_bit(&mut self) -> Result<u64, String> {
        self.read_bits(1)
    }

    fn read_signed(&mut self, bits: u32) -> Result<i64, String> {
        if bits == 0 {
            return Ok(0);
        }
        if bits > 56 {
            return Err("FLAC: слишком широкая знаковая величина".into());
        }
        let value = self.read_bits(bits)?;
        let shift = 64 - bits;
        Ok(((value << shift) as i64) >> shift)
    }

    fn read_unary_zeros(&mut self) -> Result<u64, String> {
        let mut count = 0u64;
        loop {
            if self.read_bit()? == 1 {
                return Ok(count);
            }
            count += 1;
            if count > (1 << 24) {
                return Err("FLAC: слишком длинный unary-код".into());
            }
        }
    }

    fn read_utf8(&mut self) -> Result<u64, String> {
        let first = self.read_bits(8)? as u8;
        if first & 0x80 == 0 {
            return Ok(u64::from(first));
        }
        let (mut value, remaining) = match first {
            0xc0..=0xdf => (u64::from(first & 0x1f), 1),
            0xe0..=0xef => (u64::from(first & 0x0f), 2),
            0xf0..=0xf7 => (u64::from(first & 0x07), 3),
            0xf8..=0xfb => (u64::from(first & 0x03), 4),
            0xfc..=0xfd => (u64::from(first & 0x01), 5),
            0xfe => (0u64, 6),
            _ => return Err("FLAC: некорректный UTF-8 номер кадра".into()),
        };
        for _ in 0..remaining {
            let byte = self.read_bits(8)? as u8;
            if byte & 0xc0 != 0x80 {
                return Err("FLAC: некорректное продолжение UTF-8".into());
            }
            value = (value << 6) | u64::from(byte & 0x3f);
        }
        Ok(value)
    }

    fn finish_crc16(&mut self) -> Result<(), String> {
        if self.bits > 0 {
            let mask = (1u64 << self.bits) - 1;
            if self.bitbuf & mask != 0 {
                return Err("FLAC: ненулевой padding в конце кадра".into());
            }
            self.bits = 0;
        }
        let computed = self.crc16;
        self.crc8_on = false;
        self.crc16_on = false;
        let b0 = self.read_bits(8)? as u16;
        let b1 = self.read_bits(8)? as u16;
        let expected = (b0 << 8) | b1;
        if computed != expected {
            return Err("FLAC: CRC16 кадра не совпадает".into());
        }
        Ok(())
    }
}

fn crc8_update(crc: u8, byte: u8) -> u8 {
    let mut c = crc ^ byte;
    for _ in 0..8 {
        c = if c & 0x80 != 0 {
            (c << 1) ^ 0x07
        } else {
            c << 1
        };
    }
    c
}

fn crc16_update(crc: u16, byte: u8) -> u16 {
    let mut c = crc ^ (u16::from(byte) << 8);
    for _ in 0..8 {
        c = if c & 0x8000 != 0 {
            (c << 1) ^ 0x8005
        } else {
            c << 1
        };
    }
    c
}

#[derive(Clone)]
pub(crate) struct Md5 {
    state: [u32; 4],
    count: u64,
    buf: [u8; 64],
    buf_len: usize,
}

impl Md5 {
    pub(crate) fn new() -> Self {
        Self {
            state: [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476],
            count: 0,
            buf: [0u8; 64],
            buf_len: 0,
        }
    }

    pub(crate) fn update(&mut self, data: &[u8]) {
        const K: [u32; 64] = [
            0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
            0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
            0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
            0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
            0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
            0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
            0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
            0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
            0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
            0xeb86d391,
        ];
        const S: [u32; 64] = [
            7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
            5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
            6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
        ];
        self.count = self.count.wrapping_add(data.len() as u64);
        let mut idx = 0usize;
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = need.min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            idx += take;
            if self.buf_len == 64 {
                let block = self.buf;
                md5_block(&mut self.state, &block, &K, &S);
                self.buf_len = 0;
            }
        }
        while idx + 64 <= data.len() {
            let block: [u8; 64] = data[idx..idx + 64].try_into().unwrap();
            md5_block(&mut self.state, &block, &K, &S);
            idx += 64;
        }
        if idx < data.len() {
            let rest = data.len() - idx;
            self.buf[..rest].copy_from_slice(&data[idx..]);
            self.buf_len = rest;
        }
    }

    pub(crate) fn finalize(mut self) -> [u8; 16] {
        const K: [u32; 64] = [
            0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
            0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
            0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
            0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
            0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
            0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
            0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
            0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
            0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
            0xeb86d391,
        ];
        const S: [u32; 64] = [
            7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
            5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
            6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
        ];
        let bit_len = self.count.wrapping_mul(8);
        let mut pad = [0u8; 128];
        let mut pad_len = 0usize;
        pad[..self.buf_len].copy_from_slice(&self.buf[..self.buf_len]);
        pad_len += self.buf_len;
        pad[pad_len] = 0x80;
        pad_len += 1;
        let final_len = if pad_len + 8 <= 64 { 64 } else { 128 };
        let len_pos = final_len - 8;
        if pad_len > len_pos {
            // padding already in second block; zero tail automatically
        }
        pad[len_pos..len_pos + 8].copy_from_slice(&bit_len.to_le_bytes());
        let mut block: [u8; 64] = pad[..64].try_into().unwrap();
        md5_block(&mut self.state, &block, &K, &S);
        if final_len == 128 {
            block = pad[64..128].try_into().unwrap();
            md5_block(&mut self.state, &block, &K, &S);
        }
        let mut out = [0u8; 16];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        out
    }
}

fn md5_block(state: &mut [u32; 4], block: &[u8; 64], k: &[u32; 64], s: &[u32; 64]) {
    let mut m = [0u32; 16];
    for (i, word) in m.iter_mut().enumerate() {
        *word = u32::from_le_bytes([
            block[i * 4],
            block[i * 4 + 1],
            block[i * 4 + 2],
            block[i * 4 + 3],
        ]);
    }
    let (mut a, mut b, mut c, mut d) = (state[0], state[1], state[2], state[3]);
    for i in 0..64 {
        let (f, g) = match i {
            0..=15 => ((b & c) | ((!b) & d), i),
            16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
            32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
            _ => (c ^ (b | (!d)), (7 * i) % 16),
        };
        let temp = d;
        d = c;
        c = b;
        let x = k[i].wrapping_add(a).wrapping_add(f).wrapping_add(m[g]);
        b = b.wrapping_add(x.rotate_left(s[i]));
        a = temp;
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
}
