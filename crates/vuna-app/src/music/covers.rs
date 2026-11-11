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
pub fn save_in(dir: &Path, media: &MediaId, picture: &Picture) -> Option<PathBuf> {
    if let Some(done) = cached_in(dir, media) {
        return Some(done);
    }
    let ext = vuna_audio::cover::extension_for_mime(&picture.mime)?;
    let path = dir.join(format!("{}.{ext}", stem(media)));
    let tmp = dir.join(format!("{}.{ext}.part", stem(media)));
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
}
