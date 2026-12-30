//! Full stereo DSP chain in f64:
//! Volume Leveling → Preamp + Graphic/Parametric EQ → Channel controls →
//! Crossfeed → Loudness compensation → Volume → Clip Protection / limiter.

use crate::audio::dsp::crossfeed::Crossfeed;
use crate::audio::dsp::eq::{BiquadCoeffs, EqProcessor};
use crate::audio::types::{AudioSettings, ChannelSettings, EqSettings, PeqSettings};

pub(crate) struct DspChain {
    sample_rate: u32,
    eq: EqProcessor,
    channel: ChannelSettings,
    crossfeed: Crossfeed,
    loudness_enabled: bool,
    loudness_l: [BiquadCoeffs; 2],
    loudness_h: [BiquadCoeffs; 2],
    loudness_l_state: [[f64; 2]; 2],
    loudness_h_state: [[f64; 2]; 2],
    loudness_volume_db: f64,
    leveling_gain: f64,
    clip_protection: bool,
    limiter_gain: f64,
    release_coeff: f64,
    block_peak_l: f64,
    block_peak_r: f64,
    clip_event: bool,
    clip_latched: bool,
    bypass: bool,
    last_eq: EqSettings,
    last_peq: PeqSettings,
    last_preamp_db: f32,
    last_auto_headroom: bool,
}

