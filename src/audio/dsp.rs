pub(crate) mod chain;
pub(crate) mod channel;
pub(crate) mod convolution;
pub(crate) mod crossfeed;
pub(crate) mod dither;
pub(crate) mod eq;
pub(crate) mod mp3_enhance;
pub(crate) mod resample;

pub(crate) fn clamp_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Legacy sample sanitizer used by decoders before the f64 DSP chain.
pub(crate) fn soft_clamp(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    if x > 1.0 {
        1.0
    } else if x < -1.0 {
        -1.0
    } else {
        x
    }
}
