//! Playlist and CUE-sheet parsers used by the library scanner.
//!
//! Parsing is intentionally dependency-free and tolerant: playlists come from
//! many players, use different encodings, relative/absolute paths, URLs and
//! inconsistent whitespace. The scanner resolves parsed entries into `Track`s.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const PLAYLIST_EXTENSIONS: &[&str] = &["cue", "m3u", "m3u8", "pls", "xspf", "wpl", "asx"];

pub(crate) fn is_playlist_extension(ext: &str) -> bool {
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    PLAYLIST_EXTENSIONS.contains(&ext.as_str())
}

pub(crate) fn is_cue_extension(ext: &str) -> bool {
    ext.trim_start_matches('.').eq_ignore_ascii_case("cue")
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlaylistEntry {
    pub path: PathBuf,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub duration: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CueTrack {
    pub album_artist: Option<String>,
    pub file: PathBuf,
    pub track_no: u16,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub year: Option<u16>,
    pub start_secs: f64,
}

/// Decode the common text encodings found in local playlists/CUE sheets.
pub(crate) fn decode_text(bytes: &[u8]) -> String {
    shoal::playlist_text::decode_playlist_text(bytes, shoal::playlist_text::PlaylistKind::Unknown)
        .into_text()
}

fn decode_percent(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn resolve_local_path(base_dir: &Path, raw: &str) -> Option<PathBuf> {
    let mut value = raw.trim().trim_matches('"').trim();
    if value.is_empty() {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mms://")
        || lower.starts_with("rtsp://")
        || lower.starts_with("rtmp://")
    {
        return None;
    }
    if let Some(rest) = value.strip_prefix("file://") {
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        value = rest;
        let decoded = decode_percent(value);
        let path = if cfg!(windows)
            && decoded.starts_with('/')
            && decoded.as_bytes().get(2) == Some(&b':')
        {
            decoded[1..].to_string()
        } else {
            decoded
        };
        let mut path = PathBuf::from(path);
        if !path.is_absolute() {
            path = base_dir.join(path);
        }
        return Some(path);
    }
    let decoded = if value.contains('%') {
        decode_percent(value)
    } else {
        value.to_string()
    };
    let normalized = if cfg!(windows) {
        decoded.replace('/', "\\")
    } else {
        decoded.replace('\\', "/")
    };
    let path = PathBuf::from(normalized.trim());
    if path.as_os_str().is_empty() {
        None
    } else if path.is_absolute() {
        Some(path)
    } else {
        Some(base_dir.join(path))
    }
}

fn ext_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
}

fn parse_extinf(rest: &str) -> (Option<String>, Option<String>, Option<f64>) {
    let (dur, title) = rest.split_once(',').unwrap_or(("", rest));
    let duration = dur
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|d| d.is_finite() && *d >= 0.0);
    let title = title.trim();
    let title = if title.is_empty() {
        None
    } else {
        Some(title.to_string())
    };
    let (artist, title) = match title.as_deref().and_then(|t| t.split_once(" - ")) {
        Some((artist, name)) => (
            Some(artist.trim().to_string()).filter(|s| !s.is_empty()),
            Some(name.trim().to_string()).filter(|s| !s.is_empty()),
        ),
        None => (None, title),
    };
    (title, artist, duration)
}

fn parse_m3u(base_dir: &Path, text: &str) -> Vec<PlaylistEntry> {
    let mut out = Vec::new();
    let mut pending_title = None;
    let mut pending_artist = None;
    let mut pending_duration = None;
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let (title, artist, duration) = parse_extinf(rest);
            pending_title = title;
            pending_artist = artist;
            pending_duration = duration;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(path) = resolve_local_path(base_dir, line) {
            out.push(PlaylistEntry {
                path,
                title: pending_title.take(),
                artist: pending_artist.take(),
                duration: pending_duration.take(),
            });
        } else {
            pending_title = None;
            pending_artist = None;
            pending_duration = None;
        }
    }
    out
}

fn parse_pls(base_dir: &Path, text: &str) -> Vec<PlaylistEntry> {
    let mut rows: BTreeMap<usize, (Option<PathBuf>, Option<String>, Option<f64>)> = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with(';') || line.starts_with('[') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        let (num, kind) = if let Some(rest) = key.strip_prefix("file") {
            (rest, "file")
        } else if let Some(rest) = key.strip_prefix("title") {
            (rest, "title")
        } else if let Some(rest) = key.strip_prefix("length") {
            (rest, "length")
        } else {
            continue;
        };
        let Ok(num) = num.trim().parse::<usize>() else {
            continue;
        };
        if num == 0 {
            continue;
        }
        let row = rows.entry(num).or_default();
        match kind {
            "file" => row.0 = resolve_local_path(base_dir, value),
            "title" => row.1 = (!value.is_empty()).then(|| value.to_string()),
            "length" => {
                row.2 = value
                    .parse::<f64>()
                    .ok()
                    .filter(|d| d.is_finite() && *d >= 0.0)
            }
            _ => {}
        }
    }
    rows.into_values()
        .filter_map(|(path, title, duration)| {
            let path = path?;
            let (title, artist) = match title.as_deref().and_then(|t| t.split_once(" - ")) {
                Some((a, t)) => (
                    Some(t.trim().to_string()).filter(|s| !s.is_empty()),
                    Some(a.trim().to_string()).filter(|s| !s.is_empty()),
                ),
                None => (title, None),
            };
            Some(PlaylistEntry {
                path,
                title,
                artist,
                duration,
            })
        })
        .collect()
}

