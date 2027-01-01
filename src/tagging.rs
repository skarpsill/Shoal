//! Tag reading and writing on top of `lofty` without any UI dependencies.
//!
//! The module exposes a stable, serialisable [`TagSnapshot`] of every text
//! field in a file's tags, plus a safe writer that
//! - configures ID3v2.4/UTF-8 by default (ID3v2.3/UTF-16 optionally),
//! - preserves pictures, comments/lyrics language and description, track and
//!   disc numbers, genres and any format-specific frames the snapshot does not
//!   model directly,
//! - never writes Cyrillic/Japanese into ID3v1,
//! - performs the replacement atomically and verifies the result before
//!   touching the original file.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::{FileType, TaggedFileExt};
use lofty::prelude::{ItemKey, TagExt};
use lofty::probe::Probe;
use lofty::tag::{ItemValue, Tag, TagItem, TagType};
use serde::{Deserialize, Serialize};

/// Container formats understood by the tag layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TagFormat {
    Mp3,
    Aac,
    Flac,
    Ogg,
    Opus,
    Speex,
    Mp4,
    Wav,
    Aiff,
    Ape,
    WavPack,
    Musepack,
    Dsf,
    Dff,
    Unknown,
}

impl TagFormat {
    pub fn from_file_type(file_type: FileType) -> Self {
        match file_type {
            FileType::Mpeg => Self::Mp3,
            FileType::Aac => Self::Aac,
            FileType::Flac => Self::Flac,
            FileType::Vorbis => Self::Ogg,
            FileType::Opus => Self::Opus,
            FileType::Speex => Self::Speex,
            FileType::Mp4 => Self::Mp4,
            FileType::Wav => Self::Wav,
            FileType::Aiff => Self::Aiff,
            FileType::Ape => Self::Ape,
            FileType::WavPack => Self::WavPack,
            FileType::Mpc => Self::Musepack,
            FileType::Dsf => Self::Dsf,
            FileType::Dff => Self::Dff,
            _ => Self::Unknown,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Aac => "aac",
            Self::Flac => "flac",
            Self::Ogg => "ogg",
            Self::Opus => "opus",
            Self::Speex => "speex",
            Self::Mp4 => "mp4",
            Self::Wav => "wav",
            Self::Aiff => "aiff",
            Self::Ape => "ape",
            Self::WavPack => "wv",
            Self::Musepack => "mpc",
            Self::Dsf => "dsf",
            Self::Dff => "dff",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for TagFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Tag flavours exposed by `lofty`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TagKind {
    Id3v1,
    Id3v2,
    Ape,
    VorbisComments,
    Mp4Ilst,
    RiffInfo,
    AiffText,
    DffText,
    Lyrics3,
    Lyrics3v2,
    Other,
}

impl TagKind {
    pub fn from_tag_type(tag_type: TagType) -> Self {
        match tag_type {
            TagType::Id3v1 => Self::Id3v1,
            TagType::Id3v2 => Self::Id3v2,
            TagType::Ape => Self::Ape,
            TagType::VorbisComments => Self::VorbisComments,
            TagType::Mp4Ilst => Self::Mp4Ilst,
            TagType::RiffInfo => Self::RiffInfo,
            TagType::AiffText => Self::AiffText,
            TagType::DffText => Self::DffText,
            TagType::Lyrics3 => Self::Lyrics3,
            TagType::Lyrics3v2 => Self::Lyrics3v2,
            _ => Self::Other,
        }
    }

    pub fn to_tag_type(self) -> Option<TagType> {
        Some(match self {
            Self::Id3v1 => TagType::Id3v1,
            Self::Id3v2 => TagType::Id3v2,
            Self::Ape => TagType::Ape,
            Self::VorbisComments => TagType::VorbisComments,
            Self::Mp4Ilst => TagType::Mp4Ilst,
            Self::RiffInfo => TagType::RiffInfo,
            Self::AiffText => TagType::AiffText,
            Self::DffText => TagType::DffText,
            Self::Lyrics3 => TagType::Lyrics3,
            Self::Lyrics3v2 => TagType::Lyrics3v2,
            Self::Other => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Id3v1 => "id3v1",
            Self::Id3v2 => "id3v2",
            Self::Ape => "ape",
            Self::VorbisComments => "vorbis",
            Self::Mp4Ilst => "mp4",
            Self::RiffInfo => "riff",
            Self::AiffText => "aiff",
            Self::DffText => "dff",
            Self::Lyrics3 => "lyrics3",
            Self::Lyrics3v2 => "lyrics3v2",
            Self::Other => "other",
        }
    }
}

impl fmt::Display for TagKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Version of an ID3v2 tag as found in the file header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Id3v2Version {
    V2,
    V3,
    V4,
}

impl Id3v2Version {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::V2 => "2.2",
            Self::V3 => "2.3",
            Self::V4 => "2.4",
        }
    }
}

impl fmt::Display for Id3v2Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ID3v2.{}", self.as_str())
    }
}

/// One text field of a tag.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TagField {
    /// Stable report key, e.g. `title`, `artist`, `album`, `comment`.
    pub key: String,
    /// UTF-8 text value as read by `lofty` (legacy bytes may still be
    /// represented as Latin-1 characters; use
    /// [`crate::legacy_text::latin1_bytes`] to recover them).
    pub value: String,
    /// ISO-639-2 language code for comments/lyrics when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Comment/lyric description or other frame qualifier.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

impl TagField {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
            language: None,
            description: String::new(),
        }
    }
}

/// Text fields of a single tag in the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagData {
    pub kind: TagKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id3v2_version: Option<Id3v2Version>,
    pub fields: Vec<TagField>,
    /// Number of pictures in the tag (0 when cover art was not parsed).
    #[serde(default)]
    pub picture_count: usize,
}

impl TagData {
    /// First field with the given key.
    pub fn field(&self, key: &str) -> Option<&TagField> {
        self.fields.iter().find(|field| field.key == key)
    }

    /// Mutable access to the first field with the given key.
    pub fn field_mut(&mut self, key: &str) -> Option<&mut TagField> {
        self.fields.iter_mut().find(|field| field.key == key)
    }
}

/// Snapshot of every tag in a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagSnapshot {
    pub format: TagFormat,
    pub tags: Vec<TagData>,
}

impl TagSnapshot {
    pub fn tag(&self, kind: TagKind) -> Option<&TagData> {
        self.tags.iter().find(|tag| tag.kind == kind)
    }

    pub fn tag_mut(&mut self, kind: TagKind) -> Option<&mut TagData> {
        self.tags.iter_mut().find(|tag| tag.kind == kind)
    }
}

/// Options for reading tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TagReadOptions {
    /// Parse embedded pictures. Off for scans to avoid loading megabytes of
    /// cover art per file.
    pub include_cover_art: bool,
}

impl Default for TagReadOptions {
    fn default() -> Self {
        Self {
            include_cover_art: false,
        }
    }
}

/// Options controlling tag writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TagWriteOptions {
    /// Write ID3v2.3 using UTF-16 instead of ID3v2.4/UTF-8.
    pub use_id3v23: bool,
    /// Leave an existing ID3v1 tag untouched instead of removing it when a
    /// modern ID3v2 tag is written.
    pub keep_id3v1: bool,
}

impl Default for TagWriteOptions {
    fn default() -> Self {
        Self {
            use_id3v23: false,
            keep_id3v1: false,
        }
    }
}

