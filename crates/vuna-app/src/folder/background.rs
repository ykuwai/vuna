//! The work a folder page does after it is up: the pictures of its videos, their lengths and the
//! covers of its tiles (D-122). The page is shown first from a cheap listing; this fills it in
//! behind it, in the order the user needs it: what is in view first, then what is near, both at
//! the usual priority, because somebody waits for them; then the rest, a little at a time and at
//! the lowest priority, on a thread of its own. Scrolling far away re-orders the work (what was
//! wanted is no longer what is wanted), and a new page ends it. While a video plays it waits.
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
pub const NEAR: usize = 24;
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
/// How many workers make what is in view and near it. The far rest has one more of its own.
const NEAR_WORKERS: usize = 2;
/// A moving viewport should not start decoders for cards it is already leaving behind.
const SCROLL_QUIET: Duration = Duration::from_millis(160);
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
    wake: (Mutex<Option<Instant>>, Condvar),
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
        let mut moved = self.wake.0.locked();
        *moved = Some(Instant::now());
        self.wake.1.notify_all();
    }

    /// Wakes the workers that wait, without a move of the view.
    pub fn nudge(&self) {
        let _held = self.wake.0.locked();
        self.wake.1.notify_all();
    }

    /// The page changed: nothing is known of what is in view.
    pub fn clear(&self) {
        self.known.store(false, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        let mut moved = self.wake.0.locked();
        *moved = None;
        self.wake.1.notify_all();
    }

    /// The cards in view, once the window has said.
    pub fn get(&self) -> Option<Range<usize>> {
        self.known
            .load(Ordering::Acquire)
            .then(|| self.first.load(Ordering::Relaxed)..self.end.load(Ordering::Relaxed))
    }

    /// Time left before starting more decoding after a viewport change. In-flight work
    /// finishes normally, and cached pictures already held by the UI stay visible.
    fn quiet_remaining(&self, now: Instant) -> Duration {
        self.wake.0.locked().map_or(Duration::ZERO, |moved| {
            SCROLL_QUIET.saturating_sub(now.saturating_duration_since(moved))
        })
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

/// The place of a job in the order of work. A picture tried again comes after what is fresh in
/// its tier, lengths included, so what failed does not hold up what is waiting.
fn key_of(job: &Job, picture: bool, view: Option<&Range<usize>>) -> Key {
    let d = job.row.map_or(0, |r| distance(r, view));
    let phase = if picture { 2 * job.attempt.min(3) } else { 1 };
    (tier(d), phase as u8, d)
}

/// The job that tries the picture of `job` again, when it did not come out as asked for and
/// there are tries left.
fn retry_of(job: &Job, entry: &VideoEntry, exact: bool, now: Instant) -> Option<Job> {
    (!exact && job.attempt + 1 < TRIES).then(|| Job {
        row: job.row,
        entry: entry.clone(),
        attempt: job.attempt + 1,
        not_before: Some(now + RETRY_AFTER[job.attempt]),
    })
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
    /// How many times the picture was tried before (0 for a fresh job).
    pub attempt: usize,
    /// A job that failed is not tried again before this.
    pub not_before: Option<Instant>,
}

impl Job {
    pub fn new(row: Option<usize>, entry: VideoEntry) -> Self {
        Job {
            row,
            entry,
            attempt: 0,
            not_before: None,
        }
    }

    fn ready(&self, now: Instant) -> bool {
        self.not_before.is_none_or(|at| at <= now)
    }
}

/// How often the picture of one video is tried, the first time included.
pub const TRIES: usize = 4;
/// How long a picture that failed waits before the next try, by the try that failed. The disk
/// that made it fail is often busy with the very work the page is doing.
const RETRY_AFTER: [Duration; TRIES - 1] = [
    Duration::from_secs(4),
    Duration::from_secs(15),
    Duration::from_secs(60),
];

/// How long a file that is still in the cloud waits before it is looked at again.
const CLOUD_RECHECK: Duration = Duration::from_secs(20);

/// The videos of `data` that need a picture, and those that have one and need a length, each
/// with its row in the page's list. With `page_only` only the page's own list is looked at
/// (a page that lists the tree below its folder has no others); otherwise the cards of Home and
/// of the folder tiles are too, after it. A file listed twice is worked on once.
pub fn jobs(data: &HomeData, page_only: bool) -> (Vec<Job>, Vec<Job>) {
    use crate::photo::EntryKind;
    let mut seen = std::collections::HashSet::new();
    let (mut pictures, mut lengths) = (Vec::new(), Vec::new());
    let mut add = |row: Option<usize>, e: &VideoEntry| {
        // A song's card wants the small picture of its cover, if it has one (and nothing else).
        if e.kind == EntryKind::Audio {
            if e.thumbnail.is_none() && e.cover.is_some() && seen.insert(e.path.clone()) {
                pictures.push(Job::new(row, e.clone()));
            }
            return;
        }
        if e.kind != EntryKind::Video {
            return;
        }
        let wants_picture = e.thumbnail.is_none();
        let wants_length = e.thumbnail.is_some() && e.duration.is_none();
        if (wants_picture || wants_length) && seen.insert(e.path.clone()) {
            let job = Job::new(row, e.clone());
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
            .chain(data.mixes.iter().flat_map(|m| m.samples.iter()))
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
    pub latest: &'a (dyn Fn() -> bool + Sync),
    /// Asks the window to show what changed.
    pub tick: &'a (dyn Fn() + Sync),
    /// Whether the file may be read (`volumes::allowed_on_page`).
    pub allowed: &'a (dyn Fn(&Path) -> bool + Sync),
    pub focus: &'a Focus,
    /// The page lists the tree below its folder, which is read as the page is up.
    pub flat: bool,
    /// The page cannot tell where the user is looking (its cards are not laid out by rows, so
    /// `focus` is never set): every card is wanted, none is "far" (a mix list's page).
    pub whole_page: bool,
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

    fn is_empty(&self) -> bool {
        self.todo.is_empty()
    }

    /// Adds a job at the end.
    fn push(&mut self, job: Job) {
        self.todo.push(self.jobs.len());
        self.jobs.push(Some(job));
    }

    /// The place in the queue of the most urgent job that `accept` takes, and its key. A job
    /// that is waiting to be tried again (`now` is before its time) is not taken.
    fn pick(
        &self,
        key: &dyn Fn(&Job) -> Key,
        accept: &dyn Fn(&Key) -> bool,
        now: Instant,
    ) -> Option<(usize, Key)> {
        self.todo
            .iter()
            .enumerate()
            .filter_map(|(at, &i)| {
                self.jobs[i]
                    .as_ref()
                    .filter(|job| job.ready(now))
                    .map(|job| (at, key(job)))
            })
            .filter(|(_, k)| accept(k))
            .min_by_key(|(at, k)| (*k, *at))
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

/// What the workers share.
struct State {
    pictures: Queue,
    lengths: Queue,
    batch: Batch,
    told: Instant,
    /// Files far from the view worked on so far.
    far_done: usize,
    /// Files on a removable volume worked on so far.
    on_device: usize,
    /// Jobs being done right now, and how many of them are for what is in view or near it.
    busy: usize,
    busy_near: usize,
}

/// A job taken: counted as in progress until this is dropped, and the others told it is over.
struct Taken<'a> {
    state: &'a Mutex<State>,
    focus: &'a Focus,
    near: bool,
}

impl State {
    /// Counts a job as in progress, under the lock that took it from its queue.
    fn begin(&mut self, near: bool) {
        self.busy += 1;
        self.busy_near += usize::from(near);
    }
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        {
            let mut st = self.state.locked();
            st.busy -= 1;
            st.busy_near -= usize::from(self.near);
        }
        // A worker that waited for this (the far one, or one with nothing but the retries of
        // jobs in progress) looks again.
        self.focus.nudge();
    }
}

/// Which jobs a worker takes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// What is in view or near it, at the usual priority.
    Near,
    /// What is far from it, at the lowest priority.
    Far,
    /// All of it (when the thread for the far work could not start).
    All,
}

/// How often the page is told, and whether it is large.
#[derive(Clone, Copy)]
struct Pace {
    large: bool,
    gap: Duration,
    far_limit: usize,
}

/// Lowers the priority of the calling thread as far as the OS allows (and of the threads it
/// starts, on the systems where those inherit it).
pub fn lower_priority() {
    use thread_priority::{ThreadPriority, set_current_thread_priority};
    if let Err(e) = set_current_thread_priority(ThreadPriority::Min) {
        tracing::debug!("the page's background work keeps its priority: {e:?}");
    }
}

/// Does the work, in the order of the view, until it is all done, or the page is not the newest
/// any more. Blocking: a worker thread. What is in view or near is done on this thread; the far
/// rest, at the lowest priority, on a thread of its own.
pub fn run(mut w: Work<'_>) {
    // The covers of the tiles come first: they are at the top of the page.
    let mut on_device = 0usize;
    for (at, entry) in &w.covers {
        if !(w.allowed)(&entry.path) || !device_ok(&mut on_device, &entry.path) {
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
    let pace = Pace {
        large,
        gap: match (w.flat, large) {
            (_, true) => tick_gap(cards),
            (true, false) => FLAT_TICK,
            (false, false) => Duration::ZERO,
        },
        // A small machine makes fewer pictures that nobody asked for.
        far_limit: if w.whole_page {
            crate::budget::scaled_here(FAR_LIMIT, 24).max(cards)
        } else {
            crate::budget::scaled_here(FAR_LIMIT, 24)
        },
    };
    let state = Mutex::new(State {
        pictures: Queue::new(std::mem::take(&mut w.pictures)),
        lengths: Queue::new(std::mem::take(&mut w.lengths)),
        batch: Batch::default(),
        told: Instant::now()
            .checked_sub(pace.gap)
            .unwrap_or_else(Instant::now),
        far_done: 0,
        on_device,
        busy: 0,
        busy_near: 0,
    });
    std::thread::scope(|scope| {
        let (w, state) = (&w, &state);
        let far = std::thread::Builder::new()
            .name("vuna-page-far".into())
            .spawn_scoped(scope, move || {
                lower_priority();
                work(w, state, Role::Far, pace);
            });
        let role = if far.is_ok() { Role::Near } else { Role::All };
        // More than one worker for what is in view, so that one file that is slow to open does not
        // hold up the others.
        let more: Vec<_> = (1..crate::budget::workers_here(NEAR_WORKERS))
            .filter_map(|_| {
                std::thread::Builder::new()
                    .name("vuna-page-near".into())
                    .spawn_scoped(scope, move || work(w, state, role, pace))
                    .ok()
            })
            .collect();
        work(w, state, role, pace);
        for t in more {
            let _ = t.join();
        }
        if let Ok(far) = far {
            let _ = far.join();
        }
    });
    let mut st = state.locked();
    flush(&w, &mut st, pace);
    drop(st);
    (w.tick)();
}

/// A file on a removable volume counts against the few that one refresh may read.
fn device_ok(on_device: &mut usize, path: &Path) -> bool {
    if crate::volumes::is_removable_path(path) {
        *on_device += 1;
        return *on_device <= DEVICE_LIMIT;
    }
    true
}

/// One worker's loop: takes the most urgent job its role takes, does it, and tells the window.
/// Waits while there is nothing for it but jobs remain (the view may move), and ends when none
/// remain or the page is not the newest.
fn work(w: &Work<'_>, state: &Mutex<State>, role: Role, pace: Pace) {
    loop {
        if !(w.latest)() {
            return;
        }
        let seen = w.focus.generation();
        let quiet = w.focus.quiet_remaining(Instant::now());
        if !quiet.is_zero() {
            w.focus.wait_for_move(seen, quiet);
            continue;
        }
        let view = w.focus.get();
        let key = |picture: bool| {
            let view = view.clone();
            move |j: &Job| key_of(j, picture, view.as_ref())
        };
        let (kp, kl) = (key(true), key(false));
        // Taken under the lock; done outside it.
        let (job, from_pictures, urgency, _taken) = {
            let mut st = state.locked();
            let now = Instant::now();
            let far_open = st.far_done < pace.far_limit;
            // What is in view or near is made with the disk to itself: the far rest waits until
            // none of it is left or in progress (a disk that two readers share makes both slow,
            // and the slow one is what the user is looking at).
            let near_left = st.busy_near > 0
                || st.pictures.pick(&kp, &|k| k.0 <= 1, now).is_some()
                || st.lengths.pick(&kl, &|k| k.0 <= 1, now).is_some();
            let accept = |k: &Key| match role {
                Role::Near => k.0 <= 1,
                Role::Far => k.0 == 2 && far_open && !near_left,
                Role::All => k.0 <= 1 || far_open,
            };
            let next = match (
                st.pictures.pick(&kp, &accept, now),
                st.lengths.pick(&kl, &accept, now),
            ) {
                (None, None) => None,
                (Some((p, k)), None) => Some((true, p, k.0)),
                (None, Some((l, k))) => Some((false, l, k.0)),
                (Some((p, kp)), Some((l, kl))) => Some(if kp <= kl {
                    (true, p, kp.0)
                } else {
                    (false, l, kl.0)
                }),
            };
            match next {
                Some((from_pictures, at, urgency)) => {
                    if urgency == 2 {
                        st.far_done += 1;
                    }
                    let job = if from_pictures {
                        st.pictures.take(at)
                    } else {
                        st.lengths.take(at)
                    };
                    st.begin(urgency <= 1);
                    drop(st);
                    let taken = Taken {
                        state,
                        focus: w.focus,
                        near: urgency <= 1,
                    };
                    (job, from_pictures, urgency, taken)
                }
                None => {
                    // Nothing for this role. Jobs that remain, or are in progress (and may leave
                    // a retry), may come to it when the view moves or they end.
                    let done = st.pictures.is_empty() && st.lengths.is_empty() && st.busy == 0;
                    drop(st);
                    if done {
                        return;
                    }
                    w.focus.wait_for_move(seen, Duration::from_secs(1));
                    continue;
                }
            }
        };
        if urgency == 2 {
            // The rest is made a little at a time, so the machine is not kept busy for minutes
            // on what nobody looks at.
            std::thread::sleep(FAR_PAUSE);
        }
        // A video playing has the machine to itself.
        while crate::dupes::get().is_paused() {
            if !(w.latest)() {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let allowed = (w.allowed)(&job.entry.path) && {
            let mut st = state.locked();
            device_ok(&mut st.on_device, &job.entry.path)
        };
        if !allowed {
            continue;
        }
        let replaced = if from_pictures {
            let Some(replaced) = make_picture(w, state, job) else {
                return;
            };
            replaced
        } else {
            let mut entry = VideoEntry::bare(&job.entry.path);
            if !crate::home::ensure_length(w.lib, &mut entry) {
                continue;
            }
            let mut home = w.slot.locked();
            if !(w.latest)() {
                return;
            }
            Some(home.set_length(&entry.path, entry.duration, job.row))
        };
        let Some(replaced) = replaced else { continue };
        let mut st = state.locked();
        note(&mut st.batch, replaced);
        st.batch.since.get_or_insert_with(Instant::now);
        // What is in view is shown at once (a cheap patch on a large page); the rest waits for
        // its turn.
        let in_view = urgency == 0 && !st.batch.full;
        let wait = if in_view {
            pace.gap.min(PATCH_TICK)
        } else {
            pace.gap
        };
        if st.told.elapsed() >= wait {
            flush(w, &mut st, pace);
        }
    }
}

/// Makes the picture of a job and puts it on the page. A picture that could not be made, or
/// only as the first picture of the file, is queued to be tried again later; the length of a
/// video that has none is queued after the pictures. `None` when the page is not the newest any
/// more, `Some(None)` when nothing on the page changed.
fn make_picture(
    w: &Work<'_>,
    state: &Mutex<State>,
    job: Job,
) -> Option<Option<crate::home::Replaced>> {
    use crate::home::Picture;
    let mut entry = job.entry.clone();
    if entry.kind == crate::photo::EntryKind::Audio {
        // A song's cover: made once, never tried again, and no length to look for.
        let _reading = crate::volumes::read_guard(&entry.path);
        if !crate::music::cards::make_picture(&mut entry) {
            return (w.latest)().then_some(None);
        }
        let mut home = w.slot.locked();
        if !(w.latest)() {
            return None;
        }
        return Some(Some(home.replace_entry(&entry, job.row)));
    }
    let began = Instant::now();
    let outcome = crate::home::complete_picture(w.lib, &mut entry, job.attempt);
    tracing::debug!(
        row = ?job.row,
        attempt = job.attempt,
        ms = began.elapsed().as_millis() as u64,
        ?outcome,
        "page picture"
    );
    let in_cloud = outcome == Picture::Missing
        && entry.thumbnail.is_none()
        && vuna_core::cloud::is_placeholder(&entry.path);
    if in_cloud {
        // Not downloaded yet: no try is used up; the file is looked at again later, which costs
        // one `stat`.
        state.locked().pictures.push(Job {
            row: job.row,
            entry: entry.clone(),
            attempt: job.attempt,
            not_before: Some(Instant::now() + CLOUD_RECHECK),
        });
    } else if let Some(again) = retry_of(&job, &entry, outcome == Picture::Exact, Instant::now()) {
        state.locked().pictures.push(again);
    }
    if job.attempt == 0 && entry.duration.is_none() && !in_cloud {
        state
            .locked()
            .lengths
            .push(Job::new(job.row, VideoEntry::bare(&entry.path)));
    }
    // A file still in the cloud: its card is as it was, and is not made again every time it is
    // looked at (nothing changed).
    if in_cloud && job.row.is_some() && job.not_before.is_some() {
        return (w.latest)().then_some(None);
    }
    let mut home = w.slot.locked();
    if !(w.latest)() {
        return None;
    }
    if job.attempt == 0 {
        return Some(Some(home.replace_entry(&entry, job.row)));
    }
    // A try again knows only what the first one did: it brings a picture and nothing else, and
    // finding none leaves what the page has.
    match (outcome, entry.thumbnail) {
        (Picture::Exact, Some(png)) => Some(Some(home.set_picture(
            &entry.path,
            png,
            entry.aspect,
            job.row,
        ))),
        _ => Some(None),
    }
}

fn note(batch: &mut Batch, replaced: crate::home::Replaced) {
    match replaced.row {
        Some(row) if !replaced.layout_changed && !replaced.elsewhere => batch.rows.push(row),
        _ => batch.full = true,
    }
}

/// Tells the window what changed, as one update: cards changed in place on a large page are
/// patched, the rest is a full one.
fn flush(w: &Work<'_>, st: &mut State, pace: Pace) {
    if st.batch.since.is_none() {
        return;
    }
    {
        let mut home = w.slot.locked();
        if !(w.latest)() {
            return;
        }
        if st.batch.full || !pace.large {
            home.version += 1;
        } else {
            home.bump_rows(std::mem::take(&mut st.batch.rows));
        }
    }
    st.batch = Batch::default();
    st.told = Instant::now();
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
    fn moving_viewports_defer_new_work_but_repeated_reports_do_not() {
        let focus = Focus::default();
        assert_eq!(focus.quiet_remaining(Instant::now()), Duration::ZERO);
        focus.set(&(100..130));
        let moved = focus.wake.0.locked().unwrap();
        assert_eq!(focus.quiet_remaining(moved), SCROLL_QUIET);
        focus.set(&(100..130));
        assert_eq!(*focus.wake.0.locked(), Some(moved));
        assert_eq!(focus.quiet_remaining(moved + SCROLL_QUIET), Duration::ZERO);
        focus.nudge();
        assert_eq!(*focus.wake.0.locked(), Some(moved));
    }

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
    fn the_order_of_work_is_view_then_near_then_far_with_pictures_before_lengths() {
        let ordered: [Key; 6] = [
            (0, 0, 0),
            (0, 1, 0),
            (1, 0, 3),
            (1, 0, 90),
            (1, 1, 3),
            (2, 0, 200),
        ];
        assert!(ordered.windows(2).all(|w| w[0] < w[1]));
        // A far picture comes after a near length, which comes after a near picture.
        assert!((1, 1, 3) < (2, 0, 100));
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
        Job::new(row, VideoEntry::bare(Path::new(name)))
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
        while let Some((at, _)) = q.pick(&key, &|_| true, Instant::now()) {
            order.push(q.take(at).entry.path.to_string_lossy().into_owned());
        }
        assert_eq!(order, ["a", "b", "in view", "c", "near", "far"]);
        assert!(q.pick(&key, &|_| true, Instant::now()).is_none());
        // A worker for the far rest takes none of what is near, whatever its place in the queue.
        let mut q = Queue::new(vec![
            job(Some(101), "in view"),
            job(Some(500), "far"),
            job(None, "x"),
        ]);
        let (at, _) = q.pick(&key, &|k| k.0 == 2, Instant::now()).unwrap();
        assert_eq!(q.take(at).entry.path.to_string_lossy(), "far");
        assert!(q.pick(&key, &|k| k.0 == 2, Instant::now()).is_none());
        let (at, _) = q.pick(&key, &|k| k.0 <= 1, Instant::now()).unwrap();
        assert_eq!(q.take(at).entry.path.to_string_lossy(), "in view");
        let (at, _) = q.pick(&key, &|k| k.0 <= 1, Instant::now()).unwrap();
        assert_eq!(q.take(at).entry.path.to_string_lossy(), "x");
    }

    #[test]
    fn a_picture_that_failed_is_tried_again_after_what_is_fresh_and_not_at_once() {
        let view = Some(10..20);
        let fresh = job(Some(12), "fresh");
        let mut failed = job(Some(12), "failed");
        failed.attempt = 1;
        // Same card, same tier: the fresh picture, then a length, then the retry.
        let length = job(Some(12), "length");
        assert!(key_of(&fresh, true, view.as_ref()) < key_of(&length, false, view.as_ref()));
        assert!(key_of(&length, false, view.as_ref()) < key_of(&failed, true, view.as_ref()));
        // But the view still comes before what is only near, whatever was tried.
        let near = job(Some(40), "near");
        assert!(key_of(&failed, true, view.as_ref()) < key_of(&near, true, view.as_ref()));

        let now = Instant::now();
        let entry = VideoEntry::bare(Path::new("failed"));
        let first = retry_of(&fresh, &entry, false, now).unwrap();
        assert_eq!(first.attempt, 1);
        assert!(!first.ready(now) && first.ready(now + RETRY_AFTER[0]));
        let second = retry_of(&first, &entry, false, now).unwrap();
        assert_eq!(second.attempt, 2);
        assert!(second.not_before > first.not_before);
        // Only so many tries, and none for a picture that came out as asked for.
        let third = retry_of(&second, &entry, false, now).unwrap();
        assert_eq!(third.attempt, 3);
        assert!(retry_of(&third, &entry, false, now).is_none());
        assert!(retry_of(&fresh, &entry, true, now).is_none());

        // A job that waits is not taken until its time, and one pushed later is served.
        let mut q = Queue::new(vec![job(Some(11), "a")]);
        q.push(first);
        let key = |j: &Job| key_of(j, true, view.as_ref());
        let (at, _) = q.pick(&key, &|_| true, now).unwrap();
        assert_eq!(q.take(at).entry.path.to_string_lossy(), "a");
        assert!(q.pick(&key, &|_| true, now).is_none());
        assert!(!q.is_empty());
        assert!(
            q.pick(&key, &|_| true, now + Duration::from_secs(5))
                .is_some()
        );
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
