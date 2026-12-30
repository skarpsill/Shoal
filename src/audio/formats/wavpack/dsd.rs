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

//! WavPack DSD unpacking (port of `unpack_dsd.c`: raw mode 0, fast range
//! coder mode 1, high range coder mode 3) and block-group streaming.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufReader, Seek, SeekFrom};
use std::path::Path;

use super::{
    inspect_block_metadata, read_full_block_at, read_header_at, scan_group_bounds,
    scan_total_samples, BlockHeader, DSD_FLAG, FALSE_STEREO, FINAL_BLOCK, HYBRID_FLAG,
    ID_CHANNEL_INFO, ID_DSD_BLOCK, INITIAL_BLOCK, MONO_DATA, MONO_FLAG,
};
use crate::audio::formats::dsd_fir::{dsd_downmix, DsdChannelState, DsdDecimator};
use crate::audio::formats::RawSource;
use crate::audio::types::DsdPcmRatio;

const MAX_HISTORY_BITS: u32 = 5;
const MAX_BYTES_PER_BIN: usize = 1280;

struct DsdStateFast {
    probabilities: Vec<u8>,
    summed: Vec<[u16; 256]>,
    lookup: Vec<u8>,
    lookup_start: Vec<usize>,
    bins: usize,
    p0: usize,
    p1: usize,
    low: u32,
    high: u32,
    value: u32,
}

impl DsdStateFast {
    fn read_u32_be(data: &[u8], ptr: &mut usize) -> Result<u32, String> {
        if *ptr + 4 > data.len() {
            return Err("WavPack DSD: обрезаны данные range-кодера".into());
        }
        let v = u32::from_be_bytes([data[*ptr], data[*ptr + 1], data[*ptr + 2], data[*ptr + 3]]);
        *ptr += 4;
        Ok(v)
    }

    fn init(data: &[u8], ptr: &mut usize) -> Result<Self, String> {
        if *ptr >= data.len() {
            return Err("WavPack DSD: нет history_bits".into());
        }
        let history_bits = data[*ptr] as u32;
        *ptr += 1;
        if history_bits > MAX_HISTORY_BITS {
            return Err("WavPack DSD: history_bits > 5".into());
        }
        if *ptr >= data.len() {
            return Err("WavPack DSD: нет max_probability".into());
        }
        let bins = 1usize << history_bits;
        let max_probability = data[*ptr];
        *ptr += 1;
        let mut probabilities = vec![0u8; bins * 256];
        if max_probability < 0xff {
            let mut out = 0usize;
            while out < probabilities.len() && *ptr < data.len() {
                let code = data[*ptr];
                *ptr += 1;
                if code > max_probability {
                    let mut zcount = (code - max_probability) as usize;
                    while out < probabilities.len() && zcount > 0 {
                        probabilities[out] = 0;
                        out += 1;
                        zcount -= 1;
                    }
                } else if code != 0 {
                    probabilities[out] = code;
                    out += 1;
                } else {
                    break;
                }
            }
            if out < probabilities.len() {
                return Err("WavPack DSD: неполные вероятности".into());
            }
            if *ptr < data.len() {
                let pad = data[*ptr];
                *ptr += 1;
                if pad != 0 {
                    return Err("WavPack DSD: ненулевой padding вероятностей".into());
                }
            }
        } else {
            if data.len().saturating_sub(*ptr) <= probabilities.len() {
                return Err("WavPack DSD: обрезаны вероятности".into());
            }
            let prob_len = probabilities.len();
            probabilities.copy_from_slice(&data[*ptr..*ptr + prob_len]);
            *ptr += prob_len;
        }

        let mut summed = vec![[0u16; 256]; bins];
        let mut lookup = Vec::new();
        let mut lookup_start = vec![0usize; bins];
        let mut total_summed = 0usize;
        for bi in 0..bins {
            let mut sum_values = 0u32;
            for i in 0..256 {
                sum_values += probabilities[bi * 256 + i] as u32;
                summed[bi][i] = sum_values as u16;
            }
            if sum_values != 0 {
                total_summed += sum_values as usize;
                if total_summed > bins * MAX_BYTES_PER_BIN {
                    return Err("WavPack DSD: слишком большая таблица вероятностей".into());
                }
                lookup_start[bi] = lookup.len();
                for i in 0..256 {
                    let c = probabilities[bi * 256 + i];
                    for _ in 0..c {
                        lookup.push(i as u8);
                    }
                }
            }
        }
        if data.len().saturating_sub(*ptr) < 4 {
            return Err("WavPack DSD: нет начального value".into());
        }
        let value = Self::read_u32_be(data, ptr)?;
        Ok(Self {
            probabilities,
            summed,
            lookup,
            lookup_start,
            bins,
            p0: 0,
            p1: 0,
            low: 0,
            high: 0xffff_ffff,
            value,
        })
    }

