//! Experimental MP3 enhancer (pure f64, no allocations in `process_*`).
//!
//! This is deliberately not a restoration algorithm: it softens harsh content
//! above ~5 kHz (De-Harsh), synthesises a band-limited harmonic "air" layer
//! above the codec cutoff with a 2x oversampled half-band exciter, and applies
//! a look-ahead peak limiter after the volume stage. Everything is real-time,
//! stateful and allocation-free after construction.

use super::eq::BiquadCoeffs;
use crate::audio::types::Mp3EnhanceSettings;

/// 31-tap Kaiser (beta = 6) half-band FIR, DC gain 1.0.
/// Only even taps and the odd centre tap are non-zero. Stop-band attenuation
/// is about -62 dB at the 2x sample rate, which keeps exciter aliases out of
/// the audible band.
const HB_DOWN: [(usize, f64); 17] = [
    (0, -0.000_315_589_135_946_590_75),
    (2, 0.001_767_719_124_499_992_8),
    (4, -0.005_208_734_444_425_367),
    (6, 0.011_989_061_904_815_137),
    (8, -0.024_251_087_067_837_594),
    (10, 0.046_589_055_325_324_05),
    (12, -0.094_995_013_044_297_42),
    (14, 0.314_424_587_337_867_8),
    (15, 0.5),
    (16, 0.314_424_587_337_867_8),
    (18, -0.094_995_013_044_297_42),
    (20, 0.046_589_055_325_324_05),
    (22, -0.024_251_087_067_837_594),
    (24, 0.011_989_061_904_815_137),
    (26, -0.005_208_734_444_425_367),
    (28, 0.001_767_719_124_499_992_8),
    (30, -0.000_315_589_135_946_590_75),
];

/// Interpolation taps: 2x the even half-band taps, newest sample first.
const HB_UP: [f64; 16] = [
    -0.000_631_178_271_893_181_5,
    0.003_535_438_248_999_985_6,
    -0.010_417_468_888_850_734,
    0.023_978_123_809_630_274,
    -0.048_502_174_135_675_188,
    0.093_178_110_650_648_1,
    -0.189_990_026_088_594_84,
    0.628_849_174_675_735_6,
    0.628_849_174_675_735_6,
    -0.189_990_026_088_594_84,
    0.093_178_110_650_648_1,
    -0.048_502_174_135_675_188,
    0.023_978_123_809_630_274,
    -0.010_417_468_888_850_734,
    0.003_535_438_248_999_985_6,
    -0.000_631_178_271_893_181_5,
];

#[derive(Clone, Copy)]
struct HalfBandUp {
    hist: [f64; 16],
    pos: usize,
}

impl HalfBandUp {
    fn new() -> Self {
        Self {
            hist: [0.0; 16],
            pos: 0,
        }
    }

    fn reset(&mut self) {
        self.hist = [0.0; 16];
        self.pos = 0;
    }

    /// Returns the two 2x-oversampled phases for one input sample.
    fn process(&mut self, x: f64) -> (f64, f64) {
        self.hist[self.pos] = x;
        let newest = self.pos;
        self.pos = (self.pos + 1) & 15;
        let mut even = 0.0;
        for (k, tap) in HB_UP.iter().enumerate() {
            even += *tap * self.hist[(newest + 16 - k) & 15];
        }
        // Centre tap of the half-band filter: 2 * 0.5 = 1.0, delay 7 inputs.
        let odd = self.hist[(newest + 16 - 7) & 15];
        (even, odd)
    }
}

#[derive(Clone, Copy)]
struct HalfBandDown {
    hist: [f64; 31],
    pos: usize,
    phase: bool,
}

impl HalfBandDown {
    fn new() -> Self {
        Self {
            hist: [0.0; 31],
            pos: 0,
            phase: false,
        }
    }

    fn reset(&mut self) {
        self.hist = [0.0; 31];
        self.pos = 0;
        self.phase = false;
    }

    fn push(&mut self, u: f64) -> Option<f64> {
        self.hist[self.pos] = u;
        let newest = self.pos;
        self.pos = (self.pos + 1) % 31;
        self.phase = !self.phase;
        if self.phase {
            return None;
        }
        let mut y = 0.0;
        for &(j, tap) in &HB_DOWN {
            y += tap * self.hist[(newest + 31 - j) % 31];
        }
        Some(y)
    }
}

#[derive(Clone, Copy)]
struct Envelope {
    attack: f64,
    release: f64,
    value: f64,
}

impl Envelope {
    fn new(attack_secs: f64, release_secs: f64, sr: f64) -> Self {
        Self {
            attack: 1.0 - (-1.0 / (attack_secs.max(1.0 / sr) * sr)).exp(),
            release: 1.0 - (-1.0 / (release_secs.max(1.0 / sr) * sr)).exp(),
            value: 0.0,
        }
    }

    fn reset(&mut self) {
        self.value = 0.0;
    }

    fn update(&mut self, x: f64) -> f64 {
        let coeff = if x > self.value {
            self.attack
        } else {
            self.release
        };
        self.value += coeff * (x - self.value);
        self.value
    }
}

