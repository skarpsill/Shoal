use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use super::dsd_fir::{dsd_downmix, DsdChannelState, DsdDecimator};
use super::wavpack::WavPackDsdReader;
use super::RawSource;
use crate::audio::types::DsdPcmRatio;

pub(crate) const MAX_DSD_CHANNELS: usize = 8;
const DSD_DECIMATION: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DsdKind {
    Dsf,
    Dff,
}

/// Streaming DSD bit reader. Every `read_frame` call returns 16 consecutive
/// DSD bits per channel as two temporal bytes (oldest bit = bit 7 of byte 0).
/// That is the layout needed directly by DoP and by the PCM decimator.
pub(crate) struct DsdFileReader {
    file: BufReader<File>,
    kind: DsdKind,
    pub(crate) channels: usize,
    pub(crate) sample_rate: u32,
    bits_per_sample: u8,
    total_bits: u64,
    bit_pos: u64,
    data_start: u64,
    data_len: u64,
    block_size: usize,
    dsf_block: u64,
    dsf_blocks: u64,
    dsf_block_valid: bool,
    dsf_pos_bytes: usize,
    dsf_buf: Vec<u8>,
    dff_pos: u64,
}

impl DsdFileReader {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("Не удалось открыть DSD-файл: {e}"))?;
        let mut file = BufReader::with_capacity(1 << 16, file);
        let mut magic = [0u8; 4];
        file.read_exact(&mut magic)
            .map_err(|e| format!("Не удалось прочитать заголовок DSD: {e}"))?;
        match &magic {
            b"DSD " => Self::open_dsf(file),
            b"FRM8" => Self::open_dff(file),
            _ => Err("Файл не является DSF или DFF (DSDIFF)".to_string()),
        }
    }

    fn open_dsf(mut file: BufReader<File>) -> Result<Self, String> {
        // The 4-byte "DSD " magic has already been consumed.
        let mut header = [0u8; 24];
        file.read_exact(&mut header)
            .map_err(|e| format!("Повреждён заголовок DSF: {e}"))?;
        let header_size = u64::from_le_bytes(header[0..8].try_into().unwrap());
        if header_size != 28 {
            return Err("Некорректный размер заголовка DSF".to_string());
        }
        let file_len = file
            .seek(SeekFrom::End(0))
            .map_err(|e| format!("Ошибка чтения DSF: {e}"))?;

        let mut fmt: Option<(usize, u32, u8, u64, usize)> = None;
        let mut data: Option<(u64, u64)> = None;
        let mut pos = 28u64;
        while pos.saturating_add(12) <= file_len {
            file.seek(SeekFrom::Start(pos))
                .map_err(|e| format!("Ошибка чтения DSF: {e}"))?;
            let mut ch = [0u8; 12];
            if file.read_exact(&mut ch).is_err() {
                break;
            }
            let size = u64::from_le_bytes(ch[4..12].try_into().unwrap());
            if size < 12 {
                break;
            }
            let payload_start = pos + 12;
            let payload_len = size - 12;
            match &ch[0..4] {
                b"fmt " => {
                    if payload_len < 40 {
                        return Err("Повреждён блок fmt в DSF".to_string());
                    }
                    let mut p = [0u8; 40];
                    file.read_exact(&mut p)
                        .map_err(|e| format!("Повреждён блок fmt в DSF: {e}"))?;
                    let version = u32::from_le_bytes(p[0..4].try_into().unwrap());
                    let format_id = u32::from_le_bytes(p[4..8].try_into().unwrap());
                    if version != 1 || format_id != 0 {
                        return Err("Поддерживается только несжатый DSF версии 1".to_string());
                    }
                    let channels = u32::from_le_bytes(p[12..16].try_into().unwrap()) as usize;
                    let rate = u32::from_le_bytes(p[16..20].try_into().unwrap());
                    let bits = u32::from_le_bytes(p[20..24].try_into().unwrap()) as u8;
                    let sample_count = u64::from_le_bytes(p[24..32].try_into().unwrap());
                    let block_size = u32::from_le_bytes(p[32..36].try_into().unwrap()) as usize;
                    fmt = Some((channels, rate, bits, sample_count, block_size));
                }
                b"data" => {
                    let available = file_len.saturating_sub(payload_start);
                    data = Some((payload_start, payload_len.min(available)));
                    break;
                }
                _ => {}
            }
            pos = pos.saturating_add(size);
        }

        let (channels, rate, bits, mut total_bits, block_size) =
            fmt.ok_or_else(|| "В DSF-файле нет блока fmt".to_string())?;
        let (data_start, data_len) =
            data.ok_or_else(|| "В DSF-файле нет звукового блока data".to_string())?;
        if !(1..=MAX_DSD_CHANNELS).contains(&channels) {
            return Err(format!("Неподдерживаемое число каналов DSD: {channels}"));
        }
        if rate == 0 {
            return Err("Некорректная частота DSD".to_string());
        }
        if bits != 1 && bits != 8 {
            return Err(format!("Неподдерживаемая разрядность DSF: {bits}"));
        }
        let align = if bits == 1 { 2 } else { 16 };
        if block_size == 0 || block_size % align != 0 {
            return Err("Некорректный размер блока DSF".to_string());
        }
        if data_len == 0 {
            return Err("Пустой звуковой блок DSF".to_string());
        }
        let bytes_per_channel = data_len / channels as u64;
        let capacity_bits = if bits == 1 {
            bytes_per_channel.saturating_mul(8)
        } else {
            bytes_per_channel
        };
        if total_bits == 0 {
            total_bits = capacity_bits;
        }
        if total_bits > capacity_bits {
            return Err("sample_count превышает размер звукового блока DSF".to_string());
        }

        let bytes_per_block = (block_size as u64).saturating_mul(channels as u64);
        let dsf_blocks = data_len.div_ceil(bytes_per_block).max(1);
        Ok(Self {
            file,
            kind: DsdKind::Dsf,
            channels,
            sample_rate: rate,
            bits_per_sample: bits,
            total_bits,
            bit_pos: 0,
            data_start,
            data_len,
            block_size,
            dsf_block: 0,
            dsf_blocks,
            dsf_block_valid: false,
            dsf_pos_bytes: 0,
            dsf_buf: vec![0u8; bytes_per_block as usize],
            dff_pos: 0,
        })
    }

    fn open_dff(mut file: BufReader<File>) -> Result<Self, String> {
        // The 4-byte "FRM8" magic has already been consumed.
        let mut size_bytes = [0u8; 8];
        file.read_exact(&mut size_bytes)
            .map_err(|e| format!("Повреждён заголовок DFF: {e}"))?;
        let mut form = [0u8; 4];
        file.read_exact(&mut form)
            .map_err(|e| format!("Повреждён заголовок DFF: {e}"))?;
        if &form != b"DSD " {
            return Err("DFF-файл не содержит форму DSD".to_string());
        }
        let file_len = file
            .seek(SeekFrom::End(0))
            .map_err(|e| format!("Ошибка чтения DFF: {e}"))?;

        let mut channels: Option<usize> = None;
        let mut rate: Option<u32> = None;
        let mut compressed = false;
        let mut data: Option<(u64, u64)> = None;

        // "FRM8" (4) + size (8) + form type "DSD " (4) precede the first chunk.
        let mut pos = 16u64;
        while pos.saturating_add(12) <= file_len {
            file.seek(SeekFrom::Start(pos))
                .map_err(|e| format!("Ошибка чтения DFF: {e}"))?;
            let mut ch = [0u8; 12];
            if file.read_exact(&mut ch).is_err() {
                break;
            }
            let chunk_size = u64::from_be_bytes(ch[4..12].try_into().unwrap());
            let payload_start = pos + 12;
            let available = file_len.saturating_sub(payload_start);
            let payload_len = chunk_size.min(available);
            match &ch[0..4] {
                b"PROP" => {
                    if payload_len < 4 {
                        return Err("Повреждён блок PROP в DFF".to_string());
                    }
                    file.seek(SeekFrom::Start(payload_start))
                        .map_err(|e| format!("Ошибка чтения DFF: {e}"))?;
                    let mut pform = [0u8; 4];
                    file.read_exact(&mut pform)
                        .map_err(|e| format!("Повреждён блок PROP в DFF: {e}"))?;
                    if &pform != b"SND " {
                        return Err("DFF PROP не содержит звуковую форму SND".to_string());
                    }
                    let prop_end = payload_start + payload_len;
                    let mut sp = payload_start + 4;
                    while sp.saturating_add(12) <= prop_end {
                        file.seek(SeekFrom::Start(sp))
                            .map_err(|e| format!("Ошибка чтения DFF: {e}"))?;
                        let mut sh = [0u8; 12];
                        if file.read_exact(&mut sh).is_err() {
                            break;
                        }
                        let ssize = u64::from_be_bytes(sh[4..12].try_into().unwrap());
                        let sdata = sp + 12;
                        let slen = ssize.min(prop_end.saturating_sub(sdata));
                        match &sh[0..4] {
                            b"FS  " if slen >= 4 => {
                                let mut b = [0u8; 4];
                                file.read_exact(&mut b)
                                    .map_err(|e| format!("Ошибка чтения DFF: {e}"))?;
                                rate = Some(u32::from_be_bytes(b));
                            }
                            b"CHNL" if slen >= 2 => {
                                let mut b = [0u8; 2];
                                file.read_exact(&mut b)
                                    .map_err(|e| format!("Ошибка чтения DFF: {e}"))?;
                                channels = Some(u16::from_be_bytes(b) as usize);
                            }
                            b"CMPR" if slen >= 4 => {
                                let mut b = [0u8; 4];
                                file.read_exact(&mut b)
                                    .map_err(|e| format!("Ошибка чтения DFF: {e}"))?;
                                if &b != b"DSD " {
                                    compressed = true;
                                }
                            }
                            _ => {}
                        }
                        sp = sdata.saturating_add(ssize).saturating_add(ssize & 1);
                    }
                }
                b"DSD " => {
                    data = Some((payload_start, payload_len));
                    break;
                }
                b"DST " => {
                    return Err(
                        "DFF с сжатием DST пока не поддерживается — используйте DSF или несжатый DFF"
                            .to_string(),
                    );
                }
                _ => {}
            }
            pos = payload_start
                .saturating_add(chunk_size)
                .saturating_add(chunk_size & 1);
        }

        if compressed {
            return Err(
                "DFF с сжатием DST пока не поддерживается — используйте DSF или несжатый DFF"
                    .to_string(),
            );
        }
        let channels =
            channels.ok_or_else(|| "В DFF-файле не указано число каналов".to_string())?;
        let rate =
            rate.ok_or_else(|| "В DFF-файле не указана частота дискретизации".to_string())?;
        let (data_start, data_len) =
            data.ok_or_else(|| "В DFF-файле нет звукового блока DSD".to_string())?;
        if !(1..=MAX_DSD_CHANNELS).contains(&channels) {
            return Err(format!("Неподдерживаемое число каналов DSD: {channels}"));
        }
        if rate == 0 || data_len == 0 {
            return Err("Некорректные параметры DFF".to_string());
        }
        let bytes_per_group = channels as u64;
        if data_len < bytes_per_group {
            return Err("Звуковой блок DFF короче одного межканального кадра".to_string());
        }
        file.seek(SeekFrom::Start(data_start))
            .map_err(|e| format!("DFF: {e}"))?;
        let total_bits = (data_len / bytes_per_group).saturating_mul(8);
        Ok(Self {
            file,
            kind: DsdKind::Dff,
            channels,
            sample_rate: rate,
            bits_per_sample: 1,
            total_bits,
            bit_pos: 0,
            data_start,
            data_len,
            block_size: 0,
            dsf_block: 0,
            dsf_blocks: 0,
            dsf_block_valid: false,
            dsf_pos_bytes: 0,
            dsf_buf: Vec::new(),
            dff_pos: 0,
        })
    }

    pub(crate) fn duration(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.total_bits as f64 / self.sample_rate as f64
        }
    }

    fn load_dsf_block(&mut self) -> bool {
        if self.dsf_block >= self.dsf_blocks {
            self.dsf_block_valid = false;
            return false;
        }
        let offset = self.data_start.saturating_add(
            self.dsf_block
                .saturating_mul(self.block_size as u64 * self.channels as u64),
        );
        if self.file.seek(SeekFrom::Start(offset)).is_err() {
            self.dsf_block_valid = false;
            return false;
        }
        self.dsf_buf.fill(0);
        let mut got = 0usize;
        while got < self.dsf_buf.len() {
            match self.file.read(&mut self.dsf_buf[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(_) => break,
            }
        }
        if got == 0 {
            self.dsf_block_valid = false;
            return false;
        }
        self.dsf_pos_bytes = 0;
        self.dsf_block_valid = true;
        true
    }

    /// Reads the next 16 DSD bits for every channel. Returns false at EOF.
    pub(crate) fn read_frame(&mut self, out: &mut [[u8; 2]; MAX_DSD_CHANNELS]) -> bool {
        if self.bit_pos >= self.total_bits {
            return false;
        }
        match self.kind {
            DsdKind::Dsf => {
                let need = if self.bits_per_sample == 1 { 2 } else { 16 };
                if !self.dsf_block_valid && !self.load_dsf_block() {
                    return false;
                }
                if self.dsf_pos_bytes + need > self.block_size {
                    self.dsf_block = self.dsf_block.saturating_add(1);
                    self.dsf_block_valid = false;
                    if !self.load_dsf_block() {
                        return false;
                    }
                }
                for ch in 0..self.channels {
                    let base = ch * self.block_size + self.dsf_pos_bytes;
                    if base + need > self.dsf_buf.len() {
                        return false;
                    }
                    if self.bits_per_sample == 1 {
                        // DSF 1-bit data is stored LSB-first; DoP and FIR want
                        // temporal bytes with the oldest sample in bit 7.
                        out[ch] = [
                            self.dsf_buf[base].reverse_bits(),
                            self.dsf_buf[base + 1].reverse_bits(),
                        ];
                    } else {
                        let mut payload: u16 = 0;
                        for j in 0..16 {
                            let bit = (self.dsf_buf[base + j] & 1) as u16;
                            payload |= bit << (15 - j);
                        }
                        out[ch] = [(payload >> 8) as u8, payload as u8];
                    }
                }
                self.dsf_pos_bytes += need;
            }
            DsdKind::Dff => {
                // DFF stores bytes channel-interleaved and MSB-first.
                let need = 2 * self.channels;
                if self.dff_pos.saturating_add(need as u64) > self.data_len {
                    return false;
                }
                // open_dff and seek_frame position the buffered reader. Sequential
                // reads must not invalidate its read-ahead on every stereo frame.
                let mut tmp = [0u8; MAX_DSD_CHANNELS * 2];
                if self.file.read_exact(&mut tmp[..need]).is_err() {
                    return false;
                }
                for ch in 0..self.channels {
                    out[ch] = [tmp[ch], tmp[ch + self.channels]];
                }
                self.dff_pos = self.dff_pos.saturating_add(need as u64);
            }
        }
        self.bit_pos = self.bit_pos.saturating_add(16);
        true
    }

    /// Seek to an output frame (16 DSD bits per channel per frame).
    pub(crate) fn seek_frame(&mut self, frame: u64) {
        let target = frame.saturating_mul(16).min(self.total_bits);
        self.bit_pos = target;
        match self.kind {
            DsdKind::Dsf => {
                let samples_per_block = if self.bits_per_sample == 1 {
                    (self.block_size as u64).saturating_mul(8)
                } else {
                    self.block_size as u64
                }
                .max(1);
                self.dsf_block = target / samples_per_block;
                let off_samples = target % samples_per_block;
                let pos_bytes = if self.bits_per_sample == 1 {
                    (off_samples / 8) as usize
                } else {
                    off_samples as usize
                };
                self.dsf_block_valid = false;
                let _ = self.load_dsf_block();
                self.dsf_pos_bytes = pos_bytes.min(self.block_size);
            }
            DsdKind::Dff => {
                let byte_group = target / 8;
                self.dff_pos = byte_group
                    .saturating_mul(self.channels as u64)
                    .min(self.data_len);
                if self
                    .file
                    .seek(SeekFrom::Start(
                        self.data_start.saturating_add(self.dff_pos),
                    ))
                    .is_err()
                {
                    self.dff_pos = self.data_len;
                }
            }
        }
    }
}

