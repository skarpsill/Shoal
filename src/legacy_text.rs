//! Detection and recovery of legacy text encodings in tags and playlist text.
//!
//! This module is deliberately pure: no filesystem access, no I/O, no UI
//! dependencies. It answers three questions:
//!
//! 1. Was a tag field originally written in a legacy encoding (CP1251,
//!    Shift_JIS, EUC-JP, …) and then read as Latin-1 by a tag reader?
//!    ([`latin1_bytes`], [`detect_id3_legacy`], [`decode_id3_field`]).
//! 2. Is a string that is already Unicode the result of double-encoding
//!    ("mojibake") such as `РџСЂРёРІРµС‚` or `ãƒ†ã‚¹ãƒˆ`?
//!    ([`repair_unicode_mojibake`]).
//! 3. Does a fixed-width ID3v1 field end in the middle of a multi-byte
//!    character? ([`truncated_multibyte_tail`]).
//!
//! Detection is conservative by design: it works across all fields of a tag,
//! prefers strict decoding without replacement, rejects valid Western
//! Latin-1 (`Café`, `Björk`, `Sigur Rós`, `Señor`), and reports ambiguous
//! short strings as [`LegacyDetection::NeedsReview`] instead of guessing.

use encoding_rs::{
    Encoding, BIG5, EUC_JP, EUC_KR, GBK, IBM866, ISO_2022_JP, ISO_8859_5, KOI8_R, SHIFT_JIS, UTF_8,
    WINDOWS_1251, WINDOWS_1252,
};

/// Confidence of a legacy-text detection or repair decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepairConfidence {
    /// Unambiguous decoding supported by enough text.
    High,
    /// Plausible decoding of short text; safe to apply automatically but less
    /// certain than [`RepairConfidence::High`].
    Medium,
    /// Insufficient evidence; callers should prefer `needs_review`.
    Low,
}

impl RepairConfidence {
    /// Lowercase string form used in reports (`"high"`, `"medium"`, `"low"`).
    pub fn as_str(self) -> &'static str {
        match self {
            RepairConfidence::High => "high",
            RepairConfidence::Medium => "medium",
            RepairConfidence::Low => "low",
        }
    }
}

/// Result of repairing double-encoded Unicode text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRepair {
    /// Repaired (meaningful) text.
    pub text: String,
    /// Byte encoding that was used in the reversible round-trip, e.g.
    /// `Some("windows-1251")` or `Some("windows-1252")`.
    pub encoding: Option<&'static str>,
    /// Always `High` for repairs returned by [`repair_unicode_mojibake`].
    pub confidence: RepairConfidence,
}

/// Outcome of inspecting raw tag field bytes for a legacy encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyDetection {
    /// Nothing but ASCII (or empty input) was present; nothing to repair.
    Ascii,
    /// Non-ASCII bytes were present but they do not decode plausibly as any
    /// legacy encoding (for example valid Western Latin-1). Leave unchanged.
    NoLegacyEncoding,
    /// A legacy encoding was detected with the given confidence.
    Detected {
        encoding: &'static Encoding,
        confidence: RepairConfidence,
    },
    /// Non-ASCII bytes look legacy, but the evidence is ambiguous or too
    /// short. Callers must not rewrite automatically; surface for review.
    NeedsReview { reason: &'static str },
}

impl LegacyDetection {
    /// The detected encoding, if any.
    pub fn encoding(&self) -> Option<&'static Encoding> {
        match self {
            LegacyDetection::Detected { encoding, .. } => Some(*encoding),
            _ => None,
        }
    }

    /// Confidence of a positive detection.
    pub fn confidence(&self) -> Option<RepairConfidence> {
        match self {
            LegacyDetection::Detected { confidence, .. } => Some(*confidence),
            _ => None,
        }
    }

    /// Whether the caller should surface this tag for manual review.
    pub fn is_needs_review(&self) -> bool {
        matches!(self, LegacyDetection::NeedsReview { .. })
    }

    /// Reason for `NeedsReview`, if applicable.
    pub fn needs_review_reason(&self) -> Option<&'static str> {
        match self {
            LegacyDetection::NeedsReview { reason } => Some(reason),
            _ => None,
        }
    }
}

/// Candidate legacy encodings tried by [`detect_id3_legacy_detailed`].
const CANDIDATES: &[&Encoding] = &[
    WINDOWS_1251,
    KOI8_R,
    IBM866,
    ISO_8859_5,
    SHIFT_JIS,
    EUC_JP,
    ISO_2022_JP,
    GBK,
    BIG5,
    EUC_KR,
];