/// Outcome of a [`write_tags`] call.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TagWriteReport {
    /// Whether the file was actually rewritten.
    pub written: bool,
    /// Number of text fields whose value changed.
    pub changed_fields: usize,
    /// Whether a conflicting ID3v1 tag was removed.
    pub removed_id3v1: bool,
    /// Non-fatal issues encountered while writing.
    pub warnings: Vec<String>,
}

/// Errors from reading or writing tags.
#[derive(Debug)]
pub enum TagError {
    Io(io::Error),
    UnsupportedFormat,
    Parse(String),
    InvalidSnapshot(String),
    ReadOnly,
    Write(String),
    Verify(String),
}

impl fmt::Display for TagError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "I/O error: {err}"),
            Self::UnsupportedFormat => f.write_str("unsupported audio format"),
            Self::Parse(msg) => write!(f, "failed to parse tags: {msg}"),
            Self::InvalidSnapshot(msg) => write!(f, "invalid tag snapshot: {msg}"),
            Self::ReadOnly => f.write_str("file is read-only"),
            Self::Write(msg) => write!(f, "failed to write tags: {msg}"),
            Self::Verify(msg) => write!(f, "failed to verify written tags: {msg}"),
        }
    }
}

impl std::error::Error for TagError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for TagError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

/// Read a file's tag snapshot without loading cover art.
pub fn read_tags(path: &Path) -> Result<TagSnapshot, TagError> {
    read_tags_with_options(path, &TagReadOptions::default())
}

/// Read a file's tag snapshot with explicit options.
pub fn read_tags_with_options(
    path: &Path,
    options: &TagReadOptions,
) -> Result<TagSnapshot, TagError> {
    let parse_options = ParseOptions::new().read_cover_art(options.include_cover_art);
    let (tagged, _format) = read_tagged_file(path, parse_options)?;
    snapshot_from_tagged_file(path, &tagged)
}

/// Write a corrected snapshot back to `path`.
pub fn write_tags(
    path: &Path,
    snapshot: &TagSnapshot,
    options: &TagWriteOptions,
) -> Result<TagWriteReport, TagError> {
    let metadata = fs::metadata(path)?;
    if metadata.permissions().readonly() {
        return Err(TagError::ReadOnly);
    }

    // Parse with cover art so that rewriting a tag preserves all pictures.
    let parse_options = ParseOptions::new();
    let (mut tagged, format) = read_tagged_file(path, parse_options)?;
    if format != snapshot.format {
        return Err(TagError::InvalidSnapshot(format!(
            "format mismatch: file is {format}, snapshot is {}",
            snapshot.format
        )));
    }
    let fresh = snapshot_from_tagged_file(path, &tagged)?;

    let mut report = TagWriteReport::default();
    let mut dirty: Vec<TagKind> = Vec::new();
    let mut expected: Vec<ExpectedTag> = Vec::new();
    let mut remove_id3v1 = false;

    if format == TagFormat::Mp3 {
        let fresh_v2 = fresh.tag(TagKind::Id3v2);
        let fresh_v1 = fresh.tag(TagKind::Id3v1);
        let snap_v2 = snapshot.tag(TagKind::Id3v2);
        let snap_v1 = snapshot.tag(TagKind::Id3v1);

        let v1_changes = match (snap_v1, fresh_v1) {
            (Some(s), Some(f)) => count_field_changes(&f.fields, &s.fields),
            (Some(s), None) => s.fields.len(),
            _ => 0,
        };

        // If the file already has ID3v2, merge repaired ID3v1 fields into it
        // where the ID3v2 field still carries the same legacy value (or is
        // missing). A correct ID3v2 value always wins.
        let mut desired_v2: Option<Vec<TagField>> = snap_v2.map(|tag| tag.fields.clone());
        if let (Some(fresh_v2), Some(fresh_v1), Some(snap_v1), Some(desired)) = (
            fresh_v2,
            fresh_v1,
            snap_v1,
            desired_v2.as_mut(),
        ) {
            for (index, field) in snap_v1.fields.iter().enumerate() {
                let old_value = fresh_v1.fields.get(index).map(|f| f.value.as_str());
                if old_value == Some(field.value.as_str()) {
                    continue;
                }
                if let Some(slot) = desired.iter_mut().find(|candidate| {
                    candidate.key == field.key
                        && candidate.language == field.language
                        && candidate.description == field.description
                }) {
                    let current_v2 = fresh_v2
                        .fields
                        .iter()
                        .find(|candidate| candidate.key == field.key)
                        .map(|candidate| candidate.value.as_str());
                    if current_v2 == old_value {
                        slot.value = field.value.clone();
                    }
                } else if !fresh_v2.fields.iter().any(|f| f.key == field.key) {
                    desired.push(field.clone());
                }
            }
        }

        let v2_changes = match (&desired_v2, fresh_v2) {
            (Some(desired), Some(f)) => count_field_changes(&f.fields, desired),
            (Some(desired), None) => desired.len(),
            _ => 0,
        };

        if let Some(desired) = desired_v2.filter(|_| v2_changes > 0) {
            if fresh_v2.is_some() {
                let tag = tagged
                    .tag_mut(TagType::Id3v2)
                    .ok_or_else(|| TagError::Write("ID3v2 tag missing".into()))?;
                let changed = apply_fields_to_tag(tag, &desired)?;
                report.changed_fields += changed;
                expected.push(ExpectedTag {
                    kind: TagKind::Id3v2,
                    fields: desired,
                    picture_count: fresh_v2.map(|t| t.picture_count).unwrap_or(0),
                });
                dirty.push(TagKind::Id3v2);
            } else {
                let tag = build_tag(TagKind::Id3v2, &desired)?;
                report.changed_fields += desired.len();
                expected.push(ExpectedTag {
                    kind: TagKind::Id3v2,
                    fields: desired,
                    picture_count: 0,
                });
                tagged.insert_tag(tag);
                dirty.push(TagKind::Id3v2);
            }
        }

        // ID3v1-only file: promote the corrected fields into a real ID3v2 tag.
        if fresh_v2.is_none() && snap_v2.is_none() && v1_changes > 0 {
            if let Some(snap_v1) = snap_v1 {
                let promoted = build_tag(TagKind::Id3v2, &snap_v1.fields)?;
                report.changed_fields += v1_changes;
                expected.push(ExpectedTag {
                    kind: TagKind::Id3v2,
                    fields: snap_v1.fields.clone(),
                    picture_count: 0,
                });
                tagged.insert_tag(promoted);
                dirty.push(TagKind::Id3v2);
            }
        }

        let writing_v2_tag = dirty.contains(&TagKind::Id3v2) || fresh_v2.is_some();
        if writing_v2_tag && fresh_v1.is_some() && !options.keep_id3v1 && report.changed_fields > 0
        {
            remove_id3v1 = true;
        }
    } else {
        for snap_tag in &snapshot.tags {
            let Some(tag_type) = snap_tag.kind.to_tag_type() else {
                continue;
            };
            if snap_tag.fields.iter().any(|f| f.value.contains('\u{FFFD}')) {
                return Err(TagError::InvalidSnapshot(format!(
                    "replacement character U+FFFD in `{}` field",
                    snap_tag.kind
                )));
            }
            let fresh_tag = fresh.tags.iter().find(|tag| tag.kind == snap_tag.kind);
            let changes = match fresh_tag {
                Some(fresh_tag) => count_field_changes(&fresh_tag.fields, &snap_tag.fields),
                None => snap_tag.fields.len(),
            };
            if changes == 0 {
                continue;
            }
            if !tagged.tag_support(tag_type).is_writable() {
                report.warnings.push(format!(
                    "tag {} is not writable in {}; skipped",
                    snap_tag.kind, path.display()
                ));
                continue;
            }
            if snap_tag.kind == TagKind::Id3v1
                && snap_tag
                    .fields
                    .iter()
                    .any(|f| f.value.chars().any(|ch| ch as u32 > 0xFF))
            {
                report.warnings.push(format!(
                    "ID3v1 tag in {} cannot represent non-Latin-1 text; skipped",
                    path.display()
                ));
                continue;
            }

            if fresh_tag.is_some() {
                let tag = tagged
                    .tag_mut(tag_type)
                    .ok_or_else(|| TagError::Write(format!("{} tag missing", snap_tag.kind)))?;
                let changed = apply_fields_to_tag(tag, &snap_tag.fields)?;
                report.changed_fields += changed;
                expected.push(ExpectedTag {
                    kind: snap_tag.kind,
                    fields: snap_tag.fields.clone(),
                    picture_count: fresh_tag.map(|t| t.picture_count).unwrap_or(0),
                });
                dirty.push(snap_tag.kind);
            } else {
                let tag = build_tag(snap_tag.kind, &snap_tag.fields)?;
                report.changed_fields += snap_tag.fields.len();
                expected.push(ExpectedTag {
                    kind: snap_tag.kind,
                    fields: snap_tag.fields.clone(),
                    picture_count: 0,
                });
                tagged.insert_tag(tag);
                dirty.push(snap_tag.kind);
            }
        }
    }

    if report.changed_fields == 0 && !remove_id3v1 {
        return Ok(report);
    }

    let dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let suffix = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| format!(".{ext}"))
        .unwrap_or_default();
    let temp = tempfile::Builder::new()
        .prefix(".shoal-tags-")
        .suffix(&suffix)
        .tempfile_in(dir)?;
    let temp_path = temp.into_temp_path();
    fs::copy(path, &temp_path)?;
    fs::set_permissions(&temp_path, metadata.permissions())?;

    let mut write_options = WriteOptions::new();
    write_options.use_id3v23(options.use_id3v23);
    write_options.lossy_text_encoding(false);
    write_options.implicit_truncation(false);

    for kind in &dirty {
        let Some(tag_type) = kind.to_tag_type() else {
            continue;
        };
        let tag = tagged
            .tag(tag_type)
            .ok_or_else(|| TagError::Write(format!("{kind} tag missing")))?;
        tag.save_to_path(&temp_path, write_options)
            .map_err(|err| TagError::Write(describe_error(&err)))?;
    }
    if remove_id3v1 {
        TagType::Id3v1
            .remove_from_path(&temp_path, write_options)
            .map_err(|err| TagError::Write(describe_error(&err)))?;
    }

    let after = read_tags_with_options(
        &temp_path,
        &TagReadOptions {
            include_cover_art: true,
        },
    )
    .map_err(|err| TagError::Verify(err.to_string()))?;
    if remove_id3v1 && after.tag(TagKind::Id3v1).is_some() {
        return Err(TagError::Verify("ID3v1 tag was not removed".into()));
    }
    for expected_tag in &expected {
        let actual = after.tag(expected_tag.kind).ok_or_else(|| {
            TagError::Verify(format!("tag {} missing after write", expected_tag.kind))
        })?;
        if actual.picture_count != expected_tag.picture_count {
            return Err(TagError::Verify(format!(
                "picture count changed for {}: expected {}, got {}",
                expected_tag.kind, expected_tag.picture_count, actual.picture_count
            )));
        }
        verify_tag_fields(actual, &expected_tag.fields)?;
    }

    if let Ok(file) = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&temp_path)
    {
        let _ = file.sync_all();
    }
    temp_path
        .persist(path)
        .map_err(|err| TagError::Write(err.to_string()))?;
    report.written = true;
    report.removed_id3v1 = remove_id3v1;
    Ok(report)
}