/// Stateful look-ahead peak limiter.
///
/// The detector inserts `L` frames of latency. Required gain is computed from
/// the incoming (future) samples; a sliding minimum over the look-ahead window
/// and a moving average over the same window produce a smooth attack ramp that
/// reaches full attenuation exactly when the peak leaves the delay line. A
/// slow release then restores gain. No allocation happens per sample.
struct LookaheadLimiter {
    delay: Vec<(f64, f64)>,
    read_pos: usize,
    write_pos: usize,
    filled: usize,
    req_ring: Vec<f64>,
    req_pos: usize,
    req_min: f64,
    avg_ring: Vec<f64>,
    avg_pos: usize,
    avg_sum: f64,
    avg_tick: usize,
    gain: f64,
    release: f64,
    ceiling: f64,
    ceiling_target: f64,
    ceiling_smooth: f64,
    window: usize,
    lookahead: usize,
}

impl LookaheadLimiter {
    fn new(sr: f64, ceiling: f64) -> Self {
        let lookahead = ((0.0015 * sr).round() as usize).max(1);
        let window = lookahead + 1;
        Self {
            delay: vec![(0.0, 0.0); lookahead],
            read_pos: 0,
            write_pos: 0,
            filled: 0,
            req_ring: vec![1.0; window],
            req_pos: 0,
            req_min: 1.0,
            avg_ring: vec![1.0; lookahead],
            avg_pos: 0,
            avg_sum: lookahead as f64,
            avg_tick: 0,
            gain: 1.0,
            release: 1.0 - (-1.0 / (0.080 * sr)).exp(),
            ceiling,
            ceiling_target: ceiling,
            ceiling_smooth: 1.0 - (-1.0 / (0.030 * sr)).exp(),
            window,
            lookahead,
        }
    }

    fn reset(&mut self) {
        self.delay.fill((0.0, 0.0));
        self.read_pos = 0;
        self.write_pos = 0;
        self.filled = 0;
        self.req_ring.fill(1.0);
        self.req_pos = 0;
        self.req_min = 1.0;
        self.avg_ring.fill(1.0);
        self.avg_pos = 0;
        self.avg_sum = self.lookahead as f64;
        self.avg_tick = 0;
        self.gain = 1.0;
        self.ceiling = self.ceiling_target;
    }

    fn set_ceiling(&mut self, ceiling: f64) {
        self.ceiling_target = ceiling;
    }

    fn latency(&self) -> usize {
        self.lookahead
    }

    fn push_req(&mut self, req: f64) -> f64 {
        let old = self.req_ring[self.req_pos];
        self.req_ring[self.req_pos] = req;
        self.req_pos = (self.req_pos + 1) % self.window;
        if req < self.req_min {
            self.req_min = req;
        } else if old <= self.req_min {
            let mut min = 1.0f64;
            for &v in &self.req_ring {
                if v < min {
                    min = v;
                }
            }
            self.req_min = min;
        }
        let old_avg = self.avg_ring[self.avg_pos];
        self.avg_ring[self.avg_pos] = self.req_min;
        self.avg_pos = (self.avg_pos + 1) % self.lookahead;
        self.avg_sum += self.req_min - old_avg;
        self.avg_tick += 1;
        if self.avg_tick >= 4096 {
            self.avg_tick = 0;
            self.avg_sum = self.avg_ring.iter().sum();
        }
        (self.avg_sum / self.lookahead as f64).clamp(0.0, 1.0)
    }

    fn process(&mut self, l: f64, r: f64) -> (f64, f64) {
        self.ceiling += self.ceiling_smooth * (self.ceiling_target - self.ceiling);
        let ceiling = self.ceiling.max(1e-6);
        let peak = l.abs().max(r.abs());
        let req = if peak > ceiling { ceiling / peak } else { 1.0 };
        let smooth = self.push_req(req);
        if smooth < self.gain {
            self.gain = smooth;
        } else {
            self.gain += self.release * (smooth - self.gain);
        }
        let delayed = if self.filled == self.lookahead {
            let sample = self.delay[self.read_pos];
            self.read_pos = (self.read_pos + 1) % self.lookahead;
            sample
        } else {
            (0.0, 0.0)
        };
        self.delay[self.write_pos] = (l, r);
        self.write_pos = (self.write_pos + 1) % self.lookahead;
        if self.filled < self.lookahead {
            self.filled += 1;
        }
        let out_peak = delayed.0.abs().max(delayed.1.abs());
        let applied = self.gain.min(if out_peak > ceiling {
            ceiling / out_peak
        } else {
            1.0
        });
        (delayed.0 * applied, delayed.1 * applied)
    }

    /// Pops one delayed sample (chronological order), applying the current
    /// limiter state and ceiling guard.
    fn pop_tail(&mut self) -> Option<(f64, f64)> {
        if self.filled == 0 {
            return None;
        }
        let sample = self.delay[self.read_pos];
        self.delay[self.read_pos] = (0.0, 0.0);
        self.read_pos = (self.read_pos + 1) % self.lookahead;
        self.filled -= 1;
        let ceiling = self.ceiling.max(1e-6);
        let out_peak = sample.0.abs().max(sample.1.abs());
        let applied = self.gain.min(if out_peak > ceiling {
            ceiling / out_peak
        } else {
            1.0
        });
        Some((sample.0 * applied, sample.1 * applied))
    }

    /// Appends the remaining delay line to a vector (test/diagnostic helper).
    #[cfg(test)]
    fn flush_to_vec(&mut self, out: &mut Vec<(f64, f64)>) {
        while let Some(sample) = self.pop_tail() {
            out.push(sample);
        }
    }

