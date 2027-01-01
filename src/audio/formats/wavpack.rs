////////////////////////////////////////////////////////////////////////////
//                           **** WAVPACK ****                            //
//                  Hybrid Lossless Wavefile Compressor                   //
//              Copyright (c) 1998 - 2026 Conifer Software.               //
//                          All Rights Reserved.                          //
//                                                                        //
//      Distributed under the BSD Software License (see license.txt).     //
//                                                                        //
// Rust port/adaptation for Shoal, 2026.                              //
// Redistribution and use in source and binary forms, with or without     //
// modification, are permitted provided that the following conditions     //
// are met:                                                               //
// 1. Redistributions of source code must retain the above copyright      //
//    notice, this list of conditions and the following disclaimer.       //
// 2. Redistributions in binary form must reproduce the above copyright   //
//    notice, this list of conditions and the following disclaimer in    //
//    the documentation and/or other materials provided with the         //
//    distribution.                                                       //
// 3. Neither the name of the copyright holder nor the names of its       //
//    contributors may be used to endorse or promote products derived     //
//    from this software without specific prior written permission.       //
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS    //
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT      //
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS      //
// FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE         //
// COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT,   //
// INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING,   //
// BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;       //
// LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER       //
// CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT      //
// LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN      //
// ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE        //
// POSSIBILITY OF SUCH DAMAGE.                                            //
////////////////////////////////////////////////////////////////////////////

//! WavPack (.wv) decoder — pure Rust port of the WavPack 5 decoding
//! algorithms from the BSD-3-Clause reference implementation by David Bryant /
//! Conifer Software; see `THIRD_PARTY_NOTICES.md`.
//!
//! Implemented: lossless integer PCM (8/16/24/32-bit, mono/stereo/false
//! stereo, joint stereo, multichannel), IEEE float, hybrid lossy and hybrid
//! lossless decoding with a matching `.wvc` correction file (shaping weights,
//! cross decorrelation, WVX), embedded MD5 verification, block CRC/checksum
//! validation, streaming and seeking. DSD is decoded by the separate DSD
//! module. Fixtures are checked against WavPack 5.9.0.

mod unpack;
mod wavpack_dsd;
mod words;

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::{Md5, Md5Status, RawSource};
use crate::audio::dsp::channel::{downmix_frame, ChannelLayout};
use crate::audio::types::DsdPcmRatio;
use unpack::decode_pcm_block;
use wavpack_dsd::WavPackDsdPcmSource;
pub(crate) use wavpack_dsd::WavPackDsdReader;

pub(super) const ID_DECORR_TERMS: u8 = 0x2;
pub(super) const ID_DECORR_WEIGHTS: u8 = 0x3;
pub(super) const ID_DECORR_SAMPLES: u8 = 0x4;
pub(super) const ID_ENTROPY_VARS: u8 = 0x5;
pub(super) const ID_HYBRID_PROFILE: u8 = 0x6;
pub(super) const ID_SHAPING_WEIGHTS: u8 = 0x7;
pub(super) const ID_FLOAT_INFO: u8 = 0x8;
pub(super) const ID_INT32_INFO: u8 = 0x9;
pub(super) const ID_WV_BITSTREAM: u8 = 0xa;
pub(super) const ID_WVC_BITSTREAM: u8 = 0xb;
pub(super) const ID_WVX_BITSTREAM: u8 = 0xc;
pub(super) const ID_CHANNEL_INFO: u8 = 0xd;
pub(super) const ID_DSD_BLOCK: u8 = 0xe;
pub(super) const ID_CONFIG_BLOCK: u8 = 0x25;
pub(super) const ID_MD5_CHECKSUM: u8 = 0x26;
pub(super) const ID_SAMPLE_RATE: u8 = 0x27;
pub(super) const ID_ALT_MD5_CHECKSUM: u8 = 0x29;
pub(super) const ID_NEW_CONFIG_BLOCK: u8 = 0x2a;
pub(super) const ID_WVX_NEW_BITSTREAM: u8 = 0x2c;
pub(super) const ID_BLOCK_CHECKSUM: u8 = 0x2f;

pub(super) const BYTES_STORED: u32 = 3;
pub(super) const MONO_FLAG: u32 = 4;
pub(super) const HYBRID_FLAG: u32 = 8;
pub(super) const JOINT_STEREO: u32 = 0x10;
pub(super) const CROSS_DECORR: u32 = 0x20;
pub(super) const HYBRID_SHAPE: u32 = 0x40;
pub(super) const FLOAT_DATA: u32 = 0x80;
pub(super) const INT32_DATA: u32 = 0x100;
pub(super) const HYBRID_BITRATE: u32 = 0x200;
pub(super) const HYBRID_BALANCE: u32 = 0x400;
pub(super) const INITIAL_BLOCK: u32 = 0x800;
pub(super) const FINAL_BLOCK: u32 = 0x1000;
pub(super) const SHIFT_LSB: u32 = 13;
pub(super) const SHIFT_MASK: u32 = 0x1f << SHIFT_LSB;
pub(super) const MAG_LSB: u32 = 18;
pub(super) const MAG_MASK: u32 = 0x1f << MAG_LSB;
pub(super) const SRATE_LSB: u32 = 23;
pub(super) const SRATE_MASK: u32 = 0xf << SRATE_LSB;
pub(super) const FALSE_STEREO: u32 = 0x4000_0000;
pub(super) const HAS_CHECKSUM: u32 = 0x1000_0000;
pub(super) const NEW_SHAPING: u32 = 0x2000_0000;
pub(super) const DSD_FLAG: u32 = 0x8000_0000;
pub(super) const MONO_DATA: u32 = MONO_FLAG | FALSE_STEREO;

const SAMPLE_RATES: [u32; 15] = [
    6000, 8000, 9600, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200, 96000,
    192000,
];

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct BlockHeader {
    pub total_samples: Option<u64>,
    pub block_index: u64,
    pub block_samples: u32,
    pub flags: u32,
    pub crc: u32,
    pub ck_size: u32,
}

