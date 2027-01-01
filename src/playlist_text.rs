//! Text decoding and UTF-8 encoding for playlist and CUE-sheet files.
//!
//! Playlists in the wild are often saved in legacy encodings (Windows-1251,
//! Shift_JIS, EUC-JP, …). This module decodes them conservatively without
//! silently producing `U+FFFD` replacement characters and encodes them back as
//! UTF-8 while preserving line endings and, for XML formats, keeping the XML
//! declaration encoding in sync.

use std::fs;
use std::path::{Path, PathBuf};

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{
    Encoding, BIG5, EUC_JP, EUC_KR, GBK, IBM866, ISO_2022_JP, ISO_8859_5, KOI8_R, SHIFT_JIS,
    WINDOWS_1251, WINDOWS_1252,
};
use serde::{Deserialize, Serialize};

use crate::legacy_text::{detect_id3_legacy_detailed, encoding_report_name, LegacyDetection, RepairConfidence};

/// Playlist container family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistKind {
    Cue,
    M3u,
    M3u8,
    Pls,
    Xspf,
    Wpl,
    Asx,
    Unknown,
}

impl PlaylistKind {
    pub fn from_extension(ext: &str) -> Self {
        match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
            "cue" => Self::Cue,
            "m3u" => Self::M3u,
            "m3u8" => Self::M3u8,
            "pls" => Self::Pls,
            "xspf" => Self::Xspf,
            "wpl" => Self::Wpl,
            "asx" => Self::Asx,
            _ => Self::Unknown,
        }
    }

    pub fn from_path(path: &Path) -> Self {
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(Self::from_extension)
            .unwrap_or(Self::Unknown)
    }

    pub fn is_xml(self) -> bool {
        matches!(self, Self::Xspf | Self::Wpl | Self::Asx)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cue => "cue",
            Self::M3u => "m3u",
            Self::M3u8 => "m3u8",
            Self::Pls => "pls",
            Self::Xspf => "xspf",
            Self::Wpl => "wpl",
            Self::Asx => "asx",
            Self::Unknown => "unknown",
        }
    }
}

/// Options for playlist decoding.
#[derive(Debug, Clone)]
pub struct DecodeOptions {
    /// Encoding used when automatic detection is not confident.
    pub fallback_encoding: &'static Encoding,
    /// Explicit opt-in for lossy decoding as a last resort. Off by default so
    /// malformed bytes are reported for review instead of silently producing
    /// `U+FFFD`.
    pub allow_lossy_last_resort: bool,
}

impl Default for DecodeOptions {
    fn default() -> Self {
        Self {
            fallback_encoding: WINDOWS_1251,
            allow_lossy_last_resort: false,
        }
    }
}

/// Result of decoding playlist bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodeResult {
    pub text: String,
    pub encoding: String,
    pub confidence: RepairConfidence,
    pub had_bom: bool,
    pub warnings: Vec<String>,
    pub needs_review: bool,
    pub error: Option<String>,
}

impl DecodeResult {
    pub fn into_text(self) -> String {
        self.text
    }

    pub fn is_clean(&self) -> bool {
        self.error.is_none() && !self.needs_review
    }
}

/// Options for re-encoding playlists as UTF-8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodeOptions {
    /// Prefix the output with a UTF-8 BOM (useful for CUE compatibility).
    pub bom: bool,
    /// Keep plain `.m3u` files in Windows-1251 when explicitly requested.
    pub legacy_m3u: bool,
}

impl Default for EncodeOptions {
    fn default() -> Self {
        Self {
            bom: false,
            legacy_m3u: false,
        }
    }
}

const LEGACY_CANDIDATES: &[&Encoding] = &[
    WINDOWS_1251,
    SHIFT_JIS,
    EUC_JP,
    ISO_2022_JP,
    GBK,
    BIG5,
    EUC_KR,
    KOI8_R,
    IBM866,
    ISO_8859_5,
    WINDOWS_1252,
];

