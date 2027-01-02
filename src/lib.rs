//! Shoal library crate.
//!
//! This target holds the GUI-independent core shared by the player binary
//! (`shoal`) and headless tools such as tag/encoding maintenance. Modules added
//! here must not depend on `egui`, `eframe`, or the application UI.

pub mod i18n;
pub mod legacy_text;
pub mod media_io;
pub mod playlist_text;
pub mod playlists;
pub mod tag_repair;
pub mod tag_report;
pub mod tagging;
pub mod updates;
pub mod version;

/// Return None for non-Windows paths, and distinguish mapped drives from
/// ordinary and verbatim local drive paths without stripping UNC prefixes.
#[cfg(windows)]
pub fn windows_remote_path(path: &std::path::Path) -> Option<bool> {
    use std::path::{Component, Prefix};
    use windows::{core::PCWSTR, Win32::Storage::FileSystem::GetDriveTypeW};
    let Component::Prefix(prefix) = path.components().next()? else {
        return None;
    };
    let drive = match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => letter,
        _ => return Some(true),
    };
    let root = [drive as u16, b':' as u16, b'\\' as u16, 0];
    // SAFETY: root is a live, null-terminated UTF-16 drive root.
    Some(unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == 4 })
}
#[cfg(all(windows, test))]
#[test]
fn local_and_verbatim_drives_agree_and_unc_is_remote() {
    use std::path::Path;
    assert_eq!(
        windows_remote_path(Path::new(r"C:\Music")),
        windows_remote_path(Path::new(r"\\?\C:\Music"))
    );
    for path in [r"\\nas\share\track", r"\\?\UNC\nas\share\track"] {
        assert_eq!(windows_remote_path(Path::new(path)), Some(true));
    }
}
