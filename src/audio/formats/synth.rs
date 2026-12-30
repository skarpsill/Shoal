use std::f32::consts::{PI, TAU};

use super::RawSource;
use crate::model::Track;

const SYNTH_MASTER_GAIN: f32 = 0.72;
const SYNTH_ARP_AMP: f32 = 0.09;
const SYNTH_PAD_COUNT: usize = 4;
const SYNTH_ARP_NOTES: usize = 6;
const SYNTH_ARP_ORDER_LEN: usize = 12;
const SYNTH_CTRL_INTERVAL: f32 = 32.0;

pub(crate) struct SynthRawSource {
    sample_rate: u32,
    duration: f64,
    total_frames: u64,
    pub(crate) frame: u64,

    pad_phase: [f32; SYNTH_PAD_COUNT],
    pad_phase0: [f32; SYNTH_PAD_COUNT],
    pad_inc: [f32; SYNTH_PAD_COUNT],
    lfo_phase: [f32; SYNTH_PAD_COUNT],
    lfo_phase0: [f32; SYNTH_PAD_COUNT],
    lfo_inc: [f32; SYNTH_PAD_COUNT],
    lfo_floor: [f32; SYNTH_PAD_COUNT],
    pad_amp: [f32; SYNTH_PAD_COUNT],
    pad_base_pan: [f32; SYNTH_PAD_COUNT],
    pad_l: [f32; SYNTH_PAD_COUNT],
    pad_r: [f32; SYNTH_PAD_COUNT],

    bass_phase: f32,
    bass_phase0: f32,
    bass_inc: f32,
    bass_amp: f32,

    pan_phase: f32,
    pan_inc: f32,
    pan_value: f32,

    arp_notes: [f32; SYNTH_ARP_NOTES],
    arp_order: [usize; SYNTH_ARP_ORDER_LEN],
    arp_base_pan: [f32; SYNTH_ARP_ORDER_LEN],
    arp_step: u64,
    arp_elapsed: u64,
    arp_period_frames: u64,
    arp_release_frames: u64,
    arp_attack_frames: f32,
    arp_decay_factor: f32,
    arp_decay_inv: f32,
    arp_decay: f32,
    arp_phase: f32,
    arp_inc: f32,
    arp_gl: f32,
    arp_gr: f32,

    ctrl_countdown: u32,
}

fn synth_seed(title: &str, color_seed: u32, id: u64) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in title.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h ^= color_seed;
    h = h.wrapping_mul(0x0100_0193);
    h ^= id as u32;
    h = h.wrapping_mul(0x0100_0193);
    if h == 0 {
        h = 0x9e37_79b9;
    }
    h
}

fn xorshift32(state: &mut u32) -> u32 {
    let mut x = *state;
    if x == 0 {
        x = 0x9e37_79b9;
    }
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    x
}

fn rand01(state: &mut u32) -> f32 {
    (xorshift32(state) >> 8) as f32 / 16_777_216.0
}

impl SynthRawSource {
    pub(crate) fn new(track: &Track) -> Self {
        let sample_rate = if track.sample_rate > 0 {
            track.sample_rate
        } else {
            96000
        };
        let duration = if track.duration.is_finite() && track.duration > 0.0 {
            track.duration
        } else {
            180.0
        };
        Self::with_params(
            track.title.as_str(),
            track.color_seed,
            track.id,
            sample_rate,
            duration,
        )
    }

