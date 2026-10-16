//! Which videos have an edit in progress, and saving their sidecars without hammering the disk.
//!
//! The sidecar next to a video ([`sidecar`]) is the edit itself. This store adds two things:
//! a small index of the videos that have one, kept in a file of the app's own (so the "Video
//! editing" page lists them without searching any folder), and a debounce, so a burst of edits
//! writes the sidecar once, a moment after the last one. The index and the sidecars are replaced
//! atomically. Nothing here touches a video.

use crate::leftovers::lock;
use crate::sidecar::{self, EditState, Sidecar};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The format of the index file this build writes.
pub const INDEX_VERSION: u32 = 1;

/// A save waits this long for the next change before it is written.
pub const DEBOUNCE: Duration = Duration::from_millis(700);

/// What the index knows of one edited video.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IndexEntry {
    pub path: PathBuf,
    #[serde(default)]
    pub state: EditState,
    /// Unix seconds of the last change.
    #[serde(default)]
    pub modified: u64,
    /// The video's length, seconds.
    #[serde(default)]
    pub duration: f64,
    /// The length of what is kept, seconds.
    #[serde(default)]
    pub kept: f64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl IndexEntry {
    fn of(video: &Path, sc: &Sidecar) -> IndexEntry {
        IndexEntry {
            path: video.to_path_buf(),
            state: sc.state,
            modified: sc.modified,
            duration: sc.duration,
            kept: sc.kept_secs(),
            extra: Map::new(),
        }
    }
}

/// An index entry and whether its video is still where it was.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub entry: IndexEntry,
    pub exists: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct IndexFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    edits: Vec<IndexEntry>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

enum Job {
    Save(Box<Sidecar>),
    Remove,
}

struct Inner {
    file: IndexFile,
    /// Saves waiting for their moment, with the time they are due.
    pending: HashMap<PathBuf, (Job, Instant)>,
    closed: bool,
    /// The last write of a video's edit that failed, and why; gone once one succeeds.
    errors: HashMap<PathBuf, String>,
}

struct Shared {
    index_file: PathBuf,
    /// The index file was there but could not be read: it is never written over.
    index_unreadable: bool,
    debounce: Duration,
    inner: Mutex<Inner>,
    wake: Condvar,
    /// Held while a job touches the disk, so a discard cannot be undone by a save in flight.
    /// The worker takes it *before* it takes due jobs off `pending` and holds it until they
    /// are written: a job is either still waiting (a flush or a discard finds it) or being
    /// written under this lock (they wait for it). Lock order: `io`, then `inner`.
    io: Mutex<()>,
    /// Tests: called by the worker with `io` held, right before it writes due jobs.
    #[cfg(test)]
    before_write: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Tests: called by [`EditStore::list`] right before it looks whether a video is there.
    #[cfg(test)]
    before_stat: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

/// The index and the debounced saver. One per process; cheap to share by reference.
pub struct EditStore {
    shared: Arc<Shared>,
}

impl EditStore {
    /// A store whose index is `index_file`, read now. A file that cannot be read as an index is
    /// set aside (`.bad`) and the index starts empty.
    pub fn new(index_file: PathBuf) -> EditStore {
        EditStore::with_debounce(index_file, DEBOUNCE)
    }

    pub fn with_debounce(index_file: PathBuf, debounce: Duration) -> EditStore {
        let (file, index_unreadable) = load_index(&index_file);
        let shared = Arc::new(Shared {
            index_file,
            debounce,
            inner: Mutex::new(Inner {
                file,
                pending: HashMap::new(),
                closed: false,
                errors: HashMap::new(),
            }),
            index_unreadable,
            wake: Condvar::new(),
            io: Mutex::new(()),
            #[cfg(test)]
            before_write: Mutex::new(None),
            #[cfg(test)]
            before_stat: Mutex::new(None),
        });
        let worker = shared.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("vuna-edit-save".into())
            .spawn(move || run(worker))
        {
            tracing::warn!("thread vuna-edit-save not started: {e}");
        }
        EditStore { shared }
    }

    /// Saves `sc` as the sidecar of `video` a moment from now (a later call before then replaces
    /// it and moves the moment).
    pub fn schedule(&self, video: &Path, sc: Sidecar) {
        self.queue(video, Job::Save(Box::new(sc)));
    }

    /// Takes the sidecar of `video` and its place in the index away a moment from now (the edit
    /// went back to nothing).
    pub fn schedule_remove(&self, video: &Path) {
        self.queue(video, Job::Remove);
    }