impl BlockHeader {
    pub(super) fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 32 || &bytes[0..4] != b"wvpk" {
            return None;
        }
        let ck_size = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
        let _version = u16::from_le_bytes(bytes[8..10].try_into().ok()?);
        let block_index_u8 = bytes[10] as u64;
        let total_u8 = bytes[11] as u64;
        let total_low = u32::from_le_bytes(bytes[12..16].try_into().ok()?);
        let block_index_low = u32::from_le_bytes(bytes[16..20].try_into().ok()?);
        let block_samples = u32::from_le_bytes(bytes[20..24].try_into().ok()?);
        let flags = u32::from_le_bytes(bytes[24..28].try_into().ok()?);
        let crc = u32::from_le_bytes(bytes[28..32].try_into().ok()?);
        let total_samples = if total_low == u32::MAX {
            None
        } else {
            // 40-bit total-samples encoding: low + (u8 << 32) - u8.
            Some(total_low as u64 + total_u8 * 0xffff_ffff)
        };
        Some(Self {
            total_samples,
            block_index: block_index_low as u64 + (block_index_u8 << 32),
            block_samples,
            flags,
            crc,
            ck_size,
        })
    }

    pub(super) fn sample_rate(&self) -> u32 {
        let idx = ((self.flags & SRATE_MASK) >> SRATE_LSB) as usize;
        SAMPLE_RATES.get(idx).copied().unwrap_or(44100)
    }

    pub(super) fn block_len(&self) -> Option<u64> {
        let len = self.ck_size as u64 + 8;
        (len >= 32 && len <= 64 * 1024 * 1024).then_some(len)
    }

    pub(super) fn is_group_start(&self) -> bool {
        (self.flags & INITIAL_BLOCK) != 0 || (self.flags & (INITIAL_BLOCK | FINAL_BLOCK)) == 0
    }
}

#[derive(Default)]
pub(super) struct BlockInspect {
    channel_count: Option<usize>,
    channel_mask: Option<u32>,
    sample_rate: Option<u32>,
    has_dsd_block: bool,
    has_wvc_bitstream: bool,
    dsd_multiplier: Option<u32>,
    qmode: u8,
    md5: Option<[u8; 16]>,
}

pub(super) fn parse_channel_info(data: &[u8]) -> Option<(usize, u32)> {
    if data.is_empty() || data.len() > 7 {
        return None;
    }
    if data.len() >= 6 {
        let count = (data[0] as usize | (((data[2] & 0x0f) as usize) << 8)) + 1;
        let mut mask = data[3] as u32 | ((data[4] as u32) << 8) | ((data[5] as u32) << 16);
        if data.len() == 7 {
            mask |= (data[6] as u32) << 24;
        }
        Some((count, mask))
    } else {
        let count = data[0] as usize;
        let mut mask = 0u32;
        for (i, byte) in data[1..].iter().enumerate() {
            mask |= (*byte as u32) << (8 * i);
        }
        Some((count, mask))
    }
}

fn parse_config_qmode(data: &[u8]) -> Option<u8> {
    if data.len() < 3 {
        return None;
    }
    let flags_hi = ((data[0] as u32) << 8) | ((data[1] as u32) << 16) | ((data[2] as u32) << 24);
    let mut off = 3usize;
    if flags_hi & 0x0200_0000 != 0 {
        off += 1;
    }
    data.get(off).copied()
}

pub(super) fn inspect_block_metadata(block: &[u8]) -> Result<BlockInspect, String> {
    if block.len() < 32 {
        return Err("WavPack: обрезанный блок".into());
    }
    let hdr = BlockHeader::parse(block).ok_or_else(|| "WavPack: плохой заголовок".to_string())?;
    let end = block.len().min(hdr.ck_size as usize + 8);
    let mut info = BlockInspect::default();
    let mut pos = 32usize;
    while pos + 2 <= end {
        let mut id = block[pos];
        let mut len = (block[pos + 1] as usize) << 1;
        pos += 2;
        if id & 0x80 != 0 {
            if pos + 2 > end {
                return Err("WavPack: обрезан metadata header".into());
            }
            len += (block[pos] as usize) << 9;
            len += (block[pos + 1] as usize) << 17;
            pos += 2;
        }
        if id & 0x40 != 0 {
            if len == 0 {
                return Err("WavPack: odd metadata zero length".into());
            }
            len -= 1;
            id &= !0x40;
        }
        id &= !0x80;
        if len > end.saturating_sub(pos) {
            return Err("WavPack: metadata за пределами блока".into());
        }
        let data = &block[pos..pos + len];
        pos += len + (len & 1);
        match id {
            ID_CHANNEL_INFO => {
                if let Some((count, mask)) = parse_channel_info(data) {
                    info.channel_count = Some(count);
                    if mask != 0 {
                        info.channel_mask = Some(mask);
                    }
                }
            }
            ID_SAMPLE_RATE => {
                if data.len() == 3 || data.len() == 4 {
                    let mut rate =
                        data[0] as u32 | ((data[1] as u32) << 8) | ((data[2] as u32) << 16);
                    if data.len() == 4 {
                        rate |= ((data[3] & 0x7f) as u32) << 24;
                    }
                    info.sample_rate = Some(rate);
                }
            }
            ID_CONFIG_BLOCK => {
                if let Some(qmode) = parse_config_qmode(data) {
                    info.qmode = qmode;
                }
            }
            ID_NEW_CONFIG_BLOCK => {
                if data.len() >= 2 {
                    info.qmode = data[1];
                }
            }
            ID_MD5_CHECKSUM | ID_ALT_MD5_CHECKSUM => {
                if data.len() == 16 {
                    let mut digest = [0u8; 16];
                    digest.copy_from_slice(data);
                    info.md5 = Some(digest);
                }
            }
            ID_WVC_BITSTREAM => {
                info.has_wvc_bitstream = !data.is_empty() && data.len() % 2 == 0;
            }
            ID_DSD_BLOCK => {
                info.has_dsd_block = true;
                if !data.is_empty() && data[0] <= 31 {
                    info.dsd_multiplier = Some(1u32 << data[0]);
                }
            }
            _ => {}
        }
    }
    Ok(info)
}

pub(super) fn read_header_at(file: &mut BufReader<File>, offset: u64) -> Option<BlockHeader> {
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = [0u8; 32];
    file.read_exact(&mut buf).ok()?;
    BlockHeader::parse(&buf)
}

