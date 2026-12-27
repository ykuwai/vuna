//! Which folders hold media, and how a chain of single-child folders shows as one entry (D-081).
//!
//! A folder counts when a media file lies directly in it or anywhere below it. The search is
//! bounded (depth, directory entries, time) and a bound that is hit answers "unknown", which
//! shows the folder: nothing is hidden on a guess. Everything here blocks on the disk, so it
//! runs on worker threads only.

use super::{MediaKind, MediaKinds, file_name, is_media_file, subfolders, subfolders_by_name};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// Folders the operating systems and NAS boxes keep for themselves. They never count as media
/// and are never listed while folders without media are hidden. Compared without case.
const SYSTEM_FOLDERS: &[&str] = &[
    "$RECYCLE.BIN",
    "System Volume Information",
    "lost+found",
    "FOUND.000",
    ".Trashes",
    ".Spotlight-V100",
    ".fseventsd",
    "@eaDir",
    "#recycle",
];

/// How long an answer stays good when the folder's own modified time does not change (a file
/// added deep inside does not touch the folders above it).
const CACHE_TTL: Duration = Duration::from_secs(20);

/// The longest chain followed into one entry.
const MAX_CHAIN: usize = 32;

/// The clock is looked at after this many entries of one folder.
const ENTRIES_PER_LOOK: usize = 32;

/// How many entries a folder usually has, for judging how long reading one takes.
const USUAL_FOLDER: usize = 256;

/// Whether vuna may look inside `dir` on its own. One hook for later: a removable device is
/// not crawled unasked.
pub fn scan_allowed(_dir: &Path) -> bool {
    true
}

/// Whether `dir` can be read and holds nothing at all.
fn is_empty_dir(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none())
}

pub fn is_system_folder(name: &str) -> bool {
    SYSTEM_FOLDERS.iter().any(|s| s.eq_ignore_ascii_case(name))
}

/// What a bounded search found in a folder's subtree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Media {
    Yes,
    No,
    /// A bound ran out before the whole subtree was seen.
    Unknown,
}

impl Media {
    /// Only a certain "no" hides a folder.
    pub fn shown(self) -> bool {
        self != Media::No
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub depth: usize,
    /// Directory entries read in one query.
    pub entries: usize,
    /// Time for one query.
    pub time: Duration,
    /// How long an answer is kept.
    pub ttl: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            depth: 8,
            entries: 4000,
            time: Duration::from_millis(1500),
            ttl: CACHE_TTL,
        }
    }
}

/// What one search of a folder's subtree learned. It answers every kind at once: kinds not
/// in `found` are absent when `complete` (the whole subtree was seen), else not known.
struct Cached {
    modified: SystemTime,
    at: Instant,
    found: MediaKinds,
    complete: bool,
    /// Files of each kind in the whole subtree; only meaningful when `complete`.
    videos: usize,
    photos: usize,
    audio: usize,
}

/// What a whole-subtree census of a folder found (see [`Scanner::census_below`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Below {
    /// The kinds seen, in the folder itself and anywhere below it, as far as the search got.
    pub kinds: MediaKinds,
    /// Videos, photos and audio files in the whole subtree. Exact only when `complete`.
    pub videos: usize,
    pub photos: usize,
    pub audio: usize,
    /// The whole subtree was seen: the kinds not in `kinds` are absent and the counts are exact.
    /// Otherwise a bound ran out (or the folder cannot be read) and the answer is partial.
    pub complete: bool,
}

/// What one search saw.
struct Seen {
    answer: Media,
    found: MediaKinds,
    complete: bool,
    videos: usize,
    photos: usize,
    audio: usize,
}

/// What the videos in the whole subtree of a folder add up to (see [`Scanner::totals_below`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Totals {
    /// Videos found, the same ones the census counts.
    pub videos: usize,
    /// Their size on disk.
    pub bytes: u64,
    /// The length of those whose length is known, in seconds.
    pub seconds: f64,
    /// Videos whose length is not known (yet), left out of `seconds`.
    pub unknown: usize,
}

struct CachedTotals {
    modified: SystemTime,
    at: Instant,
    totals: Totals,
}

/// Directory entries one totals walk reads at most (far more than a census: it runs on a thread
/// of its own, in no hurry).
const TOTALS_ENTRIES: usize = 400_000;

pub struct Scanner {
    limits: Limits,
    cache: Mutex<HashMap<PathBuf, Cached>>,
    totals: Mutex<HashMap<PathBuf, CachedTotals>>,
    /// Searches that went to the disk.
    searches: AtomicUsize,
}

/// The scanner the app uses (its cache lives as long as the process).
pub fn shared() -> &'static Scanner {
    static SHARED: OnceLock<Scanner> = OnceLock::new();
    SHARED.get_or_init(|| Scanner::new(Limits::default()))
}

/// A folder with what it shows as: the folders of a single-child chain, top to deepest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chain {
    pub head: PathBuf,
    /// Where the entry leads: the first folder with media of its own or with more than one
    /// folder to show.
    pub deepest: PathBuf,
    pub names: Vec<String>,
    /// How many folders `deepest` has to show.
    pub folders: usize,
    /// The folder was looked into. Otherwise time ran out before it: only its name is known.
    pub known: bool,
}

impl Chain {
    /// `dir` on its own, no compaction and no filtering.
    pub fn plain(dir: &Path) -> Chain {
        Chain {
            head: dir.to_path_buf(),
            deepest: dir.to_path_buf(),
            names: vec![file_name(dir)],
            folders: subfolders(dir).len(),
            known: true,
        }
    }

    /// `dir` by its name alone. Nothing is read.
    pub fn unread(dir: &Path) -> Chain {
        Chain {
            head: dir.to_path_buf(),
            deepest: dir.to_path_buf(),
            names: vec![file_name(dir)],
            folders: 0,
            known: false,
        }
    }

    /// The entry's name fitted to `max_width` columns.
    pub fn label(&self, max_width: usize) -> String {
        compact_label(&self.names, max_width)
    }
}

/// A sidebar tree row's data: a folder (or chain) below an expanded one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeNode {
    pub head: PathBuf,
    /// What the row opens and expands.
    pub path: PathBuf,
    pub names: Vec<String>,
    /// The row has children to show (a chevron), as far as it is known.
    pub has_children: bool,
    /// False for a folder known to hold no media. The window still shows it while the page
    /// being viewed is inside it.
    pub visible: bool,
}

impl TreeNode {
    fn of(chain: Chain) -> TreeNode {
        TreeNode {
            has_children: chain.folders > 0 || !chain.known,
            head: chain.head,
            path: chain.deepest,
            names: chain.names,
            visible: true,
        }
    }

