//! Exact duplicate files (D-069, requirements D1 to D4).
//!
//! The v1 fingerprint (`MediaId`) samples 3 MiB of a file, so it says two files are *probably*
//! the same, not that they are. A duplicate is decided in steps, each cheaper than the next:
//!
//! 1. Group the candidate files by size (one `stat` each).
//! 2. Within a size, collapse paths that are the same file (hard links, symlinks: same device and
//!    inode) into one *copy*. A file with two paths is not a duplicate of itself.
//! 3. Within a size, group the copies by v1 fingerprint (3 MiB read, cached).
//! 4. Confirm with a full-content BLAKE3 hash (streamed, throttled, cancelable, cached), and
//!    group by it. Only equal hashes are duplicates.
//!
//! Every result is cached in `file_scan` with the file's size and modification time, so an
//! unchanged file is never read again and an interrupted scan resumes where it stopped (per file;
//! a file cut off half way is hashed again from its start).
//!
//! This module only ever reads the files it is given. Choosing them (the library index and the
//! folders the user registered) is up to the caller. The one destructive step, sending copies
//! to the OS trash, goes through [`Trasher`], which cannot delete anything permanently, after
//! [`plan_cleanup`] and the fresh checks in [`execute_cleanup`].

use crate::{Error, Library, Result, db, fingerprint, path_to_db};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};
use vuna_core::MediaId;

/// Name recorded next to a full-content hash, so another algorithm can be added later.
const FULL_ALGO: &str = "blake3";

/// Read size when hashing a whole file.
const HASH_CHUNK: usize = 1 << 20;

// ---------------------------------------------------------------------------------------------
// File identity.

#[cfg(unix)]
mod ident {
    use std::fs::Metadata;
    use std::path::Path;

    /// Device and inode: two paths with the same value are one file.
    pub type FileId = (u64, u64);

    pub fn file_id(_path: &Path, meta: &Metadata) -> Option<FileId> {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    }
}

#[cfg(not(unix))]
mod ident {
    use std::fs::Metadata;
    use std::path::Path;

    /// Volume and file index (Windows), through the `same-file` crate.
    pub type FileId = same_file::Handle;

    pub fn file_id(path: &Path, _meta: &Metadata) -> Option<FileId> {
        same_file::Handle::from_path(path).ok()
    }
}

use ident::{FileId, file_id};

/// Whether two paths are the same file on disk (a hard link, or a symlink to it).
pub fn same_file(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    match (file_id(a, &ma), file_id(b, &mb)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------
// Public types.

/// What a probe of a video found. Every field may be unknown.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileInfo {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub codec: Option<String>,
    /// Seconds.
    pub duration: Option<f64>,
}

/// One file that has at least one identical file elsewhere.
#[derive(Debug, Clone, PartialEq)]
pub struct FileCopy {
    /// The path shown and, if chosen, trashed.
    pub path: PathBuf,
    /// Other paths of the very same file (hard links, symlinks). Not duplicates of it.
    pub aliases: Vec<PathBuf>,
    pub size: u64,
    /// Modification time, nanoseconds since the Unix epoch.
    pub mtime_ns: i64,
    pub info: FileInfo,
    /// Inside a folder the user registered.
    pub registered: bool,
}

impl FileCopy {
    /// The file has other names, so trashing this path would not remove it (a hard link) or
    /// would leave a dangling link (a symlink). Such a copy is never trashed.
    pub fn linked(&self) -> bool {
        !self.aliases.is_empty()
    }

    /// Average bits per second over the whole file, if the length is known.
    pub fn bitrate(&self) -> Option<u64> {
        let d = self.info.duration.filter(|d| *d > 0.0)?;
        Some((self.size as f64 * 8.0 / d) as u64)
    }

    fn pixels(&self) -> u64 {
        u64::from(self.info.width.unwrap_or(0)) * u64::from(self.info.height.unwrap_or(0))
    }
}

/// Files with identical content. `copies` is ordered best first: `copies[0]` is the one
/// proposed to keep ([`keep_order`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    /// Hash of the whole content (`blake3`).
    pub hash: String,
    pub size: u64,
    /// The v1 fingerprint all the copies share, i.e. the media whose bookmarks, position and
    /// favorite they all show (D2).
    pub media: Option<MediaId>,
    pub copies: Vec<FileCopy>,
}