    fn queue(&self, video: &Path, job: Job) {
        let mut g = lock(&self.shared.inner);
        let due = Instant::now() + self.shared.debounce;
        g.pending.insert(video.to_path_buf(), (job, due));
        self.shared.wake.notify_all();
    }

    /// Writes the sidecar of `video` now (and drops its waiting save). A failure is kept for
    /// [`EditStore::last_error`]; [`EditStore::try_save_now`] returns it.
    pub fn save_now(&self, video: &Path, sc: Sidecar) {
        let _ = self.try_save_now(video, sc);
    }

    /// [`EditStore::save_now`], returning whether the sidecar could be written.
    pub fn try_save_now(&self, video: &Path, sc: Sidecar) -> io::Result<()> {
        let _io = lock(&self.shared.io);
        lock(&self.shared.inner).pending.remove(video);
        apply(&self.shared, video, Job::Save(Box::new(sc)))
    }

    /// Does everything that waits now, and waits for a write in progress.
    pub fn flush(&self) {
        let _io = lock(&self.shared.io);
        let jobs: Vec<_> = lock(&self.shared.inner).pending.drain().collect();
        for (video, (job, _)) in jobs {
            let _ = apply(&self.shared, &video, job);
        }
    }

    /// Does what waits for `video` now, and waits for a write of it in progress (when this
    /// returns, the last edit handed over is on disk or its failure is known).
    pub fn flush_one(&self, video: &Path) {
        let _ = self.try_flush_one(video);
    }

    /// [`EditStore::flush_one`], returning the failure of the write it did, if any.
    pub fn try_flush_one(&self, video: &Path) -> io::Result<()> {
        let _io = lock(&self.shared.io);
        let job = lock(&self.shared.inner).pending.remove(video);
        match job {
            Some((job, _)) => apply(&self.shared, video, job),
            None => Ok(()),
        }
    }

    /// Why the last write of `video`'s edit failed (the folder is read-only, the disk is full,
    /// the name is too long ...), until a write of it succeeds. The editor polls it to tell the
    /// user that the edit is not being kept.
    pub fn last_error(&self, video: &Path) -> Option<String> {
        lock(&self.shared.inner).errors.get(video).cloned()
    }

    /// Takes `video` off the list. Its sidecar stays next to it (opening the video in the
    /// editor still finds the cuts).
    pub fn forget(&self, video: &Path) {
        let _io = lock(&self.shared.io);
        let mut g = lock(&self.shared.inner);
        g.pending.remove(video);
        if remove_entry(&mut g.file, video) {
            self.shared.write_index(g);
        }
    }

    /// Puts `video` back on the list after [`EditStore::forget`] (its "undo"), from its sidecar
    /// as it is (nothing is written next to the video). `false` when it has no sidecar any more.
    pub fn relist(&self, video: &Path) -> bool {
        let _io = lock(&self.shared.io);
        match sidecar::read(video) {
            Ok(Some(sc)) => {
                let mut g = lock(&self.shared.inner);
                upsert(&mut g.file, IndexEntry::of(video, &sc));
                self.shared.write_index(g);
                true
            }
            _ => false,
        }
    }

    /// Takes `video` off the list and deletes its sidecar: the edit is gone. The video is not
    /// touched.
    pub fn discard(&self, video: &Path) -> io::Result<()> {
        let _io = lock(&self.shared.io);
        lock(&self.shared.inner).pending.remove(video);
        let removed = sidecar::remove(video);
        let mut g = lock(&self.shared.inner);
        if removed.is_ok() && remove_entry(&mut g.file, video) {
            self.shared.write_index(g);
        }
        removed
    }

    /// Changes the state of the work on `video` (archive, restore, exported), in the sidecar when
    /// there is one and in the index.
    pub fn set_state(&self, video: &Path, state: EditState) {
        let _io = lock(&self.shared.io);
        if let Some((job, _)) = lock(&self.shared.inner).pending.remove(video) {
            let _ = apply(&self.shared, video, job);
        }
        let from_sidecar = match sidecar::read(video) {
            Ok(Some(mut sc)) => {
                sc.state = state;
                sc.modified = sidecar::now_secs();
                if let Err(e) = sidecar::write(video, &sc) {
                    tracing::warn!("edit of {} not saved: {e}", video.display());
                }
                Some(IndexEntry::of(video, &sc))
            }
            _ => None,
        };
        let mut g = lock(&self.shared.inner);
        let entry = from_sidecar.or_else(|| g.file.edits.iter().find(|e| e.path == video).cloned());
        if let Some(mut entry) = entry {
            entry.state = state;
            upsert(&mut g.file, entry);
            self.shared.write_index(g);
        }
    }