    fn drain_into(&mut self, out: &mut [f64], max_frames: usize) -> usize {
        let mut written = 0usize;
        while written < max_frames {
            let Some((l, r)) = self.pop_tail() else {
                break;
            };
            out[written * 2] = l;
            out[written * 2 + 1] = r;
            written += 1;
        }
        written
    }
}

pub(crate) struct Mp3Enhancer {
    sr: u32,
    cutoff_cur: f64,
    cutoff_target: f64,
    settings: Mp3EnhanceSettings,
    cur: [f64; 4], // mix, air, softness, drive
    smooth: f64,
    cutoff_tick: usize,
    cutoff_update_period: usize,

    // De-Harsh split / envelopes / smoothed gain.
    dh_coeff: BiquadCoeffs,
    dh_state: [[f64; 2]; 2],
    dh_env: Envelope,
    dh_slow: Envelope,
    dh_gain: f64,
    dh_smooth: f64,

    // Harmonic Air source band + oversampled exciter + reconstruction filters.
    air_hp_coeff: BiquadCoeffs,
    air_lp_coeff: BiquadCoeffs,
    air_hp_state: [[f64; 2]; 2],
    air_lp_state: [[f64; 2]; 2],
    air_env: Envelope,
    air_up: [HalfBandUp; 2],
    air_down: [HalfBandDown; 2],
    air_out_hp1_coeff: BiquadCoeffs,
    air_out_hp2_coeff: BiquadCoeffs,
    air_out_lp_coeff: BiquadCoeffs,
    air_out_hp1_state: [[f64; 2]; 2],
    air_out_hp2_state: [[f64; 2]; 2],
    air_out_lp_state: [[f64; 2]; 2],

    limiter: LookaheadLimiter,
}

impl Mp3Enhancer {
    pub(crate) fn new(sample_rate: u32, cutoff_hz: u32, settings: Mp3EnhanceSettings) -> Self {
        let sr = sample_rate.max(8_000);
        let sr_f = sr as f64;
        let cutoff = cutoff_hz.clamp(8_000, 20_000) as f64;
        let ceiling = 10f64.powf(settings.limiter_ceiling_db as f64 / 20.0);
        let limiter = LookaheadLimiter::new(sr_f, ceiling);
        let mut enhancer = Self {
            sr,
            cutoff_cur: cutoff,
            cutoff_target: cutoff,
            settings,
            cur: [
                settings.master_mix as f64,
                if cutoff < 0.42 * sr_f {
                    settings.air as f64
                } else {
                    0.0
                },
                settings.softness as f64,
                settings.drive as f64,
            ],
            smooth: 1.0 - (-1.0 / (0.030 * sr_f)).exp(),
            cutoff_tick: 0,
            cutoff_update_period: 64usize.max((sr / 1000) as usize),
            dh_coeff: BiquadCoeffs::identity(),
            dh_state: [[0.0; 2]; 2],
            dh_env: Envelope::new(0.010, 0.150, sr_f),
            dh_slow: Envelope::new(0.120, 0.300, sr_f),
            dh_gain: 1.0,
            dh_smooth: 1.0 - (-1.0 / (0.020 * sr_f)).exp(),
            air_hp_coeff: BiquadCoeffs::identity(),
            air_lp_coeff: BiquadCoeffs::identity(),
            air_hp_state: [[0.0; 2]; 2],
            air_lp_state: [[0.0; 2]; 2],
            air_env: Envelope::new(0.004, 0.120, sr_f),
            air_up: [HalfBandUp::new(), HalfBandUp::new()],
            air_down: [HalfBandDown::new(), HalfBandDown::new()],
            air_out_hp1_coeff: BiquadCoeffs::identity(),
            air_out_hp2_coeff: BiquadCoeffs::identity(),
            air_out_lp_coeff: BiquadCoeffs::identity(),
            air_out_hp1_state: [[0.0; 2]; 2],
            air_out_hp2_state: [[0.0; 2]; 2],
            air_out_lp_state: [[0.0; 2]; 2],
            limiter,
        };
        enhancer.update_filter_coeffs();
        enhancer
    }

    fn update_filter_coeffs(&mut self) {
        let sr = self.sr as f32;
        let cutoff = self.cutoff_cur as f32;
        let split = 5_000.0f32.min(sr * 0.35);
        self.dh_coeff = BiquadCoeffs::low_pass(sr, split, std::f32::consts::FRAC_1_SQRT_2);
        let band_lo = (cutoff * 0.5).max(2_000.0).min(cutoff * 0.95);
        let band_hi = (cutoff * 0.95).max(band_lo + 100.0);
        self.air_hp_coeff = BiquadCoeffs::high_pass(sr, band_lo, std::f32::consts::FRAC_1_SQRT_2);
        self.air_lp_coeff = BiquadCoeffs::low_pass(sr, band_hi, std::f32::consts::FRAC_1_SQRT_2);
        self.air_out_hp1_coeff =
            BiquadCoeffs::high_pass(sr, cutoff, std::f32::consts::FRAC_1_SQRT_2);
        self.air_out_hp2_coeff =
            BiquadCoeffs::high_pass(sr, cutoff, std::f32::consts::FRAC_1_SQRT_2);
        self.air_out_lp_coeff = BiquadCoeffs::low_pass(
            sr,
            (0.42 * sr).min(20_000.0),
            std::f32::consts::FRAC_1_SQRT_2,
        );
    }