    fn unknown(path: PathBuf, has_children: bool, visible: bool) -> TreeNode {
        TreeNode {
            names: vec![file_name(&path)],
            head: path.clone(),
            path,
            has_children,
            visible,
        }
    }

    /// The row's name fitted to `max_width` columns.
    pub fn label(&self, max_width: usize) -> String {
        compact_label(&self.names, max_width)
    }
}

/// The sidebar tree's rows below each folder that was listed.
pub type TreeChildren = HashMap<PathBuf, Vec<TreeNode>>;

/// The subfolders of `dir` as they are before anything is known: all of them, with a chevron.
pub fn raw_nodes(dir: &Path) -> Vec<TreeNode> {
    subfolders_by_name(dir)
        .into_iter()
        .map(|p| TreeNode::unknown(p, true, true))
        .collect()
}

/// The subfolders of `dir` as rows. With `tidy`, folders without media are flagged and chains
/// are compacted; without it every folder is a row of its own, as it always was.
pub fn tree_nodes(dir: &Path, tidy: bool, kinds: MediaKinds, deadline: Instant) -> Vec<TreeNode> {
    let scanner = shared();
    subfolders_by_name(dir)
        .into_iter()
        .map(|p| {
            // Out of time: the rest is listed as it is, without being looked into.
            if Instant::now() >= deadline {
                return TreeNode::unknown(p, true, true);
            }
            if !tidy {
                let has_children = !subfolders(&p).is_empty();
                return TreeNode::unknown(p, has_children, true);
            }
            if is_system_folder(&file_name(&p)) || !scanner.media_below(&p, kinds, deadline).shown()
            {
                return TreeNode::unknown(p, false, false);
            }
            TreeNode::of(scanner.chain(&p, kinds, deadline))
        })
        .collect()
}

/// The entries of a folder page: `dir`'s subfolders, in name order. With `tidy`, without the
/// ones that hold no media, and chains compacted. The folders not reached by `deadline` are
/// listed by name (`Chain::known` is false).
pub fn page_entries(dir: &Path, tidy: bool, kinds: MediaKinds, deadline: Instant) -> Vec<Chain> {
    page_entries_with(dir, tidy, kinds, deadline, |chain| chain)
}

/// [`page_entries`], with `make` applied to each entry. Several folders are looked into at once:
/// on a slow or distant disk nearly all of the time is spent waiting for it.
pub fn page_entries_with<T: Send>(
    dir: &Path,
    tidy: bool,
    kinds: MediaKinds,
    deadline: Instant,
    make: impl Fn(Chain) -> T + Sync,
) -> Vec<T> {
    let dirs = subfolders_by_name(dir);
    let workers = if crate::volumes::is_removable_path(dir) {
        1
    } else {
        crate::budget::workers_here(READERS)
    };
    in_parallel(&dirs, workers, |p| {
        page_entry(p, tidy, kinds, deadline).map(&make)
    })
    .into_iter()
    .flatten()
    .collect()
}

/// The page's entry for the subfolder `dir`: `None` for one that is not shown.
pub fn page_entry(dir: &Path, tidy: bool, kinds: MediaKinds, deadline: Instant) -> Option<Chain> {
    if Instant::now() >= deadline {
        return Some(Chain::unread(dir));
    }
    if !tidy {
        return std::fs::read_dir(dir).is_ok().then(|| Chain::plain(dir));
    }
    let scanner = shared();
    scanner
        .worth_showing(dir, kinds, deadline)
        .then(|| scanner.chain(dir, kinds, deadline))
}

/// Folders of one page looked into at once.
const READERS: usize = 4;