/// Stable identifier for an encoding, matching report/CLI naming
/// (`"utf-8"`, `"windows-1251"`, `"shift_jis"`, …).
pub fn encoding_report_name(encoding: &'static Encoding) -> &'static str {
    match encoding.name() {
        "UTF-8" => "utf-8",
        "windows-1251" => "windows-1251",
        "windows-1252" => "windows-1252",
        "Shift_JIS" => "shift_jis",
        "EUC-JP" => "euc-jp",
        "ISO-2022-JP" => "iso-2022-jp",
        "GBK" => "gbk",
        "Big5" => "big5",
        "EUC-KR" => "euc-kr",
        "KOI8-R" => "koi8-r",
        "IBM866" => "ibm866",
        "ISO-8859-5" => "iso-8859-5",
        other => other,
    }
}

/// Recover the original bytes from a string that a tag reader decoded as
/// Latin-1.
///
/// This is lossless only when every `char` is in `U+0000..=U+00FF`; returns
/// `None` otherwise (for example when the string already contains real
/// Cyrillic or CJK characters).
pub fn latin1_bytes(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    for ch in text.chars() {
        let code = ch as u32;
        if code > 0xFF {
            return None;
        }
        out.push(code as u8);
    }
    Some(out)
}

/// Drop an incomplete trailing multi-byte character so that truncation (most
/// notably a fixed 30-byte ID3v1 field) does not produce `U+FFFD`.
///
/// Handles UTF-8, Shift_JIS, EUC-JP, GBK and Big5/EUC-KR. Single-byte
/// encodings and ISO-2022-JP are returned unchanged. Invalid bytes that are
/// not merely a truncated tail are also returned unchanged so that the strict
/// decoder can reject them.
pub fn truncated_multibyte_tail<'a>(bytes: &'a [u8], encoding: &'static Encoding) -> &'a [u8] {
    if encoding == UTF_8 {
        return match std::str::from_utf8(bytes) {
            Ok(_) => bytes,
            Err(err) if err.error_len().is_none() => &bytes[..err.valid_up_to()],
            Err(_) => bytes,
        };
    }

    if encoding == SHIFT_JIS {
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if b < 0x80 || (0xA1..=0xDF).contains(&b) {
                i += 1;
            } else if (0x81..=0x9F).contains(&b) || (0xE0..=0xFC).contains(&b) {
                if i + 1 >= bytes.len() {
                    return &bytes[..i];
                }
                let trail = bytes[i + 1];
                if !((0x40..=0x7E).contains(&trail) || (0x80..=0xFC).contains(&trail)) {
                    return bytes;
                }
                i += 2;
            } else {
                return bytes;
            }
        }
        return bytes;
    }

    if encoding == EUC_JP {
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if b < 0x80 {
                i += 1;
            } else if b == 0x8E {
                if i + 1 >= bytes.len() {
                    return &bytes[..i];
                }
                if !(0xA1..=0xDF).contains(&bytes[i + 1]) {
                    return bytes;
                }
                i += 2;
            } else if b == 0x8F {
                if i + 2 >= bytes.len() {
                    return &bytes[..i];
                }
                if !(0xA1..=0xFE).contains(&bytes[i + 1]) || !(0xA1..=0xFE).contains(&bytes[i + 2])
                {
                    return bytes;
                }
                i += 3;
            } else if (0xA1..=0xFE).contains(&b) {
                if i + 1 >= bytes.len() {
                    return &bytes[..i];
                }
                if !(0xA1..=0xFE).contains(&bytes[i + 1]) {
                    return bytes;
                }
                i += 2;
            } else {
                return bytes;
            }
        }
        return bytes;
    }

    if encoding == GBK {
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if b < 0x80 {
                i += 1;
            } else if (0x81..=0xFE).contains(&b) {
                if i + 1 >= bytes.len() {
                    return &bytes[..i];
                }
                let second = bytes[i + 1];
                if (0x30..=0x39).contains(&second) {
                    // GB18030 four-byte sequence.
                    if i + 3 >= bytes.len() {
                        return &bytes[..i];
                    }
                    if !(0x81..=0xFE).contains(&bytes[i + 2])
                        || !(0x30..=0x39).contains(&bytes[i + 3])
                    {
                        return bytes;
                    }
                    i += 4;
                } else {
                    if second == 0x7F || !(0x40..=0xFE).contains(&second) {
                        return bytes;
                    }
                    i += 2;
                }
            } else {
                return bytes;
            }
        }
        return bytes;
    }

    if encoding == BIG5 {
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if b < 0x80 {
                i += 1;
            } else if (0x81..=0xFE).contains(&b) {
                if i + 1 >= bytes.len() {
                    return &bytes[..i];
                }
                let trail = bytes[i + 1];
                if !((0x40..=0x7E).contains(&trail) || (0xA1..=0xFE).contains(&trail)) {
                    return bytes;
                }
                i += 2;
            } else {
                return bytes;
            }
        }
        return bytes;
    }

    if encoding == EUC_KR {
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if b < 0x80 {
                i += 1;
            } else if (0xA1..=0xFE).contains(&b) {
                if i + 1 >= bytes.len() {
                    return &bytes[..i];
                }
                if !(0xA1..=0xFE).contains(&bytes[i + 1]) {
                    return bytes;
                }
                i += 2;
            } else {
                return bytes;
            }
        }
        return bytes;
    }

    bytes
}

/// Decode one ID3 field with an already-chosen encoding.
///
/// Trailing NUL padding (ID3v1) and an incomplete multi-byte tail are trimmed
/// first. Decoding is strict: malformed byte sequences and control/private-use
/// characters yield `None`, never `U+FFFD`.
pub fn decode_id3_field(bytes: &[u8], encoding: &'static Encoding) -> Option<String> {
    let trimmed = trim_trailing_nuls(bytes);
    let slice = truncated_multibyte_tail(trimmed, encoding);
    let cow = encoding.decode_without_bom_handling_and_without_replacement(slice)?;
    let text = cow.into_owned();
    if text.chars().any(is_invalid_char) {
        return None;
    }
    Some(text)
}

/// Inspect all raw text fields of a tag and detect a legacy encoding.
///
/// Equivalent to [`detect_id3_legacy_detailed`] but returns only a confident
/// encoding; ambiguous or short input yields `None`.
pub fn detect_id3_legacy(fields: &[Vec<u8>]) -> Option<&'static Encoding> {
    detect_id3_legacy_detailed(fields).encoding()
}

