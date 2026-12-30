//! Lightweight DSD→PCM decimation via a lookup-table FIR.
//!
//! A 128-tap linear-phase windowed-sinc low-pass filter (Blackman-Harris)
//! is applied with a decimation factor of 16 (DSD/16, e.g. DSD64 → 176.4 kHz)
//! or 8 (DSD/8, e.g. DSD64 → 352.8 kHz). Instead of 128 multiply-accumulates
//! per output sample, the history is grouped into 16 bytes and each byte is
//! mapped through a precomputed 256-entry partial-sum table: 16 additions per
//! output sample, no multiplications.

use std::f32::consts::{PI, TAU};
use std::sync::OnceLock;

use crate::audio::types::DsdPcmRatio;

pub(crate) const DSD_TAPS: usize = 128;
const HISTORY_BYTES: usize = DSD_TAPS / 8;

/// Per-channel sliding window of the last 16 DSD bytes.
pub(crate) struct DsdChannelState {
    history: [u8; HISTORY_BYTES],
}

/// Shared lookup tables for one decimation ratio.
pub(crate) struct DsdDecimator {
    tables: [[f32; 256]; HISTORY_BYTES],
}

impl DsdDecimator {
    /// Shared tables for `ratio` (built once per process).
    pub(crate) fn for_ratio(ratio: DsdPcmRatio) -> &'static Self {
        static X16: OnceLock<DsdDecimator> = OnceLock::new();
        static X8: OnceLock<DsdDecimator> = OnceLock::new();
        match ratio {
            DsdPcmRatio::X16 => X16.get_or_init(|| Self::build(0.018)),
            DsdPcmRatio::X8 => X8.get_or_init(|| Self::build(0.028)),
        }
    }

    fn build(cutoff: f32) -> Self {
        let coeffs = design_lowpass(DSD_TAPS, cutoff);
        let mut tables = [[0.0f32; 256]; HISTORY_BYTES];
        for (group, table) in tables.iter_mut().enumerate() {
            for (byte, slot) in table.iter_mut().enumerate() {
                let mut sum = 0.0f32;
                for bit in 0..8 {
                    let c = coeffs[group * 8 + bit];
                    // DSD bytes are temporal MSB-first: bit 7 is the oldest sample.
                    if byte & (0x80 >> bit) != 0 {
                        sum += c;
                    } else {
                        sum -= c;
                    }
                }
                *slot = sum;
            }
        }
        Self { tables }
    }

    pub(crate) fn new_state(&self) -> DsdChannelState {
        DsdChannelState {
            // 0x55 is the neutral DSD idle pattern (alternating bits, zero DC);
            // a zeroed byte buffer would look like a full-scale negative DC level.
            history: [0x55; HISTORY_BYTES],
        }
    }

    /// Push one DSD byte through the history without computing an output
    /// sample (used for the leading bytes of a multi-byte group).
    #[inline]
    pub(crate) fn push_byte_only(&self, state: &mut DsdChannelState, byte: u8) {
        state.history.rotate_left(1);
        state.history[HISTORY_BYTES - 1] = byte;
    }

    /// Push the final byte of a group and return one decimated PCM sample.
    #[inline]
    pub(crate) fn push_byte(&self, state: &mut DsdChannelState, byte: u8) -> f32 {
        state.history.rotate_left(1);
        state.history[HISTORY_BYTES - 1] = byte;
        let mut sum = 0.0f32;
        for (group, table) in self.tables.iter().enumerate() {
            sum += table[state.history[group] as usize];
        }
        sum
    }
}

fn design_lowpass(taps: usize, cutoff: f32) -> Vec<f32> {
    let m = (taps - 1) as f32;
    let mut coeffs = Vec::with_capacity(taps);
    for n in 0..taps {
        let x = n as f32 - m * 0.5;
        let sinc = if x.abs() < 1e-6 {
            2.0 * cutoff
        } else {
            (2.0 * PI * cutoff * x).sin() / (PI * x)
        };
        // Blackman-Harris window (4-term), ~92 dB side lobes.
        let phase = TAU * n as f32 / m;
        let window = 0.35875 - 0.48829 * phase.cos() + 0.14128 * (2.0 * phase).cos()
            - 0.01168 * (3.0 * phase).cos();
        coeffs.push(sinc * window);
    }
    let sum: f32 = coeffs.iter().sum();
    if sum.abs() > 1e-9 {
        for c in &mut coeffs {
            *c /= sum;
        }
    }
    coeffs
}

pub(crate) fn dsd_downmix(vals: &[f32]) -> (f64, f64) {
    if vals.len() <= 2 {
        return match vals.len() {
            0 => (0.0, 0.0),
            1 => (vals[0] as f64, vals[0] as f64),
            _ => (vals[0] as f64, vals[1] as f64),
        };
    }
    let layout = crate::audio::dsp::channel::ChannelLayout::from_channel_count(vals.len());
    let mut frame = [0.0f64; 8];
    let count = vals.len().min(frame.len());
    for (slot, value) in frame.iter_mut().zip(vals.iter().take(count)) {
        *slot = *value as f64;
    }
    let [l, r] = crate::audio::dsp::channel::downmix_frame(&frame[..count], layout);
    (l, r)
}
