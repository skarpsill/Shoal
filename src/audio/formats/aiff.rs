//! AIFF / AIFF-C streaming PCM source.
//!
//! Parses IFF `FORM`/`AIFF`/`AIFC`, `COMM`, `SSND` (including offset and
//! padding), 80-bit extended sample rates, and the uncompressed AIFF-C
//! compression types: `NONE`, `twos`, `sowt`, `in24`, `in32`, `23ni`, `42ni`,
//! `fl32`, `fl64`.  Compressed AIFF-C codecs (IMA4, A-law, μ-law, etc.) are
//! recognized as lossy/unsupported and are never decoded as raw PCM.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use super::RawSource;
use crate::audio::dsp::channel::{downmix_frame, ChannelLayout};

#[derive(Clone, Debug)]
pub(crate) struct AiffInfo {
    pub sample_rate: u32,
    pub channels: u16,
    /// Valid bits per sample (for PCM) or 32/64 for IEEE floats.
    pub bits_per_sample: u16,
    pub is_float: bool,
    pub is_lossless: bool,
    pub layout: ChannelLayout,
    pub data_offset: u64,
    pub data_len: u64,
    pub num_frames: u64,
    pub duration: f64,
    pub compression: [u8; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AiffKind {
    PcmBig,
    PcmLittle,
    Float32,
    Float64,
}

struct ParsedAiff {
    info: AiffInfo,
    kind: Option<AiffKind>,
    bytes_per_sample: usize,
}

/// Probe AIFF/AIFF-C metadata for the scanner.
pub(crate) fn probe_aiff(path: &Path) -> Result<AiffInfo, String> {
    let file = File::open(path).map_err(|e| format!("AIFF: {e}"))?;
    let mut reader = BufReader::new(file);
    parse_aiff(&mut reader).map(|parsed| parsed.info)
}

fn parse_aiff(reader: &mut BufReader<File>) -> Result<ParsedAiff, String> {
    let file_len = reader
        .seek(SeekFrom::End(0))
        .map_err(|e| format!("AIFF: seek error: {e}"))?;
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| format!("AIFF: seek error: {e}"))?;
    if file_len < 12 {
        return Err("AIFF: файл слишком короткий".into());
    }
    let mut head = [0u8; 12];
    reader
        .read_exact(&mut head)
        .map_err(|e| format!("AIFF: {e}"))?;
    if &head[0..4] != b"FORM" {
        return Err("AIFF: нет FORM".into());
    }
    let form_type = [head[8], head[9], head[10], head[11]];
    let is_aifc = if &form_type == b"AIFF" {
        false
    } else if &form_type == b"AIFC" {
        true
    } else {
        return Err("AIFF: неизвестный тип FORM".into());
    };
    let form_size = u32::from_be_bytes([head[4], head[5], head[6], head[7]]) as u64;
    let form_end = 8u64
        .checked_add(form_size)
        .ok_or_else(|| "AIFF: переполнение FORM".to_string())?;
    if form_end > file_len || form_end < 12 {
        return Err("AIFF: FORM выходит за конец файла".into());
    }

    let mut pos = 12u64;
    let mut comm: Option<Comm> = None;
    let mut ssnd: Option<(u64, u64)> = None;
    while pos.saturating_add(8) <= form_end {
        reader
            .seek(SeekFrom::Start(pos))
            .map_err(|e| format!("AIFF: seek error: {e}"))?;
        let mut ch = [0u8; 8];
        reader
            .read_exact(&mut ch)
            .map_err(|e| format!("AIFF: обрезан заголовок chunk: {e}"))?;
        let id = [ch[0], ch[1], ch[2], ch[3]];
        let size = u32::from_be_bytes([ch[4], ch[5], ch[6], ch[7]]) as u64;
        let payload_start = pos
            .checked_add(8)
            .ok_or_else(|| "AIFF: переполнение позиции".to_string())?;
        let payload_end = payload_start
            .checked_add(size)
            .ok_or_else(|| "AIFF: переполнение размера chunk".to_string())?;
        if payload_end > form_end || payload_end > file_len {
            return Err("AIFF: chunk выходит за конец файла".into());
        }
        match &id {
            b"COMM" => {
                let min_size = if is_aifc { 22 } else { 18 };
                if size < min_size {
                    return Err("AIFF: слишком короткий COMM".into());
                }
                let read_len = size.min(1024) as usize;
                let mut buf = vec![0u8; read_len];
                reader
                    .read_exact(&mut buf)
                    .map_err(|e| format!("AIFF: обрезан COMM: {e}"))?;
                comm = Some(parse_comm(&buf, is_aifc)?);
            }
            b"SSND" => {
                if size < 8 {
                    return Err("AIFF: слишком короткий SSND".into());
                }
                let mut prefix = [0u8; 8];
                reader
                    .read_exact(&mut prefix)
                    .map_err(|e| format!("AIFF: обрезан SSND: {e}"))?;
                let offset =
                    u32::from_be_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]) as u64;
                if 8u64.saturating_add(offset) > size {
                    return Err("AIFF: SSND offset больше размера данных".into());
                }
                ssnd = Some((payload_start + 8 + offset, size - 8 - offset));
            }
            _ => {}
        }
        pos = if size & 1 != 0 {
            payload_end.saturating_add(1)
        } else {
            payload_end
        };
        if ssnd.is_some() && comm.is_some() {
            break;
        }
    }
    let comm = comm.ok_or_else(|| "AIFF: нет COMM chunk".to_string())?;
    let (data_offset, data_len) = ssnd.ok_or_else(|| "AIFF: нет SSND chunk".to_string())?;

    let (is_float, is_lossless, kind, bits_per_sample, bytes_per_sample, compression) =
        resolve_format(&comm, is_aifc)?;
    if comm.channels == 0 || comm.channels > 8 {
        return Err("AIFF: неподдерживаемое число каналов".into());
    }
    let frame_bytes = u64::from(comm.channels) * bytes_per_sample as u64;
    let needed = comm
        .num_frames
        .checked_mul(frame_bytes)
        .ok_or_else(|| "AIFF: переполнение размера аудио".to_string())?;
    if needed > data_len {
        return Err("AIFF: SSND короче заявленного числа сэмплов".into());
    }
    if comm.sample_rate == 0 || comm.sample_rate > 4_000_000 {
        return Err("AIFF: некорректная частота дискретизации".into());
    }
    let duration = comm.num_frames as f64 / comm.sample_rate as f64;
    let info = AiffInfo {
        sample_rate: comm.sample_rate,
        channels: comm.channels,
        bits_per_sample,
        is_float,
        is_lossless,
        layout: ChannelLayout::from_channel_count(comm.channels as usize),
        data_offset,
        data_len: needed,
        num_frames: comm.num_frames,
        duration,
        compression,
    };
    Ok(ParsedAiff {
        info,
        kind,
        bytes_per_sample,
    })
}