/// `f` of every item, in the order of the items, worked out by up to `workers` threads.
fn in_parallel<I: Sync, T: Send>(
    items: &[I],
    workers: usize,
    f: impl Fn(&I) -> T + Sync,
) -> Vec<T> {
    let workers = workers.min(items.len());
    if workers < 2 {
        return items.iter().map(f).collect();
    }
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done: Vec<(usize, T)> = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(at) else {
                return done;
            };
            done.push((at, f(item)));
        }
    };
    let mut all: Vec<(usize, T)> = std::thread::scope(|scope| {
        let others: Vec<_> = (1..workers)
            .filter_map(|_| {
                std::thread::Builder::new()
                    .name("vuna-page-folders".into())
                    .spawn_scoped(scope, work)
                    .ok()
            })
            .collect();
        let mut all = work();
        for t in others {
            match t.join() {
                Ok(done) => all.extend(done),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        all
    });
    all.sort_by_key(|(at, _)| *at);
    all.into_iter().map(|(_, value)| value).collect()
}

impl Scanner {
    pub fn new(limits: Limits) -> Self {
        Scanner {
            limits,
            cache: Mutex::default(),
            totals: Mutex::default(),
            searches: AtomicUsize::new(0),
        }
    }

    /// Forgets every answer (a setting changed).
    pub fn forget_all(&self) {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.totals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// Forgets the answers for `dir` and everything below it (files came or went there).
    pub fn forget_under(&self, dir: &Path) {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d, _| !d.starts_with(dir));
        self.totals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d, _| !d.starts_with(dir));
    }

    /// Forgets the answers that a change at `paths` makes out of date: those of the folders that
    /// hold one of them, and of what lies below them. The rest of a big tree stays known.
    pub fn forget_changed(&self, paths: &[PathBuf]) {
        let keep = |d: &PathBuf| !paths.iter().any(|p| p.starts_with(d) || d.starts_with(p));
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d, _| keep(d));
        self.totals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|d, _| keep(d));
    }

    /// The totals of `dir` if a fresh answer is kept (no disk is touched but the folder's own
    /// modified time).
    pub fn cached_totals(&self, dir: &Path) -> Option<Totals> {
        let modified = std::fs::metadata(dir).and_then(|m| m.modified()).ok()?;
        let cache = self.totals.lock().unwrap_or_else(|e| e.into_inner());
        let c = cache.get(dir)?;
        (c.modified == modified && c.at.elapsed() < self.limits.ttl).then_some(c.totals)
    }

    /// How many videos lie in `dir` and below it, their size on disk and their length: the same
    /// walk as the census (depth, no symlinked folders, no dot or system folders), without its
    /// time bound, as it runs on a worker. `length` gives a video's length when it is known;
    /// `cancel` ends the walk (the page moved on), which gives `None`, as does a folder that is
    /// too big for the walk. A complete answer is cached like the census.
    pub fn totals_below(
        &self,
        dir: &Path,
        length: &mut dyn FnMut(&Path) -> Option<f64>,
        cancel: &dyn Fn() -> bool,
    ) -> Option<Totals> {
        if !scan_allowed(dir) {
            return None;
        }
        if let Some(hit) = self.cached_totals(dir) {
            return Some(hit);
        }
        let modified = std::fs::metadata(dir).and_then(|m| m.modified()).ok();
        let mut totals = Totals::default();
        let mut queue = VecDeque::from([(dir.to_path_buf(), 0usize)]);
        let mut read = 0usize;
        while let Some((at, depth)) = queue.pop_front() {
            if cancel() {
                return None;
            }
            let Ok(entries) = std::fs::read_dir(&at) else {
                continue;
            };
            for entry in entries.filter_map(|e| e.ok()) {
                read += 1;
                if read > TOTALS_ENTRIES {
                    return None;
                }
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_file() {
                    let path = entry.path();
                    if MediaKind::of(&path) == Some(MediaKind::Video) {
                        totals.videos += 1;
                        totals.bytes += entry.metadata().map_or(0, |m| m.len());
                        match length(&path).filter(|l| l.is_finite() && *l > 0.0) {
                            Some(l) => totals.seconds += l,
                            None => totals.unknown += 1,
                        }
                    }
                } else if kind.is_dir() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with('.') || is_system_folder(&name) {
                        continue;
                    }
                    if depth < self.limits.depth {
                        queue.push_back((entry.path(), depth + 1));
                    }
                }
            }
        }
        if let Some(modified) = modified {
            self.totals
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    dir.to_path_buf(),
                    CachedTotals {
                        modified,
                        at: Instant::now(),
                        totals,
                    },
                );
        }
        Some(totals)
    }

    /// Whether a file of one of `kinds` lies in `dir` or below it, within the limits and before
    /// `deadline`. Symlinked folders are not followed (a directory entry's own type says
    /// "symlink"), which also rules out loops.
    pub fn media_below(&self, dir: &Path, kinds: MediaKinds, deadline: Instant) -> Media {
        if !scan_allowed(dir) {
            return Media::Unknown;
        }
        let modified = std::fs::metadata(dir).and_then(|m| m.modified()).ok();
        if let Some(modified) = modified
            && let Some(hit) = self.cached(dir, modified, kinds)
        {
            return hit;
        }
        self.searches.fetch_add(1, Ordering::Relaxed);
        let seen = self.search(dir, kinds, deadline, false);
        let answer = seen.answer;
        self.remember(dir, modified, seen);
        answer
    }

    fn remember(&self, dir: &Path, modified: Option<SystemTime>, seen: Seen) {
        if let Some(modified) = modified
            && (seen.complete || !seen.found.is_empty())
        {
            self.cache.lock().unwrap_or_else(|e| e.into_inner()).insert(
                dir.to_path_buf(),
                Cached {
                    modified,
                    at: Instant::now(),
                    found: seen.found,
                    complete: seen.complete,
                    videos: seen.videos,
                    photos: seen.photos,
                    audio: seen.audio,
                },
            );
        }
    }

    /// Which kinds lie in `dir` or below it, and how many of each, reading the whole subtree
    /// within the limits and before `deadline` (an early-out search would not know the other
    /// kind). A bound that runs out gives a partial answer (`complete` false), which callers
    /// treat as unknown. Cached like [`Scanner::media_below`].
    pub fn census_below(&self, dir: &Path, deadline: Instant) -> Below {
        if !scan_allowed(dir) {
            return Below::default();
        }
        let modified = std::fs::metadata(dir).and_then(|m| m.modified()).ok();
        if let Some(modified) = modified
            && let Some(hit) = self.cached_census(dir, modified)
        {
            return hit;
        }
        self.searches.fetch_add(1, Ordering::Relaxed);
        let seen = self.search(dir, MediaKinds::NONE, deadline, false);
        let below = Below {
            kinds: seen.found,
            videos: seen.videos,
            photos: seen.photos,
            audio: seen.audio,
            complete: seen.complete,
        };
        self.remember(dir, modified, seen);
        below
    }

    /// Which kinds lie in `dir` or below it, for a page that only needs to know which chips to
    /// offer: the search stops as soon as videos, photos and audio are all found, and says so as
    /// complete (nothing more can be learned about the chips). Otherwise the answer is that of
    /// [`Scanner::census_below`].
    pub fn kinds_below(&self, dir: &Path, deadline: Instant) -> (MediaKinds, bool) {
        if !scan_allowed(dir) {
            return (MediaKinds::NONE, false);
        }
        let modified = std::fs::metadata(dir).and_then(|m| m.modified()).ok();
        if let Some(modified) = modified
            && let Some((found, complete)) = self.cached_kinds(dir, modified)
        {
            return (found, complete);
        }
        self.searches.fetch_add(1, Ordering::Relaxed);
        let seen = self.search(dir, MediaKinds::NONE, deadline, true);
        let answer = (
            seen.found,
            seen.complete || seen.found == MediaKinds::EVERYTHING,
        );
        self.remember(dir, modified, seen);
        answer
    }

    /// What a fresh answer says of the kinds: all of them, or everything there is.
    fn cached_kinds(&self, dir: &Path, modified: SystemTime) -> Option<(MediaKinds, bool)> {
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let c = cache.get(dir)?;
        if c.modified != modified || c.at.elapsed() >= self.limits.ttl {
            return None;
        }
        (c.complete || c.found == MediaKinds::EVERYTHING).then_some((c.found, true))
    }

    fn cached_census(&self, dir: &Path, modified: SystemTime) -> Option<Below> {
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let c = cache.get(dir)?;
        if c.modified != modified || c.at.elapsed() >= self.limits.ttl || !c.complete {
            return None;
        }
        Some(Below {
            kinds: c.found,
            videos: c.videos,
            photos: c.photos,
            audio: c.audio,
            complete: true,
        })
    }

    fn cached(&self, dir: &Path, modified: SystemTime, kinds: MediaKinds) -> Option<Media> {
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let c = cache.get(dir)?;
        if c.modified != modified || c.at.elapsed() >= self.limits.ttl {
            return None;
        }
        if c.found.overlaps(kinds) {
            Some(Media::Yes)
        } else if c.complete {
            Some(Media::No)
        } else {
            None
        }
    }

    /// How many searches went to the disk (the rest were answered from memory).
    #[cfg(test)]
    pub fn searches(&self) -> usize {
        self.searches.load(Ordering::Relaxed)
    }

    /// Breadth first, so the shallow media is found first; stops at the first file of `kinds`
    /// (with `kinds` empty it reads the whole subtree and counts). Gives the answer, every kind
    /// seen on the way, and whether the whole subtree was seen.
    fn search(&self, root: &Path, kinds: MediaKinds, deadline: Instant, early: bool) -> Seen {
        let started = Instant::now();
        let mut deadline = deadline.min(started + self.limits.time);
        let mut first_read = true;
        let mut queue = VecDeque::from([(root.to_path_buf(), 0usize)]);
        let mut read = 0usize;
        let mut seen = Seen {
            answer: Media::No,
            found: MediaKinds::NONE,
            complete: true,
            videos: 0,
            photos: 0,
            audio: 0,
        };
        let mut unexplored = false;
        while let Some((dir, depth)) = queue.pop_front() {
            if Instant::now() >= deadline {
                return Seen {
                    answer: Media::Unknown,
                    complete: false,
                    ..seen
                };
            }
            let reading = Instant::now();
            let read_before = read;
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.filter_map(|e| e.ok()) {
                read += 1;
                // A folder on a slow disk can take longer than all of the time by itself.
                let late = read.is_multiple_of(ENTRIES_PER_LOOK) && Instant::now() >= deadline;
                if read > self.limits.entries || late {
                    return Seen {
                        answer: Media::Unknown,
                        complete: false,
                        ..seen
                    };
                }
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_file() {
                    // Audio is a scope of its own (D-083): a folder of songs is a folder with
                    // media only for a search that asks for audio (a folder page's tiles), and
                    // a folder without media for the others (the sidebar, the photos scope).
                    if let Some(k) = MediaKind::of(&entry.path()) {
                        seen.found = seen.found.union(MediaKinds::of(k));
                        match k {
                            MediaKind::Video => seen.videos += 1,
                            MediaKind::Image => seen.photos += 1,
                            MediaKind::Audio => seen.audio += 1,
                            #[cfg(test)]
                            MediaKind::Probe => {}
                        }
                        if kinds.overlaps(seen.found)
                            || (early && seen.found == MediaKinds::EVERYTHING)
                        {
                            return Seen {
                                answer: Media::Yes,
                                complete: false,
                                ..seen
                            };
                        }
                    }
                } else if kind.is_dir() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with('.') || is_system_folder(&name) {
                        continue;
                    }
                    if depth >= self.limits.depth {
                        unexplored = true;
                    } else {
                        queue.push_back((entry.path(), depth + 1));
                    }
                }
            }
            // How long the first folder took to read, for a folder of a usual size, says how
            // slow the machine or the disk is; a slow one is given less time to go on looking.
            if std::mem::take(&mut first_read) {
                let entries = (read - read_before).max(USUAL_FOLDER);
                let usual = reading
                    .elapsed()
                    .mul_f64(USUAL_FOLDER as f64 / entries as f64);
                deadline =
                    deadline.min(started + crate::budget::census_time(self.limits.time, usual));
            }
        }
        if unexplored {
            Seen {
                answer: Media::Unknown,
                complete: false,
                ..seen
            }
        } else {
            seen
        }
    }

    /// The readable, non-hidden subfolders of `dir` that are worth showing: not system
    /// folders, and holding media as far as is known (or nothing at all).
    pub fn visible_subfolders(
        &self,
        dir: &Path,
        kinds: MediaKinds,
        deadline: Instant,
    ) -> Vec<PathBuf> {
        subfolders_by_name(dir)
            .into_iter()
            .filter(|p| self.worth_showing(p, kinds, deadline))
            .collect()
    }

    /// Whether `dir` holds media as far as is known. A folder with nothing in it yet (one just
    /// made) is shown too: it is where the next files are going.
    pub fn worth_showing(&self, dir: &Path, kinds: MediaKinds, deadline: Instant) -> bool {
        Instant::now() >= deadline
            || self.media_below(dir, kinds, deadline).shown()
            || is_empty_dir(dir)
    }

    /// How many of `dir`'s subfolders a page showing only `kinds` leaves out although they hold
    /// media of another kind, songs included (a folder with nothing at all, or one not yet
    /// known, does not count). Zero when `kinds` is everything.
    pub fn hidden_by_kinds(&self, dir: &Path, kinds: MediaKinds, deadline: Instant) -> usize {
        if kinds == MediaKinds::EVERYTHING || kinds.is_empty() {
            return 0;
        }
        subfolders_by_name(dir)
            .into_iter()
            .take_while(|_| Instant::now() < deadline)
            .filter(|p| {
                self.media_below(p, kinds, deadline) == Media::No
                    && self.media_below(p, MediaKinds::EVERYTHING, deadline) == Media::Yes
            })
            .count()
    }

    /// Follows `head` down while a folder has no media of its own and exactly one folder to
    /// show. `head` itself is taken as shown. When time runs out on the way, the answer is what
    /// is known by then: the chain is not `known`, so its folder can be looked into later.
    pub fn chain(&self, head: &Path, kinds: MediaKinds, deadline: Instant) -> Chain {
        let mut names = vec![file_name(head)];
        let mut current = head.to_path_buf();
        loop {
            if Instant::now() >= deadline {
                return Chain::unread(head);
            }
            let subs = self.visible_subfolders(&current, kinds, deadline);
            if subs.len() != 1 || names.len() >= MAX_CHAIN || has_direct_media(&current, kinds) {
                return Chain {
                    head: head.to_path_buf(),
                    folders: subs.len(),
                    deepest: current,
                    names,
                    known: true,
                };
            }
            current = subs.into_iter().next().unwrap_or_default();
            names.push(file_name(&current));
        }
    }
}

