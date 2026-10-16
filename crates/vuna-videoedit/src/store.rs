//! Which videos have an edit in progress, and saving their sidecars without hammering the disk.
//!
//! The sidecar next to a video ([`sidecar`]) is the edit itself. This store adds two things:
//! a small index of the videos that have one, kept in a file of the app's own (so the "Video
//! editing" page lists them without searching any folder), and a debounce, so a burst of edits
//! writes the sidecar once, a moment after the last one. The index and the sidecars are replaced
//! atomically. Nothing here touches a video.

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
}

struct Shared {
    index_file: PathBuf,
    debounce: Duration,
    inner: Mutex<Inner>,
    wake: Condvar,
    /// Held while a job touches the disk, so a discard cannot be undone by a save in flight.
    io: Mutex<()>,
}

/// The index and the debounced saver. One per process; cheap to share by reference.
pub struct EditStore {
    shared: Arc<Shared>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl EditStore {
    /// A store whose index is `index_file`, read now. A file that cannot be read as an index is
    /// set aside (`.bad`) and the index starts empty.
    pub fn new(index_file: PathBuf) -> EditStore {
        EditStore::with_debounce(index_file, DEBOUNCE)
    }

    pub fn with_debounce(index_file: PathBuf, debounce: Duration) -> EditStore {
        let file = load_index(&index_file);
        let shared = Arc::new(Shared {
            index_file,
            debounce,
            inner: Mutex::new(Inner {
                file,
                pending: HashMap::new(),
                closed: false,
            }),
            wake: Condvar::new(),
            io: Mutex::new(()),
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

    /// Writes the sidecar of `video` now (and drops its waiting save).
    pub fn save_now(&self, video: &Path, sc: Sidecar) {
        lock(&self.shared.inner).pending.remove(video);
        apply(&self.shared, video, Job::Save(Box::new(sc)));
    }

    /// Does everything that waits now.
    pub fn flush(&self) {
        let jobs: Vec<_> = lock(&self.shared.inner).pending.drain().collect();
        for (video, (job, _)) in jobs {
            apply(&self.shared, &video, job);
        }
    }

    /// Does what waits for `video` now.
    pub fn flush_one(&self, video: &Path) {
        let job = lock(&self.shared.inner).pending.remove(video);
        if let Some((job, _)) = job {
            apply(&self.shared, video, job);
        }
    }

    /// Takes `video` off the list. Its sidecar stays next to it (opening the video in the
    /// editor still finds the cuts).
    pub fn forget(&self, video: &Path) {
        let _io = lock(&self.shared.io);
        let mut g = lock(&self.shared.inner);
        g.pending.remove(video);
        if remove_entry(&mut g.file, video) {
            self.shared.write_index(&g.file);
        }
    }

    /// Takes `video` off the list and deletes its sidecar: the edit is gone. The video is not
    /// touched.
    pub fn discard(&self, video: &Path) -> io::Result<()> {
        let _io = lock(&self.shared.io);
        let mut g = lock(&self.shared.inner);
        g.pending.remove(video);
        let removed = sidecar::remove(video);
        if removed.is_ok() && remove_entry(&mut g.file, video) {
            self.shared.write_index(&g.file);
        }
        removed
    }

    /// Changes the state of the work on `video` (archive, restore, exported), in the sidecar when
    /// there is one and in the index.
    pub fn set_state(&self, video: &Path, state: EditState) {
        self.flush_one(video);
        let _io = lock(&self.shared.io);
        let mut g = lock(&self.shared.inner);
        let entry = match sidecar::read(video) {
            Ok(Some(mut sc)) => {
                sc.state = state;
                sc.modified = sidecar::now_secs();
                if let Err(e) = sidecar::write(video, &sc) {
                    tracing::warn!("edit of {} not saved: {e}", video.display());
                }
                Some(IndexEntry::of(video, &sc))
            }
            _ => g.file.edits.iter().find(|e| e.path == video).cloned(),
        };
        if let Some(mut entry) = entry {
            entry.state = state;
            upsert(&mut g.file, entry);
            self.shared.write_index(&g.file);
        }
    }

    /// The listed videos: the ones being worked on first, the archived ones last, each group
    /// newest first.
    pub fn list(&self) -> Vec<Listed> {
        let mut out: Vec<Listed> = lock(&self.shared.inner)
            .file
            .edits
            .iter()
            .map(|e| Listed {
                exists: e.path.is_file(),
                entry: e.clone(),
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
    fn write_index(&self, file: &IndexFile) {
        let out = IndexFile {
            version: file.version.max(INDEX_VERSION),
            edits: file.edits.clone(),
            extra: file.extra.clone(),
        };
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

fn load_index(path: &Path) -> IndexFile {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return IndexFile::default(),
        Err(e) => {
            tracing::warn!("list of video edits not read: {e}");
            return IndexFile::default();
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(file) => file,
        Err(e) => {
            tracing::warn!("list of video edits is not valid, set aside: {e}");
            let mut bad = path.as_os_str().to_os_string();
            bad.push(".bad");
            let _ = std::fs::rename(path, bad);
            IndexFile::default()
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
/// not written).
fn apply(shared: &Shared, video: &Path, job: Job) {
    let _io = lock(&shared.io);
    match job {
        Job::Save(sc) => {
            if let Err(e) = sidecar::write(video, &sc) {
                tracing::warn!("edit of {} not saved: {e}", video.display());
                return;
            }
            let mut g = lock(&shared.inner);
            upsert(&mut g.file, IndexEntry::of(video, &sc));
            shared.write_index(&g.file);
        }
        Job::Remove => {
            if let Err(e) = sidecar::remove(video) {
                tracing::warn!("edit of {} not removed: {e}", video.display());
                return;
            }
            let mut g = lock(&shared.inner);
            if remove_entry(&mut g.file, video) {
                shared.write_index(&g.file);
            }
        }
    }
}

fn run(shared: Arc<Shared>) {
    let mut g = lock(&shared.inner);
    loop {
        if g.closed {
            return;
        }
        let now = Instant::now();
        let due: Vec<PathBuf> = g
            .pending
            .iter()
            .filter(|(_, (_, at))| *at <= now)
            .map(|(p, _)| p.clone())
            .collect();
        if !due.is_empty() {
            let jobs: Vec<_> = due
                .into_iter()
                .filter_map(|p| g.pending.remove(&p).map(|(job, _)| (p, job)))
                .collect();
            drop(g);
            for (video, job) in jobs {
                apply(&shared, &video, job);
            }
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

        // Forgetting keeps the cuts next to the video.
        s.forget(&b);
        assert!(!s.contains(&b));
        assert!(sidecar::read(&b).unwrap().is_some());

        // Discarding deletes them, and never the video.
        s.discard(&a).unwrap();
        assert!(!s.contains(&a));
        assert!(sidecar::read(&a).unwrap().is_none());
        assert!(a.is_file() && b.is_file());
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
        assert!(file.with_extension("json.bad").is_file());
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
}
