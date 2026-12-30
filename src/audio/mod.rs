//! Audio engine: real-time output stream, source pipeline (synthetic demo tracks and
//! Symphonia-decoded files), polyphase resampling and a 15-band peaking EQ.

pub(crate) mod asio;
mod device;
mod dop;
mod dsp;
mod engine;
pub(crate) mod formats;
mod loudness;
mod pipeline;
mod prefetch;
mod types;

#[allow(unused_imports)]
pub use device::{diagnostics_report, friendly_device_name, list_output_devices};
pub(crate) use dsp::eq::effective_preamp_db;
pub use engine::AudioEngine;
pub(crate) use loudness::{analyze_track, leveling_gain_db, LoudnessResult};
pub(crate) use types::EQ_BAND_COUNT;
#[allow(unused_imports)]
pub use types::{
    AudioSettings, ChannelSettings, CrossfeedPreset, CrossfeedSettings, DopDspPolicy, DsdMode,
    DsdPcmRatio, EqPreset, EqSettings, LevelingMode, LevelingSettings, OutputBitDepth,
    OutputDevice, OutputFormatSettings, OutputInfo, OutputPath, OutputRatePolicy, PeqBand,
    PeqChannel, PeqFilterKind, PeqSettings, ResamplerQuality, RoomSettings, VolumeMode,
    VolumeSettings, EQ_BANDS, EQ_PRESET_NAMES,
};

#[cfg(test)]
mod tests;
