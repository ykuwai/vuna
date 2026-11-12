//! Live updates for search and folder pages (D-098): the sidebar folders, and the folder of
//! each window's page, are watched with the OS's own file notifications (inotify on Linux,
//! FSEvents on macOS, ReadDirectoryChangesW on Windows, through the `notify` crate), so a file
//! that appears, is renamed or goes away shows up in a second or two without polling.
//!
//! - `filter` decides which events matter, `coalesce` turns the stream into a few batches and
//!   tells when a file has stopped growing, `plan` picks the folders to watch within a depth
//!   and a budget, and `watcher` is the thread that ties them to the backend. All four are
//!   tested without a window; this file is the process-wide handle (like `volumes`) and the
//!   fan-out to the windows.
//! - One watcher serves every window. It is made when the first folder is wanted and stopped on
//!   exit. Each window says which folders it wants (`set_window`), and the watcher watches the
//!   union.
//! - A settled batch updates the search index in place (`search::apply`), is logged under a
//!   new [`generation`], and every window is ticked. A window compares the generation with the
//!   one it last handled (`App::handle_fs_changes`) and refreshes only what it shows.
//! - When the folders cannot all be watched (more than 4096 folders, or the OS limit
//!   of watches), [`is_complete`] is false: the index ages and is walked again as before, and
//!   the windows recheck on focus and every minute while a page that needs it is open.

mod coalesce;
mod filter;
mod plan;
mod watcher;

pub use plan::Want;
pub use watcher::{Batch, Change, Settings, Watcher};

use crate::folder::canonical;
use crate::sync::MutexExt;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vuna_core::WindowId;

/// Levels watched below a sidebar folder: as many as the search index walks.
const SAVED_DEPTH: usize = crate::search::MAX_DEPTH;
/// Levels watched below the folder of a page: the folder and its subfolders (the tiles count
/// their videos).
const PAGE_DEPTH: usize = 1;
/// Who asked for the folders of the search index itself, besides the windows.
const SEARCH: WindowId = 0;
/// How long [`ensure`] waits for the watches to be in place.
const ENSURE_WAIT: Duration = Duration::from_secs(2);
/// How long [`forget_under`] waits for the watches under a volume to be let go.
const FORGET_WAIT: Duration = Duration::from_millis(500);
/// Batches kept for windows that have not looked yet.
const LOG_BATCHES: usize = 32;
/// More paths than this in one batch are not listed: windows then assume everything changed.
const LOG_PATHS: usize = 512;

#[derive(Default)]
struct Registry {
    watcher: Option<Arc<Watcher>>,
    /// Each window's sidebar folders (canonical), and the search index's.
    saved: BTreeMap<WindowId, Vec<PathBuf>>,
    pages: BTreeMap<WindowId, PathBuf>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    watcher: None,
    saved: BTreeMap::new(),
    pages: BTreeMap::new(),
});

static GENERATION: AtomicU64 = AtomicU64::new(0);
/// The app is closing: nothing starts a watcher again (a late worker may still ask).
static STOPPED: AtomicBool = AtomicBool::new(false);

struct Entry {
    generation: u64,
    /// The search index may have changed.
    index: bool,
    /// The paths that changed; `None` when there were too many (or events were lost).
    paths: Option<Vec<PathBuf>>,
}

static LOG: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

impl Registry {
    /// The request that covers every window, and the watcher to send it to (made if needed).
    fn request(&mut self) -> Option<(Arc<Watcher>, Vec<Want>)> {
        let mut wants: Vec<Want> = self
            .saved
            .values()
            .flatten()
            .map(|root| Want {
                root: root.clone(),
                depth: SAVED_DEPTH,
            })
            .collect();
        wants.extend(self.pages.values().map(|dir| Want {
            root: dir.clone(),
            depth: PAGE_DEPTH,
        }));
        // A diagnostic switch (docs/ja/development-policy.md): no watcher at all, as before D-098.
        if STOPPED.load(Ordering::Acquire)
            || (wants.is_empty() && self.watcher.is_none())
            || std::env::var_os("VUNA_NO_WATCH").is_some()
        {
            return None;
        }
        let watcher = self
            .watcher
            .get_or_insert_with(|| Arc::new(Watcher::start(Settings::default(), on_batch)))
            .clone();
        Some((watcher, plan::normalize(&wants)))
    }
}

