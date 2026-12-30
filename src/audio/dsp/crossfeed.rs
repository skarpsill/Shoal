//! Lightweight headphone crossfeed (delayed, low-passed opposite channel).
//!
//! Presets follow the usual subtle/standard/pronounced family: a short
//! inter-aural delay and reduced high-frequency crossfeed reduce hard-panned
//! stereo fatigue while keeping the centre image intact.

use crate::audio::types::CrossfeedPreset;

pub(crate) struct Crossfeed {
    enabled: bool,
    delay: usize,
    mix: f64,
    lp_coeff: f64,
    ring_l: Vec<f64>,
    ring_r: Vec<f64>,
    pos: usize,
    lp_l: f64,
    lp_r: f64,
}

impl Crossfeed {
    pub(crate) fn new(sample_rate: u32) -> Self {
        let mut cf = Self {
            enabled: false,
            delay: 0,
            mix: 0.0,
            lp_coeff: 0.0,
            ring_l: Vec::new(),
            ring_r: Vec::new(),
            pos: 0,
            lp_l: 0.0,
            lp_r: 0.0,
        };
        cf.configure(sample_rate, false, CrossfeedPreset::Standard);
        cf
    }

    pub(crate) fn configure(&mut self, sample_rate: u32, enabled: bool, preset: CrossfeedPreset) {
        let sr = sample_rate.max(1) as f64;
        let (delay_ms, cutoff, mix) = preset.params();
        let needed = ((delay_ms as f64 / 1000.0 * sr).round() as usize).max(1);
        let changed = self.enabled != enabled
            || self.delay != needed
            || (self.mix - mix as f64).abs() > 1e-6
            || self.ring_l.len() != needed;
        self.enabled = enabled;
        self.delay = needed;
        self.mix = mix as f64;
        self.lp_coeff = 1.0 - (-2.0 * std::f64::consts::PI * cutoff as f64 / sr).exp();
        if changed || self.ring_l.len() != needed {
            self.ring_l = vec![0.0; needed];
            self.ring_r = vec![0.0; needed];
            self.pos = 0;
            self.lp_l = 0.0;
            self.lp_r = 0.0;
        }
    }

    pub(crate) fn reset(&mut self) {
        self.ring_l.fill(0.0);
        self.ring_r.fill(0.0);
        self.pos = 0;
        self.lp_l = 0.0;
        self.lp_r = 0.0;
    }

    #[inline]
    pub(crate) fn is_active(&self) -> bool {
        self.enabled && self.mix > 0.0
    }

    pub(crate) fn process(&mut self, l: f64, r: f64) -> (f64, f64) {
        if !self.is_active() {
            return (l, r);
        }
        let delayed_l = self.ring_l[self.pos];
        let delayed_r = self.ring_r[self.pos];
        self.ring_l[self.pos] = l;
        self.ring_r[self.pos] = r;
        self.pos += 1;
        if self.pos >= self.delay {
            self.pos = 0;
        }
        self.lp_l += self.lp_coeff * (delayed_l - self.lp_l);
        self.lp_r += self.lp_coeff * (delayed_r - self.lp_r);
        let direct = 1.0 - self.mix;
        (
            l * direct + self.lp_r * self.mix,
            r * direct + self.lp_l * self.mix,
        )
    }
}