pub(super) fn read_full_block_at(
    file: &mut BufReader<File>,
    offset: u64,
    file_len: u64,
) -> Result<(BlockHeader, Vec<u8>, u64), String> {
    let header = read_header_at(file, offset)
        .ok_or_else(|| "WavPack: неожиданный конец файла".to_string())?;
    let len = header
        .block_len()
        .ok_or_else(|| "WavPack: некорректный размер блока".to_string())?;
    if offset.saturating_add(len) > file_len {
        return Err("WavPack: блок выходит за конец файла".into());
    }
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("WavPack: seek error: {e}"))?;
    let mut block = vec![0u8; len as usize];
    file.read_exact(&mut block)
        .map_err(|e| format!("WavPack: read error: {e}"))?;
    Ok((header, block, offset + len))
}

fn verify_block_checksum(block: &[u8], header: &BlockHeader) -> bool {
    if block.len() < 32 || &block[0..4] != b"wvpk" {
        return false;
    }
    let end = block.len().min(header.ck_size as usize + 8);
    let mut pos = 32usize;
    let mut checksum_passed = false;
    while pos + 2 <= end {
        let meta_start = pos;
        let raw_id = block[pos];
        let mut len = (block[pos + 1] as usize) << 1;
        pos += 2;
        if raw_id & 0x80 != 0 {
            if pos + 2 > end {
                return false;
            }
            len += (block[pos] as usize) << 9;
            len += (block[pos + 1] as usize) << 17;
            pos += 2;
        }
        if raw_id & 0x40 != 0 {
            if len == 0 {
                return false;
            }
            len -= 1;
        }
        let id = raw_id & 0x3f;
        if len > end.saturating_sub(pos) {
            return false;
        }
        if id == ID_BLOCK_CHECKSUM {
            if !(len == 2 || len == 4) || meta_start % 2 != 0 {
                return false;
            }
            let mut csum = 0xffff_ffffu32;
            let mut i = 0usize;
            while i < meta_start {
                let word = u16::from_le_bytes([block[i], block[i + 1]]) as u32;
                csum = csum.wrapping_mul(3).wrapping_add(word);
                i += 2;
            }
            let expected = if len == 4 {
                csum.to_le_bytes()
            } else {
                let folded = csum ^ (csum >> 16);
                folded.to_le_bytes()
            };
            if block[pos..pos + len] != expected[..len] {
                return false;
            }
            checksum_passed = true;
        }
        pos += len + (len & 1);
    }
    if pos != end {
        return false;
    }
    !(header.flags & HAS_CHECKSUM != 0 && !checksum_passed)
}

fn find_wvc_sidecar(path: &Path) -> Option<PathBuf> {
    let mut candidates = vec![path.with_extension("wvc"), path.with_extension("WVC")];
    if let Some(text) = path.to_str() {
        candidates.push(PathBuf::from(format!("{text}c")));
    }
    candidates.into_iter().find(|candidate| candidate.is_file())
}

struct WvcReader {
    file: BufReader<File>,
    file_len: u64,
    offset: u64,
}

impl WvcReader {
    fn open(path: &Path) -> Option<Self> {
        let mut file = BufReader::new(File::open(path).ok()?);
        let file_len = file.seek(SeekFrom::End(0)).ok()?;
        Some(Self {
            file,
            file_len,
            offset: 0,
        })
    }

    fn reset(&mut self) {
        self.offset = 0;
    }

    fn first_matches(&mut self, wv_header: &BlockHeader) -> bool {
        self.offset = 0;
        let matched = self.read_matching(wv_header).is_some();
        self.offset = 0;
        matched
    }

    fn read_matching(&mut self, wv_header: &BlockHeader) -> Option<(BlockHeader, Vec<u8>)> {
        while self.offset.saturating_add(32) <= self.file_len {
            let header = read_header_at(&mut self.file, self.offset)?;
            let len = header.block_len()?;
            if self.offset.saturating_add(len) > self.file_len {
                return None;
            }
            let next = self.offset + len;
            if header.block_index == wv_header.block_index
                && header.block_samples == wv_header.block_samples
                && header.flags == wv_header.flags
            {
                let at = self.offset;
                self.offset = next;
                let Ok((header, block, _)) = read_full_block_at(&mut self.file, at, self.file_len)
                else {
                    return None;
                };
                let Ok(inspect) = inspect_block_metadata(&block) else {
                    return None;
                };
                if inspect.has_wvc_bitstream && verify_block_checksum(&block, &header) {
                    return Some((header, block));
                }
                return None;
            }
            self.offset = next;
        }
        None
    }
}

fn wvc_matches_first_block(path: &Path, wv_header: &BlockHeader) -> bool {
    find_wvc_sidecar(path)
        .and_then(|p| WvcReader::open(&p))
        .is_some_and(|mut reader| reader.first_matches(wv_header))
}

fn find_trailing_md5(file: &mut BufReader<File>, file_len: u64, mut off: u64) -> Option<[u8; 16]> {
    while off.saturating_add(32) <= file_len {
        let header = read_header_at(file, off)?;
        let len = header.block_len()?;
        if off.saturating_add(len) > file_len {
            return None;
        }
        if header.block_samples == 0 {
            if let Ok((_, block, _)) = read_full_block_at(file, off, file_len) {
                if let Ok(info) = inspect_block_metadata(&block) {
                    if let Some(digest) = info.md5 {
                        return Some(digest);
                    }
                }
            }
        }
        off += len;
    }
    None
}

// Narrow the seek range using bounded probes instead of one SMB request per
// block. Only use a confirmed group at or before the target as a starting point.
// Unusual layouts and small files retain the ordinary group walk.
fn seek_hint(file: &mut BufReader<File>, len: u64, target: u64, total: u64) -> u64 {
    const WINDOW: u64 = 256 * 1024;
    if target == 0 || target >= total || len <= WINDOW * 2 {
        return 0;
    }
    let (mut low, mut high) = (0, len);
    let (mut first, mut last) = (0, total);
    let mut buf = vec![0; WINDOW as usize];
    for _ in 0..16 {
        if high - low <= WINDOW || target == first {
            break;
        }
        let estimate =
            ((high - low) as u128 * (target - first) as u128 / (last - first) as u128) as u64;
        let pos = low + estimate.saturating_sub(WINDOW / 2);
        if pos == low {
            break;
        }
        let bytes = &mut buf[..(high - pos).min(WINDOW) as usize];
        if file.seek(SeekFrom::Start(pos)).is_err() || file.read_exact(bytes).is_err() {
            break;
        }
        let found = bytes.windows(32).enumerate().find_map(|(i, b)| {
            let h = BlockHeader::parse(b)?;
            let at = pos + i as u64;
            let end = at + h.block_len()?;
            (h.is_group_start()
                && h.block_samples > 0
                && h.block_index > first
                && h.block_index + h.block_samples as u64 <= last
                && end <= high
                && h.flags & DSD_FLAG == 0
                && (end == len || read_header_at(file, end).is_some()))
            .then_some((at, h))
        });
        let Some((at, h)) = found else {
            break;
        };
        if h.block_index > target {
            high = at;
            last = h.block_index;
        } else {
            low = at;
            first = h.block_index;
            if target < first + h.block_samples as u64 {
                break;
            }
        }
    }
    low
}