/// Window `id` shows these sidebar folders, and (if it shows a folder page) that folder. Call
/// it when either changes, from the UI thread; it returns at once.
pub fn set_window(id: WindowId, saved: &[PathBuf], page: Option<&Path>) {
    let mut reg = REGISTRY.locked();
    reg.saved.insert(id, allowed_roots(saved));
    // A folder page is something the user opened, so its folder may be watched even on a
    // removable volume that is not in the sidebar.
    match page.filter(|dir| crate::volumes::allowed_on_page(dir, saved, Some(dir))) {
        Some(dir) => reg.pages.insert(id, canonical(dir)),
        None => reg.pages.remove(&id),
    };
    let request = reg.request();
    drop(reg);
    if let Some((watcher, wants)) = request {
        watcher.set_wanted(wants, crate::volumes::generation());
    }
}

/// The window is gone.
pub fn forget_window(id: WindowId) {
    let mut reg = REGISTRY.locked();
    let had = reg.saved.remove(&id).is_some() | reg.pages.remove(&id).is_some();
    let request = if had { reg.request() } else { None };
    drop(reg);
    if let Some((watcher, wants)) = request {
        watcher.set_wanted(wants, crate::volumes::generation());
    }
}

/// The search index is about to be walked over `roots`: have them watched first, and wait until
/// they are, so that nothing that happens during the walk is missed. For worker threads.
pub fn ensure(roots: &[PathBuf]) {
    let mut reg = REGISTRY.locked();
    reg.saved.insert(SEARCH, allowed_roots(roots));
    let request = reg.request();
    drop(reg);
    if let Some((watcher, wants)) = request {
        watcher.set_wanted_wait(wants, crate::volumes::generation(), ENSURE_WAIT);
    }
}

/// The sidebar folders that may be watched, canonical. Watching reads and notifies on its own,
/// so it goes through the same rule as every other automatic scan (D-084): a removable volume
/// only when the folder is in the sidebar, and never while it is being ejected.
fn allowed_roots(saved: &[PathBuf]) -> Vec<PathBuf> {
    saved
        .iter()
        .filter(|d| crate::volumes::auto_scan_allowed(d, saved))
        .map(|d| canonical(d))
        .collect()
}

/// A volume is being ejected or was pulled out: every watch under it is let go before this
/// returns (on Windows an open watch makes the eject fail as "in use").
pub fn forget_under(mount: &Path) {
    let watcher = REGISTRY.locked().watcher.clone();
    if let Some(watcher) = watcher {
        watcher.forget_under(mount, FORGET_WAIT);
    }
}

/// The eject failed and the volume is readable again: asks for its folders once more.
pub fn resume() {
    let request = REGISTRY.locked().request();
    if let Some((watcher, wants)) = request {
        watcher.set_wanted(wants, crate::volumes::generation());
    }
}

/// A watcher exists (it is made when the first folder is wanted).
pub fn is_active() -> bool {
    REGISTRY.locked().watcher.is_some()
}

/// Every folder asked for is watched and nothing was cut, so what the watcher reports is
/// everything that happens there. False before anything was asked for.
pub fn is_complete() -> bool {
    let watcher = REGISTRY.locked().watcher.clone();
    watcher.is_some_and(|w| w.is_complete())
}

/// Asks for a [`Change::Rescan`], the slow fallback when [`is_complete`] is false.
pub fn recheck() {
    let watcher = REGISTRY.locked().watcher.clone();
    if let Some(watcher) = watcher {
        watcher.recheck();
    }
}

/// Stops watching (the app is closing).
pub fn shutdown() {
    STOPPED.store(true, Ordering::Release);
    let watcher = {
        let mut reg = REGISTRY.locked();
        reg.saved.clear();
        reg.pages.clear();
        reg.watcher.take()
    };
    if let Some(watcher) = watcher {
        watcher.stop();
    }
}