/// Converts DSD to PCM via the lookup-table FIR decimator at DSD/16 or DSD/8
/// (DSD64: 176.4 kHz in X16 mode, 352.8 kHz in X8 mode).
pub(crate) struct DsdRawSource {
    reader: DsdFileReader,
    ratio: DsdPcmRatio,
    out_rate: u32,
    duration: f64,
    decimator: &'static DsdDecimator,
    states: Vec<DsdChannelState>,
    frame_buf: [[u8; 2]; MAX_DSD_CHANNELS],
    // At 8× there are two PCM frames per 16-bit DSD group.
    second_half: bool,
}

impl DsdRawSource {
    pub(crate) fn open(path: &Path, ratio: DsdPcmRatio) -> Result<Self, String> {
        let reader = DsdFileReader::open(path)?;
        let out_rate = (reader.sample_rate / ratio.decimation()).max(1);
        let duration = reader.duration();
        let channels = reader.channels;
        let decimator = DsdDecimator::for_ratio(ratio);
        let states = (0..channels).map(|_| decimator.new_state()).collect();
        Ok(Self {
            reader,
            ratio,
            out_rate,
            duration,
            decimator,
            states,
            frame_buf: [[0u8; 2]; MAX_DSD_CHANNELS],
            second_half: false,
        })
    }
}

