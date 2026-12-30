//! WAV / RF64 / BW64 / BWF / Wave64 streaming PCM source.
//!
//! Parses the container headers without loading audio data into memory and
//! streams frames directly from the `data` chunk. Integer PCM (8/16/24/32-bit,
//! including WAVE_FORMAT_EXTENSIBLE valid bits and channel masks) additionally
//! feeds the exact left-justified i32 bypass path. IEEE float 32/64 is kept in
//! f64 without an intermediate f32 round-trip.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use super::RawSource;
use crate::audio::dsp::channel::{downmix_frame, ChannelLayout};

const W64_RIFF_GUID: [u8; 16] = [
    0x72, 0x69, 0x66, 0x66, 0x2e, 0x91, 0xcf, 0x11, 0xa5, 0xd6, 0x28, 0xdb, 0x04, 0xc1, 0x00, 0x00,
];
const W64_WAVE_GUID: [u8; 16] = [
    0x77, 0x61, 0x76, 0x65, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x8a,
];
const W64_FMT_GUID: [u8; 16] = [
    0x66, 0x6d, 0x74, 0x20, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x8a,
];
const W64_DATA_GUID: [u8; 16] = [
    0x64, 0x61, 0x74, 0x61, 0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x8a,
];
const GUID_TAIL: [u8; 12] = [
    0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];
const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xfffe;

#[derive(Clone, Debug, Default)]
pub(crate) struct BextInfo {
    pub description: String,
    pub originator: String,
    pub originator_reference: String,
    pub origination_date: String,
    pub origination_time: String,
    pub time_reference: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub valid_bits: u16,
    pub is_float: bool,
    pub is_lossless: bool,
    pub layout: ChannelLayout,
    pub channel_mask: u32,
    pub data_offset: u64,
    pub data_len: u64,
    pub duration: f64,
    pub block_align: u16,
    pub bext: Option<BextInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WavKind {
    Pcm8,
    Pcm16,
    Pcm24,
    Pcm32,
    Float32,
    Float64,
}

#[derive(Clone, Debug)]
struct FmtFields {
    channels: u16,
    sample_rate: u32,
    block_align: u16,
    bits_per_sample: u16,
    valid_bits: u16,
    channel_mask: u32,
    is_float: bool,
    is_lossless: bool,
    kind: Option<WavKind>,
}

#[derive(Clone, Debug, Default)]
struct Ds64 {
    data_size: u64,
    table: Vec<([u8; 4], u64)>,
}

struct ParsedWav {
    info: WavInfo,
    kind: Option<WavKind>,
}

/// Probe a WAV/RF64/BW64/BWF/Wave64 file for scanner metadata.
pub(crate) fn probe_wav(path: &Path) -> Result<WavInfo, String> {
    let file = File::open(path).map_err(|e| format!("WAV: {e}"))?;
    let mut reader = BufReader::new(file);
    parse_wav(&mut reader).map(|parsed| parsed.info)
}

fn parse_wav<R: Read + Seek>(reader: &mut R) -> Result<ParsedWav, String> {
    let file_len = reader
        .seek(SeekFrom::End(0))
        .map_err(|e| format!("WAV: seek error: {e}"))?;
    if file_len < 12 {
        return Err("WAV: файл слишком короткий".into());
    }
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| format!("WAV: seek error: {e}"))?;
    let mut head = [0u8; 16];
    reader
        .read_exact(&mut head)
        .map_err(|e| format!("WAV: файл обрезан: {e}"))?;
    if &head[0..4] == b"RIFF" || &head[0..4] == b"RF64" || &head[0..4] == b"BW64" {
        parse_riff(reader, file_len)
    } else if head == W64_RIFF_GUID {
        parse_wave64(reader, file_len)
    } else {
        Err("WAV: неизвестный заголовок контейнера".into())
    }
}