fn scan_total_samples(file: &mut BufReader<File>, file_len: u64) -> Result<u64, String> {
    let mut total = 0u64;
    let mut off = 0u64;
    while off < file_len {
        let Some((h, next)) = scan_group_bounds(file, file_len, off)? else {
            break;
        };
        if h.is_group_start() {
            total = total.saturating_add(h.block_samples as u64);
        }
        if next <= off {
            break;
        }
        off = next;
    }
    Ok(total)
}

/// Scan headers of one WavPack block group (all channels for one sample
/// range) and return `(first_header, next_offset)`. Does not decode payloads.
pub(super) fn scan_group_bounds(
    file: &mut BufReader<File>,
    file_len: u64,
    start_offset: u64,
) -> Result<Option<(BlockHeader, u64)>, String> {
    let Some(first) = read_header_at(file, start_offset) else {
        return Ok(None);
    };
    let mut offset = start_offset;
    let mut header = first;
    let mut next_offset;
    loop {
        let len = header
            .block_len()
            .ok_or_else(|| "WavPack: некорректный размер блока".to_string())?;
        if offset.saturating_add(len) > file_len {
            return Err("WavPack: блок выходит за конец файла".into());
        }
        next_offset = offset + len;
        if (header.flags & FINAL_BLOCK) != 0 || (header.flags & (INITIAL_BLOCK | FINAL_BLOCK)) == 0
        {
            break;
        }
        offset = next_offset;
        let Some(next) = read_header_at(file, offset) else {
            return Err("WavPack: многоканальная группа обрезана".into());
        };
        if next.block_index != first.block_index || next.block_samples != first.block_samples {
            return Err("WavPack: несогласованная многоканальная группа".into());
        }
        header = next;
    }
    Ok(Some((first, next_offset)))
}

struct PcmFrame {
    sample: [f64; 2],
    exact: Option<[i32; 2]>,
}

struct DecodedGroup {
    frames: Vec<PcmFrame>,
    raw_channels: Vec<Vec<i32>>,
    exact_bits: Option<u8>,
    lossy_fallback: bool,
    next_offset: u64,
    total_samples: Option<u64>,
}