impl RawSource for DsdRawSource {
    fn sample_rate(&self) -> u32 {
        self.out_rate
    }

    fn duration(&self) -> f64 {
        self.duration
    }

    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        // DsdFileReader::read_frame yields 16 bits (2 bytes) per channel.
        // X16 consumes both bytes for one output frame; X8 emits two frames.
        let bytes_per_output = (self.ratio.decimation() / 8) as usize;
        let outputs_per_read = 2 / bytes_per_output;
        let mut produced = 0usize;
        while produced < wanted_frames {
            if !self.second_half && !self.reader.read_frame(&mut self.frame_buf) {
                break;
            }
            let first = usize::from(std::mem::take(&mut self.second_half));
            for k in first..outputs_per_read {
                if produced >= wanted_frames {
                    self.second_half = true;
                    break;
                }
                let mut vals = [0.0f64; MAX_DSD_CHANNELS];
                for ch in 0..self.reader.channels {
                    let state = &mut self.states[ch];
                    let mut value = 0.0f64;
                    for b in 0..bytes_per_output {
                        let byte = self.frame_buf[ch][k * bytes_per_output + b];
                        if b + 1 == bytes_per_output {
                            value = self.decimator.push_byte(state, byte);
                        } else {
                            self.decimator.push_byte_only(state, byte);
                        }
                    }
                    vals[ch] = value;
                }
                let (l, r) = dsd_downmix(&vals[..self.reader.channels]);
                out.push(l);
                out.push(r);
                produced += 1;
            }
        }
    }

    fn seek(&mut self, secs: f64) {
        let target = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
        let frame = (target * self.out_rate as f64).floor() as u64;
        let per_group = 16 / u64::from(self.ratio.decimation());
        self.reader.seek_frame(frame / per_group);
        self.second_half = frame % per_group != 0 && self.reader.read_frame(&mut self.frame_buf);
        for state in &mut self.states {
            *state = self.decimator.new_state();
        }
    }
}