impl Group {
    /// Bytes freed by trashing every copy but the first, not counting linked ones.
    pub fn reclaimable(&self) -> u64 {
        self.copies
            .iter()
            .skip(1)
            .filter(|c| !c.linked())
            .map(|c| c.size)
            .sum()
    }

    /// The copy at `path` (its own path or an alias).
    pub fn copy_at(&self, path: &Path) -> Option<&FileCopy> {
        self.copies
            .iter()
            .find(|c| c.path == path || c.aliases.iter().any(|a| a == path))
    }
}

/// Order of preference for the copy to keep, best first: the sharpest picture, then the higher
/// bitrate, then one inside a registered folder, then the oldest (the original rather than a
/// later copy), then the path, so equal files always come out in the same order. Copies that
/// are byte for byte the same share their resolution and bitrate, so for exact duplicates the
/// last three decide; the first two are for near duplicates (D5).
pub fn keep_order(a: &FileCopy, b: &FileCopy) -> std::cmp::Ordering {
    b.pixels()
        .cmp(&a.pixels())
        .then_with(|| b.bitrate().unwrap_or(0).cmp(&a.bitrate().unwrap_or(0)))
        .then_with(|| b.registered.cmp(&a.registered))
        .then_with(|| a.mtime_ns.cmp(&b.mtime_ns))
        .then_with(|| a.path.cmp(&b.path))
}

/// How the scan is throttled: after each read it sleeps so that reading takes at most `duty` of
/// the time (`1.0` never sleeps).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Throttle {
    pub duty: f32,
}

impl Throttle {
    pub const NONE: Throttle = Throttle { duty: 1.0 };

    fn rest(self, worked: Duration) {
        if self.duty >= 1.0 || self.duty <= 0.0 {
            return;
        }
        let rest = worked.as_secs_f64() * (1.0 / f64::from(self.duty) - 1.0);
        std::thread::sleep(Duration::from_secs_f64(rest.min(1.0)));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Looking at the files' sizes.
    Listing,
    /// Reading the 3 MiB samples of files of the same size.
    Sampling,
    /// Hashing whole files to confirm.
    Hashing,
    /// Asking the probe for resolution and codec.
    Probing,
}

/// "`done` of `total`" for the running phase. In [`Phase::Hashing`] the numbers count files, and
/// files hashed on an earlier run count as done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub done: usize,
    pub total: usize,
}

/// What a scan may lean on.
pub struct ScanContext<'a> {
    /// Set to stop the scan at the next chunk.
    pub cancel: &'a AtomicBool,
    /// While it returns true the scan waits (a video is playing).
    pub paused: &'a dyn Fn() -> bool,
    pub progress: &'a dyn Fn(Progress),
    /// Resolution and codec of a video, from the player. Called once per group.
    pub probe: &'a dyn Fn(&Path) -> Option<FileInfo>,
    /// The folders the user registered, as the paths of the candidates are spelled.
    pub roots: &'a [PathBuf],
    pub throttle: Throttle,
}

/// The result of [`Library::find_duplicates`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scan {
    /// Largest reclaimable size first, then by path.
    pub groups: Vec<Group>,
    /// The scan was cut short; `groups` is empty then (what was hashed stays cached).
    pub cancelled: bool,
}

// ---------------------------------------------------------------------------------------------
// The cache.

#[derive(Debug, Clone, Default)]
struct Row {
    quick: Option<String>,
    full: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    codec: Option<String>,
    duration: Option<f64>,
    probed: bool,
}

