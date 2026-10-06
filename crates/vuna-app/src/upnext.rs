//! The "Up next" list (D-209): what plays after the video on screen, as one list. It is the
//! queue (the videos the user put there on purpose) followed by the rest of the list the video
//! was started from (a folder, a playlist, the results, the favorites, a mix list suggestion).
//! The rows of the list that were played already stay above the playing one, so the panel
//! shows the whole list with the queue spliced in right after the video playing.
//!
//! This is the pure half: the order of the rows, what a drag between two rows means, and what
//! follows a video when the queue and the list are both there. The window half is
//! `app/upnext.rs`.

use crate::tab::Detour;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// What one row of the list is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The file at this index of the list the video was started from.
    Context(usize),
    /// The video at this place of the queue.
    Queued(usize),
    /// The video playing, when it is not the one the list stands at: it came from the queue.
    Playing,
}

/// What the order of the rows is made of.
pub struct Lineup<'a> {
    /// The list the video was started from, in its order.
    pub files: &'a [PathBuf],
    /// The place of the file the list stands at: the one playing, or while a video from the
    /// queue plays, the one the queue interrupted. `None` when the list does not hold it.
    pub anchor: Option<usize>,
    /// The video on screen.
    pub playing: Option<&'a Path>,
    pub queue: &'a [PathBuf],
    /// The videos taken from the queue since the list was left; the list goes past them.
    pub played: &'a [PathBuf],
}

impl Lineup<'_> {
    /// The playing video is not the file the list stands at (it came from the queue), so it
    /// has a row of its own.
    fn playing_apart(&self) -> bool {
        self.playing.is_some()
            && self
                .anchor
                .is_none_or(|a| self.files.get(a).map(PathBuf::as_path) != self.playing)
    }
}

/// The rows in the order they play: the list up to the file it stands at, the video playing if
/// that is another one, the queue, and the rest of the list. A file that is in the queue, or was
/// taken from it, or is playing from it, is left out of the list (it is shown where it plays).
pub fn layout(l: &Lineup<'_>) -> Vec<Place> {
    let apart = l.playing_apart();
    let away: HashSet<&Path> = l
        .queue
        .iter()
        .chain(l.played)
        .map(PathBuf::as_path)
        .collect();
    let shown = |i: usize| {
        Some(i) == l.anchor
            || !(away.contains(l.files[i].as_path())
                || (apart && Some(l.files[i].as_path()) == l.playing))
    };
    let split = l.anchor.map_or(0, |a| (a + 1).min(l.files.len()));
    let mut rows: Vec<Place> = (0..split)
        .filter(|&i| shown(i))
        .map(Place::Context)
        .collect();
    if apart {
        rows.push(Place::Playing);
    }
    rows.extend((0..l.queue.len()).map(Place::Queued));
    rows.extend(
        (split..l.files.len())
            .filter(|&i| shown(i))
            .map(Place::Context),
    );
    rows
}

/// The row of the video playing.
pub fn playing_row(l: &Lineup<'_>, rows: &[Place]) -> Option<usize> {
    if l.playing_apart() {
        rows.iter().position(|p| *p == Place::Playing)
    } else {
        let anchor = l.anchor?;
        rows.iter().position(|p| *p == Place::Context(anchor))
    }
}

/// What dragging a row to another place does. Indices are those of the list or the queue, not
/// of the rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drop {
    /// A file of the list moves to another place in it.
    Context { from: usize, to: usize },
    /// A video of the queue moves to another place in it.
    Queue { from: usize, to: usize },
    /// A file of the list joins the queue at `at`.
    Enqueue { file: usize, at: usize },
    /// A video leaves the queue.
    Dequeue { queued: usize },
}

/// What dropping the row `from` on the place of the row `to` means (the row ends where `to`
/// was). Within the queue it is reordered, within the list it is reordered, a file of the list
/// dropped into the queue joins it and a queued video dropped among the list leaves the queue.
/// The video playing from the queue is not moved.
pub fn drop_row(rows: &[Place], from: usize, to: usize) -> Option<Drop> {
    if from == to {
        return None;
    }
    let (src, dst) = (*rows.get(from)?, *rows.get(to)?);
    Some(match (src, dst) {
        (Place::Playing, _) => return None,
        (Place::Context(f), Place::Context(t)) => Drop::Context { from: f, to: t },
        (Place::Context(file), Place::Queued(k)) => Drop::Enqueue {
            file,
            at: if from < to { k + 1 } else { k },
        },
        (Place::Context(file), Place::Playing) => Drop::Enqueue { file, at: 0 },
        (Place::Queued(q), Place::Queued(k)) => Drop::Queue { from: q, to: k },
        (Place::Queued(q), Place::Playing) => Drop::Queue { from: q, to: 0 },
        (Place::Queued(queued), Place::Context(_)) => Drop::Dequeue { queued },
    })
}