    pub(crate) fn with_params(
        title: &str,
        color_seed: u32,
        id: u64,
        sample_rate: u32,
        duration: f64,
    ) -> Self {
        let sr = if sample_rate > 0 { sample_rate } else { 96000 };
        let dur = if duration.is_finite() && duration > 0.0 {
            duration
        } else {
            180.0
        };
        let total_frames = ((dur * sr as f64).round() as u64).max(1);
        let sr_f = sr as f32;

        let seed = synth_seed(title, color_seed, id);
        let mut rng = seed;

        // Minor pentatonic scale degrees (semitones).
        const SCALE: [f32; 5] = [0.0, 3.0, 5.0, 7.0, 10.0];
        let root_deg = (xorshift32(&mut rng) as usize) % SCALE.len();
        let root = 110.0 * 2f32.powf(SCALE[root_deg] / 12.0);

        let mut s = SynthRawSource {
            sample_rate: sr,
            duration: dur,
            total_frames,
            frame: 0,
            pad_phase: [0.0; SYNTH_PAD_COUNT],
            pad_phase0: [0.0; SYNTH_PAD_COUNT],
            pad_inc: [0.0; SYNTH_PAD_COUNT],
            lfo_phase: [0.0; SYNTH_PAD_COUNT],
            lfo_phase0: [0.0; SYNTH_PAD_COUNT],
            lfo_inc: [0.0; SYNTH_PAD_COUNT],
            lfo_floor: [0.0; SYNTH_PAD_COUNT],
            pad_amp: [0.0; SYNTH_PAD_COUNT],
            pad_base_pan: [0.0; SYNTH_PAD_COUNT],
            pad_l: [0.0; SYNTH_PAD_COUNT],
            pad_r: [0.0; SYNTH_PAD_COUNT],
            bass_phase: 0.0,
            bass_phase0: 0.0,
            bass_inc: 0.0,
            bass_amp: 0.11,
            pan_phase: 0.0,
            pan_inc: 0.0,
            pan_value: 0.0,
            arp_notes: [0.0; SYNTH_ARP_NOTES],
            arp_order: [0; SYNTH_ARP_ORDER_LEN],
            arp_base_pan: [0.0; SYNTH_ARP_ORDER_LEN],
            arp_step: 0,
            arp_elapsed: 0,
            arp_period_frames: 1,
            arp_release_frames: 1,
            arp_attack_frames: 1.0,
            arp_decay_factor: 0.999,
            arp_decay_inv: 0.01,
            arp_decay: 1.0,
            arp_phase: 0.0,
            arp_inc: 0.0,
            arp_gl: 0.5,
            arp_gr: 0.5,
            ctrl_countdown: 0,
        };

        // Pad voices: root, fifth, octave, ninth.
        let intervals = [1.0f32, 1.5, 2.0, 2.25];
        let base_amps = [0.15f32, 0.10, 0.075, 0.05];
        let base_pans = [-0.55f32, 0.5, -0.25, 0.35];
        for i in 0..SYNTH_PAD_COUNT {
            let detune = 1.0 + (rand01(&mut rng) - 0.5) * 0.003;
            let freq = root * intervals[i] * detune;
            s.pad_inc[i] = TAU * freq / sr_f;
            s.pad_phase0[i] = rand01(&mut rng) * TAU;
            s.lfo_inc[i] = TAU * (0.07 + rand01(&mut rng) * 0.15) / sr_f;
            s.lfo_phase0[i] = rand01(&mut rng) * TAU;
            s.lfo_floor[i] = 0.45 + rand01(&mut rng) * 0.2;
            s.pad_amp[i] = base_amps[i] * (0.9 + rand01(&mut rng) * 0.2);
            s.pad_base_pan[i] = (base_pans[i] + (rand01(&mut rng) - 0.5) * 0.3).clamp(-0.85, 0.85);
        }

        s.bass_inc = TAU * (root * 0.5) / sr_f;
        s.bass_phase0 = rand01(&mut rng) * TAU;
        s.bass_amp = 0.11;

        s.pan_inc = TAU * (0.03 + rand01(&mut rng) * 0.05) / sr_f;

        // Arpeggio notes (pentatonic, two octaves above the root).
        for k in 0..5 {
            s.arp_notes[k] = root * 2.0 * 2f32.powf(SCALE[k] / 12.0);
        }
        s.arp_notes[5] = root * 4.0;

        for i in 0..SYNTH_ARP_ORDER_LEN {
            s.arp_order[i] = i % SYNTH_ARP_NOTES;
        }
        for i in (1..SYNTH_ARP_ORDER_LEN).rev() {
            let j = (xorshift32(&mut rng) as usize) % (i + 1);
            s.arp_order.swap(i, j);
        }
        for i in 1..SYNTH_ARP_ORDER_LEN {
            if s.arp_order[i] == s.arp_order[i - 1] {
                let j = (i + 1) % SYNTH_ARP_ORDER_LEN;
                s.arp_order.swap(i, j);
            }
        }

        let period_secs = 0.92 + rand01(&mut rng) * 0.45;
        s.arp_period_frames = (period_secs * sr_f).round().max(1.0) as u64;
        s.arp_attack_frames = (0.008 * sr_f).max(1.0);
        s.arp_release_frames = ((0.03 * sr_f) as u64).max(1);
        let decay_secs = period_secs * (0.30 + rand01(&mut rng) * 0.12);
        s.arp_decay_inv = 1.0 / (decay_secs * sr_f);
        s.arp_decay_factor = (-s.arp_decay_inv).exp();

        for i in 0..SYNTH_ARP_ORDER_LEN {
            let side = if i % 2 == 0 { -0.4 } else { 0.4 };
            s.arp_base_pan[i] = (side + (rand01(&mut rng) - 0.5) * 0.25).clamp(-0.8, 0.8);
        }

        s.reset_state(0);
        s
    }