/// Grows by one for every batch of changes; compare with the value a window handled last.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// What changed after generation `after`, or `None` if nothing did.
pub fn since(after: u64) -> Option<Seen> {
    let latest = generation();
    if latest <= after {
        return None;
    }
    let log = LOG.locked();
    let mut seen = Seen {
        generation: latest,
        index: false,
        paths: Some(Vec::new()),
    };
    // A batch fell out of the log before this window looked: assume everything changed.
    if log.front().is_none_or(|e| e.generation > after + 1) {
        seen.index = true;
        seen.paths = None;
    }
    for e in log.iter().filter(|e| e.generation > after) {
        seen.index |= e.index;
        match (&mut seen.paths, &e.paths) {
            (Some(all), Some(more)) => all.extend(more.iter().cloned()),
            _ => seen.paths = None,
        }
    }
    Some(seen)
}

/// The changes a window has not handled yet.
pub struct Seen {
    pub generation: u64,
    index: bool,
    paths: Option<Vec<PathBuf>>,
}

impl Seen {
    /// The search index changed, so results and suggestions may be out of date.
    pub fn index_changed(&self) -> bool {
        self.index
    }

    /// Something changed in `dir`, below it, or in a folder that holds it.
    pub fn touches(&self, dir: &Path) -> bool {
        match &self.paths {
            None => true,
            Some(paths) => paths
                .iter()
                .any(|p| p.starts_with(dir) || dir.starts_with(p)),
        }
    }
}

/// Runs on the watcher thread for every settled batch.
fn on_batch(batch: Batch) {
    let index = crate::search::apply(&batch.changes);
    // Songs in the sidebar folders are read into the music library (on the scan's thread).
    crate::music::live::changed(&batch.changes);
    let lost = batch.changes.iter().any(|c| matches!(c, Change::Rescan));
    let paths: Vec<PathBuf> = batch
        .changes
        .iter()
        .filter_map(|c| match c {
            Change::Added(p) | Change::Removed(p) | Change::DirAppeared(p) => Some(p.clone()),
            Change::Rescan => None,
        })
        .collect();
    record(index, (!lost).then_some(paths));
}

/// The music scan wrote or dropped the rows of these songs (or of the songs in these folders)
/// after the watcher had reported them: the folder pages that show them read their cards again.
pub fn rows_changed(paths: Vec<PathBuf>) {
    record(false, Some(paths));
}

/// Logs a batch under a new generation and ticks every window. `paths: None`: everything may
/// have changed.
fn record(index: bool, paths: Option<Vec<PathBuf>>) {
    let paths = paths.filter(|p| p.len() <= LOG_PATHS);
    {
        let mut log = LOG.locked();
        let generation = GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
        log.push_back(Entry {
            generation,
            index,
            paths,
        });
        while log.len() > LOG_BATCHES {
            log.pop_front();
        }
    }
    let _ = slint::invoke_from_event_loop(|| {
        crate::windows::each_ui(|ui| ui.invoke_sync_tick());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_touched_by_changes_in_or_around_its_folder() {
        let seen = Seen {
            generation: 1,
            index: false,
            paths: Some(vec![
                PathBuf::from("/v/Show/ep1.mp4"),
                PathBuf::from("/v/Old"),
            ]),
        };
        assert!(seen.touches(Path::new("/v/Show")));
        assert!(seen.touches(Path::new("/v")));
        // A folder that was renamed or removed above the page.
        assert!(seen.touches(Path::new("/v/Old/Season 1")));
        assert!(!seen.touches(Path::new("/v/Other")));
        assert!(!seen.index_changed());
        // Too many changes to list, or events lost: everything is assumed to have changed.
        let lost = Seen {
            generation: 2,
            index: true,
            paths: None,
        };
        assert!(lost.touches(Path::new("/anywhere")));
        assert!(lost.index_changed());
    }

    #[test]
    fn what_a_window_has_not_seen_is_merged_from_the_log() {
        let before = generation();
        let record = |path: &str, index: bool| {
            let mut log = LOG.locked();
            let g = GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
            log.push_back(Entry {
                generation: g,
                index,
                paths: Some(vec![PathBuf::from(path)]),
            });
        };
        record("/m/a.mp4", false);
        record("/m/b.mp4", true);
        let seen = since(before).unwrap();
        assert!(seen.index_changed());
        assert!(seen.touches(Path::new("/m")));
        assert!(since(seen.generation).is_none());
    }
}
