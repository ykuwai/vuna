//! The cards of audio files on a folder page (D-083): what the music scan knows of each song (its
//! title, length, whether it is spoken audio, its cover), and the small picture of the cover
//! the card shows.
//!
//! The listing reads the folder's rows in one query and looks for pictures already made; a
//! cover without its small picture is made by the folder page's background work
//! ([`make_picture`]), never on the window's thread. A song the scan has not read yet (a folder
//! outside the sidebar) is named by its file, takes its folder's cover, and is spoken audio only
//! by its extension. A song without any cover shows a tile with an icon: a note for music, a
//! voice for spoken audio.

use crate::folder::file_name;
use crate::home::VideoEntry;
use crate::photo::EntryKind;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use vuna_library::Library;

/// The long side of a cover's small picture: sharp on the largest cards.
pub const PICTURE_EDGE: u32 = 480;

/// The cards of the audio files `files` (all directly in `dir`, which `real` names as the
/// library spells it), in the order given. Blocking (one query, a stat per file, one directory
/// read for the folder cover): call it on a worker.
pub fn entries(lib: &Library, dir: &Path, real: &Path, files: &[PathBuf]) -> Vec<VideoEntry> {
    if files.is_empty() {
        return Vec::new();
    }
    let rows: HashMap<String, vuna_library::AudioEntry> = lib
        .audio_in_folder(real)
        .unwrap_or_default()
        .into_iter()
        .map(|row| (file_name(&row.path), row))
        .collect();
    let folder_cover = vuna_audio::cover::find_folder_cover(dir);
    let folder = file_name(dir);
    files
        .iter()
        .map(|path| {
            let row = rows.get(&file_name(path)).filter(|row| {
                std::fs::metadata(path).is_ok_and(|m| {
                    m.len() == row.size && vuna_library::mtime_ns(&m) == row.mtime_ns
                })
            });
            let cover = row
                .filter(|r| r.meta.has_embedded_cover)
                .and_then(|r| super::covers::cached(&r.meta.media))
                .or_else(|| folder_cover.clone());
            let thumbnail = cover.as_deref().and_then(picture_made);
            VideoEntry {
                path: path.clone(),
                title: row
                    .map(|r| r.title())
                    .unwrap_or_else(|| crate::folder::stem_title(path)),
                folder: folder.clone(),
                media: row.map(|r| r.meta.media.clone()),
                duration: row.and_then(|r| r.meta.duration),
                spoken: row.map_or_else(|| spoken_by_name(path), |r| r.meta.spoken),
                aspect: Some(1.0),
                thumbnail,
                cover,
                kind: EntryKind::Audio,
                ..VideoEntry::default()
            }
        })
        .collect()
}

/// Spoken audio by its name alone (an audiobook's `.m4b`), for a file the scan has not read.
fn spoken_by_name(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    vuna_core::kinds::SPOKEN_EXTENSIONS
        .iter()
        .any(|e| e.eq_ignore_ascii_case(ext))
}

/// Where the small picture of the cover at `source` is kept: named by the cover's path, size and
/// time, so a cover that changes gets a new one. `None` without a cache folder or a readable
/// cover.
pub fn picture_path(source: &Path) -> Option<PathBuf> {
    Some(crate::png_cache::dir("audio-cards")?.join(picture_name(source)?))
}

/// The file name of the small picture of the cover at `source` (see [`picture_path`]).
fn picture_name(source: &Path) -> Option<String> {
    use std::hash::{Hash, Hasher};
    let meta = std::fs::metadata(source).ok()?;
    let mut h = std::hash::DefaultHasher::new();
    source.hash(&mut h);
    meta.len().hash(&mut h);
    vuna_library::mtime_ns(&meta).hash(&mut h);
    PICTURE_EDGE.hash(&mut h);
    Some(format!("{:016x}.png", h.finish()))
}

/// The small picture of the cover at `source`, if it was made already.
fn picture_made(source: &Path) -> Option<PathBuf> {
    picture_path(source).filter(|p| p.is_file())
}

/// Makes the small picture of the card's cover, if it has one and the picture is not made yet,
/// and puts it on the card. Blocking (decodes the cover): call it on a worker. Returns whether
/// the card has a picture now.
pub fn make_picture(e: &mut VideoEntry) -> bool {
    match crate::png_cache::dir("audio-cards") {
        Some(dir) => make_picture_in(e, &dir),
        None => false,
    }
}