/// Decode playlist bytes with automatic encoding detection.
pub fn decode_playlist_text(bytes: &[u8], kind: PlaylistKind) -> DecodeResult {
    decode_playlist_text_with_options(bytes, kind, &DecodeOptions::default())
}

/// Decode playlist bytes with explicit fallback options.
pub fn decode_playlist_text_with_options(
    bytes: &[u8],
    kind: PlaylistKind,
    options: &DecodeOptions,
) -> DecodeResult {
    if bytes.is_empty() {
        return DecodeResult {
            text: String::new(),
            encoding: "utf-8".to_string(),
            confidence: RepairConfidence::High,
            had_bom: false,
            warnings: Vec::new(),
            needs_review: false,
            error: None,
        };
    }

    // 1. BOM-marked encodings.
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return match std::str::from_utf8(&bytes[3..]) {
            Ok(text) => DecodeResult {
                text: text.to_string(),
                encoding: "utf-8".to_string(),
                confidence: RepairConfidence::High,
                had_bom: true,
                warnings: Vec::new(),
                needs_review: false,
                error: None,
            },
            Err(_) => decode_error(
                "invalid UTF-8 after UTF-8 BOM",
                true,
                Vec::new(),
            ),
        };
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return decode_utf16(&bytes[2..], true);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_utf16(&bytes[2..], false);
    }

    // 2. Strict UTF-8.
    if let Ok(text) = std::str::from_utf8(bytes) {
        return decode_success(
            text,
            "utf-8",
            RepairConfidence::High,
            false,
            Vec::new(),
        );
    }

    let mut warnings = Vec::new();

    // 3. XML declaration (for XML playlist kinds or XML-looking input).
    if kind.is_xml() || looks_like_xml(bytes) {
        if let Some(label) = extract_xml_declared_encoding(bytes) {
            match Encoding::for_label(label.as_bytes()) {
                Some(encoding) => {
                    return match strict_decode(bytes, encoding) {
                        Some(text) => decode_success(
                            transfer_owned(text),
                            encoding_report_name(encoding),
                            RepairConfidence::High,
                            false,
                            warnings,
                        ),
                        None => decode_error(
                            &format!(
                                "invalid bytes for XML declared encoding {label:?}"
                            ),
                            false,
                            warnings,
                        ),
                    };
                }
                None => warnings.push(format!(
                    "unsupported XML encoding declaration {label:?}; trying automatic detection"
                )),
            }
        }
    }

    // 4. Legacy detection: script heuristics first, then chardetng as a
    // tie-breaker/hint, then strict candidate validation.
    if let LegacyDetection::Detected {
        encoding,
        confidence,
    } = detect_id3_legacy_detailed(&[bytes.to_vec()])
    {
        if let Some(text) = strict_decode(bytes, encoding) {
            return decode_success(
                transfer_owned(text),
                encoding_report_name(encoding),
                confidence,
                false,
                warnings,
            );
        }
    }

    let guessed = guess_encoding(bytes);
    if let Some(text) = strict_decode(bytes, guessed) {
        return decode_success(
            transfer_owned(text),
            encoding_report_name(guessed),
            RepairConfidence::Medium,
            false,
            warnings,
        );
    }

    let mut valid_candidates: Vec<(&'static Encoding, String)> = Vec::new();
    for &encoding in LEGACY_CANDIDATES {
        if encoding == guessed {
            continue;
        }
        if let Some(text) = strict_decode(bytes, encoding) {
            valid_candidates.push((encoding, transfer_owned(text)));
        }
    }
    if valid_candidates.len() == 1 {
        let (encoding, text) = valid_candidates.remove(0);
        return decode_success(
            text,
            encoding_report_name(encoding),
            RepairConfidence::Medium,
            false,
            warnings,
        );
    }

    // 5. Low confidence: fall back to the configured encoding with a warning.
    if let Some(text) = strict_decode(bytes, options.fallback_encoding) {
        warnings.push(format!(
            "playlist encoding detection was ambiguous; fell back to {}",
            encoding_report_name(options.fallback_encoding)
        ));
        return decode_success(
            transfer_owned(text),
            encoding_report_name(options.fallback_encoding),
            RepairConfidence::Low,
            false,
            warnings,
        );
    }
    if options.allow_lossy_last_resort {
        let (cow, had_errors) = options
            .fallback_encoding
            .decode_without_bom_handling(bytes);
        warnings.push(format!(
            "lossy fallback decoding with {} produced replacement characters",
            encoding_report_name(options.fallback_encoding)
        ));
        let _ = had_errors;
        return DecodeResult {
            text: cow.into_owned(),
            encoding: encoding_report_name(options.fallback_encoding).to_string(),
            confidence: RepairConfidence::Low,
            had_bom: false,
            warnings,
            needs_review: true,
            error: Some("invalid playlist bytes; lossy last-resort decoding was used".to_string()),
        };
    }

    decode_error(
        "unable to decode playlist bytes without replacement characters",
        false,
        warnings,
    )
}