fn decode_xml_entities(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let Some(end) = tail.find(';') else {
            out.push_str(tail);
            return out;
        };
        let entity = &tail[1..end];
        let replacement = match entity {
            "amp" => Some("&".to_string()),
            "lt" => Some("<".to_string()),
            "gt" => Some(">".to_string()),
            "quot" => Some("\"".to_string()),
            "apos" => Some("'".to_string()),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string())
            }
            _ if entity.starts_with('#') => entity[1..]
                .parse::<u32>()
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string()),
            _ => None,
        };
        if let Some(replacement) = replacement {
            out.push_str(&replacement);
        } else {
            out.push_str(&tail[..=end]);
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

fn clean_xml_text(s: &str) -> String {
    let s = s.trim();
    let s = s
        .strip_prefix("<![CDATA[")
        .and_then(|v| v.strip_suffix("]]>"))
        .unwrap_or(s);
    decode_xml_entities(s).trim().to_string()
}

fn find_blocks(xml: &str, tag: &str) -> Vec<String> {
    let lower = xml.to_ascii_lowercase();
    let open = format!("<{}", tag.to_ascii_lowercase());
    let close = format!("</{}>", tag.to_ascii_lowercase());
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = lower[from..].find(&open) {
        let start = from + rel;
        let after = start + open.len();
        let Some(next) = lower[after..].chars().next() else {
            break;
        };
        if !(next.is_whitespace() || next == '>' || next == '/') {
            from = after;
            continue;
        }
        let Some(gt_rel) = lower[after..].find('>') else {
            break;
        };
        let gt = after + gt_rel;
        if lower[start..=gt].ends_with("/>") {
            from = gt + 1;
            continue;
        }
        let Some(close_rel) = lower[gt + 1..].find(&close) else {
            break;
        };
        let end = gt + 1 + close_rel;
        out.push(xml[gt + 1..end].to_string());
        from = end + close.len();
    }
    out
}

fn extract_tag_text(xml: &str, tag: &str) -> Option<String> {
    let lower = xml.to_ascii_lowercase();
    let open = format!("<{}", tag.to_ascii_lowercase());
    let close = format!("</{}>", tag.to_ascii_lowercase());
    let mut from = 0usize;
    while let Some(rel) = lower[from..].find(&open) {
        let start = from + rel;
        let after = start + open.len();
        let Some(next) = lower[after..].chars().next() else {
            return None;
        };
        if !(next.is_whitespace() || next == '>' || next == '/') {
            from = after;
            continue;
        }
        let Some(gt_rel) = lower[after..].find('>') else {
            return None;
        };
        let gt = after + gt_rel;
        if lower[start..=gt].ends_with("/>") {
            return None;
        }
        let Some(close_rel) = lower[gt + 1..].find(&close) else {
            return None;
        };
        let value = clean_xml_text(&xml[gt + 1..gt + 1 + close_rel]);
        return (!value.is_empty()).then_some(value);
    }
    None
}

fn extract_attr(tag: &str, attr: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{}=", attr.to_ascii_lowercase());
    let mut from = 0usize;
    while let Some(rel) = lower[from..].find(&needle) {
        let pos = from + rel;
        if pos > 0 {
            let before = lower.as_bytes()[pos - 1];
            if before.is_ascii_alphanumeric() || before == b'_' || before == b'-' {
                from = pos + needle.len();
                continue;
            }
        }
        let mut value = tag[pos + needle.len()..].trim_start();
        let quote = value.chars().next()?;
        if quote != '"' && quote != '\'' {
            let end = value.find(char::is_whitespace).unwrap_or(value.len());
            let raw = &value[..end];
            return Some(decode_xml_entities(raw));
        }
        value = &value[quote.len_utf8()..];
        let end = value.find(quote)?;
        return Some(decode_xml_entities(&value[..end]));
    }
    None
}

fn parse_xspf(base_dir: &Path, text: &str) -> Vec<PlaylistEntry> {
    let mut out = Vec::new();
    for block in find_blocks(text, "track") {
        let Some(location) = extract_tag_text(&block, "location") else {
            continue;
        };
        let Some(path) = resolve_local_path(base_dir, &location) else {
            continue;
        };
        let title = extract_tag_text(&block, "title");
        let artist = extract_tag_text(&block, "creator");
        let duration = extract_tag_text(&block, "duration")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|ms| ms / 1000.0);
        out.push(PlaylistEntry {
            path,
            title,
            artist,
            duration,
        });
    }
    out
}

