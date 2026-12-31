//! Shared public audio types, EQ/PEQ, output, volume and DSP settings.

use serde::{Deserialize, Serialize};

pub(crate) const EQ_BAND_COUNT: usize = 15;

/// ISO 2/3-octave center frequencies for a classic 15-band graphic EQ.
pub const EQ_BANDS: [f32; 15] = [
    25.0, 40.0, 63.0, 100.0, 160.0, 250.0, 400.0, 630.0, 1000.0, 1600.0, 2500.0, 4000.0, 6300.0,
    10000.0, 16000.0,
];
pub const EQ_PRESET_NAMES: [&str; 5] = [
    "audio.eq.preset_flat",
    "audio.eq.preset_warm",
    "audio.eq.preset_detailed",
    "audio.eq.preset_vocal",
    "audio.eq.preset_bass",
];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EqSettings {
    pub enabled: bool,
    pub gains_db: [f32; 15],
}

impl Default for EqSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            gains_db: [0.0; EQ_BAND_COUNT],
        }
    }
}

impl EqSettings {
    /// True when the EQ is enabled and at least one band has a non-trivial gain.
    pub fn is_active(&self) -> bool {
        self.enabled && self.gains_db.iter().any(|g| g.abs() > 0.05)
    }

    /// Gain array (dB) for preset index `0..5`. Unknown indices fall back to Flat.
    pub fn preset(index: usize) -> [f32; 15] {
        match index {
            0 => [0.0; 15],
            1 => [
                2.5, 2.5, 2.0, 1.5, 1.0, 0.5, 0.0, -0.3, -0.5, -0.8, -1.0, -1.2, -1.5, -1.8, -2.0,
            ], // Тёплый
            2 => [
                0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 0.8, 1.0, 1.4, 1.8, 2.2, 2.5, 2.4, 2.0, 1.2,
            ], // Детальный
            3 => [
                -2.0, -2.0, -1.5, -1.0, -0.5, 0.5, 1.5, 2.0, 2.5, 2.5, 2.0, 1.2, 0.8, 0.0, -1.0,
            ], // Вокал
            4 => [
                5.0, 5.0, 4.5, 4.0, 3.0, 1.5, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
            ], // Бас
            _ => [0.0; 15],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputPath {
    AlsaHw,
    AlsaPlugin,
    Asio,
    WasapiShared,
    WasapiExclusive,
    CoreAudioShared,
    CoreAudioHog,
    Unknown,
}

impl OutputPath {
    pub fn from_host(host: &str, id: &str, raw: &str) -> Self {
        match host {
            "alsa" if id.starts_with("hw:") || (id.is_empty() && raw.starts_with("hw:")) => {
                Self::AlsaHw
            }
            "alsa" => Self::AlsaPlugin,
            "asio" => Self::Asio,
            "wasapi" => Self::WasapiShared,
            "coreaudio" => Self::CoreAudioShared,
            _ => Self::Unknown,
        }
    }

    pub fn is_direct(self) -> bool {
        matches!(
            self,
            Self::AlsaHw | Self::Asio | Self::WasapiExclusive | Self::CoreAudioHog
        )
    }

    pub fn allows_dop(self) -> bool {
        self.is_direct()
    }

    pub fn dop_error(self) -> Option<&'static str> {
        (!self.allows_dop()).then_some("выбран системный вывод; для DoP нужен ALSA hw, ASIO, WASAPI exclusive или CoreAudio hog")
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::AlsaHw => "alsa_hw",
            Self::AlsaPlugin => "alsa_plugin",
            Self::Asio => "asio",
            Self::WasapiShared => "wasapi_shared",
            Self::WasapiExclusive => "wasapi_exclusive",
            Self::CoreAudioShared => "core_audio_shared",
            Self::CoreAudioHog => "core_audio_hog",
            Self::Unknown => "unknown",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::AlsaHw => "ALSA hw",
            Self::AlsaPlugin => "ALSA plugin",
            Self::Asio => "ASIO",
            Self::WasapiShared => "WASAPI shared",
            Self::WasapiExclusive => "WASAPI exclusive",
            Self::CoreAudioShared => "CoreAudio shared",
            Self::CoreAudioHog => "CoreAudio hog",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DsdRate {
    Dsd64,
    Dsd128,
    Dsd256,
    Dsd512,
    Dsd1024,
}

impl DsdRate {
    pub const ALL: [DsdRate; 5] = [
        Self::Dsd64,
        Self::Dsd128,
        Self::Dsd256,
        Self::Dsd512,
        Self::Dsd1024,
    ];
    pub fn bit_rate(self) -> u32 {
        self.native_hz()
    }
    pub fn word_rate(self) -> u32 {
        self.native_hz() / 32
    }
    pub fn dop_rate(self) -> u32 {
        self.native_hz() / 16
    }
    pub fn from_bit_rate(hz: u32) -> Option<Self> {
        Self::from_native_hz(hz)
    }
    pub fn native_hz(self) -> u32 {
        match self {
            Self::Dsd64 => 2_822_400,
            Self::Dsd128 => 5_644_800,
            Self::Dsd256 => 11_289_600,
            Self::Dsd512 => 22_579_200,
            Self::Dsd1024 => 45_158_400,
        }
    }
    pub fn from_native_hz(hz: u32) -> Option<Self> {
        match hz {
            2_822_400 => Some(Self::Dsd64),
            5_644_800 => Some(Self::Dsd128),
            11_289_600 => Some(Self::Dsd256),
            22_579_200 => Some(Self::Dsd512),
            45_158_400 => Some(Self::Dsd1024),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Dsd64 => "DSD64",
            Self::Dsd128 => "DSD128",
            Self::Dsd256 => "DSD256",
            Self::Dsd512 => "DSD512",
            Self::Dsd1024 => "DSD1024",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProbeConfidence {
    Exact,
    DriverReported,
    ViaMixer,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Transport {
    Usb,
    Pci,
    Hdmi,
    BuiltIn,
    Bluetooth,
    Virtual,
    Network,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PcmFormatInfo {
    pub bits: u8,
    pub float: bool,
    pub packed_24: bool,
    pub channels: Vec<u16>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PcmCapabilities {
    pub formats: Vec<PcmFormatInfo>,
    pub min_bits: u8,
    pub max_bits: u8,
    pub min_rate: u32,
    pub max_rate: u32,
    pub rates: Vec<u32>,
    pub channels_min: u8,
    pub channels_max: u8,
    pub float_supported: bool,
}

impl PcmCapabilities {
    pub fn has_data(&self) -> bool {
        self.max_bits > 0 || self.max_rate > 0 || !self.formats.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DsdCapabilities {
    pub native: Vec<DsdRate>,
    pub dop_rates: Vec<u32>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioInterfaceReport {
    pub handle: String,
    pub name: String,
    pub path: OutputPath,
    pub driver: Option<String>,
    pub transport: Transport,
    pub confidence: ProbeConfidence,
    pub pcm: PcmCapabilities,
    pub dsd: DsdCapabilities,
    pub warnings: Vec<String>,
    pub scanned_at: std::time::Instant,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OutputDevice {
    pub raw_name: String,
    pub display_name: String,
    pub is_default: bool,
    /// cpal host id, e.g. "alsa", "wasapi" or (when built with --features asio) "asio".
    pub host_id: String,
    pub interface_id: String,
    pub path: OutputPath,
}

impl OutputDevice {
    pub(crate) fn wasapi_variant(&self, path: OutputPath) -> Option<Self> {
        if !matches!(
            self.path,
            OutputPath::WasapiShared | OutputPath::WasapiExclusive
        ) || !matches!(path, OutputPath::WasapiShared | OutputPath::WasapiExclusive)
            || self.interface_id.is_empty()
        {
            return None;
        }
        let mut d = self.clone();
        d.path = path;
        d.display_name = super::device::host_display_name(path, &self.raw_name);
        d.is_default = self.is_default && path == OutputPath::WasapiShared;
        Some(d)
    }

    pub(crate) fn coreaudio_variant(&self, path: OutputPath) -> Option<Self> {
        if !matches!(
            self.path,
            OutputPath::CoreAudioShared | OutputPath::CoreAudioHog
        ) || !matches!(path, OutputPath::CoreAudioShared | OutputPath::CoreAudioHog)
            || self.interface_id.is_empty()
        {
            return None;
        }
        let mut d = self.clone();
        d.path = path;
        d.display_name = super::device::host_display_name(path, &self.raw_name);
        d.is_default = self.is_default && path == OutputPath::CoreAudioShared;
        Some(d)
    }

    pub fn is_direct(&self) -> bool {
        self.path.is_direct()
    }

    pub fn key(&self) -> String {
        let id = if self.interface_id.is_empty() {
            &self.raw_name
        } else {
            &self.interface_id
        };
        format!("{}|{}|{}", self.host_id, self.path.key(), id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DsdMode {
    /// Decode DSD to high-rate PCM for every DAC.
    #[default]
    Pcm,
    /// Stream DSD over PCM (DoP) markers at DSD-rate/16 to DoP-capable DACs.
    Dop,
    /// Stream raw DSD words via Linux ALSA `hw:` (DSD_U32_BE).
    Native,
}

impl DsdMode {
    pub fn key(self) -> &'static str {
        match self {
            Self::Pcm => "pcm",
            Self::Dop => "dop",
            Self::Native => "native",
        }
    }
    pub fn from_key(key: &str) -> Self {
        match key.trim().to_ascii_lowercase().as_str() {
            "pcm" => Self::Pcm,
            "native" => Self::Native,
            _ => Self::Dop,
        }
    }
}

#[derive(Clone, Debug)]
pub struct OutputInfo {
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub format_label: String,
    pub format_bits: u8,
    pub source_rate: u32,
    pub source_bit_depth: u8,
    pub resampled: bool,
    pub bit_perfect: bool,
    /// True when the stream uses DoP (DSD over PCM) to a compatible DAC.
    pub dop_active: bool,
    /// True when raw DSD words are streamed via Linux ALSA `hw:`.
    pub native_dsd_active: bool,
    /// True when the experimental MP3 enhancer is active on this stream.
    pub mp3_enhance_active: bool,
    pub path: OutputPath,
    pub path_fallback: Option<String>,
    /// True when the output stream uses an integer sample format.
    pub integer_format: bool,
}

impl OutputInfo {
    pub fn is_direct_dsd(&self) -> bool {
        self.dop_active || self.native_dsd_active
    }
}

/// DSD→PCM decimation factor for the non-DoP fallback path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DsdPcmRatio {
    /// Output at DSD/16 (DSD64 → 176.4 kHz): maximum device compatibility.
    #[default]
    X16,
    /// Output at DSD/8 (DSD64 → 352.8 kHz): wider passband, higher output rate.
    X8,
}

impl DsdPcmRatio {
    pub fn decimation(self) -> u32 {
        match self {
            Self::X16 => 16,
            Self::X8 => 8,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::X16 => "16×",
            Self::X8 => "8×",
        }
    }

    pub fn is_x8(self) -> bool {
        matches!(self, Self::X8)
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::X16 => "x16",
            Self::X8 => "x8",
        }
    }

    pub fn from_key(key: &str) -> Self {
        if key.eq_ignore_ascii_case("x8") || key == "8" {
            Self::X8
        } else {
            Self::X16
        }
    }
}

// ── Parametric EQ ───────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PeqFilterKind {
    #[default]
    Peaking,
    LowShelf,
    HighShelf,
    HighPass,
    LowPass,
}

impl PeqFilterKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Peaking => crate::i18n::t("audio.peq.kind_peaking"),
            Self::LowShelf => crate::i18n::t("audio.peq.kind_low_shelf"),
            Self::HighShelf => crate::i18n::t("audio.peq.kind_high_shelf"),
            Self::HighPass => crate::i18n::t("audio.peq.kind_high_pass"),
            Self::LowPass => crate::i18n::t("audio.peq.kind_low_pass"),
        }
    }

    pub fn uses_gain(self) -> bool {
        !matches!(self, Self::HighPass | Self::LowPass)
    }

    pub fn uses_q(self) -> bool {
        matches!(self, Self::Peaking | Self::LowShelf | Self::HighShelf)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PeqChannel {
    #[default]
    Both,
    Left,
    Right,
}

impl PeqChannel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Both => crate::i18n::t("audio.peq.channel_both"),
            Self::Left => crate::i18n::t("audio.peq.channel_left"),
            Self::Right => crate::i18n::t("audio.peq.channel_right"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeqBand {
    pub enabled: bool,
    pub kind: PeqFilterKind,
    pub freq_hz: f32,
    pub gain_db: f32,
    pub q: f32,
    /// 6, 12, 24, 36 or 48 dB/oct for HPF/LPF (1..8 Butterworth order).
    pub slope_db_oct: u8,
    pub channel: PeqChannel,
}

impl Default for PeqBand {
    fn default() -> Self {
        Self {
            enabled: true,
            kind: PeqFilterKind::Peaking,
            freq_hz: 1000.0,
            gain_db: 0.0,
            q: 1.4,
            slope_db_oct: 12,
            channel: PeqChannel::Both,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeqSettings {
    pub enabled: bool,
    pub bands: Vec<PeqBand>,
}

impl Default for PeqSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            bands: vec![
                PeqBand {
                    freq_hz: 100.0,
                    q: 1.0,
                    ..Default::default()
                },
                PeqBand {
                    freq_hz: 1000.0,
                    q: 1.4,
                    ..Default::default()
                },
                PeqBand {
                    kind: PeqFilterKind::HighShelf,
                    freq_hz: 8000.0,
                    gain_db: 0.0,
                    q: 0.7,
                    ..Default::default()
                },
            ],
        }
    }
}

impl PeqBand {
    pub fn is_active(&self) -> bool {
        if !self.enabled {
            return false;
        }
        match self.kind {
            PeqFilterKind::Peaking | PeqFilterKind::LowShelf | PeqFilterKind::HighShelf => {
                self.gain_db.is_finite() && self.gain_db.abs() > 0.05
            }
            PeqFilterKind::HighPass | PeqFilterKind::LowPass => true,
        }
    }
}

impl PeqSettings {
    pub fn is_active(&self) -> bool {
        self.enabled && self.bands.iter().any(PeqBand::is_active)
    }
}

// ── Output format / DSD ────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutputRatePolicy {
    #[default]
    SourceRate,
    DeviceDefault,
    Fixed,
}

impl OutputRatePolicy {
    pub fn label(self) -> &'static str {
        match self {
            Self::SourceRate => crate::i18n::t("audio.output.rate_source"),
            Self::DeviceDefault => crate::i18n::t("audio.output.rate_device"),
            Self::Fixed => crate::i18n::t("audio.output.rate_fixed"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutputBitDepth {
    #[default]
    Auto,
    Bits16,
    Bits24,
    Bits32,
    Float32,
}

impl OutputBitDepth {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => crate::i18n::t("audio.output.bit_auto"),
            Self::Bits16 => crate::i18n::t("audio.output.bit_16"),
            Self::Bits24 => crate::i18n::t("audio.output.bit_24"),
            Self::Bits32 => crate::i18n::t("audio.output.bit_32"),
            Self::Float32 => crate::i18n::t("audio.output.bit_float"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ResamplerQuality {
    #[default]
    Standard,
    High,
}

impl ResamplerQuality {
    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => crate::i18n::t("audio.output.resampler_standard"),
            Self::High => crate::i18n::t("audio.output.resampler_high"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputFormatSettings {
    pub rate_policy: OutputRatePolicy,
    pub fixed_rate: u32,
    pub bit_depth: OutputBitDepth,
    pub dither: bool,
    pub resampler_quality: ResamplerQuality,
}

impl Default for OutputFormatSettings {
    fn default() -> Self {
        Self {
            rate_policy: OutputRatePolicy::SourceRate,
            fixed_rate: 48_000,
            bit_depth: OutputBitDepth::Auto,
            dither: false,
            resampler_quality: ResamplerQuality::Standard,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DopDspPolicy {
    /// If DSP or non-unity volume is active, DSD plays through DSD→PCM FIR
    /// instead of DoP so the processing is not silently lost.
    #[default]
    AutoPcm,
    /// Keep DoP intact; DSP/volume controls are bypassed and reported in UI.
    BlockDsp,
}

impl DopDspPolicy {
    pub fn label(self) -> &'static str {
        match self {
            Self::AutoPcm => crate::i18n::t("audio.output.dop_policy_auto"),
            Self::BlockDsp => crate::i18n::t("audio.output.dop_policy_pure"),
        }
    }
}

// ── Volume, leveling and channel controls ──────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VolumeMode {
    #[default]
    Internal,
    Disabled,
}

impl VolumeMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Internal => crate::i18n::t("audio.volume.mode_internal"),
            Self::Disabled => crate::i18n::t("audio.volume.mode_disabled"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VolumeSettings {
    pub mode: VolumeMode,
    /// Current volume in dB. 0 dB = unity.
    pub level_db: f32,
    pub startup_db: f32,
    pub muted: bool,
    pub protection: bool,
    pub clip_protection: bool,
    pub loudness: bool,
}

impl Default for VolumeSettings {
    fn default() -> Self {
        Self {
            mode: VolumeMode::Internal,
            level_db: -6.0,
            startup_db: -6.0,
            muted: false,
            protection: true,
            clip_protection: true,
            loudness: false,
        }
    }
}

impl VolumeSettings {
    pub fn clamp_db(db: f32) -> f32 {
        if db.is_finite() {
            db.clamp(-60.0, 0.0)
        } else {
            -60.0
        }
    }

    /// Apply Volume Protection: limit a sudden jump unless it is the startup value.
    pub fn protected_target(&self, current_db: f32, target_db: f32) -> f32 {
        let target = Self::clamp_db(target_db);
        if self.protection && (target - current_db).abs() > 12.0 {
            current_db + (target - current_db).clamp(-12.0, 12.0)
        } else {
            target
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LevelingMode {
    #[default]
    Off,
    Track,
    Album,
}

impl LevelingMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => crate::i18n::t("common.disabled"),
            Self::Track => crate::i18n::t("audio.volume.leveling_track"),
            Self::Album => crate::i18n::t("audio.volume.leveling_album"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LevelingSettings {
    pub mode: LevelingMode,
    /// EBU R128 target loudness, LUFS.
    pub target_lufs: f32,
    pub prevent_clipping: bool,
}

impl Default for LevelingSettings {
    fn default() -> Self {
        Self {
            mode: LevelingMode::Off,
            target_lufs: -23.0,
            prevent_clipping: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelSettings {
    /// -1.0 = left, +1.0 = right.
    pub balance: f32,
    pub mono: bool,
    pub invert_left: bool,
    pub invert_right: bool,
}

impl Default for ChannelSettings {
    fn default() -> Self {
        Self {
            balance: 0.0,
            mono: false,
            invert_left: false,
            invert_right: false,
        }
    }
}

impl ChannelSettings {
    pub fn is_active(&self) -> bool {
        self.mono || self.invert_left || self.invert_right || self.balance.abs() > 0.001
    }
}

// ── Headphone crossfeed & future room correction ──────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CrossfeedPreset {
    #[default]
    Subtle,
    Standard,
    StandardPlus,
    Pronounced,
    PronouncedPlus,
}

impl CrossfeedPreset {
    pub const ALL: [Self; 5] = [
        Self::Subtle,
        Self::Standard,
        Self::StandardPlus,
        Self::Pronounced,
        Self::PronouncedPlus,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Subtle => crate::i18n::t("audio.crossfeed.preset_subtle"),
            Self::Standard => crate::i18n::t("audio.crossfeed.preset_standard"),
            Self::StandardPlus => crate::i18n::t("audio.crossfeed.preset_standard_plus"),
            Self::Pronounced => crate::i18n::t("audio.crossfeed.preset_pronounced"),
            Self::PronouncedPlus => crate::i18n::t("audio.crossfeed.preset_pronounced_plus"),
        }
    }
    /// (delay ms, low-pass cutoff Hz, crossfeed mix)
    pub fn params(self) -> (f32, f32, f32) {
        match self {
            Self::Subtle => (0.20, 900.0, 0.15),
            Self::Standard => (0.30, 800.0, 0.25),
            Self::StandardPlus => (0.35, 750.0, 0.32),
            Self::Pronounced => (0.45, 700.0, 0.40),
            Self::PronouncedPlus => (0.55, 650.0, 0.48),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CrossfeedSettings {
    pub enabled: bool,
    pub preset: CrossfeedPreset,
}

impl Default for CrossfeedSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            preset: CrossfeedPreset::Standard,
        }
    }
}

/// Reserved settings for Convolution / Room Correction (implemented later).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RoomSettings {
    pub enabled: bool,
    pub impulse_path: Option<std::path::PathBuf>,
    pub normalize_filter: bool,
}

/// User-saved equalizer preset (graphic + parametric + shared preamp).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EqPreset {
    pub name: String,
    pub eq: EqSettings,
    pub peq: PeqSettings,
    pub preamp_db: f32,
    pub auto_headroom: bool,
}

impl Default for EqPreset {
    fn default() -> Self {
        Self {
            name: String::new(),
            eq: EqSettings::default(),
            peq: PeqSettings::default(),
            preamp_db: 0.0,
            auto_headroom: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mp3EnhanceSettings {
    pub enabled: bool,
    pub master_mix: f32,
    pub air: f32,
    pub softness: f32,
    pub drive: f32,
    pub cutoff_hz: Option<u32>,
    pub limiter_ceiling_db: f32,
}

impl Default for Mp3EnhanceSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            master_mix: 0.35,
            air: 0.20,
            softness: 0.20,
            drive: 0.30,
            cutoff_hz: None,
            limiter_ceiling_db: -1.0,
        }
    }
}

impl Mp3EnhanceSettings {
    pub fn soft() -> Self {
        Self {
            enabled: true,
            ..Self::default()
        }
    }
    pub fn medium() -> Self {
        Self {
            enabled: true,
            master_mix: 0.60,
            air: 0.40,
            softness: 0.35,
            drive: 0.45,
            ..Self::default()
        }
    }
    pub fn cutoff_hz_or_auto(self, bitrate_kbps: u16) -> u32 {
        self.cutoff_hz
            .unwrap_or_else(|| estimated_mp3_cutoff_hz(bitrate_kbps))
            .clamp(8_000, 20_000)
    }
    pub fn active_for(self, bitrate_kbps: u16, sample_rate: u32) -> bool {
        if !self.enabled || self.master_mix <= 0.0 {
            return false;
        }
        let auto_gated = self.cutoff_hz.is_none() && bitrate_kbps > 160;
        if auto_gated {
            return false;
        }
        let cutoff = self.cutoff_hz_or_auto(bitrate_kbps);
        let air_ok = self.air > 0.0 && (cutoff as f32) < 0.42 * sample_rate as f32;
        self.softness > 0.0 || air_ok
    }
}

pub fn estimated_mp3_cutoff_hz(bitrate_kbps: u16) -> u32 {
    match bitrate_kbps {
        0 => 16_000,
        r if r <= 64 => 11_000,
        r if r <= 96 => 14_500,
        r if r <= 128 => 16_000,
        r if r <= 160 => 17_500,
        r if r <= 192 => 19_000,
        _ => 20_000,
    }
}

// ── Complete audio settings (persisted to settings.json) ───────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub device_key: String,
    pub native_output: bool,
    /// Decoded read-ahead ring size in MiB (clamped to 50..=500).
    #[serde(default = "default_readahead_mb")]
    pub readahead_mb: u32,
    pub dsd_mode: DsdMode,
    pub dsd_pcm_ratio: DsdPcmRatio,
    pub mp3_enhance: Mp3EnhanceSettings,
    pub dop_dsp_policy: DopDspPolicy,
    pub output_format: OutputFormatSettings,
    pub eq: EqSettings,
    pub eq_preset: usize,
    pub peq: PeqSettings,
    pub presets: Vec<EqPreset>,
    pub preamp_db: f32,
    pub auto_headroom: bool,
    pub channel: ChannelSettings,
    pub volume: VolumeSettings,
    pub leveling: LevelingSettings,
    pub crossfeed: CrossfeedSettings,
    pub room: RoomSettings,
}

pub(crate) fn default_readahead_mb() -> u32 {
    100
}

pub(crate) const MIN_READAHEAD_MB: u32 = 50;
pub(crate) const MAX_READAHEAD_MB: u32 = 500;

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            device_key: String::new(),
            native_output: false,
            readahead_mb: default_readahead_mb(),
            dsd_mode: DsdMode::Dop,
            dsd_pcm_ratio: DsdPcmRatio::X16,
            mp3_enhance: Mp3EnhanceSettings::default(),
            dop_dsp_policy: DopDspPolicy::AutoPcm,
            output_format: OutputFormatSettings::default(),
            eq: EqSettings::default(),
            eq_preset: 0,
            peq: PeqSettings::default(),
            presets: Vec::new(),
            preamp_db: 0.0,
            auto_headroom: false,
            channel: ChannelSettings::default(),
            volume: VolumeSettings::default(),
            leveling: LevelingSettings::default(),
            crossfeed: CrossfeedSettings::default(),
            room: RoomSettings::default(),
        }
    }
}

impl AudioSettings {
    pub fn eq_any_active(&self) -> bool {
        self.eq.is_active() || self.peq.is_active()
    }

    pub fn preamp_active(&self) -> bool {
        self.auto_headroom || (self.preamp_db.is_finite() && self.preamp_db.abs() > 0.05)
    }

    /// True when any PCM-domain DSP block (besides plain output gain) is active.
    pub fn dsp_active(&self) -> bool {
        self.eq_any_active()
            || self.preamp_active()
            || self.channel.is_active()
            || self.crossfeed.enabled
            || self.volume.loudness
            || self.leveling.mode != LevelingMode::Off
    }

    /// True when gain differs from unity or mute is active.
    pub fn volume_active(&self) -> bool {
        self.volume.muted
            || (self.volume.mode == VolumeMode::Internal && self.volume.level_db.abs() > 0.01)
    }

    pub fn volume_linear(&self) -> f32 {
        if self.volume.muted {
            0.0
        } else if self.volume.mode == VolumeMode::Disabled {
            1.0
        } else {
            10f32.powf(VolumeSettings::clamp_db(self.volume.level_db) / 20.0)
        }
    }

    pub fn readahead_mb_clamped(&self) -> u32 {
        self.readahead_mb.clamp(MIN_READAHEAD_MB, MAX_READAHEAD_MB)
    }

    pub fn readahead_bytes(&self) -> usize {
        self.readahead_mb_clamped() as usize * 1024 * 1024
    }

    pub fn device_matches(&self, device: &OutputDevice) -> bool {
        if self.device_key.is_empty() {
            return false;
        }
        if self.device_key.matches('|').count() == 1 {
            return self.device_key == format!("{}|{}", device.host_id, device.raw_name);
        }
        self.device_key == device.key()
    }

    pub fn device_index(&self, devices: &[OutputDevice]) -> Option<usize> {
        let mut matches = devices
            .iter()
            .enumerate()
            .filter(|(_, d)| self.device_matches(d));
        let (first, d) = matches.next()?;
        if d.is_direct() {
            return Some(first);
        }
        Some(
            matches
                .find(|(_, d)| d.is_direct())
                .map_or(first, |(i, _)| i),
        )
    }
}