struct Comm {
    channels: u16,
    num_frames: u64,
    sample_size: u16,
    sample_rate: u32,
    compression: [u8; 4],
}

fn parse_comm(buf: &[u8], is_aifc: bool) -> Result<Comm, String> {
    if buf.len() < 18 {
        return Err("AIFF: обрезан COMM".into());
    }
    let channels = u16::from_be_bytes([buf[0], buf[1]]);
    let num_frames = u32::from_be_bytes([buf[2], buf[3], buf[4], buf[5]]) as u64;
    let sample_size = u16::from_be_bytes([buf[6], buf[7]]);
    let sample_rate = parse_extended_rate(&buf[8..18])?;
    let compression = if is_aifc {
        if buf.len() < 22 {
            return Err("AIFF-C: обрезан compression type в COMM".into());
        }
        [buf[18], buf[19], buf[20], buf[21]]
    } else {
        *b"NONE"
    };
    Ok(Comm {
        channels,
        num_frames,
        sample_size,
        sample_rate,
        compression,
    })
}

fn parse_extended_rate(bytes: &[u8]) -> Result<u32, String> {
    if bytes.len() < 10 {
        return Err("AIFF: обрезан 80-bit sample rate".into());
    }
    let sign = bytes[0] & 0x80 != 0;
    let exponent = ((u16::from(bytes[0] & 0x7f)) << 8) | u16::from(bytes[1]);
    let mantissa = u64::from_be_bytes([
        bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], bytes[8], bytes[9],
    ]);
    if exponent == 0x7fff {
        return Err("AIFF: бесконечная/NaN частота дискретизации".into());
    }
    if sign {
        return Err("AIFF: отрицательная частота дискретизации".into());
    }
    if exponent == 0 && mantissa == 0 {
        return Err("AIFF: нулевая частота дискретизации".into());
    }
    let value = if exponent == 0 {
        mantissa as f64 * 2f64.powi(1 - 16383 - 63)
    } else {
        mantissa as f64 * 2f64.powi(i32::from(exponent) - 16383 - 63)
    };
    if !value.is_finite() || value <= 0.0 || value > 4_000_000.0 {
        return Err("AIFF: частота дискретизации вне диапазона".into());
    }
    let rounded = value.round();
    if (value - rounded).abs() > 1e-3 {
        return Err("AIFF: нецелая частота дискретизации".into());
    }
    Ok(rounded as u32)
}

