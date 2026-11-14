//! What the music player plays (D-083): the list a song was started from (a Music page list as
//! shown, the songs of a folder in album order, the cards of a page) and the order it goes
//! through it in, with shuffle and repeat. Pure: the player (`music::player`) asks it what comes
//! next and opens that.

use crate::shuffle::Rng;
use std::path::{Path, PathBuf};

/// What happens at the end of a song, and to the next and previous buttons at the ends of the
/// list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    /// The list plays once.
    #[default]
    Off,
    /// The list starts over after its last song.
    All,
    /// The song plays again and again.
    One,
}

impl Repeat {
    /// The next one of the repeat button: off, all, one, off.
    pub fn cycled(self) -> Repeat {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }

    /// As the bar's button shows it: 0 off, 1 all, 2 one.
    pub fn code(self) -> i32 {
        match self {
            Repeat::Off => 0,
            Repeat::All => 1,
            Repeat::One => 2,
        }
    }
}

/// What the end of the song playing leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AtEnd {
    /// The same song from its start (repeat one).
    Again,
    /// This song.
    Next(PathBuf),
    /// Nothing more: the player stays at the end.
    Stop,
}

/// The list and where the player is in it.
#[derive(Clone, Debug, Default)]
pub struct MusicQueue {
    /// The songs in the order of the list they came from (songs added later at the end).
    items: Vec<PathBuf>,
    /// The play order: indices into `items`. The list's own order, or a shuffled one.
    order: Vec<usize>,
    /// Where the player is in `order`.
    pos: usize,
    /// What the list is called (the page or the album it came from), for the Up next panel.
    pub name: String,
    shuffle: bool,
    pub repeat: Repeat,
}