fn decode_group_at(
    file: &mut BufReader<File>,
    file_len: u64,
    start_offset: u64,
    mut wvc: Option<&mut WvcReader>,
) -> Result<Option<DecodedGroup>, String> {
    if read_header_at(file, start_offset).is_none() {
        return Ok(None);
    }
    let (first_header, first_block, mut next_offset) =
        read_full_block_at(file, start_offset, file_len)?;
    let file_flags = first_header.flags;
    if (file_flags & DSD_FLAG) != 0 {
        return Err("WavPack: DSD пока не поддерживается в PCM-декодере".into());
    }

    let ns = first_header.block_samples as usize;
    let is_hybrid = (file_flags & HYBRID_FLAG) != 0;
    let has_wvc_reader = wvc.is_some();
    let first_correction = if is_hybrid {
        wvc.as_deref_mut()
            .and_then(|reader| reader.read_matching(&first_header))
    } else {
        None
    };
    let mut lossy_fallback = is_hybrid && has_wvc_reader && first_correction.is_none();
    let first_decoded = match decode_pcm_block(
        &first_block,
        &first_header,
        first_correction
            .as_ref()
            .map(|(header, block)| (header, block.as_slice())),
    ) {
        Ok(decoded) => decoded,
        Err(_) if first_correction.is_some() => {
            lossy_fallback = true;
            decode_pcm_block(&first_block, &first_header, None)?
        }
        Err(err) => return Err(err),
    };
    let mut channel_count = first_decoded
        .channel_count
        .unwrap_or_else(|| first_decoded.channels.len().max(1));
    if channel_count == 0 {
        channel_count = 1;
    }
    let mut channel_mask = first_decoded.channel_mask;
    let needed_channels = channel_count.min(8).max(1);
    let mut has_exact = !lossy_fallback
        && channel_count <= 2
        && first_decoded.exact_bits.is_some()
        && first_decoded.exact_channels.is_some();
    let mut group_channels: Vec<Vec<f64>> = Vec::new();
    let mut group_exact: Vec<Vec<i32>> = Vec::new();
    let mut group_raw: Vec<Vec<i32>> = Vec::new();
    if ns > 0 {
        for ch in &first_decoded.channels {
            if group_channels.len() < needed_channels {
                group_channels.push(ch.clone());
            }
        }
        for ch in &first_decoded.raw_channels {
            if group_raw.len() < needed_channels {
                group_raw.push(ch.clone());
            }
        }
        if has_exact {
            if let Some(exact_channels) = &first_decoded.exact_channels {
                for ch in exact_channels {
                    if group_exact.len() < needed_channels {
                        group_exact.push(ch.clone());
                    }
                }
            }
        }
    }

    if (first_header.flags & FINAL_BLOCK) == 0
        && (first_header.flags & (INITIAL_BLOCK | FINAL_BLOCK)) != 0
    {
        let mut offset = next_offset;
        loop {
            let Some(next_header) = read_header_at(file, offset) else {
                return Err("WavPack: многоканальная группа обрезана".into());
            };
            if next_header.block_index != first_header.block_index
                || next_header.block_samples != first_header.block_samples
            {
                return Err("WavPack: несогласованная многоканальная группа".into());
            }
            let len = next_header
                .block_len()
                .ok_or_else(|| "WavPack: некорректный размер блока".to_string())?;
            if offset.saturating_add(len) > file_len {
                return Err("WavPack: блок выходит за конец файла".into());
            }
            if ns > 0 && group_channels.len() < needed_channels {
                let next_correction = if (next_header.flags & HYBRID_FLAG) != 0 {
                    wvc.as_deref_mut()
                        .and_then(|reader| reader.read_matching(&next_header))
                } else {
                    None
                };
                if (next_header.flags & HYBRID_FLAG) != 0
                    && has_wvc_reader
                    && next_correction.is_none()
                {
                    lossy_fallback = true;
                }
                let use_next_correction = !lossy_fallback && next_correction.is_some();
                let (_h, block, block_next) = read_full_block_at(file, offset, file_len)?;
                let decoded = match decode_pcm_block(
                    &block,
                    &next_header,
                    if use_next_correction {
                        next_correction
                            .as_ref()
                            .map(|(header, block)| (header, block.as_slice()))
                    } else {
                        None
                    },
                ) {
                    Ok(decoded) => decoded,
                    Err(_) if use_next_correction => {
                        lossy_fallback = true;
                        decode_pcm_block(&block, &next_header, None)?
                    }
                    Err(err) => return Err(err),
                };
                if decoded.channel_count.is_some() {
                    channel_count = decoded.channel_count.unwrap_or(channel_count);
                }
                if channel_mask.is_none() {
                    channel_mask = decoded.channel_mask;
                }
                for ch in decoded.raw_channels {
                    if group_raw.len() < needed_channels {
                        if ch.len() != ns {
                            return Err("WavPack: разная длина raw-каналов в группе".into());
                        }
                        group_raw.push(ch);
                    }
                }
                for ch in decoded.channels {
                    if group_channels.len() < needed_channels {
                        if ch.len() != ns {
                            return Err("WavPack: разная длина каналов в группе".into());
                        }
                        group_channels.push(ch);
                    }
                }
                if has_exact {
                    if let Some(exact_channels) = decoded.exact_channels {
                        for ch in exact_channels {
                            if group_exact.len() < needed_channels {
                                if ch.len() != ns {
                                    return Err("WavPack: разная длина exact-каналов".into());
                                }
                                group_exact.push(ch);
                            }
                        }
                    }
                }
                next_offset = block_next;
            } else {
                next_offset = offset + len;
            }
            if (next_header.flags & FINAL_BLOCK) != 0 {
                break;
            }
            offset = next_offset;
        }
    }

    if lossy_fallback {
        has_exact = false;
        group_exact.clear();
    }
    let layout = match channel_mask {
        Some(mask) if mask != 0 => ChannelLayout::from_wave_channel_mask(mask, channel_count),
        _ => ChannelLayout::from_channel_count(channel_count),
    };
    let exact_bits = if !lossy_fallback && channel_count <= 2 {
        first_decoded.exact_bits
    } else {
        None
    };
    let mut frames = Vec::new();
    if ns > 0 {
        if group_channels.is_empty() {
            return Err("WavPack: нет аудиоканалов в блоке".into());
        }
        if group_channels.iter().any(|ch| ch.len() != ns) {
            return Err("WavPack: некорректная длина каналов".into());
        }
        if channel_count <= 2 {
            if group_channels.len() >= 2 {
                let exact_ok = has_exact
                    && group_exact.len() >= 2
                    && group_exact[0].len() == ns
                    && group_exact[1].len() == ns;
                let (l, r) = (&group_channels[0], &group_channels[1]);
                frames.reserve(ns);
                for i in 0..ns {
                    let exact = if exact_ok {
                        Some([group_exact[0][i], group_exact[1][i]])
                    } else {
                        None
                    };
                    frames.push(PcmFrame {
                        sample: [l[i], r[i]],
                        exact,
                    });
                }
            } else {
                let ch = &group_channels[0];
                let exact_ok = has_exact && group_exact.len() == 1 && group_exact[0].len() == ns;
                frames.reserve(ns);
                for i in 0..ns {
                    let exact = if exact_ok {
                        Some([group_exact[0][i], group_exact[0][i]])
                    } else {
                        None
                    };
                    frames.push(PcmFrame {
                        sample: [ch[i], ch[i]],
                        exact,
                    });
                }
            }
        } else {
            let used = group_channels.len().min(8);
            let mut vals = [0.0f64; 8];
            frames.reserve(ns);
            for i in 0..ns {
                for c in 0..used {
                    vals[c] = group_channels[c][i];
                }
                let [l, r] = downmix_frame(&vals[..used], layout);
                frames.push(PcmFrame {
                    sample: [l, r],
                    exact: None,
                });
            }
        }
    }

    Ok(Some(DecodedGroup {
        frames,
        raw_channels: group_raw,
        exact_bits,
        lossy_fallback,
        next_offset,
        total_samples: first_header.total_samples,
    }))
}

/// Lightweight metadata probe for library scanning (PCM and DSD).
#[derive(Clone, Copy, Debug)]
pub(crate) struct WavPackProbeInfo {
    pub is_dsd: bool,
    pub sample_rate: u32,
    pub bit_depth: u8,
    pub channels: u8,
    pub duration: f64,
    #[allow(dead_code)]
    pub hybrid: bool,
    pub lossless: bool,
}