impl Library {
    /// The cached facts about `path`, if they were recorded for a file of this size and
    /// modification time.
    fn scan_row(&self, path: &Path, size: u64, mtime_ns: i64) -> Result<Option<Row>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT quick, full, width, height, codec, duration, probed
             FROM file_scan WHERE path = ?1 AND size = ?2 AND mtime_ns = ?3",
            params![path_to_db(path), size as i64, mtime_ns],
            |r| {
                Ok(Row {
                    quick: r.get(0)?,
                    full: r.get(1)?,
                    width: r.get(2)?,
                    height: r.get(3)?,
                    codec: r.get(4)?,
                    duration: r.get(5)?,
                    probed: r.get::<_, i64>(6)? != 0,
                })
            },
        )
        .optional()
        .map_err(db)
    }

    /// Changes the cached row of `path`; a row for another size or modification time is
    /// replaced by a fresh one.
    fn update_scan_row(
        &self,
        path: &Path,
        size: u64,
        mtime_ns: i64,
        change: impl FnOnce(&mut Row),
    ) -> Result<()> {
        let key = path_to_db(path);
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        let existing = tx
            .query_row(
                "SELECT quick, full, width, height, codec, duration, probed
                 FROM file_scan WHERE path = ?1 AND size = ?2 AND mtime_ns = ?3",
                params![key, size as i64, mtime_ns],
                |r| {
                    Ok(Row {
                        quick: r.get(0)?,
                        full: r.get(1)?,
                        width: r.get(2)?,
                        height: r.get(3)?,
                        codec: r.get(4)?,
                        duration: r.get(5)?,
                        probed: r.get::<_, i64>(6)? != 0,
                    })
                },
            )
            .optional()
            .map_err(db)?;
        let mut row = existing.unwrap_or_default();
        change(&mut row);
        tx.execute(
            "INSERT OR REPLACE INTO file_scan
                 (path, size, mtime_ns, quick, full, full_algo, width, height, codec, duration,
                  probed, scanned_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                key,
                size as i64,
                mtime_ns,
                row.quick,
                row.full,
                row.full.as_ref().map(|_| FULL_ALGO),
                row.width,
                row.height,
                row.codec,
                row.duration,
                i64::from(row.probed),
                crate::now(),
            ],
        )
        .map_err(db)?;
        tx.commit().map_err(db)
    }

    /// Forgets what was learned about `path` (it was trashed or is gone).
    pub fn forget_scan_path(&self, path: &Path) -> Result<()> {
        self.lock()
            .execute("DELETE FROM file_scan WHERE path = ?1", [path_to_db(path)])
            .map_err(db)?;
        Ok(())
    }

    /// Drops cached rows for files that no longer exist. Only database rows are touched.
    pub fn prune_scan_cache(&self) -> Result<usize> {
        let paths: Vec<String> = {
            let conn = self.lock();
            let mut stmt = conn.prepare("SELECT path FROM file_scan").map_err(db)?;
            stmt.query_map([], |r| r.get(0))
                .map_err(db)?
                .collect::<rusqlite::Result<_>>()
                .map_err(db)?
        };
        let gone: Vec<&String> = paths
            .iter()
            .filter(|p| matches!(std::fs::metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound))
            .collect();
        let conn = self.lock();
        for p in &gone {
            conn.execute("DELETE FROM file_scan WHERE path = ?1", [p])
                .map_err(db)?;
        }
        Ok(gone.len())
    }

    /// Finds the groups of identical files among `candidates` (see the module documentation).
    /// Blocking and slow on big libraries: call on a worker thread, at low priority.
    ///
    /// Only the given paths are read. Paths that do not exist, are not files, are empty or are
    /// unreadable are skipped without a word (no permission is nothing to report, L8).
    pub fn find_duplicates(&self, candidates: &[PathBuf], ctx: &ScanContext) -> Result<Scan> {
        let cancelled = Scan {
            groups: Vec::new(),
            cancelled: true,
        };
        let stop = || ctx.cancel.load(Ordering::Relaxed);

        // 1. Sizes.
        let mut by_size: HashMap<u64, Vec<Entry>> = HashMap::new();
        let mut seen = std::collections::HashSet::new();
        for (i, path) in candidates.iter().enumerate() {
            if i % 256 == 0 {
                if stop() {
                    return Ok(cancelled);
                }
                (ctx.progress)(Progress {
                    phase: Phase::Listing,
                    done: i,
                    total: candidates.len(),
                });
            }
            if !seen.insert(path.clone()) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(path) else {
                continue;
            };
            if !meta.is_file() || meta.len() == 0 {
                continue;
            }
            let symlink = std::fs::symlink_metadata(path)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false);
            by_size.entry(meta.len()).or_default().push(Entry {
                path: path.clone(),
                size: meta.len(),
                mtime_ns: mtime_ns(&meta),
                symlink,
            });
        }
        by_size.retain(|_, v| v.len() > 1);

        // 2. One copy per file, however many names it has.
        let mut files_by_size: Vec<Vec<OneFile>> = Vec::new();
        for (_, entries) in by_size {
            let files = collapse_names(entries);
            if files.len() > 1 {
                files_by_size.push(files);
            }
        }
        // Stable order, so a resumed scan goes the same way.
        files_by_size.sort_by(|a, b| a[0].primary.path.cmp(&b[0].primary.path));

        // 3. Samples: v1 fingerprints of files of the same size.
        let sampling_total: usize = files_by_size.iter().map(Vec::len).sum();
        let mut sampled = 0usize;
        let mut same_sample: Vec<(MediaId, Vec<OneFile>)> = Vec::new();
        for files in files_by_size {
            let mut by_id: HashMap<MediaId, Vec<OneFile>> = HashMap::new();
            for file in files {
                if stop() {
                    return Ok(cancelled);
                }
                sampled += 1;
                (ctx.progress)(Progress {
                    phase: Phase::Sampling,
                    done: sampled,
                    total: sampling_total,
                });
                let p = &file.primary;
                let cached = self
                    .scan_row(&p.path, p.size, p.mtime_ns)?
                    .and_then(|r| r.quick)
                    .and_then(|q| q.parse::<MediaId>().ok());
                let id = match cached {
                    Some(id) => id,
                    None => {
                        let started = Instant::now();
                        let Ok(id) = fingerprint(&p.path) else {
                            continue;
                        };
                        ctx.throttle.rest(started.elapsed());
                        // The file must not have changed while it was read.
                        if !unchanged(p) {
                            continue;
                        }
                        self.update_scan_row(&p.path, p.size, p.mtime_ns, |r| {
                            r.quick = Some(id.to_string());
                        })?;
                        id
                    }
                };
                by_id.entry(id).or_default().push(file);
            }
            for (id, group) in by_id {
                if group.len() > 1 {
                    same_sample.push((id, group));
                }
            }
        }
        same_sample.sort_by(|a, b| a.1[0].primary.path.cmp(&b.1[0].primary.path));

        // 4. Whole-content hashes.
        let hashing_total: usize = same_sample.iter().map(|(_, g)| g.len()).sum();
        let mut hashed = 0usize;
        let mut confirmed: Vec<(MediaId, Vec<(String, OneFile)>)> = Vec::new();
        for (id, files) in same_sample {
            let mut by_hash: HashMap<String, Vec<(String, OneFile)>> = HashMap::new();
            for file in files {
                let p = &file.primary;
                let cached = self
                    .scan_row(&p.path, p.size, p.mtime_ns)?
                    .and_then(|r| r.full);
                let hash = match cached {
                    Some(h) => h,
                    None => {
                        (ctx.progress)(Progress {
                            phase: Phase::Hashing,
                            done: hashed,
                            total: hashing_total,
                        });
                        let control = Control {
                            cancel: ctx.cancel,
                            paused: ctx.paused,
                            throttle: ctx.throttle,
                        };
                        let Some(h) = hash_content(&p.path, p.size, &control) else {
                            if stop() {
                                return Ok(cancelled);
                            }
                            // Unreadable or changed while read: not a duplicate of anything.
                            hashed += 1;
                            continue;
                        };
                        if !unchanged(p) {
                            hashed += 1;
                            continue;
                        }
                        self.update_scan_row(&p.path, p.size, p.mtime_ns, |r| {
                            r.full = Some(h.clone());
                        })?;
                        h
                    }
                };
                hashed += 1;
                (ctx.progress)(Progress {
                    phase: Phase::Hashing,
                    done: hashed,
                    total: hashing_total,
                });
                by_hash.entry(hash.clone()).or_default().push((hash, file));
            }
            for (_, group) in by_hash {
                if group.len() > 1 {
                    confirmed.push((id.clone(), group));
                }
            }
        }

        // 5. Groups, with what the probe knows.
        let mut groups = Vec::new();
        for (n, (media, files)) in confirmed.into_iter().enumerate() {
            if stop() {
                return Ok(cancelled);
            }
            (ctx.progress)(Progress {
                phase: Phase::Probing,
                done: n,
                total: 0,
            });
            let hash = files[0].0.clone();
            let size = files[0].1.primary.size;
            // The copies are the same bytes, so one probe serves them all.
            let mut info: Option<FileInfo> = None;
            for (_, f) in &files {
                let p = &f.primary;
                if let Some(r) = self.scan_row(&p.path, p.size, p.mtime_ns)?
                    && r.probed
                {
                    info = Some(FileInfo {
                        width: r.width,
                        height: r.height,
                        codec: r.codec,
                        duration: r.duration,
                    });
                    break;
                }
            }
            let info = match info {
                Some(i) => i,
                None => {
                    let found = (ctx.probe)(&files[0].1.primary.path).unwrap_or_default();
                    for (_, f) in &files {
                        let p = &f.primary;
                        let i = found.clone();
                        self.update_scan_row(&p.path, p.size, p.mtime_ns, |r| {
                            r.width = i.width;
                            r.height = i.height;
                            r.codec = i.codec;
                            r.duration = i.duration;
                            r.probed = true;
                        })?;
                    }
                    found
                }
            };
            let mut copies: Vec<FileCopy> = files
                .into_iter()
                .map(|(_, f)| {
                    let registered = ctx.roots.iter().any(|r| f.primary.path.starts_with(r));
                    FileCopy {
                        path: f.primary.path,
                        aliases: f.aliases,
                        size: f.primary.size,
                        mtime_ns: f.primary.mtime_ns,
                        info: info.clone(),
                        registered,
                    }
                })
                .collect();
            copies.sort_by(keep_order);
            groups.push(Group {
                hash,
                size,
                media: Some(media),
                copies,
            });
        }
        sort_groups(&mut groups);
        Ok(Scan {
            groups,
            cancelled: false,
        })
    }
}

