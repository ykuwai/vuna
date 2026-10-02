//! The work a folder page does after it is up: the pictures of its videos, their lengths and the
//! covers of its tiles (D-122). The page is shown first from a cheap listing; this fills it in
//! behind it, at the lowest priority, in the order the user needs it: what is in view first,
//! then what is near, then the rest, a little at a time. Scrolling far away re-orders the work
//! (what was wanted is no longer what is wanted), and a new page ends it. While a video plays
//! it waits.
//!
//! What decides something is pure and tested here: the order (`tier`, `pick`) and the pace
//! (`tick_gap`). `run` is the loop that applies them.

use crate::home::{HomeData, VideoEntry};
use crate::photo::justified::Item;
use crate::sync::MutexExt;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use vuna_library::Library;

/// Cards (rows of the page's list) around the ones in view that count as near.
pub const NEAR: usize = 96;
/// How many files far from the view are worked on before the worker waits for the view to move,
/// on a machine with room (fewer on a small one, see `budget`). They are the rest of a long
/// list: made one at a time, behind everything near.
pub const FAR_LIMIT: usize = 120;
/// A page with this many cards or more is updated cheaply and not too often (see `tick_gap`):
/// every full update builds all of its cards again.
pub const LARGE_PAGE: usize = 500;
/// How often a page that is read in several steps (the tree below a folder) is told of a
/// finished picture, at least.
pub const FLAT_TICK: Duration = Duration::from_millis(250);
/// How often a large page is told of cards changed in place (no layout moves).
pub const PATCH_TICK: Duration = Duration::from_millis(120);
/// A wait between two files that lie far from the view, so the machine is not kept busy for
/// minutes on what nobody looks at.
const FAR_PAUSE: Duration = Duration::from_millis(120);
/// Files on a removable volume that one refresh works on.
const DEVICE_LIMIT: usize = 60;

/// Where the window is looking in the page's list, kept for the worker (the window reports it
/// when it scrolls). Rows are indices into the page's list of files.
#[derive(Default)]
pub struct Focus {
    first: AtomicUsize,
    end: AtomicUsize,
    known: std::sync::atomic::AtomicBool,
    generation: AtomicU64,
    wake: (Mutex<()>, Condvar),
}