/// Unified raw DSD bitstream reader for DoP and native DSD output.
/// Works for plain DSF/DFF files and for WavPack DSD (.wv).
enum DsdStreamReader {
    File(DsdFileReader),
    WavPack(WavPackDsdReader),
}

impl DsdStreamReader {
    fn open(path: &Path) -> Result<Self, String> {
        let is_wv = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("wv"))
            .unwrap_or(false);
        if is_wv {
            Ok(Self::WavPack(WavPackDsdReader::open(path)?))
        } else {
            Ok(Self::File(DsdFileReader::open(path)?))
        }
    }

    fn channels(&self) -> usize {
        match self {
            Self::File(reader) => reader.channels,
            Self::WavPack(reader) => reader.channels,
        }
    }

    fn dsd_rate(&self) -> u32 {
        match self {
            Self::File(reader) => reader.sample_rate,
            Self::WavPack(reader) => reader.native_rate,
        }
    }

    fn duration(&self) -> f64 {
        match self {
            Self::File(reader) => reader.duration(),
            Self::WavPack(reader) => reader.duration,
        }
    }

    fn read_frame16(&mut self, out: &mut [[u8; 2]; 2]) -> bool {
        match self {
            Self::File(reader) => {
                let mut frames = [[0u8; 2]; MAX_DSD_CHANNELS];
                if !reader.read_frame(&mut frames) {
                    return false;
                }
                out[0] = frames[0];
                out[1] = frames[1];
                true
            }
            Self::WavPack(reader) => reader.read_frame16(out),
        }
    }

    fn seek_frame16(&mut self, frame: u64) {
        match self {
            Self::File(reader) => reader.seek_frame(frame),
            Self::WavPack(reader) => reader.seek_bytes(frame.saturating_mul(2)),
        }
    }

    fn decode_error(&self) -> Option<String> {
        match self {
            Self::File(_) => None,
            Self::WavPack(reader) => reader.decode_error(),
        }
    }
}