    /// The listed videos: the ones being worked on first, the archived ones last, each group
    /// newest first. Whether each video is there is looked up with no lock held (a slow or
    /// sleeping volume does not hold up the rest of the store).
    pub fn list(&self) -> Vec<Listed> {
        let edits = lock(&self.shared.inner).file.edits.clone();
        let mut out: Vec<Listed> = edits
            .into_iter()
            .map(|entry| {
                #[cfg(test)]
                if let Some(hook) = lock(&self.shared.before_stat).clone() {
                    hook();
                }
                Listed {
                    exists: entry.path.is_file(),
                    entry,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            let archived = |l: &Listed| l.entry.state == EditState::Archived;
            archived(a)
                .cmp(&archived(b))
                .then(b.entry.modified.cmp(&a.entry.modified))
        });
        out
    }

    /// Whether anything is on the list or waits to be (a cheap look: no file is touched). A
    /// waiting removal does not count, so the first save shows at once and the last removal too.
    pub fn has_any(&self) -> bool {
        let g = lock(&self.shared.inner);
        !g.file.edits.is_empty()
            || g.pending
                .values()
                .any(|(job, _)| matches!(job, Job::Save(_)))
    }

    /// Whether `video` is on the list.
    pub fn contains(&self, video: &Path) -> bool {
        lock(&self.shared.inner)
            .file
            .edits
            .iter()
            .any(|e| e.path == video)
    }
}

impl Drop for EditStore {
    fn drop(&mut self) {
        lock(&self.shared.inner).closed = true;
        self.shared.wake.notify_all();
    }
}

impl Shared {
    /// Writes the index as `g` holds it. The lock is let go first, so the disk is not touched
    /// with it held; the caller holds `io`, which keeps the index writes in order.
    fn write_index(&self, g: MutexGuard<'_, Inner>) {
        if self.index_unreadable {
            tracing::warn!("list of video edits not saved: the file there could not be read");
            return;
        }
        let out = IndexFile {
            version: g.file.version.max(INDEX_VERSION),
            edits: g.file.edits.clone(),
            extra: g.file.extra.clone(),
        };
        drop(g);
        let result = serde_json::to_vec_pretty(&out)
            .map_err(io::Error::other)
            .and_then(|bytes| {
                if let Some(dir) = self.index_file.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                vuna_edit::replace_file_atomic(&self.index_file, &bytes)
            });
        if let Err(e) = result {
            tracing::warn!("list of video edits not saved: {e}");
        }
    }
}

/// The index, and whether the file is there but could not be read. A file that is not a valid
/// index is set aside as `<name>.bad-<unix seconds>` (an earlier one is never replaced) and the
/// index starts empty.
fn load_index(path: &Path) -> (IndexFile, bool) {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (IndexFile::default(), false),
        Err(e) => {
            tracing::warn!("list of video edits not read (and not written over): {e}");
            return (IndexFile::default(), true);
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(file) => (file, false),
        Err(e) => {
            tracing::warn!("list of video edits is not valid, set aside: {e}");
            // Not set aside: not written over either.
            (IndexFile::default(), sidecar::set_aside(path).is_err())
        }
    }
}

fn upsert(file: &mut IndexFile, entry: IndexEntry) {
    // A path that is not text cannot go into the file.
    if entry.path.to_str().is_none() {
        return;
    }
    match file.edits.iter_mut().find(|e| e.path == entry.path) {
        Some(old) => {
            let extra = std::mem::take(&mut old.extra);
            *old = IndexEntry { extra, ..entry };
        }
        None => file.edits.push(entry),
    }
}

fn remove_entry(file: &mut IndexFile, video: &Path) -> bool {
    let before = file.edits.len();
    file.edits.retain(|e| e.path != video);
    file.edits.len() != before
}

/// Does one job: the sidecar first, then the index (so the index never lists an edit that was
/// not written). The caller holds `io`. A failure is kept for [`EditStore::last_error`].
fn apply(shared: &Shared, video: &Path, job: Job) -> io::Result<()> {
    let result = match job {
        Job::Save(sc) => sidecar::write(video, &sc).map(|()| {
            let mut g = lock(&shared.inner);
            upsert(&mut g.file, IndexEntry::of(video, &sc));
            shared.write_index(g);
        }),
        Job::Remove => sidecar::remove(video).map(|()| {
            let mut g = lock(&shared.inner);
            if remove_entry(&mut g.file, video) {
                shared.write_index(g);
            }
        }),
    };
    let mut g = lock(&shared.inner);
    match &result {
        Ok(()) => {
            g.errors.remove(video);
        }
        Err(e) => {
            tracing::warn!("edit of {} not saved: {e}", video.display());
            g.errors.insert(video.to_path_buf(), e.to_string());
        }
    }
    result
}

fn run(shared: Arc<Shared>) {
    let mut g = lock(&shared.inner);
    loop {
        if g.closed {
            return;
        }
        let now = Instant::now();
        let any_due = g.pending.values().any(|(_, at)| *at <= now);
        if any_due {
            // `io` first (the lock order), then the due jobs are taken and written under it.
            drop(g);
            let io = lock(&shared.io);
            let jobs: Vec<(PathBuf, Job)> = {
                let mut g = lock(&shared.inner);
                let now = Instant::now();
                let due: Vec<PathBuf> = g
                    .pending
                    .iter()
                    .filter(|(_, (_, at))| *at <= now)
                    .map(|(p, _)| p.clone())
                    .collect();
                due.into_iter()
                    .filter_map(|p| g.pending.remove(&p).map(|(job, _)| (p, job)))
                    .collect()
            };
            #[cfg(test)]
            if let Some(hook) = lock(&shared.before_write).clone() {
                hook();
            }
            for (video, job) in jobs {
                let _ = apply(&shared, &video, job);
            }
            drop(io);
            g = lock(&shared.inner);
            continue;
        }
        let next = g.pending.values().map(|(_, at)| *at).min();
        g = match next {
            None => shared.wake.wait(g).unwrap_or_else(PoisonError::into_inner),
            Some(at) => {
                shared
                    .wake
                    .wait_timeout(g, at.saturating_duration_since(now))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edl::EditList;

    fn cut(removed: bool) -> EditList {
        let mut e = EditList::new(60.0);
        e.split(20.0);
        if removed {
            e.set_kept(1, false);
        }
        e
    }

    fn store(dir: &Path, ms: u64) -> EditStore {
        EditStore::with_debounce(
            dir.join("data").join("video-edits.json"),
            Duration::from_millis(ms),
        )
    }

    fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
        for _ in 0..400 {
            if ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out: {what}");
    }

    fn video(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, b"video").unwrap();
        p
    }

    #[test]
    fn a_burst_of_edits_is_written_once_after_the_last() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), 60);
        let v = video(dir.path(), "a.mp4");
        for n in 0..5 {
            let mut e = EditList::new(60.0);
            e.split(5.0 + f64::from(n));
            s.schedule(&v, Sidecar::new(&e, EditState::Editing));
        }
        assert!(sidecar::read(&v).unwrap().is_none(), "not written yet");
        wait_for("sidecar", || sidecar::read(&v).unwrap().is_some());
        let sc = sidecar::read(&v).unwrap().unwrap();
        assert_eq!(sc.segments[0].end, 9.0, "the last edit won");
        wait_for("index", || s.contains(&v));
        assert_eq!(std::fs::read(&v).unwrap(), b"video");
    }