impl Focus {
    /// The cards in view are `range` now.
    pub fn set(&self, range: &Range<usize>) {
        let same = self.known.load(Ordering::Acquire)
            && self.first.load(Ordering::Relaxed) == range.start
            && self.end.load(Ordering::Relaxed) == range.end;
        if same {
            return;
        }
        self.first.store(range.start, Ordering::Relaxed);
        self.end.store(range.end, Ordering::Relaxed);
        self.known.store(true, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        let _held = self.wake.0.locked();
        self.wake.1.notify_all();
    }

    /// The page changed: nothing is known of what is in view.
    pub fn clear(&self) {
        self.known.store(false, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        let _held = self.wake.0.locked();
        self.wake.1.notify_all();
    }

    /// The cards in view, once the window has said.
    pub fn get(&self) -> Option<Range<usize>> {
        self.known
            .load(Ordering::Acquire)
            .then(|| self.first.load(Ordering::Relaxed)..self.end.load(Ordering::Relaxed))
    }

    /// Changes with every move of the view.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Waits for the view to move, at most `at_most`.
    fn wait_for_move(&self, seen: u64, at_most: Duration) {
        let held = self.wake.0.locked();
        if self.generation() == seen {
            let _ = self.wake.1.wait_timeout(held, at_most);
        }
    }
}

/// How far a row is from the cards in view: 0 inside them. With no view known yet the first
/// screenful stands in for it.
pub fn distance(row: usize, view: Option<&Range<usize>>) -> usize {
    let view = view.cloned().unwrap_or(0..30);
    if row < view.start {
        view.start - row
    } else if row >= view.end {
        row + 1 - view.end
    } else {
        0
    }
}

/// How urgent a row is: 0 in view, 1 near, 2 far.
pub fn tier(distance: usize) -> u8 {
    match distance {
        0 => 0,
        d if d <= NEAR => 1,
        _ => 2,
    }
}

/// The order of work: `(tier, phase, distance)`, smallest first. The phase is 0 for a picture
/// and 1 for a length, so what is in view gets both before what is near gets either.
pub type Key = (u8, u8, usize);

/// The index of the job to do next out of `keys` (the smallest; the earliest of equals).
pub fn pick(keys: impl Iterator<Item = Key>) -> Option<usize> {
    keys.enumerate()
        .min_by_key(|(i, key)| (*key, *i))
        .map(|(i, _)| i)
}

/// How long to wait between two full updates of a page of `cards` cards: building them again
/// takes about two microseconds a card, so the window is given a few times that to breathe in
/// between (a quarter of its time at most), and never less than a quarter second.
pub fn tick_gap(cards: usize) -> Duration {
    Duration::from_micros(cards as u64 * 8).clamp(FLAT_TICK, Duration::from_secs(2))
}

/// One file to work on, and the row of the page's list it is (when it is on the page's list).
pub struct Job {
    pub row: Option<usize>,
    pub entry: VideoEntry,
}

/// The videos of `data` that need a picture, and those that have one and need a length, each
/// with its row in the page's list. With `page_only` only the page's own list is looked at
/// (a page that lists the tree below its folder has no others); otherwise the cards of Home and
/// of the folder tiles are too, after it. A file listed twice is worked on once.
pub fn jobs(data: &HomeData, page_only: bool) -> (Vec<Job>, Vec<Job>) {
    use crate::photo::EntryKind;
    let mut seen = std::collections::HashSet::new();
    let (mut pictures, mut lengths) = (Vec::new(), Vec::new());
    let mut add = |row: Option<usize>, e: &VideoEntry| {
        if e.kind != EntryKind::Video {
            return;
        }
        let wants_picture = e.thumbnail.is_none();
        let wants_length = e.thumbnail.is_some() && e.duration.is_none();
        if (wants_picture || wants_length) && seen.insert(e.path.clone()) {
            let job = Job {
                row,
                entry: e.clone(),
            };
            if wants_picture {
                pictures.push(job);
            } else {
                lengths.push(job);
            }
        }
    };
    // The tiles' covers are at the top of the page, so they come first; Home's cards last.
    if !page_only {
        for e in data.page_folders.iter().filter_map(|f| f.cover.as_ref()) {
            add(None, e);
        }
    }
    for (row, e) in data.page_videos.iter().enumerate() {
        add(Some(row), e);
    }
    if !page_only {
        let rest = data
            .playlist_covers
            .iter()
            .flatten()
            .chain(data.recent.iter())
            .chain(data.next_up.iter())
            .chain(data.folders.iter().flat_map(|f| f.videos.iter()));
        for e in rest {
            add(None, e);
        }
    }
    (pictures, lengths)
}

/// What the loop is given.
pub struct Work<'a> {
    pub lib: &'a Arc<Library>,
    pub slot: &'a Mutex<HomeData>,
    /// Whether this refresh is still the newest.
    pub latest: &'a dyn Fn() -> bool,
    /// Asks the window to show what changed.
    pub tick: &'a dyn Fn(),
    /// Whether the file may be read (`volumes::allowed_on_page`).
    pub allowed: &'a dyn Fn(&Path) -> bool,
    pub focus: &'a Focus,
    /// The page lists the tree below its folder, which is read as the page is up.
    pub flat: bool,
    /// Covers of folder tiles that a photo covers: (tile, the photo).
    pub covers: Vec<(usize, VideoEntry)>,
    /// Videos without a picture, and videos with a picture and no length.
    pub pictures: Vec<Job>,
    pub lengths: Vec<Job>,
}

/// The jobs of one kind that are left, in the order they were given (which settles ties).
struct Queue {
    jobs: Vec<Option<Job>>,
    /// The indices of `jobs` not taken yet, in order.
    todo: Vec<usize>,
}

impl Queue {
    fn new(jobs: Vec<Job>) -> Self {
        Queue {
            todo: (0..jobs.len()).collect(),
            jobs: jobs.into_iter().map(Some).collect(),
        }
    }

