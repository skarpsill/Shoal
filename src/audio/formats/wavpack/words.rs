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

//! Modified-Rice entropy decoding and common WavPack tables (port of
//! `read_words.c` / `entropy_utils.c` helpers).

pub(super) const LIMIT_ONES: u32 = 16;
const DIV0: u32 = 128;
const DIV1: u32 = 64;
const DIV2: u32 = 32;

const EXP2_TABLE: [u8; 256] = [
    0x00, 0x01, 0x01, 0x02, 0x03, 0x03, 0x04, 0x05, 0x06, 0x06, 0x07, 0x08, 0x08, 0x09, 0x0a, 0x0b,
    0x0b, 0x0c, 0x0d, 0x0e, 0x0e, 0x0f, 0x10, 0x10, 0x11, 0x12, 0x13, 0x13, 0x14, 0x15, 0x16, 0x16,
    0x17, 0x18, 0x19, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1d, 0x1e, 0x1f, 0x20, 0x20, 0x21, 0x22, 0x23,
    0x24, 0x24, 0x25, 0x26, 0x27, 0x28, 0x28, 0x29, 0x2a, 0x2b, 0x2c, 0x2c, 0x2d, 0x2e, 0x2f, 0x30,
    0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x3a, 0x3b, 0x3c, 0x3d,
    0x3e, 0x3f, 0x40, 0x41, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x48, 0x49, 0x4a, 0x4b,
    0x4c, 0x4d, 0x4e, 0x4f, 0x50, 0x51, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a,
    0x5b, 0x5c, 0x5d, 0x5e, 0x5e, 0x5f, 0x60, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x6b, 0x6c, 0x6d, 0x6e, 0x6f, 0x70, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79,
    0x7a, 0x7b, 0x7c, 0x7d, 0x7e, 0x7f, 0x80, 0x81, 0x82, 0x83, 0x84, 0x85, 0x87, 0x88, 0x89, 0x8a,
    0x8b, 0x8c, 0x8d, 0x8e, 0x8f, 0x90, 0x91, 0x92, 0x93, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0x9b,
    0x9c, 0x9d, 0x9f, 0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa8, 0xa9, 0xaa, 0xab, 0xac, 0xad,
    0xaf, 0xb0, 0xb1, 0xb2, 0xb3, 0xb4, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xbc, 0xbd, 0xbe, 0xbf, 0xc0,
    0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc8, 0xc9, 0xca, 0xcb, 0xcd, 0xce, 0xcf, 0xd0, 0xd2, 0xd3, 0xd4,
    0xd6, 0xd7, 0xd8, 0xd9, 0xdb, 0xdc, 0xdd, 0xde, 0xe0, 0xe1, 0xe2, 0xe4, 0xe5, 0xe6, 0xe8, 0xe9,
    0xea, 0xec, 0xed, 0xee, 0xf0, 0xf1, 0xf2, 0xf4, 0xf5, 0xf6, 0xf8, 0xf9, 0xfa, 0xfc, 0xfd, 0xff,
];