/// Largest reclaimable size first, then by the path of the copy to keep.
pub fn sort_groups(groups: &mut [Group]) {
    groups.sort_by(|a, b| {
        b.reclaimable()
            .cmp(&a.reclaimable())
            .then_with(|| a.copies[0].path.cmp(&b.copies[0].path))
    });
}

#[derive(Debug, Clone)]
struct Entry {
    path: PathBuf,
    size: u64,
    mtime_ns: i64,
    symlink: bool,
}

/// One file on disk with every path it was found under. `primary` is a real path (not a
/// symlink); the others are aliases.
struct OneFile {
    primary: Entry,
    aliases: Vec<PathBuf>,
}

/// Groups `entries` (all one size) by the file they name. A group with only symlinks has no
/// real path among the candidates and is dropped: it would be a link to a file we were not
/// given.
fn collapse_names(mut entries: Vec<Entry>) -> Vec<OneFile> {
    entries.sort_by(|a, b| a.symlink.cmp(&b.symlink).then_with(|| a.path.cmp(&b.path)));
    let mut ids: Vec<(FileId, OneFile)> = Vec::new();
    for e in entries {
        let Ok(meta) = std::fs::metadata(&e.path) else {
            continue;
        };
        let Some(id) = file_id(&e.path, &meta) else {
            continue;
        };
        match ids.iter_mut().find(|(other, _)| *other == id) {
            Some((_, f)) => f.aliases.push(e.path),
            None if e.symlink => {}
            None => ids.push((
                id,
                OneFile {
                    primary: e,
                    aliases: Vec::new(),
                },
            )),
        }
    }
    ids.into_iter().map(|(_, f)| f).collect()
}