fn parse_riff<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ParsedWav, String> {
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| format!("WAV: seek error: {e}"))?;
    let mut header = [0u8; 12];
    reader
        .read_exact(&mut header)
        .map_err(|e| format!("WAV: обрезан заголовок: {e}"))?;
    let is_rf64 = &header[0..4] == b"RF64" || &header[0..4] == b"BW64";
    if &header[8..12] != b"WAVE" {
        return Err("WAV: нет WAVE-формы".into());
    }
    let mut pos = 12u64;
    let mut fmt: Option<FmtFields> = None;
    let mut ds64: Option<Ds64> = None;
    let mut data: Option<(u64, u64)> = None;
    let mut bext: Option<BextInfo> = None;

    while pos.saturating_add(8) <= file_len {
        reader
            .seek(SeekFrom::Start(pos))
            .map_err(|e| format!("WAV: seek error: {e}"))?;
        let mut ch = [0u8; 8];
        reader
            .read_exact(&mut ch)
            .map_err(|e| format!("WAV: обрезанный chunk header: {e}"))?;
        let id = [ch[0], ch[1], ch[2], ch[3]];
        let raw_size = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]) as u64;
        let payload_pos = pos
            .checked_add(8)
            .ok_or_else(|| "WAV: переполнение позиции".to_string())?;

        if &id == b"ds64" {
            if raw_size < 28 {
                return Err("WAV: слишком короткий ds64".into());
            }
            let end = payload_pos
                .checked_add(raw_size)
                .ok_or_else(|| "WAV: переполнение ds64".to_string())?;
            if end > file_len || raw_size > 1_000_000 {
                return Err("WAV: некорректный размер ds64".into());
            }
            let mut buf = vec![0u8; raw_size as usize];
            reader
                .read_exact(&mut buf)
                .map_err(|e| format!("WAV: обрезан ds64: {e}"))?;
            ds64 = Some(parse_ds64(&buf)?);
            pos = align2(end);
            continue;
        }

        let size = if is_rf64 && raw_size == u64::from(u32::MAX) {
            let info = ds64
                .as_ref()
                .ok_or_else(|| "RF64: нет ds64 для 64-битного размера".to_string())?;
            if &id == b"data" {
                info.data_size
            } else {
                info.table
                    .iter()
                    .find(|(table_id, _)| table_id == &id)
                    .map(|(_, size)| *size)
                    .ok_or_else(|| "RF64: размер чанка отсутствует в ds64".to_string())?
            }
        } else {
            raw_size
        };
        let end = payload_pos
            .checked_add(size)
            .ok_or_else(|| "WAV: переполнение размера chunk".to_string())?;
        if end > file_len {
            return Err("WAV: chunk выходит за конец файла".into());
        }

        match &id {
            b"fmt " => {
                if size < 16 {
                    return Err("WAV: слишком короткий fmt".into());
                }
                let read_len = size.min(4096) as usize;
                let mut buf = vec![0u8; read_len];
                reader
                    .read_exact(&mut buf)
                    .map_err(|e| format!("WAV: обрезан fmt: {e}"))?;
                fmt = Some(parse_fmt(&buf)?);
            }
            b"bext" => {
                let read_len = size.min(602) as usize;
                let mut buf = vec![0u8; read_len];
                reader
                    .read_exact(&mut buf)
                    .map_err(|e| format!("WAV: обрезан bext: {e}"))?;
                if let Some(parsed) = parse_bext(&buf) {
                    bext = Some(parsed);
                }
            }
            b"data" => {
                data = Some((payload_pos, size));
                break;
            }
            _ => {}
        }
        pos = align2(end);
    }

    build_parsed(fmt, data, bext)
}

