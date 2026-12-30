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

//! Lossless PCM unpacking, decorrelation, integer/float fixup and metadata
//! readers (port of `unpack.c`, `decorr_utils.c`, `unpack_floats.c` and the
//! non-hybrid parts of `open_utils.c`).

use super::words::{restore_weight, wp_exp2s, BitReader, WordsState};
use super::*;

const MAX_TERM: usize = 8;
const MAX_NTERMS: usize = 16;

const FLOAT_SHIFT_ONES: u8 = 1;
const FLOAT_SHIFT_SAME: u8 = 2;
const FLOAT_SHIFT_SENT: u8 = 4;
const FLOAT_ZEROS_SENT: u8 = 8;
const FLOAT_NEG_ZEROS: u8 = 0x10;
const FLOAT_EXCEPTIONS: u8 = 0x20;

/// Decoded PCM block. `channels` holds one vector per physical decoded
/// output channel (1 for mono, 2 for stereo/false-stereo), normalized f64.
/// For integer PCM, `exact_channels` holds the same channels as left-justified
/// i32 samples for bit-exact bypass.
pub(super) struct PcmBlock {
    pub channels: Vec<Vec<f64>>,
    pub raw_channels: Vec<Vec<i32>>,
    pub exact_channels: Option<Vec<Vec<i32>>>,
    pub exact_bits: Option<u8>,
    pub channel_count: Option<usize>,
    pub channel_mask: Option<u32>,
}

#[derive(Clone, Copy, Default)]
struct DecorrPass {
    term: i32,
    delta: i32,
    weight_a: i32,
    weight_b: i32,
    samples_a: [i32; MAX_TERM],
    samples_b: [i32; MAX_TERM],
}

#[inline]
fn apply_weight(weight: i32, sample: i32) -> i32 {
    // Faithful port of WavPack's apply_weight()/apply_weight_i()/
    // apply_weight_f(): the split form avoids 32-bit overflow and keeps
    // bit-exact rounding for samples exceeding 16 bits.
    if sample == sample as i16 as i32 {
        weight.wrapping_mul(sample).wrapping_add(512) >> 10
    } else {
        let lo = (sample & 0xffff).wrapping_mul(weight) >> 9;
        let hi = ((sample & !0xffff) >> 9).wrapping_mul(weight);
        lo.wrapping_add(hi).wrapping_add(1) >> 1
    }
}

#[inline]
fn update_weight(weight: &mut i32, delta: i32, source: i32, result: i32) {
    if source != 0 && result != 0 {
        let s = (source ^ result) >> 31;
        *weight = (delta ^ s).wrapping_add(weight.wrapping_sub(s));
    }
}

#[inline]
fn update_weight_clip(weight: &mut i32, delta: i32, source: i32, result: i32) {
    if source != 0 && result != 0 {
        let s = (source ^ result) >> 31;
        let mut w = (*weight ^ s).wrapping_add(delta.wrapping_sub(s));
        if w > 1024 {
            w = 1024;
        }
        *weight = (w ^ s).wrapping_sub(s);
    }
}

fn decorr_mono_pass(pass: &mut DecorrPass, buffer: &mut [i32]) {
    let delta = pass.delta;
    let mut weight_a = pass.weight_a;
    match pass.term {
        17 => {
            for sample in buffer.iter_mut() {
                let sam_a = pass.samples_a[0]
                    .wrapping_mul(2)
                    .wrapping_sub(pass.samples_a[1]);
                pass.samples_a[1] = pass.samples_a[0];
                let residual = *sample;
                let value = apply_weight(weight_a, sam_a).wrapping_add(residual);
                pass.samples_a[0] = value;
                update_weight(&mut weight_a, delta, sam_a, residual);
                *sample = value;
            }
        }
        18 => {
            for sample in buffer.iter_mut() {
                let sam_a = (pass.samples_a[0]
                    .wrapping_mul(3)
                    .wrapping_sub(pass.samples_a[1]))
                    >> 1;
                pass.samples_a[1] = pass.samples_a[0];
                let residual = *sample;
                let value = apply_weight(weight_a, sam_a).wrapping_add(residual);
                pass.samples_a[0] = value;
                update_weight(&mut weight_a, delta, sam_a, residual);
                *sample = value;
            }
        }
        term => {
            let mut m = 0usize;
            let mut k = (term & (MAX_TERM as i32 - 1)) as usize;
            for sample in buffer.iter_mut() {
                let sam_a = pass.samples_a[m];
                let residual = *sample;
                let value = apply_weight(weight_a, sam_a).wrapping_add(residual);
                pass.samples_a[k] = value;
                update_weight(&mut weight_a, delta, sam_a, residual);
                *sample = value;
                m = (m + 1) & (MAX_TERM - 1);
                k = (k + 1) & (MAX_TERM - 1);
            }
            if m != 0 {
                let temp = pass.samples_a;
                for idx in 0..MAX_TERM {
                    pass.samples_a[idx] = temp[(idx + m) & (MAX_TERM - 1)];
                }
            }
        }
    }
    pass.weight_a = weight_a;
}