#[derive(Debug)]
struct ExpectedTag {
    kind: TagKind,
    fields: Vec<TagField>,
    picture_count: usize,
}

fn read_tagged_file(
    path: &Path,
    parse_options: ParseOptions,
) -> Result<(lofty::file::TaggedFile, TagFormat), TagError> {
    let probe = Probe::open(path).map_err(|err| TagError::Parse(err.to_string()))?;
    let probe = probe.guess_file_type().map_err(TagError::Io)?;
    let Some(file_type) = probe.file_type() else {
        return Err(TagError::UnsupportedFormat);
    };
    let format = TagFormat::from_file_type(file_type);
    if format == TagFormat::Unknown {
        return Err(TagError::UnsupportedFormat);
    }
    let tagged = probe
        .options(parse_options)
        .read()
        .map_err(|err| TagError::Parse(describe_error(&err)))?;
    Ok((tagged, format))
}

fn snapshot_from_tagged_file(
    path: &Path,
    tagged: &lofty::file::TaggedFile,
) -> Result<TagSnapshot, TagError> {
    let format = TagFormat::from_file_type(tagged.file_type());
    let id3v2_version = raw_id3v2_version(path);
    let mut tags = Vec::new();
    for tag in tagged.tags() {
        let kind = TagKind::from_tag_type(tag.tag_type());
        let mut fields = Vec::new();
        for item in tag.items() {
            if let ItemValue::Text(text) = item.value() {
                fields.push(TagField {
                    key: field_key_name(item.key()),
                    value: text.clone(),
                    language: language_to_option(item.lang()),
                    description: item.description().to_string(),
                });
            }
        }
        tags.push(TagData {
            kind,
            id3v2_version: if kind == TagKind::Id3v2 {
                id3v2_version
            } else {
                None
            },
            fields,
            picture_count: tag.pictures().len(),
        });
    }
    Ok(TagSnapshot { format, tags })
}

fn raw_id3v2_version(path: &Path) -> Option<Id3v2Version> {
    let mut header = [0u8; 10];
    let mut file = fs::File::open(path).ok()?;
    file.read_exact(&mut header).ok()?;
    if &header[..3] != b"ID3" {
        return None;
    }
    match header[3] {
        2 => Some(Id3v2Version::V2),
        3 => Some(Id3v2Version::V3),
        4 => Some(Id3v2Version::V4),
        _ => None,
    }
}

fn field_key_name(key: ItemKey) -> String {
    match key {
        ItemKey::TrackTitle => "title".into(),
        ItemKey::TrackArtist => "artist".into(),
        ItemKey::AlbumTitle => "album".into(),
        ItemKey::AlbumArtist => "album_artist".into(),
        ItemKey::Genre => "genre".into(),
        ItemKey::Comment => "comment".into(),
        ItemKey::UnsyncLyrics => "lyrics".into(),
        ItemKey::Lyrics => "synced_lyrics".into(),
        ItemKey::TrackNumber => "track_number".into(),
        ItemKey::TrackTotal => "track_total".into(),
        ItemKey::DiscNumber => "disc_number".into(),
        ItemKey::DiscTotal => "disc_total".into(),
        ItemKey::RecordingDate => "date".into(),
        ItemKey::Year => "year".into(),
        ItemKey::Composer => "composer".into(),
        _ => debug_name_to_snake_case(&format!("{key:?}")),
    }
}