/// A file of one of `kinds` lies directly in `dir`.
fn has_direct_media(dir: &Path, kinds: MediaKinds) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .filter_map(|e| e.ok())
            .any(|e| e.file_type().is_ok_and(|t| t.is_file()) && is_media_file(&e.path(), kinds))
    })
}

/// Columns a character takes: two for the wide scripts (Japanese and so on).
fn width(c: char) -> usize {
    if c as u32 >= 0x2E80 { 2 } else { 1 }
}

fn text_width(s: &str) -> usize {
    s.chars().map(width).sum()
}

/// `s` cut in the middle with "…" to fit `max` columns.
fn middle(s: &str, max: usize) -> String {
    if text_width(s) <= max {
        return s.to_owned();
    }
    let budget = max.saturating_sub(1);
    let (mut head, mut tail) = (String::new(), Vec::new());
    let mut used = 0;
    let mut front = s.chars();
    let mut back = s.chars().rev();
    while let Some(c) = front.next().filter(|c| used + width(*c) <= budget) {
        used += width(c);
        head.push(c);
        let Some(c) = back.next().filter(|c| used + width(*c) <= budget) else {
            break;
        };
        used += width(c);
        tail.push(c);
    }
    tail.reverse();
    format!("{head}…{}", tail.into_iter().collect::<String>())
}