fn mtime_ns(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .map(|t| match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i64,
            Err(e) => -(e.duration().as_nanos() as i64),
        })
        .unwrap_or(0)
}

/// The file still has the size and modification time it was listed with.
fn unchanged(e: &Entry) -> bool {
    std::fs::metadata(&e.path).is_ok_and(|m| m.len() == e.size && mtime_ns(&m) == e.mtime_ns)
}

// ---------------------------------------------------------------------------------------------
// Hashing.

struct Control<'a> {
    cancel: &'a AtomicBool,
    paused: &'a dyn Fn() -> bool,
    throttle: Throttle,
}

/// BLAKE3 of the whole file, read in 1 MiB chunks. `None` if the scan was cancelled, the file
/// cannot be read, or it is not `size` bytes long.
fn hash_content(path: &Path, size: u64, control: &Control) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; HASH_CHUNK];
    let mut total = 0u64;
    loop {
        while (control.paused)() {
            if control.cancel.load(Ordering::Relaxed) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if control.cancel.load(Ordering::Relaxed) {
            return None;
        }
        let started = Instant::now();
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
        control.throttle.rest(started.elapsed());
    }
    (total == size).then(|| hasher.finalize().to_hex().to_string())
}

/// The full-content hash of a file read right now, bypassing the cache. Used to re-verify a
/// copy before it is trashed. `None` if it cannot be read, is not `size` bytes, or `cancel` is
/// set.
pub fn hash_file_now(path: &Path, size: u64, cancel: &AtomicBool) -> Option<String> {
    hash_content(
        path,
        size,
        &Control {
            cancel,
            paused: &|| false,
            throttle: Throttle::NONE,
        },
    )
}

