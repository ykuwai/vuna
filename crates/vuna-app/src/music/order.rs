//! The order songs play in (D-083): what a tab playing a song lists in its side panel, and so
//! what Shift+N, Shift+P and autoplay go through. The audio files of the song's folder, an
//! album in its own order (disc, then track number) when the tags number the tracks, the rest
//! by name.

use crate::folder::{MediaKind, file_name, natural_cmp};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use vuna_library::Library;

/// Past this many files without a scan, the tags are not read and the folder plays by name.
const MAX_TAG_READS: usize = 400;

/// A song and the numbers it has in its album.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Numbered {
    pub path: PathBuf,
    pub album: Option<String>,
    pub disc: Option<u32>,
    pub track: Option<u32>,
}

impl Numbered {
    pub fn plain(path: PathBuf) -> Numbered {
        Numbered {
            path,
            album: None,
            disc: None,
            track: None,
        }
    }
}

/// Album order: the numbered tracks first, album by album (by name), each in disc and track
/// order (no disc number is the first disc); then the songs without a track number, by name.
pub fn album_cmp(a: &Numbered, b: &Numbered) -> Ordering {
    let name = || natural_cmp(&file_name(&a.path), &file_name(&b.path));
    match (a.track, b.track) {
        (Some(ta), Some(tb)) => {
            let album = |n: &Numbered| n.album.as_deref().unwrap_or("").to_lowercase();
            natural_cmp(&album(a), &album(b))
                .then(a.disc.unwrap_or(1).cmp(&b.disc.unwrap_or(1)))
                .then(ta.cmp(&tb))
                .then_with(name)
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => name(),
    }
}

/// The audio files directly in `dir`, in album order. The numbers come from the library's scan
/// of the folder, else from the files' tags (a folder no scan has seen). Blocking.
pub fn songs_in(lib: Option<&Library>, dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| MediaKind::of(p) == Some(MediaKind::Audio))
        .collect();
    let scanned: std::collections::HashMap<PathBuf, Numbered> = lib
        .and_then(|lib| lib.audio_in_folder(dir).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|e| {
            (
                e.path.clone(),
                Numbered {
                    path: e.path,
                    album: e.meta.album,
                    disc: e.meta.disc_no,
                    track: e.meta.track_no,
                },
            )
        })
        .collect();
    let read_tags = files.len() <= MAX_TAG_READS;
    let mut songs: Vec<Numbered> = files
        .into_iter()
        .map(|path| match scanned.get(&path) {
            Some(n) => n.clone(),
            None if read_tags && !vuna_core::cloud::is_placeholder(&path) => {
                match vuna_audio::tags::read(&path) {
                    Ok(tags) => Numbered {
                        album: tags.album,
                        disc: tags.disc_no,
                        track: tags.track_no,
                        path,
                    },
                    Err(_) => Numbered::plain(path),
                }
            }
            None => Numbered::plain(path),
        })
        .collect();
    songs.sort_by(album_cmp);
    songs.into_iter().map(|n| n.path).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(name: &str, album: Option<&str>, disc: Option<u32>, track: Option<u32>) -> Numbered {
        Numbered {
            path: PathBuf::from(format!("/m/{name}")),
            album: album.map(str::to_owned),
            disc,
            track,
        }
    }

    fn names(mut list: Vec<Numbered>) -> Vec<String> {
        list.sort_by(album_cmp);
        list.iter().map(|n| file_name(&n.path)).collect()
    }

    #[test]
    fn an_album_plays_in_disc_and_track_order() {
        let list = vec![
            song("b intro.mp3", Some("A"), Some(1), Some(1)),
            song("a last.mp3", Some("A"), Some(2), Some(1)),
            song("c middle.mp3", Some("A"), None, Some(2)),
            song("z.mp3", Some("A"), Some(1), Some(10)),
        ];
        assert_eq!(
            names(list),
            ["b intro.mp3", "c middle.mp3", "z.mp3", "a last.mp3"]
        );
    }

    #[test]
    fn songs_without_numbers_play_by_name_after_the_album() {
        let list = vec![
            song("track 10.mp3", None, None, None),
            song("track 2.mp3", None, None, None),
            song("one.flac", Some("Album"), None, Some(1)),
            song("Bonus.mp3", None, None, None),
        ];
        assert_eq!(
            names(list),
            ["one.flac", "Bonus.mp3", "track 2.mp3", "track 10.mp3"]
        );
    }

    #[test]
    fn two_albums_in_one_folder_stay_apart() {
        let list = vec![
            song("x1.mp3", Some("Second"), None, Some(1)),
            song("y1.mp3", Some("first"), None, Some(1)),
            song("x2.mp3", Some("Second"), None, Some(2)),
            song("y2.mp3", Some("first"), None, Some(2)),
        ];
        assert_eq!(names(list), ["y1.mp3", "y2.mp3", "x1.mp3", "x2.mp3"]);
    }

    #[test]
    fn a_folder_lists_its_audio_files_only() {
        let tmp = tempfile::tempdir().unwrap();
        for name in [
            "02 b.mp3",
            "01 a.flac",
            "clip.mp4",
            "cover.jpg",
            "notes.txt",
        ] {
            std::fs::write(tmp.path().join(name), b"x").unwrap();
        }
        std::fs::create_dir(tmp.path().join("sub.mp3")).unwrap();
        let found: Vec<String> = songs_in(None, tmp.path())
            .iter()
            .map(|p| file_name(p))
            .collect();
        assert_eq!(found, ["01 a.flac", "02 b.mp3"]);
    }
}
