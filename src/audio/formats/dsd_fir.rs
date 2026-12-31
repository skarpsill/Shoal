//! Lightweight DSD→PCM decimation via a lookup-table FIR.
//!
//! A 512-tap linear-phase windowed-sinc low-pass filter (Kaiser β=12, >100 dB
//! stopband) is applied with a decimation factor of 16 (DSD/16) or 8 (DSD/8).
//! Coefficients and accumulation are f64; history bytes are grouped and each
//! byte is mapped through a precomputed 256-entry partial-sum table, so an
//! output sample needs one f64 addition per history byte and no multiplications.

use std::f64::consts::{PI, TAU};
use std::sync::OnceLock;

use crate::audio::types::DsdPcmRatio;

pub(crate) const DSD_TAPS: usize = 512;
const HISTORY_BYTES: usize = DSD_TAPS / 8;

/// Per-channel sliding window of the last 16 DSD bytes.
pub(crate) struct DsdChannelState {
    history: [u8; HISTORY_BYTES],
}

/// Shared lookup tables for one decimation ratio.
pub(crate) struct DsdDecimator {
    tables: Box<[[f64; 256]; HISTORY_BYTES]>,
    coeffs: Vec<f64>,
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

    fn build(cutoff: f64) -> Self {
        let coeffs = design_lowpass(DSD_TAPS, cutoff);
        let mut tables: Box<[[f64; 256]; HISTORY_BYTES]> = vec![[0.0f64; 256]; HISTORY_BYTES]
            .into_boxed_slice()
            .try_into()
            .expect("history table shape");
        for (group, table) in tables.iter_mut().enumerate() {
            for (byte, slot) in table.iter_mut().enumerate() {
                let mut sum = 0.0f64;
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
        Self { tables, coeffs }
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
    pub(crate) fn push_byte(&self, state: &mut DsdChannelState, byte: u8) -> f64 {
        state.history.rotate_left(1);
        state.history[HISTORY_BYTES - 1] = byte;
        let mut sum = 0.0f64;
        for (group, table) in self.tables.iter().enumerate() {
            sum += table[state.history[group] as usize];
        }
        sum
    }

    /// Magnitude response in dB at `freq` (cycles per DSD sample) for tests.
    #[cfg(test)]
    pub(crate) fn magnitude_db(&self, freq: f64) -> f64 {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (n, c) in self.coeffs.iter().enumerate() {
            let phase = TAU * freq * n as f64;
            re += c * phase.cos();
            im -= c * phase.sin();
        }
        20.0 * (re * re + im * im).sqrt().max(1e-30).log10()
    }
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0f64;
    let mut term = 1.0f64;
    let y = x * x / 4.0;
    for k in 1..64 {
        term *= y / (k * k) as f64;
        sum += term;
        if term < 1e-16 * sum {
            break;
        }
    }
    sum
}

fn design_lowpass(taps: usize, cutoff: f64) -> Vec<f64> {
    let m = (taps - 1) as f64;
    let beta = 12.0f64;
    let denom = bessel_i0(beta);
    let mut coeffs = Vec::with_capacity(taps);
    for n in 0..taps {
        let x = n as f64 - m * 0.5;
        let sinc = if x.abs() < 1e-9 {
            2.0 * cutoff
        } else {
            (TAU * cutoff * x).sin() / (PI * x)
        };
        let r = 2.0 * n as f64 / m - 1.0;
        let arg = beta * (1.0 - r * r).max(0.0).sqrt();
        let window = bessel_i0(arg) / denom;
        coeffs.push(sinc * window);
    }
    let sum: f64 = coeffs.iter().sum();
    if sum.abs() > 1e-12 {
        for c in &mut coeffs {
            *c /= sum;
        }
    }
    coeffs
}

pub(crate) fn dsd_downmix(vals: &[f64]) -> (f64, f64) {
    if vals.len() <= 2 {
        return match vals.len() {
            0 => (0.0, 0.0),
            1 => (vals[0], vals[0]),
            _ => (vals[0], vals[1]),
        };
    }
    let layout = crate::audio::dsp::channel::ChannelLayout::from_channel_count(vals.len());
    let mut frame = [0.0f64; 8];
    let count = vals.len().min(frame.len());
    for (slot, value) in frame.iter_mut().zip(vals.iter().take(count)) {
        *slot = *value;
    }
    let [l, r] = crate::audio::dsp::channel::downmix_frame(&frame[..count], layout);
    (l, r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsd_fir_passband_and_stopband_meet_targets() {
        for (ratio, stop_start) in [(DsdPcmRatio::X16, 0.055), (DsdPcmRatio::X8, 0.118)] {
            let dec = DsdDecimator::for_ratio(ratio);
            let dc = dec.magnitude_db(0.0);
            assert!(dc.abs() < 0.01, "{ratio:?} DC gain {dc} dB");
            // DSD64 plus-band edge: 20 kHz / 2.8224 MHz.
            for freq in [0.001, 0.004, 0.007_086] {
                let db = dec.magnitude_db(freq);
                assert!(
                    (db - dc).abs() <= 0.1,
                    "{ratio:?} passband at {freq}: {db} dB"
                );
            }
            for freq in [stop_start, 0.0625, 0.1, 0.2, 0.4] {
                let db = dec.magnitude_db(freq);
                assert!(db <= -100.0, "{ratio:?} stopband at {freq}: {db} dB");
            }
        }
    }

    #[test]
    fn dsd_fir_dc_idle_and_seek_state() {
        let dec = DsdDecimator::for_ratio(DsdPcmRatio::X16);
        let mut state = dec.new_state();
        let mut last = 0.0;
        for _ in 0..80 {
            dec.push_byte_only(&mut state, 0xFF);
            last = dec.push_byte(&mut state, 0xFF);
        }
        assert!((last - 1.0).abs() < 0.01, "+DC: {last}");
        let mut idle = dec.new_state();
        let mut idle_last = 0.0;
        for _ in 0..80 {
            dec.push_byte_only(&mut idle, 0x55);
            idle_last = dec.push_byte(&mut idle, 0x55);
        }
        assert!(idle_last.abs() < 0.01, "idle DC: {idle_last}");
        // Fresh states are deterministic, so a seek reset reproduces them.
        let mut fresh = dec.new_state();
        let mut fresh_again = dec.new_state();
        assert_eq!(
            dec.push_byte(&mut fresh, 0xFF).to_bits(),
            dec.push_byte(&mut fresh_again, 0xFF).to_bits()
        );
    }
}