/// Encode playlist text as UTF-8 with default options.
pub fn encode_playlist_utf8(text: &str, kind: PlaylistKind) -> Vec<u8> {
    encode_playlist_utf8_with_options(text, kind, &EncodeOptions::default())
}

/// Encode playlist text as UTF-8, updating XML declarations and applying the
/// optional BOM/legacy-M3U policies.
pub fn encode_playlist_utf8_with_options(
    text: &str,
    kind: PlaylistKind,
    options: &EncodeOptions,
) -> Vec<u8> {
    let normalized = if kind.is_xml() {
        update_xml_declaration_encoding(text, "UTF-8")
    } else {
        text.to_string()
    };

    if kind == PlaylistKind::M3u && options.legacy_m3u {
        let (bytes, _, had_errors) = WINDOWS_1251.encode(&normalized);
        if !had_errors {
            return bytes.into_owned();
        }
    }

    let mut bytes = normalized.into_bytes();
    if options.bom {
        let mut with_bom = Vec::with_capacity(bytes.len() + 3);
        with_bom.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        with_bom.extend_from_slice(&bytes);
        bytes = with_bom;
    }
    bytes
}

/// Options for rewriting a playlist file to UTF-8.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistApplyOptions {
    pub bom: bool,
    pub legacy_m3u: bool,
    pub backup_dir: Option<PathBuf>,
    pub dry_run: bool,
}

impl Default for PlaylistApplyOptions {
    fn default() -> Self {
        Self {
            bom: false,
            legacy_m3u: false,
            backup_dir: None,
            dry_run: false,
        }
    }
}

