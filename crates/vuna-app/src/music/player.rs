//! The app-wide music player (D-083): what it holds besides the song's own player. The player
//! is a `Tab` kept out of the strip (made on the first song, never asleep), so the open worker,
//! the resume of spoken audio, the cover and lyrics, the level meter and the position saving
//! are a tab's; what it plays next is the [`MusicQueue`]. The window's side of it is
//! `app::music_player`, its bar `music::bar`.

use super::queue::MusicQueue;
use crate::shuffle::Rng;
use crate::tab::Tab;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// A song of the list the player goes through, as its Up next row shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct SongInfo {
    pub path: PathBuf,
    /// The title from the tags, else the file's name.
    pub title: String,
    /// "" when the tags name none.
    pub artist: String,
    pub duration: Option<f64>,
}

impl SongInfo {
    /// A song of the music library, as the Music page lists it.
    pub fn of(song: &super::catalog::Song) -> SongInfo {
        SongInfo {
            path: song.path.clone(),
            title: song.title.clone(),
            artist: song.artist.clone(),
            duration: song.duration,
        }
    }

    /// A song known by its path alone.
    pub fn bare(path: &Path) -> SongInfo {
        SongInfo {
            path: path.to_path_buf(),
            title: crate::folder::stem_title(path),
            artist: String::new(),
            duration: None,
        }
    }
}

/// The songs of a folder, listed on a worker for a song opened by itself (a file dialog, a
/// drop, a folder page): they become its Up next once they are in, if it still plays.
pub struct FolderSongs {
    pub for_song: PathBuf,
    pub songs: Vec<SongInfo>,
}

#[derive(Default)]
pub struct MusicPlayer {
    /// The song's player, once a song was played.
    pub tab: Option<Tab>,
    pub queue: MusicQueue,
    /// What the Up next rows say of each song.
    pub info: HashMap<PathBuf, SongInfo>,
    /// Bumped by every change of the list, so the rows are made again only then.
    pub queue_gen: Cell<u64>,
    /// The list the rows were last made for.
    pub rows_gen: Cell<u64>,
    pub pending_list: Arc<Mutex<Option<FolderSongs>>>,
    /// A video played at the last look (see `queue::video_started`).
    pub video_was_playing: bool,
    /// Whether the last press of the previous button went back to the start of the song.
    pub previous: RefCell<vuna_core::PreviousMemo>,
    pub rng: RefCell<Option<Rng>>,
    /// The song's length, for what the seek line says under the pointer.
    pub duration: std::rc::Rc<Cell<f64>>,
    /// Lyrics candidates for the song (`music::hunt`).
    pub hunt: RefCell<super::hunt::Hunt>,
    /// The small covers of the songs listed on the play page.
    pub row_covers: RefCell<super::rowcovers::RowCovers>,
    /// The sheet that edits a song's tags (情報を編集).
    pub tag_sheet: crate::app::song_tags::TagSheet,
}

impl MusicPlayer {
    /// The list changed: the Up next rows are made again.
    pub fn changed(&self) {
        self.queue_gen.set(self.queue_gen.get().wrapping_add(1));
    }

    /// The generator of shuffles, made from the system's randomness the first time.
    pub fn with_rng<R>(&self, f: impl FnOnce(&mut Rng) -> R) -> R {
        let mut rng = self.rng.borrow_mut();
        f(rng.get_or_insert_with(Rng::from_system))
    }

    /// The row of a song for the Up next list.
    pub fn row_of(&self, path: &Path) -> crate::MusicRow {
        let fallback;
        let info = match self.info.get(path) {
            Some(i) => i,
            None => {
                fallback = SongInfo::bare(path);
                &fallback
            }
        };
        crate::MusicRow {
            path: path.to_string_lossy().as_ref().into(),
            title: info.title.as_str().into(),
            artist: info.artist.as_str().into(),
            length: info
                .duration
                .filter(|d| d.is_finite() && *d > 0.0)
                .map(|d| vuna_core::Clock(d).to_string())
                .unwrap_or_default()
                .into(),
            ..Default::default()
        }
    }
}

/// The songs of `dir` in album order (see `order::songs_in`), named as the music scan read
/// their tags (a file it has not read is named by its file name). Blocking.
pub fn folder_songs(lib: Option<&vuna_library::Library>, dir: &Path) -> Vec<SongInfo> {
    let paths = super::order::songs_in(lib, dir);
    let scanned: HashMap<PathBuf, vuna_library::AudioEntry> = lib
        .and_then(|lib| lib.audio_in_folder(dir).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|e| (e.path.clone(), e))
        .collect();
    paths
        .into_iter()
        .map(|path| match scanned.get(&path) {
            Some(e) => SongInfo {
                title: e.title(),
                artist: e.meta.artist.clone().unwrap_or_default(),
                duration: e.meta.duration,
                path,
            },
            None => SongInfo::bare(&path),
        })
        .collect()
}

/// What the seek line says at `fraction` of a song `duration` long: the time, and the line
/// (`lines[i]`, starting at `times[i]`) sung then, if any. Empty while the length is unknown.
pub fn hover_text(fraction: f64, duration: f64, times: &[f64], lines: &[String]) -> String {
    if !(duration.is_finite() && duration > 0.0) {
        return String::new();
    }
    let at = fraction.clamp(0.0, 1.0) * duration;
    let clock = vuna_core::Clock(at).to_string();
    let line = usize::try_from(super::nowplaying::line_at(times, at))
        .ok()
        .and_then(|i| lines.get(i))
        .map(|l| l.trim())
        .filter(|l| !l.is_empty());
    match line {
        Some(line) => format!("{clock}  ·  {line}"),
        None => clock,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seek_line_says_the_time_and_the_line_sung_then() {
        let times = [10.0, 20.0, 30.0];
        let lines: Vec<String> = ["First", "", "Third"].map(String::from).to_vec();
        assert_eq!(hover_text(0.0, 100.0, &times, &lines), "0:00");
        assert_eq!(hover_text(0.15, 100.0, &times, &lines), "0:15  ·  First");
        // A pause in the singing says only the time.
        assert_eq!(hover_text(0.25, 100.0, &times, &lines), "0:25");
        assert_eq!(hover_text(0.5, 100.0, &times, &lines), "0:50  ·  Third");
        assert_eq!(hover_text(2.0, 100.0, &times, &lines), "1:40  ·  Third");
        assert_eq!(hover_text(0.5, f64::NAN, &times, &lines), "");
        assert_eq!(hover_text(0.5, 60.0, &[], &[]), "0:30");
    }

    #[test]
    fn a_row_without_tags_is_named_by_its_file() {
        let mut p = MusicPlayer::default();
        let row = p.row_of(Path::new("/m/02 Song.mp3"));
        assert_eq!(row.title, "02 Song");
        assert_eq!(row.length, "");
        p.info.insert(
            PathBuf::from("/m/a.mp3"),
            SongInfo {
                path: PathBuf::from("/m/a.mp3"),
                title: "A".into(),
                artist: "B".into(),
                duration: Some(221.0),
            },
        );
        let row = p.row_of(Path::new("/m/a.mp3"));
        assert_eq!((row.title.as_str(), row.artist.as_str()), ("A", "B"));
        assert_eq!(row.length, "3:41");
    }
}
