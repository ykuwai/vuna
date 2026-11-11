//! The covers stored in audio files, kept as image files in the cache so a page can show them
//! without opening the song: `<cache>/audio-covers/<media id>.<jpg|png|...>`, the picture's
//! bytes as the file held them (no decoding, no resizing). The media id is the song's `v1`
//! fingerprint with `:` written as `_`, as in the other caches (`png_cache`).
//!
//! A song without a picture of its own takes its folder's cover (`cover.jpg` and the like),
//! which is not copied: [`cover_for`] finds it where it is.

use std::path::{Path, PathBuf};
use vuna_audio::Picture;
use vuna_core::MediaId;

/// The folder of the cache (it may not exist yet).
pub fn dir() -> Option<PathBuf> {
    crate::png_cache::dir("audio-covers")
}

/// The extensions a cached cover can have, in the order they are looked for.
const EXTENSIONS: &[&str] = &["jpg", "png", "webp", "gif", "bmp"];

fn stem(media: &MediaId) -> String {
    media.as_str().replace(':', "_")
}

/// The cached cover of `media` in the cache folder `dir`, if one was saved.
pub fn cached_in(dir: &Path, media: &MediaId) -> Option<PathBuf> {
    let stem = stem(media);
    EXTENSIONS
        .iter()
        .map(|ext| dir.join(format!("{stem}.{ext}")))
        .find(|p| p.is_file())
}

/// The cached cover of `media`, if the scan saved one.
#[allow(dead_code)] // for the music pages, which come later
pub fn cached(media: &MediaId) -> Option<PathBuf> {
    cached_in(&dir()?, media)
}

/// The picture to show for the song `media` at `path`: its own cover from the cache, else its
/// folder's cover. Blocking: it looks at the disk.
#[allow(dead_code)] // for the music pages, which come later
pub fn cover_for(media: &MediaId, path: &Path) -> Option<PathBuf> {
    cached(media).or_else(|| vuna_audio::cover::find_folder_cover(path.parent()?))
}

/// Saves `picture` as the cover of `media` in `dir`, unless one is there already. The file
/// appears whole or not at all (written beside and renamed). `None` for a picture of a type
/// vuna cannot show, or when it could not be written.
///
/// The file written beside has a name of its own (`<stem>.<ext>.<pid>-<n>.part`): the scan and
/// an open may save the same song's cover at once, in this process or another window's.
pub fn save_in(dir: &Path, media: &MediaId, picture: &Picture) -> Option<PathBuf> {
    if let Some(done) = cached_in(dir, media) {
        return Some(done);
    }
    let ext = vuna_audio::cover::extension_for_mime(&picture.mime)?;
    let path = dir.join(format!("{}.{ext}", stem(media)));
    static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dir.join(format!(
        "{}.{ext}.{}-{n}.part",
        stem(media),
        std::process::id()
    ));
    let written = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&tmp, &picture.data))
        .and_then(|()| std::fs::rename(&tmp, &path));
    match written {
        Ok(()) => Some(path),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            tracing::warn!("audio cover of {}: {e}", media.as_str());
            None
        }
    }
}

/// How long a cover file is let alone by [`prune_in`] after it was written: one being written
/// now, or saved for a song played from outside the saved folders (which has no row; it is
/// saved again the next time it is played).
pub const PRUNE_GRACE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Deletes the files in the cache folder `dir` that are the cover of none of `keep` (the songs
/// the library lists), unless written less than `grace` ago: the covers of files that changed,
/// were removed, or left the sidebar folders. Returns how many were deleted.
pub fn prune_in(dir: &Path, keep: &[MediaId], grace: std::time::Duration) -> usize {
    let keep: std::collections::HashSet<String> = keep.iter().map(stem).collect();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.filter_map(|e| e.ok()) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        // `<stem>.<ext>`, or `<stem>.<ext>[.<pid>-<n>].part` left by a write that did not end.
        let Some((stem, ext)) = name.split_once('.') else {
            continue;
        };
        let ours = EXTENSIONS.iter().any(|e| {
            ext == *e
                || ext.strip_suffix(".part").is_some_and(|rest| {
                    rest == *e
                        || rest
                            .strip_prefix(*e)
                            .and_then(|r| r.strip_prefix('.'))
                            .is_some_and(|tag| !tag.contains('.'))
                })
        });
        if !ours || keep.contains(stem) {
            continue;
        }
        let recent = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_none_or(|age| age < grace);
        if !recent && entry.file_type().is_ok_and(|t| t.is_file()) {
            match std::fs::remove_file(entry.path()) {
                Ok(()) => removed += 1,
                Err(e) => tracing::debug!("audio cover {name}: {e}"),
            }
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(mime: &str) -> Picture {
        Picture {
            data: vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3],
            mime: mime.to_owned(),
        }
    }

    #[test]
    fn a_cover_is_saved_once_under_the_media_id() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("audio-covers");
        let media = MediaId::v1(10, 7);
        assert_eq!(cached_in(&dir, &media), None);
        let path = save_in(&dir, &media, &picture("image/jpeg")).unwrap();
        assert_eq!(path.extension().unwrap(), "jpg");
        assert!(!path.file_name().unwrap().to_string_lossy().contains(':'));
        assert_eq!(std::fs::read(&path).unwrap(), picture("").data);
        assert_eq!(cached_in(&dir, &media), Some(path.clone()));
        // Saved already: the first one stays.
        assert_eq!(save_in(&dir, &media, &picture("image/png")), Some(path));
        // A type that is no picture is not saved.
        let other = MediaId::v1(11, 8);
        assert_eq!(save_in(&dir, &other, &picture("application/pdf")), None);
        assert_eq!(cached_in(&dir, &other), None);
        // No file is left half written.
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
    }

    #[test]
    fn covers_no_song_lists_go_once_they_are_old() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("audio-covers");
        let (kept, old, new) = (MediaId::v1(1, 1), MediaId::v1(2, 2), MediaId::v1(3, 3));
        let kept_path = save_in(&dir, &kept, &picture("image/jpeg")).unwrap();
        let old_path = save_in(&dir, &old, &picture("image/png")).unwrap();
        let new_path = save_in(&dir, &new, &picture("image/jpeg")).unwrap();
        let part = dir.join(format!("{}.jpg.part", stem(&old)));
        let tagged = dir.join(format!("{}.png.123-4.part", stem(&old)));
        let other = dir.join("notes.txt");
        std::fs::write(&part, b"x").unwrap();
        std::fs::write(&tagged, b"x").unwrap();
        std::fs::write(&other, b"x").unwrap();
        let long_ago = std::time::SystemTime::now() - 2 * PRUNE_GRACE;
        for p in [&kept_path, &old_path, &part, &tagged, &other] {
            std::fs::File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }
        assert_eq!(prune_in(&dir, std::slice::from_ref(&kept), PRUNE_GRACE), 3);
        // Listed, written just now, or not a cover: kept.
        assert!(kept_path.is_file());
        assert!(new_path.is_file());
        assert!(other.is_file());
        assert!(!old_path.exists());
        assert!(!part.exists());
        assert!(!tagged.exists());
        // A folder that is not there is nothing to do.
        assert_eq!(prune_in(&tmp.path().join("none"), &[], PRUNE_GRACE), 0);
    }
}