fn debug_name_to_snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (index, ch) in name.chars().enumerate() {
        if ch.is_uppercase() {
            if index > 0 {
                out.push('_');
            }
            out.extend(ch.to_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn item_key_for_field(name: &str, tag_type: TagType) -> Option<ItemKey> {
    if tag_type == TagType::Id3v2 && name == "year" {
        return Some(ItemKey::RecordingDate);
    }
    ItemKey::VARIANTS
        .iter()
        .copied()
        .find(|&key| field_key_name(key) == name)
}

fn language_to_option(lang: &[u8; 3]) -> Option<String> {
    if *lang == *b"XXX" || *lang == [0, 0, 0] {
        return None;
    }
    let text = String::from_utf8_lossy(lang).into_owned();
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

fn parse_language(language: Option<&str>) -> Result<[u8; 3], TagError> {
    let Some(language) = language else {
        return Ok(*b"XXX");
    };
    if language.is_empty() || language.eq_ignore_ascii_case("xxx") {
        return Ok(*b"XXX");
    }
    let bytes = language.as_bytes();
    if bytes.len() == 3 && bytes.iter().all(u8::is_ascii_alphanumeric) {
        Ok([bytes[0], bytes[1], bytes[2]])
    } else {
        Err(TagError::InvalidSnapshot(format!(
            "invalid ISO-639-2 language code {language:?}"
        )))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FieldIdentity {
    key: String,
    language: Option<String>,
    description: String,
}

impl FieldIdentity {
    fn from_field(field: &TagField) -> Self {
        Self {
            key: field.key.clone(),
            language: field.language.clone(),
            description: field.description.clone(),
        }
    }

    fn from_item(item: &TagItem) -> Self {
        Self {
            key: field_key_name(item.key()),
            language: language_to_option(item.lang()),
            description: item.description().to_string(),
        }
    }
}

fn count_field_changes(current: &[TagField], desired: &[TagField]) -> usize {
    let mut pending: HashMap<FieldIdentity, VecDeque<&TagField>> = HashMap::new();
    for field in desired {
        pending
            .entry(FieldIdentity::from_field(field))
            .or_default()
            .push_back(field);
    }
    let mut changes = 0;
    for field in current {
        let identity = FieldIdentity::from_field(field);
        if let Some(queue) = pending.get_mut(&identity) {
            if let Some(desired) = queue.pop_front() {
                if desired.value != field.value {
                    changes += 1;
                }
            }
        }
    }
    changes += pending.values().map(VecDeque::len).sum::<usize>();
    changes
}

fn apply_fields_to_tag(tag: &mut Tag, desired: &[TagField]) -> Result<usize, TagError> {
    let mut keys: Vec<ItemKey> = Vec::new();
    for item in tag.items() {
        if !keys.contains(&item.key()) {
            keys.push(item.key());
        }
    }
    let mut items = Vec::new();
    for key in keys {
        items.extend(tag.take(key));
    }

    let mut pending: HashMap<FieldIdentity, VecDeque<(usize, &TagField)>> = HashMap::new();
    for (index, field) in desired.iter().enumerate() {
        pending
            .entry(FieldIdentity::from_field(field))
            .or_default()
            .push_back((index, field));
    }

    let mut changed = 0usize;
    let mut kept: Vec<TagItem> = Vec::with_capacity(items.len());
    for item in items {
        let is_text = matches!(item.value(), ItemValue::Text(_));
        let desired_field = if is_text {
            let identity = FieldIdentity::from_item(&item);
            pending
                .get_mut(&identity)
                .and_then(|queue| queue.pop_front())
                .map(|(_, field)| field)
        } else {
            None
        };
        if let Some(field) = desired_field {
            let old = item.value().text().unwrap_or_default();
            if field.value != old {
                if field.value.contains('\u{FFFD}') {
                    return Err(TagError::InvalidSnapshot(format!(
                        "replacement character U+FFFD in `{}` field",
                        field.key
                    )));
                }
                changed += 1;
                let key = item.key();
                let language = *item.lang();
                let description = item.description().to_string();
                let mut replacement =
                    TagItem::new(key, ItemValue::Text(field.value.clone()));
                replacement.set_lang(language);
                replacement.set_description(description);
                kept.push(replacement);
            } else {
                kept.push(item);
            }
        } else {
            kept.push(item);
        }
    }

    let mut extras: Vec<(usize, &TagField)> = pending
        .into_values()
        .flatten()
        .collect();
    extras.sort_by_key(|(index, _)| *index);
    for (_, field) in extras {
        if field.value.contains('\u{FFFD}') {
            return Err(TagError::InvalidSnapshot(format!(
                "replacement character U+FFFD in `{}` field",
                field.key
            )));
        }
        let tag_type = tag.tag_type();
        let item_key = item_key_for_field(&field.key, tag_type).ok_or_else(|| {
            TagError::InvalidSnapshot(format!("unknown field `{}`", field.key))
        })?;
        let mut item = TagItem::new(item_key, ItemValue::Text(field.value.clone()));
        item.set_lang(parse_language(field.language.as_deref())?);
        if !field.description.is_empty() {
            item.set_description(field.description.clone());
        }
        if !tag.push(item) {
            return Err(TagError::InvalidSnapshot(format!(
                "field `{}` is not supported by {:?} tags",
                field.key, tag_type
            )));
        }
        changed += 1;
    }
    for item in kept {
        tag.push_unchecked(item);
    }
    Ok(changed)
}

fn build_tag(kind: TagKind, fields: &[TagField]) -> Result<Tag, TagError> {
    let tag_type = kind
        .to_tag_type()
        .ok_or_else(|| TagError::InvalidSnapshot(format!("unsupported tag kind {kind}")))?;
    let mut tag = Tag::new(tag_type);
    for field in fields {
        if field.value.contains('\u{FFFD}') {
            return Err(TagError::InvalidSnapshot(format!(
                "replacement character U+FFFD in `{}` field",
                field.key
            )));
        }
        let item_key = item_key_for_field(&field.key, tag_type).ok_or_else(|| {
            TagError::InvalidSnapshot(format!("unknown field `{}`", field.key))
        })?;
        let mut item = TagItem::new(item_key, ItemValue::Text(field.value.clone()));
        item.set_lang(parse_language(field.language.as_deref())?);
        if !field.description.is_empty() {
            item.set_description(field.description.clone());
        }
        if !tag.push(item) {
            return Err(TagError::InvalidSnapshot(format!(
                "field `{}` is not supported by {:?} tags",
                field.key, tag_type
            )));
        }
    }
    Ok(tag)
}

fn verify_tag_fields(actual: &TagData, expected: &[TagField]) -> Result<(), TagError> {
    for field in &actual.fields {
        if field.value.contains('\u{FFFD}') {
            return Err(TagError::Verify(format!(
                "replacement character U+FFFD in `{}` after write",
                field.key
            )));
        }
    }
    let mut remaining: Vec<&TagField> = actual.fields.iter().collect();
    for expected_field in expected {
        let position = remaining.iter().position(|candidate| {
            candidate.value == expected_field.value
                && candidate.language == expected_field.language
                && candidate.description == expected_field.description
                && (candidate.key == expected_field.key
                    || (expected_field.key == "year" && candidate.key == "date"))
        });
        let Some(position) = position else {
            return Err(TagError::Verify(format!(
                "field `{}` = {:?} not found after write",
                expected_field.key, expected_field.value
            )));
        };
        remaining.remove(position);
    }
    Ok(())
}

fn describe_error(error: &dyn std::error::Error) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy_text::{decode_id3_field, latin1_bytes};
    use encoding_rs::WINDOWS_1251;
    use lofty::picture::{MimeType, Picture, PictureType};
    use std::fs;
    use std::path::{Path, PathBuf};

    fn temp_file(name: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(name);
        (dir, path)
    }

    fn cp1251(text: &str) -> Vec<u8> {
        let (bytes, _, errors) = WINDOWS_1251.encode(text);
        assert!(!errors, "cannot encode {text:?} as windows-1251");
        bytes.into_owned()
    }

    fn mp3_frame(index: u8) -> Vec<u8> {
        // MPEG1 Layer III, 128 kbps, 44.1 kHz, stereo: 417 bytes.
        let mut frame = vec![0u8; 417];
        frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        frame[200] = index;
        frame
    }

    fn mp3_audio() -> Vec<u8> {
        let mut audio = Vec::new();
        for i in 0..3 {
            audio.extend_from_slice(&mp3_frame(i));
        }
        audio
    }

    fn write_mp3_audio(path: &Path) {
        fs::write(path, mp3_audio()).expect("write mp3 audio");
    }

    fn push_padded(out: &mut Vec<u8>, data: &[u8], len: usize) {
        let n = data.len().min(len);
        out.extend_from_slice(&data[..n]);
        out.resize(out.len() + (len - n), 0);
    }

    #[allow(clippy::too_many_arguments)]
    fn id3v1_block(
        title: &[u8],
        artist: &[u8],
        album: &[u8],
        year: &[u8],
        comment: &[u8],
        track: Option<u8>,
        genre: u8,
    ) -> Vec<u8> {
        let mut block = Vec::with_capacity(128);
        block.extend_from_slice(b"TAG");
        push_padded(&mut block, title, 30);
        push_padded(&mut block, artist, 30);
        push_padded(&mut block, album, 30);
        push_padded(&mut block, year, 4);
        match track {
            Some(track) => {
                push_padded(&mut block, comment, 28);
                block.push(0);
                block.push(track);
            }
            None => push_padded(&mut block, comment, 30),
        }
        block.push(genre);
        assert_eq!(block.len(), 128);
        block
    }

    fn rich_id3v2_tag(picture_data: &[u8]) -> Tag {
        let mut tag = Tag::new(TagType::Id3v2);
        tag.insert_text(ItemKey::TrackTitle, "Старый заголовок".to_string());
        tag.insert_text(ItemKey::TrackArtist, "Кино".to_string());
        tag.insert_text(ItemKey::AlbumTitle, "Группа крови".to_string());
        tag.insert_text(ItemKey::Genre, "Rock".to_string());
        tag.insert_text(ItemKey::TrackNumber, "2".to_string());
        tag.insert_text(ItemKey::TrackTotal, "12".to_string());
        tag.insert_text(ItemKey::DiscNumber, "1".to_string());
        tag.insert_text(ItemKey::DiscTotal, "2".to_string());

        let mut comment = TagItem::new(ItemKey::Comment, ItemValue::Text("первый".into()));
        comment.set_lang(*b"rus");
        comment.set_description("desc1".into());
        tag.push(comment);

        let mut second = TagItem::new(ItemKey::Comment, ItemValue::Text("second".into()));
        second.set_lang(*b"eng");
        second.set_description("desc2".into());
        tag.push(second);

        let mut lyrics = TagItem::new(ItemKey::UnsyncLyrics, ItemValue::Text("куплет".into()));
        lyrics.set_lang(*b"rus");
        lyrics.set_description("lyr".into());
        tag.push(lyrics);

        let picture = Picture::unchecked(picture_data.to_vec())
            .pic_type(PictureType::CoverFront)
            .mime_type(MimeType::Png)
            .description("cover")
            .build();
        tag.push_picture(picture);
        tag
    }

    fn write_rich_id3v2(path: &Path, picture_data: &[u8]) {
        rich_id3v2_tag(picture_data)
            .save_to_path(path, WriteOptions::new())
            .expect("write initial id3v2 tag");
    }

    fn append_id3v1(path: &Path, block: &[u8]) {
        let mut bytes = fs::read(path).expect("read mp3");
        bytes.extend_from_slice(block);
        fs::write(path, bytes).expect("append id3v1");
    }

    fn synchsafe_encode(value: usize) -> [u8; 4] {
        [
            ((value >> 21) & 0x7F) as u8,
            ((value >> 14) & 0x7F) as u8,
            ((value >> 7) & 0x7F) as u8,
            (value & 0x7F) as u8,
        ]
    }

    fn synchsafe_decode(bytes: &[u8]) -> usize {
        ((bytes[0] as usize & 0x7F) << 21)
            | ((bytes[1] as usize & 0x7F) << 14)
            | ((bytes[2] as usize & 0x7F) << 7)
            | (bytes[3] as usize & 0x7F)
    }

    fn raw_id3v23_cp1251_mp3() -> Vec<u8> {
        let mut frames = Vec::new();
        for (id, text) in [
            (b"TIT2", "Группа крови"),
            (b"TPE1", "Кино"),
            (b"TALB", "Группа крови"),
        ] {
            let mut payload = vec![0u8]; // ISO-8859-1 frame encoding
            payload.extend_from_slice(&cp1251(text));
            frames.extend_from_slice(id);
            frames.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            frames.extend_from_slice(&[0, 0]);
            frames.extend_from_slice(&payload);
        }
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"ID3");
        bytes.extend_from_slice(&[3, 0, 0]);
        bytes.extend_from_slice(&synchsafe_encode(frames.len()));
        bytes.extend_from_slice(&frames);
        bytes.extend_from_slice(&mp3_audio());
        bytes
    }

    fn extract_mp3_audio(bytes: &[u8]) -> Vec<u8> {
        let start = if bytes.len() >= 10 && &bytes[..3] == b"ID3" {
            10 + synchsafe_decode(&bytes[6..10])
        } else {
            0
        };
        let mut end = bytes.len();
        if end >= start + 128 && &bytes[end - 128..end - 125] == b"TAG" {
            end -= 128;
        }
        bytes[start..end].to_vec()
    }

    fn flac_audio(path: &Path) -> Vec<u8> {
        let bytes = fs::read(path).expect("read flac");
        assert_eq!(&bytes[..4], b"fLaC");
        let mut offset = 4;
        loop {
            let header = bytes[offset];
            let len = u32::from_be_bytes([0, bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
                as usize;
            offset += 4 + len;
            if header & 0x80 != 0 {
                break;
            }
        }
        bytes[offset..].to_vec()
    }

    fn write_silent_wav(path: &Path) {
        let sample_rate = 44_100u32;
        let channels = 2u16;
        let bits = 16u16;
        let frames = 882u32;
        let block_align = channels * (bits / 8);
        let byte_rate = sample_rate * u32::from(block_align);
        let data_len = frames * u32::from(block_align);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&byte_rate.to_le_bytes());
        bytes.extend_from_slice(&block_align.to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(44 + data_len as usize, 0);
        fs::write(path, bytes).expect("write wav");
    }

    fn field_value<'a>(tag: &'a TagData, key: &str) -> Option<&'a str> {
        tag.field(key).map(|field| field.value.as_str())
    }

    fn find_id3v24_frame<'a>(raw: &'a [u8], id: &[u8; 4]) -> Option<&'a [u8]> {
        let mut pos = if raw.len() >= 10 && &raw[..3] == b"ID3" {
            10
        } else {
            0
        };
        while pos + 10 <= raw.len() {
            if &raw[pos..pos + 4] == b"\0\0\0\0" {
                break;
            }
            let frame_id = &raw[pos..pos + 4];
            let size = synchsafe_decode(&raw[pos + 4..pos + 8]);
            let payload_start = pos + 10;
            if frame_id == id {
                return Some(&raw[payload_start..payload_start + size]);
            }
            pos = payload_start + size;
        }
        None
    }

    fn find_id3v23_frame<'a>(raw: &'a [u8], id: &[u8; 4]) -> Option<&'a [u8]> {
        let mut pos = if raw.len() >= 10 && &raw[..3] == b"ID3" {
            10
        } else {
            0
        };
        while pos + 10 <= raw.len() {
            if &raw[pos..pos + 4] == b"\0\0\0\0" {
                break;
            }
            let frame_id = &raw[pos..pos + 4];
            let size = u32::from_be_bytes([
                raw[pos + 4],
                raw[pos + 5],
                raw[pos + 6],
                raw[pos + 7],
            ]) as usize;
            let payload_start = pos + 10;
            if frame_id == id {
                return Some(&raw[payload_start..payload_start + size]);
            }
            pos = payload_start + size;
        }
        None
    }

    #[test]
    fn read_tags_mp3_reports_fields_version_and_pictures() {
        let (_dir, path) = temp_file("track.mp3");
        write_mp3_audio(&path);
        let picture_data = b"\x89PNG\r\n\x1a\nfake-png-payload";
        write_rich_id3v2(&path, picture_data);
        append_id3v1(
            &path,
            &id3v1_block(
                b"Old title",
                b"Old artist",
                b"Old album",
                b"1999",
                b"v1 comment",
                Some(7),
                13,
            ),
        );

        let snapshot = read_tags(&path).expect("read tags");
        assert_eq!(snapshot.format, TagFormat::Mp3);

        let v2 = snapshot.tag(TagKind::Id3v2).expect("id3v2 tag");
        assert_eq!(v2.id3v2_version, Some(Id3v2Version::V4));
        assert_eq!(v2.picture_count, 0);
        assert_eq!(field_value(v2, "title"), Some("Старый заголовок"));
        assert_eq!(field_value(v2, "artist"), Some("Кино"));
        assert_eq!(field_value(v2, "album"), Some("Группа крови"));
        assert_eq!(field_value(v2, "genre"), Some("Rock"));
        assert_eq!(field_value(v2, "track_number"), Some("2"));
        assert_eq!(field_value(v2, "track_total"), Some("12"));
        assert_eq!(field_value(v2, "disc_number"), Some("1"));
        assert_eq!(field_value(v2, "disc_total"), Some("2"));

        let comments: Vec<_> = v2
            .fields
            .iter()
            .filter(|field| field.key == "comment")
            .collect();
        assert_eq!(comments.len(), 2);
        let first = comments
            .iter()
            .find(|field| field.description == "desc1")
            .expect("desc1 comment");
        assert_eq!(first.value, "первый");
        assert_eq!(first.language.as_deref(), Some("rus"));
        let second = comments
            .iter()
            .find(|field| field.description == "desc2")
            .expect("desc2 comment");
        assert_eq!(second.value, "second");
        assert_eq!(second.language.as_deref(), Some("eng"));

        let lyrics = v2.field("lyrics").expect("lyrics");
        assert_eq!(lyrics.value, "куплет");
        assert_eq!(lyrics.language.as_deref(), Some("rus"));
        assert_eq!(lyrics.description, "lyr");

        let v1 = snapshot.tag(TagKind::Id3v1).expect("id3v1 tag");
        assert_eq!(field_value(v1, "title"), Some("Old title"));
        assert_eq!(field_value(v1, "artist"), Some("Old artist"));
        assert_eq!(field_value(v1, "album"), Some("Old album"));
        assert_eq!(field_value(v1, "track_number"), Some("7"));
        assert_eq!(field_value(v1, "genre"), Some("Pop"));

        let full = read_tags_with_options(
            &path,
            &TagReadOptions {
                include_cover_art: true,
            },
        )
        .expect("read tags with cover art");
        assert_eq!(full.tag(TagKind::Id3v2).unwrap().picture_count, 1);
    }

    #[test]
    fn read_tags_legacy_cp1251_id3v1_keeps_bytes_recoverable_and_promotes_on_write() {
        let (_dir, path) = temp_file("legacy-v1.mp3");
        let mut bytes = mp3_audio();
        bytes.extend_from_slice(&id3v1_block(
            &cp1251("Группа крови"),
            &cp1251("Кино"),
            &cp1251("Группа крови"),
            b"1990",
            &cp1251("Легенда"),
            None,
            13,
        ));
        fs::write(&path, &bytes).expect("write legacy mp3");
        let original_audio = mp3_audio();

        let snapshot = read_tags(&path).expect("read tags");
        let v1 = snapshot.tag(TagKind::Id3v1).expect("id3v1");
        let title = v1.field("title").expect("title");
        let raw = latin1_bytes(&title.value).expect("latin-1 recoverable");
        assert_eq!(
            decode_id3_field(&raw, WINDOWS_1251).as_deref(),
            Some("Группа крови")
        );

        let mut repaired = snapshot.clone();
        let v1 = repaired.tag_mut(TagKind::Id3v1).expect("id3v1 mut");
        v1.field_mut("title").unwrap().value = "Группа крови".into();
        v1.field_mut("artist").unwrap().value = "Кино".into();
        v1.field_mut("album").unwrap().value = "Группа крови".into();
        v1.field_mut("comment").unwrap().value = "Легенда".into();

        let report = write_tags(&path, &repaired, &TagWriteOptions::default()).expect("write");
        assert!(report.written);
        assert!(report.removed_id3v1);

        let after = read_tags(&path).expect("read repaired");
        assert!(after.tag(TagKind::Id3v1).is_none());
        let v2 = after.tag(TagKind::Id3v2).expect("promoted id3v2");
        assert_eq!(v2.id3v2_version, Some(Id3v2Version::V4));
        assert_eq!(field_value(v2, "title"), Some("Группа крови"));
        assert_eq!(field_value(v2, "artist"), Some("Кино"));
        assert_eq!(field_value(v2, "album"), Some("Группа крови"));
        assert_eq!(field_value(v2, "comment"), Some("Легенда"));
        assert_eq!(field_value(v2, "genre"), Some("Pop"));
        assert_eq!(extract_mp3_audio(&fs::read(&path).unwrap()), original_audio);
    }

    #[test]
    fn read_and_write_raw_id3v23_encoding_zero_cp1251() {
        let (_dir, path) = temp_file("legacy-v23.mp3");
        fs::write(&path, raw_id3v23_cp1251_mp3()).expect("write legacy v23");
        let original_audio = mp3_audio();

        let snapshot = read_tags(&path).expect("read legacy v23");
        let v2 = snapshot.tag(TagKind::Id3v2).expect("id3v2");
        assert_eq!(v2.id3v2_version, Some(Id3v2Version::V3));
        let title = v2.field("title").unwrap();
        let raw = latin1_bytes(&title.value).expect("latin1 title");
        assert_eq!(
            decode_id3_field(&raw, WINDOWS_1251).as_deref(),
            Some("Группа крови")
        );

        let mut repaired = snapshot.clone();
        let fields = &mut repaired.tag_mut(TagKind::Id3v2).unwrap().fields;
        for field in fields.iter_mut() {
            let bytes = latin1_bytes(&field.value).expect("legacy bytes");
            field.value = decode_id3_field(&bytes, WINDOWS_1251).expect("decode cp1251");
        }
        let report = write_tags(&path, &repaired, &TagWriteOptions::default()).expect("write");
        assert!(report.written);
        assert_eq!(report.changed_fields, 3);

        let after = read_tags(&path).expect("read repaired");
        let v2 = after.tag(TagKind::Id3v2).expect("id3v2");
        assert_eq!(v2.id3v2_version, Some(Id3v2Version::V4));
        assert_eq!(field_value(v2, "title"), Some("Группа крови"));
        assert_eq!(field_value(v2, "artist"), Some("Кино"));
        assert_eq!(field_value(v2, "album"), Some("Группа крови"));

        let raw = fs::read(&path).unwrap();
        assert_eq!(&raw[..4], b"ID3\x04");
        let tit2 = find_id3v24_frame(&raw, b"TIT2").expect("TIT2 frame");
        assert_eq!(tit2[0], 3, "default write must use UTF-8 frame encoding");
        assert!(tit2[1..].starts_with("Группа крови".as_bytes()));
        assert_eq!(extract_mp3_audio(&raw), original_audio);
    }

    #[test]
    fn write_tags_preserves_pictures_comments_numbers_and_audio() {
        let (_dir, path) = temp_file("preserve.mp3");
        write_mp3_audio(&path);
        let picture_data = b"\x89PNG\r\n\x1a\nfake-png-payload".to_vec();
        write_rich_id3v2(&path, &picture_data);

        let mut snapshot = read_tags_with_options(
            &path,
            &TagReadOptions {
                include_cover_art: true,
            },
        )
        .expect("read tags");
        let tag = snapshot.tag_mut(TagKind::Id3v2).expect("id3v2");
        tag.field_mut("title").unwrap().value = "Новый заголовок".into();
        tag.field_mut("artist").unwrap().value = "Виктор Цой".into();

        let report = write_tags(&path, &snapshot, &TagWriteOptions::default()).expect("write");
        assert!(report.written);
        assert_eq!(report.changed_fields, 2);

        assert_eq!(extract_mp3_audio(&fs::read(&path).unwrap()), mp3_audio());

        let after = read_tags_with_options(
            &path,
            &TagReadOptions {
                include_cover_art: true,
            },
        )
        .expect("read back");
        let tag = after.tag(TagKind::Id3v2).expect("id3v2");
        assert_eq!(tag.id3v2_version, Some(Id3v2Version::V4));
        assert_eq!(field_value(tag, "title"), Some("Новый заголовок"));
        assert_eq!(field_value(tag, "artist"), Some("Виктор Цой"));
        assert_eq!(field_value(tag, "album"), Some("Группа крови"));
        assert_eq!(field_value(tag, "genre"), Some("Rock"));
        assert_eq!(field_value(tag, "track_number"), Some("2"));
        assert_eq!(field_value(tag, "track_total"), Some("12"));
        assert_eq!(field_value(tag, "disc_number"), Some("1"));
        assert_eq!(field_value(tag, "disc_total"), Some("2"));
        let comments: Vec<_> = tag
            .fields
            .iter()
            .filter(|field| field.key == "comment")
            .collect();
        assert_eq!(comments.len(), 2);
        let first = comments
            .iter()
            .find(|field| field.description == "desc1")
            .expect("desc1 comment");
        assert_eq!(first.value, "первый");
        assert_eq!(first.language.as_deref(), Some("rus"));
        let second = comments
            .iter()
            .find(|field| field.description == "desc2")
            .expect("desc2 comment");
        assert_eq!(second.value, "second");
        assert_eq!(second.language.as_deref(), Some("eng"));
        let lyrics = tag.field("lyrics").expect("lyrics");
        assert_eq!(lyrics.value, "куплет");
        assert_eq!(lyrics.language.as_deref(), Some("rus"));
        assert_eq!(lyrics.description, "lyr");
        assert_eq!(tag.picture_count, 1);

        let tagged = lofty::read_from_path(&path).expect("lofty read");
        let pictures = tagged.primary_tag().expect("primary tag").pictures();
        assert_eq!(pictures.len(), 1);
        assert_eq!(pictures[0].data(), picture_data.as_slice());

        let bytes_before = fs::read(&path).unwrap();
        let report2 = write_tags(&path, &snapshot, &TagWriteOptions::default()).expect("write 2");
        assert!(!report2.written);
        assert_eq!(report2.changed_fields, 0);
        assert_eq!(fs::read(&path).unwrap(), bytes_before);
    }

    #[test]
    fn write_tags_supports_id3v23_utf16_option() {
        let (_dir, path) = temp_file("v23.mp3");
        write_mp3_audio(&path);
        write_rich_id3v2(&path, b"\x89PNG\r\n\x1a\nfake");
        let mut snapshot = read_tags(&path).expect("read");
        snapshot
            .tag_mut(TagKind::Id3v2)
            .unwrap()
            .field_mut("title")
            .unwrap()
            .value = "Группа крови".into();

        let options = TagWriteOptions {
            use_id3v23: true,
            keep_id3v1: false,
        };
        let report = write_tags(&path, &snapshot, &options).expect("write v23");
        assert!(report.written);

        let raw = fs::read(&path).unwrap();
        assert_eq!(&raw[..4], b"ID3\x03");
        let tit2 = find_id3v23_frame(&raw, b"TIT2").expect("TIT2");
        assert_eq!(tit2[0], 1, "ID3v2.3 must use UTF-16 encoding byte");
        // UTF-16 little-endian BOM or big-endian BOM.
        assert!(tit2[1..3] == [0xFF, 0xFE] || tit2[1..3] == [0xFE, 0xFF]);
        let after = read_tags(&path).expect("read after v23");
        let v2 = after.tag(TagKind::Id3v2).expect("id3v2");
        assert_eq!(v2.id3v2_version, Some(Id3v2Version::V3));
        assert_eq!(field_value(v2, "title"), Some("Группа крови"));
    }

    #[test]
    fn write_tags_id3v1_policy_removes_or_keeps_old_tag() {
        let (_dir, path) = temp_file("policy-remove.mp3");
        write_mp3_audio(&path);
        write_rich_id3v2(&path, b"\x89PNG\r\n\x1a\nfake");
        let v1_original = id3v1_block(
            &cp1251("Группа крови"),
            &cp1251("Кино"),
            &cp1251("Группа крови"),
            b"1990",
            &cp1251("Легенда"),
            None,
            13,
        );
        append_id3v1(&path, &v1_original);

        let mut snapshot = read_tags(&path).expect("read");
        assert!(snapshot.tag(TagKind::Id3v1).is_some());
        snapshot
            .tag_mut(TagKind::Id3v2)
            .unwrap()
            .field_mut("title")
            .unwrap()
            .value = "Новое имя".into();
        let report = write_tags(&path, &snapshot, &TagWriteOptions::default()).expect("write");
        assert!(report.written);
        assert!(report.removed_id3v1);
        let after = read_tags(&path).expect("read after");
        assert!(after.tag(TagKind::Id3v1).is_none());
        assert_eq!(
            field_value(after.tag(TagKind::Id3v2).unwrap(), "title"),
            Some("Новое имя")
        );

        let (_dir2, keep_path) = temp_file("policy-keep.mp3");
        write_mp3_audio(&keep_path);
        write_rich_id3v2(&keep_path, b"\x89PNG\r\n\x1a\nfake");
        append_id3v1(&keep_path, &v1_original);
        let mut keep_snapshot = read_tags(&keep_path).expect("read");
        keep_snapshot
            .tag_mut(TagKind::Id3v2)
            .unwrap()
            .field_mut("title")
            .unwrap()
            .value = "Новое имя".into();
        let keep_options = TagWriteOptions {
            use_id3v23: false,
            keep_id3v1: true,
        };
        let report = write_tags(&keep_path, &keep_snapshot, &keep_options).expect("write keep");
        assert!(report.written);
        assert!(!report.removed_id3v1);
        let raw_after = fs::read(&keep_path).unwrap();
        assert_eq!(&raw_after[raw_after.len() - 128..], v1_original.as_slice());
        let after_keep = read_tags(&keep_path).expect("read after keep");
        assert!(after_keep.tag(TagKind::Id3v1).is_some());
        assert_eq!(
            field_value(after_keep.tag(TagKind::Id3v2).unwrap(), "title"),
            Some("Новое имя")
        );
    }

    #[test]
    fn write_tags_preserves_multivalued_field_order() {
        let (_dir, path) = temp_file("multivalue.mp3");
        write_mp3_audio(&path);
        let mut initial = Tag::new(TagType::Id3v2);
        for artist in ["Первый", "Второй", "Третий"] {
            initial.push(TagItem::new(
                ItemKey::TrackArtist,
                ItemValue::Text(artist.into()),
            ));
        }
        initial
            .save_to_path(&path, WriteOptions::new())
            .expect("write initial multivalue");
        let expected = ["Первый", "Второй", "Третий"];

        let mut snapshot = read_tags(&path).expect("read");
        let tag = snapshot.tag(TagKind::Id3v2).expect("id3v2");
        let before: Vec<_> = tag
            .fields
            .iter()
            .filter(|field| field.key == "artist")
            .map(|field| field.value.as_str())
            .collect();
        assert_eq!(before, expected);

        snapshot
            .tag_mut(TagKind::Id3v2)
            .unwrap()
            .fields
            .iter_mut()
            .find(|field| field.key == "artist" && field.value == "Второй")
            .unwrap()
            .value = "Изменённый".into();
        write_tags(&path, &snapshot, &TagWriteOptions::default()).expect("write");

        let after = read_tags(&path).expect("read after");
        let after_tag = after.tag(TagKind::Id3v2).expect("id3v2");
        let values: Vec<_> = after_tag
            .fields
            .iter()
            .filter(|field| field.key == "artist")
            .map(|field| field.value.as_str())
            .collect();
        assert_eq!(values, vec!["Первый", "Изменённый", "Третий"]);
    }

    #[test]
    fn write_tags_vorbis_comments_utf8_multivalue_and_audio_preserved() {
        let (_dir, path) = temp_file("track.flac");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/flac/pcm16_44100_stereo.flac");
        fs::copy(&fixture, &path).expect("copy flac fixture");

        let mut initial = Tag::new(TagType::VorbisComments);
        initial.insert_text(ItemKey::TrackTitle, "Old".into());
        initial.push(TagItem::new(
            ItemKey::TrackArtist,
            ItemValue::Text("A".into()),
        ));
        initial.push(TagItem::new(
            ItemKey::TrackArtist,
            ItemValue::Text("B".into()),
        ));
        initial.insert_text(ItemKey::Comment, "comment".into());
        initial
            .save_to_path(&path, WriteOptions::new())
            .expect("write initial vorbis");
        let audio_before = flac_audio(&path);

        let mut snapshot = read_tags(&path).expect("read flac");
        assert_eq!(snapshot.format, TagFormat::Flac);
        let tag = snapshot.tag(TagKind::VorbisComments).expect("vorbis");
        let artists: Vec<_> = tag
            .fields
            .iter()
            .filter(|field| field.key == "artist")
            .map(|field| field.value.as_str())
            .collect();
        assert_eq!(artists, vec!["A", "B"]);

        snapshot
            .tag_mut(TagKind::VorbisComments)
            .unwrap()
            .field_mut("title")
            .unwrap()
            .value = "夜に駆ける".into();
        let report = write_tags(&path, &snapshot, &TagWriteOptions::default()).expect("write flac");
        assert!(report.written);

        let after = read_tags(&path).expect("read flac after");
        let tag = after.tag(TagKind::VorbisComments).expect("vorbis");
        assert_eq!(field_value(tag, "title"), Some("夜に駆ける"));
        assert_eq!(field_value(tag, "comment"), Some("comment"));
        let artists: Vec<_> = tag
            .fields
            .iter()
            .filter(|field| field.key == "artist")
            .map(|field| field.value.as_str())
            .collect();
        assert_eq!(artists, vec!["A", "B"]);
        assert_eq!(flac_audio(&path), audio_before);
        assert!(fs::read(&path)
            .unwrap()
            .windows("夜に駆ける".len())
            .any(|window| window == "夜に駆ける".as_bytes()));

        let report2 = write_tags(&path, &snapshot, &TagWriteOptions::default()).expect("write 2");
        assert!(!report2.written);
    }

    #[test]
    fn write_tags_mp4_utf8_roundtrip() {
        let (_dir, path) = temp_file("track.m4a");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/alac/pcm16_48000_stereo.m4a");
        fs::copy(&fixture, &path).expect("copy m4a fixture");

        let mut initial = Tag::new(TagType::Mp4Ilst);
        initial.insert_text(ItemKey::TrackTitle, "Old".into());
        initial.insert_text(ItemKey::TrackArtist, "Artist".into());
        initial
            .save_to_path(&path, WriteOptions::new())
            .expect("write initial mp4");
        let mut snapshot = read_tags(&path).expect("read mp4");
        assert_eq!(snapshot.format, TagFormat::Mp4);
        snapshot
            .tag_mut(TagKind::Mp4Ilst)
            .unwrap()
            .field_mut("title")
            .unwrap()
            .value = "Группа крови".into();
        let report = write_tags(&path, &snapshot, &TagWriteOptions::default()).expect("write mp4");
        assert!(report.written);
        let after = read_tags(&path).expect("read mp4 after");
        assert_eq!(
            field_value(after.tag(TagKind::Mp4Ilst).unwrap(), "title"),
            Some("Группа крови")
        );
        assert!(fs::read(&path)
            .unwrap()
            .windows("Группа крови".len())
            .any(|window| window == "Группа крови".as_bytes()));
    }

    #[test]
    fn write_tags_wav_id3_and_read_wav_format() {
        let (_dir, path) = temp_file("track.wav");
        write_silent_wav(&path);
        let mut initial = Tag::new(TagType::Id3v2);
        initial.insert_text(ItemKey::TrackTitle, "Old".into());
        initial
            .save_to_path(&path, WriteOptions::new())
            .expect("write initial wav id3");
        let mut snapshot = read_tags(&path).expect("read wav");
        assert_eq!(snapshot.format, TagFormat::Wav);
        snapshot
            .tag_mut(TagKind::Id3v2)
            .unwrap()
            .field_mut("title")
            .unwrap()
            .value = "Новый".into();
        let report = write_tags(&path, &snapshot, &TagWriteOptions::default()).expect("write wav");
        assert!(report.written);
        let after = read_tags(&path).expect("read wav after");
        assert_eq!(
            field_value(after.tag(TagKind::Id3v2).unwrap(), "title"),
            Some("Новый")
        );
    }

    #[test]
    fn unsupported_and_corrupt_files_return_errors() {
        let (_dir, path) = temp_file("notes.txt");
        fs::write(&path, b"not audio").unwrap();
        assert!(matches!(
            read_tags(&path),
            Err(TagError::UnsupportedFormat)
        ));

        let (_dir2, bad) = temp_file("broken.flac");
        fs::write(&bad, b"definitely not flac").unwrap();
        assert!(read_tags(&bad).is_err());
    }

    #[test]
    fn write_tags_error_leaves_original_bytes_intact() {
        let (_dir, path) = temp_file("readonly.mp3");
        write_mp3_audio(&path);
        write_rich_id3v2(&path, b"\x89PNG\r\n\x1a\nfake");
        let mut snapshot = read_tags(&path).expect("read");
        snapshot
            .tag_mut(TagKind::Id3v2)
            .unwrap()
            .field_mut("title")
            .unwrap()
            .value = "Новое".into();
        let before = fs::read(&path).unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms).unwrap();

        let result = write_tags(&path, &snapshot, &TagWriteOptions::default());
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), before);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o644);
            fs::set_permissions(&path, perms).unwrap();
        }
    }
}