fn decorr_stereo_pass(pass: &mut DecorrPass, buffer: &mut [i32]) {
    let delta = pass.delta;
    match pass.term {
        17 => {
            for frame in buffer.chunks_exact_mut(2) {
                let sam = pass.samples_a[0]
                    .wrapping_mul(2)
                    .wrapping_sub(pass.samples_a[1]);
                pass.samples_a[1] = pass.samples_a[0];
                let tmp = frame[0];
                let value = apply_weight(pass.weight_a, sam).wrapping_add(tmp);
                pass.samples_a[0] = value;
                update_weight(&mut pass.weight_a, delta, sam, tmp);
                frame[0] = value;

                let sam = pass.samples_b[0]
                    .wrapping_mul(2)
                    .wrapping_sub(pass.samples_b[1]);
                pass.samples_b[1] = pass.samples_b[0];
                let tmp = frame[1];
                let value = apply_weight(pass.weight_b, sam).wrapping_add(tmp);
                pass.samples_b[0] = value;
                update_weight(&mut pass.weight_b, delta, sam, tmp);
                frame[1] = value;
            }
        }
        18 => {
            for frame in buffer.chunks_exact_mut(2) {
                let sam = pass.samples_a[0]
                    .wrapping_add(pass.samples_a[0].wrapping_sub(pass.samples_a[1]) >> 1);
                pass.samples_a[1] = pass.samples_a[0];
                let tmp = frame[0];
                let value = apply_weight(pass.weight_a, sam).wrapping_add(tmp);
                pass.samples_a[0] = value;
                update_weight(&mut pass.weight_a, delta, sam, tmp);
                frame[0] = value;

                let sam = pass.samples_b[0]
                    .wrapping_add(pass.samples_b[0].wrapping_sub(pass.samples_b[1]) >> 1);
                pass.samples_b[1] = pass.samples_b[0];
                let tmp = frame[1];
                let value = apply_weight(pass.weight_b, sam).wrapping_add(tmp);
                pass.samples_b[0] = value;
                update_weight(&mut pass.weight_b, delta, sam, tmp);
                frame[1] = value;
            }
        }
        -1 => {
            for frame in buffer.chunks_exact_mut(2) {
                let residual_l = frame[0];
                let residual_r = frame[1];
                let sam_l = pass.samples_a[0];
                let left = residual_l.wrapping_add(apply_weight(pass.weight_a, sam_l));
                update_weight_clip(&mut pass.weight_a, delta, sam_l, residual_l);
                let sam_r = left;
                let right = residual_r.wrapping_add(apply_weight(pass.weight_b, sam_r));
                update_weight_clip(&mut pass.weight_b, delta, sam_r, residual_r);
                pass.samples_a[0] = right;
                frame[0] = left;
                frame[1] = right;
            }
        }
        -2 => {
            for frame in buffer.chunks_exact_mut(2) {
                let residual_l = frame[0];
                let residual_r = frame[1];
                let sam_r = pass.samples_b[0];
                let right = residual_r.wrapping_add(apply_weight(pass.weight_b, sam_r));
                update_weight_clip(&mut pass.weight_b, delta, sam_r, residual_r);
                let sam_l = right;
                let left = residual_l.wrapping_add(apply_weight(pass.weight_a, sam_l));
                update_weight_clip(&mut pass.weight_a, delta, sam_l, residual_l);
                pass.samples_b[0] = left;
                frame[0] = left;
                frame[1] = right;
            }
        }
        -3 => {
            for frame in buffer.chunks_exact_mut(2) {
                let residual_l = frame[0];
                let residual_r = frame[1];
                let sam_l = pass.samples_a[0];
                let sam_r = pass.samples_b[0];
                let left = residual_l.wrapping_add(apply_weight(pass.weight_a, sam_l));
                update_weight_clip(&mut pass.weight_a, delta, sam_l, residual_l);
                let right = residual_r.wrapping_add(apply_weight(pass.weight_b, sam_r));
                update_weight_clip(&mut pass.weight_b, delta, sam_r, residual_r);
                pass.samples_a[0] = right;
                pass.samples_b[0] = left;
                frame[0] = left;
                frame[1] = right;
            }
        }
        term => {
            let mut m = 0usize;
            let mut k = (term & (MAX_TERM as i32 - 1)) as usize;
            for frame in buffer.chunks_exact_mut(2) {
                let sam = pass.samples_a[m];
                let residual = frame[0];
                let value_a = apply_weight(pass.weight_a, sam).wrapping_add(residual);
                pass.samples_a[k] = value_a;
                update_weight(&mut pass.weight_a, delta, sam, residual);
                frame[0] = value_a;

                let sam = pass.samples_b[m];
                let residual = frame[1];
                let value_b = apply_weight(pass.weight_b, sam).wrapping_add(residual);
                pass.samples_b[k] = value_b;
                update_weight(&mut pass.weight_b, delta, sam, residual);
                frame[1] = value_b;
                m = (m + 1) & (MAX_TERM - 1);
                k = (k + 1) & (MAX_TERM - 1);
            }
        }
    }
}

fn read_decorr_terms(
    data: &[u8],
    passes: &mut [DecorrPass; MAX_NTERMS],
    num_terms: &mut usize,
    mono_data: bool,
) -> Result<(), String> {
    if data.len() > MAX_NTERMS {
        return Err("WavPack: слишком много terms".into());
    }
    *num_terms = data.len();
    for (i, byte) in data.iter().enumerate() {
        let term = (*byte & 0x1f) as i32 - 5;
        let delta = ((*byte >> 5) & 0x7) as i32;
        if term == 0
            || term < -3
            || (term > MAX_TERM as i32 && term < 17)
            || term > 18
            || (mono_data && term < 0)
        {
            return Err("WavPack: некорректный decorr term".into());
        }
        let idx = *num_terms - 1 - i;
        passes[idx] = DecorrPass {
            term,
            delta,
            ..Default::default()
        };
    }
    Ok(())
}

fn read_decorr_weights(
    data: &[u8],
    passes: &mut [DecorrPass; MAX_NTERMS],
    num_terms: usize,
    mono_data: bool,
) -> Result<(), String> {
    let termcnt = if mono_data {
        data.len()
    } else {
        data.len() / 2
    };
    if termcnt > num_terms {
        return Err("WavPack: weights без terms".into());
    }
    for pass in passes.iter_mut().take(num_terms) {
        pass.weight_a = 0;
        pass.weight_b = 0;
    }
    let mut idx = num_terms;
    let mut bp = 0usize;
    for _ in 0..termcnt {
        idx -= 1;
        if bp >= data.len() {
            return Err("WavPack: обрезаны weights".into());
        }
        passes[idx].weight_a = restore_weight(data[bp] as i8);
        bp += 1;
        if !mono_data {
            if bp >= data.len() {
                return Err("WavPack: обрезаны stereo weights".into());
            }
            passes[idx].weight_b = restore_weight(data[bp] as i8);
            bp += 1;
        }
    }
    Ok(())
}

fn read_decorr_samples(
    data: &[u8],
    passes: &mut [DecorrPass; MAX_NTERMS],
    num_terms: usize,
    mono_data: bool,
) -> Result<(), String> {
    for pass in passes.iter_mut().take(num_terms) {
        pass.samples_a = [0; MAX_TERM];
        pass.samples_b = [0; MAX_TERM];
    }
    let mut bp = 0usize;
    let mut idx = num_terms;
    let read_sample = |bp: &mut usize| -> Result<i32, String> {
        if *bp + 2 > data.len() {
            return Err("WavPack: обрезаны decorr samples".into());
        }
        let v = i16::from_le_bytes([data[*bp], data[*bp + 1]]) as i32;
        *bp += 2;
        Ok(wp_exp2s(v))
    };
    while idx > 0 && bp < data.len() {
        idx -= 1;
        let pass = &mut passes[idx];
        if pass.term > MAX_TERM as i32 {
            pass.samples_a[0] = read_sample(&mut bp)?;
            pass.samples_a[1] = read_sample(&mut bp)?;
            if !mono_data {
                pass.samples_b[0] = read_sample(&mut bp)?;
                pass.samples_b[1] = read_sample(&mut bp)?;
            }
        } else if pass.term < 0 {
            pass.samples_a[0] = read_sample(&mut bp)?;
            pass.samples_b[0] = read_sample(&mut bp)?;
        } else {
            let cnt = pass.term as usize;
            for m in 0..cnt {
                pass.samples_a[m] = read_sample(&mut bp)?;
                if !mono_data {
                    pass.samples_b[m] = read_sample(&mut bp)?;
                }
            }
        }
    }
    if bp != data.len() {
        return Err("WavPack: лишние данные в decorr samples".into());
    }
    Ok(())
}

