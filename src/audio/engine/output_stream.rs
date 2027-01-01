//! A single rendering path for cpal and the native output workers.
use super::{
    build_dop_stream, build_stream, choose_dop_config, choose_output_config, EngineBackend,
};
use crate::audio::{OutputDevice, OutputFormatSettings};
use cpal::{Device, SampleFormat, StreamConfig};

pub(super) enum OutputStream {
    Cpal {
        _stream: cpal::Stream,
    },
    #[cfg(windows)]
    Exclusive(super::wasapi_excl::Stream),
    #[cfg(target_os = "macos")]
    CoreAudioHog(super::coreaudio_hog::Stream),
    NativeDsd(super::native_dsd::NativeDsdHandle),
}
impl OutputStream {
    pub(super) fn pcm_period(&self) -> Result<u32, String> {
        use cpal::traits::StreamTrait;
        match self {
            Self::Cpal { _stream } => _stream.buffer_size().map_err(|e| e.to_string()),
            #[cfg(windows)]
            Self::Exclusive(s) => Ok(s.frames),
            #[cfg(target_os = "macos")]
            Self::CoreAudioHog(s) => Ok(s.frames),
            Self::NativeDsd(_) => Err("Native DSD has no PCM queue".into()),
        }
    }

    pub fn failure(&self) -> Option<String> {
        match self {
            Self::Cpal { .. } => None,
            #[cfg(windows)]
            Self::Exclusive(s) => s.failure(),
            #[cfg(target_os = "macos")]
            Self::CoreAudioHog(s) => s.failure(),
            Self::NativeDsd(_) => None,
        }
    }
}

#[derive(Clone)]
pub(super) enum Plan {
    Cpal(StreamConfig, SampleFormat),
    #[cfg(windows)]
    Exclusive {
        endpoint: String,
        rate: u32,
        depth: crate::audio::OutputBitDepth,
    },
    #[cfg(target_os = "macos")]
    CoreAudioHog {
        uid: String,
        rate: u32,
        depth: crate::audio::OutputBitDepth,
    },
}
impl Plan {
    pub fn choose(
        device: &Device,
        _selected: Option<&OutputDevice>,
        rate: u32,
        settings: &OutputFormatSettings,
        dop: bool,
    ) -> Result<Self, String> {
        #[cfg(windows)]
        if let Some(d) = _selected.filter(|d| d.path == crate::audio::OutputPath::WasapiExclusive) {
            use crate::audio::OutputRatePolicy::*;
            use cpal::traits::DeviceTrait;
            let rate = match settings.rate_policy {
                _ if dop => rate,
                SourceRate => {
                    super::wasapi_excl::pcm_rate(&d.interface_id, rate, settings.bit_depth)?
                }
                Fixed => settings.fixed_rate,
                DeviceDefault => device
                    .default_output_config()
                    .map_err(|e| e.to_string())?
                    .sample_rate(),
            };
            return Ok(Self::Exclusive {
                endpoint: d.interface_id.clone(),
                rate,
                depth: settings.bit_depth,
            });
        }
        #[cfg(target_os = "macos")]
        if let Some(d) = _selected.filter(|d| d.path == crate::audio::OutputPath::CoreAudioHog) {
            use crate::audio::OutputRatePolicy::*;
            use cpal::traits::DeviceTrait;
            let rate = match settings.rate_policy {
                _ if dop => rate,
                SourceRate => {
                    super::coreaudio_hog::pcm_rate(&d.interface_id, rate, settings.bit_depth)?
                }
                Fixed => settings.fixed_rate,
                DeviceDefault => device
                    .default_output_config()
                    .map_err(|e| e.to_string())?
                    .sample_rate(),
            };
            return Ok(Self::CoreAudioHog {
                uid: d.interface_id.clone(),
                rate,
                depth: settings.bit_depth,
            });
        }
        let (config, format) = if dop {
            choose_dop_config(device, rate)?
        } else {
            choose_output_config(device, rate, settings)?
        };
        Ok(Self::Cpal(config, format))
    }
    pub fn layout(&self) -> (u32, u16) {
        match self {
            Self::Cpal(c, _) => (c.sample_rate.max(1), c.channels),
            #[cfg(windows)]
            Self::Exclusive { rate, .. } => (*rate, 2),
            #[cfg(target_os = "macos")]
            Self::CoreAudioHog { rate, .. } => (*rate, 2),
        }
    }
    pub fn start(
        self,
        device: &Device,
        backend: &EngineBackend,
        dither: bool,
    ) -> Result<(OutputStream, SampleFormat), String> {
        match self {
            Self::Cpal(config, format) => {
                let stream = match backend {
                    EngineBackend::Dop(shared) => {
                        build_dop_stream(device, &config, format, shared.clone())?
                    }
                    EngineBackend::Pcm(shared) => {
                        build_stream(device, &config, format, shared.clone(), dither)?
                    }
                    EngineBackend::NativeDsd(_) => {
                        return Err("Native DSD требует отдельного ALSA-потока".into());
                    }
                };
                Ok((OutputStream::Cpal { _stream: stream }, format))
            }
            #[cfg(windows)]
            Self::Exclusive {
                endpoint,
                rate,
                depth,
            } => {
                let (stream, format) = super::wasapi_excl::Stream::open(
                    endpoint,
                    rate,
                    depth,
                    backend.clone(),
                    dither,
                )?;
                Ok((OutputStream::Exclusive(stream), format))
            }
            #[cfg(target_os = "macos")]
            Self::CoreAudioHog { uid, rate, depth } => {
                let (stream, format) =
                    super::coreaudio_hog::Stream::open(uid, rate, depth, backend.clone(), dither)?;
                Ok((OutputStream::CoreAudioHog(stream), format))
            }
        }
    }
}
