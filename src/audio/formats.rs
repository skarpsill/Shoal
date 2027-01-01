//! Audio format registry and decoder sources.

pub(crate) mod aiff;
pub(crate) mod alac;
pub(crate) mod dsd;
pub(crate) mod dsd_fir;
pub(crate) mod flac;
pub(crate) mod segment;
pub(crate) mod symphonia;
pub(crate) mod synth;
pub(crate) mod wav;
pub(crate) mod wavpack;

pub(crate) use flac::{Md5, Md5Status};

/// One known audio format: extensions, display label and capabilities.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FormatSpec {
    pub extensions: &'static [&'static str],
    pub label: &'static str,
    pub lossless: bool,
    pub dsd: bool,
    /// Whether the scanner accepts this format today. AAC is kept in the
    /// registry (for label mapping) but was not part of the supported list.
    pub supported: bool,
}

pub(crate) const FORMAT_SPECS: &[FormatSpec] = &[
    FormatSpec {
        extensions: &["flac"],
        label: "FLAC",
        lossless: true,
        dsd: false,
        supported: true,
    },
    FormatSpec {
        extensions: &["wav", "wave", "rf64", "bwf", "bw64", "w64"],
        label: "WAV",
        lossless: true,
        dsd: false,
        supported: true,
    },
    FormatSpec {
        extensions: &["aiff", "aif", "aifc"],
        label: "AIFF",
        lossless: true,
        dsd: false,
        supported: true,
    },
    FormatSpec {
        extensions: &["alac"],
        label: "ALAC",
        lossless: true,
        dsd: false,
        supported: true,
    },
    FormatSpec {
        extensions: &["m4a", "mp4", "m4b"],
        label: "M4A",
        lossless: false,
        dsd: false,
        supported: true,
    },
    FormatSpec {
        extensions: &["mp3"],
        label: "MP3",
        lossless: false,
        dsd: false,
        supported: true,
    },
    FormatSpec {
        extensions: &["ogg", "oga"],
        label: "OGG",
        lossless: false,
        dsd: false,
        supported: true,
    },
    FormatSpec {
        extensions: &["caf"],
        label: "CAF",
        lossless: false,
        dsd: false,
        supported: true,
    },
    FormatSpec {
        extensions: &["dsf", "dff"],
        label: "DSD",
        lossless: true,
        dsd: true,
        supported: true,
    },
    FormatSpec {
        extensions: &["aac"],
        label: "AAC",
        lossless: false,
        dsd: false,
        supported: false,
    },
    FormatSpec {
        extensions: &["wv"],
        label: "WAVPACK",
        lossless: true,
        dsd: false,
        supported: true,
    },
];

fn lookup_extension(ext: &str) -> Option<&'static FormatSpec> {
    FORMAT_SPECS
        .iter()
        .find(|spec| spec.extensions.contains(&ext))
}

pub(crate) fn is_supported_extension(ext: &str) -> bool {
    lookup_extension(ext).is_some_and(|spec| spec.supported)
}

pub(crate) fn format_from_extension(ext: &str) -> &'static str {
    lookup_extension(ext)
        .map(|spec| spec.label)
        .unwrap_or("AUDIO")
}

pub(crate) fn format_is_dsd(format: &str) -> bool {
    let fmt = format.to_ascii_uppercase();
    fmt.starts_with("DSD")
        || matches!(fmt.as_str(), "DSF" | "DFF")
        || FORMAT_SPECS
            .iter()
            .any(|spec| spec.dsd && spec.label.eq_ignore_ascii_case(&fmt))
}

pub(crate) fn format_is_lossless(format: &str) -> bool {
    if format_is_dsd(format) {
        return true;
    }
    let fmt = format.to_ascii_uppercase();
    FORMAT_SPECS
        .iter()
        .any(|spec| spec.lossless && spec.label.eq_ignore_ascii_case(&fmt))
}

pub(crate) trait RawSource: Send {
    fn sample_rate(&self) -> u32;
    fn duration(&self) -> f64;
    /// Appends up to `wanted_frames` interleaved stereo frames (L, R), normalized
    /// f64 in [-1, 1), to `out`.
    fn read(&mut self, out: &mut Vec<f64>, wanted_frames: usize);
    fn waiting_for_storage(&self) -> bool {
        false
    }
    /// An empty read normally signals EOF. A background decoder may instead
    /// have no samples available yet, in which case playback must retry.
    fn pending(&self) -> bool {
        false
    }
    /// A fatal decoder error, distinct from normal EOF. `None` after a clean EOF.
    fn decode_error(&self) -> Option<String> {
        None
    }
    /// Exact integer path: interleaved stereo, i32 left-justified (low
    /// `32 - exact_bits` bits are zero).  Returns false if the source is not
    /// integer or cannot provide exact samples (float/DSD/downmixed).
    fn read_exact_i32(&mut self, _out: &mut Vec<i32>, _wanted_frames: usize) -> bool {
        false
    }
    /// Number of significant bits for `read_exact_i32` (e.g. 16/20/24/32).
    fn exact_bits(&self) -> Option<u8> {
        None
    }
    /// Stream integrity status for formats with an embedded checksum (FLAC).
    fn md5_status(&self) -> Md5Status {
        Md5Status::NotVerified
    }
    fn seek(&mut self, secs: f64);
    fn seek_to_frame(&mut self, frame: u64) {
        // Legacy decoders floor seconds * rate. Correct a downward rounding
        // at the conversion boundary without shifting half a sample.
        let rate = self.sample_rate().max(1) as f64;
        let secs = frame as f64 / rate;
        self.seek(if secs * rate < frame as f64 {
            secs.next_up()
        } else {
            secs
        });
    }
}