impl DspChain {
    pub(crate) fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(1);
        let mut chain = Self {
            sample_rate: sr,
            eq: EqProcessor::new(sr),
            channel: ChannelSettings::default(),
            crossfeed: Crossfeed::new(sr),
            loudness_enabled: false,
            loudness_l: [BiquadCoeffs::identity(); 2],
            loudness_h: [BiquadCoeffs::identity(); 2],
            loudness_l_state: [[0.0; 2]; 2],
            loudness_h_state: [[0.0; 2]; 2],
            loudness_volume_db: 0.0,
            leveling_gain: 1.0,
            clip_protection: true,
            limiter_gain: 1.0,
            release_coeff: 1.0 - (-1.0 / (0.12 * sr as f64)).exp(),
            block_peak_l: 0.0,
            block_peak_r: 0.0,
            clip_event: false,
            clip_latched: false,
            bypass: true,
            last_eq: EqSettings::default(),
            last_peq: PeqSettings::default(),
            last_preamp_db: 0.0,
            last_auto_headroom: false,
        };
        let settings = AudioSettings::default();
        chain.update(&settings, sr);
        chain
    }

    pub(crate) fn update(&mut self, settings: &AudioSettings, sample_rate: u32) {
        let sr = sample_rate.max(1);
        let eq_changed = self.sample_rate != sr
            || self.last_eq != settings.eq
            || self.last_peq != settings.peq
            || (self.last_preamp_db - settings.preamp_db).abs() > 1e-6
            || self.last_auto_headroom != settings.auto_headroom;
        self.sample_rate = sr;
        if eq_changed {
            self.eq.update_settings(settings, sr);
            self.last_eq = settings.eq;
            self.last_peq = settings.peq.clone();
            self.last_preamp_db = settings.preamp_db;
            self.last_auto_headroom = settings.auto_headroom;
        }
        self.channel = settings.channel.clone();
        self.crossfeed
            .configure(sr, settings.crossfeed.enabled, settings.crossfeed.preset);
        if self.loudness_enabled != settings.volume.loudness {
            self.loudness_enabled = settings.volume.loudness;
            self.loudness_volume_db = f64::NAN;
            self.loudness_l_state = [[0.0; 2]; 2];
            self.loudness_h_state = [[0.0; 2]; 2];
        }
        self.clip_protection = settings.volume.clip_protection;
        self.release_coeff = 1.0 - (-1.0 / (0.12 * sr as f64)).exp();
        self.bypass = !self.eq.is_active()
            && !self.channel.is_active()
            && !self.crossfeed.is_active()
            && !self.loudness_enabled
            && (self.leveling_gain - 1.0).abs() <= 1e-9;
    }

    pub(crate) fn reset(&mut self) {
        self.eq.reset();
        self.crossfeed.reset();
        self.loudness_l_state = [[0.0; 2]; 2];
        self.loudness_h_state = [[0.0; 2]; 2];
        self.loudness_volume_db = f64::NAN;
        self.limiter_gain = 1.0;
        self.block_peak_l = 0.0;
        self.block_peak_r = 0.0;
        self.clip_event = false;
    }

    pub(crate) fn set_leveling_gain_db(&mut self, gain_db: f64) {
        self.leveling_gain = if gain_db.is_finite() {
            10f64.powf(gain_db.clamp(-36.0, 24.0) / 20.0)
        } else {
            1.0
        };
        self.bypass = !self.eq.is_active()
            && !self.channel.is_active()
            && !self.crossfeed.is_active()
            && !self.loudness_enabled
            && (self.leveling_gain - 1.0).abs() <= 1e-9;
    }

    #[inline]
    pub(crate) fn is_bypass(&self) -> bool {
        self.bypass
    }

    pub(crate) fn reset_block_stats(&mut self) {
        self.block_peak_l = 0.0;
        self.block_peak_r = 0.0;
        self.clip_event = false;
    }

    pub(crate) fn block_peak(&self) -> (f64, f64, bool) {
        (self.block_peak_l, self.block_peak_r, self.clip_event)
    }

    pub(crate) fn clip_latched(&self) -> bool {
        self.clip_latched
    }

    pub(crate) fn clear_clip(&mut self) {
        self.clip_latched = false;
    }

    fn update_loudness(&mut self, volume_db: f64) {
        if !self.loudness_enabled {
            return;
        }
        if (volume_db - self.loudness_volume_db).abs() < 0.05 {
            return;
        }
        self.loudness_volume_db = volume_db;
        let amount = ((-volume_db) / 30.0).clamp(0.0, 1.0);
        let bass_gain = (6.0 * amount) as f32;
        let treble_gain = (3.0 * amount) as f32;
        for c in 0..2 {
            self.loudness_l[c] =
                BiquadCoeffs::low_shelf(self.sample_rate as f32, 120.0, bass_gain, 0.7);
            self.loudness_h[c] =
                BiquadCoeffs::high_shelf(self.sample_rate as f32, 9000.0, treble_gain, 0.7);
        }
        self.loudness_l_state = [[0.0; 2]; 2];
        self.loudness_h_state = [[0.0; 2]; 2];
        self.bypass = false;
    }

    /// Runs the heavy DSP chain without final output gain, limiter or clamp.
    /// Used by the background PCM renderer; the audio callback applies the
    /// low-latency output stage.
    pub(crate) fn process_dsp(&mut self, l: f64, r: f64, volume_db: f64) -> (f64, f64) {
        let mut yl = l;
        let mut yr = r;

        if (self.leveling_gain - 1.0).abs() > 1e-12 {
            yl *= self.leveling_gain;
            yr *= self.leveling_gain;
        }
        if self.eq.is_active() {
            let (el, er) = self.eq.process_stereo_f64(yl, yr);
            yl = el;
            yr = er;
        }
        if self.channel.is_active() {
            if self.channel.mono {
                let m = 0.5 * (yl + yr);
                yl = m;
                yr = m;
            }
            if self.channel.invert_left {
                yl = -yl;
            }
            if self.channel.invert_right {
                yr = -yr;
            }
            let b = self.channel.balance.clamp(-1.0, 1.0) as f64;
            if b.abs() > 0.001 {
                yl *= (1.0 - b).clamp(0.0, 1.0);
                yr *= (1.0 + b).clamp(0.0, 1.0);
            }
        }
        if self.crossfeed.is_active() {
            let (cl, cr) = self.crossfeed.process(yl, yr);
            yl = cl;
            yr = cr;
        }
        if self.loudness_enabled {
            self.update_loudness(volume_db);
            if volume_db < -0.01 {
                yl = self.loudness_l[0].process(&mut self.loudness_l_state[0], yl);
                yr = self.loudness_l[1].process(&mut self.loudness_l_state[1], yr);
                yl = self.loudness_h[0].process(&mut self.loudness_h_state[0], yl);
                yr = self.loudness_h[1].process(&mut self.loudness_h_state[1], yr);
            }
        }

        if !yl.is_finite() {
            yl = 0.0;
        }
        if !yr.is_finite() {
            yr = 0.0;
        }
        (yl, yr)
    }

    /// Process one frame. `volume_linear` is the final output gain (0..1+)
    /// and `volume_db` is used only for loudness compensation.
    pub(crate) fn process(
        &mut self,
        l: f64,
        r: f64,
        volume_linear: f64,
        volume_db: f64,
    ) -> (f64, f64) {
        let (mut yl, mut yr) = self.process_dsp(l, r, volume_db);
        if (volume_linear - 1.0).abs() > 1e-12 {
            yl *= volume_linear;
            yr *= volume_linear;
        }

        let peak = yl.abs().max(yr.abs());
        if yl.abs() > self.block_peak_l {
            self.block_peak_l = yl.abs();
        }
        if yr.abs() > self.block_peak_r {
            self.block_peak_r = yr.abs();
        }
        if peak > 1.0 {
            self.clip_event = true;
            self.clip_latched = true;
        }

        if self.clip_protection {
            if peak > 1.0 {
                let target = 1.0 / peak;
                if target < self.limiter_gain {
                    self.limiter_gain = target;
                }
            } else {
                self.limiter_gain += (1.0 - self.limiter_gain) * self.release_coeff;
            }
            if self.limiter_gain < 1.0 {
                yl *= self.limiter_gain;
                yr *= self.limiter_gain;
            }
        }
        // Safety clamp: never send NaN/out-of-range samples to the device.
        (yl.clamp(-1.0, 1.0), yr.clamp(-1.0, 1.0))
    }
}