fn attr_paths(base_dir: &Path, text: &str, tags: &[&str], attr: &str) -> Vec<PlaylistEntry> {
    let lower = text.to_ascii_lowercase();
    let mut out = Vec::new();
    for tag in tags {
        let open = format!("<{}", tag.to_ascii_lowercase());
        let mut from = 0usize;
        while let Some(rel) = lower[from..].find(&open) {
            let start = from + rel;
            let after = start + open.len();
            let Some(next) = lower[after..].chars().next() else {
                break;
            };
            if !(next.is_whitespace() || next == '>' || next == '/') {
                from = after;
                continue;
            }
            let Some(gt_rel) = lower[after..].find('>') else {
                break;
            };
            let gt = after + gt_rel;
            let tag_text = &text[start..=gt];
            if let Some(raw) = extract_attr(tag_text, attr) {
                if let Some(path) = resolve_local_path(base_dir, &raw) {
                    out.push(PlaylistEntry {
                        path,
                        title: None,
                        artist: None,
                        duration: None,
                    });
                }
            }
            from = gt + 1;
        }
    }
    out
}

/// Preflight before expanding relative paths and cloning CUE metadata.
/// The scanner also charges actual parsed entries to the nested budget.
pub(crate) fn within_budget(ext: &str, text: &str, mut left: usize) -> bool {
    if matches!(ext, "xspf" | "wpl" | "asx") {
        for tag in text.split('<').skip(1) {
            let name = tag
                .split(|c: char| c.is_whitespace() || c == '/' || c == '>')
                .next()
                .unwrap_or("");
            if ["track", "media", "ref", "entryref"]
                .iter()
                .any(|t| name.eq_ignore_ascii_case(t))
            {
                if left == 0 {
                    return false;
                }
                left -= 1;
            }
        }
        return true;
    }
    for line in text.lines() {
        let line = line.trim();
        let entry = match ext {
            "cue" => {
                if line.len() > 4096 {
                    return false;
                }
                line.split_whitespace()
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case("TRACK"))
            }
            "pls" => line
                .get(..4)
                .is_some_and(|s| s.eq_ignore_ascii_case("File")),
            _ => !line.is_empty() && !line.starts_with('#'),
        };
        if entry {
            if left == 0 {
                return false;
            }
            left -= 1;
        }
    }
    true
}

