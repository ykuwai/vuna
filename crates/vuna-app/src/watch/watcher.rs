//! The watcher: the OS's file notifications for a set of folders, turned into batches of
//! changes (see the module docs in `watch.rs`).
//!
//! One thread owns the `notify` backend and all the state. It sleeps until a message arrives,
//! or, only while paths are waiting to settle, until the next deadline; nothing else ever wakes
//! it.

use super::coalesce::{Debouncer, Growing, Growth};
use super::filter::{self, Hint, Verdict};
use super::plan::{self, Want};
use notify::{ErrorKind, RecommendedWatcher, RecursiveMode, Watcher as _, WatcherKind};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Most folders watched at once on backends that watch folder by folder (inotify). The kernel's
/// own limit (`fs.inotify.max_user_watches`) is often 8192 and is shared with every other
/// program of the user, so vuna takes at most half of that.
pub const MAX_WATCHES: usize = 4096;

/// What changed, found out by looking at the path after the events had settled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A media file is complete at this path.
    Added(PathBuf),
    /// Nothing is at this path any more: a file, or a folder with everything inside it.
    Removed(PathBuf),
    /// A folder is at this path that was not there before (created, or moved in): what is in it
    /// has not been seen.
    DirAppeared(PathBuf),
    /// Events were lost. Everything known about the watched folders may be out of date.
    Rescan,
}

/// The changes of one settled burst of events.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Batch {
    pub changes: Vec<Change>,
}

/// How the watcher decides, and how patient it is.
#[derive(Clone)]
pub struct Settings {
    /// Whether a name is one that is listed (by name alone, no file access).
    pub is_media: fn(&Path) -> bool,
    /// Whether a file that is there is one that is listed (may read the file's head).
    pub is_media_file: fn(&Path) -> bool,
    /// False for a folder that must not be read or watched (a volume being ejected).
    pub allowed: fn(&Path) -> bool,
    pub budget: usize,
    /// Events are handed over once this long has passed without another one.
    pub quiet: Duration,
    /// ... or this long after the first one, if they never stop.
    pub max_wait: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            // Songs too: a folder page lists them, and follows them coming and going.
            is_media: |p| crate::folder::is_media_file(p, crate::folder::MediaKinds::EVERYTHING),
            is_media_file: |p| {
                crate::folder::is_media_file(p, crate::folder::MediaKinds::EVERYTHING)
            },
            allowed: |p| !crate::volumes::is_released(p),
            // `VUNA_WATCH_BUDGET` lets a test make the folder budget run out on a small tree.
            budget: std::env::var("VUNA_WATCH_BUDGET")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(MAX_WATCHES),
            quiet: Duration::from_millis(300),
            max_wait: Duration::from_secs(2),
        }
    }
}

enum Msg {
    Paths(Vec<(PathBuf, Hint)>),
    Lost,
    Backend(notify::Error),
    Want {
        wants: Vec<Want>,
        done: Option<Sender<()>>,
    },
    Forget(PathBuf, Sender<()>),
    Recheck,
    /// Answered once everything sent before it has been dealt with.
    Barrier(Sender<()>),
    Stop(Sender<()>),
}

/// What the owner may look at without asking the thread.
#[derive(Default)]
struct Shared {
    /// Every folder asked for has its watch and nothing was cut: what the watches report is
    /// everything that happens there.
    complete: AtomicBool,
    watching: AtomicUsize,
    /// The last request, so that an equal one is not sent again.
    last: Mutex<Option<(Vec<Want>, u64)>>,
    /// The watched roots, for the filter that runs in the backend's own thread.
    roots: Mutex<Vec<PathBuf>>,
}

pub struct Watcher {
    tx: Sender<Msg>,
    shared: Arc<Shared>,
}

impl Watcher {
    /// Starts the thread. `on_batch` runs on it, once per settled burst of events.
    pub fn start(settings: Settings, on_batch: impl Fn(Batch) + Send + Sync + 'static) -> Watcher {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        let worker = Worker::new(settings, Arc::new(on_batch), shared.clone(), tx.clone());
        if let Err(e) = crate::spawn::try_named("vuna-watch", move || worker.run(rx)) {
            tracing::warn!("file watcher not started: {e}");
        }
        Watcher { tx, shared }
    }

