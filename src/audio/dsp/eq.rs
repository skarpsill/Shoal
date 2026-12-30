//! Graphic 15-band EQ + parametric EQ engine (shared, superposed filter chain).
//!
//! Both equalizers run on the same sample stream when enabled: their filter
//! sections are cascaded (dB responses add, i.e. superposition of the two
//! curves). Preamp and automatic headroom are applied before the filters.
//! All arithmetic is f64; filter state is reset on every update/seek.

use std::f32::consts::PI;
use std::f64::consts::PI as PI64;

use crate::audio::types::{
    AudioSettings, EqSettings, PeqBand, PeqChannel, PeqFilterKind, EQ_BANDS, EQ_BAND_COUNT,
};

/// 2/3-octave bandwidth, matching the ISO spacing of the 15 graphic bands.
const EQ_Q: f64 = 2.15;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BiquadCoeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl BiquadCoeffs {
    pub(crate) fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }

    fn is_identity(&self) -> bool {
        (self.b0 - 1.0).abs() < 1e-12
            && self.b1.abs() < 1e-12
            && self.b2.abs() < 1e-12
            && self.a1.abs() < 1e-12
            && self.a2.abs() < 1e-12
    }

    fn valid_freq(sample_rate: f64, freq: f64) -> bool {
        sample_rate > 0.0 && freq.is_finite() && freq > 0.0 && freq < sample_rate * 0.45
    }

    pub(crate) fn peaking(sample_rate: f32, freq: f32, gain_db: f32, q: f32) -> Self {
        let (sr, f) = (sample_rate as f64, freq as f64);
        if !Self::valid_freq(sr, f)
            || !gain_db.is_finite()
            || gain_db.abs() <= 0.05
            || !q.is_finite()
            || q <= 0.0
        {
            return Self::identity();
        }
        let a = 10f64.powf(gain_db as f64 / 40.0);
        let w0 = 2.0 * PI64 * f / sr;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let alpha = sin_w0 / (2.0 * q.max(0.1) as f64);
        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;
        if !a0.is_finite() || a0.abs() < 1e-12 {
            return Self::identity();
        }
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    pub(crate) fn low_shelf(sample_rate: f32, freq: f32, gain_db: f32, q: f32) -> Self {
        let (sr, f) = (sample_rate as f64, freq as f64);
        if !Self::valid_freq(sr, f)
            || !gain_db.is_finite()
            || gain_db.abs() <= 0.05
            || !q.is_finite()
            || q <= 0.0
        {
            return Self::identity();
        }
        let a = 10f64.powf(gain_db as f64 / 40.0);
        let w0 = 2.0 * PI64 * f / sr;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let alpha = sin_w0 / (2.0 * q.max(0.1) as f64);
        let sqrt_a = a.sqrt();
        let two_sqrt_a_alpha = 2.0 * sqrt_a * alpha;
        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
        if !a0.is_finite() || a0.abs() < 1e-12 {
            return Self::identity();
        }
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    pub(crate) fn high_shelf(sample_rate: f32, freq: f32, gain_db: f32, q: f32) -> Self {
        let (sr, f) = (sample_rate as f64, freq as f64);
        if !Self::valid_freq(sr, f)
            || !gain_db.is_finite()
            || gain_db.abs() <= 0.05
            || !q.is_finite()
            || q <= 0.0
        {
            return Self::identity();
        }
        let a = 10f64.powf(gain_db as f64 / 40.0);
        let w0 = 2.0 * PI64 * f / sr;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let alpha = sin_w0 / (2.0 * q.max(0.1) as f64);
        let sqrt_a = a.sqrt();
        let two_sqrt_a_alpha = 2.0 * sqrt_a * alpha;
        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
        if !a0.is_finite() || a0.abs() < 1e-12 {
            return Self::identity();
        }
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    pub(crate) fn high_pass(sample_rate: f32, freq: f32, q: f32) -> Self {
        let (sr, f) = (sample_rate as f64, freq as f64);
        if !Self::valid_freq(sr, f) || !q.is_finite() || q <= 0.0 {
            return Self::identity();
        }
        let w0 = 2.0 * PI64 * f / sr;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let alpha = sin_w0 / (2.0 * q.max(0.1) as f64);
        let a0 = 1.0 + alpha;
        if !a0.is_finite() || a0.abs() < 1e-12 {
            return Self::identity();
        }
        Self {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: -(1.0 + cos_w0) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: -2.0 * cos_w0 / a0,
            a2: (1.0 - alpha) / a0,
        }
    }

    pub(crate) fn low_pass(sample_rate: f32, freq: f32, q: f32) -> Self {
        let (sr, f) = (sample_rate as f64, freq as f64);
        if !Self::valid_freq(sr, f) || !q.is_finite() || q <= 0.0 {
            return Self::identity();
        }
        let w0 = 2.0 * PI64 * f / sr;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let alpha = sin_w0 / (2.0 * q.max(0.1) as f64);
        let a0 = 1.0 + alpha;
        if !a0.is_finite() || a0.abs() < 1e-12 {
            return Self::identity();
        }
        Self {
            b0: ((1.0 - cos_w0) * 0.5) / a0,
            b1: (1.0 - cos_w0) / a0,
            b2: ((1.0 - cos_w0) * 0.5) / a0,
            a1: -2.0 * cos_w0 / a0,
            a2: (1.0 - alpha) / a0,
        }
    }

    fn first_order_high_pass(sample_rate: f32, freq: f32) -> Self {
        let (sr, f) = (sample_rate as f64, freq as f64);
        if !Self::valid_freq(sr, f) {
            return Self::identity();
        }
        let k = (PI64 * f / sr).tan();
        let a0 = 1.0 + k;
        Self {
            b0: k / a0,
            b1: -k / a0,
            b2: 0.0,
            a1: (k - 1.0) / a0,
            a2: 0.0,
        }
    }

    fn first_order_low_pass(sample_rate: f32, freq: f32) -> Self {
        let (sr, f) = (sample_rate as f64, freq as f64);
        if !Self::valid_freq(sr, f) {
            return Self::identity();
        }
        let k = (PI64 * f / sr).tan();
        let a0 = 1.0 + k;
        Self {
            b0: 1.0 / a0,
            b1: 1.0 / a0,
            b2: 0.0,
            a1: (k - 1.0) / a0,
            a2: 0.0,
        }
    }

    #[inline]
    pub(crate) fn process(&self, state: &mut [f64; 2], x: f64) -> f64 {
        let y = self.b0 * x + state[0];
        let s1 = self.b1 * x - self.a1 * y + state[1];
        let s2 = self.b2 * x - self.a2 * y;
        if y.is_finite() && s1.is_finite() && s2.is_finite() {
            state[0] = s1;
            state[1] = s2;
            y
        } else {
            *state = [0.0; 2];
            0.0
        }
    }

    fn response_at(&self, sample_rate: f64, freq: f64) -> (f64, f64) {
        // Returns (real, imag) of H(e^{jw}).
        let w = 2.0 * PI64 * freq / sample_rate;
        let (sin_w, cos_w) = w.sin_cos();
        let cos2 = 2.0 * cos_w * cos_w - 1.0;
        let sin2 = 2.0 * sin_w * cos_w;
        let nr = self.b0 + self.b1 * cos_w + self.b2 * cos2;
        let ni = -self.b1 * sin_w - self.b2 * sin2;
        let dr = 1.0 + self.a1 * cos_w + self.a2 * cos2;
        let di = -self.a1 * sin_w - self.a2 * sin2;
        let denom = dr * dr + di * di;
        if denom.abs() < 1e-24 {
            return (1.0, 0.0);
        }
        // (nr + i ni) / (dr + i di)
        ((nr * dr + ni * di) / denom, (ni * dr - nr * di) / denom)
    }
}

/// Sections generated by one PEQ band (Butterworth filters can produce
/// multiple second-/first-order sections).
struct PeqSection {
    coeffs: BiquadCoeffs,
    channel: PeqChannel,
    state_l: [f64; 2],
    state_r: [f64; 2],
}

fn peq_band_sections(band: &PeqBand, sample_rate: f32) -> Vec<BiquadCoeffs> {
    if !band.enabled {
        return Vec::new();
    }
    let sr = sample_rate.max(1.0);
    let freq = band.freq_hz;
    if !freq.is_finite() || freq <= 0.0 || freq >= sr as f32 * 0.45 {
        return Vec::new();
    }
    match band.kind {
        PeqFilterKind::Peaking => {
            let c = BiquadCoeffs::peaking(sr, freq, band.gain_db, band.q);
            if c.is_identity() {
                Vec::new()
            } else {
                vec![c]
            }
        }
        PeqFilterKind::LowShelf => {
            let c = BiquadCoeffs::low_shelf(sr, freq, band.gain_db, band.q);
            if c.is_identity() {
                Vec::new()
            } else {
                vec![c]
            }
        }
        PeqFilterKind::HighShelf => {
            let c = BiquadCoeffs::high_shelf(sr, freq, band.gain_db, band.q);
            if c.is_identity() {
                Vec::new()
            } else {
                vec![c]
            }
        }
        PeqFilterKind::HighPass | PeqFilterKind::LowPass => {
            let order = ((band.slope_db_oct as usize + 3) / 6).clamp(1, 8);
            let mut out = Vec::new();
            let mut remaining = order;
            if remaining % 2 == 1 {
                let c = if band.kind == PeqFilterKind::HighPass {
                    BiquadCoeffs::first_order_high_pass(sr, freq)
                } else {
                    BiquadCoeffs::first_order_low_pass(sr, freq)
                };
                if !c.is_identity() {
                    out.push(c);
                }
                remaining -= 1;
            }
            let sections = remaining / 2;
            for k in 1..=sections {
                let angle = PI64 * (2 * k - 1) as f64 / (2.0 * order as f64);
                let q = 1.0 / (2.0 * angle.sin());
                let c = if band.kind == PeqFilterKind::HighPass {
                    BiquadCoeffs::high_pass(sr, freq, q as f32)
                } else {
                    BiquadCoeffs::low_pass(sr, freq, q as f32)
                };
                if !c.is_identity() {
                    out.push(c);
                }
            }
            out
        }
    }
}

/// Shared equalizer engine: graphic 15-band EQ + parametric EQ + preamp.
pub(crate) struct EqProcessor {
    sample_rate: u32,
    active: bool,
    graphic_active: bool,
    peq_active: bool,
    preamp_gain: f64,
    preamp_db: f64,
    graphic_coeffs: [BiquadCoeffs; EQ_BAND_COUNT],
    graphic_l: [[f64; 2]; EQ_BAND_COUNT],
    graphic_r: [[f64; 2]; EQ_BAND_COUNT],
    peq_sections: Vec<PeqSection>,
}

impl EqProcessor {
    pub(crate) fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(1);
        Self {
            sample_rate: sr,
            active: false,
            graphic_active: false,
            peq_active: false,
            preamp_gain: 1.0,
            preamp_db: 0.0,
            graphic_coeffs: [BiquadCoeffs::identity(); EQ_BAND_COUNT],
            graphic_l: [[0.0; 2]; EQ_BAND_COUNT],
            graphic_r: [[0.0; 2]; EQ_BAND_COUNT],
            peq_sections: Vec::new(),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.graphic_l = [[0.0; 2]; EQ_BAND_COUNT];
        self.graphic_r = [[0.0; 2]; EQ_BAND_COUNT];
        for section in &mut self.peq_sections {
            section.state_l = [0.0; 2];
            section.state_r = [0.0; 2];
        }
    }

    /// Legacy graphic-only update used by existing tests and helpers.
    pub(crate) fn update(&mut self, settings: EqSettings, sample_rate: u32) {
        let mut audio = AudioSettings::default();
        audio.eq = settings;
        self.update_settings(&audio, sample_rate);
    }

    /// Rebuild the shared EQ engine from graphic EQ + parametric EQ + preamp.
    pub(crate) fn update_settings(&mut self, settings: &AudioSettings, sample_rate: u32) {
        let sr = sample_rate.max(1);
        self.sample_rate = sr;
        let sr_f32 = sr as f32;
        let sr_f64 = sr as f64;

        self.graphic_active = settings.eq.enabled && settings.eq.is_active();
        for i in 0..EQ_BAND_COUNT {
            let gain = if settings.eq.enabled {
                settings.eq.gains_db[i].clamp(-12.0, 12.0)
            } else {
                0.0
            };
            self.graphic_coeffs[i] = BiquadCoeffs::peaking(sr_f32, EQ_BANDS[i], gain, EQ_Q as f32);
        }

        self.peq_active = settings.peq.is_active();
        self.peq_sections.clear();
        if self.peq_active {
            for band in &settings.peq.bands {
                if !band.enabled {
                    continue;
                }
                for coeffs in peq_band_sections(band, sr_f32) {
                    self.peq_sections.push(PeqSection {
                        coeffs,
                        channel: band.channel,
                        state_l: [0.0; 2],
                        state_r: [0.0; 2],
                    });
                }
            }
        }
        if self.peq_sections.is_empty() {
            self.peq_active = false;
        }

        let mut preamp_db = if settings.preamp_db.is_finite() {
            settings.preamp_db.clamp(-36.0, 12.0) as f64
        } else {
            0.0
        };
        if settings.auto_headroom {
            let max_boost = self.max_positive_response_db(sr_f64);
            preamp_db = (-max_boost).clamp(-36.0, 0.0);
        }
        self.preamp_db = preamp_db;
        self.preamp_gain = 10f64.powf(preamp_db / 20.0);
        let preamp_active = self.preamp_gain.is_finite() && (self.preamp_gain - 1.0).abs() > 1e-6;
        self.active = self.graphic_active || self.peq_active || preamp_active;
        self.reset();
    }

    fn max_positive_response_db(&self, sample_rate: f64) -> f64 {
        // Evaluate the summed decibel response of both engines on a log grid.
        let mut max_db = 0.0f64;
        if !self.graphic_active && !self.peq_active {
            return 0.0;
        }
        let nyquist = sample_rate * 0.49;
        let lo = 16.0f64;
        let hi = nyquist.min(24000.0).max(lo * 1.01);
        let steps = 180usize;
        for step in 0..=steps {
            let f = lo * (hi / lo).powf(step as f64 / steps as f64);
            let mut resp = (1.0f64, 0.0f64);
            if self.graphic_active {
                for coeffs in &self.graphic_coeffs {
                    if coeffs.is_identity() {
                        continue;
                    }
                    let (r, i) = coeffs.response_at(sample_rate, f);
                    let (nr, ni) = (resp.0 * r - resp.1 * i, resp.0 * i + resp.1 * r);
                    resp = (nr, ni);
                }
            }
            if self.peq_active {
                for section in &self.peq_sections {
                    if section.coeffs.is_identity() {
                        continue;
                    }
                    let (r, i) = section.coeffs.response_at(sample_rate, f);
                    let (nr, ni) = (resp.0 * r - resp.1 * i, resp.0 * i + resp.1 * r);
                    resp = (nr, ni);
                }
            }
            let mag_sq = resp.0 * resp.0 + resp.1 * resp.1;
            if mag_sq > 0.0 {
                max_db = max_db.max(10.0 * mag_sq.log10());
            }
        }
        max_db.max(0.0)
    }

    #[inline]
    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    #[inline]
    pub(crate) fn preamp_db(&self) -> f64 {
        self.preamp_db
    }

    #[inline]
    pub(crate) fn graphic_active(&self) -> bool {
        self.graphic_active
    }

    #[inline]
    pub(crate) fn peq_active(&self) -> bool {
        self.peq_active
    }

    pub(crate) fn process_stereo_f64(&mut self, l: f64, r: f64) -> (f64, f64) {
        if !self.active {
            return (l, r);
        }
        let mut yl = l * self.preamp_gain;
        let mut yr = r * self.preamp_gain;
        if self.graphic_active {
            for i in 0..EQ_BAND_COUNT {
                let c = self.graphic_coeffs[i];
                if c.is_identity() {
                    continue;
                }
                yl = c.process(&mut self.graphic_l[i], yl);
                yr = c.process(&mut self.graphic_r[i], yr);
            }
        }
        if self.peq_active {
            for section in &mut self.peq_sections {
                match section.channel {
                    PeqChannel::Both => {
                        yl = section.coeffs.process(&mut section.state_l, yl);
                        yr = section.coeffs.process(&mut section.state_r, yr);
                    }
                    PeqChannel::Left => {
                        yl = section.coeffs.process(&mut section.state_l, yl);
                    }
                    PeqChannel::Right => {
                        yr = section.coeffs.process(&mut section.state_r, yr);
                    }
                }
            }
        }
        (yl, yr)
    }

    pub(crate) fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        let (yl, yr) = self.process_stereo_f64(l as f64, r as f64);
        (yl as f32, yr as f32)
    }
}

// Keep PI import used for compatibility with older modules.
const _: f32 = PI;

/// Effective preamp (manual or auto-headroom) for display in settings UI.
pub(crate) fn effective_preamp_db(settings: &AudioSettings, sample_rate: u32) -> f64 {
    let mut proc = EqProcessor::new(sample_rate);
    proc.update_settings(settings, sample_rate);
    proc.preamp_db()
}