/// [`make_picture`] with the pictures kept in `dir`.
fn make_picture_in(e: &mut VideoEntry, dir: &Path) -> bool {
    if e.thumbnail.is_some() {
        return true;
    }
    let Some(source) = e.cover.clone() else {
        return false;
    };
    let Some(target) = picture_name(&source).map(|name| dir.join(name)) else {
        return false;
    };
    if !target.is_file() {
        let options = vuna_image::DecodeOptions {
            max_size: Some((PICTURE_EDGE, PICTURE_EDGE)),
            prefer_scaled: true,
            ..Default::default()
        };
        let image = match vuna_image::decode(&source, &options) {
            Ok(image) => image,
            Err(err) => {
                tracing::debug!("cover {}: {err}", source.display());
                // Not tried again on this page: the card keeps its icon.
                e.cover = None;
                return false;
            }
        };
        if let Err(err) = crate::png_cache::write(&target, image.width, image.height, &image.rgba) {
            tracing::debug!("cover picture {}: {err}", target.display());
            e.cover = None;
            return false;
        }
    }
    e.thumbnail = Some(target);
    true
}

/// The covers the library's songs show on their cards: every cover the music scan keeps (in
/// `covers`, the `audio-covers` cache) and the cover picture of every folder that holds a
/// scanned song. `between` runs before each folder is read (the scan's pauses). Blocking.
pub fn shown_covers(
    lib: &Library,
    covers: Option<&Path>,
    mut between: impl FnMut(),
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = covers
        .and_then(|d| std::fs::read_dir(d).ok())
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .collect();
    let folders: std::collections::BTreeSet<PathBuf> = lib
        .songs(vuna_library::AudioScope::Both)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|e| e.path.parent().map(Path::to_path_buf))
        .collect();
    for folder in folders {
        between();
        if let Some(cover) = vuna_audio::cover::find_folder_cover(&folder) {
            out.push(cover);
        }
    }
    out
}

