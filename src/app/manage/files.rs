use super::*;
use crate::model::{is_remote_or_fuse_path, metadata_stamp};
use shoal::tagging::{self, TagData, TagField, TagFormat, TagKind};
use std::{collections::HashSet, fs};
fn local(p: &Path) -> Result<PathBuf> {
    if is_remote_or_fuse_path(p) || p.is_symlink() {
        return Err("Network or symbolic link".into());
    }
    let abs = fs::canonicalize(p)?;
    if is_remote_or_fuse_path(&abs) {
        return Err("Network path".into());
    }
    Ok(abs)
}
fn source(x: &Track) -> Result<&Path> {
    let p = x.path.as_deref().ok_or("No local file")?;
    if x.start_secs != 0. || x.playlist_path.is_some() {
        return Err("Playlist / CUE".into());
    }
    local(p)?;
    let meta = p.metadata()?;
    if x.file_identity.is_some() && x.file_identity != crate::model::file_identity(p, &meta) {
        return Err("File changed".into());
    }
    if !meta.is_file() || meta.permissions().readonly() || metadata_stamp(&meta) != x.file_stamp() {
        return Err("Read-only or changed since scan".into());
    }
    Ok(p)
}
pub(super) fn fields(x: &Track) -> [String; 13] {
    [
        x.title.clone(),
        x.artist.clone(),
        x.album.clone(),
        x.album_artist.clone(),
        x.year.to_string(),
        x.track_no.to_string(),
        x.disc_no.to_string(),
        x.genre.clone(),
        x.composer.clone(),
        x.performer.clone(),
        x.grouping.clone(),
        String::new(),
        x.rating.to_string(),
    ]
}
pub(super) fn write(x: &Track, changes: &[String; 13]) -> Result<Track> {
    let p = source(x)?;
    let mut updated = x.clone();
    if !changes[12].is_empty() {
        updated.rating = changes[12].parse::<u8>()?;
        if updated.rating > 5 {
            return Err("0–5".into());
        }
    }
    if changes[..12].iter().all(String::is_empty) {
        return Ok(updated);
    }
    let mut snap = tagging::read_tags(p)?;
    let kind = match snap.format {
        TagFormat::Mp3 | TagFormat::Wav | TagFormat::Aiff | TagFormat::Dsf => TagKind::Id3v2,
        TagFormat::Flac | TagFormat::Ogg | TagFormat::Opus => TagKind::VorbisComments,
        TagFormat::Mp4 => TagKind::Mp4Ilst,
        TagFormat::WavPack | TagFormat::Ape => TagKind::Ape,
        _ => return Err("Unsupported tag format".into()),
    };
    if snap.tag(kind).is_none() {
        let fields = snap
            .tag(TagKind::Id3v1)
            .map(|s| s.fields.clone())
            .unwrap_or_default();
        snap.tags.push(TagData {
            kind,
            fields,
            picture_count: 0,
            id3v2_version: None,
        });
    }
    let tag = snap.tag_mut(kind).unwrap();
    for (i, key) in [
        "title",
        "artist",
        "album",
        "album_artist",
        "date",
        "track_number",
        "disc_number",
        "genre",
        "composer",
        "performer",
        "content_group",
        "comment",
    ]
    .iter()
    .enumerate()
    {
        let v = &changes[i];
        if v.is_empty() {
            continue;
        }
        if (4..=6).contains(&i) {
            let n = v.parse::<u16>()?;
            if n == 0 || i == 4 && n > 9999 {
                return Err("Invalid number".into());
            }
        }
        let k = if i == 4 && tag.field("year").is_some() {
            "year"
        } else {
            *key
        };
        if let Some(field) = tag.field_mut(k) {
            field.value = v.clone()
        } else {
            tag.fields.push(TagField::new(k, v));
        }
    }
    source(x)?;
    tagging::write_tags(
        p,
        &snap,
        &tagging::TagWriteOptions {
            keep_id3v1: true,
            ..Default::default()
        },
    )?;
    let mut result = crate::model::refresh_file(p).ok_or("Rescan required")?;
    result.id = x.id;
    result.inherit_history(&updated);
    result.loudness_lufs = x.loudness_lufs;
    result.peak_level = x.peak_level;
    Ok(result)
}
fn safe(s: &str) -> String {
    let s = s.replace(|c: char| c.is_control() || "/\\:*?\"<>|".contains(c), "_");
    let s = s.trim_matches([' ', '.']);
    if s.is_empty() {
        "_".into()
    } else {
        s.to_string()
    }
}
pub(super) fn plan(tracks: &[Track], root: &Path, template: &str) -> Result<Vec<PathBuf>> {
    let base = local(root)?;
    if !base.is_dir() {
        return Err("Destination".into());
    }
    let mut taken = HashSet::new();
    let mut paths = vec![];
    for x in tracks {
        let p = source(x)?;
        if p.extension().is_some_and(|s| s.eq_ignore_ascii_case("wv"))
            && (p.with_extension("wvc").exists() || p.with_extension("WVC").exists())
        {
            return Err("WavPack correction file".into());
        }
        let mut to = base.clone();
        for part in template.split('/') {
            if part.is_empty() || part == "." || part == ".." {
                return Err("Invalid template".into());
            }
            let mut name = part.to_owned();
            for (k, v) in [
                ("{album_artist}", x.effective_album_artist()),
                ("{artist}", &x.artist),
                ("{album}", &x.album),
                ("{title}", &x.title),
                ("{track}", &format!("{:02}", x.track_no)),
                ("{disc}", &x.disc_no.to_string()),
                ("{year}", &x.year.to_string()),
            ] {
                name = name.replace(k, &safe(v));
            }
            if name.contains(['{', '}']) {
                return Err("Unknown template field".into());
            }
            to.push(safe(&name));
            if to.is_symlink() || is_remote_or_fuse_path(&to) {
                return Err("Unsafe destination".into());
            }
        }
        let ext = p.extension().and_then(|s| s.to_str()).ok_or("Extension")?;
        let stem = to.file_name().unwrap().to_string_lossy().into_owned();
        for n in 1..=10000 {
            let suffix = if n == 1 {
                String::new()
            } else {
                format!(" ({n})")
            };
            to.set_file_name(format!("{stem}{suffix}.{ext}"));
            if !to.try_exists()? && taken.insert(to.clone()) {
                break;
            }
            if n == 10000 {
                return Err("Name collision".into());
            }
        }
        paths.push(to);
    }
    Ok(paths)
}
fn copy_unique(p: &Path, to: &Path) -> Result<()> {
    let dir = to.parent().ok_or("Destination")?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    let mut file = fs::File::open(p)?;
    if std::io::copy(&mut file, &mut temp)? != file.metadata()?.len() {
        return Err("Incomplete copy".into());
    }
    temp.as_file()
        .set_permissions(file.metadata()?.permissions())?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(to)?;
    Ok(())
}
pub(super) fn organize(x: &Track, to: &Path, moving: bool) -> Result<Track> {
    let p = source(x)?;
    let dir = to.parent().ok_or("Destination")?;
    let mut ancestor = dir;
    while !ancestor.try_exists()? {
        if ancestor.is_symlink() {
            return Err("Link".into());
        }
        ancestor = ancestor.parent().ok_or("Destination")?;
    }
    if local(ancestor)? != ancestor {
        return Err("Destination changed".into());
    }
    fs::create_dir_all(dir)?;
    if local(dir)? != dir {
        return Err("Destination changed".into());
    }
    for name in ["cover.jpg", "folder.jpg", "cover.png", "folder.png"] {
        let side = p.with_file_name(name);
        let out = dir.join(name);
        if side.is_file() && !side.is_symlink() && !out.try_exists()? {
            copy_unique(&side, &out)?;
        }
    }
    copy_unique(p, to)?;
    let mut result = x.clone();
    result.path = Some(to.into());
    result.update_stamp(to)?;
    if moving {
        source(x)?;
        if crate::model::metadata_stamp(&to.metadata()?) != result.file_stamp() {
            return Err("Destination changed".into());
        }
        fs::remove_file(p)?;
    }
    Ok(result)
}