fn read_entropy_vars(data: &[u8], words: &mut WordsState, mono_data: bool) -> Result<(), String> {
    let expected = if mono_data { 6 } else { 12 };
    if data.len() != expected {
        return Err("WavPack: неверная длина entropy vars".into());
    }
    let mut bp = 0usize;
    let channels = if mono_data { 1 } else { 2 };
    for ch in 0..channels {
        let mut vals = [0i32; 3];
        for m in 0..3 {
            vals[m] = u16::from_le_bytes([data[bp], data[bp + 1]]) as i32;
            bp += 2;
        }
        words.set_medians(ch, vals);
    }
    Ok(())
}

fn read_channel_info(data: &[u8]) -> Result<(usize, u32), String> {
    parse_channel_info(data).ok_or_else(|| "WavPack: некорректный channel info".to_string())
}

#[inline]
fn set_mantissa(f: &mut u32, v: u32) {
    *f ^= (*f ^ v) & 0x7fffff;
}

#[inline]
fn set_exponent(f: &mut u32, v: i32) {
    *f ^= (*f ^ (((v as u32) & 0xff) << 23)) & 0x7f80_0000;
}

#[inline]
fn set_sign(f: &mut u32, v: u32) {
    *f ^= (*f ^ ((v & 1) << 31)) & 0x8000_0000;
}

fn normalize_float_bits(v: &mut u32, delta_exp: i32) {
    if delta_exp == 0 {
        return;
    }
    let exp = ((*v >> 23) & 0xff) as i32;
    if exp == 0 || exp + delta_exp <= 0 {
        *v = 0;
    } else if exp == 255 || exp + delta_exp >= 255 {
        set_exponent(v, 255);
        set_mantissa(v, 0);
    } else {
        set_exponent(v, exp + delta_exp);
    }
}

fn count_bits(v: u32) -> u32 {
    if v == 0 {
        0
    } else {
        32 - v.leading_zeros()
    }
}

fn float_values_nowvx(
    values: &mut [i32],
    float_flags: u8,
    float_shift: u8,
    float_max_exp: u8,
    delta_exp: i32,
) {
    let shift = (float_shift & 0x1f) as u32;
    for value in values.iter_mut() {
        let orig = *value;
        let mut outval = 0u32;
        if orig != 0 {
            let mut val = (orig as u32).wrapping_shl(shift);
            if (val as i32) < 0 {
                val = (val as i32).wrapping_neg() as u32;
                set_sign(&mut outval, 1);
            }
            let mut exp = float_max_exp as i32;
            if val >= 0x100_0000 {
                while val & 0x0f00_0000 != 0 {
                    val >>= 1;
                    exp += 1;
                }
            } else if exp != 0 {
                let mut shift_count = 0u32;
                while val & 0x80_0000 == 0 {
                    exp -= 1;
                    if exp == 0 {
                        break;
                    }
                    shift_count += 1;
                    val = val.wrapping_shl(1);
                }
                shift_count &= 0x1f;
                if shift_count != 0 && (float_flags & FLOAT_SHIFT_ONES) != 0 {
                    val |= (1u32 << shift_count) - 1;
                }
            }
            set_mantissa(&mut outval, val);
            set_exponent(&mut outval, exp);
        }
        normalize_float_bits(&mut outval, delta_exp);
        *value = outval as i32;
    }
}

fn float_values_wvx(
    values: &mut [i32],
    bits: &mut BitReader<'_>,
    float_flags: u8,
    float_shift: u8,
    float_max_exp: u8,
    delta_exp: i32,
    min_shifted_zeros: u32,
    max_shifted_ones: u32,
    crc_x: &mut u32,
) {
    let shift = (float_shift & 0x1f) as u32;
    for value in values.iter_mut() {
        let mut outval = 0u32;
        let orig = *value;
        if orig == 0 {
            if (float_flags & FLOAT_ZEROS_SENT) != 0 {
                if bits.get_bit() != 0 {
                    let temp = bits.get_bits(23);
                    set_mantissa(&mut outval, temp);
                    if float_max_exp >= 25 {
                        let temp = bits.get_bits(8);
                        set_exponent(&mut outval, temp as i32);
                    }
                    set_sign(&mut outval, bits.get_bit());
                } else if (float_flags & FLOAT_NEG_ZEROS) != 0 {
                    set_sign(&mut outval, bits.get_bit());
                }
            }
        } else {
            let mut val = (orig as u32).wrapping_shl(shift);
            if (val as i32) < 0 {
                val = (val as i32).wrapping_neg() as u32;
                set_sign(&mut outval, 1);
            }
            if val == 0x100_0000 {
                if bits.get_bit() != 0 {
                    let temp = bits.get_bits(23);
                    set_mantissa(&mut outval, temp);
                }
                set_exponent(&mut outval, 255);
            } else {
                let mut exp = float_max_exp as i32;
                let mut shift_count = 0u32;
                if exp != 0 {
                    while val & 0x80_0000 == 0 {
                        exp -= 1;
                        if exp == 0 {
                            break;
                        }
                        shift_count += 1;
                        val = val.wrapping_shl(1);
                    }
                }
                shift_count &= 0x1f;
                if shift_count != 0 {
                    if (float_flags & FLOAT_SHIFT_ONES) != 0
                        || ((float_flags & FLOAT_SHIFT_SAME) != 0 && bits.get_bit() != 0)
                    {
                        val |= (1u32 << shift_count) - 1;
                    } else if (float_flags & FLOAT_SHIFT_SENT) != 0 {
                        let mask = (1u32 << shift_count) - 1;
                        let mut num_zeros = 0u32;
                        if max_shifted_ones != 0 && shift_count > max_shifted_ones {
                            num_zeros = shift_count - max_shifted_ones;
                        }
                        if min_shifted_zeros > num_zeros {
                            num_zeros = if min_shifted_zeros > shift_count {
                                shift_count
                            } else {
                                min_shifted_zeros
                            };
                        }
                        let num_bits = shift_count.saturating_sub(num_zeros);
                        if num_bits > 0 {
                            let temp = bits.get_bits(num_bits as usize);
                            val |= (temp.wrapping_shl(num_zeros)) & mask;
                        }
                    }
                }
                set_mantissa(&mut outval, val);
                set_exponent(&mut outval, exp);
            }
        }
        let mantissa = outval & 0x7fffff;
        let exponent = (outval >> 23) & 0xff;
        let sign = (outval >> 31) & 1;
        *crc_x = crc_x
            .wrapping_mul(27)
            .wrapping_add(mantissa.wrapping_mul(9))
            .wrapping_add(exponent.wrapping_mul(3))
            .wrapping_add(sign);
        normalize_float_bits(&mut outval, delta_exp);
        *value = outval as i32;
    }
}