pub(crate) struct DsdDopSource {
    reader: DsdStreamReader,
    pub(crate) dsd_rate: u32,
    pub(crate) sample_rate: u32,
    pub(crate) duration: f64,
}

impl DsdDopSource {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let reader = DsdStreamReader::open(path)?;
        if reader.channels() != 2 {
            return Err("DoP в этой версии поддерживает только стерео DSD".to_string());
        }
        let dsd_rate = reader.dsd_rate();
        if dsd_rate % DSD_DECIMATION != 0 {
            return Err("Частота DSD не делится на 16 для DoP".to_string());
        }
        let sample_rate = dsd_rate / DSD_DECIMATION;
        let duration = reader.duration();
        Ok(Self {
            reader,
            dsd_rate,
            sample_rate,
            duration,
        })
    }

    pub(crate) fn read_frame(&mut self, out: &mut [[u8; 2]; 2]) -> bool {
        self.reader.read_frame16(out)
    }

    pub(crate) fn seek(&mut self, secs: f64) {
        let target = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
        let frame = (target * self.sample_rate as f64).floor() as u64;
        self.reader.seek_frame16(frame);
    }

    pub(crate) fn decode_error(&self) -> Option<String> {
        self.reader.decode_error()
    }
}

/// Raw DSD source for Linux ALSA `DSD_U32_BE`: each 32-bit word carries four
/// temporal DSD bytes per channel (oldest byte first on the wire).
pub(crate) struct DsdNativeSource {
    reader: DsdStreamReader,
    pub(crate) dsd_rate: u32,
    pub(crate) word_rate: u32,
}