pub(crate) fn probe_wavpack(path: &Path) -> Result<WavPackProbeInfo, String> {
    let mut file = BufReader::new(File::open(path).map_err(|e| format!("WavPack: {e}"))?);
    let file_len = file
        .seek(SeekFrom::End(0))
        .map_err(|e| format!("WavPack: seek error: {e}"))?;
    let header = read_header_at(&mut file, 0)
        .ok_or_else(|| "WavPack: некорректный заголовок файла".to_string())?;
    let block_len = header
        .block_len()
        .ok_or_else(|| "WavPack: некорректный размер блока".to_string())?;
    if block_len > file_len {
        return Err("WavPack: файл обрезан".into());
    }
    let end = block_len;
    let mut pos = 32u64;
    let mut channel_count: Option<usize> = None;
    let mut custom_rate: Option<u32> = None;
    let mut dsd_multiplier: Option<u32> = None;
    let read_small = |file: &mut BufReader<File>, at: u64, n: usize| -> Result<Vec<u8>, String> {
        file.seek(SeekFrom::Start(at))
            .map_err(|e| format!("WavPack: seek error: {e}"))?;
        let mut buf = vec![0u8; n];
        file.read_exact(&mut buf)
            .map_err(|e| format!("WavPack: read error: {e}"))?;
        Ok(buf)
    };
    while pos + 2 <= end {
        let hdr2 = read_small(&mut file, pos, 2)?;
        let mut id = hdr2[0];
        let mut len = (hdr2[1] as u64) << 1;
        pos += 2;
        if id & 0x80 != 0 {
            if pos + 2 > end {
                return Err("WavPack: обрезан metadata header".into());
            }
            let ext = read_small(&mut file, pos, 2)?;
            len += (ext[0] as u64) << 9;
            len += (ext[1] as u64) << 17;
            pos += 2;
        }
        if id & 0x40 != 0 {
            if len == 0 {
                return Err("WavPack: odd metadata zero length".into());
            }
            len -= 1;
            id &= !0x40;
        }
        id &= !0x80;
        if len > end.saturating_sub(pos) {
            return Err("WavPack: metadata за пределами блока".into());
        }
        match id {
            ID_CHANNEL_INFO if len > 0 && len <= 7 => {
                let data = read_small(&mut file, pos, len as usize)?;
                channel_count = Some(if data.len() >= 6 {
                    (data[0] as usize | (((data[2] & 0x0f) as usize) << 8)) + 1
                } else {
                    data[0] as usize
                });
            }
            ID_SAMPLE_RATE if len == 3 || len == 4 => {
                let data = read_small(&mut file, pos, len as usize)?;
                let mut rate = data[0] as u32 | ((data[1] as u32) << 8) | ((data[2] as u32) << 16);
                if data.len() == 4 {
                    rate |= ((data[3] & 0x7f) as u32) << 24;
                }
                custom_rate = Some(rate);
            }
            ID_DSD_BLOCK if len >= 2 => {
                let data = read_small(&mut file, pos, 2)?;
                if data[0] <= 31 {
                    dsd_multiplier = Some(1u32 << data[0]);
                }
            }
            _ => {}
        }
        pos = pos.saturating_add(len).saturating_add(len & 1);
    }
    let base_rate = custom_rate.unwrap_or_else(|| header.sample_rate()).max(1);
    let total = match header.total_samples {
        Some(t) => t,
        None => scan_total_samples(&mut file, file_len)?,
    };
    let hybrid = (header.flags & HYBRID_FLAG) != 0;
    let lossless = !hybrid || wvc_matches_first_block(path, &header);
    if (header.flags & DSD_FLAG) != 0 {
        let multiplier =
            dsd_multiplier.ok_or_else(|| "WavPack DSD: нет DSD metadata".to_string())?;
        let byte_rate = base_rate
            .checked_mul(multiplier)
            .ok_or_else(|| "WavPack DSD: переполнение частоты".to_string())?;
        let native_rate = byte_rate
            .checked_mul(8)
            .ok_or_else(|| "WavPack DSD: переполнение частоты DSD".to_string())?;
        let channels = channel_count.unwrap_or_else(|| {
            if (header.flags & MONO_FLAG) != 0 {
                1
            } else {
                2
            }
        });
        Ok(WavPackProbeInfo {
            is_dsd: true,
            sample_rate: native_rate,
            bit_depth: 1,
            channels: channels.min(u8::MAX as usize) as u8,
            duration: total as f64 / byte_rate as f64,
            hybrid,
            lossless,
        })
    } else {
        let channels = channel_count.unwrap_or_else(|| {
            if (header.flags & MONO_FLAG) != 0 {
                1
            } else {
                2
            }
        });
        let container_bits = ((header.flags & BYTES_STORED) + 1) * 8;
        let shift = (header.flags & SHIFT_MASK) >> SHIFT_LSB;
        let bit_depth = container_bits.saturating_sub(shift).min(255) as u8;
        Ok(WavPackProbeInfo {
            is_dsd: false,
            sample_rate: base_rate,
            bit_depth,
            channels: channels.min(u8::MAX as usize) as u8,
            duration: total as f64 / base_rate as f64,
            hybrid,
            lossless,
        })
    }
}

pub(crate) struct PcmRawSource {
    file: BufReader<File>,
    file_len: u64,
    next_offset: u64,
    wvc: Option<WvcReader>,
    pending: VecDeque<PcmFrame>,
    sample_rate: u32,
    duration: f64,
    total_samples: Option<u64>,
    exact_bits: Option<u8>,
    error_logged: bool,
    last_error: Option<String>,
    bytes_per_sample: usize,
    qmode: u8,
    md5_enabled: bool,
    md5_expected: Option<[u8; 16]>,
    md5: Option<Md5>,
    md5_status: Md5Status,
    md5_sequential: bool,
    md5_finalized: bool,
    md5_decoded_frames: u64,
}

