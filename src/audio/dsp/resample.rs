//! High-quality polyphase windowed-sinc sample-rate conversion (f64).
//!
//! A Kaiser-windowed sinc kernel (β = 12) is precomputed for 512 fractional
//! phases.  Standard quality uses 384 taps, High quality 512 taps; this is
//! longer than a classic 96/128-tap kernel because the passband must stay
//! within ±0.01 dB up to 20 kHz even for 192 kHz → 44.1 kHz downsampling
//! (where the transition band around 22.05 kHz is only ~2 kHz wide).
//!
//! During playback adjacent phase rows are linearly interpolated, which makes
//! the effective fractional-delay quantization error small enough to keep
//! imaging/alias spurs below −100 dB.  All tables are built before the audio
//! callback; the callback only reads the table and accumulates f64.

use std::f64::consts::PI;

use crate::audio::types::ResamplerQuality;

pub(crate) const SINC_TAPS: usize = 384;
pub(crate) const SINC_HIGH_TAPS: usize = 512;
pub(crate) const PHASES: usize = 512;
// β = 12 gives >120 dB stopband attenuation while the long kernel keeps the
// passband flat to 20 kHz.
const KAISER_BETA: f64 = 12.0;

pub(crate) struct SincResampler {
    taps: usize,
    half: usize,
    /// `PHASES + 1` rows of `taps` coefficients.
    table: Vec<f64>,
}

impl SincResampler {
    pub(crate) fn new(src_rate: u32, dst_rate: u32) -> Self {
        Self::with_quality(src_rate, dst_rate, ResamplerQuality::Standard)
    }

    pub(crate) fn with_quality(src_rate: u32, dst_rate: u32, quality: ResamplerQuality) -> Self {
        let (taps, guard) = match quality {
            ResamplerQuality::Standard => (SINC_TAPS, 1.0),
            // A tiny guard in High mode gives extra margin in the transition
            // band while the longer kernel keeps 20 kHz flat.
            ResamplerQuality::High => (SINC_HIGH_TAPS, 0.98),
        };
        let src_rate = src_rate.max(1) as f64;
        let dst_rate = dst_rate.max(1) as f64;
        let half = taps / 2;
        let center = half - 1;
        let upsampling = dst_rate >= src_rate;
        let cutoff = if upsampling {
            1.0
        } else {
            (dst_rate / src_rate) * guard
        };
        let use_delta_edges = upsampling;
        let beta_norm = bessel_i0(KAISER_BETA);
        let mut table = vec![0.0f64; (PHASES + 1) * taps];
        let phase_iter: Box<dyn Iterator<Item = usize>> = if use_delta_edges {
            Box::new(1..PHASES)
        } else {
            Box::new(0..=PHASES)
        };
        {
            let row0 = &mut table[..taps];
            if use_delta_edges {
                row0[center] = 1.0;
            }
            let row_last = &mut table[PHASES * taps..(PHASES + 1) * taps];
            if use_delta_edges {
                row_last[center + 1] = 1.0;
            }
        }
        for phase in phase_iter {
            let frac = phase as f64 / PHASES as f64;
            let row = &mut table[phase * taps..(phase + 1) * taps];
            let mut sum = 0.0f64;
            for (j, slot) in row.iter_mut().enumerate() {
                let n = j as f64 - center as f64;
                let x = frac - n;
                let arg = cutoff * x;
                let sinc = if arg.abs() < 1e-12 {
                    1.0
                } else {
                    (PI * arg).sin() / (PI * arg)
                };
                let t = x / half as f64;
                let window = if t.abs() >= 1.0 {
                    0.0
                } else {
                    let root = (1.0 - t * t).max(0.0).sqrt();
                    bessel_i0(KAISER_BETA * root) / beta_norm
                };
                let value = sinc * window;
                *slot = value;
                sum += value;
            }
            if sum.abs() > 1e-12 {
                for slot in row.iter_mut() {
                    *slot /= sum;
                }
            }
        }
        Self { taps, half, table }
    }

    #[inline]
    pub(crate) fn half(&self) -> usize {
        self.half
    }

    #[inline]
    pub(crate) fn taps(&self) -> usize {
        self.taps
    }

    /// Coefficients for fractional position `frac` in `0..=1` (nearest phase
    /// row; used by diagnostics/tests that want a single slice).
    #[inline]
    pub(crate) fn coeffs(&self, frac: f64) -> &[f64] {
        let phase = (frac.clamp(0.0, 1.0) * PHASES as f64).round() as usize;
        let phase = phase.min(PHASES);
        &self.table[phase * self.taps..(phase + 1) * self.taps]
    }

    /// Two adjacent phase rows and the interpolation weight for `frac`.
    #[inline]
    pub(crate) fn coeff_rows(&self, frac: f64) -> (&[f64], &[f64], f64) {
        let pos = frac.clamp(0.0, 1.0) * PHASES as f64;
        let p0 = pos.floor() as usize;
        if p0 >= PHASES {
            let row = &self.table[PHASES * self.taps..(PHASES + 1) * self.taps];
            return (row, row, 0.0);
        }
        let weight = pos - p0 as f64;
        let a = &self.table[p0 * self.taps..(p0 + 1) * self.taps];
        let b = &self.table[(p0 + 1) * self.taps..(p0 + 2) * self.taps];
        (a, b, weight)
    }
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0f64;
    let mut term = 1.0f64;
    let y = x * x * 0.25;
    for k in 1..=64 {
        term *= y / ((k * k) as f64);
        sum += term;
        if term <= sum * 1e-16 {
            break;
        }
    }
    sum
}