struct WvxRaw<'a> {
    crc: u32,
    data: &'a [u8],
    new_format: bool,
}

#[derive(Clone, Copy, Default)]
struct ShapingState {
    shaping_acc: [i32; 2],
    shaping_delta: [i32; 2],
    error: [i32; 2],
}

fn read_shaping_info(data: &[u8], mono_data: bool, dc: &mut ShapingState) -> Result<(), String> {
    if data.len() == 2 {
        dc.shaping_acc[0] = ((restore_weight(data[0] as i8) as u32) << 16) as i32;
        dc.shaping_acc[1] = ((restore_weight(data[1] as i8) as u32) << 16) as i32;
        dc.shaping_delta = [0; 2];
        dc.error = [0; 2];
        return Ok(());
    }
    let min_len = if mono_data { 4 } else { 8 };
    if data.len() < min_len {
        return Err("WavPack: некорректный shaping info".into());
    }
    let read_i16 = |b: &[u8]| i16::from_le_bytes([b[0], b[1]]) as i32;
    dc.error[0] = wp_exp2s(read_i16(&data[0..2]));
    dc.shaping_acc[0] = wp_exp2s(read_i16(&data[2..4]));
    dc.shaping_delta = [0; 2];
    let mut off = 4usize;
    if !mono_data {
        dc.error[1] = wp_exp2s(read_i16(&data[4..6]));
        dc.shaping_acc[1] = wp_exp2s(read_i16(&data[6..8]));
        off = 8;
    }
    let delta_len = if mono_data { 6 } else { 12 };
    if data.len() == delta_len {
        if off + 2 <= data.len() {
            dc.shaping_delta[0] = wp_exp2s(read_i16(&data[off..off + 2]));
        }
        if !mono_data && off + 4 <= data.len() {
            dc.shaping_delta[1] = wp_exp2s(read_i16(&data[off + 2..off + 4]));
        }
    }
    Ok(())
}

struct DecodeState<'a> {
    passes: [DecorrPass; MAX_NTERMS],
    num_terms: usize,
    words: WordsState,
    int32_info: Option<[u8; 4]>,
    float_info: Option<[u8; 4]>,
    bitstream: Option<&'a [u8]>,
    wvc_bitstream: Option<&'a [u8]>,
    wvx_raw: Option<WvxRaw<'a>>,
    shaping: ShapingState,
    channel_count: Option<usize>,
    channel_mask: Option<u32>,
}

fn parse_metadata_into<'a>(
    block: &'a [u8],
    header: &BlockHeader,
    mono_data: bool,
    state: &mut DecodeState<'a>,
) -> Result<(), String> {
    if block.len() < 32 {
        return Err("WavPack: некорректный блок".into());
    }
    let mut pos = 32usize;
    let end = block.len().min(header.ck_size as usize + 8);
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
            ID_DECORR_TERMS => {
                read_decorr_terms(data, &mut state.passes, &mut state.num_terms, mono_data)?;
            }
            ID_DECORR_WEIGHTS => {
                read_decorr_weights(data, &mut state.passes, state.num_terms, mono_data)?;
            }
            ID_DECORR_SAMPLES => {
                read_decorr_samples(data, &mut state.passes, state.num_terms, mono_data)?;
            }
            ID_ENTROPY_VARS => {
                read_entropy_vars(data, &mut state.words, mono_data)?;
            }
            ID_HYBRID_PROFILE => {
                state
                    .words
                    .read_hybrid_profile(data, mono_data, header.flags)?;
            }
            ID_SHAPING_WEIGHTS => {
                read_shaping_info(data, mono_data, &mut state.shaping)?;
            }
            ID_INT32_INFO => {
                if data.len() != 4 {
                    return Err("WavPack: неверная длина int32 info".into());
                }
                state.int32_info = Some([data[0], data[1], data[2], data[3]]);
            }
            ID_FLOAT_INFO => {
                if data.len() != 4 {
                    return Err("WavPack: неверная длина float info".into());
                }
                state.float_info = Some([data[0], data[1], data[2], data[3]]);
            }
            ID_WVX_BITSTREAM | ID_WVX_NEW_BITSTREAM => {
                if data.len() <= 4 || (data.len() & 1) != 0 {
                    return Err("WavPack: некорректный WVX bitstream".into());
                }
                let crc = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                state.wvx_raw = Some(WvxRaw {
                    crc,
                    data: &data[4..],
                    new_format: id == ID_WVX_NEW_BITSTREAM,
                });
            }
            ID_WV_BITSTREAM => {
                if data.is_empty() || (data.len() & 1) != 0 {
                    return Err("WavPack: некорректный wv bitstream".into());
                }
                state.bitstream = Some(data);
            }
            ID_WVC_BITSTREAM => {
                if data.is_empty() || (data.len() & 1) != 0 {
                    return Err("WavPack: некорректный wvc bitstream".into());
                }
                state.wvc_bitstream = Some(data);
            }
            ID_CHANNEL_INFO => {
                let (count, mask) = read_channel_info(data)?;
                state.channel_count = Some(count);
                if mask != 0 {
                    state.channel_mask = Some(mask);
                }
            }
            ID_DSD_BLOCK => return Err("WavPack: DSD пока не поддерживается".into()),
            _ => {}
        }
    }
    Ok(())
}