/// Result of rewriting one playlist file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistApplyResult {
    pub path: PathBuf,
    pub kind: PlaylistKind,
    pub written: bool,
    pub encoding: String,
    pub confidence: RepairConfidence,
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Decode a playlist file, check CUE `FILE` references, optionally back it up,
/// and atomically rewrite it as UTF-8.
pub fn apply_playlist(path: &Path, options: &PlaylistApplyOptions) -> PlaylistApplyResult {
    let kind = PlaylistKind::from_path(path);
    let mut result = PlaylistApplyResult {
        path: path.to_path_buf(),
        kind,
        written: false,
        encoding: "unknown".to_string(),
        confidence: RepairConfidence::Low,
        warnings: Vec::new(),
        backup_path: None,
        error: None,
    };
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => {
            result.error = Some(format!("failed to read playlist: {err}"));
            return result;
        }
    };
    let decoded = decode_playlist_text(&bytes, kind);
    result.encoding = decoded.encoding.clone();
    result.confidence = decoded.confidence;
    result.warnings = decoded.warnings.clone();
    if !decoded.is_clean() {
        result.error = Some(
            decoded
                .error
                .unwrap_or_else(|| "playlist encoding needs manual review".to_string()),
        );
        return result;
    }

    if kind == PlaylistKind::Cue {
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        for reference in cue_file_references(&decoded.text) {
            let target = base.join(&reference);
            if !target.exists() {
                result
                    .warnings
                    .push(format!("CUE FILE path not found: {}", target.display()));
            }
        }
    }

    let encoded = encode_playlist_utf8_with_options(
        &decoded.text,
        kind,
        &EncodeOptions {
            bom: options.bom,
            legacy_m3u: options.legacy_m3u,
        },
    );
    if encoded == bytes {
        return result;
    }
    if options.dry_run {
        result.warnings.push("dry-run: playlist not rewritten".to_string());
        return result;
    }

    if let Some(backup_dir) = &options.backup_dir {
        let file_name = path
            .file_name()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("playlist"));
        let backup_path = backup_dir.join(file_name);
        if backup_path == path {
            result.error = Some("backup directory resolves to the playlist file".to_string());
            return result;
        }
        if let Some(parent) = backup_path.parent() {
            if let Err(err) = fs::create_dir_all(parent) {
                result.error = Some(format!("failed to create backup directory: {err}"));
                return result;
            }
        }
        if let Err(err) = fs::copy(path, &backup_path) {
            result.error = Some(format!("failed to create backup: {err}"));
            return result;
        }
        result.backup_path = Some(backup_path);
    }

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let suffix = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| format!(".{ext}"))
        .unwrap_or_default();
    let temp = match tempfile::Builder::new()
        .prefix(".shoal-playlist-")
        .suffix(&suffix)
        .tempfile_in(parent)
    {
        Ok(temp) => temp,
        Err(err) => {
            result.error = Some(format!("failed to create temporary file: {err}"));
            return result;
        }
    };
    let temp_path = temp.into_temp_path();
    if let Err(err) = fs::write(&temp_path, &encoded) {
        result.error = Some(format!("failed to write playlist: {err}"));
        return result;
    }
    if let Ok(meta) = fs::metadata(path) {
        let _ = fs::set_permissions(&temp_path, meta.permissions());
    }
    if let Err(err) = temp_path.persist(path) {
        result.error = Some(format!("failed to replace playlist: {}", err));
        return result;
    }
    result.written = true;
    result
}

fn cue_file_references(text: &str) -> Vec<String> {
    let mut references = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        let lower = trimmed.to_ascii_lowercase();
        if !lower.starts_with("file") {
            continue;
        }
        if !trimmed
            .as_bytes()
            .get("file".len())
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            continue;
        }
        let rest = trimmed["file".len()..].trim_start();
        if rest.is_empty() {
            continue;
        }
        if let Some(quote) = rest.chars().next().filter(|ch| *ch == '"' || *ch == '\'') {
            let after = &rest[quote.len_utf8()..];
            if let Some(end) = after.find(quote) {
                let name = &after[..end];
                if !name.is_empty() {
                    references.push(name.to_string());
                }
            }
        } else if let Some(token) = rest.split_whitespace().next() {
            references.push(token.to_string());
        }
    }
    references
}

fn decode_utf16(body: &[u8], little_endian: bool) -> DecodeResult {
    if body.len() % 2 != 0 {
        return decode_error("odd byte count after UTF-16 BOM", true, Vec::new());
    }
    let units: Vec<u16> = body
        .chunks_exact(2)
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes([pair[0], pair[1]])
            } else {
                u16::from_be_bytes([pair[0], pair[1]])
            }
        })
        .collect();
    match String::from_utf16(&units) {
        Ok(text) => DecodeResult {
            text,
            encoding: if little_endian {
                "utf-16le".to_string()
            } else {
                "utf-16be".to_string()
            },
            confidence: RepairConfidence::High,
            had_bom: true,
            warnings: Vec::new(),
            needs_review: false,
            error: None,
        },
        Err(_) => decode_error("invalid UTF-16 sequence after BOM", true, Vec::new()),
    }
}

fn decode_success(
    text: impl Into<String>,
    encoding: impl Into<String>,
    confidence: RepairConfidence,
    had_bom: bool,
    warnings: Vec<String>,
) -> DecodeResult {
    DecodeResult {
        text: text.into(),
        encoding: encoding.into(),
        confidence,
        had_bom,
        warnings,
        needs_review: false,
        error: None,
    }
}

