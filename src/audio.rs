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
mod scan;
mod types;

#[allow(unused_imports)]
pub use device::{diagnostics_report, friendly_device_name, list_output_devices};
pub(crate) use dsp::eq::effective_preamp_db;
pub use engine::AudioEngine;
pub(crate) use loudness::{analyze_track, leveling_gain_db, LoudnessResult};
pub(crate) use scan::{confidence_text, report_for_device, report_has_other_path};
#[allow(unused_imports)]
pub(crate) use scan::{
    dsd_summary, format_confidence_code, format_transport_code, pcm_summary, report_key,
    scan_output_interfaces, transport_text, ScanReport as InterfaceScanReport,
};
pub(crate) use types::EQ_BAND_COUNT;
#[allow(unused_imports)]
pub use types::{
    estimated_mp3_cutoff_hz, AudioInterfaceReport, AudioSettings, ChannelSettings, CrossfeedPreset,
    CrossfeedSettings, DopDspPolicy, DsdCapabilities, DsdMode, DsdPcmRatio, DsdRate, EqPreset,
    EqSettings, LevelingMode, LevelingSettings, Mp3EnhanceSettings, OutputBitDepth, OutputDevice,
    OutputFormatSettings, OutputInfo, OutputPath, OutputRatePolicy, PcmCapabilities, PcmFormatInfo,
    PeqBand, PeqChannel, PeqFilterKind, PeqSettings, ProbeConfidence, ResamplerQuality,
    RoomSettings, Transport, VolumeMode, VolumeSettings, EQ_BANDS, EQ_PRESET_NAMES,
};

#[cfg(test)]
mod tests;