    /// Asks for `wants` (replacing the earlier request). `epoch` changes when something outside
    /// the list changed what may be watched (a volume came or went): the folders are looked at
    /// again then. An equal request is dropped here, so calling this on every refresh is cheap.
    pub fn set_wanted(&self, wants: Vec<Want>, epoch: u64) {
        if !self.remember(&wants, epoch) {
            return;
        }
        let _ = self.tx.send(Msg::Want { wants, done: None });
    }

    /// Like [`Watcher::set_wanted`], and returns when the watches are in place (at most
    /// `wait`), so a walk that follows misses nothing. Never on the UI thread.
    pub fn set_wanted_wait(&self, wants: Vec<Want>, epoch: u64, wait: Duration) {
        let (done, ack) = mpsc::channel();
        // An equal request was made before, maybe not carried out yet.
        if !self.remember(&wants, epoch) {
            if self.tx.send(Msg::Barrier(done)).is_ok() {
                let _ = ack.recv_timeout(wait);
            }
            return;
        }
        if self
            .tx
            .send(Msg::Want {
                wants,
                done: Some(done),
            })
            .is_ok()
        {
            let _ = ack.recv_timeout(wait);
        }
    }

    fn remember(&self, wants: &[Want], epoch: u64) -> bool {
        let mut last = self.shared.last.lock().unwrap_or_else(|e| e.into_inner());
        if last
            .as_ref()
            .is_some_and(|(w, e)| w == wants && *e == epoch)
        {
            return false;
        }
        *last = Some((wants.to_vec(), epoch));
        true
    }

    /// Lets go of everything under `mount` and waits until that is done (a volume is being
    /// ejected: on Windows an open watch makes the eject fail as "in use").
    pub fn forget_under(&self, mount: &Path, wait: Duration) {
        let (done, ack) = mpsc::channel();
        if self.tx.send(Msg::Forget(mount.to_path_buf(), done)).is_ok() {
            let _ = ack.recv_timeout(wait);
        }
        // The next request starts from what the thread knows.
        *self.shared.last.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Reports a [`Change::Rescan`], for the owner's slow fallback.
    pub fn recheck(&self) {
        let _ = self.tx.send(Msg::Recheck);
    }

    /// Every folder asked for is watched, and nothing was cut.
    pub fn is_complete(&self) -> bool {
        self.shared.complete.load(Ordering::Acquire)
    }

    /// How many folders (or roots, on backends that watch a tree at once) hold a watch.
    // (Used by the tests of the backends that watch folders one by one; on others it is not.)
    #[cfg(test)]
    #[allow(dead_code)]
    pub fn watching(&self) -> usize {
        self.shared.watching.load(Ordering::Acquire)
    }

    /// Stops the thread and lets go of every watch, and waits for that (a moment at most).
    pub fn stop(&self) {
        let (done, ack) = mpsc::channel();
        if self.tx.send(Msg::Stop(done)).is_ok() {
            let _ = ack.recv_timeout(Duration::from_secs(1));
        }
    }
}

struct Worker {
    settings: Settings,
    on_batch: Arc<dyn Fn(Batch) + Send + Sync>,
    shared: Arc<Shared>,
    tx: Sender<Msg>,
    backend: Option<RecommendedWatcher>,
    /// The backend watches one folder at a time (inotify, kqueue) instead of whole trees.
    per_dir: bool,
    /// Folders (or roots) holding a watch.
    watched: HashSet<PathBuf>,
    /// The request as it came, and as it was planned.
    asked: Vec<Want>,
    planned: Vec<Want>,
    debounce: Debouncer,
    growing: Growing,
    /// A watch could not be added, or the tree is larger than the budget.
    degraded: bool,
    /// Folders were let go for an eject and have not been asked for again: not complete.
    forgot: bool,
    warned: bool,
}

impl Worker {
    fn new(
        settings: Settings,
        on_batch: Arc<dyn Fn(Batch) + Send + Sync>,
        shared: Arc<Shared>,
        tx: Sender<Msg>,
    ) -> Worker {
        let debounce = Debouncer::new(settings.quiet, settings.max_wait);
        Worker {
            settings,
            on_batch,
            shared,
            tx,
            backend: None,
            per_dir: true,
            watched: HashSet::new(),
            asked: Vec::new(),
            planned: Vec::new(),
            debounce,
            growing: Growing::default(),
            degraded: false,
            forgot: false,
            warned: false,
        }
    }

