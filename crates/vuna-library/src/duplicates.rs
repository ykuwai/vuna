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

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, UNIX_EPOCH};
use vuna_core::MediaId;

mod cache;
mod cleanup;
mod scan;

pub use cleanup::{CleanupPlan, Outcome, Refusal, Trasher, execute_cleanup, plan_cleanup};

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
}

/// Order of preference for the copy to keep, best first: the sharpest picture, then the higher
/// bitrate, then one inside a registered folder, then the oldest (the original rather than a
/// later copy), then the path, so equal files always come out in the same order. Copies that
/// are byte for byte the same share their resolution and bitrate, so for exact duplicates the
/// last three decide; the first two are for near duplicates (D5).
pub(crate) fn keep_order(a: &FileCopy, b: &FileCopy) -> std::cmp::Ordering {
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

impl Scan {
    fn cancelled() -> Scan {
        Scan {
            groups: Vec::new(),
            cancelled: true,
        }
    }
}

/// Largest reclaimable size first, then by the path of the copy to keep.
pub(crate) fn sort_groups(groups: &mut [Group]) {
    groups.sort_by(|a, b| {
        b.reclaimable()
            .cmp(&a.reclaimable())
            .then_with(|| a.copies[0].path.cmp(&b.copies[0].path))
    });
}

/// A file's modification time in nanoseconds since the epoch, 0 when the system has none: the
/// number the library compares in `file_scan` and `image_scan` rows. Callers that list a
/// folder use this one so their numbers match the stored ones.
pub fn mtime_ns(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .map(|t| match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i64,
            Err(e) => -(e.duration().as_nanos() as i64),
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