impl MusicQueue {
    /// Song `start` of `items` plays first. Shuffle and repeat carry over from the list before
    /// (`shuffle` on: the songs after it come in a random order, the one asked for first).
    pub fn new(
        items: Vec<PathBuf>,
        start: usize,
        name: &str,
        shuffle: bool,
        repeat: Repeat,
        rng: &mut Rng,
    ) -> MusicQueue {
        let start = start.min(items.len().saturating_sub(1));
        let mut q = MusicQueue {
            order: (0..items.len()).collect(),
            items,
            pos: start,
            name: name.to_owned(),
            shuffle: false,
            repeat,
        };
        if shuffle {
            q.set_shuffle(true, rng);
        }
        q
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    /// The song playing, or about to.
    pub fn current(&self) -> Option<&Path> {
        self.order
            .get(self.pos)
            .and_then(|&i| self.items.get(i))
            .map(PathBuf::as_path)
    }

    /// Where the player is in the play order.
    pub fn position(&self) -> usize {
        self.pos
    }

    /// The songs in play order (the Up next panel's rows).
    pub fn rows(&self) -> impl Iterator<Item = &Path> {
        self.order.iter().map(|&i| self.items[i].as_path())
    }

    /// There is a song after this one (or the list starts over).
    pub fn has_next(&self) -> bool {
        self.pos + 1 < self.order.len() || (self.repeat == Repeat::All && !self.is_empty())
    }

    /// There is a song before this one (or the list goes round to its end).
    pub fn has_previous(&self) -> bool {
        self.pos > 0 || (self.repeat == Repeat::All && self.order.len() > 1)
    }

    /// The next button and Shift+N: the next song, round to the first with repeat all (repeat
    /// one does not hold the user on the song). `None` at the end of the list.
    pub fn next(&mut self) -> Option<PathBuf> {
        if self.pos + 1 < self.order.len() {
            self.pos += 1;
        } else if self.repeat == Repeat::All && !self.is_empty() {
            self.pos = 0;
        } else {
            return None;
        }
        self.current().map(Path::to_path_buf)
    }

    /// The previous song, round to the last with repeat all.
    pub fn previous(&mut self) -> Option<PathBuf> {
        if self.pos > 0 {
            self.pos -= 1;
        } else if self.repeat == Repeat::All && self.order.len() > 1 {
            self.pos = self.order.len() - 1;
        } else {
            return None;
        }
        self.current().map(Path::to_path_buf)
    }

    /// The song that ended leads to what follows it by itself.
    pub fn at_end(&mut self) -> AtEnd {
        if self.repeat == Repeat::One {
            return AtEnd::Again;
        }
        match self.next() {
            Some(path) => AtEnd::Next(path),
            None => AtEnd::Stop,
        }
    }

    /// A click on row `row` of the Up next panel: that song plays.
    pub fn jump(&mut self, row: usize) -> Option<PathBuf> {
        if row >= self.order.len() {
            return None;
        }
        self.pos = row;
        self.current().map(Path::to_path_buf)
    }

    /// Apply a permutation of visible rows without restarting the current occurrence.
    pub fn arrange_rows(&mut self, rows: &[usize]) -> bool {
        let mut checked = rows.to_vec();
        checked.sort_unstable();
        if checked != (0..self.order.len()).collect::<Vec<_>>() {
            return false;
        }
        let current = self.order.get(self.pos).copied();
        self.order = rows.iter().map(|&i| self.order[i]).collect();
        self.pos = current
            .and_then(|c| self.order.iter().position(|&i| i == c))
            .unwrap_or(0);
        self.shuffle = false;
        // A later shuffle toggle returns to this explicitly chosen order.
        let items = self.rows().map(Path::to_path_buf).collect();
        self.items = items;
        self.order = (0..self.items.len()).collect();
        true
    }

    /// Move in play order, preserving the identity of the current occurrence, even with duplicates.
    pub fn move_row(&mut self, from: usize, to: usize) -> bool {
        if from >= self.order.len() || to >= self.order.len() || from == to {
            return false;
        }
        let current = self.order[self.pos];
        let item = self.order.remove(from);
        self.order.insert(to, item);
        self.pos = self.order.iter().position(|i| *i == current).unwrap_or(0);
        true
    }

    /// Takes row `row` out of the list; the song playing stays (false for it).
    pub fn remove(&mut self, row: usize) -> bool {
        if row >= self.order.len() || row == self.pos {
            return false;
        }
        self.order.remove(row);
        if row < self.pos {
            self.pos -= 1;
        }
        true
    }

    /// Adds `path` at the end of the list (a song asked for while another plays).
    pub fn add(&mut self, path: PathBuf) {
        self.items.push(path);
        self.order.push(self.items.len() - 1);
    }

    /// "Play next": `paths` come right after the song playing, in their order, before the rest
    /// of the list; also in the list's own order, so turning shuffle off keeps them next.
    pub fn insert_next(&mut self, paths: Vec<PathBuf>) {
        let Some(&current) = self.order.get(self.pos) else {
            for path in paths {
                self.add(path);
            }
            return;
        };
        for (k, path) in paths.into_iter().enumerate() {
            let at = current + 1 + k;
            self.items.insert(at, path);
            for i in &mut self.order {
                if *i >= at {
                    *i += 1;
                }
            }
            let row = (self.pos + 1 + k).min(self.order.len());
            self.order.insert(row, at);
        }
    }

    /// Shuffle on: the song playing stays first and the others follow in a random order; off:
    /// the list's own order, at the song playing.
    pub fn set_shuffle(&mut self, on: bool, rng: &mut Rng) {
        self.shuffle = on;
        let Some(&current) = self.order.get(self.pos) else {
            return;
        };
        if on {
            let mut rest: Vec<usize> = self
                .order
                .iter()
                .copied()
                .filter(|&i| i != current)
                .collect();
            // Fisher-Yates.
            for i in (1..rest.len()).rev() {
                rest.swap(i, rng.below(i + 1));
            }
            self.order = std::iter::once(current).chain(rest).collect();
            self.pos = 0;
        } else {
            // The songs taken out stay out; the rest go back to the list's order.
            let mut kept = self.order.clone();
            kept.sort_unstable();
            self.pos = kept.iter().position(|&i| i == current).unwrap_or(0);
            self.order = kept;
        }
    }

    /// The list arrived later than the song (a folder listed on a worker): it becomes the
    /// queue, at the song playing, when the song is in it. False when it is not.
    pub fn replace_list(&mut self, items: Vec<PathBuf>, rng: &mut Rng) -> bool {
        let Some(current) = self.current().map(Path::to_path_buf) else {
            return false;
        };
        let Some(start) = items.iter().position(|p| *p == current) else {
            return false;
        };
        let name = std::mem::take(&mut self.name);
        *self = MusicQueue::new(items, start, &name, self.shuffle, self.repeat, rng);
        true
    }

    /// A file was renamed (or moved) in vuna.
    pub fn renamed(&mut self, old: &Path, new: &Path) {
        for p in self.items.iter_mut().filter(|p| *p == old) {
            *p = new.to_path_buf();
        }
    }
}

/// Whether music that plays should be paused now: a video has just started playing (none
/// played at the last look, one plays now). Only the start of a video pauses the music, so
/// music the user plays again while the video goes on is left playing.
pub fn video_started(was_playing: bool, playing: bool) -> bool {
    !was_playing && playing
}

/// What the system's media keys (and its "now playing") are about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaTarget {
    Music,
    Video,
}