    /// Creates the backend, and the handler that sorts events in the backend's own thread so
    /// that what does not matter never reaches this one.
    fn open_backend(&mut self) {
        let tx = self.tx.clone();
        let shared = self.shared.clone();
        let is_media = self.settings.is_media;
        let handler = move |res: notify::Result<notify::Event>| {
            let msg = match res {
                Ok(event) => {
                    let roots = shared.roots.lock().unwrap_or_else(|e| e.into_inner());
                    match filter::classify(&event, &is_media, &roots) {
                        Verdict::Ignore => return,
                        Verdict::Rescan => Msg::Lost,
                        Verdict::Paths(p) => Msg::Paths(p),
                    }
                }
                Err(e) => Msg::Backend(e),
            };
            let _ = tx.send(msg);
        };
        let config = notify::Config::default().with_follow_symlinks(false);
        match RecommendedWatcher::new(handler, config) {
            Ok(w) => {
                self.per_dir = !matches!(
                    RecommendedWatcher::kind(),
                    WatcherKind::Fsevent | WatcherKind::ReadDirectoryChangesWatcher
                );
                self.backend = Some(w);
            }
            Err(e) => self.degrade(&format!("file watching is not available: {e}")),
        }
    }

    fn run(mut self, rx: mpsc::Receiver<Msg>) {
        self.open_backend();
        loop {
            let deadline = match (self.debounce.deadline(), self.growing.deadline()) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let msg = match deadline {
                // Nothing waits: sleep until something happens, with no timer.
                None => match rx.recv() {
                    Ok(m) => Some(m),
                    Err(_) => break,
                },
                Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(m) => Some(m),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
            };
            match msg {
                Some(Msg::Stop(done)) => {
                    self.unwatch_all();
                    let _ = done.send(());
                    return;
                }
                Some(msg) => self.handle(msg),
                None => {}
            }
            self.settle(Instant::now());
        }
        self.unwatch_all();
    }

    fn handle(&mut self, msg: Msg) {
        let now = Instant::now();
        match msg {
            Msg::Paths(paths) => {
                for (path, hint) in paths {
                    self.debounce.push(path, hint, now);
                }
            }
            Msg::Lost => self.emit(vec![Change::Rescan]),
            Msg::Recheck => self.emit(vec![Change::Rescan]),
            Msg::Barrier(done) => {
                let _ = done.send(());
            }
            Msg::Backend(e) => match e.kind {
                ErrorKind::MaxFilesWatch => self.degrade("the limit of file watches is reached"),
                _ => tracing::debug!("file watcher: {e}"),
            },
            Msg::Want { wants, done, .. } => {
                self.asked = wants;
                self.forgot = false;
                self.replan();
                if let Some(done) = done {
                    let _ = done.send(());
                }
            }
            Msg::Forget(mount, done) => {
                self.asked.retain(|w| !w.root.starts_with(&mount));
                self.forgot = true;
                let gone: Vec<PathBuf> = self
                    .watched
                    .iter()
                    .filter(|w| w.starts_with(&mount))
                    .cloned()
                    .collect();
                for dir in gone {
                    self.unwatch(&dir);
                }
                self.publish();
                let _ = done.send(());
            }
            Msg::Stop(_) => {}
        }
    }