/// Inspect all raw text fields of a tag and return the detailed decision.
///
/// Fields are analysed together so that a short title is backed by the artist
/// and album fields. Decision order:
///
/// 1. All-ASCII input → [`LegacyDetection::Ascii`].
/// 2. Strict UTF-8 over all non-ASCII fields → `UTF-8` (UTF-8 written into a
///    Latin-1 frame).
/// 3. Each legacy candidate must decode every non-ASCII field strictly,
///    without controls/private-use, and pass script plausibility.
/// 4. Ambiguous short input, pure-kanji Japanese text, or unresolved
///    multi-candidate ties → [`LegacyDetection::NeedsReview`].
pub fn detect_id3_legacy_detailed(fields: &[Vec<u8>]) -> LegacyDetection {
    let normalized: Vec<&[u8]> = fields
        .iter()
        .map(|field| trim_trailing_nuls(field))
        .filter(|field| !field.is_empty())
        .collect();
    let non_ascii: Vec<&[u8]> = normalized
        .iter()
        .copied()
        .filter(|field| field.iter().any(|&b| b >= 0x80))
        .collect();
    if non_ascii.is_empty() {
        return LegacyDetection::Ascii;
    }

    // Strict UTF-8 is unambiguous and takes precedence ("UTF-8 in a Latin-1
    // frame"). Decode strictly and reject control garbage.
    let utf8_ok = non_ascii.iter().all(|field| {
        match UTF_8.decode_without_bom_handling_and_without_replacement(field) {
            Some(cow) => !cow.chars().any(is_invalid_char),
            None => false,
        }
    });
    if utf8_ok {
        return LegacyDetection::Detected {
            encoding: UTF_8,
            confidence: RepairConfidence::High,
        };
    }

    // Windows-1252 smart punctuation misread as Latin-1 leaves C1 controls.
    // Only accept isolated punctuation in otherwise ASCII words. Clusters
    // may be multibyte Japanese or a DOS Cyrillic code page.
    if non_ascii.iter().all(|field| {
        field.iter().filter(|b| b.is_ascii_alphabetic()).count() >= 4
            && field.iter().enumerate().all(|(i, &b)| {
                b.is_ascii()
                    || (matches!(b, 0x91..=0x97 | 0x85)
                        && (i == 0 || field[i - 1].is_ascii())
                        && field.get(i + 1).is_none_or(u8::is_ascii))
            })
    }) {
        return LegacyDetection::Detected {
            encoding: WINDOWS_1252,
            confidence: RepairConfidence::Medium,
        };
    }

    let mut plausible: Vec<CandidateEval> = Vec::new();
    for &encoding in CANDIDATES {
        if let Some(eval) = evaluate_candidate(encoding, &non_ascii) {
            plausible.push(eval);
        }
    }
    if plausible.is_empty() {
        return LegacyDetection::NoLegacyEncoding;
    }

    let strong: Vec<&CandidateEval> = plausible.iter().filter(|eval| eval.strong).collect();
    if strong.is_empty() {
        return LegacyDetection::NeedsReview {
            reason: "legacy text is too short or ambiguous",
        };
    }

    let has_japanese_kana = plausible
        .iter()
        .any(|eval| eval.family == Family::Japanese && eval.kana_full > 0);
    let has_japanese_pure_han = plausible
        .iter()
        .any(|eval| eval.family == Family::Japanese && eval.kana_full == 0);
    let guess = chardetng_guess(&non_ascii);

    let mut pool: Vec<&CandidateEval> = strong.clone();
    if has_japanese_kana {
        // Full-width kana is strong evidence that cannot be produced by the
        // other candidate families; prefer Japanese candidates that show it.
        pool.retain(|eval| eval.family == Family::Japanese && eval.kana_full > 0);
    }

    let chosen: &CandidateEval = if pool.len() == 1 {
        pool[0]
    } else {
        match pool.iter().find(|eval| eval.encoding == guess) {
            Some(eval) => *eval,
            None => {
                return LegacyDetection::NeedsReview {
                    reason: "ambiguous legacy encoding candidates",
                }
            }
        }
    };

    // A pure-kanji string can be Japanese or Chinese; only trust a non-Japanese
    // result if the statistical tie-breaker agrees (e.g. lowercase CP1251 that
    // happens to pair up as GBK/Shift_JIS Han characters).
    if has_japanese_pure_han && !has_japanese_kana {
        match chosen.family {
            Family::Chinese | Family::Korean => {
                return LegacyDetection::NeedsReview {
                    reason: "possible Japanese kanji text is ambiguous",
                }
            }
            Family::Cyrillic if chosen.encoding != guess => {
                return LegacyDetection::NeedsReview {
                    reason: "ambiguous legacy encoding candidates",
                }
            }
            _ => {}
        }
    }

    let confidence = if chosen.evidence_letters >= 6 {
        RepairConfidence::High
    } else {
        RepairConfidence::Medium
    };
    LegacyDetection::Detected {
        encoding: chosen.encoding,
        confidence,
    }
}

