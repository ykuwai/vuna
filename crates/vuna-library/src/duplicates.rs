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
//! Photos (D-132) go through the same four steps, and then a fifth that finds the same picture
//! saved another way (`photos`): a perceptual hash of each photo (cached in `photo_hash`), an
//! index (`index`) that finds hashes within a radius without comparing every pair, and groups of
//! photos that look alike. A group of those is *similar*, not identical: it is listed for the
//! user to judge, and what goes to the trash is checked against what was shown, never against a
//! shared content hash.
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
mod index;
mod photos;
mod scan;

pub use cleanup::{CleanupPlan, Outcome, Refusal, Trasher, execute_cleanup, plan_cleanup};
pub use photos::{MIN_CONTRAST, PhotoScan, PhotoSig, Similarity};

// ---------------------------------------------------------------------------------------------
// File identity.

#[cfg(unix)]
mod ident {
    use std::fs::Metadata;
    use std::path::Path;

    /// Device and inode: two paths with the same value are one file.
    pub(super) type FileId = (u64, u64);

    pub(super) fn file_id(_path: &Path, meta: &Metadata) -> Option<FileId> {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    }
}

#[cfg(not(unix))]
mod ident {
    use std::fs::Metadata;
    use std::path::Path;

    /// Volume and file index (Windows), through the `same-file` crate.
    pub(super) type FileId = same_file::Handle;

    pub(super) fn file_id(path: &Path, _meta: &Metadata) -> Option<FileId> {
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
    /// BLAKE3 of the whole file as the scan saw it. In a group of identical files it is the
    /// group's hash; in a group of similar photos it is what that very file hashed to, which
    /// cleanup checks again before the file is touched.
    pub content: Option<String>,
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

/// What the files of a group are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupKind {
    Video,
    Photo,
}

/// Files with identical content, or (`similar`) photos of the same picture. `copies` is ordered
/// best first: `copies[0]` is the one proposed to keep ([`keep_order`], [`keep_order_photo`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub kind: GroupKind,
    /// The photos look alike but their bytes differ (resized, recompressed, another format).
    /// Always false for a video. The copies' `content` hashes then differ.
    pub similar: bool,
    /// Hash of the whole content (`blake3`) of identical files. For a group of similar photos a
    /// key that starts with `near:` and names the group, stable while its first path stays.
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

/// The order for photos, best first: the most pixels, then the larger file (the less
/// compressed), then one inside a registered folder, then the oldest, then the path.
pub(crate) fn keep_order_photo(a: &FileCopy, b: &FileCopy) -> std::cmp::Ordering {
    b.pixels()
        .cmp(&a.pixels())
        .then_with(|| b.size.cmp(&a.size))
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
    /// Making the perceptual hash of each photo (the long step of a photo scan).
    Pictures,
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
    /// Resolution and codec of a video or photo. Called once per group of identical files, and
    /// once per file of a group of similar photos.
    pub probe: &'a dyn Fn(&Path) -> Option<FileInfo>,
    /// The folders the user registered, as the paths of the candidates are spelled.
    pub roots: &'a [PathBuf],
    pub throttle: Throttle,
    /// Look at photos too (the candidates that `is_photo` accepts); without it every candidate
    /// is treated as a video, as before.
    pub photos: Option<PhotoScan<'a>>,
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
mod photo_tests;
#[cfg(test)]
mod tests;