/// The music while it plays; else a video playing; else the video tab in front, if one is;
/// else the music loaded, if any; else the video (which may be nothing).
pub fn media_target(
    music_loaded: bool,
    music_playing: bool,
    video_playing: bool,
    video_in_front: bool,
) -> MediaTarget {
    if music_loaded && music_playing {
        MediaTarget::Music
    } else if video_playing || video_in_front || !music_loaded {
        MediaTarget::Video
    } else {
        MediaTarget::Music
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn songs(n: usize) -> Vec<PathBuf> {
        (0..n)
            .map(|i| PathBuf::from(format!("/m/{i}.mp3")))
            .collect()
    }

    fn rng() -> Rng {
        Rng::new(7)
    }

    fn q(n: usize, start: usize) -> MusicQueue {
        MusicQueue::new(songs(n), start, "Songs", false, Repeat::Off, &mut rng())
    }

    fn name(p: Option<PathBuf>) -> Option<String> {
        p.map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
    }

    #[test]
    fn dragging_keeps_the_current_occurrence_and_changes_what_plays_next() {
        let mut queue = q(5, 2);
        assert!(queue.move_row(2, 0));
        assert_eq!(queue.position(), 0);
        assert_eq!(
            name(queue.current().map(Path::to_path_buf)).as_deref(),
            Some("2")
        );
        assert_eq!(rows(&queue), ["2", "0", "1", "3", "4"]);
        assert!(queue.move_row(4, 1));
        assert_eq!(name(queue.next()).as_deref(), Some("4"));
        assert!(!queue.move_row(99, 0));
        assert!(!queue.move_row(0, 99));
        assert!(!queue.move_row(0, 0));
        let mut duplicate = MusicQueue::new(
            vec!["a.mp3".into(), "a.mp3".into(), "b.mp3".into()],
            1,
            "Duplicates",
            false,
            Repeat::Off,
            &mut rng(),
        );
        assert!(duplicate.move_row(0, 2));
        assert_eq!(
            duplicate.position(),
            0,
            "the second occurrence stays current"
        );
    }

    #[test]
    fn sorting_a_shuffled_queue_preserves_current_and_repeat() {
        let mut queue = MusicQueue::new(songs(5), 2, "Songs", true, Repeat::All, &mut rng());
        let current = queue.current().unwrap().to_path_buf();
        let mut order: Vec<_> = queue
            .rows()
            .enumerate()
            .map(|(i, p)| (i, p.to_path_buf()))
            .collect();
        order.sort_by(|a, b| a.1.cmp(&b.1));
        assert!(queue.arrange_rows(&order.iter().map(|r| r.0).collect::<Vec<_>>()));
        assert_eq!(queue.current(), Some(current.as_path()));
        assert_eq!(rows(&queue), ["0", "1", "2", "3", "4"]);
        assert!(!queue.shuffle());
        assert_eq!(queue.repeat, Repeat::All);
        assert!(!queue.arrange_rows(&[0, 0, 1, 2, 3]));
    }

    #[test]
    fn the_list_plays_on_from_the_song_chosen_and_stops_at_its_end() {
        let mut q = q(3, 1);
        assert_eq!(q.current(), Some(Path::new("/m/1.mp3")));
        assert!(q.has_previous() && q.has_next());
        assert_eq!(q.at_end(), AtEnd::Next(PathBuf::from("/m/2.mp3")));
        assert!(!q.has_next());
        assert_eq!(q.at_end(), AtEnd::Stop);
        assert_eq!(q.next(), None);
        assert_eq!(name(q.previous()).as_deref(), Some("1"));
        assert_eq!(name(q.previous()).as_deref(), Some("0"));
        assert_eq!(q.previous(), None);
        assert!(!q.has_previous());
    }

    fn rows(q: &MusicQueue) -> Vec<String> {
        q.rows()
            .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn play_next_puts_the_songs_right_after_the_one_playing_in_their_order() {
        let mut q = q(4, 1);
        q.insert_next(vec![PathBuf::from("/m/a.mp3"), PathBuf::from("/m/b.mp3")]);
        assert_eq!(rows(&q), ["0", "1", "a", "b", "2", "3"]);
        assert_eq!(
            name(q.current().map(Path::to_path_buf)).as_deref(),
            Some("1")
        );
        // "Add to queue" still goes to the end.
        q.add(PathBuf::from("/m/z.mp3"));
        assert_eq!(rows(&q), ["0", "1", "a", "b", "2", "3", "z"]);
        assert_eq!(name(q.next()).as_deref(), Some("a"));
        // Again while "a" plays: before "b".
        q.insert_next(vec![PathBuf::from("/m/c.mp3")]);
        assert_eq!(rows(&q), ["0", "1", "a", "c", "b", "2", "3", "z"]);
        // Shuffled, the songs are next too, and still next once shuffle is off again.
        let mut s = MusicQueue::new(songs(6), 2, "Songs", true, Repeat::Off, &mut rng());
        s.insert_next(vec![PathBuf::from("/m/a.mp3"), PathBuf::from("/m/b.mp3")]);
        assert_eq!(&rows(&s)[..3], ["2", "a", "b"]);
        s.set_shuffle(false, &mut rng());
        assert_eq!(rows(&s), ["0", "1", "2", "a", "b", "3", "4", "5"]);
        assert_eq!(
            name(s.current().map(Path::to_path_buf)).as_deref(),
            Some("2")
        );
        // An empty queue takes them as they come.
        let mut e = MusicQueue::default();
        e.insert_next(vec![PathBuf::from("/m/a.mp3")]);
        assert_eq!(rows(&e), ["a"]);
    }

    #[test]
    fn repeat_all_goes_round_and_repeat_one_plays_the_song_again() {
        let mut q = q(2, 1);
        q.repeat = Repeat::All;
        assert!(q.has_next());
        assert_eq!(name(q.next()).as_deref(), Some("0"));
        assert_eq!(name(q.previous()).as_deref(), Some("1"));
        q.repeat = Repeat::One;
        assert_eq!(q.at_end(), AtEnd::Again);
        // The next button still moves on.
        assert_eq!(q.next(), None);
        q.repeat = Repeat::All;
        assert_eq!(name(q.next()).as_deref(), Some("0"));
        assert_eq!(Repeat::Off.cycled(), Repeat::All);
        assert_eq!(Repeat::All.cycled(), Repeat::One);
        assert_eq!(Repeat::One.cycled(), Repeat::Off);
    }

    #[test]
    fn shuffle_keeps_the_song_playing_first_and_every_other_once() {
        let mut q = q(20, 5);
        q.set_shuffle(true, &mut rng());
        assert!(q.shuffle());
        assert_eq!(q.position(), 0);
        assert_eq!(q.current(), Some(Path::new("/m/5.mp3")));
        let mut rows: Vec<PathBuf> = q.rows().map(Path::to_path_buf).collect();
        assert_ne!(rows, songs(20), "a random order");
        rows.sort();
        let mut all = songs(20);
        all.sort();
        assert_eq!(rows, all);
        // Off again: the list's own order, at the song playing.
        q.next();
        let playing = q.current().unwrap().to_path_buf();
        q.set_shuffle(false, &mut rng());
        assert_eq!(
            q.rows().map(Path::to_path_buf).collect::<Vec<_>>(),
            songs(20)
        );
        assert_eq!(q.current(), Some(playing.as_path()));
        // Started shuffled: the song asked for plays first.
        let s = MusicQueue::new(songs(10), 4, "", true, Repeat::Off, &mut rng());
        assert_eq!(s.current(), Some(Path::new("/m/4.mp3")));
        assert_eq!(s.position(), 0);
    }

    #[test]
    fn rows_jump_and_come_out_but_never_the_song_playing() {
        let mut q = q(5, 2);
        assert!(!q.remove(2), "the song playing stays");
        assert!(q.remove(0));
        assert_eq!(q.position(), 1);
        assert_eq!(q.current(), Some(Path::new("/m/2.mp3")));
        assert!(q.remove(3));
        assert_eq!(q.len(), 3);
        assert!(!q.remove(9));
        assert_eq!(name(q.jump(2)).as_deref(), Some("3"));
        assert_eq!(q.jump(7), None);
        q.add(PathBuf::from("/m/new.mp3"));
        assert_eq!(name(q.next()).as_deref(), Some("new"));
    }

    #[test]
    fn a_list_that_arrives_later_takes_over_at_the_song_playing() {
        let mut q = MusicQueue::new(
            vec![PathBuf::from("/m/2.mp3")],
            0,
            "",
            false,
            Repeat::All,
            &mut rng(),
        );
        assert!(q.replace_list(songs(4), &mut rng()));
        assert_eq!(q.current(), Some(Path::new("/m/2.mp3")));
        assert_eq!(q.len(), 4);
        assert_eq!(q.repeat, Repeat::All);
        assert!(!q.replace_list(vec![PathBuf::from("/x.mp3")], &mut rng()));
        assert_eq!(q.len(), 4);
        q.renamed(Path::new("/m/3.mp3"), Path::new("/m/three.mp3"));
        assert_eq!(name(q.next()).as_deref(), Some("three"));
    }

    #[test]
    fn only_the_start_of_a_video_pauses_the_music() {
        assert!(video_started(false, true));
        // Still playing: music started again meanwhile is left alone.
        assert!(!video_started(true, true));
        assert!(!video_started(true, false));
        assert!(!video_started(false, false));
    }

    #[test]
    fn media_keys_go_to_what_plays() {
        use MediaTarget::*;
        assert_eq!(media_target(true, true, false, true), Music);
        assert_eq!(media_target(true, true, true, true), Music);
        assert_eq!(media_target(true, false, true, false), Video);
        assert_eq!(media_target(true, false, false, true), Video);
        assert_eq!(media_target(true, false, false, false), Music);
        assert_eq!(media_target(false, false, false, false), Video);
    }
}