/// Repair double-encoded Unicode text ("mojibake") only when confident.
///
/// The string is already valid Unicode (for example `РџСЂРёРІРµС‚` =
/// "Привет" UTF-8 decoded as CP1251, or `ãƒ†ã‚¹ãƒˆ` = "テスト" UTF-8 decoded
/// as Windows-1252). Recovery re-encodes the text with a legacy single-byte
/// encoding and decodes the resulting bytes strictly as UTF-8.
///
/// Returns `None` unless the original string shows at least two suspicious
/// characters, the round-trip is lossless, and the result removes at least two
/// suspicious characters. Valid Western text (`Café`, `Björk`, `Sigur Rós`,
/// `Señor`), valid Russian/Japanese, and ASCII are never changed.
pub fn repair_unicode_mojibake(text: &str) -> Option<TextRepair> {
    if text.is_empty() || text.is_ascii() {
        return None;
    }
    let original_bad = suspicious_count(text);
    if original_bad < 2 {
        return None;
    }

    let mut candidates: Vec<(String, &'static str, u32)> = Vec::new();
    for (encoding, name) in [
        (WINDOWS_1251, "windows-1251"),
        (WINDOWS_1252, "windows-1252"),
    ] {
        let (bytes, _, had_unmappable) = encoding.encode(text);
        if had_unmappable {
            continue;
        }
        let decoded = match UTF_8.decode_without_bom_handling_and_without_replacement(&bytes) {
            Some(cow) => cow.into_owned(),
            None => continue,
        };
        if decoded == text {
            continue;
        }
        if decoded.chars().any(is_invalid_char) {
            continue;
        }
        if !decoded.chars().any(|c| c.is_alphabetic()) {
            continue;
        }
        let decoded_bad = suspicious_count(&decoded);
        if decoded_bad + 2 > original_bad {
            continue;
        }
        if candidates
            .iter()
            .any(|(existing, _, _)| existing == &decoded)
        {
            continue;
        }
        candidates.push((decoded, name, decoded_bad));
    }

    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by_key(|(_, _, bad)| *bad);
    let best_bad = candidates[0].2;
    let best: Vec<&(String, &'static str, u32)> = candidates
        .iter()
        .filter(|(_, _, bad)| *bad == best_bad)
        .collect();
    if best.len() != 1 {
        return None;
    }
    let (decoded, name, _) = best[0];
    Some(TextRepair {
        text: decoded.clone(),
        encoding: Some(*name),
        confidence: RepairConfidence::High,
    })
}

// ---------------------------------------------------------------------------
// Detection internals
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Cyrillic,
    Japanese,
    Chinese,
    Korean,
}

fn family_of(encoding: &'static Encoding) -> Family {
    if encoding == WINDOWS_1251
        || encoding == KOI8_R
        || encoding == IBM866
        || encoding == ISO_8859_5
    {
        Family::Cyrillic
    } else if encoding == SHIFT_JIS || encoding == EUC_JP || encoding == ISO_2022_JP {
        Family::Japanese
    } else if encoding == GBK || encoding == BIG5 {
        Family::Chinese
    } else {
        Family::Korean
    }
}

struct CandidateEval {
    encoding: &'static Encoding,
    family: Family,
    strong: bool,
    evidence_letters: u32,
    kana_full: u32,
}

#[derive(Debug, Clone, Copy, Default)]
struct ScriptStats {
    ascii_letters: u32,
    latin_ext: u32,
    cyrillic_basic: u32,
    cyrillic_other: u32,
    kana_full: u32,
    halfwidth_kana: u32,
    han: u32,
    hangul: u32,
    other_letters: u32,
    suspicious: u32,
    has_control: bool,
}

impl ScriptStats {
    fn total_letters(&self) -> u32 {
        self.ascii_letters
            + self.latin_ext
            + self.cyrillic_basic
            + self.cyrillic_other
            + self.kana_full
            + self.halfwidth_kana
            + self.han
            + self.hangul
            + self.other_letters
    }

    fn cyrillic(&self) -> u32 {
        self.cyrillic_basic + self.cyrillic_other
    }

    fn japanese(&self) -> u32 {
        self.kana_full + self.han
    }

    fn add(&mut self, other: &ScriptStats) {
        self.ascii_letters += other.ascii_letters;
        self.latin_ext += other.latin_ext;
        self.cyrillic_basic += other.cyrillic_basic;
        self.cyrillic_other += other.cyrillic_other;
        self.kana_full += other.kana_full;
        self.halfwidth_kana += other.halfwidth_kana;
        self.han += other.han;
        self.hangul += other.hangul;
        self.other_letters += other.other_letters;
        self.suspicious += other.suspicious;
        self.has_control |= other.has_control;
    }
}

fn evaluate_candidate(encoding: &'static Encoding, fields: &[&[u8]]) -> Option<CandidateEval> {
    let family = family_of(encoding);
    let mut total = ScriptStats::default();

    for &raw in fields {
        // Cyrillic text clusters high bytes inside words; isolated high bytes
        // embedded in ASCII words are the signature of Western Latin-1
        // (`Café`, `Été à Noël`), not of a legacy Cyrillic encoding.
        if family == Family::Cyrillic && !cyrillic_bytes_clustered(raw) {
            return None;
        }
        let bytes = trim_trailing_nuls(raw);
        let slice = truncated_multibyte_tail(bytes, encoding);
        let decoded = encoding.decode_without_bom_handling_and_without_replacement(slice)?;
        let stats = classify(&decoded);
        if !field_plausible(family, &stats) {
            return None;
        }
        total.add(&stats);
    }

    let (evidence_letters, strong, kana_full) = match family {
        Family::Cyrillic => {
            let cyr = total.cyrillic();
            (cyr, cyr >= 3, 0)
        }
        Family::Japanese => {
            let jp = total.japanese();
            (jp, total.kana_full >= 1 && jp >= 3, total.kana_full)
        }
        Family::Chinese => (total.han, total.han >= 3, 0),
        Family::Korean => (total.hangul, total.hangul >= 3, 0),
    };

    Some(CandidateEval {
        encoding,
        family,
        strong,
        evidence_letters,
        kana_full,
    })
}

fn field_plausible(family: Family, stats: &ScriptStats) -> bool {
    if stats.has_control || stats.suspicious > 0 || stats.other_letters > 0 {
        return false;
    }
    let total = stats.total_letters();
    if total == 0 {
        return false;
    }
    match family {
        Family::Cyrillic => {
            if stats.kana_full > 0 || stats.halfwidth_kana > 0 || stats.han > 0 || stats.hangul > 0
            {
                return false;
            }
            let cyr = stats.cyrillic();
            if cyr == 0 {
                return false;
            }
            if stats.cyrillic_other > stats.cyrillic_basic {
                return false;
            }
            cyr * 100 >= total * 35
        }
        Family::Japanese => {
            if stats.cyrillic() > 0 || stats.hangul > 0 {
                return false;
            }
            if stats.halfwidth_kana > 0 {
                return false;
            }
            let jp = stats.japanese();
            if jp == 0 {
                return false;
            }
            jp * 100 >= total * 30
        }
        Family::Chinese => {
            if stats.cyrillic() > 0
                || stats.kana_full > 0
                || stats.halfwidth_kana > 0
                || stats.hangul > 0
            {
                return false;
            }
            if stats.han == 0 {
                return false;
            }
            stats.han * 100 >= total * 30
        }
        Family::Korean => {
            if stats.cyrillic() > 0
                || stats.kana_full > 0
                || stats.halfwidth_kana > 0
                || stats.han > 0
            {
                return false;
            }
            if stats.hangul == 0 {
                return false;
            }
            stats.hangul * 100 >= total * 30
        }
    }
}

/// True when raw bytes look like single-byte legacy text rather than Western
/// Latin-1: either two high bytes are adjacent (multi-letter legacy words) or
/// every high byte stands alone as a token (e.g. a lone `Я`), never glued to
/// surrounding ASCII letters (`Café`, `Björk`, `Été à Noël`).
fn cyrillic_bytes_clustered(raw: &[u8]) -> bool {
    let mut saw_high = false;
    for (i, &b) in raw.iter().enumerate() {
        if b < 0x80 {
            continue;
        }
        saw_high = true;
        if i > 0 && raw[i - 1] >= 0x80 {
            return true;
        }
        if i + 1 < raw.len() && raw[i + 1] >= 0x80 {
            return true;
        }
    }
    if !saw_high {
        return false;
    }
    for (i, &b) in raw.iter().enumerate() {
        if b < 0x80 {
            continue;
        }
        let prev_ascii_word = i > 0 && raw[i - 1].is_ascii_alphanumeric();
        let next_ascii_word = i + 1 < raw.len() && raw[i + 1].is_ascii_alphanumeric();
        if prev_ascii_word || next_ascii_word {
            return false;
        }
    }
    true
}

fn chardetng_guess(fields: &[&[u8]]) -> &'static Encoding {
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
    let last = fields.len().saturating_sub(1);
    for (i, field) in fields.iter().enumerate() {
        if i > 0 {
            detector.feed(b"\n", false);
        }
        detector.feed(field, i == last);
    }
    detector.guess(None, chardetng::Utf8Detection::Deny)
}

