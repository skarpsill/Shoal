//! Placeholder for Convolution / Room Correction (see the "Комната" tab).
//!
//! Planned: load impulse-response WAV/CFG files, normalize filter volume,
//! auto-resample to the output rate and run partitioned FFT convolution.
//! The settings shape is already reserved in `RoomSettings` / settings.json.

use crate::audio::types::RoomSettings;

/// Reserved integration point. Deliberately a no-op until the room module is
/// implemented; `AudioSettings.room` is persisted but not applied to audio yet.
#[allow(dead_code)]
pub(crate) struct ConvolutionStub {
    pub(crate) settings: RoomSettings,
}

#[allow(dead_code)]
impl ConvolutionStub {
    pub(crate) fn from_settings(settings: &RoomSettings) -> Self {
        Self {
            settings: settings.clone(),
        }
    }
}