const LOG2_TABLE: [u8; 256] = [
    0x00, 0x01, 0x03, 0x04, 0x06, 0x07, 0x09, 0x0a, 0x0b, 0x0d, 0x0e, 0x10, 0x11, 0x12, 0x14, 0x15,
    0x16, 0x18, 0x19, 0x1a, 0x1c, 0x1d, 0x1e, 0x20, 0x21, 0x22, 0x24, 0x25, 0x26, 0x28, 0x29, 0x2a,
    0x2c, 0x2d, 0x2e, 0x2f, 0x31, 0x32, 0x33, 0x34, 0x36, 0x37, 0x38, 0x39, 0x3b, 0x3c, 0x3d, 0x3e,
    0x3f, 0x41, 0x42, 0x43, 0x44, 0x45, 0x47, 0x48, 0x49, 0x4a, 0x4b, 0x4d, 0x4e, 0x4f, 0x50, 0x51,
    0x52, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x5c, 0x5d, 0x5e, 0x5f, 0x60, 0x61, 0x62, 0x63,
    0x64, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x6b, 0x6c, 0x6d, 0x6e, 0x6f, 0x70, 0x71, 0x72, 0x74, 0x75,
    0x76, 0x77, 0x78, 0x79, 0x7a, 0x7b, 0x7c, 0x7d, 0x7e, 0x7f, 0x80, 0x81, 0x82, 0x83, 0x84, 0x85,
    0x86, 0x87, 0x88, 0x89, 0x8a, 0x8b, 0x8c, 0x8d, 0x8e, 0x8f, 0x90, 0x91, 0x92, 0x93, 0x94, 0x95,
    0x96, 0x97, 0x98, 0x99, 0x9a, 0x9b, 0x9b, 0x9c, 0x9d, 0x9e, 0x9f, 0xa0, 0xa1, 0xa2, 0xa3, 0xa4,
    0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xa9, 0xaa, 0xab, 0xac, 0xad, 0xae, 0xaf, 0xb0, 0xb1, 0xb2, 0xb2,
    0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xb9, 0xba, 0xbb, 0xbc, 0xbd, 0xbe, 0xbf, 0xc0, 0xc0,
    0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xcb, 0xcb, 0xcc, 0xcd, 0xce,
    0xcf, 0xd0, 0xd0, 0xd1, 0xd2, 0xd3, 0xd4, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd8, 0xd9, 0xda, 0xdb,
    0xdc, 0xdc, 0xdd, 0xde, 0xdf, 0xe0, 0xe0, 0xe1, 0xe2, 0xe3, 0xe4, 0xe4, 0xe5, 0xe6, 0xe7, 0xe7,
    0xe8, 0xe9, 0xea, 0xea, 0xeb, 0xec, 0xed, 0xee, 0xee, 0xef, 0xf0, 0xf1, 0xf1, 0xf2, 0xf3, 0xf4,
    0xf4, 0xf5, 0xf6, 0xf7, 0xf7, 0xf8, 0xf9, 0xf9, 0xfa, 0xfb, 0xfc, 0xfc, 0xfd, 0xfe, 0xff, 0xff,
];

const SLS: u32 = 8;
const SLO: u32 = 128;

fn count_bits(v: u32) -> i32 {
    if v == 0 {
        0
    } else {
        (32 - v.leading_zeros()) as i32
    }
}

pub(super) fn wp_log2(mut avalue: u32) -> i32 {
    avalue = avalue.wrapping_add(avalue >> 9);
    if avalue < (1 << 8) {
        let dbits = count_bits(avalue);
        (dbits << 8) + LOG2_TABLE[((avalue << (9 - dbits)) & 0xff) as usize] as i32
    } else {
        let dbits = if avalue < (1 << 16) {
            count_bits(avalue >> 8) + 8
        } else if avalue < (1 << 24) {
            count_bits(avalue >> 16) + 16
        } else {
            count_bits(avalue >> 24) + 24
        };
        (dbits << 8) + LOG2_TABLE[((avalue >> (dbits - 9)) & 0xff) as usize] as i32
    }
}

pub(super) fn wp_exp2s(log: i32) -> i32 {
    if log < 0 {
        let v = wp_exp2s(-log) as u32;
        return (!(v.wrapping_sub(1))) as i32;
    }
    let value = (EXP2_TABLE[(log & 0xff) as usize] as u32) | 0x100;
    let exp = log >> 8;
    if exp <= 9 {
        (value >> (9 - exp)) as i32
    } else {
        (value << ((exp - 9) & 0x1f)) as i32
    }
}

pub(super) fn restore_weight(weight: i8) -> i32 {
    let mut result = weight as i32 * 8;
    if result > 0 {
        result += (result + 64) >> 7;
    }
    result
}

pub(super) struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    #[inline]
    pub(super) fn get_bit(&mut self) -> u32 {
        let byte_idx = self.bit_pos >> 3;
        let bit_idx = self.bit_pos & 7;
        self.bit_pos += 1;
        if byte_idx >= self.data.len() {
            // Missing tail bits in corrupt/truncated streams terminate
            // decoding as all-ones EOF in the entropy reader.
            1
        } else {
            ((self.data[byte_idx] >> bit_idx) & 1) as u32
        }
    }

    #[inline]
    pub(super) fn get_bits(&mut self, n: usize) -> u32 {
        let mut value = 0u32;
        for i in 0..n.min(32) {
            value |= self.get_bit() << i;
        }
        value
    }

    pub(super) fn read_code(&mut self, maxcode: u32) -> u32 {
        if maxcode < 2 {
            return if maxcode == 0 { 0 } else { self.get_bit() };
        }
        let bitcount = 32 - maxcode.leading_zeros();
        let extras = (1u64 << bitcount) - maxcode as u64 - 1;
        let mut code = self.get_bits((bitcount - 1) as usize);
        if code as u64 >= extras {
            let extra_bit = self.get_bit();
            code = (((code as u64) << 1) - extras + extra_bit as u64) as u32;
        }
        code
    }
}