/// Deletes the small pictures in the cache folder `dir` that were made for none of the covers
/// `sources` (see [`shown_covers`]), unless made less than `grace` ago: the pictures of covers
/// that changed or went, and of songs no longer in the library (a card of a folder outside the
/// sidebar makes its picture again when it is shown). Returns how many were deleted.
pub fn prune_in(dir: &Path, sources: &[PathBuf], grace: std::time::Duration) -> usize {
    let keep: std::collections::HashSet<String> =
        sources.iter().filter_map(|s| picture_name(s)).collect();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.filter_map(|e| e.ok()) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        // `<hash>.png`, or `<hash>.png.part` left by a write that did not end.
        let base = name.strip_suffix(".part").unwrap_or(name);
        if !base.ends_with(".png") || keep.contains(base) {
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
                Err(e) => tracing::debug!("audio card picture {name}: {e}"),
            }
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_of_covers_no_song_shows_are_pruned_after_a_while() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, pictures) = (tmp.path().join("Album"), tmp.path().join("audio-cards"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&pictures).unwrap();
        let kept = dir.join("cover.jpg");
        let gone = dir.join("old.jpg");
        std::fs::write(&kept, b"jpeg").unwrap();
        std::fs::write(&gone, b"another").unwrap();
        let kept_png = pictures.join(picture_name(&kept).unwrap());
        let gone_png = pictures.join(picture_name(&gone).unwrap());
        for p in [&kept_png, &gone_png] {
            std::fs::write(p, b"png").unwrap();
        }
        std::fs::write(pictures.join("abc.png.part"), b"half").unwrap();
        std::fs::write(pictures.join("notes.txt"), b"not ours").unwrap();
        // Just made: everything stays.
        let long = std::time::Duration::from_secs(3600);
        assert_eq!(prune_in(&pictures, std::slice::from_ref(&kept), long), 0);
        // Old enough: what no cover names goes, and only that.
        let none = std::time::Duration::ZERO;
        assert_eq!(prune_in(&pictures, std::slice::from_ref(&kept), none), 2);
        assert!(kept_png.is_file());
        assert!(!gone_png.exists());
        assert!(pictures.join("notes.txt").is_file());
        assert_eq!(prune_in(&tmp.path().join("none"), &[], none), 0);
    }

    #[test]
    fn an_unscanned_song_is_named_by_its_file_and_spoken_only_as_an_audiobook() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::open(&tmp.path().join("library.sqlite3")).unwrap();
        let dir = tmp.path().join("Talks");
        std::fs::create_dir_all(&dir).unwrap();
        let song = dir.join("01 First light.mp3");
        let book = dir.join("A long story.m4b");
        for p in [&song, &book] {
            std::fs::write(p, b"not really audio").unwrap();
        }
        let cards = entries(&lib, &dir, &dir, &[song.clone(), book.clone()]);
        assert_eq!(cards.len(), 2);
        assert!(cards.iter().all(|c| c.kind == EntryKind::Audio));
        assert_eq!(cards[0].title, "01 First light");
        assert!(!cards[0].spoken);
        assert!(cards[1].spoken);
        assert!(
            cards
                .iter()
                .all(|c| c.cover.is_none() && c.thumbnail.is_none())
        );
        assert!(cards.iter().all(|c| c.aspect == Some(1.0)));
    }

    #[test]
    fn a_scanned_song_takes_its_tags_and_a_folder_cover_is_found() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::open(&tmp.path().join("library.sqlite3")).unwrap();
        let dir = tmp.path().join("Album");
        std::fs::create_dir_all(&dir).unwrap();
        let song = dir.join("02.mp3");
        std::fs::write(&song, b"bytes of a song").unwrap();
        std::fs::write(dir.join("cover.jpg"), b"jpeg").unwrap();
        let meta = std::fs::metadata(&song).unwrap();
        let media = vuna_library::fingerprint(&song).unwrap();
        lib.upsert_audio_scans(&[vuna_library::AudioEntry {
            path: song.clone(),
            size: meta.len(),
            mtime_ns: vuna_library::mtime_ns(&meta),
            meta: vuna_library::AudioMeta {
                title: Some("Second song".into()),
                duration: Some(201.0),
                spoken: true,
                ..vuna_library::AudioMeta::new(media.clone())
            },
        }])
        .unwrap();
        let cards = entries(&lib, &dir, &dir, std::slice::from_ref(&song));
        assert_eq!(cards[0].title, "Second song");
        assert_eq!(cards[0].duration, Some(201.0));
        assert_eq!(cards[0].media, Some(media));
        assert!(cards[0].spoken);
        assert_eq!(
            cards[0].cover.as_deref(),
            Some(dir.join("cover.jpg").as_path())
        );
        // A cover that is not a picture leaves the card on its icon, and is not tried again.
        let pictures = tmp.path().join("pictures");
        let mut card = cards[0].clone();
        assert!(!make_picture_in(&mut card, &pictures));
        assert!(card.cover.is_none() && card.thumbnail.is_none());
        // A real cover: its small picture is made once, at most PICTURE_EDGE a side.
        let rgba = vec![90u8; 1200 * 900 * 4];
        let jpeg = vuna_image::encode_jpeg(&rgba, 1200, 900, 80, [255, 255, 255]).unwrap();
        std::fs::write(dir.join("cover.jpg"), &jpeg).unwrap();
        let mut card = entries(&lib, &dir, &dir, std::slice::from_ref(&song)).remove(0);
        assert!(card.thumbnail.is_none());
        assert!(make_picture_in(&mut card, &pictures));
        let png = card.thumbnail.clone().expect("a picture");
        assert!(png.starts_with(&pictures));
        let (w, h) = crate::png_cache::size(&png).unwrap();
        assert_eq!((w, h), (PICTURE_EDGE, PICTURE_EDGE * 3 / 4));
        let made = std::fs::metadata(&png).unwrap().modified().unwrap();
        let mut again = card.clone();
        again.thumbnail = None;
        assert!(make_picture_in(&mut again, &pictures));
        assert_eq!(again.thumbnail, Some(png.clone()));
        assert_eq!(std::fs::metadata(&png).unwrap().modified().unwrap(), made);
        // A changed file is not described by an old row.
        std::fs::write(&song, b"another song, longer than before").unwrap();
        let cards = entries(&lib, &dir, &dir, std::slice::from_ref(&song));
        assert_eq!(cards[0].title, "02");
        assert!(!cards[0].spoken);
    }
}