fn parse_wave64<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ParsedWav, String> {
    if file_len < 40 {
        return Err("WAV: файл Wave64 слишком короткий".into());
    }
    reader
        .seek(SeekFrom::Start(24))
        .map_err(|e| format!("WAV: seek error: {e}"))?;
    let mut wave_guid = [0u8; 16];
    reader
        .read_exact(&mut wave_guid)
        .map_err(|e| format!("WAV: обрезан Wave64: {e}"))?;
    if wave_guid != W64_WAVE_GUID {
        return Err("WAV: нет Wave64 WAVE GUID".into());
    }
    let mut pos = 40u64;
    let mut fmt: Option<FmtFields> = None;
    let mut data: Option<(u64, u64)> = None;
    let mut bext: Option<BextInfo> = None;
    while pos.saturating_add(24) <= file_len {
        reader
            .seek(SeekFrom::Start(pos))
            .map_err(|e| format!("WAV: seek error: {e}"))?;
        let mut header = [0u8; 24];
        reader
            .read_exact(&mut header)
            .map_err(|e| format!("WAV: обрезан Wave64 chunk: {e}"))?;
        let guid = &header[0..16];
        let chunk_size = u64::from_le_bytes([
            header[16], header[17], header[18], header[19], header[20], header[21], header[22],
            header[23],
        ]);
        if chunk_size < 24 {
            return Err("WAV: некорректный размер Wave64 chunk".into());
        }
        let payload_pos = pos + 24;
        let payload_len = chunk_size - 24;
        let end = payload_pos
            .checked_add(payload_len)
            .ok_or_else(|| "WAV: переполнение Wave64 chunk".to_string())?;
        if end > file_len {
            return Err("WAV: Wave64 chunk выходит за конец файла".into());
        }
        if guid == W64_FMT_GUID {
            if payload_len < 16 {
                return Err("WAV: слишком короткий Wave64 fmt".into());
            }
            let read_len = payload_len.min(4096) as usize;
            let mut buf = vec![0u8; read_len];
            reader
                .read_exact(&mut buf)
                .map_err(|e| format!("WAV: обрезан Wave64 fmt: {e}"))?;
            fmt = Some(parse_fmt(&buf)?);
        } else if guid == W64_DATA_GUID {
            data = Some((payload_pos, payload_len));
            break;
        } else if header[0..4] == *b"bext" {
            let read_len = payload_len.min(602) as usize;
            let mut buf = vec![0u8; read_len];
            reader
                .read_exact(&mut buf)
                .map_err(|e| format!("WAV: обрезан Wave64 bext: {e}"))?;
            bext = parse_bext(&buf);
        }
        let mut next = pos + chunk_size;
        if next % 8 != 0 {
            next = next.saturating_add(8 - next % 8);
        }
        if next <= pos {
            return Err("WAV: позиция Wave64 не продвигается".into());
        }
        pos = next;
    }
    build_parsed(fmt, data, bext)
}

fn build_parsed(
    fmt: Option<FmtFields>,
    data: Option<(u64, u64)>,
    bext: Option<BextInfo>,
) -> Result<ParsedWav, String> {
    let fmt = fmt.ok_or_else(|| "WAV: нет fmt chunk".to_string())?;
    let (data_offset, data_len) = data.ok_or_else(|| "WAV: нет data chunk".to_string())?;
    let block_align = fmt.block_align.max(1) as u64;
    let frames = data_len / block_align;
    let duration = frames as f64 / fmt.sample_rate as f64;
    let layout = ChannelLayout::from_channel_count(fmt.channels as usize);
    let info = WavInfo {
        sample_rate: fmt.sample_rate,
        channels: fmt.channels,
        bits_per_sample: fmt.bits_per_sample,
        valid_bits: fmt.valid_bits,
        is_float: fmt.is_float,
        is_lossless: fmt.is_lossless,
        layout,
        channel_mask: fmt.channel_mask,
        data_offset,
        data_len,
        duration,
        block_align: fmt.block_align,
        bext,
    };
    Ok(ParsedWav {
        info,
        kind: fmt.kind,
    })
}

fn parse_ds64(buf: &[u8]) -> Result<Ds64, String> {
    if buf.len() < 28 {
        return Err("WAV: короткий ds64".into());
    }
    let data_size = u64::from_le_bytes([
        buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
    ]);
    let table_len = u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]) as usize;
    let required = 28usize
        .checked_add(table_len.saturating_mul(12))
        .ok_or_else(|| "WAV: переполнение ds64".to_string())?;
    if buf.len() < required {
        return Err("WAV: таблица ds64 обрезана".into());
    }
    let mut table = Vec::with_capacity(table_len.min(256));
    for i in 0..table_len.min(256) {
        let off = 28 + i * 12;
        let id = [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]];
        let size = u64::from_le_bytes([
            buf[off + 4],
            buf[off + 5],
            buf[off + 6],
            buf[off + 7],
            buf[off + 8],
            buf[off + 9],
            buf[off + 10],
            buf[off + 11],
        ]);
        table.push((id, size));
    }
    Ok(Ds64 { data_size, table })
}

fn le_u16(data: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([data[off], data[off + 1]])
}