    fn clear_state(&mut self) {
        self.dh_state = [[0.0; 2]; 2];
        self.dh_env.reset();
        self.dh_slow.reset();
        self.dh_gain = 1.0;
        self.air_hp_state = [[0.0; 2]; 2];
        self.air_lp_state = [[0.0; 2]; 2];
        self.air_env.reset();
        for up in &mut self.air_up {
            up.reset();
        }
        for down in &mut self.air_down {
            down.reset();
        }
        self.air_out_hp1_state = [[0.0; 2]; 2];
        self.air_out_hp2_state = [[0.0; 2]; 2];
        self.air_out_lp_state = [[0.0; 2]; 2];
        self.limiter.reset();
    }

    /// Resets all signal state (seek, new track, activation). Settings and
    /// cutoff are preserved and smoothed parameters snap to their targets.
    pub(crate) fn reset(&mut self) {
        self.clear_state();
        self.cur = [
            self.settings.master_mix as f64,
            if self.air_room() {
                self.settings.air as f64
            } else {
                0.0
            },
            self.settings.softness as f64,
            self.settings.drive as f64,
        ];
        self.cutoff_cur = self.cutoff_target;
        self.update_filter_coeffs();
        self.limiter.ceiling = self.limiter.ceiling_target;
        self.limiter.reset();
    }

    pub(crate) fn set_settings(&mut self, settings: Mp3EnhanceSettings, cutoff_hz: u32) {
        let was_active = self.is_active();
        self.cutoff_target = cutoff_hz.clamp(8_000, 20_000) as f64;
        self.settings = settings;
        self.limiter
            .set_ceiling(10f64.powf(settings.limiter_ceiling_db as f64 / 20.0));
        let now_active = self.is_active();
        if now_active && !was_active {
            // Start a newly enabled chain from a clean, silent state.
            self.clear_state();
        }
        // On active -> inactive keep the limiter delay line intact: SourcePlayer
        // drains those delayed frames at the transition so live bypass neither
        // drops audio nor changes the total output length.
    }

    pub(crate) fn is_active(&self) -> bool {
        if !self.settings.enabled || self.settings.master_mix <= 0.0 {
            return false;
        }
        self.settings.softness > 0.0 || (self.settings.air > 0.0 && self.air_room())
    }

    fn air_room(&self) -> bool {
        self.cutoff_target < 0.42 * self.sr as f64
    }

    pub(crate) fn latency_frames(&self) -> usize {
        if self.is_active() {
            self.limiter.latency()
        } else {
            0
        }
    }

    fn update_cutoff(&mut self) {
        if (self.cutoff_cur - self.cutoff_target).abs() < 0.5 {
            self.cutoff_cur = self.cutoff_target;
            return;
        }
        self.cutoff_tick += 1;
        if self.cutoff_tick < self.cutoff_update_period {
            return;
        }
        self.cutoff_tick = 0;
        let period = self.cutoff_update_period as f64;
        let coeff = 1.0 - (-period / (0.030 * self.sr as f64)).exp();
        self.cutoff_cur += coeff * (self.cutoff_target - self.cutoff_cur);
        if (self.cutoff_cur - self.cutoff_target).abs() < 0.5 {
            self.cutoff_cur = self.cutoff_target;
        }
        self.update_filter_coeffs();
    }

