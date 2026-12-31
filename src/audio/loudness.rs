//! EBU R128 / ITU-R BS.1770-style integrated loudness and true sample peak
//! analysis for Volume Leveling. Pure Rust, K-weighting + 400 ms gating.

use super::formats::aiff::AiffRawSource;
use super::formats::alac::AlacRawSource;
use super::formats::dsd::DsdRawSource;
use super::formats::flac::FlacRawSource;
use super::formats::segment::SegmentRawSource;
use super::formats::symphonia::SymphoniaRawSource;
use super::formats::wav::WavRawSource;
use super::formats::wavpack::WavPackRawSource;
use super::formats::RawSource;
use super::types::{DsdPcmRatio, LevelingMode};
use crate::model::Track;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LoudnessResult {
    pub lufs: f32,
    pub peak: f32,
}

#[derive(Clone)]
struct KFilter {
    b: [f64; 3],
    a: [f64; 2],
    state: [f64; 2],
}

impl KFilter {
    fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Self {
            b: [b0, b1, b2],
            a: [a1, a2],
            state: [0.0; 2],
        }
    }

    fn high_shelf(sample_rate: f64) -> Self {
        // ITU-R BS.1770 stage 1 coefficients re-derived for arbitrary fs.
        let f0 = 1681.974_450_955_533_f64;
        let g = 3.999_843_853_973_347_f64;
        let q = 0.707_175_236_955_419_6_f64;
        let k = (std::f64::consts::PI * f0 / sample_rate).tan();
        let vh = 10f64.powf(g / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let a0 = 1.0 + k / q + k * k;
        Self::new(
            (vh + vb * k / q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / q + k * k) / a0,
            2.0 * (k * k - 1.0) / a0,
            (1.0 - k / q + k * k) / a0,
        )
    }

    fn high_pass(sample_rate: f64) -> Self {
        let f0 = 38.135_470_876_024_44_f64;
        let q = 0.500_327_037_323_877_3_f64;
        let k = (std::f64::consts::PI * f0 / sample_rate).tan();
        let a0 = 1.0 + k / q + k * k;
        Self::new(
            1.0 / a0,
            -2.0 / a0,
            1.0 / a0,
            2.0 * (k * k - 1.0) / a0,
            (1.0 - k / q + k * k) / a0,
        )
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.state[0];
        let s1 = self.b[1] * x - self.a[0] * y + self.state[1];
        let s2 = self.b[2] * x - self.a[1] * y;
        if y.is_finite() && s1.is_finite() && s2.is_finite() {
            self.state = [s1, s2];
            y
        } else {
            self.state = [0.0; 2];
            0.0
        }
    }
}

#[derive(Clone)]
struct KChannel {
    shelf: KFilter,
    hp: KFilter,
}

impl KChannel {
    fn new(sr: f64) -> Self {
        Self {
            shelf: KFilter::high_shelf(sr),
            hp: KFilter::high_pass(sr),
        }
    }
    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        self.hp.process(self.shelf.process(x))
    }
}

/// Analyze loudness (LUFS) and sample peak (0..1+) from any RawSource.
pub(crate) fn analyze_raw(raw: &mut dyn RawSource) -> Result<LoudnessResult, String> {
    let sr = raw.sample_rate().max(1);
    let sr_f = sr as f64;
    let hop_frames = ((sr_f * 0.1).round() as usize).max(1);
    let mut filters = [KChannel::new(sr_f), KChannel::new(sr_f)];
    let mut hop_energy_l = 0.0f64;
    let mut hop_energy_r = 0.0f64;
    let mut hop_frames_done = 0usize;
    let mut hop_energies: Vec<f64> = Vec::new();
    let mut block_energies: Vec<f64> = Vec::new();
    let mut peak = 0.0f32;
    let mut total_frames = 0u64;
    let mut tmp = Vec::new();
    loop {
        tmp.clear();
        raw.read(&mut tmp, 4096);
        let frames = tmp.len() / 2;
        if frames == 0 {
            break;
        }
        for i in 0..frames {
            let l = tmp[i * 2];
            let r = tmp[i * 2 + 1];
            peak = peak.max((tmp[i * 2].abs()).max(tmp[i * 2 + 1].abs()) as f32);
            let kl = filters[0].process(l);
            let kr = filters[1].process(r);
            hop_energy_l += kl * kl;
            hop_energy_r += kr * kr;
            hop_frames_done += 1;
            total_frames += 1;
            if hop_frames_done >= hop_frames {
                let n = hop_frames_done as f64;
                hop_energies.push((hop_energy_l + hop_energy_r) / n);
                hop_energy_l = 0.0;
                hop_energy_r = 0.0;
                hop_frames_done = 0;
                if hop_energies.len() >= 4 {
                    let start = hop_energies.len() - 4;
                    let e: f64 = hop_energies[start..].iter().sum::<f64>() / 4.0;
                    block_energies.push(e);
                }
            }
        }
    }
    if total_frames == 0 {
        return Err(crate::i18n::t("error.no_loudness_data").into());
    }
    // Short track: treat the available partial hop as one block.
    if hop_frames_done > 0 {
        let n = hop_frames_done as f64;
        hop_energies.push((hop_energy_l + hop_energy_r) / n);
        if block_energies.is_empty() {
            if hop_energies.len() >= 4 {
                block_energies.push(hop_energies.iter().sum::<f64>() / hop_energies.len() as f64);
            } else {
                let e: f64 = hop_energies.iter().sum::<f64>() / hop_energies.len() as f64;
                block_energies.push(e);
            }
        } else if hop_energies.len() >= 4 {
            let start = hop_energies.len() - 4;
            block_energies.push(hop_energies[start..].iter().sum::<f64>() / 4.0);
        }
    }
    if block_energies.is_empty() {
        let n = total_frames as f64;
        block_energies.push((hop_energy_l + hop_energy_r) / n.max(1.0));
    }
    let abs_gate = 10f64.powf((-70.0 + 0.691) / 10.0);
    let gated_abs: Vec<f64> = block_energies
        .iter()
        .copied()
        .filter(|e| *e > abs_gate)
        .collect();
    if gated_abs.is_empty() {
        return Ok(LoudnessResult { lufs: -70.0, peak });
    }
    let mean_abs = gated_abs.iter().sum::<f64>() / gated_abs.len() as f64;
    let rel_gate = mean_abs * 0.1;
    let gated_rel: Vec<f64> = gated_abs
        .iter()
        .copied()
        .filter(|e| *e > rel_gate)
        .collect();
    let mean = if gated_rel.is_empty() {
        mean_abs
    } else {
        gated_rel.iter().sum::<f64>() / gated_rel.len() as f64
    };
    let lufs = (-0.691 + 10.0 * mean.max(1e-20).log10()) as f32;
    Ok(LoudnessResult { lufs, peak })
}