    fn reset_state(&mut self, frame: u64) {
        let f = frame.min(self.total_frames);
        self.frame = f;
        let wrap = |phase0: f32, inc: f32, frames: u64| -> f32 {
            let v = phase0 as f64 + inc as f64 * frames as f64;
            v.rem_euclid(TAU as f64) as f32
        };
        for i in 0..SYNTH_PAD_COUNT {
            self.pad_phase[i] = wrap(self.pad_phase0[i], self.pad_inc[i], f);
            self.lfo_phase[i] = wrap(self.lfo_phase0[i], self.lfo_inc[i], f);
        }
        self.bass_phase = wrap(self.bass_phase0, self.bass_inc, f);
        self.pan_phase = wrap(0.0, self.pan_inc, f);
        self.ctrl_countdown = 0;
        self.update_control();

        let period = self.arp_period_frames.max(1);
        self.arp_step = f / period;
        self.arp_elapsed = f % period;
        self.start_arp_note();
        self.arp_phase = wrap(0.0, self.arp_inc, self.arp_elapsed);
        let elapsed_f = self.arp_elapsed as f32;
        if elapsed_f > self.arp_attack_frames {
            let delta = (elapsed_f - self.arp_attack_frames) as f64;
            self.arp_decay = (-(delta * self.arp_decay_inv as f64)).exp() as f32;
        } else {
            self.arp_decay = 1.0;
        }
    }

    fn update_control(&mut self) {
        self.pan_phase += self.pan_inc * SYNTH_CTRL_INTERVAL;
        if self.pan_phase >= TAU {
            self.pan_phase = self.pan_phase.rem_euclid(TAU);
        }
        let pan = self.pan_phase.sin() * 0.45;
        self.pan_value = pan;

        for i in 0..SYNTH_PAD_COUNT {
            let lfo = 0.5 + 0.5 * self.lfo_phase[i].sin();
            self.lfo_phase[i] += self.lfo_inc[i] * SYNTH_CTRL_INTERVAL;
            if self.lfo_phase[i] >= TAU {
                self.lfo_phase[i] = self.lfo_phase[i].rem_euclid(TAU);
            }
            let amp = self.pad_amp[i] * (self.lfo_floor[i] + (1.0 - self.lfo_floor[i]) * lfo);
            let p = (self.pad_base_pan[i] + pan).clamp(-1.0, 1.0);
            let angle = (p + 1.0) * 0.25 * PI;
            let (sin_a, cos_a) = angle.sin_cos();
            self.pad_l[i] = amp * cos_a;
            self.pad_r[i] = amp * sin_a;
        }
    }

    fn arp_pan_gains(&self, step: u64) -> (f32, f32) {
        let idx = (step as usize) % SYNTH_ARP_ORDER_LEN;
        let pan = (self.arp_base_pan[idx] + self.pan_value * 0.25).clamp(-1.0, 1.0);
        let angle = (pan + 1.0) * 0.25 * PI;
        let (sin_a, cos_a) = angle.sin_cos();
        (cos_a, sin_a)
    }