fn le_u32(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

fn parse_fmt(data: &[u8]) -> Result<FmtFields, String> {
    if data.len() < 16 {
        return Err("WAV: fmt короче 16 байт".into());
    }
    let raw_tag = le_u16(data, 0);
    let channels = le_u16(data, 2);
    let sample_rate = le_u32(data, 4);
    let block_align = le_u16(data, 12);
    let bits_per_sample = le_u16(data, 14);
    if channels == 0 || sample_rate == 0 || block_align == 0 || bits_per_sample == 0 {
        return Err("WAV: нулевые параметры fmt".into());
    }
    let mut tag = raw_tag;
    let mut valid_bits = bits_per_sample;
    let mut channel_mask = 0u32;
    if raw_tag == WAVE_FORMAT_EXTENSIBLE {
        if data.len() < 40 || le_u16(data, 16) < 22 {
            return Err("WAV: обрезан WAVEFORMATEXTENSIBLE".into());
        }
        let valid_field = le_u16(data, 18);
        if valid_field > 0 {
            valid_bits = valid_field;
        }
        channel_mask = le_u32(data, 20);
        let subformat = &data[24..40];
        let first = le_u32(subformat, 0);
        if first == 1 && subformat[4..16] == GUID_TAIL {
            tag = WAVE_FORMAT_PCM;
        } else if first == 3 && subformat[4..16] == GUID_TAIL {
            tag = WAVE_FORMAT_IEEE_FLOAT;
        } else {
            tag = 0;
        }
    }
    if valid_bits == 0 {
        valid_bits = bits_per_sample;
    }
    if valid_bits > bits_per_sample {
        return Err("WAV: valid bits больше контейнера".into());
    }
    let (is_float, is_lossless, kind) = if tag == WAVE_FORMAT_PCM {
        let bytes = ((bits_per_sample + 7) / 8) as u16;
        if channels
            .checked_mul(bytes)
            .map_or(true, |need| block_align < need)
        {
            return Err("WAV: block_align меньше размера кадра".into());
        }
        let kind = match bits_per_sample {
            8 => Some(WavKind::Pcm8),
            16 => Some(WavKind::Pcm16),
            24 => Some(WavKind::Pcm24),
            32 => Some(WavKind::Pcm32),
            _ => None,
        };
        let ok = kind.is_some() && valid_bits <= 32;
        (false, ok, kind)
    } else if tag == WAVE_FORMAT_IEEE_FLOAT {
        let bytes = ((bits_per_sample + 7) / 8) as u16;
        if channels
            .checked_mul(bytes)
            .map_or(true, |need| block_align < need)
        {
            return Err("WAV: block_align меньше размера float-кадра".into());
        }
        let kind = match bits_per_sample {
            32 => Some(WavKind::Float32),
            64 => Some(WavKind::Float64),
            _ => None,
        };
        (true, kind.is_some(), kind)
    } else {
        // ADPCM, A-law, mu-law and other compressed WAV codecs are parsed for
        // metadata, but are explicitly not lossless PCM.
        (false, false, None)
    };
    Ok(FmtFields {
        channels,
        sample_rate,
        block_align,
        bits_per_sample,
        valid_bits,
        channel_mask,
        is_float,
        is_lossless,
        kind,
    })
}

fn parse_bext(data: &[u8]) -> Option<BextInfo> {
    if data.len() < 346 {
        return None;
    }
    let field = |range: std::ops::Range<usize>| -> String {
        String::from_utf8_lossy(&data[range])
            .trim_matches(|c: char| c == '\0' || c.is_whitespace())
            .to_string()
    };
    let low = le_u32(data, 338) as u64;
    let high = le_u32(data, 342) as u64;
    Some(BextInfo {
        description: field(0..256),
        originator: field(256..288),
        originator_reference: field(288..320),
        origination_date: field(320..330),
        origination_time: field(330..338),
        time_reference: (high << 32) | low,
    })
}

fn align2(value: u64) -> u64 {
    if value & 1 != 0 {
        value.saturating_add(1)
    } else {
        value
    }
}

pub(crate) struct WavRawSource {
    file: BufReader<File>,
    info: WavInfo,
    kind: WavKind,
    pos_frame: u64,
    total_frames: u64,
    scratch: Vec<u8>,
    exact_bits: Option<u8>,
}

impl WavRawSource {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("WAV: {e}"))?;
        let mut reader = BufReader::new(file);
        let parsed = parse_wav(&mut reader)?;
        let kind = parsed
            .kind
            .ok_or_else(|| "WAV: неподдерживаемый кодек (не PCM/IEEE float)".to_string())?;
        if !parsed.info.is_lossless {
            return Err("WAV: сжатый WAV-кодек не является lossless PCM".into());
        }
        let total_frames = parsed.info.data_len / parsed.info.block_align.max(1) as u64;
        let exact_bits = if !parsed.info.is_float && parsed.info.channels <= 2 {
            Some(parsed.info.valid_bits.min(32) as u8)
        } else {
            None
        };
        reader
            .seek(SeekFrom::Start(parsed.info.data_offset))
            .map_err(|e| format!("WAV: seek error: {e}"))?;
        Ok(Self {
            file: reader,
            info: parsed.info,
            kind,
            pos_frame: 0,
            total_frames,
            scratch: Vec::new(),
            exact_bits,
        })
    }

    fn bytes_per_sample(&self) -> usize {
        ((self.info.bits_per_sample as usize) + 7) / 8
    }

    fn read_scratch(&mut self, frames: usize) -> bool {
        let bytes = frames.saturating_mul(self.info.block_align as usize);
        if self.scratch.len() < bytes {
            self.scratch.resize(bytes, 0);
        }
        self.file.read_exact(&mut self.scratch[..bytes]).is_ok()
    }

    fn push_downmixed_f64(&self, frame: &[u8], out: &mut Vec<f64>) {
        let channels = self.info.channels as usize;
        let bps = self.bytes_per_sample();
        let max_stack = 8usize;
        let [l, r] = if channels <= max_stack {
            let mut vals = [0.0f64; 8];
            for (c, slot) in vals.iter_mut().take(channels).enumerate() {
                let off = c * bps;
                *slot = decode_f64(self.kind, &frame[off..off + bps]);
            }
            downmix_frame(&vals[..channels], self.info.layout)
        } else {
            let mut vals = vec![0.0f64; channels];
            for (c, slot) in vals.iter_mut().enumerate() {
                let off = c * bps;
                *slot = decode_f64(self.kind, &frame[off..off + bps]);
            }
            downmix_frame(&vals, self.info.layout)
        };
        out.push(l);
        out.push(r);
    }
}