    fn decode(
        &mut self,
        data: &[u8],
        ptr: &mut usize,
        mono_data: bool,
        sample_count: usize,
        out: &mut Vec<u8>,
        crc: &mut u32,
    ) -> Result<(), String> {
        let total = if mono_data {
            sample_count
        } else {
            sample_count * 2
        };
        for _ in 0..total {
            if self.summed[self.p0][255] == 0 {
                return Err("WavPack DSD: пустая probability bin".into());
            }
            let mut mult = self.high.wrapping_sub(self.low) / self.summed[self.p0][255] as u32;
            if mult == 0 {
                if data.len().saturating_sub(*ptr) >= 4 {
                    self.value = Self::read_u32_be(data, ptr)?;
                } else {
                    return Err("WavPack DSD: обрыв range-битстрима".into());
                }
                self.low = 0;
                self.high = 0xffff_ffff;
                mult = self.high / self.summed[self.p0][255] as u32;
                if mult == 0 {
                    return Err("WavPack DSD: нулевой range mult".into());
                }
            }
            let index = (self.value.wrapping_sub(self.low) / mult) as usize;
            if index >= self.summed[self.p0][255] as usize {
                return Err("WavPack DSD: индекс вне таблицы".into());
            }
            let code = self.lookup[self.lookup_start[self.p0] + index];
            out.push(code);
            if code != 0 {
                let prev = self.summed[self.p0][code as usize - 1] as u32;
                self.low = self.low.wrapping_add(prev.wrapping_mul(mult));
            }
            let prob = self.probabilities[self.p0 * 256 + code as usize] as u32;
            self.high = self
                .low
                .wrapping_add(prob.wrapping_mul(mult))
                .wrapping_sub(1);
            *crc = crc.wrapping_mul(3).wrapping_add(code as u32);
            if mono_data {
                self.p0 = (code as usize) & (self.bins - 1);
            } else {
                self.p0 = self.p1;
                self.p1 = (code as usize) & (self.bins - 1);
            }
            while ((self.high ^ self.low) & 0xff00_0000) == 0 {
                if *ptr >= data.len() {
                    return Err("WavPack DSD: обрыв range-байтов".into());
                }
                self.value = (self.value << 8) | data[*ptr] as u32;
                *ptr += 1;
                self.high = (self.high << 8) | 0xff;
                self.low = self.low << 8;
            }
        }
        Ok(())
    }
}

const PTABLE_BITS: usize = 8;
const PTABLE_BINS: usize = 1 << PTABLE_BITS;
const UP: i32 = 0x0100_00feu32 as i32;
const DOWN: i32 = 0x0001_0000;
const DECAY: i32 = 8;
const PRECISION: i32 = 20;
const VALUE_ONE: i32 = 1 << PRECISION;
const PRECISION_USE: i32 = 12;