impl PcmRawSource {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let mut file = BufReader::new(File::open(path).map_err(|e| format!("WavPack: {e}"))?);
        let file_len = file
            .seek(SeekFrom::End(0))
            .map_err(|e| format!("WavPack: seek error: {e}"))?;
        let first_header = read_header_at(&mut file, 0)
            .ok_or_else(|| "WavPack: некорректный заголовок файла".to_string())?;
        let first_len = first_header
            .block_len()
            .ok_or_else(|| "WavPack: некорректный размер первого блока".to_string())?;
        if first_len > file_len {
            return Err("WavPack: файл обрезан".into());
        }
        if (first_header.flags & DSD_FLAG) != 0 {
            return Err("WavPack: DSD пока не поддерживается".into());
        }
        if (first_header.flags & MONO_DATA) == MONO_DATA {
            return Err("WavPack: одновременно MONO_FLAG и FALSE_STEREO".into());
        }
        let (_, first_block, _) = read_full_block_at(&mut file, 0, file_len)?;
        let inspect = inspect_block_metadata(&first_block)?;
        if inspect.has_dsd_block {
            return Err("WavPack: DSD пока не поддерживается".into());
        }
        let sample_rate = inspect
            .sample_rate
            .unwrap_or_else(|| first_header.sample_rate())
            .max(1);
        let channel_count = inspect.channel_count.unwrap_or_else(|| {
            if (first_header.flags & MONO_FLAG) != 0 {
                1
            } else {
                2
            }
        });
        let is_float = (first_header.flags & FLOAT_DATA) != 0;
        let is_hybrid = (first_header.flags & HYBRID_FLAG) != 0;
        let bytes_per_sample = ((first_header.flags & BYTES_STORED) + 1) as usize;
        let container_bits = (bytes_per_sample * 8) as u32;
        let shift = (first_header.flags & SHIFT_MASK) >> SHIFT_LSB;
        let mut wvc = None;
        if is_hybrid {
            if let Some(sidecar) = find_wvc_sidecar(path) {
                if let Some(mut reader) = WvcReader::open(&sidecar) {
                    if reader.first_matches(&first_header) {
                        wvc = Some(reader);
                    }
                }
            }
        }
        let has_correction = wvc.is_some();
        let exact_bits = if !is_float && channel_count <= 2 && (!is_hybrid || has_correction) {
            Some(container_bits.saturating_sub(shift).clamp(1, 32) as u8)
        } else {
            None
        };
        let total_samples = match first_header.total_samples {
            Some(total) => Some(total),
            None => Some(scan_total_samples(&mut file, file_len)?),
        };
        let duration = total_samples.unwrap_or(0) as f64 / sample_rate as f64;
        // A full header walk here can block startup for tens of seconds on SMB.
        // Hash sequential PCM as it arrives and look for the trailer only at EOF.
        let md5_enabled = !is_hybrid || has_correction;
        let md5_expected = inspect.md5;
        let md5 = md5_enabled.then(Md5::new);
        Ok(Self {
            file,
            file_len,
            next_offset: 0,
            wvc,
            pending: VecDeque::new(),
            sample_rate,
            duration,
            total_samples,
            exact_bits,
            error_logged: false,
            last_error: None,
            bytes_per_sample,
            qmode: inspect.qmode,
            md5_enabled,
            md5_expected,
            md5,
            md5_status: Md5Status::NotVerified,
            md5_sequential: true,
            md5_finalized: false,
            md5_decoded_frames: 0,
        })
    }

    fn decode_more(&mut self) -> bool {
        loop {
            if self.next_offset >= self.file_len {
                return false;
            }
            match decode_group_at(
                &mut self.file,
                self.file_len,
                self.next_offset,
                self.wvc.as_mut(),
            ) {
                Ok(Some(group)) => {
                    if group.next_offset <= self.next_offset {
                        if !self.error_logged {
                            eprintln!("WavPack: курсор чтения не продвигается");
                            self.error_logged = true;
                        }
                        if self.last_error.is_none() {
                            self.last_error = Some("WavPack: курсор чтения не продвигается".into());
                        }
                        self.next_offset = self.file_len;
                        return false;
                    }
                    if self.total_samples.is_none() {
                        self.total_samples = group.total_samples;
                    }
                    self.next_offset = group.next_offset;
                    if group.lossy_fallback {
                        self.exact_bits = None;
                        self.md5 = None;
                        self.md5_sequential = false;
                        self.md5_status = Md5Status::NotVerified;
                    }
                    if group.frames.is_empty() {
                        continue;
                    }
                    self.update_md5(&group);
                    self.pending.extend(group.frames);
                    return true;
                }
                Ok(None) => {
                    self.next_offset = self.file_len;
                    self.finalize_md5_if_complete();
                    return false;
                }
                Err(err) => {
                    if !self.error_logged {
                        eprintln!("{err}");
                        self.error_logged = true;
                    }
                    if self.last_error.is_none() {
                        self.last_error = Some(err);
                    }
                    self.next_offset = self.file_len;
                    return false;
                }
            }
        }
    }

    fn update_md5(&mut self, group: &DecodedGroup) {
        if !self.md5_sequential {
            return;
        }
        let Some(md5) = self.md5.as_mut() else {
            return;
        };
        if group.raw_channels.is_empty() {
            return;
        }
        let frames = group.raw_channels[0].len();
        let channels = group.raw_channels.len();
        let mut bytes = Vec::with_capacity(frames * channels * self.bytes_per_sample);
        for frame in 0..frames {
            for channel in &group.raw_channels {
                let value = channel.get(frame).copied().unwrap_or(0) as u32;
                if self.bytes_per_sample == 1 {
                    let byte = if self.qmode & 0x02 != 0 {
                        value as u8
                    } else {
                        value.wrapping_add(0x80) as u8
                    };
                    bytes.push(byte);
                } else {
                    let mut sample = value;
                    if self.qmode & 0x04 != 0 {
                        sample = sample.wrapping_add(1u32 << (self.bytes_per_sample * 8 - 1));
                    }
                    if self.qmode & 0x01 != 0 {
                        for k in (0..self.bytes_per_sample).rev() {
                            bytes.push((sample >> (8 * k)) as u8);
                        }
                    } else {
                        for k in 0..self.bytes_per_sample {
                            bytes.push((sample >> (8 * k)) as u8);
                        }
                    }
                }
            }
        }
        md5.update(&bytes);
        self.md5_decoded_frames = self.md5_decoded_frames.saturating_add(frames as u64);
        self.finalize_md5_if_complete();
    }

    fn finalize_md5_if_complete(&mut self) {
        if self.md5_finalized || !self.md5_sequential {
            return;
        }
        if let Some(total) = self.total_samples {
            if self.md5_decoded_frames != total {
                return;
            }
        }
        if self.md5.is_some() && self.md5_expected.is_none() {
            self.md5_expected = find_trailing_md5(&mut self.file, self.file_len, self.next_offset);
        }
        let Some(expected) = self.md5_expected else {
            return;
        };
        let Some(md5) = self.md5.take() else {
            return;
        };
        self.md5_finalized = true;
        let digest = md5.finalize();
        self.md5_status = if digest == expected {
            Md5Status::Verified
        } else {
            Md5Status::Mismatch
        };
    }

    fn md5_status(&self) -> Md5Status {
        self.md5_status
    }
}

impl RawSource for PcmRawSource {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn duration(&self) -> f64 {
        self.duration
    }

