//! Channel layouts and ITU-R BS.775 stereo downmix.
//!
//! Mono and stereo are pass-through (bit-exact, no scaling).  Multichannel
//! sources are folded to stereo with `0.70710678` (−3 dB) for centre and
//! surrounds; LFE is ignored.  A final safety clamp is applied only to the
//! downmix result so that the rest of the DSP chain still sees a valid signal.

/// BS.775 coefficient for centre and surround channels (−3 dB).
pub(crate) const BS775_COEFF: f64 = 0.707_106_781_186_547_5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChannelLayout {
    Mono,
    Stereo,
    Layout51,
    Layout71,
    Mask(u32),
    Unknown(u16),
}

impl ChannelLayout {
    /// Classify a source by its channel count.  Standard WAVE/WavPack/DSD
    /// ordering is assumed (L, R, C, LFE, Ls, Rs, Lb, Rb as applicable).
    pub(crate) fn from_channel_count(channels: usize) -> Self {
        match channels {
            0 | 1 => Self::Mono,
            2 => Self::Stereo,
            6 => Self::Layout51,
            8 => Self::Layout71,
            n => Self::Unknown(n.min(u16::MAX as usize) as u16),
        }
    }

    /// Classify a multichannel layout from a WAVE channel mask. Falls back to
    /// count-based classification when the mask is absent or inconsistent.
    pub(crate) fn from_wave_channel_mask(mask: u32, channels: usize) -> Self {
        if mask == 0 || mask.count_ones() as usize != channels {
            return Self::from_channel_count(channels);
        }
        match (mask, channels) {
            (0x3f, 6) => Self::Layout51,
            (0x63f, 8) => Self::Layout71,
            _ => Self::Mask(mask),
        }
    }

    pub(crate) fn channels(self) -> usize {
        match self {
            Self::Mono => 1,
            Self::Stereo => 2,
            Self::Layout51 => 6,
            Self::Layout71 => 8,
            Self::Mask(mask) => (mask.count_ones() as usize).max(1),
            Self::Unknown(n) => n as usize,
        }
    }

    /// True when the layout needs no downmix (and therefore no clamp).
    pub(crate) fn is_passthrough(self) -> bool {
        matches!(self, Self::Mono | Self::Stereo)
    }

    pub(crate) fn needs_downmix(self) -> bool {
        !self.is_passthrough() && self.channels() > 2
    }
}

#[inline]
fn safe(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

#[inline]
fn safety_clamp(value: f64) -> f64 {
    safe(value).clamp(-1.0, 1.0)
}

/// Downmix one frame of interleaved-by-channel values to stereo.
///
/// `channels` is one sample per channel in canonical order:
/// - 5.1: `[L, R, C, LFE, Ls, Rs]`
/// - 7.1: `[L, R, C, LFE, Lb, Rb, Ls, Rs]`
///
/// Mono and stereo are returned unchanged.  For 5.1/7.1 and unknown
/// multichannel layouts the result is safety-clamped to `[-1, 1]`.
pub(crate) fn downmix_frame(channels: &[f64], layout: ChannelLayout) -> [f64; 2] {
    match layout {
        ChannelLayout::Mono => {
            let v = safe(channels.first().copied().unwrap_or(0.0));
            [v, v]
        }
        ChannelLayout::Stereo => {
            if channels.len() >= 2 {
                [safe(channels[0]), safe(channels[1])]
            } else if channels.len() == 1 {
                let v = safe(channels[0]);
                [v, v]
            } else {
                [0.0, 0.0]
            }
        }
        ChannelLayout::Layout51 => {
            if channels.len() < 6 {
                return downmix_accessibly(channels);
            }
            let l = channels[0] + BS775_COEFF * channels[2] + BS775_COEFF * channels[4];
            let r = channels[1] + BS775_COEFF * channels[2] + BS775_COEFF * channels[5];
            // channels[3] is LFE and is intentionally discarded.
            [safety_clamp(l), safety_clamp(r)]
        }
        ChannelLayout::Layout71 => {
            if channels.len() < 8 {
                return downmix_accessibly(channels);
            }
            let l = channels[0]
                + BS775_COEFF * channels[2]
                + BS775_COEFF * channels[4]
                + BS775_COEFF * channels[6];
            let r = channels[1]
                + BS775_COEFF * channels[2]
                + BS775_COEFF * channels[5]
                + BS775_COEFF * channels[7];
            // channels[3] is LFE and is intentionally discarded.
            [safety_clamp(l), safety_clamp(r)]
        }
        ChannelLayout::Mask(mask) => {
            let mut l = 0.0f64;
            let mut r = 0.0f64;
            let mut idx = 0usize;
            let mut bits = mask;
            let mut bit = 0u32;
            while bits != 0 && idx < channels.len() {
                if bits & 1 != 0 {
                    let v = safe(channels[idx]);
                    idx += 1;
                    match bit {
                        0 => l += v,
                        1 => r += v,
                        2 | 8 | 11 | 13 | 16 => {
                            l += BS775_COEFF * v;
                            r += BS775_COEFF * v;
                        }
                        3 => {} // LFE is discarded
                        4 | 6 | 9 | 12 | 15 => l += BS775_COEFF * v,
                        5 | 7 | 10 | 14 | 17 => r += BS775_COEFF * v,
                        _ => {}
                    }
                }
                bits >>= 1;
                bit += 1;
            }
            [safety_clamp(l), safety_clamp(r)]
        }
        ChannelLayout::Unknown(n) => {
            let count = (n as usize).min(channels.len());
            if count == 0 {
                return [0.0, 0.0];
            }
            if count == 1 {
                let v = safe(channels[0]);
                return [v, v];
            }
            // Conservative: only front L/R and an explicit front centre
            // (channel 3 of a generic layout when present) are used; unknown
            // surround/LFE channels are not guessed.
            let l = channels[0]
                + if count >= 3 {
                    BS775_COEFF * channels[2]
                } else {
                    0.0
                };
            let r = channels[1]
                + if count >= 3 {
                    BS775_COEFF * channels[2]
                } else {
                    0.0
                };
            [safety_clamp(l), safety_clamp(r)]
        }
    }
}

fn downmix_accessibly(channels: &[f64]) -> [f64; 2] {
    if channels.is_empty() {
        [0.0, 0.0]
    } else if channels.len() == 1 {
        let v = safe(channels[0]);
        [v, v]
    } else {
        [safety_clamp(channels[0]), safety_clamp(channels[1])]
    }
}

/// Compatibility helper matching the plan interface: `input` contains one
/// channel-major vector per channel; the first sample of each channel is
/// downmixed.  Real-time decoders call [`downmix_frame`] directly to avoid
/// temporary allocations.
#[allow(dead_code)]
pub(crate) fn downmix_to_stereo(input: &[Vec<f64>], layout: ChannelLayout) -> [f64; 2] {
    let frame: Vec<f64> = input
        .iter()
        .map(|channel| channel.first().copied().unwrap_or(0.0))
        .collect();
    downmix_frame(&frame, layout)
}