pub(crate) fn parse_playlist(path: &Path, text: &str) -> Vec<PlaylistEntry> {
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    match ext_lower(path).as_deref() {
        Some("m3u") | Some("m3u8") => parse_m3u(base_dir, text),
        Some("pls") => parse_pls(base_dir, text),
        Some("xspf") => parse_xspf(base_dir, text),
        Some("wpl") => attr_paths(base_dir, text, &["media"], "src"),
        Some("asx") => attr_paths(base_dir, text, &["ref", "entryref"], "href"),
        _ => Vec::new(),
    }
}

fn unquote_cue(value: &str) -> String {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return rest[..end].to_string();
        }
    }
    value.to_string()
}

fn parse_cue_file_line(rest: &str) -> Option<String> {
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    if rest.starts_with('"') {
        let inner = &rest[1..];
        let end = inner.find('"')?;
        return Some(inner[..end].to_string());
    }
    Some(rest.split_whitespace().next()?.to_string())
}

fn parse_cue_timestamp(value: &str) -> Option<f64> {
    let mut parts = value.trim().split(':');
    let minutes = parts.next()?.parse::<u32>().ok()?;
    let seconds = parts.next()?.parse::<u8>().ok()?;
    let frames = parts.next().unwrap_or("0").parse::<u8>().ok()?;
    if parts.next().is_some() || seconds >= 60 || frames >= 75 {
        return None;
    }
    let ticks = (u64::from(minutes) * 60 + u64::from(seconds)) * 75 + u64::from(frames);
    Some(ticks as f64 / 75.)
}

struct CuePending {
    file: PathBuf,
    track_no: u16,
    audio: bool,
    title: Option<String>,
    artist: Option<String>,
    start_secs: Option<f64>,
}