    /// The place in the queue of the most urgent job, and its key.
    fn pick(&self, key: &dyn Fn(&Job) -> Key) -> Option<(usize, Key)> {
        let keys = self
            .todo
            .iter()
            .filter_map(|&i| self.jobs[i].as_ref())
            .map(key);
        let at = pick(keys)?;
        let job = self.jobs[self.todo[at]].as_ref()?;
        Some((at, key(job)))
    }

    /// Takes the job at `at` (a place in the queue) out of it.
    fn take(&mut self, at: usize) -> Job {
        let i = self.todo.remove(at);
        self.jobs[i].take().expect("a job is taken once")
    }
}

/// What changed since the window was last told.
#[derive(Default)]
struct Batch {
    rows: Vec<usize>,
    /// Something other than a card of the page's list changed, or a card changed shape.
    full: bool,
    since: Option<Instant>,
}

/// Lowers the priority of the calling thread as far as the OS allows (and of the threads it
/// starts, on the systems where those inherit it).
fn lower_priority() {
    use thread_priority::{ThreadPriority, set_current_thread_priority};
    if let Err(e) = set_current_thread_priority(ThreadPriority::Min) {
        tracing::debug!("the page's background work keeps its priority: {e:?}");
    }
}

/// Does the work, in the order of the view, until it is all done, or the page is not the newest
/// any more. Blocking: a worker thread.
pub fn run(mut w: Work<'_>) {
    lower_priority();
    let mut on_device = 0usize;
    let mut limited = |path: &Path| -> bool {
        if crate::volumes::is_removable_path(path) {
            on_device += 1;
            return on_device <= DEVICE_LIMIT;
        }
        true
    };
    // The covers of the tiles come first: they are at the top of the page.
    for (at, entry) in &w.covers {
        if !(w.allowed)(&entry.path) || !limited(&entry.path) {
            continue;
        }
        let request = crate::photo::thumbs::Request {
            path: entry.path.clone(),
            size: entry.photo.size,
            mtime: entry.photo.mtime(),
            edge: crate::photo::thumbs::LONG_EDGE,
            show: false,
        };
        let png = {
            let _reading = crate::volumes::read_guard(&entry.path);
            crate::photo::thumbs::cover_png(&request)
        };
        let Some(png) = png else { continue };
        {
            let mut home = w.slot.locked();
            if !(w.latest)() {
                return;
            }
            if let Some(cover) = home
                .page_folders
                .get_mut(*at)
                .and_then(|f| f.cover.as_mut())
                && cover.path == entry.path
            {
                cover.thumbnail = Some(png);
            }
            home.version += 1;
        }
        (w.tick)();
    }

    let cards = w.slot.locked().page_videos.len();
    let large = cards >= LARGE_PAGE;
    let gap = match (w.flat, large) {
        (_, true) => tick_gap(cards),
        (true, false) => FLAT_TICK,
        (false, false) => Duration::ZERO,
    };
    let mut pictures = Queue::new(std::mem::take(&mut w.pictures));
    let mut lengths = Queue::new(std::mem::take(&mut w.lengths));
    let mut batch = Batch::default();
    let mut told = Instant::now().checked_sub(gap).unwrap_or_else(Instant::now);
    let mut far_done = 0usize;
    // A small machine makes fewer pictures that nobody asked for.
    let far_limit = crate::budget::scaled_here(FAR_LIMIT, 24);
    loop {
        if !(w.latest)() {
            return;
        }
        let view = w.focus.get();
        let key = |phase: u8| {
            let view = view.clone();
            move |j: &Job| {
                let d = j.row.map_or(0, |r| distance(r, view.as_ref()));
                (tier(d), phase, d)
            }
        };
        let (kp, kl) = (key(0), key(1));
        let next_picture = pictures.pick(&kp);
        let next_length = lengths.pick(&kl);
        let (from_pictures, at, urgency) = match (next_picture, next_length) {
            (None, None) => break,
            (Some((p, kp)), None) => (true, p, kp.0),
            (None, Some((l, kl))) => (false, l, kl.0),
            (Some((p, kp)), Some((l, kl))) => {
                if kp <= kl {
                    (true, p, kp.0)
                } else {
                    (false, l, kl.0)
                }
            }
        };
        if urgency == 2 {
            // Only the rest is left. A little of it is made without being asked; then the
            // worker waits for the view to move, and the page to end.
            if far_done >= far_limit {
                flush(&w, &mut batch, large, &mut told);
                let seen = w.focus.generation();
                while w.focus.generation() == seen && (w.latest)() {
                    w.focus.wait_for_move(seen, Duration::from_secs(2));
                }
                continue;
            }
            far_done += 1;
            std::thread::sleep(FAR_PAUSE);
        }
        // A video playing has the machine to itself.
        while crate::dupes::get().is_paused() {
            if !(w.latest)() {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let job = if from_pictures {
            pictures.take(at)
        } else {
            lengths.take(at)
        };
        if !(w.allowed)(&job.entry.path) || !limited(&job.entry.path) {
            continue;
        }
        if from_pictures {
            let mut entry = job.entry;
            crate::home::complete_entry(w.lib, &mut entry);
            let mut home = w.slot.locked();
            if !(w.latest)() {
                return;
            }
            let replaced = home.replace_entry(&entry, job.row);
            note(&mut batch, replaced);
        } else {
            let mut entry = VideoEntry::bare(&job.entry.path);
            if !crate::home::ensure_length(w.lib, &mut entry) {
                continue;
            }
            let mut home = w.slot.locked();
            if !(w.latest)() {
                return;
            }
            let replaced = home.set_length(&entry.path, entry.duration, job.row);
            note(&mut batch, replaced);
        }
        batch.since.get_or_insert_with(Instant::now);
        // What is in view is shown at once (a cheap patch on a large page); the rest waits
        // for its turn.
        let in_view = urgency == 0 && !batch.full;
        let wait = if in_view { gap.min(PATCH_TICK) } else { gap };
        if told.elapsed() >= wait {
            flush(&w, &mut batch, large, &mut told);
        }
    }
    flush(&w, &mut batch, large, &mut told);
    (w.tick)();
}

fn note(batch: &mut Batch, replaced: crate::home::Replaced) {
    match replaced.row {
        Some(row) if !replaced.layout_changed && !replaced.elsewhere => batch.rows.push(row),
        _ => batch.full = true,
    }
}

/// Tells the window what changed, as one update: cards changed in place on a large page are
/// patched, the rest is a full one.
fn flush(w: &Work<'_>, batch: &mut Batch, large: bool, told: &mut Instant) {
    if batch.since.is_none() {
        return;
    }
    {
        let mut home = w.slot.locked();
        if !(w.latest)() {
            return;
        }
        if batch.full || !large {
            home.version += 1;
        } else {
            home.bump_rows(std::mem::take(&mut batch.rows));
        }
    }
    *batch = Batch::default();
    *told = Instant::now();
    (w.tick)();
}

/// Whether the layout of a video's card is the same with `new` as with `old`.
pub fn same_layout(old: Option<f32>, new: Option<f32>) -> bool {
    Item::video(old) == Item::video(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_in_view_are_at_distance_zero_and_the_rest_by_how_far() {
        let view = 40..50;
        assert_eq!(distance(40, Some(&view)), 0);
        assert_eq!(distance(49, Some(&view)), 0);
        assert_eq!(distance(50, Some(&view)), 1);
        assert_eq!(distance(39, Some(&view)), 1);
        assert_eq!(distance(0, Some(&view)), 40);
        assert_eq!(distance(1000, Some(&view)), 951);
        // Nothing reported yet: the first screenful.
        assert_eq!(distance(5, None), 0);
        assert_eq!(distance(100, None), 71);
    }

    #[test]
    fn tiers_are_view_near_far() {
        assert_eq!(tier(0), 0);
        assert_eq!(tier(1), 1);
        assert_eq!(tier(NEAR), 1);
        assert_eq!(tier(NEAR + 1), 2);
    }

    #[test]
    fn the_next_job_is_the_nearest_with_pictures_before_lengths() {
        let keys = [
            (1, 0, 50),
            (0, 1, 0), // a length in view
            (0, 0, 0), // a picture in view
            (2, 0, 300),
            (0, 0, 0),
        ];
        assert_eq!(pick(keys.iter().copied()), Some(2));
        assert_eq!(pick(std::iter::empty()), None);
        // A near picture comes before a near length, which comes before a far picture.
        let later = [(2, 0, 200), (1, 1, 3), (1, 0, 90)];
        assert_eq!(pick(later.iter().copied()), Some(2));
    }

    #[test]
    fn a_page_is_told_at_most_in_proportion_to_what_it_costs() {
        assert_eq!(tick_gap(0), FLAT_TICK);
        assert_eq!(tick_gap(10_000), FLAT_TICK);
        assert_eq!(tick_gap(50_000), Duration::from_millis(400));
        assert_eq!(tick_gap(100_000), Duration::from_millis(800));
        assert_eq!(tick_gap(10_000_000), Duration::from_secs(2));
        assert!(tick_gap(60_000) <= tick_gap(90_000));
    }

    fn job(row: Option<usize>, name: &str) -> Job {
        Job {
            row,
            entry: VideoEntry::bare(Path::new(name)),
        }
    }

    #[test]
    fn a_queue_serves_the_nearest_and_keeps_the_order_of_equals() {
        let view = Some(100..110);
        let key = |j: &Job| {
            let d = j.row.map_or(0, |r| distance(r, view.as_ref()));
            (tier(d), 0u8, d)
        };
        // Cards of other lists (no row) are always in view, and come in the order given.
        let mut q = Queue::new(vec![
            job(None, "a"),
            job(Some(500), "far"),
            job(None, "b"),
            job(Some(104), "in view"),
            job(Some(130), "near"),
            job(None, "c"),
        ]);
        let mut order = Vec::new();
        while let Some((at, _)) = q.pick(&key) {
            order.push(q.take(at).entry.path.to_string_lossy().into_owned());
        }
        assert_eq!(order, ["a", "b", "in view", "c", "near", "far"]);
        assert!(q.pick(&key).is_none());
    }

    #[test]
    fn the_view_is_forgotten_with_the_page() {
        let focus = Focus::default();
        focus.set(&(3..9));
        let seen = focus.generation();
        focus.clear();
        assert_eq!(focus.get(), None);
        assert_ne!(focus.generation(), seen);
    }

    #[test]
    fn the_view_wakes_a_waiting_worker_and_is_remembered() {
        let focus = Focus::default();
        assert_eq!(focus.get(), None);
        let seen = focus.generation();
        focus.set(&(3..9));
        assert_eq!(focus.get(), Some(3..9));
        assert_ne!(focus.generation(), seen);
        // The same view again is not a move.
        let now = focus.generation();
        focus.set(&(3..9));
        assert_eq!(focus.generation(), now);
        // A wait that is over at once when the view already moved.
        let started = Instant::now();
        focus.wait_for_move(seen, Duration::from_secs(5));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_thumbnail_of_the_same_shape_leaves_the_layout_alone() {
        // 16:9 is what a video is laid out as until its picture says otherwise.
        assert!(same_layout(None, Some(16.0 / 9.0)));
        assert!(same_layout(Some(1.5), Some(1.5)));
        assert!(!same_layout(None, Some(1.0)));
        assert!(!same_layout(Some(1.5), None));
    }
}