#[derive(Clone, Copy, Default)]
struct EntropyData {
    median: [u32; 3],
}

impl EntropyData {
    #[inline]
    fn get_med(&self, i: usize) -> u32 {
        (self.median[i] >> 4) + 1
    }

    #[inline]
    fn inc(&mut self, i: usize) {
        let div = match i {
            0 => DIV0,
            1 => DIV1,
            _ => DIV2,
        };
        self.median[i] =
            self.median[i].wrapping_add(((self.median[i].wrapping_add(div)) / div).wrapping_mul(5));
    }

    #[inline]
    fn dec(&mut self, i: usize) {
        let div = match i {
            0 => DIV0,
            1 => DIV1,
            _ => DIV2,
        };
        self.median[i] = self.median[i]
            .wrapping_sub(((self.median[i].wrapping_add(div - 2)) / div).wrapping_mul(2));
    }

    #[inline]
    fn clear(&mut self) {
        self.median = [0; 3];
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct WordsState {
    c: [EntropyData; 2],
    holding_zero: bool,
    holding_one: u32,
    zeros_acc: u32,
    slow_level: [u32; 2],
    error_limit: [u32; 2],
    bitrate_acc: [u32; 2],
    bitrate_delta: [u32; 2],
}

impl WordsState {
    pub(super) fn set_medians(&mut self, ch: usize, values: [i32; 3]) {
        for i in 0..3 {
            self.c[ch].median[i] = wp_exp2s(values[i]) as u32;
        }
    }

    pub(super) fn read_hybrid_profile(
        &mut self,
        data: &[u8],
        mono_data: bool,
        flags: u32,
    ) -> Result<(), String> {
        let mut bp = 0usize;
        let channels = if mono_data { 1 } else { 2 };
        if (flags & super::HYBRID_BITRATE) != 0 {
            if bp + channels * 2 > data.len() {
                return Err("WavPack: обрезан hybrid profile (slow_level)".into());
            }
            for ch in 0..channels {
                let v = u16::from_le_bytes([data[bp], data[bp + 1]]) as i32;
                bp += 2;
                self.slow_level[ch] = wp_exp2s(v) as u32;
            }
        }
        if bp + channels * 2 > data.len() {
            return Err("WavPack: обрезан hybrid profile (bitrate_acc)".into());
        }
        for ch in 0..channels {
            let v = u16::from_le_bytes([data[bp], data[bp + 1]]) as u32;
            bp += 2;
            self.bitrate_acc[ch] = v << 16;
        }
        if bp < data.len() {
            if bp + channels * 2 > data.len() {
                return Err("WavPack: обрезан hybrid profile (bitrate_delta)".into());
            }
            for ch in 0..channels {
                let v = i16::from_le_bytes([data[bp], data[bp + 1]]) as i32;
                bp += 2;
                self.bitrate_delta[ch] = wp_exp2s(v) as u32;
            }
            if bp < data.len() {
                return Err("WavPack: лишние данные в hybrid profile".into());
            }
        } else {
            self.bitrate_delta = [0; 2];
        }
        Ok(())
    }

    fn get_med(&self, ch: usize, med: usize) -> u32 {
        (self.c[ch].median[med] >> 4) + 1
    }

    fn inc_med(&mut self, ch: usize, med: usize) {
        let div = match med {
            0 => DIV0,
            1 => DIV1,
            _ => DIV2,
        };
        let v = &mut self.c[ch].median[med];
        *v = v.wrapping_add((v.wrapping_add(div) / div).wrapping_mul(5));
    }

    fn dec_med(&mut self, ch: usize, med: usize) {
        let div = match med {
            0 => DIV0,
            1 => DIV1,
            _ => DIV2,
        };
        let v = &mut self.c[ch].median[med];
        *v = v.wrapping_sub((v.wrapping_add(div - 2) / div).wrapping_mul(2));
    }

    fn update_error_limit(&mut self, flags: u32, mono_data: bool) {
        let bitrate_0 = (self.bitrate_acc[0].wrapping_add(self.bitrate_delta[0]) >> 16) as i32;
        self.bitrate_acc[0] = self.bitrate_acc[0].wrapping_add(self.bitrate_delta[0]);
        if mono_data {
            if (flags & super::HYBRID_BITRATE) != 0 {
                let slow_log_0 = ((self.slow_level[0].wrapping_add(SLO)) >> SLS) as i32;
                self.error_limit[0] = if slow_log_0 - bitrate_0 > -0x100 {
                    wp_exp2s(slow_log_0 - bitrate_0 + 0x100) as u32
                } else {
                    0
                };
            } else {
                self.error_limit[0] = wp_exp2s(bitrate_0) as u32;
            }
        } else {
            let bitrate_1 = (self.bitrate_acc[1].wrapping_add(self.bitrate_delta[1]) >> 16) as i32;
            self.bitrate_acc[1] = self.bitrate_acc[1].wrapping_add(self.bitrate_delta[1]);
            let mut bitrate_0 = bitrate_0;
            let mut bitrate_1 = bitrate_1;
            if (flags & super::HYBRID_BITRATE) != 0 {
                let slow_log_0 = ((self.slow_level[0].wrapping_add(SLO)) >> SLS) as i32;
                let slow_log_1 = ((self.slow_level[1].wrapping_add(SLO)) >> SLS) as i32;
                if (flags & super::HYBRID_BALANCE) != 0 {
                    let balance = (slow_log_1 - slow_log_0 + bitrate_1 + 1) >> 1;
                    if balance > bitrate_0 {
                        bitrate_1 = bitrate_0 * 2;
                        bitrate_0 = 0;
                    } else if -balance > bitrate_0 {
                        bitrate_0 *= 2;
                        bitrate_1 = 0;
                    } else {
                        bitrate_1 = bitrate_0 + balance;
                        bitrate_0 -= balance;
                    }
                }
                self.error_limit[0] = if slow_log_0 - bitrate_0 > -0x100 {
                    wp_exp2s(slow_log_0 - bitrate_0 + 0x100) as u32
                } else {
                    0
                };
                self.error_limit[1] = if slow_log_1 - bitrate_1 > -0x100 {
                    wp_exp2s(slow_log_1 - bitrate_1 + 0x100) as u32
                } else {
                    0
                };
            } else {
                self.error_limit[0] = wp_exp2s(bitrate_0) as u32;
                self.error_limit[1] = wp_exp2s(bitrate_1) as u32;
            }
        }
    }

    /// Hybrid `get_word()` entropy decode for one sample of `chan`.
    pub(super) fn get_word(
        &mut self,
        bs: &mut BitReader<'_>,
        mut wvc_bs: Option<&mut BitReader<'_>>,
        chan: usize,
        flags: u32,
        mono_data: bool,
    ) -> Option<(i32, i32)> {
        if (self.c[0].median[0] & !1) == 0
            && !self.holding_zero
            && self.holding_one == 0
            && (self.c[1].median[0] & !1) == 0
        {
            if self.zeros_acc != 0 {
                self.zeros_acc -= 1;
                if self.zeros_acc != 0 {
                    let sl = &mut self.slow_level[chan];
                    *sl = sl.wrapping_sub(sl.wrapping_add(SLO) >> SLS);
                    return Some((0, 0));
                }
            } else {
                let mut cbits = 0u32;
                while cbits < 33 && bs.get_bit() != 0 {
                    cbits += 1;
                }
                if cbits == 33 {
                    return None;
                }
                if cbits < 2 {
                    self.zeros_acc = cbits;
                } else {
                    let mut mask = 1u32;
                    self.zeros_acc = 0;
                    for _ in 0..(cbits - 1) {
                        if bs.get_bit() != 0 {
                            self.zeros_acc |= mask;
                        }
                        mask <<= 1;
                    }
                    self.zeros_acc |= mask;
                }
                if self.zeros_acc != 0 {
                    let sl = &mut self.slow_level[chan];
                    *sl = sl.wrapping_sub(sl.wrapping_add(SLO) >> SLS);
                    for c in &mut self.c {
                        c.clear();
                    }
                    return Some((0, 0));
                }
            }
        }

        let mut ones_count: u32;
        if self.holding_zero {
            self.holding_zero = false;
            ones_count = 0;
        } else {
            ones_count = 0;
            while ones_count < (LIMIT_ONES + 1) && bs.get_bit() != 0 {
                ones_count += 1;
            }
            if ones_count >= LIMIT_ONES {
                if ones_count == LIMIT_ONES + 1 {
                    return None;
                }
                let mut cbits = 0u32;
                while cbits < 33 && bs.get_bit() != 0 {
                    cbits += 1;
                }
                if cbits == 33 {
                    return None;
                }
                if cbits < 2 {
                    ones_count = cbits;
                } else {
                    let mut mask = 1u32;
                    ones_count = 0;
                    for _ in 0..(cbits - 1) {
                        if bs.get_bit() != 0 {
                            ones_count |= mask;
                        }
                        mask <<= 1;
                    }
                    ones_count |= mask;
                }
                ones_count += LIMIT_ONES;
            }
            let old = self.holding_one;
            self.holding_one = ones_count & 1;
            if old != 0 {
                ones_count = (ones_count >> 1) + 1;
            } else {
                ones_count >>= 1;
            }
            self.holding_zero = self.holding_one == 0;
        }

        if (flags & super::HYBRID_FLAG) != 0 && chan == 0 {
            self.update_error_limit(flags, mono_data);
        }

        let mut low: u32;
        let high: u32;
        if ones_count == 0 {
            low = 0;
            high = self.get_med(chan, 0) - 1;
            self.dec_med(chan, 0);
        } else {
            low = self.get_med(chan, 0);
            self.inc_med(chan, 0);
            if ones_count == 1 {
                high = low.wrapping_add(self.get_med(chan, 1)).wrapping_sub(1);
                self.dec_med(chan, 1);
            } else {
                low = low.wrapping_add(self.get_med(chan, 1));
                self.inc_med(chan, 1);
                if ones_count == 2 {
                    high = low.wrapping_add(self.get_med(chan, 2)).wrapping_sub(1);
                    self.dec_med(chan, 2);
                } else {
                    low = low.wrapping_add((ones_count - 2).wrapping_mul(self.get_med(chan, 2)));
                    high = low.wrapping_add(self.get_med(chan, 2)).wrapping_sub(1);
                    self.inc_med(chan, 2);
                }
            }
        }
        low &= 0x7fff_ffff;
        let mut high = high & 0x7fff_ffff;
        if low > high {
            high = low;
        }
        let mut mid = ((high as u64 + low as u64 + 1) >> 1) as u32;
        let err = self.error_limit[chan];
        if err == 0 {
            mid = low.wrapping_add(bs.read_code(high - low));
        } else {
            while high - low > err {
                if bs.get_bit() != 0 {
                    low = mid;
                } else {
                    high = mid.wrapping_sub(1);
                }
                mid = ((high as u64 + low as u64 + 1) >> 1) as u32;
            }
        }
        let sign = bs.get_bit();
        let mut correction = 0i32;
        if let Some(wbs) = wvc_bs.as_deref_mut() {
            if err != 0 {
                let value = wbs.read_code(high - low).wrapping_add(low);
                correction = if sign != 0 {
                    (mid as i32).wrapping_sub(value as i32)
                } else {
                    (value as i32).wrapping_sub(mid as i32)
                };
            }
        }
        if (flags & super::HYBRID_BITRATE) != 0 {
            let sl = &mut self.slow_level[chan];
            *sl = sl.wrapping_sub(sl.wrapping_add(SLO) >> SLS);
            *sl = sl.wrapping_add(wp_log2(mid) as u32);
        }
        let value = if sign != 0 { !(mid as i32) } else { mid as i32 };
        Some((value, correction))
    }

    /// Lossless entropy decode (`get_words_lossless`). Returns the number of
    /// sample frames decoded (not scalar values) and appends scalar values to
    /// `out` (one per frame for mono data, two for stereo data).
    pub(super) fn get_words_lossless(
        &mut self,
        bs: &mut BitReader<'_>,
        mono_data: bool,
        nsamples: usize,
        out: &mut Vec<i32>,
    ) -> usize {
        let total = if mono_data { nsamples } else { nsamples * 2 };
        let mut csamples = 0usize;
        while csamples < total {
            let mut chan = if mono_data { 0 } else { csamples & 1 };

            if self.holding_zero {
                self.holding_zero = false;
                let c = &mut self.c[chan];
                let low = bs.read_code(c.get_med(0).wrapping_sub(1));
                c.dec(0);
                out.push(if bs.get_bit() != 0 {
                    !(low as i32)
                } else {
                    low as i32
                });
                csamples += 1;
                if csamples == total {
                    break;
                }
                chan = if mono_data { 0 } else { csamples & 1 };
            }

            if self.c[0].median[0] < 2 && self.holding_one == 0 && self.c[1].median[0] < 2 {
                if self.zeros_acc != 0 {
                    self.zeros_acc -= 1;
                    if self.zeros_acc != 0 {
                        out.push(0);
                        csamples += 1;
                        continue;
                    }
                } else {
                    let mut cbits = 0u32;
                    while cbits < 33 && bs.get_bit() != 0 {
                        cbits += 1;
                    }
                    if cbits == 33 {
                        break;
                    }
                    if cbits < 2 {
                        self.zeros_acc = cbits;
                    } else {
                        let mut mask = 1u32;
                        self.zeros_acc = 0;
                        for _ in 0..(cbits - 1) {
                            if bs.get_bit() != 0 {
                                self.zeros_acc |= mask;
                            }
                            mask <<= 1;
                        }
                        self.zeros_acc |= mask;
                    }
                    if self.zeros_acc != 0 {
                        self.c[0].clear();
                        self.c[1].clear();
                        out.push(0);
                        csamples += 1;
                        continue;
                    }
                }
            }

            let mut ones_count = 0u32;
            while ones_count < (LIMIT_ONES + 1) && bs.get_bit() != 0 {
                ones_count += 1;
            }
            if ones_count >= LIMIT_ONES {
                if ones_count == LIMIT_ONES + 1 {
                    break;
                }
                let mut cbits = 0u32;
                while cbits < 33 && bs.get_bit() != 0 {
                    cbits += 1;
                }
                if cbits == 33 {
                    break;
                }
                if cbits < 2 {
                    ones_count = cbits;
                } else {
                    let mut mask = 1u32;
                    ones_count = 0;
                    for _ in 0..(cbits - 1) {
                        if bs.get_bit() != 0 {
                            ones_count |= mask;
                        }
                        mask <<= 1;
                    }
                    ones_count |= mask;
                }
                ones_count += LIMIT_ONES;
            }

            let old_holding_one = self.holding_one;
            self.holding_one = ones_count & 1;
            self.holding_zero = (ones_count & 1) == 0;
            let ones = (ones_count >> 1) + old_holding_one;

            let c = &mut self.c[chan];
            let (mut low, high);
            if ones == 0 {
                low = 0;
                high = c.get_med(0) - 1;
                c.dec(0);
            } else {
                low = c.get_med(0);
                c.inc(0);
                if ones == 1 {
                    high = low.wrapping_add(c.get_med(1)).wrapping_sub(1);
                    c.dec(1);
                } else {
                    low = low.wrapping_add(c.get_med(1));
                    c.inc(1);
                    if ones == 2 {
                        high = low.wrapping_add(c.get_med(2)).wrapping_sub(1);
                        c.dec(2);
                    } else {
                        low = low.wrapping_add((ones - 2).wrapping_mul(c.get_med(2)));
                        high = low.wrapping_add(c.get_med(2)).wrapping_sub(1);
                        c.inc(2);
                    }
                }
            }
            low = low.wrapping_add(bs.read_code(high.wrapping_sub(low)));
            out.push(if bs.get_bit() != 0 {
                !(low as i32)
            } else {
                low as i32
            });
            csamples += 1;
        }
        if mono_data {
            csamples
        } else {
            csamples / 2
        }
    }
}