    #[test]
    fn the_index_survives_a_restart_and_flush_writes_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let v = video(dir.path(), "a.mp4");
        {
            let s = store(dir.path(), 60_000);
            s.schedule(&v, Sidecar::new(&cut(true), EditState::Editing));
            assert!(s.list().is_empty());
            s.flush();
            assert_eq!(s.list().len(), 1);
        }
        let again = store(dir.path(), 60_000);
        let listed = again.list();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].exists);
        assert_eq!(listed[0].entry.path, v);
        assert!((listed[0].entry.kept - 20.0).abs() < 1e-9);
    }

    #[test]
    fn archive_restore_forget_and_discard() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), 60_000);
        let a = video(dir.path(), "a.mp4");
        let b = video(dir.path(), "b.mp4");
        s.save_now(&a, Sidecar::new(&cut(true), EditState::Editing));
        s.save_now(&b, Sidecar::new(&cut(true), EditState::Exported));

        s.set_state(&a, EditState::Archived);
        assert_eq!(
            sidecar::read(&a).unwrap().unwrap().state,
            EditState::Archived
        );
        let order: Vec<_> = s.list().into_iter().map(|l| l.entry.path).collect();
        assert_eq!(order, vec![b.clone(), a.clone()], "archived last");
        s.set_state(&a, EditState::Editing);
        assert_eq!(s.list().len(), 2);

        // Forgetting keeps the cuts next to the video, and "undo" puts the row back as it was.
        let before = sidecar::read(&b).unwrap().unwrap();
        s.forget(&b);
        assert!(!s.contains(&b));
        assert!(sidecar::read(&b).unwrap().is_some());
        assert!(s.relist(&b));
        assert!(s.contains(&b));
        let back = s.list().into_iter().find(|l| l.entry.path == b).unwrap();
        assert_eq!(back.entry.state, EditState::Exported);
        assert_eq!(
            sidecar::read(&b).unwrap().unwrap(),
            before,
            "nothing written"
        );
        s.forget(&b);

        // Discarding deletes them, and never the video.
        s.discard(&a).unwrap();
        assert!(!s.contains(&a));
        assert!(sidecar::read(&a).unwrap().is_none());
        assert!(a.is_file() && b.is_file());
        // A discarded edit cannot be put back on the list.
        assert!(!s.relist(&a));
        assert!(!s.contains(&a));
        assert!(s.list().is_empty());
    }

    #[test]
    fn a_waiting_save_counts_for_the_list_and_a_waiting_removal_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), 60_000);
        let a = video(dir.path(), "a.mp4");
        assert!(!s.has_any());
        s.schedule(&a, Sidecar::new(&cut(true), EditState::Editing));
        assert!(s.has_any() && s.list().is_empty());
        s.flush();
        assert!(s.has_any());
        s.schedule_remove(&a);
        assert!(s.has_any(), "still listed until the removal is done");
        s.flush();
        assert!(!s.has_any());
    }

    #[test]
    fn a_removal_takes_the_sidecar_and_the_entry_and_a_missing_video_is_flagged() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), 60_000);
        let a = video(dir.path(), "a.mp4");
        s.save_now(&a, Sidecar::new(&cut(true), EditState::Editing));
        std::fs::remove_file(&a).unwrap();
        assert!(!s.list()[0].exists);
        std::fs::write(&a, b"video").unwrap();
        s.schedule_remove(&a);
        s.flush();
        assert!(s.list().is_empty());
        assert!(sidecar::read(&a).unwrap().is_none());
    }

    #[test]
    fn a_broken_index_is_set_aside_and_unknown_fields_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data").join("video-edits.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"{ nope").unwrap();
        let s = store(dir.path(), 60_000);
        assert!(s.list().is_empty());
        assert!(std::fs::read_dir(file.parent().unwrap()).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".json.bad-")
        }));
        drop(s);

        let v = video(dir.path(), "a.mp4");
        let text = format!(
            r#"{{"version": 9, "later": true, "edits": [{{"path": {:?}, "state": "archived", "tags": [1]}}]}}"#,
            v.to_str().unwrap()
        );
        std::fs::write(&file, text).unwrap();
        let s = store(dir.path(), 60_000);
        assert_eq!(s.list()[0].entry.state, EditState::Archived);
        s.save_now(&v, Sidecar::new(&cut(true), EditState::Editing));
        let value: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(value["version"], 9);
        assert_eq!(value["later"], true);
        assert_eq!(value["edits"][0]["tags"][0], 1);
        assert_eq!(value["edits"][0]["state"], "editing");
    }

    #[test]
    fn a_discard_while_the_worker_writes_is_not_undone_by_it() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), 1);
        let a = video(dir.path(), "a.mp4");
        // The worker stops right before writing (with the disk lock held) and says so.
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let tx = Mutex::new(tx);
        *lock(&s.shared.before_write) = Some(Arc::new(move || {
            let _ = lock(&tx).send(());
            std::thread::sleep(Duration::from_millis(150));
        }));
        s.schedule(&a, Sidecar::new(&cut(true), EditState::Editing));
        rx.recv_timeout(Duration::from_secs(5))
            .expect("the worker took the job");
        // The worker holds the job now; the discard waits for its write and then removes it.
        s.discard(&a).unwrap();
        assert!(
            sidecar::read(&a).unwrap().is_none(),
            "the discarded edit came back"
        );
        assert!(!s.contains(&a));
    }

    /// `list` looks at the disk with no lock held: a save, a look at the list and the editor's
    /// flags go on while it waits on a video that is not there (or on a slow volume).
    #[test]
    fn the_list_looks_at_the_disk_without_holding_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let s = Arc::new(store(dir.path(), 60_000));
        let a = video(dir.path(), "a.mp4");
        let gone = video(dir.path(), "gone.mp4");
        s.save_now(&a, Sidecar::new(&cut(true), EditState::Editing));
        s.save_now(&gone, Sidecar::new(&cut(true), EditState::Archived));
        std::fs::remove_file(&gone).unwrap();
        let b = video(dir.path(), "b.mp4");
        let weak = Arc::downgrade(&s);
        let free = Arc::new(Mutex::new(Vec::<bool>::new()));
        let seen = free.clone();
        let b2 = b.clone();
        *lock(&s.shared.before_stat) = Some(Arc::new(move || {
            let Some(st) = weak.upgrade() else { return };
            let (tx, rx) = std::sync::mpsc::channel();
            let v = b2.clone();
            std::thread::spawn(move || {
                st.save_now(&v, Sidecar::new(&cut(true), EditState::Editing));
                let _ = st.has_any() && st.contains(&v);
                let _ = tx.send(());
            });
            lock(&seen).push(rx.recv_timeout(Duration::from_secs(5)).is_ok());
        }));
        let listed = s.list();
        *lock(&s.shared.before_stat) = None;
        assert_eq!(
            *lock(&free),
            vec![true, true],
            "a save went on during each look"
        );
        // The same answer as before: what was listed when it was called, missing ones flagged,
        // the archived last.
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].entry.path, a);
        assert!(listed[0].exists);
        assert_eq!(listed[1].entry.path, gone);
        assert!(!listed[1].exists);
        assert!(s.contains(&b));
        assert_eq!(s.list().len(), 3);
    }

    #[test]
    fn flush_one_waits_for_a_write_in_progress() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), 1);
        let a = video(dir.path(), "a.mp4");
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let tx = Mutex::new(tx);
        *lock(&s.shared.before_write) = Some(Arc::new(move || {
            let _ = lock(&tx).send(());
            std::thread::sleep(Duration::from_millis(150));
        }));
        s.schedule(&a, Sidecar::new(&cut(true), EditState::Editing));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // Nothing waits any more, but the write is not done: flush_one waits for it.
        s.flush_one(&a);
        assert!(
            sidecar::read(&a).unwrap().is_some(),
            "written when flush_one returns"
        );
        assert!(s.last_error(&a).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_written_is_reported() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path(), 60_000);
        let videos = dir.path().join("ro");
        std::fs::create_dir(&videos).unwrap();
        let a = video(&videos, "a.mp4");
        std::fs::set_permissions(&videos, std::fs::Permissions::from_mode(0o555)).unwrap();
        let r = s.try_save_now(&a, Sidecar::new(&cut(true), EditState::Editing));
        std::fs::set_permissions(&videos, std::fs::Permissions::from_mode(0o755)).unwrap();
        if r.is_ok() {
            eprintln!("skipped: the folder is writable anyway (running as root?)");
            return;
        }
        assert!(s.last_error(&a).is_some());

        assert!(!s.contains(&a), "not listed: nothing was written");
        // A write that works clears it.
        s.save_now(&a, Sidecar::new(&cut(true), EditState::Editing));
        assert!(s.last_error(&a).is_none());
    }

    #[test]
    fn broken_indexes_are_set_aside_side_by_side() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data").join("video-edits.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        for _ in 0..2 {
            std::fs::write(&file, b"{ nope").unwrap();
            drop(store(dir.path(), 60_000));
        }
        let bad = std::fs::read_dir(file.parent().unwrap())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains(".bad-")
            })
            .count();
        assert_eq!(bad, 2, "the second does not replace the first");
    }

    #[cfg(unix)]
    #[test]
    fn an_index_that_cannot_be_read_is_never_written_over() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data").join("video-edits.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, br#"{"version": 1, "edits": []}"#).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&file).is_ok() {
            eprintln!("skipped: the file can be read anyway (running as root?)");
            return;
        }
        let s = store(dir.path(), 60_000);
        let a = video(dir.path(), "a.mp4");
        s.save_now(&a, Sidecar::new(&cut(true), EditState::Editing));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            std::fs::read(&file).unwrap(),
            br#"{"version": 1, "edits": []}"#
        );
        // The edit itself is next to the video.
        assert!(sidecar::read(&a).unwrap().is_some());
    }
}