// ---------------------------------------------------------------------------------------------
// Cleanup: sending copies to the trash.

/// The only thing that can be done to a file here: send it to the OS trash, from where the user
/// can restore it. There is deliberately no way to delete, and the implementation must never
/// fall back to deleting when the trash is unavailable.
pub trait Trasher {
    fn send_to_trash(&self, path: &Path) -> std::result::Result<(), String>;
}

/// Why a cleanup was refused or a copy left alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Nothing was chosen to trash.
    NothingChosen,
    /// The file to keep is not one of the group's copies.
    KeepNotInGroup,
    /// A chosen file is not one of the group's copies.
    NotInGroup(PathBuf),
    /// The file to keep was chosen for trashing.
    KeepChosen,
    /// Trashing all of them would leave no copy.
    WouldRemoveLastCopy,
    /// The file has other names (a hard link or symlink), so removing this one frees nothing
    /// or leaves a dangling link.
    Linked(PathBuf),
    /// The file is open in a tab or window.
    Playing(PathBuf),
    /// The file is gone.
    Missing(PathBuf),
    /// Its size or modification time is not what the scan saw.
    Changed(PathBuf),
    /// Its content is not the same as the kept file's.
    ContentDiffers(PathBuf),
    /// It is the same file as the kept one.
    SameAsKept(PathBuf),
}

/// A checked choice: keep `keep`, trash `victims`.
#[derive(Debug, Clone, PartialEq)]
pub struct CleanupPlan {
    pub keep: PathBuf,
    pub victims: Vec<PathBuf>,
    /// Bytes the victims take.
    pub bytes: u64,
}

/// Checks a choice against the group's data, without touching any file: at least one copy is
/// left (the kept one), none chosen is the kept one, is linked or is `playing`.
pub fn plan_cleanup(
    group: &Group,
    keep: &Path,
    victims: &[PathBuf],
    playing: &dyn Fn(&Path) -> bool,
) -> std::result::Result<CleanupPlan, Refusal> {
    let kept = group
        .copies
        .iter()
        .find(|c| c.path == keep)
        .ok_or(Refusal::KeepNotInGroup)?;
    if victims.is_empty() {
        return Err(Refusal::NothingChosen);
    }
    let mut bytes = 0;
    let mut chosen: Vec<&FileCopy> = Vec::new();
    for v in victims {
        let copy = group
            .copies
            .iter()
            .find(|c| c.path == *v)
            .ok_or_else(|| Refusal::NotInGroup(v.clone()))?;
        if copy.path == kept.path {
            return Err(Refusal::KeepChosen);
        }
        if chosen.iter().any(|c| c.path == copy.path) {
            continue;
        }
        if copy.linked() {
            return Err(Refusal::Linked(copy.path.clone()));
        }
        if playing(&copy.path) || copy.aliases.iter().any(|a| playing(a)) {
            return Err(Refusal::Playing(copy.path.clone()));
        }
        bytes += copy.size;
        chosen.push(copy);
    }
    // The kept copy is never among the chosen, so this only fails for a corrupt group, but the
    // rule is worth stating where it is enforced.
    if chosen.len() >= group.copies.len() {
        return Err(Refusal::WouldRemoveLastCopy);
    }
    Ok(CleanupPlan {
        keep: kept.path.clone(),
        victims: chosen.iter().map(|c| c.path.clone()).collect(),
        bytes,
    })
}