fn fixup_samples(
    samples: &mut [i32],
    header: &BlockHeader,
    int32_info: Option<[u8; 4]>,
    float_info: Option<[u8; 4]>,
    wvx: Option<WvxRaw<'_>>,
    has_correction: bool,
) -> Result<(), String> {
    let flags = header.flags;
    if (flags & FLOAT_DATA) != 0 {
        let fi = float_info.ok_or_else(|| "WavPack: нет float info".to_string())?;
        let float_flags = fi[0];
        let float_shift = fi[1];
        let float_max_exp = fi[2];
        let float_norm_exp = fi[3];
        let delta_exp = 127 - float_norm_exp as i32;
        if let Some(raw) = wvx {
            if raw.data.is_empty() {
                return Err("WavPack: пустой WVX bitstream".into());
            }
            let mut bits = BitReader::new(raw.data);
            let mut min_shifted_zeros = 0;
            let mut max_shifted_ones = 0;
            if raw.new_format {
                min_shifted_zeros = bits.get_bits(5) & 0x1f;
                max_shifted_ones = bits.get_bits(5) & 0x1f;
            }
            let mut crc_x = 0xffff_ffffu32;
            float_values_wvx(
                samples,
                &mut bits,
                float_flags,
                float_shift,
                float_max_exp,
                delta_exp,
                min_shifted_zeros,
                max_shifted_ones,
                &mut crc_x,
            );
            if crc_x != raw.crc {
                return Err("WavPack: ошибка CRC WVX (float)".into());
            }
        } else {
            float_values_nowvx(samples, float_flags, float_shift, float_max_exp, delta_exp);
        }
        return Ok(());
    }

    let lossy_flag = (flags & HYBRID_FLAG) != 0 && !has_correction;
    let mut shift = ((flags & SHIFT_MASK) >> SHIFT_LSB) as u32;
    if (flags & INT32_DATA) != 0 {
        let info = int32_info.ok_or_else(|| "WavPack: нет int32 info".to_string())?;
        let sent_bits = (info[0] & 0x1f) as u32;
        let zeros = (info[1] & 0x1f) as u32;
        let ones = (info[2] & 0x1f) as u32;
        let dups = (info[3] & 0x1f) as u32;

        if let Some(raw) = wvx {
            if raw.data.is_empty() {
                return Err("WavPack: пустой WVX bitstream".into());
            }
            let mut bits = BitReader::new(raw.data);
            let max_width = if raw.new_format { bits.get_bits(5) } else { 0 };
            let mut crc_x = 0xffff_ffffu32;
            let mask = if sent_bits > 0 {
                (1u64 << sent_bits) - 1
            } else {
                0
            };
            for value in samples.iter_mut() {
                let mut val = *value as u32;
                if sent_bits > 0 {
                    if max_width != 0 {
                        let pvalue = if *value < 0 {
                            !(*value as u32)
                        } else {
                            *value as u32
                        };
                        let width = count_bits(pvalue) + sent_bits;
                        let mut bits_to_read = sent_bits as i32;
                        let do_read = if width <= max_width {
                            true
                        } else {
                            bits_to_read -= (width - max_width) as i32;
                            bits_to_read > 0
                        };
                        if do_read {
                            let btr = bits_to_read as u32;
                            let data = bits.get_bits(btr as usize);
                            let data = (data as u64) & if btr > 0 { (1u64 << btr) - 1 } else { 0 };
                            val = ((val.wrapping_shl(btr)) | (data as u32))
                                .wrapping_shl(sent_bits - btr);
                        } else {
                            val = val.wrapping_shl(sent_bits);
                        }
                    } else {
                        let data = bits.get_bits(sent_bits as usize) as u64;
                        val = (val.wrapping_shl(sent_bits)) | ((data & mask) as u32);
                    }
                }
                let mut s = val;
                if zeros > 0 {
                    s = s.wrapping_shl(zeros);
                } else if ones > 0 {
                    s = (s.wrapping_add(1).wrapping_shl(ones)).wrapping_sub(1);
                } else if dups > 0 {
                    let odd = s & 1;
                    s = (s.wrapping_add(odd).wrapping_shl(dups)).wrapping_sub(odd);
                }
                *value = s as i32;
                let crc_term = (s & 0xffff)
                    .wrapping_mul(3)
                    .wrapping_add((s >> 16) & 0xffff);
                crc_x = crc_x.wrapping_mul(9).wrapping_add(crc_term);
            }
            if crc_x != raw.crc {
                return Err("WavPack: ошибка CRC WVX (int32)".into());
            }
        } else if sent_bits == 0 && (zeros + ones + dups) > 0 {
            for value in samples.iter_mut() {
                let mut s = *value as u32;
                if zeros > 0 {
                    s = s.wrapping_shl(zeros);
                } else if ones > 0 {
                    s = (s.wrapping_add(1).wrapping_shl(ones)).wrapping_sub(1);
                } else if dups > 0 {
                    let odd = s & 1;
                    s = (s.wrapping_add(odd).wrapping_shl(dups)).wrapping_sub(odd);
                }
                *value = s as i32;
            }
        } else {
            shift = shift.wrapping_add(zeros + sent_bits + ones + dups);
        }
    }
    shift &= 0x1f;
    if lossy_flag {
        let (min_value, max_value, min_shifted, max_shifted) = match flags & BYTES_STORED {
            0 => {
                let (minv, maxv) = (-128i32 >> shift, 127i32 >> shift);
                (
                    minv,
                    maxv,
                    (minv as u32).wrapping_shl(shift) as i32,
                    (maxv as u32).wrapping_shl(shift) as i32,
                )
            }
            1 => {
                let (minv, maxv) = (-32768i32 >> shift, 32767i32 >> shift);
                (
                    minv,
                    maxv,
                    (minv as u32).wrapping_shl(shift) as i32,
                    (maxv as u32).wrapping_shl(shift) as i32,
                )
            }
            2 => {
                let (minv, maxv) = (-8388608i32 >> shift, 8388607i32 >> shift);
                (
                    minv,
                    maxv,
                    (minv as u32).wrapping_shl(shift) as i32,
                    (maxv as u32).wrapping_shl(shift) as i32,
                )
            }
            _ => {
                let (minv, maxv) = (i32::MIN >> shift, i32::MAX >> shift);
                (
                    minv,
                    maxv,
                    (minv as u32).wrapping_shl(shift) as i32,
                    (maxv as u32).wrapping_shl(shift) as i32,
                )
            }
        };
        for value in samples.iter_mut() {
            if *value < min_value {
                *value = min_shifted;
            } else if *value > max_value {
                *value = max_shifted;
            } else {
                *value = (*value as u32).wrapping_shl(shift) as i32;
            }
        }
    } else if shift > 0 {
        for value in samples.iter_mut() {
            *value = (*value as u32).wrapping_shl(shift) as i32;
        }
    }
    Ok(())
}