fn trim_trailing_nuls(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == 0 {
        end -= 1;
    }
    &bytes[..end]
}

fn classify(text: &str) -> ScriptStats {
    let mut s = ScriptStats::default();
    for c in text.chars() {
        if is_invalid_char(c) {
            s.has_control = true;
            continue;
        }
        if c.is_ascii() {
            if c.is_ascii_alphabetic() {
                s.ascii_letters += 1;
            }
            continue;
        }
        if is_basic_cyrillic(c) {
            s.cyrillic_basic += 1;
        } else if is_other_cyrillic(c) {
            s.cyrillic_other += 1;
        } else if is_kana_range(c) && c.is_alphabetic() {
            s.kana_full += 1;
        } else if is_halfwidth_kana(c) {
            s.halfwidth_kana += 1;
            s.suspicious += 1;
        } else if is_han(c) {
            s.han += 1;
        } else if is_hangul(c) {
            s.hangul += 1;
        } else if is_latin_extended_letter(c) {
            s.latin_ext += 1;
            s.suspicious += 1;
        } else if c.is_alphabetic() {
            s.other_letters += 1;
            s.suspicious += 1;
        } else if is_common_punctuation(c) {
            // Neutral punctuation/symbol permitted in normal tags.
        } else {
            s.suspicious += 1;
        }
    }
    s
}

/// Number of characters that look wrong/unusual in normal tag text. Used to
/// gate double-mojibake repair.
fn suspicious_count(text: &str) -> u32 {
    let stats = classify(text);
    stats.suspicious + stats.cyrillic_other
}

fn is_invalid_char(c: char) -> bool {
    if c == '\u{FFFD}' {
        return true;
    }
    let code = c as u32;
    (code < 0x20 && !matches!(c, '\t' | '\n' | '\r'))
        || (0x7F..=0x9F).contains(&code)
        || (0xE000..=0xF8FF).contains(&code)
        || code == 0xFFFE
        || code == 0xFFFF
}

fn is_basic_cyrillic(c: char) -> bool {
    matches!(c, 'А'..='Я' | 'а'..='я' | 'Ё' | 'ё')
}

fn is_other_cyrillic(c: char) -> bool {
    let code = c as u32;
    (0x0400..=0x052F).contains(&code) && !is_basic_cyrillic(c)
}

fn is_kana_range(c: char) -> bool {
    let code = c as u32;
    (0x3040..=0x309F).contains(&code)
        || (0x30A0..=0x30FF).contains(&code)
        || (0x31F0..=0x31FF).contains(&code)
}

fn is_halfwidth_kana(c: char) -> bool {
    let code = c as u32;
    (0xFF61..=0xFF9F).contains(&code)
}

fn is_han(c: char) -> bool {
    let code = c as u32;
    (0x3400..=0x4DBF).contains(&code)
        || (0x4E00..=0x9FFF).contains(&code)
        || (0xF900..=0xFAFF).contains(&code)
        || (0x20000..=0x2A6DF).contains(&code)
        || (0x2A700..=0x2B73F).contains(&code)
        || (0x2B740..=0x2B81F).contains(&code)
}

fn is_hangul(c: char) -> bool {
    let code = c as u32;
    (0x1100..=0x11FF).contains(&code)
        || (0x3130..=0x318F).contains(&code)
        || (0xAC00..=0xD7AF).contains(&code)
}

fn is_latin_extended_letter(c: char) -> bool {
    let code = c as u32;
    c.is_alphabetic() && ((0x00C0..=0x024F).contains(&code) || (0x1E00..=0x1EFF).contains(&code))
}