/// `A / B / C` fitted to `max` columns: long names are cut in the middle first, and when that
/// is not enough the steps in between give way to "…" (the first and the last stay).
pub fn compact_label(names: &[String], max: usize) -> String {
    const SEP: &str = " / ";
    let full = names.join(SEP);
    if names.len() < 2 || text_width(&full) <= max {
        return middle(&full, max);
    }
    let n = names.len();
    let share = max.saturating_sub(SEP.len() * (n - 1)) / n;
    if share >= 6 {
        let cut: Vec<String> = names.iter().map(|s| middle(s, share)).collect();
        let joined = cut.join(SEP);
        if text_width(&joined) <= max {
            return joined;
        }
    }
    // The last folder is what the entry leads to, so it gets the larger part.
    let dots = if n > 2 { 2 * SEP.len() + 1 } else { SEP.len() };
    let room = max.saturating_sub(dots);
    let last = (room * 3).div_ceil(5);
    let mut parts = vec![middle(&names[0], room - last)];
    if n > 2 {
        parts.push("…".to_owned());
    }
    parts.push(middle(&names[n - 1], last));
    parts.join(SEP)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const V: MediaKinds = MediaKinds::VIDEO;

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
    }

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    /// The AVCHD layout of a camcorder card, plus a few other shapes.
    fn card() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        touch(&r.join("PRIVATE/AVCHD/BDMV/STREAM/00001.mp4"));
        for d in ["CLIPINF", "PLAYLIST", "BACKUP", "AVCHDTN"] {
            touch(&r.join("PRIVATE/AVCHD/BDMV").join(d).join("00001.CPI"));
        }
        touch(&r.join("DCIM/100MSDCF/a.mp4"));
        touch(&r.join("DCIM/100MSDCF/photo.jpg"));
        fs::create_dir_all(r.join("empty")).unwrap();
        touch(&r.join("texts/notes.txt"));
        touch(&r.join("deep/a/b/c/d/e/f.mp4"));
        touch(&r.join("mixed/one/x.mp4"));
        touch(&r.join("mixed/two/y.mp4"));
        tmp
    }

    #[test]
    fn folders_without_media_are_hidden_except_empty_ones_and_chains_are_compacted() {
        let tmp = card();
        let entries = page_entries(tmp.path(), true, V, far());
        let labels: Vec<String> = entries.iter().map(|c| c.names.join(" / ")).collect();
        assert_eq!(
            labels,
            [
                "DCIM / 100MSDCF",
                "deep / a / b / c / d / e",
                // Nothing in it at all: a folder just made, where files are going next.
                "empty",
                "mixed",
                "PRIVATE / AVCHD / BDMV / STREAM",
            ]
        );
        let avchd = &entries[4];
        assert_eq!(avchd.head, tmp.path().join("PRIVATE"));
        assert_eq!(avchd.deepest, tmp.path().join("PRIVATE/AVCHD/BDMV/STREAM"));
        assert_eq!(avchd.folders, 0);
        // "mixed" has two branches, so the chain stops there and it shows two folders.
        assert_eq!(entries[3].deepest, tmp.path().join("mixed"));
        assert_eq!(entries[3].folders, 2);
    }

    #[test]
    fn the_kinds_of_a_page_are_known_as_soon_as_both_are_found() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        // Both kinds in the first folder read, and a deep tree that would take long to finish.
        touch(&r.join("a.jpg"));
        touch(&r.join("b.mp4"));
        for i in 0..40 {
            touch(&r.join(format!("d{i}/x/y/z.txt")));
        }
        let scanner = Scanner::new(Limits::default());
        let (kinds, complete) = scanner.kinds_below(r, far());
        assert_eq!(kinds, MediaKinds::ALL_VISUAL);
        assert!(complete, "both kinds: nothing more to learn");
        // The early stop is not mistaken for a full census (the counts would be partial).
        let census = scanner.census_below(r, far());
        assert!(census.complete);
        assert_eq!((census.videos, census.photos), (1, 1));
        // One kind only: the whole tree is read to be sure of the other.
        let one = tempfile::tempdir().unwrap();
        touch(&one.path().join("a/b/v.mp4"));
        let scanner = Scanner::new(Limits::default());
        assert_eq!(
            scanner.kinds_below(one.path(), far()),
            (MediaKinds::VIDEO, true)
        );
        let deep = Scanner::new(Limits {
            depth: 1,
            ..Limits::default()
        });
        assert_eq!(
            deep.kinds_below(one.path(), far()),
            (MediaKinds::NONE, false)
        );
    }

    #[test]
    fn folders_the_kind_chip_hides_are_counted() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        touch(&r.join("input/a.jpg"));
        touch(&r.join("output/v.mp4"));
        touch(&r.join("clips/v.mp4"));
        touch(&r.join("both/v.mp4"));
        touch(&r.join("both/p.jpg"));
        touch(&r.join("empty/notes.txt"));
        let scanner = Scanner::new(Limits::default());
        let hidden = |kinds| scanner.hidden_by_kinds(r, kinds, far());
        // Photos only: the two folders of videos only are out of sight, the mixed one is not.
        assert_eq!(hidden(MediaKinds::IMAGE), 2);
        assert_eq!(hidden(MediaKinds::VIDEO), 1);
        // Everything shows everything, and a folder without media was never a tile.
        assert_eq!(hidden(MediaKinds::ALL_VISUAL), 0);
        // A folder not yet looked at is shown, so it is not counted as hidden.
        let fresh = Scanner::new(Limits::default());
        assert_eq!(
            fresh.hidden_by_kinds(r, MediaKinds::IMAGE, Instant::now()),
            0
        );
    }

    #[test]
    fn a_census_counts_both_kinds_below_a_folder_and_is_cached() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        touch(&r.join("input/a.jpg"));
        touch(&r.join("input/b.jpg"));
        touch(&r.join("output/2024/x.mp4"));
        touch(&r.join("output/2024/y.mp4"));
        touch(&r.join("output/2024/z.mp4"));
        touch(&r.join("output/notes.txt"));
        touch(&r.join(".hidden/h.mp4"));
        let scanner = Scanner::new(Limits::default());
        let root = scanner.census_below(r, far());
        assert!(root.complete);
        assert_eq!(root.kinds, MediaKinds::ALL_VISUAL);
        assert_eq!((root.videos, root.photos), (3, 2));
        let output = scanner.census_below(&r.join("output"), far());
        assert_eq!(output.kinds, MediaKinds::VIDEO);
        assert_eq!((output.videos, output.photos), (3, 0));
        let before = scanner.searches();
        assert_eq!(scanner.census_below(r, far()), root);
        assert_eq!(scanner.searches(), before, "answered from memory");
        // The early-out search of one kind does not poison the census with partial counts.
        let fresh = Scanner::new(Limits::default());
        assert_eq!(fresh.media_below(r, V, far()), Media::Yes);
        let full = fresh.census_below(r, far());
        assert!(full.complete);
        assert_eq!((full.videos, full.photos), (3, 2));
    }

    #[test]
    fn a_census_that_runs_out_of_bounds_is_partial_and_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        touch(&r.join("a/b/c/deep.mp4"));
        touch(&r.join("top.jpg"));
        let shallow = Scanner::new(Limits {
            depth: 1,
            ..Limits::default()
        });
        let c = shallow.census_below(r, far());
        assert!(!c.complete, "the video lies below the depth limit");
        assert_eq!(c.kinds, MediaKinds::IMAGE);
        let few = Scanner::new(Limits {
            entries: 1,
            ..Limits::default()
        });
        assert!(!few.census_below(r, far()).complete);
        // Out of time before a single folder was read: nothing is claimed.
        let late = Scanner::new(Limits::default()).census_below(r, Instant::now());
        assert!(!late.complete && late.kinds.is_empty());
        // A partial answer is not reused as a complete one.
        assert!(!shallow.census_below(r, far()).complete);
    }

    #[test]
    fn a_folder_with_media_of_its_own_ends_the_chain() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("a/b/x.mp4"));
        touch(&tmp.path().join("a/b/c/y.mp4"));
        let chain = Scanner::new(Limits::default()).chain(&tmp.path().join("a"), V, far());
        assert_eq!(chain.deepest, tmp.path().join("a/b"));
        assert_eq!(chain.names, ["a", "b"]);
        assert_eq!(chain.folders, 1);
    }

    #[test]
    fn with_the_setting_off_every_folder_is_listed_as_it_is() {
        let tmp = card();
        let entries = page_entries(tmp.path(), false, V, far());
        let labels: Vec<_> = entries.iter().map(|c| c.names.join("/")).collect();
        assert_eq!(
            labels,
            ["DCIM", "deep", "empty", "mixed", "PRIVATE", "texts"]
        );
        assert!(entries.iter().all(|c| c.head == c.deepest));
        let nodes = tree_nodes(tmp.path(), false, V, far());
        assert_eq!(nodes.len(), 6);
        assert!(nodes.iter().all(|n| n.visible && n.head == n.path));
        // A leaf has no chevron; only `empty` and `texts` have no folders.
        let leaves: Vec<_> = nodes
            .iter()
            .filter(|n| !n.has_children)
            .map(|n| n.names[0].as_str())
            .collect();
        assert_eq!(leaves, ["empty", "texts"]);
    }

    #[test]
    fn tree_nodes_flag_the_empty_ones_and_lead_chains_to_their_end() {
        let tmp = card();
        let nodes = tree_nodes(tmp.path(), true, V, far());
        let hidden: Vec<_> = nodes
            .iter()
            .filter(|n| !n.visible)
            .map(|n| n.names[0].as_str())
            .collect();
        assert_eq!(hidden, ["empty", "texts"]);
        let private = nodes.iter().find(|n| n.head.ends_with("PRIVATE")).unwrap();
        assert!(private.path.ends_with("PRIVATE/AVCHD/BDMV/STREAM"));
        assert!(!private.has_children);
        let mixed = nodes.iter().find(|n| n.head.ends_with("mixed")).unwrap();
        assert!(mixed.has_children);
    }

    #[test]
    fn system_and_dot_folders_never_count() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        touch(&r.join("$RECYCLE.BIN/S-1/old.mp4"));
        touch(&r.join("$Recycle.Bin/old.mp4"));
        touch(&r.join("@eaDir/thumb.mp4"));
        touch(&r.join(".hidden/x.mp4"));
        touch(&r.join("plain/lost+found/x.mp4"));
        let s = Scanner::new(Limits::default());
        assert_eq!(s.media_below(r, V, far()), Media::No);
        assert_eq!(s.media_below(&r.join("plain"), V, far()), Media::No);
        assert!(page_entries(r, true, V, far()).is_empty());
        touch(&r.join("plain/real.mp4"));
        s.forget_all();
        assert_eq!(s.media_below(r, V, far()), Media::Yes);
    }

    #[test]
    fn the_depth_limit_answers_unknown_and_shows_the_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let s = Scanner::new(Limits {
            depth: 3,
            ..Limits::default()
        });
        touch(&tmp.path().join("a/b/c/d/e/x.mp4"));
        // The media lies deeper than the limit: unknown, so shown.
        let a = tmp.path().join("a");
        assert_eq!(s.media_below(&a, V, far()), Media::Unknown);
        assert!(s.media_below(&a, V, far()).shown());
        // Within the limit and empty all the way down: a certain no.
        fs::create_dir_all(tmp.path().join("z/y")).unwrap();
        assert_eq!(s.media_below(&tmp.path().join("z"), V, far()), Media::No);
    }

    #[test]
    fn the_entry_budget_answers_unknown() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..30 {
            touch(&tmp.path().join(format!("f{i}.txt")));
        }
        let s = Scanner::new(Limits {
            entries: 10,
            ..Limits::default()
        });
        assert_eq!(s.media_below(tmp.path(), V, far()), Media::Unknown);
        let s = Scanner::new(Limits::default());
        assert_eq!(s.media_below(tmp.path(), V, far()), Media::No);
    }

    #[test]
    fn a_spent_deadline_answers_unknown_and_is_not_remembered() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("a")).unwrap();
        let s = Scanner::new(Limits::default());
        assert_eq!(s.media_below(tmp.path(), V, Instant::now()), Media::Unknown);
        assert_eq!(s.media_below(tmp.path(), V, far()), Media::No);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_folders_are_not_followed_so_loops_end() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        fs::create_dir_all(r.join("a/b")).unwrap();
        std::os::unix::fs::symlink(r, r.join("a/b/loop")).unwrap();
        std::os::unix::fs::symlink(r.join("a"), r.join("a/self")).unwrap();
        let s = Scanner::new(Limits::default());
        assert_eq!(s.media_below(r, V, far()), Media::No);
        // Media only reachable through a link does not count either.
        let other = tempfile::tempdir().unwrap();
        touch(&other.path().join("v.mp4"));
        std::os::unix::fs::symlink(other.path(), r.join("a/link")).unwrap();
        s.forget_all();
        assert_eq!(s.media_below(r, V, far()), Media::No);
    }

    #[test]
    fn answers_are_cached_until_the_folder_changes_or_they_are_forgotten() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        fs::create_dir_all(r.join("a/sub")).unwrap();
        let a = r.join("a");
        let s = Scanner::new(Limits::default());
        assert_eq!(s.media_below(&a, V, far()), Media::No);
        // The folder itself changed: asked again.
        std::thread::sleep(Duration::from_millis(30));
        touch(&a.join("x.mp4"));
        assert_eq!(s.media_below(&a, V, far()), Media::Yes);
        fs::remove_file(a.join("x.mp4")).unwrap();
        s.forget_all();
        assert_eq!(s.media_below(r, V, far()), Media::No);
        // A change deeper down leaves the folders above it alone: the old answer stands
        // until it is forgotten (or expires).
        std::thread::sleep(Duration::from_millis(30));
        touch(&a.join("sub/y.mp4"));
        assert_eq!(s.media_below(r, V, far()), Media::No);
        s.forget_all();
        assert_eq!(s.media_below(r, V, far()), Media::Yes);
    }

    #[test]
    fn totals_add_up_the_videos_of_nested_folders_and_follow_the_cache_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        fs::create_dir_all(r.join("show/s1/deep")).unwrap();
        fs::write(r.join("show/a.mp4"), vec![0u8; 100]).unwrap();
        fs::write(r.join("show/s1/b.mkv"), vec![0u8; 250]).unwrap();
        fs::write(r.join("show/s1/deep/c.mp4"), vec![0u8; 1000]).unwrap();
        fs::write(r.join("show/s1/photo.jpg"), vec![0u8; 5000]).unwrap();
        fs::write(r.join("show/notes.txt"), b"hello").unwrap();
        fs::create_dir_all(r.join("show/.hidden")).unwrap();
        fs::write(r.join("show/.hidden/z.mp4"), vec![0u8; 77]).unwrap();
        let show = r.join("show");
        let lens = |p: &Path| match p.file_name().unwrap().to_str().unwrap() {
            "a.mp4" => Some(60.0),
            "b.mkv" => Some(3600.0),
            _ => None,
        };
        let never = || false;
        let s = Scanner::new(Limits::default());
        let t = s.totals_below(&show, &mut |p| lens(p), &never).unwrap();
        assert_eq!(t.videos, 3);
        assert_eq!(t.bytes, 1350);
        assert_eq!(t.seconds, 3660.0);
        assert_eq!(t.unknown, 1);
        // The count agrees with the census.
        assert_eq!(s.census_below(&show, far()).videos, t.videos);
        // A sub-subfolder alone.
        let deep = s
            .totals_below(&show.join("s1"), &mut |p| lens(p), &never)
            .unwrap();
        assert_eq!((deep.videos, deep.bytes), (2, 1250));
        // Kept: a new video deep down is not seen until the answer is forgotten...
        assert_eq!(s.cached_totals(&show), Some(t));
        fs::write(r.join("show/s1/deep/d.mp4"), vec![0u8; 10]).unwrap();
        let again = s.totals_below(&show, &mut |p| lens(p), &never).unwrap();
        assert_eq!(again.videos, 3);
        // ... and forgetting below the page's folder drops it.
        s.forget_under(&show);
        assert_eq!(s.cached_totals(&show), None);
        let fresh = s.totals_below(&show, &mut |p| lens(p), &never).unwrap();
        assert_eq!((fresh.videos, fresh.bytes), (4, 1360));
        s.forget_all();
        assert_eq!(s.cached_totals(&show), None);
        // A walk that is cancelled gives nothing and keeps nothing.
        assert_eq!(s.totals_below(&show, &mut |p| lens(p), &|| true), None);
        assert_eq!(s.cached_totals(&show), None);
        // Expired answers are asked again.
        let short = Scanner::new(Limits {
            ttl: Duration::ZERO,
            ..Limits::default()
        });
        short.totals_below(&show, &mut |p| lens(p), &never).unwrap();
        assert_eq!(short.cached_totals(&show), None);
    }

    #[test]
    fn expired_answers_are_asked_again() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("a")).unwrap();
        let s = Scanner::new(Limits {
            ttl: Duration::ZERO,
            ..Limits::default()
        });
        assert_eq!(s.media_below(tmp.path(), V, far()), Media::No);
        touch(&tmp.path().join("a/x.mp4"));
        assert_eq!(s.media_below(tmp.path(), V, far()), Media::Yes);
    }

    #[test]
    fn a_folder_is_judged_by_the_kinds_asked_for() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        touch(&r.join("only-probe/x/a.probe"));
        touch(&r.join("only-video/a.mp4"));
        let p = MediaKinds::of(MediaKind::Probe);
        let s = Scanner::new(Limits::default());
        let only_probe = r.join("only-probe");
        // Under video the folder holds nothing; under the other kind it does.
        assert_eq!(s.media_below(&only_probe, V, far()), Media::No);
        let searches = s.searches();
        assert_eq!(s.media_below(&only_probe, p, far()), Media::Yes);
        assert_eq!(s.media_below(&only_probe, V.union(p), far()), Media::Yes);
        assert_eq!(s.media_below(&only_probe, V, far()), Media::No);
        // One search told about every kind: the other views need no new one.
        assert_eq!(s.searches(), searches);
        assert_eq!(s.media_below(&r.join("only-video"), p, far()), Media::No);
        assert_eq!(s.media_below(&r.join("only-video"), V, far()), Media::Yes);
        let names = |kinds| {
            page_entries(r, true, kinds, far())
                .iter()
                .map(|c| c.names.join("/"))
                .collect::<Vec<_>>()
        };
        assert_eq!(names(V), ["only-video"]);
        assert_eq!(names(p), ["only-probe/x"]);
        assert_eq!(names(V.union(p)), ["only-probe/x", "only-video"]);
        assert!(is_media_file(&only_probe.join("x/a.probe"), p));
        assert!(!is_media_file(&only_probe.join("x/a.probe"), V));
    }

    #[test]
    fn songs_change_nothing_for_the_visual_scopes() {
        // The same card with music and podcasts put in (D-083): for a search of videos or
        // photos a folder of songs only is a folder without media, and songs beside videos and
        // photos count for nothing. A search that asks for audio finds them.
        let plain = card();
        let with = card();
        let w = with.path();
        touch(&w.join("music/album/01 song.mp3"));
        touch(&w.join("music/album/02 song.FLAC"));
        touch(&w.join("music/talk/episode.m4b"));
        touch(&w.join("DCIM/100MSDCF/memo.m4a"));
        touch(&w.join("mixed/one/voice.ogg"));
        touch(&w.join("mixed/three/only.opus"));
        touch(&w.join("song.wav"));
        let shape = |root: &Path, kinds| {
            page_entries(root, true, kinds, far())
                .iter()
                .map(|c| (c.names.join("/"), c.folders))
                .collect::<Vec<_>>()
        };
        for kinds in [MediaKinds::VIDEO, MediaKinds::IMAGE, MediaKinds::ALL_VISUAL] {
            assert_eq!(shape(plain.path(), kinds), shape(w, kinds), "{kinds:?}");
            let (p, s) = (
                Scanner::new(Limits::default()),
                Scanner::new(Limits::default()),
            );
            for sub in ["", "music", "music/album", "DCIM", "mixed", "mixed/three"] {
                assert_eq!(
                    p.media_below(&plain.path().join(sub), kinds, far()),
                    s.media_below(&w.join(sub), kinds, far()),
                    "{sub} {kinds:?}"
                );
            }
        }
        let (p, s) = (
            Scanner::new(Limits::default()),
            Scanner::new(Limits::default()),
        );
        let (plain_census, with_census) = (
            p.census_below(plain.path(), far()),
            s.census_below(w, far()),
        );
        assert_eq!(
            (plain_census.videos, plain_census.photos, plain_census.kinds),
            (
                with_census.videos,
                with_census.photos,
                with_census.kinds.visual()
            )
        );
        assert_eq!((plain_census.audio, with_census.audio), (0, 7));
        assert_eq!(
            s.kinds_below(&w.join("music"), far()),
            (MediaKinds::AUDIO, true)
        );
        // A folder page's tiles, which ask for audio too, list the folders of songs.
        let every = MediaKinds::ALL_VISUAL.union(MediaKinds::AUDIO);
        let tiles = shape(w, every);
        assert!(tiles.iter().any(|(n, _)| n == "music"), "{tiles:?}");
        assert_eq!(
            Scanner::new(Limits::default()).media_below(&w.join("music/talk"), every, far()),
            Media::Yes
        );
        // All three kinds end the search early, and the answer is complete.
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("a.jpg"));
        touch(&tmp.path().join("b.mp4"));
        touch(&tmp.path().join("c.mp3"));
        let scanner = Scanner::new(Limits::default());
        let (kinds, complete) = scanner.kinds_below(tmp.path(), far());
        assert_eq!((kinds, complete), (MediaKinds::EVERYTHING, true));
        // Videos and photos alone do not: songs a level down are still found.
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("a.jpg"));
        touch(&tmp.path().join("b.mp4"));
        touch(&tmp.path().join("album/c.mp3"));
        let scanner = Scanner::new(Limits::default());
        let (kinds, complete) = scanner.kinds_below(tmp.path(), far());
        assert_eq!((kinds, complete), (MediaKinds::EVERYTHING, true));
        assert_eq!(
            scanner.kinds_below(tmp.path(), far()),
            (MediaKinds::EVERYTHING, true)
        );
    }

    #[test]
    fn folders_that_hold_only_photos_show_in_the_photos_and_all_scopes_only() {
        // A camera card (a chain of single folders down to the photos), a folder of videos, and
        // one with both, as D-111 and D-112 ask the folder pages and the sidebar to judge them.
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        touch(&r.join("DCIM/100CANON/IMG_0001.JPG"));
        touch(&r.join("clips/a.mp4"));
        touch(&r.join("trip/p.heic"));
        touch(&r.join("trip/v.mp4"));
        let s = Scanner::new(Limits::default());
        let (video, photo, both) = (MediaKinds::VIDEO, MediaKinds::IMAGE, MediaKinds::ALL_VISUAL);
        assert_eq!(s.media_below(&r.join("DCIM"), video, far()), Media::No);
        assert_eq!(s.media_below(&r.join("DCIM"), photo, far()), Media::Yes);
        assert_eq!(s.media_below(&r.join("DCIM"), both, far()), Media::Yes);
        let names = |kinds| {
            page_entries(r, true, kinds, far())
                .iter()
                .map(|c| c.names.join("/"))
                .collect::<Vec<_>>()
        };
        // Compaction works per scope: the card folds into one entry where it is shown.
        assert_eq!(names(video), ["clips", "trip"]);
        assert_eq!(names(photo), ["DCIM/100CANON", "trip"]);
        assert_eq!(names(both), ["clips", "DCIM/100CANON", "trip"]);
        // The folder with both is a folder of its own in every scope, so a chain ends there.
        let chain = s.chain(&r.join("DCIM"), photo, far());
        assert_eq!(chain.deepest, r.join("DCIM/100CANON"));
    }

    #[test]
    fn a_folder_with_media_of_another_kind_ends_no_chain_under_video() {
        // `a` holds a photo-like file of its own: under the other kind the chain stops there.
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        touch(&r.join("a/cover.probe"));
        touch(&r.join("a/b/v.mp4"));
        let s = Scanner::new(Limits::default());
        let p = MediaKinds::of(MediaKind::Probe);
        let under_video = s.chain(&r.join("a"), V, far());
        assert_eq!(under_video.deepest, r.join("a/b"));
        let under_all = s.chain(&r.join("a"), V.union(p), far());
        assert_eq!(under_all.deepest, r.join("a"));
    }

    #[test]
    fn labels_are_cut_in_the_middle() {
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            compact_label(&n(&["PRIVATE", "AVCHD", "BDMV", "STREAM"]), 40),
            "PRIVATE / AVCHD / BDMV / STREAM"
        );
        let cut = compact_label(&n(&["PRIVATE", "AVCHD", "BDMV", "STREAM"]), 24);
        assert!(text_width(&cut) <= 24, "{cut}");
        assert!(cut.contains('…'));
        let long = compact_label(
            &n(&[
                "first-folder-of-many",
                "b",
                "c",
                "d",
                "last-folder-with-a-long-name",
            ]),
            30,
        );
        assert!(text_width(&long) <= 30, "{long}");
        assert!(long.starts_with("fir") && long.ends_with("name"), "{long}");
        // A single long name is cut in the middle, too.
        let one = compact_label(&n(&["a-very-long-folder-name-indeed"]), 12);
        assert_eq!(text_width(&one), 12);
        assert!(one.contains('…'));
        // Wide characters count twice.
        let ja = compact_label(&n(&["日本語のフォルダ名です", "子"]), 14);
        assert!(text_width(&ja) <= 14, "{ja}");
    }
}