    fn decode_error(&self) -> Option<String> {
        self.last_error.clone()
    }

    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        let mut produced = 0usize;
        while produced < wanted_frames {
            if let Some(frame) = self.pending.pop_front() {
                out.push(frame.sample[0]);
                out.push(frame.sample[1]);
                produced += 1;
                continue;
            }
            if !self.decode_more() {
                break;
            }
        }
    }

    fn read_exact_i32(&mut self, out: &mut Vec<i32>, wanted_frames: usize) -> bool {
        if self.exact_bits.is_none() {
            return false;
        }
        let mut produced = 0usize;
        while produced < wanted_frames {
            if let Some(frame) = self.pending.pop_front() {
                let Some(exact) = frame.exact else {
                    self.pending.push_front(frame);
                    return false;
                };
                out.push(exact[0]);
                out.push(exact[1]);
                produced += 1;
                continue;
            }
            if !self.decode_more() {
                break;
            }
        }
        true
    }

    fn exact_bits(&self) -> Option<u8> {
        self.exact_bits
    }

    fn seek(&mut self, secs: f64) {
        let target = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
        let target_frame = (target * self.sample_rate as f64).floor() as u64;
        self.pending.clear();
        self.error_logged = false;
        self.last_error = None;
        if let Some(reader) = self.wvc.as_mut() {
            reader.reset();
        }
        if target_frame == 0 {
            self.md5 = self.md5_enabled.then(Md5::new);
            self.md5_sequential = true;
            self.md5_finalized = false;
            self.md5_decoded_frames = 0;
            self.md5_status = Md5Status::NotVerified;
        } else {
            self.md5 = None;
            self.md5_sequential = false;
            self.md5_finalized = false;
            self.md5_decoded_frames = 0;
            self.md5_status = Md5Status::NotVerified;
        }
        if self
            .total_samples
            .is_some_and(|total| target_frame >= total)
        {
            self.next_offset = self.file_len;
            return;
        }
        let mut offset = seek_hint(
            &mut self.file,
            self.file_len,
            target_frame,
            self.total_samples.unwrap_or(0),
        );
        while offset < self.file_len {
            let Ok(Some((first, next_offset))) =
                scan_group_bounds(&mut self.file, self.file_len, offset)
            else {
                break;
            };
            if !first.is_group_start() {
                offset = next_offset;
                continue;
            }
            let ns = first.block_samples as u64;
            if target_frame >= first.block_index && target_frame < first.block_index + ns {
                match decode_group_at(&mut self.file, self.file_len, offset, self.wvc.as_mut()) {
                    Ok(Some(group)) => {
                        let skip = target_frame.saturating_sub(first.block_index) as usize;
                        if self.md5_sequential && target_frame == 0 {
                            self.next_offset = group.next_offset;
                            self.update_md5(&group);
                        }
                        self.pending = group.frames.into_iter().skip(skip).collect();
                        self.next_offset = group.next_offset;
                        return;
                    }
                    Ok(None) => break,
                    Err(err) => {
                        if !self.error_logged {
                            eprintln!("{err}");
                            self.error_logged = true;
                        }
                        if self.last_error.is_none() {
                            self.last_error = Some(err);
                        }
                        break;
                    }
                }
            }
            if next_offset <= offset {
                break;
            }
            offset = next_offset;
        }
        self.next_offset = self.file_len;
    }
}

/// Unified WavPack source: lossless/float PCM or DSD decimated to PCM.
pub(crate) enum WavPackRawSource {
    Pcm(PcmRawSource),
    Dsd(WavPackDsdPcmSource),
}

impl WavPackRawSource {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        Self::open_with_ratio(path, DsdPcmRatio::X16)
    }

    pub(crate) fn open_with_ratio(path: &Path, ratio: DsdPcmRatio) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| format!("WavPack: {e}"))?;
        let mut buf = [0u8; 32];
        use std::io::Read as _;
        file.read_exact(&mut buf)
            .map_err(|_| "WavPack: файл слишком короткий".to_string())?;
        let header = BlockHeader::parse(&buf)
            .ok_or_else(|| "WavPack: некорректный заголовок файла".to_string())?;
        if (header.flags & DSD_FLAG) != 0 {
            Ok(Self::Dsd(WavPackDsdPcmSource::open(path, ratio)?))
        } else {
            Ok(Self::Pcm(PcmRawSource::open(path)?))
        }
    }
}

impl RawSource for WavPackRawSource {
    fn sample_rate(&self) -> u32 {
        match self {
            Self::Pcm(s) => s.sample_rate(),
            Self::Dsd(s) => s.sample_rate(),
        }
    }

    fn duration(&self) -> f64 {
        match self {
            Self::Pcm(s) => s.duration(),
            Self::Dsd(s) => s.duration(),
        }
    }

    fn decode_error(&self) -> Option<String> {
        match self {
            Self::Pcm(s) => s.decode_error(),
            Self::Dsd(s) => s.decode_error(),
        }
    }

    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        match self {
            Self::Pcm(s) => s.read(out, wanted_frames),
            Self::Dsd(s) => s.read(out, wanted_frames),
        }
    }

    fn read_exact_i32(&mut self, out: &mut Vec<i32>, wanted_frames: usize) -> bool {
        match self {
            Self::Pcm(s) => s.read_exact_i32(out, wanted_frames),
            Self::Dsd(_) => false,
        }
    }

    fn exact_bits(&self) -> Option<u8> {
        match self {
            Self::Pcm(s) => s.exact_bits(),
            Self::Dsd(_) => None,
        }
    }

    fn md5_status(&self) -> Md5Status {
        match self {
            Self::Pcm(s) => s.md5_status(),
            Self::Dsd(_) => Md5Status::NotVerified,
        }
    }

    fn seek(&mut self, secs: f64) {
        match self {
            Self::Pcm(s) => s.seek(secs),
            Self::Dsd(s) => s.seek(secs),
        }
    }
}

#[test]
fn seek_hint_skips_distant_groups_without_overshooting() {
    use std::io::Write;
    let mut file = tempfile::tempfile().unwrap();
    let mut offsets = Vec::new();
    for index in 0..256u32 {
        offsets.push(file.stream_position().unwrap());
        let len = 4096 + (index % 4) * 2048;
        let mut block = vec![0; len as usize];
        block[..4].copy_from_slice(b"wvpk");
        block[4..8].copy_from_slice(&(len - 8).to_le_bytes());
        block[16..20].copy_from_slice(&(index * 1024).to_le_bytes());
        block[20..24].copy_from_slice(&1024u32.to_le_bytes());
        block[24..28].copy_from_slice(&(INITIAL_BLOCK | FINAL_BLOCK).to_le_bytes());
        file.write_all(&block).unwrap();
    }
    let len = file.stream_position().unwrap();
    let mut reader = BufReader::new(file);
    for index in [0, 1, 97, 212, 255] {
        let hint = seek_hint(&mut reader, len, index * 1024 + 127, 256 * 1024);
        assert!(offsets.contains(&hint));
        assert!(hint <= offsets[index as usize]);
        if index > 90 {
            assert!(hint > len / 5);
        }
    }
}