    fn start_arp_note(&mut self) {
        let idx = (self.arp_step as usize) % SYNTH_ARP_ORDER_LEN;
        let note = self.arp_order[idx] % SYNTH_ARP_NOTES;
        let sr = self.sample_rate.max(1) as f32;
        self.arp_inc = TAU * self.arp_notes[note] / sr;
        self.arp_phase = 0.0;
        self.arp_decay = 1.0;
        let (gl, gr) = self.arp_pan_gains(self.arp_step);
        self.arp_gl = gl;
        self.arp_gr = gr;
    }

    fn release_gain(&self, elapsed: u64) -> f32 {
        let period = self.arp_period_frames.max(1);
        let rel = self.arp_release_frames.min(period).max(1);
        if elapsed.saturating_add(rel) >= period {
            let remaining = period.saturating_sub(elapsed + 1) as f32;
            (remaining / rel as f32).clamp(0.0, 1.0)
        } else {
            1.0
        }
    }
}

impl RawSource for SynthRawSource {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn duration(&self) -> f64 {
        self.duration
    }

    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize) {
        if wanted_frames == 0 {
            return;
        }
        let total = self.total_frames;
        let sr = self.sample_rate.max(1) as f32;
        let fade_in_frames = 1.5 * sr;
        let fade_out_frames = 2.0 * sr;
        let remaining = total.saturating_sub(self.frame);
        out.reserve((wanted_frames as u64).min(remaining) as usize * 2);

        let mut produced = 0usize;
        while produced < wanted_frames && self.frame < total {
            if self.ctrl_countdown == 0 {
                self.update_control();
                self.ctrl_countdown = SYNTH_CTRL_INTERVAL as u32;
            }

            if self.arp_elapsed >= self.arp_period_frames {
                self.arp_step = self.arp_step.wrapping_add(1);
                self.arp_elapsed = 0;
                self.start_arp_note();
            }

            let mut l = 0.0f32;
            let mut r = 0.0f32;

            // Pad voices.
            for i in 0..SYNTH_PAD_COUNT {
                let s = self.pad_phase[i].sin();
                let mut ph = self.pad_phase[i] + self.pad_inc[i];
                if ph >= TAU {
                    ph -= TAU;
                }
                self.pad_phase[i] = ph;
                l += s * self.pad_l[i];
                r += s * self.pad_r[i];
            }

            // Bass.
            let b = self.bass_phase.sin();
            let mut bp = self.bass_phase + self.bass_inc;
            if bp >= TAU {
                bp -= TAU;
            }
            self.bass_phase = bp;
            l += b * self.bass_amp;
            r += b * self.bass_amp;

            // Pluck / arpeggio.
            let elapsed_f = self.arp_elapsed as f32;
            let env = if elapsed_f < self.arp_attack_frames {
                elapsed_f / self.arp_attack_frames
            } else {
                self.arp_decay
            };
            let release = self.release_gain(self.arp_elapsed);
            let a = self.arp_phase.sin() * env * release * SYNTH_ARP_AMP;
            let mut ap = self.arp_phase + self.arp_inc;
            if ap >= TAU {
                ap -= TAU;
            }
            self.arp_phase = ap;
            l += a * self.arp_gl;
            r += a * self.arp_gr;

            // Fade in/out.
            let f = self.frame;
            let mut fade = 1.0f32;
            let f_frames = f as f32;
            if f_frames < fade_in_frames {
                fade *= f_frames / fade_in_frames;
            }
            let rem = total.saturating_sub(f) as f32;
            if rem < fade_out_frames {
                fade *= (rem / fade_out_frames).clamp(0.0, 1.0);
            }
            let gain = SYNTH_MASTER_GAIN * fade;
            out.push((l * gain).clamp(-0.9, 0.9) as f64);
            out.push((r * gain).clamp(-0.9, 0.9) as f64);

            self.frame += 1;
            produced += 1;
            self.arp_elapsed += 1;
            if (self.arp_elapsed as f32) > self.arp_attack_frames {
                self.arp_decay *= self.arp_decay_factor;
            }
            self.ctrl_countdown -= 1;
        }
    }

    fn seek(&mut self, secs: f64) {
        let secs = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
        let f = ((secs * self.sample_rate.max(1) as f64).round() as u64).min(self.total_frames);
        self.reset_state(f);
    }
}