/// Parse a CUE sheet; returned paths are resolved relative to the sheet.
pub(crate) fn parse_cue(path: &Path, text: &str) -> Vec<CueTrack> {
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut out = Vec::new();
    let mut album_title: Option<String> = None;
    let mut album_artist: Option<String> = None;
    let mut genre: Option<String> = None;
    let mut year: Option<u16> = None;
    let mut current_file: Option<PathBuf> = None;
    let mut current: Option<CuePending> = None;

    let flush = |current: &mut Option<CuePending>,
                 out: &mut Vec<CueTrack>,
                 album_title: &Option<String>,
                 album_artist: &Option<String>,
                 genre: &Option<String>,
                 year: &Option<u16>| {
        if let Some(track) = current.take() {
            if track.audio {
                if let Some(start_secs) = track.start_secs {
                    out.push(CueTrack {
                        file: track.file,
                        track_no: track.track_no,
                        title: track.title,
                        artist: track.artist.or_else(|| album_artist.clone()),
                        album: album_title.clone(),
                        album_artist: album_artist.clone(),
                        genre: genre.clone(),
                        year: *year,
                        start_secs,
                    });
                }
            }
        }
    };

    for raw_line in text.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        let upper = line.to_ascii_uppercase();
        if let Some(rest) = upper.strip_prefix("REM ") {
            let rest = &line[line.len() - rest.len()..];
            let (key, value) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            let value = value.trim().trim_matches('"');
            match key.to_ascii_uppercase().as_str() {
                "GENRE" => genre = (!value.is_empty()).then(|| value.to_string()),
                "DATE" | "YEAR" => {
                    year = value
                        .get(..4)
                        .and_then(|v| v.parse::<u16>().ok())
                        .or_else(|| value.parse::<u16>().ok());
                }
                _ => {}
            }
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("FILE ")
            .or_else(|| line.strip_prefix("file "))
        {
            if let Some(raw) = parse_cue_file_line(rest) {
                if let Some(resolved) = resolve_local_path(base_dir, &raw) {
                    current_file = Some(resolved.clone());
                    if let Some(track) = &mut current {
                        track.file = resolved;
                    }
                }
            }
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("TRACK ")
            .or_else(|| line.strip_prefix("track "))
        {
            flush(
                &mut current,
                &mut out,
                &album_title,
                &album_artist,
                &genre,
                &year,
            );
            let mut fields = rest.split_whitespace();
            let Some(number) = fields.next().and_then(|v| v.parse::<u16>().ok()) else {
                continue;
            };
            let audio = fields
                .next()
                .is_none_or(|t| t.eq_ignore_ascii_case("AUDIO"));
            if let Some(file) = current_file.clone() {
                current = Some(CuePending {
                    file,
                    track_no: number,
                    audio,
                    title: None,
                    artist: None,
                    start_secs: None,
                });
            }
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("TITLE ")
            .or_else(|| line.strip_prefix("title "))
        {
            let value = unquote_cue(rest);
            if value.is_empty() {
                continue;
            }
            if let Some(track) = &mut current {
                if track.title.is_none() {
                    track.title = Some(value);
                }
            } else {
                album_title = Some(value);
            }
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("PERFORMER ")
            .or_else(|| line.strip_prefix("performer "))
        {
            let value = unquote_cue(rest);
            if value.is_empty() {
                continue;
            }
            if let Some(track) = &mut current {
                if track.artist.is_none() {
                    track.artist = Some(value);
                }
            } else {
                album_artist = Some(value);
            }
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("INDEX ")
            .or_else(|| line.strip_prefix("index "))
        {
            if let Some(track) = &mut current {
                if !track.audio {
                    continue;
                }
                let mut fields = rest.split_whitespace();
                let Some(number) = fields.next().and_then(|v| v.parse::<u16>().ok()) else {
                    continue;
                };
                let Some(time) = fields.next().and_then(parse_cue_timestamp) else {
                    continue;
                };
                if number == 1 || (number == 0 && track.start_secs.is_none()) {
                    track.start_secs = Some(time);
                }
            }
        }
    }
    flush(
        &mut current,
        &mut out,
        &album_title,
        &album_artist,
        &genre,
        &year,
    );
    // CUE metadata `TITLE` is parsed as the track title when it appears after
    // `TRACK`; for the album field use the album-level title from the sheet.
    // Recover it separately when possible: the first track's album fallback.
    out
}

/// Parse an album-level title from a CUE sheet for callers that need it.
#[cfg(test)]
pub(crate) fn parse_cue_album_title(text: &str) -> Option<String> {
    let mut seen_track = false;
    for raw_line in text.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("TRACK ") {
            seen_track = true;
        }
        if seen_track {
            break;
        }
        if let Some(rest) = line
            .strip_prefix("TITLE ")
            .or_else(|| line.strip_prefix("title "))
        {
            let value = unquote_cue(rest);
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_m3u_with_extinf_and_relative_urls() {
        let entries = parse_playlist(
            Path::new("/music/list.m3u"),
            "\u{feff}#EXTM3U\n#EXTINF:123,Artist - Song One\n01.flac\n#EXTINF:45,Song Two\nfile:///music/sub/two%20two.mp3\nhttps://example.invalid/stream\n../other/three.wav\n",
        );
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].path, PathBuf::from("/music/01.flac"));
        assert_eq!(entries[0].title.as_deref(), Some("Song One"));
        assert_eq!(entries[0].artist.as_deref(), Some("Artist"));
        assert_eq!(entries[0].duration, Some(123.0));
        assert_eq!(entries[1].path, PathBuf::from("/music/sub/two two.mp3"));
        assert_eq!(entries[1].title.as_deref(), Some("Song Two"));
        assert_eq!(entries[2].path, PathBuf::from("/music/../other/three.wav"));
    }

    #[test]
    fn parses_pls_entries_in_numeric_order() {
        let entries = parse_playlist(
            Path::new("/music/list.pls"),
            "[playlist]\nNumberOfEntries=2\nFile2=two.mp3\nTitle2=Second\nLength2=90\nFile1=one.flac\nTitle1=First\nLength1=10\n",
        );
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, PathBuf::from("/music/one.flac"));
        assert_eq!(entries[0].title.as_deref(), Some("First"));
        assert_eq!(entries[1].path, PathBuf::from("/music/two.mp3"));
        assert_eq!(entries[1].duration, Some(90.0));
    }

    #[test]
    fn parses_xspf_wpl_and_asx() {
        let xspf = r#"<playlist version="1"><trackList><track><location>file:///music/a%20b.flac</location><title>A &amp; B</title><creator>Art</creator><duration>60000</duration></track></trackList></playlist>"#;
        let entries = parse_playlist(Path::new("/music/p.xspf"), xspf);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, PathBuf::from("/music/a b.flac"));
        assert_eq!(entries[0].title.as_deref(), Some("A & B"));
        assert_eq!(entries[0].artist.as_deref(), Some("Art"));
        assert_eq!(entries[0].duration, Some(60.0));

        let wpl = r#"<smil><body><seq><media src="file:///music/w.wav"/><media src="x.mp3"/></seq></body></smil>"#;
        let entries = parse_playlist(Path::new("/music/p.wpl"), wpl);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, PathBuf::from("/music/w.wav"));
        assert_eq!(entries[1].path, PathBuf::from("/music/x.mp3"));

        let asx = r#"<asx><entry><ref href="a.wma"/></entry><entryref href="b.mp3"/></asx>"#;
        let entries = parse_playlist(Path::new("/music/p.asx"), asx);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, PathBuf::from("/music/a.wma"));
        assert_eq!(entries[1].path, PathBuf::from("/music/b.mp3"));
    }

    #[test]
    fn parses_cue_tracks_metadata_and_timestamps() {
        let cue = r#"REM GENRE Rock
REM DATE 2020
PERFORMER "Album Artist"
TITLE "Album Title"
FILE "album.flac" WAVE
  TRACK 02 AUDIO
    TITLE "Second"
    PERFORMER "Guest"
    INDEX 01 03:10:37
  TRACK 01 AUDIO
    TITLE "First"
    INDEX 00 00:00:00
    INDEX 01 00:02:00
  TRACK 03 MODE1/2352
    INDEX 01 05:00:00
"#;
        let tracks = parse_cue(Path::new("/music/album.cue"), cue);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].track_no, 2);
        assert_eq!(tracks[0].file, PathBuf::from("/music/album.flac"));
        assert_eq!(tracks[0].title.as_deref(), Some("Second"));
        assert_eq!(tracks[0].artist.as_deref(), Some("Guest"));
        assert_eq!(tracks[0].album.as_deref(), Some("Album Title"));
        assert_eq!(tracks[0].genre.as_deref(), Some("Rock"));
        assert_eq!(tracks[0].year, Some(2020));
        assert!((tracks[0].start_secs - (190.0 + 37.0 / 75.0)).abs() < 1e-9);
        assert_eq!(tracks[1].track_no, 1);
        assert_eq!(tracks[1].title.as_deref(), Some("First"));
        assert!((tracks[1].start_secs - 2.0).abs() < 1e-9);
        assert_eq!(parse_cue_album_title(cue).as_deref(), Some("Album Title"));
    }

    #[test]
    fn decodes_utf16_and_utf8_bom() {
        let utf8 = [0xEF, 0xBB, 0xBF, b'a', b'b'];
        assert_eq!(decode_text(&utf8), "ab");
        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain("ok".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(decode_text(&utf16), "ok");
    }

    #[test]
    fn decodes_legacy_encodings_and_xml_declaration() {
        use encoding_rs::{EUC_JP, SHIFT_JIS, WINDOWS_1251};

        let cue = "FILE \"Группа крови.flac\" WAVE\r\nTITLE \"Кино\"\r\n";
        let (bytes, _, errors) = WINDOWS_1251.encode(cue);
        assert!(!errors);
        assert_eq!(decode_text(&bytes), cue);

        let m3u = "#EXTINF:231,宇多田ヒカル - 夜に駆ける\r\n夜に駆ける.flac\r\n";
        let (bytes, _, errors) = SHIFT_JIS.encode(m3u);
        assert!(!errors);
        assert_eq!(decode_text(&bytes), m3u);

        let euc = "夜に駆ける.flac\r\n";
        let (bytes, _, errors) = EUC_JP.encode(euc);
        assert!(!errors);
        assert_eq!(decode_text(&bytes), euc);

        let xspf = "<?xml version=\"1.0\" encoding=\"windows-1251\"?>\r\n<playlist><title>Кино</title></playlist>";
        let (bytes, _, errors) = WINDOWS_1251.encode(xspf);
        assert!(!errors);
        assert_eq!(decode_text(&bytes), xspf);

        let invalid = [0x00, 0xFF];
        let decoded = decode_text(&invalid);
        assert!(!decoded.contains('\u{FFFD}'));
    }
}