/// The list the tab goes through after a video was taken from the queue: it stands where it
/// stood (`anchor`, the file playing before, or the one a detour already stands at), and goes
/// past the videos taken since. Nothing to return to when the tab had no list.
pub fn detour_after_take(
    anchor: Option<&Path>,
    before: Option<&Detour>,
    taken: &Path,
) -> Option<Detour> {
    let anchor = anchor?;
    let mut played = before.map(|d| d.played.clone()).unwrap_or_default();
    if !played.iter().any(|p| p == taken) {
        played.push(taken.to_path_buf());
    }
    Some(Detour {
        anchor: anchor.to_path_buf(),
        played,
    })
}

/// The file the list goes on to after `anchor`: the first later one that `skip` does not turn
/// down and that was not taken from the queue. `None` at the end of the list (no wrap).
pub fn next_in_list(
    files: &[PathBuf],
    anchor: &Path,
    played: &[PathBuf],
    skip: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let at = files.iter().position(|p| p == anchor)?;
    files[at + 1..]
        .iter()
        .find(|p| !played.contains(p) && !skip(p))
        .cloned()
}

/// Moves the queue entry `from` to `to`; false when nothing moved.
pub fn move_in_queue(
    queue: &mut std::collections::VecDeque<PathBuf>,
    from: usize,
    to: usize,
) -> bool {
    if from == to || from >= queue.len() || to >= queue.len() {
        return false;
    }
    let Some(p) = queue.remove(from) else {
        return false;
    };
    queue.insert(to, p);
    true
}