fn decode_error(message: &str, had_bom: bool, warnings: Vec<String>) -> DecodeResult {
    DecodeResult {
        text: String::new(),
        encoding: "unknown".to_string(),
        confidence: RepairConfidence::Low,
        had_bom,
        warnings,
        needs_review: true,
        error: Some(message.to_string()),
    }
}

fn transfer_owned(text: impl Into<String>) -> String {
    text.into()
}

fn strict_decode(bytes: &[u8], encoding: &'static Encoding) -> Option<String> {
    let decoded = encoding.decode_without_bom_handling_and_without_replacement(bytes)?;
    plausible_text(&decoded).then(|| decoded.into_owned())
}

fn plausible_text(text: &str) -> bool {
    text.chars().all(|ch| {
        let code = ch as u32;
        code != 0xFFFD
            && !(code < 0x20 && !matches!(ch, '\t' | '\n' | '\r' | '\u{000C}'))
            && !(0x80..=0x9F).contains(&code)
            && !(0xE000..=0xF8FF).contains(&code)
    })
}

fn guess_encoding(bytes: &[u8]) -> &'static Encoding {
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Allow);
    detector.feed(bytes, true);
    detector.guess(None, Utf8Detection::Deny)
}

fn looks_like_xml(bytes: &[u8]) -> bool {
    let trimmed = trim_ascii_start(bytes);
    trimmed.starts_with(b"<?xml") || trimmed.starts_with(b"<")
}

fn extract_xml_declared_encoding(bytes: &[u8]) -> Option<String> {
    let limit = bytes.len().min(1024);
    let prefix = &bytes[..limit];
    let trimmed = trim_ascii_start(prefix);
    if !trimmed.starts_with(b"<?xml") {
        return None;
    }
    let end = trimmed.windows(2).position(|window| window == b"?>")?;
    let declaration = String::from_utf8_lossy(&trimmed[..end]);
    let lower = declaration.to_ascii_lowercase();
    let mut search_from = 0;
    while let Some(relative) = lower[search_from..].find("encoding") {
        let pos = search_from + relative;
        let bytes = declaration.as_bytes();
        let mut index = pos + "encoding".len();
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index < bytes.len() && bytes[index] == b'=' {
            index += 1;
            while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            if index < bytes.len() && (bytes[index] == b'"' || bytes[index] == b'\'') {
                let quote = bytes[index];
                let value_start = index + 1;
                if let Some(relative_end) = bytes[value_start..]
                    .iter()
                    .position(|byte| *byte == quote)
                {
                    let value_end = value_start + relative_end;
                    let value = declaration[value_start..value_end].trim();
                    if !value.is_empty() {
                        return Some(value.to_string());
                    }
                }
            }
        }
        search_from = pos + "encoding".len();
    }
    None
}

fn trim_ascii_start(bytes: &[u8]) -> &[u8] {
    let mut index = 0;
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    &bytes[index..]
}