pub(crate) fn open_track_source(
    track: &Track,
    dsd_pcm_ratio: DsdPcmRatio,
) -> Result<Box<dyn RawSource>, String> {
    let path = track
        .path
        .as_ref()
        .ok_or_else(|| crate::i18n::t("error.no_analysis_file").to_string())?;
    let is_wv = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("wv"))
        .unwrap_or(false);
    let is_alac_container = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "m4a" | "mp4" | "m4b" | "caf" | "alac"
            )
        })
        .unwrap_or(false);
    let is_aiff = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "aiff" | "aif" | "aifc"))
        .unwrap_or(false);
    let is_flac = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("flac"))
        .unwrap_or(false);
    let is_wav = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "wav" | "wave" | "rf64" | "bwf" | "bw64" | "w64"
            )
        })
        .unwrap_or(false);
    let source_duration_hint = if track.is_cue_track() {
        track.start_secs.max(0.0) + track.duration.max(0.0)
    } else {
        track.duration
    };
    let raw: Box<dyn RawSource> = if track.is_dsd() {
        Box::new(DsdRawSource::open(path, dsd_pcm_ratio)?)
    } else if is_wv {
        Box::new(WavPackRawSource::open_with_ratio(path, dsd_pcm_ratio)?)
    } else if is_flac {
        Box::new(FlacRawSource::open(path)?)
    } else if is_aiff {
        Box::new(AiffRawSource::open(path)?)
    } else if is_alac_container {
        match AlacRawSource::open(path) {
            Ok(source) => Box::new(source),
            Err(_) => Box::new(SymphoniaRawSource::open(
                path,
                source_duration_hint,
                track.sample_rate,
            )?),
        }
    } else if is_wav {
        match WavRawSource::open(path) {
            Ok(source) => Box::new(source),
            Err(_) => Box::new(SymphoniaRawSource::open(
                path,
                source_duration_hint,
                track.sample_rate,
            )?),
        }
    } else {
        Box::new(SymphoniaRawSource::open(
            path,
            source_duration_hint,
            track.sample_rate,
        )?)
    };
    if track.is_cue_track() {
        Ok(Box::new(SegmentRawSource::new(
            raw,
            track.start_secs,
            track.duration,
        )?))
    } else {
        Ok(raw)
    }
}

pub(crate) fn analyze_track(
    track: &Track,
    dsd_pcm_ratio: DsdPcmRatio,
) -> Result<LoudnessResult, String> {
    let mut src = open_track_source(track, dsd_pcm_ratio)?;
    analyze_raw(src.as_mut())
}

/// Compute the runtime Volume Leveling gain for a track, including peak guard.
pub(crate) fn leveling_gain_db(
    library: &crate::model::Library,
    track: &Track,
    mode: LevelingMode,
    target_lufs: f32,
    prevent_clipping: bool,
) -> f64 {
    if mode == LevelingMode::Off {
        return 0.0;
    }
    let Some(lufs) = track.loudness_lufs else {
        return 0.0;
    };
    let (ref_lufs, peak) = if mode == LevelingMode::Album {
        let album_tracks: Vec<&Track> = library
            .tracks
            .iter()
            .filter(|t| {
                t.album == track.album && t.artist == track.artist && t.loudness_lufs.is_some()
            })
            .collect();
        if album_tracks.is_empty() {
            (lufs, track.peak_level.unwrap_or(0.0))
        } else {
            let mut energy = 0.0f64;
            let mut weight = 0.0f64;
            let mut peak = 0.0f32;
            for t in &album_tracks {
                let dur = t.duration.max(0.1);
                let l = t.loudness_lufs.unwrap_or(lufs);
                let e = 10f64.powf((l as f64 + 0.691) / 10.0);
                energy += e * dur;
                weight += dur;
                peak = peak.max(t.peak_level.unwrap_or(0.0));
            }
            let avg = if weight > 0.0 {
                (10.0 * (energy / weight).max(1e-20).log10() - 0.691) as f32
            } else {
                lufs
            };
            (avg, peak)
        }
    } else {
        (lufs, track.peak_level.unwrap_or(0.0))
    };
    let mut gain = target_lufs - ref_lufs;
    if prevent_clipping && peak > 0.0 {
        // Leave ~0.1 dB headroom below full scale.
        let max_gain = -0.1 - 20.0 * peak.log10();
        gain = gain.min(max_gain);
    }
    gain.clamp(-36.0, 24.0) as f64
}