    /// Looks at the paths that have settled and at the files that were growing, and reports
    /// what changed.
    fn settle(&mut self, now: Instant) {
        let mut changes = Vec::new();
        for (path, hint) in self.debounce.take(now) {
            self.reconcile(path, hint, now, &mut changes);
        }
        for path in self.growing.due(now) {
            let size = std::fs::symlink_metadata(&path)
                .ok()
                .filter(|m| m.is_file())
                .map(|m| m.len());
            if self.growing.observe(&path, size, now) == Growth::Ready {
                changes.push(Change::Added(path));
            }
        }
        self.emit(changes);
    }

    /// What is at `path` now, as a change.
    fn reconcile(&mut self, path: PathBuf, hint: Hint, now: Instant, out: &mut Vec<Change>) {
        if !(self.settings.allowed)(&path) {
            return;
        }
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.growing.forget(&path);
                self.prune(&path);
                out.push(Change::Removed(path));
                return;
            }
            // Unreadable for now: nothing is known, so nothing changes.
            Err(_) => return,
        };
        if meta.is_dir() {
            self.watch_new_dir(&path);
            out.push(Change::DirAppeared(path));
        } else if meta.is_file() && (self.settings.is_media_file)(&path) {
            // Complete as it is: closed after writing, or renamed into place.
            if hint == Hint::Finished && meta.len() > 0 {
                self.growing.forget(&path);
                out.push(Change::Added(path));
            } else if self.growing.observe(&path, Some(meta.len()), now) == Growth::Ready {
                out.push(Change::Added(path));
            }
        }
    }

    fn emit(&mut self, changes: Vec<Change>) {
        if !changes.is_empty() {
            (self.on_batch)(Batch { changes });
        }
    }

    /// Makes the watches what the request asks for.
    fn replan(&mut self) {
        let allowed = self.settings.allowed;
        let present: Vec<Want> = self
            .asked
            .iter()
            .filter(|w| allowed(&w.root) && w.root.is_dir())
            .cloned()
            .collect();
        // A backend that watches whole trees needs the roots only.
        let present: Vec<Want> = if self.per_dir {
            present
        } else {
            present
                .into_iter()
                .map(|w| Want {
                    depth: if w.depth > 0 { usize::MAX / 2 } else { 0 },
                    ..w
                })
                .collect()
        };
        self.planned = plan::normalize(&present);
        *self.shared.roots.lock().unwrap_or_else(|e| e.into_inner()) =
            self.planned.iter().map(|w| w.root.clone()).collect();
        let per_dir = self.per_dir;
        let mut children = |dir: &Path| {
            if per_dir {
                subfolders(dir, allowed)
            } else {
                Vec::new()
            }
        };
        let p = plan::plan(
            &self.planned,
            &self.watched,
            self.settings.budget,
            &mut children,
        );
        let mut failed = false;
        for dir in &p.remove {
            self.unwatch(dir);
        }
        for dir in &p.add {
            match self.watch(dir) {
                Ok(()) => {}
                Err(ErrorKind::MaxFilesWatch) => {
                    failed = true;
                    break;
                }
                Err(_) => {}
            }
        }
        if p.truncated {
            self.degrade(&format!(
                "more than {} folders to watch; watching the upper ones only",
                self.settings.budget
            ));
        } else if failed {
            self.degrade("the limit of file watches is reached");
        } else if self.backend.is_some() {
            self.degraded = false;
        }
        self.publish();
    }

    /// A folder showed up under a watched one: it gets watches (and its subfolders too, as far
    /// as the request reaches).
    fn watch_new_dir(&mut self, dir: &Path) {
        if !self.per_dir || self.watched.contains(dir) {
            return;
        }
        let Some(reach) = plan::reach_below(&self.planned, dir) else {
            return;
        };
        let allowed = self.settings.allowed;
        let room = self.settings.budget.saturating_sub(self.watched.len());
        let mut children = |d: &Path| subfolders(d, allowed);
        let (dirs, cut) = plan::expand(
            &[Want {
                root: dir.to_path_buf(),
                depth: reach,
            }],
            room,
            &mut children,
        );
        for d in dirs {
            if self.watched.contains(&d) {
                continue;
            }
            if let Err(ErrorKind::MaxFilesWatch) = self.watch(&d) {
                self.degrade("the limit of file watches is reached");
                break;
            }
        }
        if cut {
            self.degrade(&format!(
                "more than {} folders to watch; watching the upper ones only",
                self.settings.budget
            ));
        }
        self.publish();
    }

    fn watch(&mut self, dir: &Path) -> Result<(), ErrorKind> {
        let Some(backend) = self.backend.as_mut() else {
            return Err(ErrorKind::Generic("no backend".into()));
        };
        let mode = if self.per_dir {
            RecursiveMode::NonRecursive
        } else {
            RecursiveMode::Recursive
        };
        match backend.watch(dir, mode) {
            Ok(()) => {
                self.watched.insert(dir.to_path_buf());
                Ok(())
            }
            Err(e) => {
                tracing::debug!("watch {}: {e}", dir.display());
                Err(e.kind)
            }
        }
    }

    fn unwatch(&mut self, dir: &Path) {
        if self.watched.remove(dir)
            && let Some(backend) = self.backend.as_mut()
        {
            // A folder that is gone has lost its watch already.
            let _ = backend.unwatch(dir);
        }
    }

    /// Forgets the watches of a folder that is gone (the backend let them go itself).
    fn prune(&mut self, path: &Path) {
        if self.watched.iter().any(|w| w.starts_with(path)) {
            self.watched.retain(|w| !w.starts_with(path));
            self.publish();
        }
    }

    fn unwatch_all(&mut self) {
        let all: Vec<PathBuf> = self.watched.iter().cloned().collect();
        for dir in all {
            self.unwatch(&dir);
        }
        self.backend = None;
        self.publish();
    }

    /// Marks the watcher as unable to see everything. Said once, at warning level: the owner
    /// carries on with a slow recheck instead (see `watch.rs`).
    fn degrade(&mut self, why: &str) {
        self.degraded = true;
        if self.warned {
            tracing::debug!("file watcher: {why}");
        } else {
            self.warned = true;
            tracing::warn!("file watcher: {why}; checking the folders now and then instead");
        }
    }

    fn publish(&self) {
        let complete = self.backend.is_some() && !self.degraded && !self.forgot;
        self.shared.complete.store(complete, Ordering::Release);
        self.shared
            .watching
            .store(self.watched.len(), Ordering::Release);
    }
}