impl RawSource for WavRawSource {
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
        let block_align = self.info.block_align as usize;
        let bps = self.bytes_per_sample();
        let channels = self.info.channels as usize;
        for f in 0..want {
            let frame = &self.scratch[f * block_align..(f + 1) * block_align];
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
                self.push_downmixed_f64(frame, out);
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
        let block_align = self.info.block_align as usize;
        let bps = self.bytes_per_sample();
        let channels = self.info.channels as usize;
        for f in 0..want {
            let frame = &self.scratch[f * block_align..(f + 1) * block_align];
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
            .saturating_add(frame.saturating_mul(self.info.block_align as u64));
        if self.file.seek(SeekFrom::Start(offset)).is_ok() {
            self.pos_frame = frame;
        }
    }
}

fn decode_exact(kind: WavKind, bytes: &[u8]) -> Option<i32> {
    match kind {
        WavKind::Pcm8 => Some(((bytes[0] as i32) - 128) << 24),
        WavKind::Pcm16 => {
            let v = i16::from_le_bytes([bytes[0], bytes[1]]) as i32;
            Some(v << 16)
        }
        WavKind::Pcm24 => {
            let v = (bytes[0] as u32) | ((bytes[1] as u32) << 8) | ((bytes[2] as u32) << 16);
            Some((v.wrapping_shl(8)) as i32)
        }
        WavKind::Pcm32 => Some(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
        WavKind::Float32 | WavKind::Float64 => None,
    }
}

fn decode_f64(kind: WavKind, bytes: &[u8]) -> f64 {
    match kind {
        WavKind::Float32 => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f64,
        WavKind::Float64 => f64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]),
        _ => decode_exact(kind, bytes).unwrap_or(0) as f64 / 2_147_483_648.0,
    }
}
