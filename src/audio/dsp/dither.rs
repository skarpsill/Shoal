//! Per-sample gain ramp and TPDF dither / integer quantizer.
//!
//! The gain ramp is linear over a short window (20 ms by default) so volume
//! changes and mute/unmute do not produce zipper noise or clicks.  Dither is
//! TPDF (sum of two independent uniform values) and is only ever applied when
//! quantizing the DSP path to fewer than 32 bits; exact bypass never uses it.

use std::time::{SystemTime, UNIX_EPOCH};

/// Linear per-sample gain ramp.
pub(crate) struct GainRamp {
    current: f64,
    target: f64,
    step: f64,
    ramp_samples: f64,
}

impl GainRamp {
    pub(crate) fn new(initial: f64, ramp_ms: f64, sample_rate: u32) -> Self {
        let sr = sample_rate.max(1);
        let ramp_ms = if ramp_ms.is_finite() && ramp_ms > 0.0 {
            ramp_ms
        } else {
            20.0
        };
        let initial = sanitize_gain(initial);
        Self {
            current: initial,
            target: initial,
            step: 0.0,
            ramp_samples: ((ramp_ms / 1000.0) * sr as f64).max(1.0),
        }
    }

    #[inline]
    pub(crate) fn current(&self) -> f64 {
        self.current
    }

    #[inline]
    pub(crate) fn target(&self) -> f64 {
        self.target
    }

    #[inline]
    pub(crate) fn is_settled(&self) -> bool {
        self.step == 0.0 || (self.target - self.current).abs() <= 1e-15
    }

    /// Snap current and target to `value` without ramping (startup/seek).
    pub(crate) fn snap(&mut self, value: f64) {
        self.current = sanitize_gain(value);
        self.target = self.current;
        self.step = 0.0;
    }

    /// Ramp linearly from the current gain to `target` over `ramp_ms`.
    pub(crate) fn set_target(&mut self, target: f64) {
        let target = sanitize_gain(target);
        if (target - self.target).abs() <= 1e-15 {
            return;
        }
        self.target = target;
        if (self.target - self.current).abs() <= 1e-15 {
            self.current = self.target;
            self.step = 0.0;
        } else {
            self.step = (self.target - self.current) / self.ramp_samples.max(1.0);
        }
    }

    #[inline]
    pub(crate) fn next(&mut self) -> f64 {
        if self.step == 0.0 {
            self.current = self.target;
            return self.current;
        }
        self.current += self.step;
        let done = if self.step > 0.0 {
            self.current >= self.target
        } else {
            self.current <= self.target
        };
        if done {
            self.current = self.target;
            self.step = 0.0;
        }
        self.current
    }
}

#[inline]
fn sanitize_gain(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Quantization mode for integer output formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DitherMode {
    None,
    Tpdf,
}

/// Deterministic xorshift64* generator; no allocations or OS calls per sample.
pub(crate) struct DitherRng {
    state: u64,
}

impl DitherRng {
    pub(crate) fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    /// Seed from wall-clock time, PID and a constant so separate streams do
    /// not share identical dither sequences.
    pub(crate) fn from_entropy() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x1234_5678_9ABC_DEF0);
        let pid = std::process::id() as u64;
        let seed = nanos ^ pid.rotate_left(17) ^ 0xA5A5_5A5A_3C3C_C3C3;
        Self::new(seed)
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform value in `[0, 1)` with 53 bits of precision.
    #[inline]
    fn next_unit(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / 9_007_199_254_740_992.0)
    }
}

/// Quantize a normalized f64 sample to `target_bits`-bit signed PCM and return
/// it left-justified in an i32 (low `32 - target_bits` bits are zero).  This
/// means cpal/dasp `FromSample<i32>` conversions to I16/I24/I32 are exact.
pub(crate) fn quantize_f64_to_i32_mode(
    sample: f64,
    target_bits: u8,
    mode: DitherMode,
    rng: &mut DitherRng,
) -> i32 {
    let bits = target_bits.clamp(1, 32);
    if !sample.is_finite() {
        return 0;
    }
    let x = sample.clamp(-1.0, 1.0);
    if bits >= 32 {
        let scaled = (x * 2_147_483_648.0).round();
        return scaled.clamp(-2_147_483_648.0, 2_147_483_647.0) as i32;
    }
    let half = (1u64 << (bits - 1)) as f64;
    let min_int = -half;
    let max_int = half - 1.0;
    let mut scaled = x * half;
    if matches!(mode, DitherMode::Tpdf) {
        let a = rng.next_unit();
        let b = rng.next_unit();
        // Difference of two uniform [0,1) values is triangular in (-1, 1) LSB.
        scaled += a - b;
    }
    let q = scaled.round().clamp(min_int, max_int) as i64;
    let shift = 32 - bits as u32;
    ((q as u32) << shift) as i32
}

/// TPDF-dithered quantize helper matching the plan interface.
#[allow(dead_code)]
pub(crate) fn quantize_f64_to_i32(sample: f64, target_bits: u8, dither: &mut DitherRng) -> i32 {
    quantize_f64_to_i32_mode(sample, target_bits, DitherMode::Tpdf, dither)
}