fn resolve_format(
    comm: &Comm,
    is_aifc: bool,
) -> Result<(bool, bool, Option<AiffKind>, u16, usize, [u8; 4]), String> {
    let code = comm.compression;
    let mut upper = code;
    for b in &mut upper {
        *b = b.to_ascii_uppercase();
    }
    let compression = code;
    if !is_aifc {
        // Standard AIFF is always big-endian signed PCM.
        if !(1..=32).contains(&comm.sample_size) {
            return Err("AIFF: неподдерживаемая разрядность".into());
        }
        let bytes = ((comm.sample_size as usize) + 7) / 8;
        return Ok((
            false,
            true,
            Some(AiffKind::PcmBig),
            comm.sample_size,
            bytes,
            compression,
        ));
    }

    let pcm = |kind: AiffKind, bits: u16, bytes: usize| -> Result<_, String> {
        if comm.sample_size == 0 || comm.sample_size > 32 || comm.sample_size > bits {
            return Err("AIFF-C: некорректная разрядность PCM".into());
        }
        Ok((
            false,
            true,
            Some(kind),
            comm.sample_size,
            bytes,
            compression,
        ))
    };
    match &upper {
        b"NONE" | b"TWOS" => {
            if !(1..=32).contains(&comm.sample_size) {
                return Err("AIFF-C: неподдерживаемая разрядность PCM".into());
            }
            let bytes = ((comm.sample_size as usize) + 7) / 8;
            Ok((
                false,
                true,
                Some(AiffKind::PcmBig),
                comm.sample_size,
                bytes,
                compression,
            ))
        }
        b"SOWT" => {
            if !(1..=32).contains(&comm.sample_size) {
                return Err("AIFF-C: неподдерживаемая разрядность sowt".into());
            }
            let bytes = ((comm.sample_size as usize) + 7) / 8;
            Ok((
                false,
                true,
                Some(AiffKind::PcmLittle),
                comm.sample_size,
                bytes,
                compression,
            ))
        }
        b"IN24" => pcm(AiffKind::PcmBig, 24, 3),
        b"42NI" => pcm(AiffKind::PcmLittle, 24, 3),
        b"IN32" => pcm(AiffKind::PcmBig, 32, 4),
        b"23NI" => pcm(AiffKind::PcmLittle, 32, 4),
        b"FL32" => Ok((true, true, Some(AiffKind::Float32), 32, 4, compression)),
        b"FL64" => Ok((true, true, Some(AiffKind::Float64), 64, 8, compression)),
        // Compressed AIFF-C codecs are recognized as lossy/unsupported and
        // are never fed to the raw PCM path.
        _ => Ok((false, false, None, comm.sample_size, 0, compression)),
    }
}

pub(crate) struct AiffRawSource {
    file: BufReader<File>,
    info: AiffInfo,
    kind: AiffKind,
    bytes_per_sample: usize,
    pos_frame: u64,
    total_frames: u64,
    scratch: Vec<u8>,
    exact_bits: Option<u8>,
}

impl AiffRawSource {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("AIFF: {e}"))?;
        let mut reader = BufReader::new(file);
        let parsed = parse_aiff(&mut reader)?;
        let kind = parsed
            .kind
            .ok_or_else(|| "AIFF-C: неподдерживаемый compression type".to_string())?;
        if !parsed.info.is_lossless {
            return Err("AIFF-C: сжатый кодек не является lossless PCM".into());
        }
        let exact_bits = if !parsed.info.is_float && parsed.info.channels <= 2 {
            Some(parsed.info.bits_per_sample.min(32) as u8)
        } else {
            None
        };
        let total_frames = parsed.info.num_frames;
        reader
            .seek(SeekFrom::Start(parsed.info.data_offset))
            .map_err(|e| format!("AIFF: seek error: {e}"))?;
        Ok(Self {
            file: reader,
            info: parsed.info,
            kind,
            bytes_per_sample: parsed.bytes_per_sample,
            pos_frame: 0,
            total_frames,
            scratch: Vec::new(),
            exact_bits,
        })
    }

    fn read_scratch(&mut self, frames: usize) -> bool {
        let block = self
            .bytes_per_sample
            .saturating_mul(self.info.channels as usize);
        let bytes = frames.saturating_mul(block);
        if self.scratch.len() < bytes {
            self.scratch.resize(bytes, 0);
        }
        self.file.read_exact(&mut self.scratch[..bytes]).is_ok()
    }

    fn frame_bytes(&self) -> usize {
        self.bytes_per_sample * self.info.channels as usize
    }
}