impl DsdNativeSource {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let reader = DsdStreamReader::open(path)?;
        if reader.channels() != 2 {
            return Err("Native DSD в этой версии поддерживает только стерео DSD".to_string());
        }
        let dsd_rate = reader.dsd_rate();
        if dsd_rate == 0 || dsd_rate % 32 != 0 {
            return Err("Частота DSD не делится на 32 для native DSD".to_string());
        }
        let word_rate = dsd_rate / 32;
        Ok(Self {
            reader,
            dsd_rate,
            word_rate,
        })
    }

    pub(crate) fn read_word(&mut self, out: &mut [[u8; 4]; 2]) -> bool {
        let mut first = [[0u8; 2]; 2];
        if !self.reader.read_frame16(&mut first) {
            return false;
        }
        let mut second = [[0x69u8; 2]; 2];
        if !self.reader.read_frame16(&mut second) {
            second = [[0x69, 0x69]; 2];
        }
        for ch in 0..2 {
            out[ch] = [first[ch][0], first[ch][1], second[ch][0], second[ch][1]];
        }
        true
    }

    #[cfg(test)]
    pub(crate) fn seek(&mut self, secs: f64) {
        let target = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
        let word = (target * self.word_rate as f64).floor() as u64;
        self.seek_word(word);
    }
    pub(crate) fn seek_word(&mut self, word: u64) {
        self.reader.seek_frame16(word.saturating_mul(2));
    }

    pub(crate) fn decode_error(&self) -> Option<String> {
        self.reader.decode_error()
    }
}