/// What [`execute_cleanup`] did, per file.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    pub trashed: Vec<PathBuf>,
    /// Not touched, and why.
    pub refused: Vec<(PathBuf, Refusal)>,
    /// The trash failed; the file is untouched.
    pub failed: Vec<(PathBuf, String)>,
}

/// Sends the plan's victims to the trash, one by one, each only after a fresh check that does
/// not use the cache: the kept file still exists with the size and modification time the scan
/// saw and hashes (now) to the group's hash; the victim does too and is not the same file as
/// the kept one; and `playing` says it is not open. Anything that fails a check is left where
/// it is. After a copy is trashed the library's records of its path follow the kept copy (the
/// history and favorites keep pointing at a file that exists).
///
/// Blocking (it reads the files): call on a worker thread.
pub fn execute_cleanup(
    lib: &Library,
    group: &Group,
    plan: &CleanupPlan,
    trasher: &dyn Trasher,
    playing: &dyn Fn(&Path) -> bool,
    cancel: &AtomicBool,
) -> Outcome {
    let mut out = Outcome::default();
    let Some(kept) = group.copies.iter().find(|c| c.path == plan.keep) else {
        out.refused.extend(
            plan.victims
                .iter()
                .map(|v| (v.clone(), Refusal::KeepNotInGroup)),
        );
        return out;
    };
    // The file that stays must be exactly what the group says.
    let keep_ok = matches_scan(&kept.path, kept)
        && hash_file_now(&kept.path, kept.size, cancel).as_deref() == Some(group.hash.as_str());
    if !keep_ok {
        let reason = if std::fs::metadata(&kept.path).is_err() {
            Refusal::Missing(kept.path.clone())
        } else {
            Refusal::Changed(kept.path.clone())
        };
        out.refused
            .extend(plan.victims.iter().map(|v| (v.clone(), reason.clone())));
        return out;
    }
    let mut remaining = group.copies.len();
    for victim in &plan.victims {
        let refuse = |out: &mut Outcome, why: Refusal| out.refused.push((victim.clone(), why));
        // Never the last copy, whatever the plan says.
        if remaining <= 1 {
            refuse(&mut out, Refusal::WouldRemoveLastCopy);
            continue;
        }
        let Some(copy) = group.copies.iter().find(|c| c.path == *victim) else {
            refuse(&mut out, Refusal::NotInGroup(victim.clone()));
            continue;
        };
        if copy.linked() {
            refuse(&mut out, Refusal::Linked(victim.clone()));
            continue;
        }
        if playing(victim) {
            refuse(&mut out, Refusal::Playing(victim.clone()));
            continue;
        }
        if same_file(victim, &kept.path) {
            refuse(&mut out, Refusal::SameAsKept(victim.clone()));
            continue;
        }
        let Ok(meta) = std::fs::metadata(victim) else {
            refuse(&mut out, Refusal::Missing(victim.clone()));
            continue;
        };
        if !meta.is_file() || !matches_scan(victim, copy) {
            refuse(&mut out, Refusal::Changed(victim.clone()));
            continue;
        }
        if hash_file_now(victim, copy.size, cancel).as_deref() != Some(group.hash.as_str()) {
            refuse(&mut out, Refusal::ContentDiffers(victim.clone()));
            continue;
        }
        // The last look before the move: a video may have been opened while hashing.
        if playing(victim) {
            refuse(&mut out, Refusal::Playing(victim.clone()));
            continue;
        }
        match trasher.send_to_trash(victim) {
            Ok(()) => {
                remaining -= 1;
                out.trashed.push(victim.clone());
                if let Err(e) = lib.rename_path(victim, &kept.path) {
                    tracing::warn!("cleanup: library update for {}: {e}", victim.display());
                }
                if let Err(e) = lib.forget_scan_path(victim) {
                    tracing::warn!("cleanup: scan cache for {}: {e}", victim.display());
                }
            }
            Err(e) => out.failed.push((victim.clone(), e)),
        }
    }
    out
}

/// The file at `path` has the size and modification time recorded in `copy`.
fn matches_scan(path: &Path, copy: &FileCopy) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|m| m.is_file() && m.len() == copy.size && mtime_ns(&m) == copy.mtime_ns)
}

impl From<Refusal> for Error {
    fn from(r: Refusal) -> Self {
        Error::InvalidInput(format!("{r:?}"))
    }
}

#[cfg(test)]
mod tests;