impl RawSource for AiffRawSource {
    fn sample_rate(&self) -> u32 {
        self.info.sample_rate
    }

    fn duration(&self) -> f64 {
        self.info.duration
    }

    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        if wanted_frames == 0 {
            return;
        }
        let available = self.total_frames.saturating_sub(self.pos_frame);
        let want = (wanted_frames as u64).min(available) as usize;
        if want == 0 || !self.read_scratch(want) {
            return;
        }
        let block = self.frame_bytes();
        let bps = self.bytes_per_sample;
        let channels = self.info.channels as usize;
        for f in 0..want {
            let frame = &self.scratch[f * block..(f + 1) * block];
            if channels == 1 {
                let v = decode_f64(self.kind, &frame[..bps]);
                out.push(v);
                out.push(v);
            } else if channels == 2 {
                let l = decode_f64(self.kind, &frame[..bps]);
                let r = decode_f64(self.kind, &frame[bps..bps * 2]);
                out.push(l);
                out.push(r);
            } else {
                let mut vals = [0.0f64; 8];
                for (c, slot) in vals.iter_mut().take(channels).enumerate() {
                    let off = c * bps;
                    *slot = decode_f64(self.kind, &frame[off..off + bps]);
                }
                let [l, r] = downmix_frame(&vals[..channels], self.info.layout);
                out.push(l);
                out.push(r);
            }
        }
        self.pos_frame += want as u64;
    }

    fn read_exact_i32(&mut self, out: &mut Vec<i32>, wanted_frames: usize) -> bool {
        if self.exact_bits.is_none() {
            return false;
        }
        if wanted_frames == 0 {
            return true;
        }
        let available = self.total_frames.saturating_sub(self.pos_frame);
        let want = (wanted_frames as u64).min(available) as usize;
        if want == 0 {
            return true;
        }
        if !self.read_scratch(want) {
            return false;
        }
        let block = self.frame_bytes();
        let bps = self.bytes_per_sample;
        let channels = self.info.channels as usize;
        for f in 0..want {
            let frame = &self.scratch[f * block..(f + 1) * block];
            let l = decode_exact(self.kind, &frame[..bps]).unwrap_or(0);
            if channels == 1 {
                out.push(l);
                out.push(l);
            } else {
                let r = decode_exact(self.kind, &frame[bps..bps * 2]).unwrap_or(0);
                out.push(l);
                out.push(r);
            }
        }
        self.pos_frame += want as u64;
        true
    }

    fn exact_bits(&self) -> Option<u8> {
        self.exact_bits
    }

    fn seek(&mut self, secs: f64) {
        let target = if secs.is_finite() {
            if self.info.duration > 0.0 {
                secs.clamp(0.0, self.info.duration)
            } else {
                secs.max(0.0)
            }
        } else {
            0.0
        };
        let frame = ((target * self.info.sample_rate as f64).floor() as u64).min(self.total_frames);
        let offset = self
            .info
            .data_offset
            .saturating_add(frame.saturating_mul(self.frame_bytes() as u64));
        if self.file.seek(SeekFrom::Start(offset)).is_ok() {
            self.pos_frame = frame;
        }
    }
}

fn decode_exact(kind: AiffKind, bytes: &[u8]) -> Option<i32> {
    let n = match kind {
        AiffKind::PcmBig => bytes.len(),
        AiffKind::PcmLittle => bytes.len(),
        _ => return None,
    };
    if n == 0 || n > 4 {
        return None;
    }
    let mut raw = 0u32;
    if kind == AiffKind::PcmBig {
        for &b in bytes {
            raw = (raw << 8) | u32::from(b);
        }
    } else {
        for &b in bytes.iter().rev() {
            raw = (raw << 8) | u32::from(b);
        }
    }
    let shift = 32 - n as u32 * 8;
    Some(raw.wrapping_shl(shift) as i32)
}

fn decode_f64(kind: AiffKind, bytes: &[u8]) -> f64 {
    match kind {
        AiffKind::Float32 => f32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f64,
        AiffKind::Float64 => f64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]),
        _ => decode_exact(kind, bytes).unwrap_or(0) as f64 / 2_147_483_648.0,
    }
}