fn update_xml_declaration_encoding(text: &str, encoding: &str) -> String {
    let Some(start) = text.find("<?xml") else {
        return text.to_string();
    };
    let Some(relative_end) = text[start..].find("?>") else {
        return text.to_string();
    };
    let end = start + relative_end;
    let declaration = &text[start..end];
    let lower = declaration.to_ascii_lowercase();
    let bytes = declaration.as_bytes();
    let search_from = lower.find("encoding").map(|pos| {
        let mut index = pos + "encoding".len();
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index < bytes.len() && bytes[index] == b'=' {
            index += 1;
            while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            if index < bytes.len() && (bytes[index] == b'"' || bytes[index] == b'\'') {
                let quote = bytes[index];
                let value_start = index + 1;
                if let Some(relative_end) = bytes[value_start..]
                    .iter()
                    .position(|byte| *byte == quote)
                {
                    let value_end = value_start + relative_end;
                    let mut out = String::with_capacity(text.len() + encoding.len());
                    out.push_str(&text[..start]);
                    out.push_str(&declaration[..value_start]);
                    out.push_str(encoding);
                    out.push_str(&declaration[value_end..]);
                    out.push_str(&text[end..]);
                    return Some(out);
                }
            }
        }
        let mut out = String::with_capacity(text.len() + encoding.len() + 12);
        let trimmed = declaration.trim_end();
        let whitespace = &declaration[trimmed.len()..];
        out.push_str(&text[..start]);
        out.push_str(trimmed);
        out.push_str(" encoding=\"");
        out.push_str(encoding);
        out.push('"');
        out.push_str(whitespace);
        out.push_str(&text[end..]);
        Some(out)
    });
    if let Some(result) = search_from.flatten() {
        return result;
    }
    text.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::{EUC_JP, SHIFT_JIS, WINDOWS_1251};

    fn encode_strict(encoding: &'static Encoding, text: &str) -> Vec<u8> {
        let (bytes, _, had_errors) = encoding.encode(text);
        assert!(!had_errors, "test text must encode as {}", encoding.name());
        bytes.into_owned()
    }

    #[test]
    fn decodes_bom_and_strict_utf8() {
        let utf8_bom = [0xEF, 0xBB, 0xBF, b'a', b'b'];
        let result = decode_playlist_text(&utf8_bom, PlaylistKind::M3u);
        assert_eq!(result.text, "ab");
        assert_eq!(result.encoding, "utf-8");
        assert!(result.had_bom);
        assert!(result.is_clean());

        let text = "夜に駆ける";
        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        let result = decode_playlist_text(&utf16, PlaylistKind::M3u);
        assert_eq!(result.text, text);
        assert_eq!(result.encoding, "utf-16le");
        assert!(result.had_bom);

        let be: Vec<u8> = [0xFE, 0xFF]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_be_bytes))
            .collect();
        let result = decode_playlist_text(&be, PlaylistKind::Xspf);
        assert_eq!(result.text, text);
        assert_eq!(result.encoding, "utf-16be");
        assert!(result.had_bom);

        let plain = "FILE \"Группа крови.flac\"\r\nTITLE \"Кино\"\r\n";
        let result = decode_playlist_text(plain.as_bytes(), PlaylistKind::Cue);
        assert_eq!(result.text, plain);
        assert_eq!(result.encoding, "utf-8");
        assert!(!result.had_bom);
        assert_eq!(result.confidence, RepairConfidence::High);

        let invalid_after_bom = [0xEF, 0xBB, 0xBF, 0xFF, 0xFE];
        let result = decode_playlist_text(&invalid_after_bom, PlaylistKind::M3u);
        assert!(result.needs_review);
        assert!(result.error.is_some());
        assert!(!result.text.contains('\u{FFFD}'));
    }

    #[test]
    fn decodes_cp1251_shift_jis_and_euc_jp_playlists() {
        let cue = "FILE \"Группа крови.flac\" WAVE\r\nTITLE \"Кино\"\r\n";
        let bytes = encode_strict(WINDOWS_1251, cue);
        let result = decode_playlist_text(&bytes, PlaylistKind::Cue);
        assert_eq!(result.text, cue);
        assert_eq!(result.encoding, "windows-1251");
        assert!(!result.text.contains('\u{FFFD}'));
        assert!(result.warnings.is_empty());

        let m3u = "#EXTINF:231,宇多田ヒカル - 夜に駆ける\r\n夜に駆ける.flac\r\n";
        let bytes = encode_strict(SHIFT_JIS, m3u);
        let result = decode_playlist_text(&bytes, PlaylistKind::M3u);
        assert_eq!(result.text, m3u);
        assert_eq!(result.encoding, "shift_jis");
        assert!(!result.text.contains('\u{FFFD}'));

        let euc = "夜に駆ける.flac\r\n";
        let bytes = encode_strict(EUC_JP, euc);
        let result = decode_playlist_text(&bytes, PlaylistKind::Pls);
        assert_eq!(result.text, euc);
        assert_eq!(result.encoding, "euc-jp");
    }

    #[test]
    fn decodes_xml_declaration_encodings() {
        let xspf = "<?xml version=\"1.0\" encoding=\"windows-1251\"?>\r\n<playlist><title>Кино</title></playlist>";
        let bytes = encode_strict(WINDOWS_1251, xspf);
        let result = decode_playlist_text(&bytes, PlaylistKind::Xspf);
        assert_eq!(result.text, xspf);
        assert_eq!(result.encoding, "windows-1251");
        assert!(result.is_clean());

        let asx = "<?xml version='1.0' encoding='euc-jp'?><asx><title>夜に駆ける</title></asx>";
        let bytes = encode_strict(EUC_JP, asx);
        let result = decode_playlist_text(&bytes, PlaylistKind::Asx);
        assert_eq!(result.text, asx);
        assert_eq!(result.encoding, "euc-jp");

        let latin = "<?xml version=\"1.0\" encoding=\"iso-8859-1\"?><wpl><title>Café</title></wpl>";
        let (bytes, _, errors) = encoding_rs::WINDOWS_1252.encode(latin);
        assert!(!errors);
        let result = decode_playlist_text(&bytes, PlaylistKind::Wpl);
        assert_eq!(result.text, latin);
        assert!(result.is_clean());
        assert!(result.text.contains("Café"));
    }

    #[test]
    fn invalid_bytes_need_review_without_replacement_characters() {
        let invalid = [0x00, 0xFF];
        let result = decode_playlist_text(&invalid, PlaylistKind::M3u);
        assert!(result.needs_review);
        assert!(result.error.is_some());
        assert!(!result.text.contains('\u{FFFD}'));
        assert_eq!(result.text, "");

        let odd_utf16 = [0xFF, 0xFE, 0x41];
        let result = decode_playlist_text(&odd_utf16, PlaylistKind::M3u);
        assert!(result.needs_review);
        assert!(result.error.is_some());
        assert!(!result.text.contains('\u{FFFD}'));
    }

    #[test]
    fn encode_preserves_line_endings_bom_policy_and_xml_declaration() {
        let cue = "FILE \"Группа крови.flac\" WAVE\r\n  TRACK 01 AUDIO\r\n    TITLE \"Группа крови\"\r\n";
        let bytes = encode_playlist_utf8(cue, PlaylistKind::Cue);
        assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        assert_eq!(std::str::from_utf8(&bytes).unwrap(), cue);
        assert!(bytes.windows(2).filter(|w| *w == b"\r\n").count() == 3);

        let with_bom = encode_playlist_utf8_with_options(
            cue,
            PlaylistKind::Cue,
            &EncodeOptions {
                bom: true,
                ..EncodeOptions::default()
            },
        );
        assert!(with_bom.starts_with(&[0xEF, 0xBB, 0xBF]));
        assert_eq!(std::str::from_utf8(&with_bom[3..]).unwrap(), cue);

        let m3u8 = "#EXTM3U\r\n夜に駆ける.flac\r\n";
        let bytes = encode_playlist_utf8(m3u8, PlaylistKind::M3u8);
        assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        assert_eq!(std::str::from_utf8(&bytes).unwrap(), m3u8);

        let xspf = "<?xml version=\"1.0\" encoding=\"windows-1251\"?>\r\n<playlist>\r\n<title>Кино</title>\r\n</playlist>";
        let bytes = encode_playlist_utf8(xspf, PlaylistKind::Xspf);
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(text.contains("encoding=\"UTF-8\""));
        assert!(!text.contains("windows-1251"));
        assert_eq!(text.matches("\r\n").count(), 3);
        assert!(text.contains("<title>Кино</title>"));

        let wpl = "<?xml version='1.0' encoding='shift_jis'?><wpl><title>夜</title></wpl>";
        let text = String::from_utf8(encode_playlist_utf8(wpl, PlaylistKind::Wpl)).unwrap();
        assert!(text.contains("encoding='UTF-8'"));
        assert!(text.contains("<title>夜</title>"));

        let legacy = encode_playlist_utf8_with_options(
            "TITLE \"Кино\"\r\n",
            PlaylistKind::M3u,
            &EncodeOptions {
                legacy_m3u: true,
                ..EncodeOptions::default()
            },
        );
        assert_eq!(
            legacy,
            encode_strict(WINDOWS_1251, "TITLE \"Кино\"\r\n")
        );
    }

    #[test]
    fn decode_then_encode_roundtrips_cp1251_cue_with_crlf() {
        let original = "PERFORMER \"Кино\"\r\nTITLE \"Группа крови\"\r\nFILE \"Группа крови.flac\" WAVE\r\n";
        let legacy = encode_strict(WINDOWS_1251, original);
        let decoded = decode_playlist_text(&legacy, PlaylistKind::Cue);
        assert_eq!(decoded.text, original);
        let encoded = encode_playlist_utf8(&decoded.text, PlaylistKind::Cue);
        let roundtrip = decode_playlist_text(&encoded, PlaylistKind::Cue);
        assert_eq!(roundtrip.text, original);
        assert_eq!(roundtrip.encoding, "utf-8");
        assert_eq!(roundtrip.text.matches("\r\n").count(), 3);
    }

    #[test]
    fn apply_playlist_rewrites_cue_with_backup_preserves_audio_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("Группа крови.flac");
        fs::write(&audio, b"fake audio bytes").unwrap();
        let cue_path = dir.path().join("album.cue");
        let cue = "FILE \"Группа крови.flac\" WAVE\r\n  TRACK 01 AUDIO\r\n    TITLE \"Кино\"\r\n";
        let original_bytes = encode_strict(WINDOWS_1251, cue);
        fs::write(&cue_path, &original_bytes).unwrap();
        let backup_dir = dir.path().join("backup");

        let applied = apply_playlist(
            &cue_path,
            &PlaylistApplyOptions {
                backup_dir: Some(backup_dir.clone()),
                ..PlaylistApplyOptions::default()
            },
        );
        assert!(applied.written);
        assert!(applied.error.is_none());
        assert!(applied.warnings.is_empty(), "{:?}", applied.warnings);
        assert_eq!(
            std::fs::read(&cue_path).unwrap(),
            cue.as_bytes()
        );
        assert_eq!(
            std::fs::read(backup_dir.join("album.cue")).unwrap(),
            original_bytes
        );
        assert_eq!(
            std::fs::read(&audio).unwrap(),
            b"fake audio bytes"
        );

        let repeated = apply_playlist(&cue_path, &PlaylistApplyOptions::default());
        assert!(!repeated.written);
        assert!(repeated.error.is_none());

        let xspf_path = dir.path().join("list.xspf");
        let xspf = "<?xml version=\"1.0\" encoding=\"windows-1251\"?>\r\n<playlist><title>Кино</title></playlist>";
        fs::write(&xspf_path, encode_strict(WINDOWS_1251, xspf)).unwrap();
        let before = std::fs::read(&xspf_path).unwrap();
        let dry = apply_playlist(
            &xspf_path,
            &PlaylistApplyOptions {
                dry_run: true,
                ..PlaylistApplyOptions::default()
            },
        );
        assert!(!dry.written);
        assert_eq!(std::fs::read(&xspf_path).unwrap(), before);

        let applied = apply_playlist(&xspf_path, &PlaylistApplyOptions::default());
        assert!(applied.written);
        let text = String::from_utf8(std::fs::read(&xspf_path).unwrap()).unwrap();
        assert!(text.contains("encoding=\"UTF-8\""));
        assert!(!text.contains("windows-1251"));
        assert_eq!(text.matches("\r\n").count(), 1);

        let m3u8_path = dir.path().join("list.m3u8");
        let m3u8 = "#EXTM3U\r\n夜に駆ける.flac\r\n";
        fs::write(&m3u8_path, m3u8.as_bytes()).unwrap();
        let applied = apply_playlist(&m3u8_path, &PlaylistApplyOptions::default());
        assert!(!applied.written);
        let bytes = std::fs::read(&m3u8_path).unwrap();
        assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        assert_eq!(std::str::from_utf8(&bytes).unwrap(), m3u8);
    }
}
