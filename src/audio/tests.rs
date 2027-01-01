use std::f32::consts::TAU;
use std::path::Path;

use cpal::traits::{DeviceTrait, HostTrait};

use super::dop::{dop_word_f32, dop_word_i32};
use super::dsp::channel::{downmix_frame, ChannelLayout};
use super::dsp::dither::{quantize_f64_to_i32_mode, DitherMode, DitherRng, GainRamp};
use super::dsp::eq::{BiquadCoeffs, EqProcessor};
use super::dsp::resample::SincResampler;
use super::formats::aiff::{probe_aiff, AiffRawSource};
use super::formats::alac::{parse_itunsmpb_context, probe_codec, AlacRawSource};
use super::formats::dsd::{
    DsdDopSource, DsdFileReader, DsdNativeSource, DsdRawSource, MAX_DSD_CHANNELS,
};
use super::formats::dsd_fir::DsdDecimator;
use super::formats::flac::{FlacRawSource, Md5Status};
use super::formats::symphonia::SymphoniaRawSource;
use super::formats::synth::SynthRawSource;
use super::formats::wavpack::{probe_wavpack, WavPackDsdReader, WavPackRawSource};
use super::formats::RawSource;
use super::pipeline::SourcePlayer;
use super::*;

mod test_aiff;
mod test_alac;
pub(super) mod test_dsd;
mod test_dsp;
mod test_flac;
mod test_mp3;
mod test_output;
mod test_pipeline;
mod test_playback;
mod test_playlists;
mod test_settings;
mod test_symphonia;
mod test_wav;
mod test_wavpack;