fn init_ptable(table: &mut [i32; PTABLE_BINS], rate_i: i32, rate_s: i32) {
    let mut value: i32 = 0x808000;
    let mut rate: i32 = rate_i << 8;
    let mut c = (rate + 128) >> 8;
    while c > 0 {
        value = value.wrapping_add((DOWN.wrapping_sub(value)) >> DECAY);
        c -= 1;
    }
    for i in 0..(PTABLE_BINS / 2) {
        table[i] = value;
        table[PTABLE_BINS - 1 - i] = 0x100ffff - value;
        if value > 0x010000 {
            rate = rate.wrapping_add(rate.wrapping_mul(rate_s).wrapping_add(128) >> 8);
            let mut c = (rate + 64) >> 7;
            while c > 0 {
                value = value.wrapping_add((DOWN.wrapping_sub(value)) >> DECAY);
                c -= 1;
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct DsdFilter {
    value: i32,
    filter0: i32,
    filter1: i32,
    filter2: i32,
    filter3: i32,
    filter4: i32,
    filter5: i32,
    filter6: i32,
    factor: i32,
    byte: u32,
}

struct DsdStateHigh {
    ptable: [i32; PTABLE_BINS],
    filters: [DsdFilter; 2],
    low: u32,
    high: u32,
    value: u32,
}

impl DsdStateHigh {
    fn init(data: &[u8], ptr: &mut usize, mono_data: bool) -> Result<Self, String> {
        let needed = if mono_data { 13 } else { 20 };
        if data.len().saturating_sub(*ptr) < needed {
            return Err("WavPack DSD high: обрезан заголовок".into());
        }
        let rate_i = data[*ptr] as i32;
        let rate_s = data[*ptr + 1] as i32;
        *ptr += 2;
        if rate_s != 20 {
            return Err("WavPack DSD high: неподдерживаемый rate_s".into());
        }
        let mut ptable = [0i32; PTABLE_BINS];
        init_ptable(&mut ptable, rate_i, rate_s);
        let channels = if mono_data { 1 } else { 2 };
        let mut filters = [DsdFilter::default(); 2];
        for f in filters.iter_mut().take(channels) {
            for field in [
                &mut f.filter1,
                &mut f.filter2,
                &mut f.filter3,
                &mut f.filter4,
                &mut f.filter5,
            ] {
                *field = (data[*ptr] as i32) << (PRECISION - 8);
                *ptr += 1;
            }
            f.filter6 = 0;
            let raw = data[*ptr] as u16 | ((data[*ptr + 1] as u16) << 8);
            *ptr += 2;
            f.factor = raw as i16 as i32;
        }
        if data.len().saturating_sub(*ptr) < 4 {
            return Err("WavPack DSD high: нет начального value".into());
        }
        let value =
            u32::from_be_bytes([data[*ptr], data[*ptr + 1], data[*ptr + 2], data[*ptr + 3]]);
        *ptr += 4;
        Ok(Self {
            ptable,
            filters,
            low: 0,
            high: 0xffff_ffff,
            value,
        })
    }

    #[inline]
    fn decode_bit(
        &mut self,
        sp: &mut DsdFilter,
        data: &[u8],
        ptr: &mut usize,
    ) -> Result<(), String> {
        let idx = ((sp.value >> (PRECISION - PRECISION_USE)) & 0xff) as usize;
        let pp = self.ptable[idx];
        let split = self
            .low
            .wrapping_add((self.high.wrapping_sub(self.low) >> 8).wrapping_mul((pp as u32) >> 16));
        if self.value <= split {
            self.high = split;
            self.ptable[idx] = pp.wrapping_add((UP.wrapping_sub(pp)) >> DECAY);
            sp.filter0 = -1;
        } else {
            self.low = split.wrapping_add(1);
            self.ptable[idx] = pp.wrapping_add((DOWN.wrapping_sub(pp)) >> DECAY);
            sp.filter0 = 0;
        }
        while ((self.high ^ self.low) & 0xff00_0000) == 0 {
            if *ptr >= data.len() {
                return Err("WavPack DSD high: обрыв range-байтов".into());
            }
            self.value = (self.value << 8) | data[*ptr] as u32;
            *ptr += 1;
            self.high = (self.high << 8) | 0xff;
            self.low = self.low << 8;
        }
        sp.value = sp.value.wrapping_add(sp.filter6.wrapping_mul(8));
        sp.byte = (sp.byte << 1) | ((sp.filter0 & 1) as u32);
        let sign1 = ((sp.value ^ sp.filter0) >> 31) | 1;
        let sign2 = (sp.value ^ sp.value.wrapping_sub(sp.filter6.wrapping_mul(16))) >> 31;
        sp.factor = sp.factor.wrapping_add(sign1 & sign2);
        let target = sp.filter0 & VALUE_ONE;
        sp.filter1 = sp
            .filter1
            .wrapping_add((target.wrapping_sub(sp.filter1)) >> 6);
        sp.filter2 = sp
            .filter2
            .wrapping_add((target.wrapping_sub(sp.filter2)) >> 4);
        sp.filter3 = sp
            .filter3
            .wrapping_add((sp.filter2.wrapping_sub(sp.filter3)) >> 4);
        sp.filter4 = sp
            .filter4
            .wrapping_add((sp.filter3.wrapping_sub(sp.filter4)) >> 4);
        sp.value = (sp.filter4.wrapping_sub(sp.filter5)) >> 4;
        sp.filter5 = sp.filter5.wrapping_add(sp.value);
        sp.filter6 = sp
            .filter6
            .wrapping_add((sp.value.wrapping_sub(sp.filter6)) >> 3);
        sp.value = sp
            .filter1
            .wrapping_sub(sp.filter5)
            .wrapping_add((sp.filter6.wrapping_mul(sp.factor)) >> 2);
        Ok(())
    }

    fn decode(
        &mut self,
        data: &[u8],
        ptr: &mut usize,
        mono_data: bool,
        sample_count: usize,
        out: &mut Vec<u8>,
        crc: &mut u32,
    ) -> Result<(), String> {
        let stereo = !mono_data;
        for _ in 0..sample_count {
            let mut f0 = self.filters[0];
            let mut f1 = self.filters[1];
            f0.value = f0
                .filter1
                .wrapping_sub(f0.filter5)
                .wrapping_add((f0.filter6.wrapping_mul(f0.factor)) >> 2);
            if stereo {
                f1.value = f1
                    .filter1
                    .wrapping_sub(f1.filter5)
                    .wrapping_add((f1.filter6.wrapping_mul(f1.factor)) >> 2);
            }
            for _ in 0..8 {
                self.decode_bit(&mut f0, data, ptr)?;
                if stereo {
                    self.decode_bit(&mut f1, data, ptr)?;
                }
            }
            out.push((f0.byte & 0xff) as u8);
            *crc = crc.wrapping_mul(3).wrapping_add((f0.byte & 0xff) as u32);
            f0.factor = f0.factor.wrapping_sub((f0.factor.wrapping_add(512)) >> 10);
            if stereo {
                out.push((f1.byte & 0xff) as u8);
                *crc = crc.wrapping_mul(3).wrapping_add((f1.byte & 0xff) as u32);
                f1.factor = f1.factor.wrapping_sub((f1.factor.wrapping_add(512)) >> 10);
            }
            self.filters[0] = f0;
            self.filters[1] = f1;
        }
        Ok(())
    }
}

struct DecodedDsdBlock {
    channels: Vec<Vec<u8>>,
    channel_count: Option<usize>,
}

fn decode_dsd_block(block: &[u8], header: &BlockHeader) -> Result<DecodedDsdBlock, String> {
    if (header.flags & DSD_FLAG) == 0 {
        return Err("WavPack DSD: блок без DSD_FLAG".into());
    }
    if (header.flags & HYBRID_FLAG) != 0 {
        return Err("WavPack DSD: hybrid не поддерживается".into());
    }
    if (header.flags & MONO_DATA) == MONO_DATA {
        return Err("WavPack DSD: одновременно MONO_FLAG и FALSE_STEREO".into());
    }
    let mono_data = (header.flags & MONO_DATA) != 0;
    let false_stereo = (header.flags & FALSE_STEREO) != 0;
    let ns = header.block_samples as usize;
    if ns > (1 << 18) {
        return Err("WavPack DSD: слишком большой блок".into());
    }
    let end = block.len().min(header.ck_size as usize + 8);
    let mut pos = 32usize;
    let mut dsd_data: Option<&[u8]> = None;
    let mut channel_count: Option<usize> = None;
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
            ID_DSD_BLOCK => dsd_data = Some(data),
            ID_CHANNEL_INFO if !data.is_empty() && data.len() <= 7 => {
                channel_count = Some(if data.len() >= 6 {
                    (data[0] as usize | (((data[2] & 0x0f) as usize) << 8)) + 1
                } else {
                    data[0] as usize
                });
            }
            _ => {}
        }
    }
    let dsd = dsd_data.ok_or_else(|| "WavPack DSD: нет DSD-блока".to_string())?;
    if dsd.len() < 2 {
        return Err("WavPack DSD: короткий DSD-блок".into());
    }
    if dsd[0] > 31 {
        return Err("WavPack DSD: некорректный dsd power".into());
    }
    let mode = dsd[1];
    let data = &dsd[2..];
    let mut ptr = 0usize;
    let mut flat: Vec<u8> = Vec::new();
    let mut crc = 0xffff_ffffu32;
    match mode {
        0 => {
            let need = if mono_data { ns } else { ns * 2 };
            if data.len() != need {
                return Err("WavPack DSD: неверный размер raw DSD-блока".into());
            }
            for &b in data {
                flat.push(b);
                crc = crc.wrapping_mul(3).wrapping_add(b as u32);
            }
        }
        1 => {
            let mut state = DsdStateFast::init(data, &mut ptr)?;
            state.decode(data, &mut ptr, mono_data, ns, &mut flat, &mut crc)?;
        }
        3 => {
            let mut state = DsdStateHigh::init(data, &mut ptr, mono_data)?;
            state.decode(data, &mut ptr, mono_data, ns, &mut flat, &mut crc)?;
        }
        other => {
            return Err(format!("WavPack DSD: неподдерживаемый режим {other}"));
        }
    }
    let expected = if mono_data { ns } else { ns * 2 };
    if flat.len() != expected {
        return Err("WavPack DSD: неверное количество декодированных байт".into());
    }
    if crc != header.crc {
        return Err("WavPack DSD: ошибка CRC блока".into());
    }
    let channels = if mono_data {
        if false_stereo {
            vec![flat.clone(), flat]
        } else {
            vec![flat]
        }
    } else {
        let mut left = Vec::with_capacity(ns);
        let mut right = Vec::with_capacity(ns);
        for (i, &b) in flat.iter().enumerate() {
            if i & 1 == 0 {
                left.push(b);
            } else {
                right.push(b);
            }
        }
        vec![left, right]
    };
    let channel_count = channel_count.or_else(|| {
        if (header.flags & MONO_FLAG) != 0 {
            Some(1)
        } else {
            Some(2)
        }
    });
    Ok(DecodedDsdBlock {
        channels,
        channel_count,
    })
}

struct DsdGroup {
    frames: Vec<[u8; 2]>,
    next_offset: u64,
}

fn decode_dsd_group_at(
    file: &mut BufReader<File>,
    file_len: u64,
    start_offset: u64,
) -> Result<Option<DsdGroup>, String> {
    if read_header_at(file, start_offset).is_none() {
        return Ok(None);
    }
    let (first_header, first_block, mut next_offset) =
        read_full_block_at(file, start_offset, file_len)?;
    if (first_header.flags & DSD_FLAG) == 0 {
        return Err("WavPack: ожидался DSD-блок".into());
    }
    let ns = first_header.block_samples as usize;
    let first = decode_dsd_block(&first_block, &first_header)?;
    let channel_count = first
        .channel_count
        .unwrap_or_else(|| first.channels.len().max(1))
        .max(1);
    let needed = channel_count.min(2);
    let mut group_channels: Vec<Vec<u8>> = Vec::new();
    for ch in first.channels {
        if group_channels.len() < needed {
            group_channels.push(ch);
        }
    }
    if (first_header.flags & FINAL_BLOCK) == 0
        && (first_header.flags & (INITIAL_BLOCK | FINAL_BLOCK)) != 0
    {
        let mut offset = next_offset;
        loop {
            let Some(next_header) = read_header_at(file, offset) else {
                return Err("WavPack: многоканальная DSD-группа обрезана".into());
            };
            if next_header.block_index != first_header.block_index
                || next_header.block_samples != first_header.block_samples
            {
                return Err("WavPack: несогласованная многоканальная DSD-группа".into());
            }
            let len = next_header
                .block_len()
                .ok_or_else(|| "WavPack: некорректный размер блока".to_string())?;
            if offset.saturating_add(len) > file_len {
                return Err("WavPack: блок выходит за конец файла".into());
            }
            if group_channels.len() < needed && ns > 0 {
                let (_h, block, block_next) = read_full_block_at(file, offset, file_len)?;
                let decoded = decode_dsd_block(&block, &next_header)?;
                for ch in decoded.channels {
                    if group_channels.len() < needed {
                        if ch.len() != ns {
                            return Err("WavPack DSD: разная длина каналов в группе".into());
                        }
                        group_channels.push(ch);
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
    let mut frames = Vec::with_capacity(ns);
    if ns > 0 {
        if group_channels.len() >= 2 {
            let (l, r) = (&group_channels[0], &group_channels[1]);
            if l.len() != ns || r.len() != ns {
                return Err("WavPack DSD: некорректная длина каналов".into());
            }
            for i in 0..ns {
                frames.push([l[i], r[i]]);
            }
        } else if let Some(l) = group_channels.first() {
            for &b in l {
                frames.push([b, b]);
            }
        } else {
            return Err("WavPack DSD: нет каналов в блоке".into());
        }
    }
    Ok(Some(DsdGroup {
        frames,
        next_offset,
    }))
}

/// Streaming WavPack DSD reader. Yields temporal MSB-first DSD bytes, one
/// byte per channel per call (`read_byte`), matching `DsdFileReader`'s
/// internal representation.
pub(crate) struct WavPackDsdReader {
    file: BufReader<File>,
    file_len: u64,
    next_offset: u64,
    pending: VecDeque<[u8; 2]>,
    pub(crate) channels: usize,
    pub(crate) native_rate: u32,
    pub(crate) byte_rate: u32,
    pub(crate) duration: f64,
    total_samples: Option<u64>,
    error_logged: bool,
    last_error: Option<String>,
}

impl WavPackDsdReader {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let mut file = BufReader::new(File::open(path).map_err(|e| format!("WavPack: {e}"))?);
        let file_len = file
            .seek(SeekFrom::End(0))
            .map_err(|e| format!("WavPack: seek error: {e}"))?;
        let header = read_header_at(&mut file, 0)
            .ok_or_else(|| "WavPack: некорректный заголовок файла".to_string())?;
        if (header.flags & DSD_FLAG) == 0 {
            return Err("WavPack: файл не является DSD".into());
        }
        if (header.flags & HYBRID_FLAG) != 0 {
            return Err("WavPack DSD: hybrid не поддерживается".into());
        }
        let (_, first_block, _) = read_full_block_at(&mut file, 0, file_len)?;
        let inspect = inspect_block_metadata(&first_block)?;
        let dsd = inspect
            .dsd_multiplier
            .ok_or_else(|| "WavPack DSD: нет DSD metadata".to_string())?;
        let base_rate = inspect
            .sample_rate
            .unwrap_or_else(|| header.sample_rate())
            .max(1);
        let byte_rate = base_rate
            .checked_mul(dsd)
            .ok_or_else(|| "WavPack DSD: переполнение частоты".to_string())?;
        let native_rate = byte_rate
            .checked_mul(8)
            .ok_or_else(|| "WavPack DSD: переполнение частоты DSD".to_string())?;
        let channels = inspect.channel_count.unwrap_or_else(|| {
            if (header.flags & MONO_FLAG) != 0 {
                1
            } else {
                2
            }
        });
        let total_samples = match header.total_samples {
            Some(total) => Some(total),
            None => Some(scan_total_samples(&mut file, file_len)?),
        };
        let duration = total_samples.unwrap_or(0) as f64 / byte_rate as f64;
        Ok(Self {
            file,
            file_len,
            next_offset: 0,
            pending: VecDeque::new(),
            channels,
            native_rate,
            byte_rate,
            duration,
            total_samples,
            error_logged: false,
            last_error: None,
        })
    }

    fn load_next_group(&mut self) -> bool {
        let mut guard = 0usize;
        while self.next_offset < self.file_len {
            guard += 1;
            if guard > 1_000_000 {
                break;
            }
            match decode_dsd_group_at(&mut self.file, self.file_len, self.next_offset) {
                Ok(Some(group)) => {
                    if group.next_offset <= self.next_offset {
                        if self.last_error.is_none() {
                            self.last_error =
                                Some("WavPack DSD: курсор чтения не продвигается".into());
                        }
                        break;
                    }
                    self.next_offset = group.next_offset;
                    if group.frames.is_empty() {
                        continue;
                    }
                    self.pending.extend(group.frames);
                    return true;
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
        false
    }

    /// Returns one DSD byte for left and right channels (8 DSD bits each).
    /// Mono files are duplicated to both channels.
    pub(crate) fn read_byte(&mut self, out: &mut [u8; 2]) -> bool {
        if let Some(pair) = self.pending.pop_front() {
            *out = pair;
            return true;
        }
        if self.load_next_group() {
            if let Some(pair) = self.pending.pop_front() {
                *out = pair;
                return true;
            }
        }
        false
    }

    pub(crate) fn read_frame16(&mut self, out: &mut [[u8; 2]; 2]) -> bool {
        let mut a = [0u8; 2];
        if !self.read_byte(&mut a) {
            return false;
        }
        let mut b = [0u8; 2];
        if !self.read_byte(&mut b) {
            out[0] = [a[0], 0x55];
            out[1] = [a[1], 0x55];
            return true;
        }
        out[0] = [a[0], b[0]];
        out[1] = [a[1], b[1]];
        true
    }

    /// Seek to an absolute byte position (per channel) in the DSD stream.
    pub(crate) fn seek_bytes(&mut self, target: u64) {
        self.pending.clear();
        self.error_logged = false;
        self.last_error = None;
        if self.total_samples.is_some_and(|t| target >= t) {
            self.next_offset = self.file_len;
            return;
        }
        let mut offset = 0u64;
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
            if target >= first.block_index && target < first.block_index + ns {
                match decode_dsd_group_at(&mut self.file, self.file_len, offset) {
                    Ok(Some(group)) => {
                        let skip = target.saturating_sub(first.block_index) as usize;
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

impl WavPackDsdReader {
    pub(crate) fn decode_error(&self) -> Option<String> {
        self.last_error.clone()
    }
}

/// WavPack DSD decoded to PCM through the shared LUT FIR decimator
/// (16x = DSD/16, 8x = DSD/8), matching DsdRawSource's output format.
pub(crate) struct WavPackDsdPcmSource {
    reader: WavPackDsdReader,
    ratio: DsdPcmRatio,
    out_rate: u32,
    duration: f64,
    decimator: &'static DsdDecimator,
    states: Vec<DsdChannelState>,
    frame_buf: [[u8; 2]; 2],
}

impl WavPackDsdPcmSource {
    pub(crate) fn open(path: &Path, ratio: DsdPcmRatio) -> Result<Self, String> {
        let reader = WavPackDsdReader::open(path)?;
        let out_rate = (reader.native_rate / ratio.decimation()).max(1);
        let duration = reader.duration;
        let decimator = DsdDecimator::for_ratio(ratio);
        let states = (0..2).map(|_| decimator.new_state()).collect();
        Ok(Self {
            reader,
            ratio,
            out_rate,
            duration,
            decimator,
            states,
            frame_buf: [[0u8; 2]; 2],
        })
    }
}

impl RawSource for WavPackDsdPcmSource {
    fn sample_rate(&self) -> u32 {
        self.out_rate
    }

    fn duration(&self) -> f64 {
        self.duration
    }

    fn decode_error(&self) -> Option<String> {
        self.reader.decode_error()
    }

    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        let bytes_per_output = (self.ratio.decimation() / 8) as usize;
        let outputs_per_read = 2 / bytes_per_output;
        let mut produced = 0usize;
        while produced < wanted_frames {
            if !self.reader.read_frame16(&mut self.frame_buf) {
                break;
            }
            for k in 0..outputs_per_read {
                if produced >= wanted_frames {
                    break;
                }
                let mut vals = [0.0f32; 2];
                for ch in 0..2 {
                    let state = &mut self.states[ch];
                    let mut value = 0.0f32;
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
                let (l, r) = dsd_downmix(&vals);
                out.push(l);
                out.push(r);
                produced += 1;
            }
        }
    }

    fn seek(&mut self, secs: f64) {
        let target = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
        let out_frame = (target * self.out_rate as f64).floor() as u64;
        let bytes_per_output = (self.ratio.decimation() / 8) as u64;
        let byte_pos = out_frame.saturating_mul(bytes_per_output);
        self.reader.seek_bytes(byte_pos);
        for state in &mut self.states {
            *state = self.decimator.new_state();
        }
    }
}