/// Puts `path` in the queue at `at` (the end when `at` is past it). A video already queued
/// moves there.
pub fn insert_in_queue(queue: &mut std::collections::VecDeque<PathBuf>, path: PathBuf, at: usize) {
    queue.retain(|q| *q != path);
    let at = at.min(queue.len());
    queue.insert(at, path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names
            .iter()
            .map(|n| PathBuf::from(format!("/v/{n}.mp4")))
            .collect()
    }

    #[test]
    fn without_a_queue_the_list_is_shown_whole() {
        let files = paths(&["a", "b", "c"]);
        let l = Lineup {
            files: &files,
            anchor: Some(1),
            playing: Some(&files[1]),
            queue: &[],
            played: &[],
        };
        let rows = layout(&l);
        assert_eq!(
            rows,
            [Place::Context(0), Place::Context(1), Place::Context(2)]
        );
        assert_eq!(playing_row(&l, &rows), Some(1));
    }

    #[test]
    fn the_queue_comes_right_after_the_video_playing() {
        let files = paths(&["a", "b", "c", "d"]);
        let queue = paths(&["x", "y"]);
        let l = Lineup {
            files: &files,
            anchor: Some(1),
            playing: Some(&files[1]),
            queue: &queue,
            played: &[],
        };
        let rows = layout(&l);
        assert_eq!(
            rows,
            [
                Place::Context(0),
                Place::Context(1),
                Place::Queued(0),
                Place::Queued(1),
                Place::Context(2),
                Place::Context(3)
            ]
        );
        assert_eq!(playing_row(&l, &rows), Some(1));
    }

    #[test]
    fn a_queued_file_of_the_list_is_shown_once_in_the_queue() {
        let files = paths(&["a", "b", "c", "d"]);
        let queue = paths(&["d"]);
        let l = Lineup {
            files: &files,
            anchor: Some(0),
            playing: Some(&files[0]),
            queue: &queue,
            played: &[],
        };
        assert_eq!(
            layout(&l),
            [
                Place::Context(0),
                Place::Queued(0),
                Place::Context(1),
                Place::Context(2)
            ]
        );
    }

    #[test]
    fn a_video_from_the_queue_playing_has_a_row_of_its_own_after_the_file_the_list_stands_at() {
        let files = paths(&["a", "b", "c"]);
        let queue = paths(&["y"]);
        let x = PathBuf::from("/other/x.mp4");
        let played = [x.clone()];
        let l = Lineup {
            files: &files,
            anchor: Some(0),
            playing: Some(&x),
            queue: &queue,
            played: &played,
        };
        let rows = layout(&l);
        assert_eq!(
            rows,
            [
                Place::Context(0),
                Place::Playing,
                Place::Queued(0),
                Place::Context(1),
                Place::Context(2)
            ]
        );
        assert_eq!(playing_row(&l, &rows), Some(1));
    }

    #[test]
    fn a_queued_video_that_is_in_the_list_leaves_the_list_once_taken() {
        // b was queued and is playing from there; the list stands at a and goes past b.
        let files = paths(&["a", "b", "c"]);
        let played = [files[1].clone()];
        let l = Lineup {
            files: &files,
            anchor: Some(0),
            playing: Some(&files[1]),
            queue: &[],
            played: &played,
        };
        assert_eq!(
            layout(&l),
            [Place::Context(0), Place::Playing, Place::Context(2)]
        );
        // After it the list goes to c, not to b again.
        assert_eq!(
            next_in_list(&files, &files[0], &played, |_| false),
            Some(files[2].clone())
        );
    }

    #[test]
    fn a_video_with_no_list_has_its_own_row_and_the_queue_after_it() {
        let x = PathBuf::from("/other/x.mp4");
        let queue = paths(&["y", "z"]);
        let l = Lineup {
            files: &[],
            anchor: None,
            playing: Some(&x),
            queue: &queue,
            played: &[],
        };
        let rows = layout(&l);
        assert_eq!(rows, [Place::Playing, Place::Queued(0), Place::Queued(1)]);
        assert_eq!(playing_row(&l, &rows), Some(0));
    }

    #[test]
    fn dragging_inside_a_part_reorders_that_part() {
        let rows = [
            Place::Context(0),
            Place::Context(1),
            Place::Queued(0),
            Place::Queued(1),
            Place::Context(2),
        ];
        assert_eq!(
            drop_row(&rows, 0, 4),
            Some(Drop::Context { from: 0, to: 2 })
        );
        assert_eq!(drop_row(&rows, 3, 2), Some(Drop::Queue { from: 1, to: 0 }));
        assert_eq!(drop_row(&rows, 2, 2), None);
    }

    #[test]
    fn dragging_across_the_border_enqueues_and_dequeues() {
        let rows = [
            Place::Context(0),
            Place::Context(1),
            Place::Queued(0),
            Place::Queued(1),
            Place::Context(2),
            Place::Context(3),
        ];
        // From below the queue up into it: it takes the place of the row it was dropped on.
        assert_eq!(
            drop_row(&rows, 5, 2),
            Some(Drop::Enqueue { file: 3, at: 0 })
        );
        assert_eq!(
            drop_row(&rows, 4, 3),
            Some(Drop::Enqueue { file: 2, at: 1 })
        );
        // From above, down into it: it ends after the row it was dropped on.
        assert_eq!(
            drop_row(&rows, 0, 2),
            Some(Drop::Enqueue { file: 0, at: 1 })
        );
        // A queued video dropped among the list leaves the queue.
        assert_eq!(drop_row(&rows, 2, 5), Some(Drop::Dequeue { queued: 0 }));
        assert_eq!(drop_row(&rows, 3, 0), Some(Drop::Dequeue { queued: 1 }));
    }

    #[test]
    fn the_video_playing_from_the_queue_stays_and_is_the_top_of_the_queue() {
        let rows = [
            Place::Context(0),
            Place::Playing,
            Place::Queued(0),
            Place::Context(1),
        ];
        assert_eq!(drop_row(&rows, 1, 3), None);
        assert_eq!(
            drop_row(&rows, 3, 1),
            Some(Drop::Enqueue { file: 1, at: 0 })
        );
        assert_eq!(drop_row(&rows, 2, 1), Some(Drop::Queue { from: 0, to: 0 }));
    }

    #[test]
    fn the_queue_helpers_keep_the_other_videos_in_order() {
        let mut q: VecDeque<PathBuf> = paths(&["a", "b", "c"]).into();
        assert!(move_in_queue(&mut q, 2, 0));
        assert_eq!(q, VecDeque::from(paths(&["c", "a", "b"])));
        assert!(!move_in_queue(&mut q, 0, 3));
        insert_in_queue(&mut q, PathBuf::from("/v/z.mp4"), 1);
        assert_eq!(q, VecDeque::from(paths(&["c", "z", "a", "b"])));
        // Already there: it moves.
        insert_in_queue(&mut q, PathBuf::from("/v/b.mp4"), 0);
        assert_eq!(q, VecDeque::from(paths(&["b", "c", "z", "a"])));
        insert_in_queue(&mut q, PathBuf::from("/v/n.mp4"), 99);
        assert_eq!(q.back(), Some(&PathBuf::from("/v/n.mp4")));
    }

    #[test]
    fn a_detour_remembers_where_the_list_stood_and_what_was_taken() {
        let files = paths(&["a", "b", "c"]);
        let first = detour_after_take(Some(&files[0]), None, Path::new("/o/x.mp4")).unwrap();
        assert_eq!(first.anchor, files[0]);
        // A second queued video keeps the anchor of the first.
        let second =
            detour_after_take(Some(&first.anchor), Some(&first), Path::new("/o/y.mp4")).unwrap();
        assert_eq!(second.anchor, files[0]);
        assert_eq!(second.played.len(), 2);
        // No list, nothing to return to.
        assert_eq!(detour_after_take(None, None, Path::new("/o/x.mp4")), None);
    }

    #[test]
    fn the_list_goes_on_after_the_anchor_past_what_was_played_and_what_is_turned_down() {
        let files = paths(&["a", "b", "c", "d"]);
        let played = [files[1].clone()];
        let skip = |p: &Path| p == files[2];
        assert_eq!(
            next_in_list(&files, &files[0], &played, skip),
            Some(files[3].clone())
        );
        assert_eq!(next_in_list(&files, &files[3], &[], |_| false), None);
        assert_eq!(
            next_in_list(&files, Path::new("/v/zz.mp4"), &[], |_| false),
            None
        );
    }
}