fn is_common_punctuation(c: char) -> bool {
    let code = c as u32;
    matches!(
        c,
        '«' | '»'
            | '„'
            | '“'
            | '”'
            | '‘'
            | '’'
            | '–'
            | '—'
            | '…'
            | '•'
            | '·'
            | '№'
            | '°'
            | '©'
            | '®'
            | '™'
            | '€'
            | '§'
            | '±'
            | '・'
            | 'ー'
    ) || (0x3000..=0x303F).contains(&code)
        || (0xFF01..=0xFF0F).contains(&code)
        || (0xFF1A..=0xFF20).contains(&code)
        || (0xFF3B..=0xFF40).contains(&code)
        || (0xFF5B..=0xFF65).contains(&code)
        || (0xFFE0..=0xFFE5).contains(&code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cp1251_bytes(s: &str) -> Vec<u8> {
        encode_strict(WINDOWS_1251, s)
    }

    fn shift_jis_bytes(s: &str) -> Vec<u8> {
        encode_strict(SHIFT_JIS, s)
    }

    fn euc_jp_bytes(s: &str) -> Vec<u8> {
        encode_strict(EUC_JP, s)
    }

    fn encode_strict(encoding: &'static Encoding, s: &str) -> Vec<u8> {
        let (bytes, _, had_errors) = encoding.encode(s);
        assert!(
            !had_errors,
            "test fixture cannot be encoded as {}",
            encoding.name()
        );
        bytes.into_owned()
    }

    /// What a Latin-1 tag reader (`lofty`) produces from raw bytes.
    fn read_as_latin1(bytes: &[u8]) -> String {
        bytes.iter().map(|&b| b as char).collect()
    }

    fn fields_from_latin1(strings: &[&str]) -> Vec<Vec<u8>> {
        strings
            .iter()
            .map(|s| latin1_bytes(s).expect("test string must be Latin-1 encodable"))
            .collect()
    }

    #[test]
    fn latin1_bytes_roundtrip_and_rejection() {
        assert_eq!(latin1_bytes("Café"), Some(vec![0x43, 0x61, 0x66, 0xE9]));
        assert_eq!(latin1_bytes("Ãðóïïà"), Some(cp1251_bytes("Группа")));
        assert_eq!(latin1_bytes(""), Some(Vec::new()));
        // Real Unicode letters above U+00FF cannot be represented.
        assert_eq!(latin1_bytes("Группа крови"), None);
        assert_eq!(latin1_bytes("夜に駆ける"), None);
        let mojibake = read_as_latin1(&cp1251_bytes("Группа крови"));
        assert_eq!(latin1_bytes(&mojibake), Some(cp1251_bytes("Группа крови")));
    }

    #[test]
    fn detect_cp1251_russian_across_tag_fields() {
        let originals = ["Группа крови", "Кино", "Виктор Цой"];
        let fields: Vec<Vec<u8>> = originals.iter().map(|s| cp1251_bytes(s)).collect();

        assert_eq!(detect_id3_legacy(&fields), Some(WINDOWS_1251));
        let detection = detect_id3_legacy_detailed(&fields);
        assert_eq!(
            detection,
            LegacyDetection::Detected {
                encoding: WINDOWS_1251,
                confidence: RepairConfidence::High,
            }
        );
        assert_eq!(encoding_report_name(WINDOWS_1251), "windows-1251");

        for (raw, expected) in fields.iter().zip(originals.iter()) {
            let decoded = decode_id3_field(raw, WINDOWS_1251).expect("strict decode");
            assert_eq!(&decoded, expected);
            assert!(!decoded.contains('\u{FFFD}'));
        }
    }

    #[test]
    fn cp1251_through_latin1_reader_is_recovered() {
        // Simulate lofty: ID3v1/ID3v2.3 encoding=0 bytes shown as Latin-1.
        let originals = ["Группа крови", "Кино", "Виктор Цой"];
        let fields: Vec<Vec<u8>> = originals
            .iter()
            .map(|s| latin1_bytes(&read_as_latin1(&cp1251_bytes(s))).unwrap())
            .collect();

        let detected = detect_id3_legacy(&fields).expect("detected encoding");
        assert_eq!(detected, WINDOWS_1251);
        for (raw, expected) in fields.iter().zip(originals.iter()) {
            assert_eq!(decode_id3_field(raw, detected).as_deref(), Some(*expected));
        }
    }

    #[test]
    fn detect_shift_jis_japanese_across_tag_fields() {
        let originals = ["夜に駆ける", "宇多田ヒカル"];
        let fields: Vec<Vec<u8>> = originals.iter().map(|s| shift_jis_bytes(s)).collect();

        let detection = detect_id3_legacy_detailed(&fields);
        assert_eq!(
            detection,
            LegacyDetection::Detected {
                encoding: SHIFT_JIS,
                confidence: RepairConfidence::High,
            }
        );
        assert_eq!(detect_id3_legacy(&fields), Some(SHIFT_JIS));
        assert_eq!(encoding_report_name(SHIFT_JIS), "shift_jis");

        for (raw, expected) in fields.iter().zip(originals.iter()) {
            let decoded = decode_id3_field(raw, SHIFT_JIS).expect("strict decode");
            assert_eq!(&decoded, expected);
            assert!(!decoded.contains('\u{FFFD}'));
        }

        // Same path through a Latin-1 reading tag reader.
        let latin1_first = read_as_latin1(&fields[0]);
        let latin1_second = read_as_latin1(&fields[1]);
        let latin1_fields = fields_from_latin1(&[latin1_first.as_str(), latin1_second.as_str()]);
        assert_eq!(detect_id3_legacy(&latin1_fields), Some(SHIFT_JIS));
        assert_eq!(
            decode_id3_field(&latin1_fields[0], SHIFT_JIS).as_deref(),
            Some("夜に駆ける")
        );
    }

    #[test]
    fn detect_euc_jp_japanese() {
        let originals = ["夜に駆ける", "宇多田ヒカル"];
        let fields: Vec<Vec<u8>> = originals.iter().map(|s| euc_jp_bytes(s)).collect();

        let detection = detect_id3_legacy_detailed(&fields);
        assert_eq!(
            detection,
            LegacyDetection::Detected {
                encoding: EUC_JP,
                confidence: RepairConfidence::High,
            }
        );
        assert_eq!(encoding_report_name(EUC_JP), "euc-jp");
        for (raw, expected) in fields.iter().zip(originals.iter()) {
            assert_eq!(decode_id3_field(raw, EUC_JP).as_deref(), Some(*expected));
        }
    }

    #[test]
    fn detect_utf8_written_in_latin1_frame() {
        let originals = ["Группа крови", "Кино"];
        let utf8_fields: Vec<Vec<u8>> = originals.iter().map(|s| s.as_bytes().to_vec()).collect();

        let detection = detect_id3_legacy_detailed(&utf8_fields);
        assert_eq!(
            detection,
            LegacyDetection::Detected {
                encoding: UTF_8,
                confidence: RepairConfidence::High,
            }
        );
        assert_eq!(detect_id3_legacy(&utf8_fields), Some(UTF_8));
        for (raw, expected) in utf8_fields.iter().zip(originals.iter()) {
            assert_eq!(decode_id3_field(raw, UTF_8).as_deref(), Some(*expected));
        }

        // And through a Latin-1 reader that converted the UTF-8 bytes to
        // Latin-1 characters first.
        let mojibake = read_as_latin1(&utf8_fields[0]);
        let recovered = fields_from_latin1(&[mojibake.as_str()]);
        assert_eq!(detect_id3_legacy(&recovered), Some(UTF_8));
        assert_eq!(
            decode_id3_field(&recovered[0], UTF_8).as_deref(),
            Some(originals[0])
        );
    }

    #[test]
    fn valid_utf8_is_not_changed() {
        for original in ["Группа крови", "夜に駆ける", "Café", "Björk", "plain ASCII"]
        {
            let fields = vec![original.as_bytes().to_vec()];
            // ASCII-only has nothing to do; UTF-8 decodes to the same text.
            let detection = detect_id3_legacy_detailed(&fields);
            if original.is_ascii() {
                assert_eq!(detection, LegacyDetection::Ascii);
                assert_eq!(detect_id3_legacy(&fields), None);
            } else {
                assert_eq!(
                    detection,
                    LegacyDetection::Detected {
                        encoding: UTF_8,
                        confidence: RepairConfidence::High,
                    }
                );
                let decoded = decode_id3_field(&fields[0], UTF_8).unwrap();
                assert_eq!(decoded, original);
            }
            // Already-Unicode strings need no mojibake repair. Latin-1 byte
            // recovery is only impossible once a char is above U+00FF.
            let has_above_latin1 = original.chars().any(|c| c as u32 > 0xFF);
            assert_eq!(latin1_bytes(original).is_none(), has_above_latin1);
            assert!(repair_unicode_mojibake(original).is_none());
        }
    }

    #[test]
    fn western_latin1_is_not_flagged() {
        let western = [
            "Café",
            "Björk",
            "Sigur Rós",
            "Señor",
            "Ærøskøbing",
            "Été à Noël",
            "crème brûlée",
            "naïve façade",
        ];
        for text in western {
            let field = vec![latin1_bytes(text).unwrap()];
            let detection = detect_id3_legacy_detailed(&field);
            assert!(
                !matches!(detection, LegacyDetection::Detected { .. }),
                "{text:?} must not be detected as legacy: {detection:?}"
            );
            assert_eq!(detect_id3_legacy(&field), None, "{text:?}");
            assert!(
                repair_unicode_mojibake(text).is_none(),
                "{text:?} must not be mojibake-repaired"
            );
        }

        // All Western fields combined still must not trigger a legacy decode.
        let combined: Vec<Vec<u8>> = western.iter().map(|s| latin1_bytes(s).unwrap()).collect();
        assert_eq!(detect_id3_legacy(&combined), None);
    }

    #[test]
    fn mixed_western_and_cyrillic_fields_are_left_alone() {
        // One field looks like intentional Western Latin-1; do not guess a
        // legacy encoding for the whole tag.
        let fields = vec![cp1251_bytes("Кино"), latin1_bytes("Café").unwrap()];
        assert_eq!(detect_id3_legacy(&fields), None);
        assert!(!matches!(
            detect_id3_legacy_detailed(&fields),
            LegacyDetection::Detected { .. }
        ));
    }

    #[test]
    fn truncated_shift_jis_id3v1_tail() {
        // 14 two-byte characters (28 bytes) + ASCII 'A' (29) + lead byte of
        // another character = 30 bytes, like an ID3v1 field cut mid-character.
        let base = "夜に駆ける宇多田ヒカル夜に駆";
        let mut field = shift_jis_bytes(base);
        assert_eq!(field.len(), 28);
        field.push(b'A');
        let next = shift_jis_bytes("夜");
        field.push(next[0]);
        assert_eq!(field.len(), 30);

        let trimmed = truncated_multibyte_tail(&field, SHIFT_JIS);
        assert_eq!(trimmed.len(), 29);
        assert_eq!(&trimmed[..], &field[..29]);

        let decoded = decode_id3_field(&field, SHIFT_JIS).expect("no replacement char");
        assert_eq!(decoded, format!("{base}A"));
        assert!(!decoded.contains('\u{FFFD}'));

        // Complete input is returned unchanged.
        let complete = shift_jis_bytes(base);
        assert_eq!(
            truncated_multibyte_tail(&complete, SHIFT_JIS),
            &complete[..]
        );
    }

    #[test]
    fn truncated_euc_jp_and_gbk_tails() {
        let base = "夜に駆ける";
        let mut euc = euc_jp_bytes(base);
        let lead = euc_jp_bytes("夜")[0];
        euc.push(lead);
        let trimmed = truncated_multibyte_tail(&euc, EUC_JP);
        assert_eq!(trimmed, &euc_jp_bytes(base)[..]);
        assert_eq!(decode_id3_field(&euc, EUC_JP).as_deref(), Some(base));

        let gbk_base = "你好";
        let mut gbk = encode_strict(GBK, gbk_base);
        let gbk_lead = encode_strict(GBK, "你")[0];
        gbk.push(gbk_lead);
        assert_eq!(
            truncated_multibyte_tail(&gbk, GBK),
            &encode_strict(GBK, gbk_base)[..]
        );
        assert_eq!(decode_id3_field(&gbk, GBK).as_deref(), Some(gbk_base));

        // Single-byte encodings are unchanged.
        let cp = cp1251_bytes("Кино");
        assert_eq!(truncated_multibyte_tail(&cp, WINDOWS_1251), &cp[..]);

        // Incomplete UTF-8 tail (leading byte of a two-byte character).
        let mut utf8 = "Кино".as_bytes().to_vec();
        let extra = "т".as_bytes();
        utf8.push(extra[0]);
        assert_eq!(truncated_multibyte_tail(&utf8, UTF_8), "Кино".as_bytes());
        assert_eq!(decode_id3_field(&utf8, UTF_8).as_deref(), Some("Кино"));
    }

    #[test]
    fn double_mojibake_repair_high_confidence() {
        let repaired = repair_unicode_mojibake("РџСЂРёРІРµС‚").expect("russian double mojibake");
        assert_eq!(repaired.text, "Привет");
        assert_eq!(repaired.encoding, Some("windows-1251"));
        assert_eq!(repaired.confidence, RepairConfidence::High);
        assert!(!repaired.text.contains('\u{FFFD}'));

        let repaired = repair_unicode_mojibake("ãƒ†ã‚¹ãƒˆ").expect("japanese double mojibake");
        assert_eq!(repaired.text, "テスト");
        assert_eq!(repaired.encoding, Some("windows-1252"));
        assert_eq!(repaired.confidence, RepairConfidence::High);

        let repaired = repair_unicode_mojibake("ÐŸÑ€Ð¸Ð²ÐµÑ‚").expect("utf8 read as latin-1");
        assert_eq!(repaired.text, "Привет");
        assert_eq!(repaired.encoding, Some("windows-1252"));

        // Idempotent: repaired text is no longer mojibake.
        assert!(repair_unicode_mojibake("Привет").is_none());
        assert!(repair_unicode_mojibake("テスト").is_none());
        assert!(repair_unicode_mojibake(&repaired.text).is_none());
    }

    #[test]
    fn short_and_ambiguous_strings_need_review() {
        // Short Russian strings without context are not auto-detected.
        for short in ["Я", "Ёж"] {
            let fields = vec![cp1251_bytes(short)];
            let detection = detect_id3_legacy_detailed(&fields);
            assert!(
                detection.is_needs_review(),
                "{short:?} should need review, got {detection:?}"
            );
            assert_eq!(detect_id3_legacy(&fields), None, "{short:?}");
        }

        // Pure kanji without kana is ambiguous between Japanese and Chinese.
        let kanji = vec![shift_jis_bytes("夜駆")];
        let detection = detect_id3_legacy_detailed(&kanji);
        assert!(detection.is_needs_review(), "pure kanji: {detection:?}");
        assert_eq!(detect_id3_legacy(&kanji), None);

        // Single kana character is too short for auto-repair.
        let single_kana = vec![shift_jis_bytes("あ")];
        assert!(detect_id3_legacy_detailed(&single_kana).is_needs_review());
        assert_eq!(detect_id3_legacy(&single_kana), None);
    }

    #[test]
    fn decode_id3_field_is_strict_and_trims_id3v1_padding() {
        // Invalid byte sequences must not produce U+FFFD.
        assert_eq!(decode_id3_field(&[0x81, 0x20], SHIFT_JIS), None);
        assert_eq!(decode_id3_field(&[0xFF, 0xFE], UTF_8), None);
        assert_eq!(decode_id3_field(&[0x81], SHIFT_JIS), Some(String::new()));

        // ID3v1-style NUL padding is ignored.
        let mut padded = cp1251_bytes("Кино");
        padded.resize(30, 0);
        assert_eq!(
            decode_id3_field(&padded, WINDOWS_1251).as_deref(),
            Some("Кино")
        );

        // C1 controls from an undefined single-byte position are rejected.
        assert_eq!(decode_id3_field(&[0x98], WINDOWS_1251), None);
    }

    #[test]
    fn report_names_and_helpers() {
        assert_eq!(encoding_report_name(UTF_8), "utf-8");
        assert_eq!(encoding_report_name(WINDOWS_1251), "windows-1251");
        assert_eq!(encoding_report_name(SHIFT_JIS), "shift_jis");
        assert_eq!(encoding_report_name(EUC_JP), "euc-jp");
        assert_eq!(encoding_report_name(GBK), "gbk");
        assert_eq!(encoding_report_name(BIG5), "big5");
        assert_eq!(encoding_report_name(EUC_KR), "euc-kr");
        assert_eq!(encoding_report_name(KOI8_R), "koi8-r");
        assert_eq!(encoding_report_name(IBM866), "ibm866");
        assert_eq!(encoding_report_name(ISO_8859_5), "iso-8859-5");
        assert_eq!(RepairConfidence::High.as_str(), "high");
        assert_eq!(RepairConfidence::Medium.as_str(), "medium");
        assert_eq!(RepairConfidence::Low.as_str(), "low");
        assert_eq!(LegacyDetection::Ascii.encoding(), None);
        assert!(!LegacyDetection::Ascii.is_needs_review());
        let nr = LegacyDetection::NeedsReview { reason: "x" };
        assert!(nr.is_needs_review());
        assert_eq!(nr.needs_review_reason(), Some("x"));
        assert_eq!(nr.confidence(), None);
    }

    #[test]
    fn idempotent_after_detection_and_decoding() {
        // After repairing we get real Unicode; it must not be detected again.
        let fields = vec![cp1251_bytes("Группа крови"), cp1251_bytes("Кино")];
        let encoding = detect_id3_legacy(&fields).unwrap();
        let repaired: Vec<String> = fields
            .iter()
            .map(|raw| decode_id3_field(raw, encoding).unwrap())
            .collect();
        for text in &repaired {
            assert_eq!(latin1_bytes(text), None);
            let utf8_fields = vec![text.as_bytes().to_vec()];
            assert_eq!(detect_id3_legacy(&utf8_fields), Some(UTF_8));
            assert_eq!(
                decode_id3_field(&utf8_fields[0], UTF_8).as_deref(),
                Some(text.as_str())
            );
        }
    }
}