    pub(crate) fn process_pre(&mut self, l: f64, r: f64) -> (f64, f64) {
        if !self.is_active() {
            return (l, r);
        }
        self.update_cutoff();
        let air_room = self.air_room();
        let targets = [
            self.settings.master_mix as f64,
            if air_room {
                self.settings.air as f64
            } else {
                0.0
            },
            self.settings.softness as f64,
            self.settings.drive as f64,
        ];
        for i in 0..4 {
            self.cur[i] += self.smooth * (targets[i] - self.cur[i]);
        }
        let (mix, air, soft, drive) = (self.cur[0], self.cur[1], self.cur[2], self.cur[3]);

        // De-Harsh: split at ~5 kHz and attenuate only the high band when it
        // dominates the broadband envelope. Never boosts.
        let (mut dh_l, mut dh_r) = (l, r);
        if soft > 1e-5 {
            let lp_l = self.dh_coeff.process(&mut self.dh_state[0], l);
            let lp_r = self.dh_coeff.process(&mut self.dh_state[1], r);
            let (hp_l, hp_r) = (l - lp_l, r - lp_r);
            let hp = hp_l.abs().max(hp_r.abs());
            let broad = l.abs().max(r.abs());
            let fast = self.dh_env.update(hp);
            let slow = self.dh_slow.update(broad).max(1e-6);
            let over = if fast > slow * 0.8 {
                ((fast / (slow * 0.8) - 1.0) * 0.5).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let want_gain = 1.0 - 0.30 * soft * over;
            self.dh_gain += self.dh_smooth * (want_gain - self.dh_gain);
            dh_l = lp_l + hp_l * self.dh_gain;
            dh_r = lp_r + hp_r * self.dh_gain;
        } else {
            self.dh_state = [[0.0; 2]; 2];
            self.dh_env.reset();
            self.dh_slow.reset();
            self.dh_gain = 1.0;
        }

        // Harmonic Air: band-limit the source, run a 2x oversampled asymmetric
        // exciter through half-band FIRs and high-pass the result at cutoff.
        let (mut out_l, mut out_r) = (dh_l, dh_r);
        // Fade the smoothed `air` amount to zero even when the cutoff target
        // leaves the usable band; this avoids a step at 0.42 * sample_rate.
        if air > 1e-5 {
            let mut band = [0.0f64; 2];
            for ch in 0..2 {
                let x = if ch == 0 { dh_l } else { dh_r };
                let mut v = self.air_hp_coeff.process(&mut self.air_hp_state[ch], x);
                v = self.air_lp_coeff.process(&mut self.air_lp_state[ch], v);
                band[ch] = v;
            }
            let env = self.air_env.update(band[0].abs().max(band[1].abs()));
            let gate = (env / (env + 1e-4)).clamp(0.0, 1.0);
            let drive_gain = 1.0 + 3.0 * drive;
            let mut harmonics = [0.0f64; 2];
            for ch in 0..2 {
                let (u0, u1) = self.air_up[ch].process(band[ch]);
                let mut phase = [0.0f64; 2];
                for (i, u) in [u0, u1].into_iter().enumerate() {
                    let x = (u * drive_gain).clamp(-1.2, 1.2);
                    let sat = x.tanh() + 0.15 * x * x;
                    phase[i] = sat - x;
                }
                let h0 = self.air_down[ch].push(phase[0]);
                let h1 = self.air_down[ch].push(phase[1]);
                let h = h1.or(h0).unwrap_or(0.0);
                // Final 24 dB/oct HPF at cutoff plus Nyquist protection LPF.
                let mut filtered = self
                    .air_out_hp1_coeff
                    .process(&mut self.air_out_hp1_state[ch], h);
                filtered = self
                    .air_out_hp2_coeff
                    .process(&mut self.air_out_hp2_state[ch], filtered);
                filtered = self
                    .air_out_lp_coeff
                    .process(&mut self.air_out_lp_state[ch], filtered);
                harmonics[ch] = filtered;
            }
            // Linear gain only: no post-downsample nonlinearity, so the
            // exciter cannot create new aliases in the audible band. The
            // bounded soft curve and 0.25 gain keep the added layer below
            // roughly -12 dB relative to the source band at air = 1.
            let gain = air * 0.25 * gate;
            out_l += harmonics[0] * gain;
            out_r += harmonics[1] * gain;
        } else {
            self.air_hp_state = [[0.0; 2]; 2];
            self.air_lp_state = [[0.0; 2]; 2];
            self.air_env.reset();
            for up in &mut self.air_up {
                up.reset();
            }
            for down in &mut self.air_down {
                down.reset();
            }
            self.air_out_hp1_state = [[0.0; 2]; 2];
            self.air_out_hp2_state = [[0.0; 2]; 2];
            self.air_out_lp_state = [[0.0; 2]; 2];
        }

        (l * (1.0 - mix) + out_l * mix, r * (1.0 - mix) + out_r * mix)
    }

    pub(crate) fn process_post(&mut self, l: f64, r: f64) -> (f64, f64) {
        if !self.is_active() {
            return (l, r);
        }
        self.limiter.process(l, r)
    }

    /// Pushes up to `max_frames` delayed limiter samples into interleaved
    /// `out` (needs `max_frames * 2` valid f64 slots) and returns frames
    /// written. Allocation-free; call repeatedly until it returns 0.
    pub(crate) fn drain_tail_into(&mut self, out: &mut [f64], max_frames: usize) -> usize {
        self.limiter.drain_into(out, max_frames.min(out.len() / 2))
    }

    pub(crate) fn has_tail(&self) -> bool {
        self.limiter.filled > 0
    }

    /// Compatibility helper: appends delayed samples to a vector.
    #[cfg(test)]
    pub(crate) fn flush_tail(&mut self, out: &mut Vec<(f64, f64)>) {
        if self.limiter.filled > 0 {
            self.limiter.flush_to_vec(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn tone(sr: f64, freq: f64, amp: f64, n: usize) -> Vec<f64> {
        (0..n)
            .map(|i| (2.0 * PI * freq * i as f64 / sr).sin() * amp)
            .collect()
    }

    fn band_energy(samples: &[f64], sr: f64, lo: f64, hi: f64) -> f64 {
        if samples.is_empty() {
            return 0.0;
        }
        let n = samples.len();
        let bin_lo = ((lo / sr) * n as f64).ceil() as usize;
        let bin_hi = ((hi / sr) * n as f64).floor() as usize;
        let mut energy = 0.0;
        for k in bin_lo..=bin_hi {
            let mut re = 0.0;
            let mut im = 0.0;
            for (i, &x) in samples.iter().enumerate() {
                let angle = -2.0 * PI * k as f64 * i as f64 / n as f64;
                re += x * angle.cos();
                im += x * angle.sin();
            }
            energy += re * re + im * im;
        }
        energy / (n as f64 * n as f64)
    }

    #[test]
    fn mp3_enhancer_bypass_is_identity() {
        let sr = 48_000;
        for settings in [
            Mp3EnhanceSettings::default(),
            Mp3EnhanceSettings {
                enabled: true,
                master_mix: 0.0,
                ..Mp3EnhanceSettings::soft()
            },
            Mp3EnhanceSettings {
                enabled: true,
                softness: 0.0,
                air: 0.0,
                master_mix: 0.8,
                ..Mp3EnhanceSettings::soft()
            },
        ] {
            let mut e = Mp3Enhancer::new(sr, 16_000, settings);
            assert!(!e.is_active());
            for (l, r) in [(0.1, -0.2), (0.7, 0.3), (-1.0, 0.999)] {
                assert_eq!(e.process_pre(l, r), (l, r));
                assert_eq!(e.process_post(l, r), (l, r));
            }
            assert_eq!(e.latency_frames(), 0);
            assert!(!e.has_tail());
        }
    }

    #[test]
    fn mp3_cutoff_gate_matrix() {
        let soft = Mp3EnhanceSettings::soft();
        assert!(soft.active_for(128, 44_100));
        assert!(soft.active_for(160, 44_100));
        assert!(!soft.active_for(192, 44_100));
        assert!(!soft.active_for(320, 44_100));
        let mut manual = soft;
        manual.cutoff_hz = Some(16_000);
        assert!(manual.active_for(320, 44_100));
        let mut disabled = soft;
        disabled.enabled = false;
        assert!(!disabled.active_for(128, 44_100));
        let mut zero = soft;
        zero.master_mix = 0.0;
        assert!(!zero.active_for(128, 44_100));
        // Air has no room at cutoff >= 0.42 * sr; De-Harsh still works.
        let mut air_only = soft;
        air_only.softness = 0.0;
        air_only.cutoff_hz = Some(20_000);
        assert!(!air_only.active_for(128, 44_100));
        let mut both = air_only;
        both.softness = 0.2;
        assert!(both.active_for(128, 44_100));
    }

    #[test]
    fn mp3_limiter_never_exceeds_ceiling_and_flushes() {
        let sr = 48_000;
        let settings = Mp3EnhanceSettings {
            enabled: true,
            softness: 0.01,
            air: 0.0,
            master_mix: 0.5,
            limiter_ceiling_db: -1.0,
            ..Mp3EnhanceSettings::default()
        };
        let mut e = Mp3Enhancer::new(sr, 16_000, settings);
        let ceiling = 10f64.powf(-1.0 / 20.0);
        let latency = e.latency_frames();
        assert!(latency > 0);
        for i in 0..4000 {
            let x = 0.99 * (2.0 * PI * 1000.0 * i as f64 / sr as f64).sin();
            let (pl, pr) = e.process_pre(x, x);
            let (l, r) = e.process_post(pl, pr);
            assert!(l.abs() <= ceiling + 1e-6, "L {}", l.abs());
            assert!(r.abs() <= ceiling + 1e-6, "R {}", r.abs());
        }
        let mut tail = Vec::new();
        e.flush_tail(&mut tail);
        assert_eq!(tail.len(), latency);
        for (l, r) in &tail {
            assert!(l.abs() <= ceiling + 1e-6);
            assert!(r.abs() <= ceiling + 1e-6);
        }
        assert!(!e.has_tail());
    }

    #[test]
    fn mp3_tail_drains_across_small_buffers() {
        let sr = 48_000;
        let settings = Mp3EnhanceSettings {
            enabled: true,
            softness: 0.01,
            air: 0.0,
            master_mix: 0.5,
            ..Mp3EnhanceSettings::default()
        };
        let mut e = Mp3Enhancer::new(sr, 16_000, settings);
        let latency = e.latency_frames();
        for _ in 0..512 {
            let (l, r) = e.process_pre(0.1, -0.1);
            let _ = e.process_post(l, r);
        }
        let mut total = 0usize;
        let mut buf = vec![0.0f64; 8];
        loop {
            let n = e.drain_tail_into(&mut buf, 4);
            if n == 0 {
                break;
            }
            total += n;
            for i in 0..n {
                assert!(buf[i * 2].is_finite());
            }
        }
        assert_eq!(total, latency);
        assert!(!e.has_tail());
    }

    #[test]
    fn mp3_air_adds_above_cutoff_only_when_room() {
        let sr = 48_000usize;
        let cutoff = 12_000u32;
        let settings = Mp3EnhanceSettings {
            enabled: true,
            master_mix: 1.0,
            softness: 0.0,
            air: 1.0,
            drive: 0.8,
            ..Mp3EnhanceSettings::default()
        };
        let mut e = Mp3Enhancer::new(sr as u32, cutoff, settings);
        assert!(e.is_active());
        // Source tone sits inside the Air band (0.5*cutoff .. 0.95*cutoff).
        let inp = tone(sr as f64, 10_000.0, 0.45, 16_384);
        let mut out = vec![0.0f64; inp.len()];
        for (i, &x) in inp.iter().enumerate() {
            let (l, _) = e.process_pre(x, x);
            out[i] = l;
        }
        let tail = inp.len() / 4;
        let dry_hi = band_energy(&inp[tail..], sr as f64, 12_500.0, 22_000.0);
        let wet_hi = band_energy(&out[tail..], sr as f64, 12_500.0, 22_000.0);
        assert!(
            wet_hi > dry_hi * 8.0 + 1e-8,
            "air should add energy above cutoff: dry={dry_hi} wet={wet_hi}"
        );
        // 2x oversampling + half-band FIR must not fold aliases into 2-8 kHz.
        let dry_mid = band_energy(&inp[tail..], sr as f64, 2_000.0, 8_000.0);
        let wet_mid = band_energy(&out[tail..], sr as f64, 2_000.0, 8_000.0);
        assert!(
            wet_mid <= dry_mid + 1e-7,
            "aliases leaked into 2-8 kHz: dry={dry_mid} wet={wet_mid}"
        );
        // Energy below the source band should stay essentially dry.
        let dry_low = band_energy(&inp[tail..], sr as f64, 200.0, 4_000.0);
        let wet_low = band_energy(&out[tail..], sr as f64, 200.0, 4_000.0);
        assert!(
            (wet_low - dry_low).abs() <= dry_low * 0.02 + 1e-8,
            "low band must not be boosted: dry={dry_low} wet={wet_low}"
        );

        // When cutoff has no room, Air is bypassed exactly.
        let sr = 44_100u32;
        let mut e2 = Mp3Enhancer::new(
            sr,
            20_000,
            Mp3EnhanceSettings {
                enabled: true,
                master_mix: 1.0,
                softness: 0.0,
                air: 1.0,
                ..Mp3EnhanceSettings::default()
            },
        );
        assert!(!e2.is_active());
        for &x in &inp[..100] {
            assert_eq!(e2.process_pre(x, x), (x, x));
        }
    }

    #[test]
    fn mp3_deharsh_attenuates_high_band_without_touching_low() {
        let sr = 48_000u32;
        let settings = Mp3EnhanceSettings {
            enabled: true,
            master_mix: 1.0,
            softness: 1.0,
            air: 0.0,
            ..Mp3EnhanceSettings::default()
        };
        let mut e = Mp3Enhancer::new(sr, 16_000, settings);
        let n = 16_384usize;
        let lo = tone(sr as f64, 1_000.0, 0.2, n);
        let hi = tone(sr as f64, 8_000.0, 0.7, n);
        let mut lo_out = vec![0.0f64; n];
        for i in 0..n {
            let (l, _) = e.process_pre(lo[i], lo[i]);
            lo_out[i] = l;
        }
        let mut low_change = 0.0f64;
        for i in n / 4..n {
            low_change += (lo_out[i] - lo[i]).abs();
        }
        assert!(
            low_change / (n as f64 * 0.75) < 0.03,
            "low band changed too much: {low_change}"
        );
        // High-frequency overload must be attenuated, never boosted.
        let mut high_in = 0.0f64;
        let mut high_out = 0.0f64;
        for i in 0..n {
            let (l, _) = e.process_pre(hi[i], hi[i]);
            assert!(l.is_finite());
            if i >= n / 4 {
                high_in += hi[i] * hi[i];
                high_out += l * l;
            }
        }
        assert!(
            high_out < high_in * 0.98,
            "high band should be attenuated: in={high_in} out={high_out}"
        );
        // softness=0 bypasses the split exactly when Air is also off.
        let mut bypass = Mp3Enhancer::new(
            sr,
            16_000,
            Mp3EnhanceSettings {
                enabled: true,
                master_mix: 1.0,
                softness: 0.0,
                air: 0.0,
                ..Mp3EnhanceSettings::default()
            },
        );
        assert!(!bypass.is_active());
        for i in 0..128 {
            let x = hi[i];
            assert_eq!(bypass.process_pre(x, x), (x, x));
        }
    }

    #[test]
    fn mp3_parameter_smoothing_no_step() {
        let sr = 48_000u32;
        let mut e = Mp3Enhancer::new(
            sr,
            16_000,
            Mp3EnhanceSettings {
                enabled: true,
                master_mix: 0.5,
                air: 0.1,
                softness: 0.1,
                drive: 0.1,
                ..Mp3EnhanceSettings::default()
            },
        );
        let n = 12_000usize;
        let inp = tone(sr as f64, 1_000.0, 0.2, n);
        let mut max_step = 0.0f64;
        let mut prev: Option<f64> = None;
        for (i, &x) in inp.iter().enumerate() {
            if i == 2_000 {
                e.set_settings(
                    Mp3EnhanceSettings {
                        enabled: true,
                        master_mix: 0.8,
                        air: 1.0,
                        softness: 1.0,
                        drive: 1.0,
                        ..Mp3EnhanceSettings::default()
                    },
                    12_000,
                );
            }
            let (l, _) = e.process_pre(x, x);
            if let Some(p) = prev {
                max_step = max_step.max((l - p).abs());
            }
            prev = Some(l);
        }
        // A 1 kHz 0.2 sine naturally steps by <= 0.052; smoothing must not
        // introduce a discontinuity much larger than that.
        assert!(
            max_step < 0.12,
            "step after live setting change: {max_step}"
        );
    }

    #[test]
    fn mp3_live_disable_and_zero_stages_return_exact_bypass() {
        let sr = 48_000;
        let mut e = Mp3Enhancer::new(sr, 16_000, Mp3EnhanceSettings::soft());
        assert!(e.is_active());
        for i in 0..2000 {
            let x = (2.0 * PI * 8000.0 * i as f64 / sr as f64).sin() * 0.5;
            let (l, r) = e.process_pre(x, x);
            let (l, r) = e.process_post(l, r);
            assert!(l.is_finite() && r.is_finite());
        }
        // Turning the switch off bypasses exactly; pending limiter frames stay
        // available for SourcePlayer to drain at the transition.
        e.set_settings(Mp3EnhanceSettings::default(), 16_000);
        assert!(!e.is_active());
        assert!(e.has_tail());
        for (l, r) in [(0.25, -0.5), (0.7, 0.1)] {
            assert_eq!(e.process_pre(l, r), (l, r));
            assert_eq!(e.process_post(l, r), (l, r));
        }
        let mut pending = Vec::new();
        e.flush_tail(&mut pending);
        assert!(!pending.is_empty());
        assert!(!e.has_tail());
        // Enabled but with both tonal stages at zero is also exact bypass.
        let mut zero = Mp3EnhanceSettings::soft();
        zero.softness = 0.0;
        zero.air = 0.0;
        e.set_settings(zero, 16_000);
        assert!(!e.is_active());
        for (l, r) in [(0.3, -0.2), (-0.8, 0.4)] {
            assert_eq!(e.process_pre(l, r), (l, r));
            assert_eq!(e.process_post(l, r), (l, r));
        }
        // Manual cutoff changes while active stay finite and keep the limiter.
        let mut manual = Mp3EnhanceSettings::medium();
        manual.cutoff_hz = Some(12_000);
        e.set_settings(manual, 12_000);
        assert!(e.is_active());
        e.reset();
        for i in 0..1000 {
            let x = (2.0 * PI * 9000.0 * i as f64 / sr as f64).sin() * 0.25;
            let (l, r) = e.process_pre(x, x);
            let (l, r) = e.process_post(l, r);
            assert!(l.is_finite() && r.is_finite());
        }
    }

    #[test]
    fn mp3_deharsh_works_at_8k_and_11k_sample_rates() {
        for sr in [8_000u32, 11_025] {
            let settings = Mp3EnhanceSettings {
                enabled: true,
                master_mix: 1.0,
                softness: 1.0,
                air: 0.0,
                ..Mp3EnhanceSettings::default()
            };
            let mut e = Mp3Enhancer::new(sr, 16_000, settings);
            assert!(e.is_active(), "De-Harsh must stay active at {sr} Hz");
            let n = 8192usize;
            let hi = tone(
                sr as f64,
                if sr == 8_000 { 3_500.0 } else { 4_500.0 },
                0.7,
                n,
            );
            let mut hi_in = 0.0f64;
            let mut hi_out = 0.0f64;
            for (i, &x) in hi.iter().enumerate() {
                let (l, _) = e.process_pre(x, x);
                assert!(l.is_finite(), "non-finite at {sr} Hz sample {i}");
                if i >= n / 2 {
                    hi_in += x * x;
                    hi_out += l * l;
                }
            }
            assert!(
                hi_out < hi_in * 0.995,
                "De-Harsh should attenuate harsh highs at {sr} Hz: in={hi_in} out={hi_out}"
            );
        }
    }

    #[test]
    fn mp3_air_cutoff_crossing_fades_with_finite_state() {
        let sr = 44_100u32;
        let mut settings = Mp3EnhanceSettings::medium();
        settings.softness = 0.2;
        let mut e = Mp3Enhancer::new(sr, 15_000, settings);
        let inp = tone(sr as f64, 10_000.0, 0.4, 6000);
        for &x in &inp[..3000] {
            let (l, r) = e.process_pre(x, x);
            let (l, r) = e.process_post(l, r);
            assert!(l.is_finite() && r.is_finite());
        }
        // Cross above 0.42 * sr (18.522 kHz): Air fades out while the chain
        // remains active through De-Harsh.
        let mut high = settings;
        high.cutoff_hz = Some(19_500);
        e.set_settings(high, 19_500);
        for (i, &x) in inp[3000..4500].iter().enumerate() {
            let (l, r) = e.process_pre(x, x);
            let (l, r) = e.process_post(l, r);
            assert!(l.is_finite() && r.is_finite(), "step {i}");
        }
        // Crossing back must use clean Air filter state and stay finite.
        e.set_settings(settings, 15_000);
        for &x in &inp[4500..] {
            let (l, r) = e.process_pre(x, x);
            let (l, r) = e.process_post(l, r);
            assert!(l.is_finite() && r.is_finite());
        }
    }

    #[test]
    fn mp3_reset_clears_tail_and_previous_cutoff() {
        let sr = 48_000u32;
        let settings = Mp3EnhanceSettings {
            enabled: true,
            master_mix: 0.8,
            softness: 0.5,
            air: 0.5,
            drive: 0.5,
            ..Mp3EnhanceSettings::default()
        };
        let mut e = Mp3Enhancer::new(sr, 16_000, settings);
        for i in 0..2048 {
            let x = (i as f64 * 0.01).sin() * 0.7;
            let (l, r) = e.process_pre(x, x);
            let _ = e.process_post(l, r);
        }
        assert!(e.has_tail());
        e.reset();
        assert!(!e.has_tail());
        let mut tail = Vec::new();
        e.flush_tail(&mut tail);
        assert!(tail.is_empty());
        // A new cutoff applies immediately after reset.
        let mut s = settings;
        s.air = 0.0;
        e.set_settings(s, 12_000);
        e.reset();
        assert!(e.is_active());
        e.set_settings(settings, 12_000);
        e.reset();
        let mut out = Vec::new();
        for _ in 0..32 {
            let (l, r) = e.process_pre(0.1, -0.1);
            let _ = e.process_post(l, r);
            out.push((l, r));
        }
        assert!(out.iter().all(|(l, r)| l.is_finite() && r.is_finite()));
    }
}