pub(super) fn decode_pcm_block<'a>(
    block: &'a [u8],
    header: &'a BlockHeader,
    correction: Option<(&'a BlockHeader, &'a [u8])>,
) -> Result<PcmBlock, String> {
    if block.len() < 32 || &block[0..4] != b"wvpk" {
        return Err("WavPack: некорректный блок".into());
    }
    let flags = header.flags;
    if (flags & DSD_FLAG) != 0 {
        return Err("WavPack: DSD должен декодироваться DSD-путём".into());
    }
    if (flags & MONO_DATA) == MONO_DATA {
        return Err("WavPack: одновременно MONO_FLAG и FALSE_STEREO".into());
    }
    let mono_data = (flags & MONO_DATA) != 0;
    let false_stereo = (flags & FALSE_STEREO) != 0;
    let joint_stereo = (flags & JOINT_STEREO) != 0;
    let is_float = (flags & FLOAT_DATA) != 0;
    let is_hybrid = (flags & HYBRID_FLAG) != 0;
    let has_correction = correction.is_some();
    if let Some((wvc_header, _)) = correction {
        if !is_hybrid
            || wvc_header.flags != header.flags
            || wvc_header.block_samples != header.block_samples
            || wvc_header.block_index != header.block_index
        {
            return Err("WavPack: некорректный блок коррекции .wvc".into());
        }
    }
    let crc_header = correction.map(|(h, _)| h).unwrap_or(header);

    let mut state = DecodeState {
        passes: [DecorrPass::default(); MAX_NTERMS],
        num_terms: 0,
        words: WordsState::default(),
        int32_info: None,
        float_info: None,
        bitstream: None,
        wvc_bitstream: None,
        wvx_raw: None,
        shaping: ShapingState::default(),
        channel_count: None,
        channel_mask: None,
    };
    parse_metadata_into(block, header, mono_data, &mut state)?;
    if let Some((wvc_header, wvc_block)) = correction {
        parse_metadata_into(wvc_block, wvc_header, mono_data, &mut state)?;
    }

    let ns = header.block_samples as usize;
    if ns > (1 << 18) {
        return Err("WavPack: слишком большой блок".into());
    }
    if ns == 0 {
        return Ok(PcmBlock {
            channels: Vec::new(),
            raw_channels: Vec::new(),
            exact_channels: None,
            exact_bits: None,
            channel_count: state.channel_count,
            channel_mask: state.channel_mask,
        });
    }

    let DecodeState {
        mut passes,
        num_terms,
        mut words,
        int32_info,
        float_info,
        bitstream,
        wvc_bitstream,
        wvx_raw,
        shaping: mut dc,
        channel_count,
        channel_mask,
    } = state;

    let bs_data = bitstream.ok_or_else(|| "WavPack: нет wv bitstream".to_string())?;
    let mut bs = BitReader::new(bs_data);
    let expected_values = if mono_data { ns } else { ns * 2 };
    let mut samples: Vec<i32> = Vec::with_capacity(expected_values);
    let mag = (flags & MAG_MASK) >> MAG_LSB;
    let base_limit = (1i64 << mag.min(30)) + 2;

    if is_hybrid && has_correction {
        let wvc_data =
            wvc_bitstream.ok_or_else(|| "WavPack: нет WVC bitstream в .wvc".to_string())?;
        let mut wvc_bs = BitReader::new(wvc_data);
        let mut crc = 0xffff_ffffu32;
        let mut m = 0usize;

        if mono_data {
            for _ in 0..ns {
                let (mut read_word, correction) = words
                    .get_word(&mut bs, Some(&mut wvc_bs), 0, flags, mono_data)
                    .ok_or_else(|| "WavPack: обрыв hybrid lossless bitstream".to_string())?;
                for pass in passes.iter_mut().take(num_terms) {
                    let sam;
                    let k;
                    if pass.term > MAX_TERM as i32 {
                        sam = if pass.term & 1 != 0 {
                            pass.samples_a[0]
                                .wrapping_mul(2)
                                .wrapping_sub(pass.samples_a[1])
                        } else {
                            (pass.samples_a[0]
                                .wrapping_mul(3)
                                .wrapping_sub(pass.samples_a[1]))
                                >> 1
                        };
                        pass.samples_a[1] = pass.samples_a[0];
                        k = 0;
                    } else {
                        sam = pass.samples_a[m];
                        k = (m + pass.term as usize) & (MAX_TERM - 1);
                    }
                    let temp = apply_weight(pass.weight_a, sam).wrapping_add(read_word);
                    update_weight(&mut pass.weight_a, pass.delta, sam, read_word);
                    pass.samples_a[k] = temp;
                    read_word = temp;
                }
                m = (m + 1) & (MAX_TERM - 1);
                if flags & HYBRID_SHAPE != 0 {
                    dc.shaping_acc[0] = dc.shaping_acc[0].wrapping_add(dc.shaping_delta[0]);
                    let shaping_weight = dc.shaping_acc[0] >> 16;
                    let mut temp = apply_weight(shaping_weight, dc.error[0]).wrapping_neg();
                    if flags & NEW_SHAPING != 0 && shaping_weight < 0 && temp != 0 {
                        if temp == dc.error[0] {
                            temp = if temp < 0 {
                                temp.wrapping_add(1)
                            } else {
                                temp.wrapping_sub(1)
                            };
                        }
                        dc.error[0] = temp.wrapping_sub(correction);
                    } else {
                        dc.error[0] = correction.wrapping_neg();
                    }
                    read_word = read_word.wrapping_add(correction.wrapping_sub(temp));
                } else {
                    read_word = read_word.wrapping_add(correction);
                }
                crc = crc.wrapping_mul(3).wrapping_add(read_word as u32);
                if (read_word as i64).abs() > base_limit {
                    return Err("WavPack: некорректные lossless samples".into());
                }
                samples.push(read_word);
            }
        } else {
            for _ in 0..ns {
                let (left_word, corr_l) = words
                    .get_word(&mut bs, Some(&mut wvc_bs), 0, flags, mono_data)
                    .ok_or_else(|| "WavPack: обрыв hybrid lossless bitstream".to_string())?;
                let (right_word, corr_r) = words
                    .get_word(&mut bs, Some(&mut wvc_bs), 1, flags, mono_data)
                    .ok_or_else(|| "WavPack: обрыв hybrid lossless bitstream".to_string())?;
                let mut left = left_word;
                let mut right = right_word;
                let (left_c, right_c) = if flags & CROSS_DECORR != 0 {
                    let mut lc = left.wrapping_add(corr_l);
                    let mut rc = right.wrapping_add(corr_r);
                    for pass in passes.iter().take(num_terms) {
                        if pass.term > 0 {
                            let (sam_a, sam_b) = if pass.term > MAX_TERM as i32 {
                                if pass.term & 1 != 0 {
                                    (
                                        pass.samples_a[0]
                                            .wrapping_mul(2)
                                            .wrapping_sub(pass.samples_a[1]),
                                        pass.samples_b[0]
                                            .wrapping_mul(2)
                                            .wrapping_sub(pass.samples_b[1]),
                                    )
                                } else {
                                    (
                                        (pass.samples_a[0]
                                            .wrapping_mul(3)
                                            .wrapping_sub(pass.samples_a[1]))
                                            >> 1,
                                        (pass.samples_b[0]
                                            .wrapping_mul(3)
                                            .wrapping_sub(pass.samples_b[1]))
                                            >> 1,
                                    )
                                }
                            } else {
                                (pass.samples_a[m], pass.samples_b[m])
                            };
                            lc = lc.wrapping_add(apply_weight(pass.weight_a, sam_a));
                            rc = rc.wrapping_add(apply_weight(pass.weight_b, sam_b));
                        } else if pass.term == -1 {
                            lc = lc.wrapping_add(apply_weight(pass.weight_a, pass.samples_a[0]));
                            rc = rc.wrapping_add(apply_weight(pass.weight_b, lc));
                        } else {
                            rc = rc.wrapping_add(apply_weight(pass.weight_b, pass.samples_b[0]));
                            if pass.term == -3 {
                                lc =
                                    lc.wrapping_add(apply_weight(pass.weight_a, pass.samples_a[0]));
                            } else {
                                lc = lc.wrapping_add(apply_weight(pass.weight_a, rc));
                            }
                        }
                    }
                    if joint_stereo {
                        rc = rc.wrapping_sub(lc >> 1);
                        lc = lc.wrapping_add(rc);
                    }
                    (lc, rc)
                } else {
                    (0, 0)
                };

                for pass in passes.iter_mut().take(num_terms) {
                    if pass.term > 0 {
                        let (sam_a, sam_b, k) = if pass.term > MAX_TERM as i32 {
                            let (sa, sb) = if pass.term & 1 != 0 {
                                (
                                    pass.samples_a[0]
                                        .wrapping_mul(2)
                                        .wrapping_sub(pass.samples_a[1]),
                                    pass.samples_b[0]
                                        .wrapping_mul(2)
                                        .wrapping_sub(pass.samples_b[1]),
                                )
                            } else {
                                (
                                    (pass.samples_a[0]
                                        .wrapping_mul(3)
                                        .wrapping_sub(pass.samples_a[1]))
                                        >> 1,
                                    (pass.samples_b[0]
                                        .wrapping_mul(3)
                                        .wrapping_sub(pass.samples_b[1]))
                                        >> 1,
                                )
                            };
                            pass.samples_a[1] = pass.samples_a[0];
                            pass.samples_b[1] = pass.samples_b[0];
                            (sa, sb, 0)
                        } else {
                            (
                                pass.samples_a[m],
                                pass.samples_b[m],
                                (m + pass.term as usize) & (MAX_TERM - 1),
                            )
                        };
                        let left2 = apply_weight(pass.weight_a, sam_a).wrapping_add(left);
                        let right2 = apply_weight(pass.weight_b, sam_b).wrapping_add(right);
                        update_weight(&mut pass.weight_a, pass.delta, sam_a, left);
                        update_weight(&mut pass.weight_b, pass.delta, sam_b, right);
                        pass.samples_a[k] = left2;
                        pass.samples_b[k] = right2;
                        left = left2;
                        right = right2;
                    } else if pass.term == -1 {
                        let left2 =
                            left.wrapping_add(apply_weight(pass.weight_a, pass.samples_a[0]));
                        update_weight_clip(&mut pass.weight_a, pass.delta, pass.samples_a[0], left);
                        left = left2;
                        let right2 = right.wrapping_add(apply_weight(pass.weight_b, left2));
                        update_weight_clip(&mut pass.weight_b, pass.delta, left2, right);
                        pass.samples_a[0] = right2;
                        right = right2;
                    } else {
                        let right2 =
                            right.wrapping_add(apply_weight(pass.weight_b, pass.samples_b[0]));
                        update_weight_clip(
                            &mut pass.weight_b,
                            pass.delta,
                            pass.samples_b[0],
                            right,
                        );
                        right = right2;
                        let left_pred = if pass.term == -3 {
                            let old = pass.samples_a[0];
                            pass.samples_a[0] = right;
                            old
                        } else {
                            right
                        };
                        let left2 = left.wrapping_add(apply_weight(pass.weight_a, left_pred));
                        update_weight_clip(&mut pass.weight_a, pass.delta, left_pred, left);
                        pass.samples_b[0] = left2;
                        left = left2;
                    }
                }
                m = (m + 1) & (MAX_TERM - 1);

                let (left_c, right_c) = if flags & CROSS_DECORR != 0 {
                    (left_c, right_c)
                } else {
                    let mut lc = left.wrapping_add(corr_l);
                    let mut rc = right.wrapping_add(corr_r);
                    if joint_stereo {
                        rc = rc.wrapping_sub(lc >> 1);
                        lc = lc.wrapping_add(rc);
                    }
                    (lc, rc)
                };

                if joint_stereo {
                    right = right.wrapping_sub(left >> 1);
                    left = left.wrapping_add(right);
                }

                if flags & HYBRID_SHAPE != 0 {
                    let corr0 = left_c.wrapping_sub(left);
                    dc.shaping_acc[0] = dc.shaping_acc[0].wrapping_add(dc.shaping_delta[0]);
                    let sw0 = dc.shaping_acc[0] >> 16;
                    let mut temp0 = apply_weight(sw0, dc.error[0]).wrapping_neg();
                    if flags & NEW_SHAPING != 0 && sw0 < 0 && temp0 != 0 {
                        if temp0 == dc.error[0] {
                            temp0 = if temp0 < 0 {
                                temp0.wrapping_add(1)
                            } else {
                                temp0.wrapping_sub(1)
                            };
                        }
                        dc.error[0] = temp0.wrapping_sub(corr0);
                    } else {
                        dc.error[0] = corr0.wrapping_neg();
                    }
                    left = left_c.wrapping_sub(temp0);

                    let corr1 = right_c.wrapping_sub(right);
                    dc.shaping_acc[1] = dc.shaping_acc[1].wrapping_add(dc.shaping_delta[1]);
                    let sw1 = dc.shaping_acc[1] >> 16;
                    let mut temp1 = apply_weight(sw1, dc.error[1]).wrapping_neg();
                    if flags & NEW_SHAPING != 0 && sw1 < 0 && temp1 != 0 {
                        if temp1 == dc.error[1] {
                            temp1 = if temp1 < 0 {
                                temp1.wrapping_add(1)
                            } else {
                                temp1.wrapping_sub(1)
                            };
                        }
                        dc.error[1] = temp1.wrapping_sub(corr1);
                    } else {
                        dc.error[1] = corr1.wrapping_neg();
                    }
                    right = right_c.wrapping_sub(temp1);
                } else {
                    left = left_c;
                    right = right_c;
                }
                if (left as i64).abs() > base_limit || (right as i64).abs() > base_limit {
                    return Err("WavPack: некорректные lossless samples".into());
                }
                crc = crc
                    .wrapping_mul(9)
                    .wrapping_add((left as u32).wrapping_shl(1))
                    .wrapping_add(left as u32)
                    .wrapping_add(right as u32);
                samples.push(left);
                samples.push(right);
            }
        }
        if crc != crc_header.crc {
            return Err("WavPack: ошибка CRC блока".into());
        }
    } else {
        if is_hybrid {
            if mono_data {
                for _ in 0..ns {
                    let (word, _) = words
                        .get_word(&mut bs, None, 0, flags, mono_data)
                        .ok_or_else(|| "WavPack: обрыв hybrid bitstream".to_string())?;
                    samples.push(word);
                }
            } else {
                for _ in 0..ns {
                    let (l, _) = words
                        .get_word(&mut bs, None, 0, flags, mono_data)
                        .ok_or_else(|| "WavPack: обрыв hybrid bitstream".to_string())?;
                    let (r, _) = words
                        .get_word(&mut bs, None, 1, flags, mono_data)
                        .ok_or_else(|| "WavPack: обрыв hybrid bitstream".to_string())?;
                    samples.push(l);
                    samples.push(r);
                }
            }
        } else {
            let got = words.get_words_lossless(&mut bs, mono_data, ns, &mut samples);
            if got != ns || samples.len() != expected_values {
                return Err("WavPack: обрыв entropy bitstream".into());
            }
        }

        if mono_data {
            for pass in passes.iter_mut().take(num_terms) {
                decorr_mono_pass(pass, &mut samples[..expected_values]);
            }
        } else {
            for pass in passes.iter_mut().take(num_terms) {
                decorr_stereo_pass(pass, &mut samples[..expected_values]);
            }
        }

        if !mono_data && joint_stereo {
            for frame in samples[..expected_values].chunks_exact_mut(2) {
                let l = frame[0];
                let r = frame[1].wrapping_sub(l >> 1);
                frame[0] = l.wrapping_add(r);
                frame[1] = r;
            }
        }

        let is_lossy_hybrid = is_hybrid && !has_correction;
        let mute_limit = if is_lossy_hybrid {
            base_limit.wrapping_mul(3).wrapping_add(128)
        } else {
            base_limit
        };
        let mut crc = 0xffff_ffffu32;
        if mono_data {
            for &s in &samples[..expected_values] {
                if !is_lossy_hybrid && (s as i64).abs() > mute_limit {
                    return Err("WavPack: некорректные lossless samples".into());
                }
                crc = crc.wrapping_mul(3).wrapping_add(s as u32);
            }
        } else {
            for frame in samples[..expected_values].chunks_exact(2) {
                let l = frame[0];
                let r = frame[1];
                if !is_lossy_hybrid
                    && ((l as i64).abs() > mute_limit || (r as i64).abs() > mute_limit)
                {
                    return Err("WavPack: некорректные lossless samples".into());
                }
                crc = crc
                    .wrapping_mul(9)
                    .wrapping_add((l as u32).wrapping_shl(1))
                    .wrapping_add(l as u32)
                    .wrapping_add(r as u32);
            }
        }
        if crc != header.crc {
            return Err("WavPack: ошибка CRC блока".into());
        }
    }

    fixup_samples(
        &mut samples[..expected_values],
        header,
        int32_info,
        float_info,
        wvx_raw,
        has_correction,
    )?;

    let bytes_stored = (flags & BYTES_STORED) + 1;
    let container_bits = (bytes_stored * 8) as u32;
    let shift_flag = ((flags & SHIFT_MASK) >> SHIFT_LSB) as u32;
    let lossy_hybrid = is_hybrid && !has_correction;
    let exact_bits = if is_float || lossy_hybrid {
        None
    } else {
        Some(container_bits.saturating_sub(shift_flag).clamp(1, 32) as u8)
    };
    let left_shift = 32 - container_bits;
    let exact_value = |v: i32| -> i32 {
        if is_float {
            v
        } else {
            (v as u32).wrapping_shl(left_shift) as i32
        }
    };
    let convert = |v: i32| -> f64 {
        if is_float {
            f32::from_bits(v as u32) as f64
        } else {
            exact_value(v) as f64 / 2_147_483_648.0
        }
    };

    let (channels, exact_channels, raw_channels) = if mono_data {
        let mono: Vec<f64> = samples[..ns].iter().map(|&v| convert(v)).collect();
        let mono_raw: Vec<i32> = samples[..ns].to_vec();
        let exact_mono: Option<Vec<i32>> = if is_float || lossy_hybrid {
            None
        } else {
            Some(samples[..ns].iter().map(|&v| exact_value(v)).collect())
        };
        if false_stereo {
            let exact = exact_mono.map(|m| vec![m.clone(), m]);
            (
                vec![mono.clone(), mono],
                exact,
                vec![mono_raw.clone(), mono_raw],
            )
        } else {
            (vec![mono], exact_mono.map(|m| vec![m]), vec![mono_raw])
        }
    } else {
        let mut left = Vec::with_capacity(ns);
        let mut right = Vec::with_capacity(ns);
        let mut raw_left = Vec::with_capacity(ns);
        let mut raw_right = Vec::with_capacity(ns);
        let mut exact_left = if is_float || lossy_hybrid {
            None
        } else {
            Some(Vec::with_capacity(ns))
        };
        let mut exact_right = if is_float || lossy_hybrid {
            None
        } else {
            Some(Vec::with_capacity(ns))
        };
        for frame in samples[..ns * 2].chunks_exact(2) {
            left.push(convert(frame[0]));
            right.push(convert(frame[1]));
            raw_left.push(frame[0]);
            raw_right.push(frame[1]);
            if let (Some(el), Some(er)) = (&mut exact_left, &mut exact_right) {
                el.push(exact_value(frame[0]));
                er.push(exact_value(frame[1]));
            }
        }
        let exact = match (exact_left, exact_right) {
            (Some(l), Some(r)) => Some(vec![l, r]),
            _ => None,
        };
        (vec![left, right], exact, vec![raw_left, raw_right])
    };

    Ok(PcmBlock {
        channels,
        raw_channels,
        exact_channels,
        exact_bits,
        channel_count,
        channel_mask,
    })
}

// Keep the metadata flags referenced here so future hybrid extension can use
// them without dead-code churn in this port.
const _: () = {
    let _ = FLOAT_EXCEPTIONS;
};