/// The subfolders of `dir` that are worth watching: not hidden, not a system folder, not a
/// symlink (so a loop cannot happen), and allowed.
pub fn subfolders(dir: &Path, allowed: fn(&Path) -> bool) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            !name.starts_with('.') && !crate::folder::media_tree::is_system_folder(&name)
        })
        .map(|e| e.path())
        .filter(|p| allowed(p))
        .collect();
    out.sort();
    out
}

/// These run the real backend against a real folder. Inotify is what a Linux machine has; the
/// other systems' backends are exercised by hand (docs/ja/real-device-checklist.md).
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::sync::mpsc::Receiver;

    fn is_clip(p: &Path) -> bool {
        crate::folder::is_video_file(p)
    }

    fn quick() -> Settings {
        Settings {
            is_media: is_clip,
            is_media_file: is_clip,
            allowed: |_| true,
            budget: MAX_WATCHES,
            quiet: Duration::from_millis(120),
            max_wait: Duration::from_millis(500),
        }
    }

    struct Rig {
        watcher: Watcher,
        batches: Receiver<Batch>,
        dir: tempfile::TempDir,
        root: PathBuf,
    }

    fn rig(settings: Settings, depth: usize) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let (tx, batches) = mpsc::channel();
        let watcher = Watcher::start(settings, move |b| {
            let _ = tx.send(b);
        });
        watcher.set_wanted_wait(
            vec![Want {
                root: root.clone(),
                depth,
            }],
            0,
            Duration::from_secs(5),
        );
        Rig {
            watcher,
            batches,
            dir,
            root,
        }
    }

    impl Rig {
        /// Every batch that arrives until `quiet` passes without one: (changes, how many batches).
        fn collect(&self, quiet: Duration) -> (Vec<Change>, usize) {
            let mut all = Vec::new();
            let mut n = 0;
            while let Ok(b) = self.batches.recv_timeout(quiet) {
                all.extend(b.changes);
                n += 1;
            }
            (all, n)
        }

        fn path(&self, rel: &str) -> PathBuf {
            self.root.join(rel)
        }
    }

    const QUIET: Duration = Duration::from_millis(900);

    #[test]
    fn a_new_media_file_is_reported_once_and_other_files_are_not() {
        let r = rig(quick(), 3);
        std::fs::write(r.path("a.mp4"), b"data").unwrap();
        std::fs::write(r.path("notes.txt"), b"data").unwrap();
        let (changes, _) = r.collect(QUIET);
        assert_eq!(changes, [Change::Added(r.path("a.mp4"))]);
    }

    #[test]
    fn a_download_is_reported_when_it_is_renamed_to_its_final_name() {
        let r = rig(quick(), 3);
        let partial = r.path("movie.mp4.crdownload");
        std::fs::write(&partial, b"half").unwrap();
        let (changes, _) = r.collect(QUIET);
        assert!(changes.is_empty(), "{changes:?}");
        std::fs::rename(&partial, r.path("movie.mp4")).unwrap();
        let (changes, _) = r.collect(QUIET);
        assert!(
            changes.contains(&Change::Added(r.path("movie.mp4"))),
            "{changes:?}"
        );
        assert!(!changes.contains(&Change::Added(partial)));
    }

    #[test]
    fn a_removed_or_renamed_file_is_reported_as_gone() {
        let r = rig(quick(), 3);
        std::fs::write(r.path("a.mp4"), b"data").unwrap();
        std::fs::write(r.path("b.mp4"), b"data").unwrap();
        r.collect(QUIET);
        std::fs::remove_file(r.path("a.mp4")).unwrap();
        std::fs::rename(r.path("b.mp4"), r.path("c.mp4")).unwrap();
        let (changes, _) = r.collect(QUIET);
        assert!(
            changes.contains(&Change::Removed(r.path("a.mp4"))),
            "{changes:?}"
        );
        assert!(
            changes.contains(&Change::Removed(r.path("b.mp4"))),
            "{changes:?}"
        );
        assert!(
            changes.contains(&Change::Added(r.path("c.mp4"))),
            "{changes:?}"
        );
    }

    #[test]
    fn a_renamed_folder_is_followed_and_its_new_files_are_seen() {
        let r = rig(quick(), 3);
        std::fs::create_dir(r.path("old")).unwrap();
        r.collect(QUIET);
        std::fs::write(r.path("old/a.mp4"), b"data").unwrap();
        r.collect(QUIET);
        std::fs::rename(r.path("old"), r.path("new")).unwrap();
        let (changes, _) = r.collect(QUIET);
        assert!(
            changes.contains(&Change::Removed(r.path("old"))),
            "{changes:?}"
        );
        assert!(
            changes.contains(&Change::DirAppeared(r.path("new"))),
            "{changes:?}"
        );
        // The renamed folder holds a watch again under its new name.
        std::fs::write(r.path("new/b.mp4"), b"data").unwrap();
        let (changes, _) = r.collect(QUIET);
        assert_eq!(changes, [Change::Added(r.path("new/b.mp4"))]);
    }

    #[test]
    fn a_new_folder_gets_a_watch_down_to_the_depth() {
        let r = rig(quick(), 2);
        std::fs::create_dir_all(r.path("one/two/three")).unwrap();
        r.collect(QUIET);
        // depth 2: the root, one, two; three is below the reach.
        assert_eq!(r.watcher.watching(), 3);
        std::fs::write(r.path("one/two/a.mp4"), b"data").unwrap();
        let (changes, _) = r.collect(QUIET);
        assert!(
            changes.contains(&Change::Added(r.path("one/two/a.mp4"))),
            "{changes:?}"
        );
        std::fs::write(r.path("one/two/three/deep.mp4"), b"data").unwrap();
        let (changes, _) = r.collect(QUIET);
        assert!(changes.is_empty(), "{changes:?}");
    }

    #[test]
    fn hidden_folders_are_not_watched() {
        let r = rig(quick(), 3);
        std::fs::create_dir(r.path(".cache")).unwrap();
        std::fs::create_dir(r.path("shown")).unwrap();
        r.collect(QUIET);
        assert_eq!(r.watcher.watching(), 2);
        std::fs::write(r.path(".cache/a.mp4"), b"data").unwrap();
        let (changes, _) = r.collect(QUIET);
        assert!(changes.is_empty(), "{changes:?}");
    }

    #[test]
    fn five_hundred_files_at_once_make_a_few_batches_and_miss_none() {
        let r = rig(quick(), 3);
        for i in 0..500 {
            std::fs::write(r.path(&format!("clip{i:03}.mp4")), b"data").unwrap();
        }
        let (changes, batches) = r.collect(QUIET);
        let added = changes
            .iter()
            .filter(|c| matches!(c, Change::Added(_)))
            .count();
        assert_eq!(added, 500);
        assert!(batches <= 10, "{batches} batches");
    }

    #[test]
    fn a_file_still_being_written_is_listed_only_when_it_is_closed() {
        use std::io::Write;
        let r = rig(quick(), 3);
        let mut f = std::fs::File::create(r.path("big.mkv")).unwrap();
        for _ in 0..4 {
            f.write_all(&[0u8; 4096]).unwrap();
            f.flush().unwrap();
            let (changes, _) = r.collect(Duration::from_millis(300));
            assert!(changes.is_empty(), "listed while growing: {changes:?}");
        }
        drop(f);
        let (changes, _) = r.collect(QUIET);
        assert_eq!(changes, [Change::Added(r.path("big.mkv"))]);
    }

    #[test]
    fn too_many_folders_for_the_budget_is_reported_as_incomplete() {
        let settings = Settings {
            budget: 3,
            ..quick()
        };
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        for i in 0..6 {
            std::fs::create_dir(root.join(format!("d{i}"))).unwrap();
        }
        let watcher = Watcher::start(settings, |_| {});
        watcher.set_wanted_wait(vec![Want { root, depth: 2 }], 0, Duration::from_secs(5));
        assert_eq!(watcher.watching(), 3);
        assert!(!watcher.is_complete());
    }

    #[test]
    fn a_complete_watch_says_so_and_forgetting_a_folder_lets_go_of_it() {
        let r = rig(quick(), 3);
        std::fs::create_dir(r.path("sub")).unwrap();
        r.collect(QUIET);
        assert!(r.watcher.is_complete());
        assert_eq!(r.watcher.watching(), 2);
        r.watcher
            .forget_under(&r.path("sub"), Duration::from_secs(2));
        assert_eq!(r.watcher.watching(), 1);
        // What was let go is not covered, so the watch no longer claims to be complete.
        assert!(!r.watcher.is_complete());
        std::fs::write(r.path("sub/a.mp4"), b"data").unwrap();
        let (changes, _) = r.collect(QUIET);
        assert!(changes.is_empty(), "{changes:?}");
        // Asked for again (the eject failed): watched again, and complete.
        r.watcher.set_wanted_wait(
            vec![Want {
                root: r.root.clone(),
                depth: 3,
            }],
            0,
            Duration::from_secs(5),
        );
        assert_eq!(r.watcher.watching(), 2);
        assert!(r.watcher.is_complete());
        r.watcher.stop();
        assert_eq!(r.watcher.watching(), 0);
        let _ = &r.dir;
    }

    #[test]
    fn an_idle_watcher_sleeps_without_a_timer() {
        let r = rig(quick(), 3);
        let (changes, batches) = r.collect(Duration::from_millis(600));
        assert!(changes.is_empty());
        assert_eq!(batches, 0);
        // A recheck asks the owner to look at everything again.
        r.watcher.recheck();
        let (changes, _) = r.collect(Duration::from_millis(600));
        assert_eq!(changes, [Change::Rescan]);
    }
}
