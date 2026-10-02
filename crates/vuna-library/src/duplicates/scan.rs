//! Finding the groups of identical files: sizes, then samples, then whole-content hashes.

use super::{
    FileCopy, FileId, FileInfo, Group, GroupKind, Phase, Progress, Scan, ScanContext, Throttle,
    file_id, keep_order, keep_order_photo, mtime_ns, sort_groups,
};
use crate::{Library, Result, fingerprint};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use vuna_core::MediaId;

/// Read size when hashing a whole file.
const HASH_CHUNK: usize = 1 << 20;

impl Library {
    /// Finds the groups of identical files among `candidates` (see the module documentation).
    /// Blocking and slow on big libraries: call on a worker thread, at low priority.
    ///
    /// Only the given paths are read. Paths that do not exist, are not files, are empty or are
    /// unreadable are skipped without a word (no permission is nothing to report, L8).
    pub fn find_duplicates(&self, candidates: &[PathBuf], ctx: &ScanContext) -> Result<Scan> {
        // Each stage gives `None` when the scan was cancelled.
        let control = Control::of(ctx);
        let Some(by_size) = list_by_size(candidates, ctx) else {
            return Ok(Scan::cancelled());
        };
        let Some(same_sample) = self.group_by_sample(by_size, ctx)? else {
            return Ok(Scan::cancelled());
        };
        let Some(confirmed) = self.group_by_hash(same_sample, ctx, &control)? else {
            return Ok(Scan::cancelled());
        };
        let Some(mut groups) = self.build_groups(confirmed, ctx)? else {
            return Ok(Scan::cancelled());
        };
        if let Some(photos) = &ctx.photos {
            let Some(found) = self.group_similar_photos(candidates, photos, ctx, &control)? else {
                return Ok(Scan::cancelled());
            };
            super::photos::merge(&mut groups, found);
        }
        sort_groups(&mut groups);
        Ok(Scan {
            groups,
            cancelled: false,
        })
    }

    /// Step 3: within each size, the files that share a v1 fingerprint.
    fn group_by_sample(
        &self,
        files_by_size: Vec<Vec<OneFile>>,
        ctx: &ScanContext,
    ) -> Result<Option<Vec<SameSample>>> {
        let total: usize = files_by_size.iter().map(Vec::len).sum();
        let mut sampled = 0usize;
        let mut same_sample: Vec<SameSample> = Vec::new();
        for files in files_by_size {
            let mut by_id: HashMap<MediaId, Vec<OneFile>> = HashMap::new();
            for file in files {
                if stopped(ctx) {
                    return Ok(None);
                }
                sampled += 1;
                (ctx.progress)(Progress {
                    phase: Phase::Sampling,
                    done: sampled,
                    total,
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
            for (media, files) in by_id {
                if files.len() > 1 {
                    same_sample.push(SameSample { media, files });
                }
            }
        }
        same_sample.sort_by(|a, b| a.files[0].primary.path.cmp(&b.files[0].primary.path));
        Ok(Some(same_sample))
    }

    /// Step 4: within each same-sample group, the files whose whole content hashes the same.
    fn group_by_hash(
        &self,
        same_sample: Vec<SameSample>,
        ctx: &ScanContext,
        control: &Control,
    ) -> Result<Option<Vec<Confirmed>>> {
        let total: usize = same_sample.iter().map(|g| g.files.len()).sum();
        let mut hashed = 0usize;
        let mut confirmed: Vec<Confirmed> = Vec::new();
        for SameSample { media, files } in same_sample {
            let mut by_hash: HashMap<String, Vec<OneFile>> = HashMap::new();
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
                            total,
                        });
                        let Some(h) = hash_content(&p.path, p.size, control) else {
                            if stopped(ctx) {
                                return Ok(None);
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
                    total,
                });
                by_hash.entry(hash).or_default().push(file);
            }
            for (hash, files) in by_hash {
                if files.len() > 1 {
                    confirmed.push(Confirmed {
                        media: media.clone(),
                        hash,
                        files,
                    });
                }
            }
        }
        Ok(Some(confirmed))
    }

    /// Step 5: the groups, with what the probe knows.
    fn build_groups(
        &self,
        confirmed: Vec<Confirmed>,
        ctx: &ScanContext,
    ) -> Result<Option<Vec<Group>>> {
        let mut groups = Vec::new();
        for (n, Confirmed { media, hash, files }) in confirmed.into_iter().enumerate() {
            if stopped(ctx) {
                return Ok(None);
            }
            (ctx.progress)(Progress {
                phase: Phase::Probing,
                done: n,
                total: 0,
            });
            let size = files[0].primary.size;
            let kind = match &ctx.photos {
                Some(p) if (p.is_photo)(&files[0].primary.path) => GroupKind::Photo,
                _ => GroupKind::Video,
            };
            let info = self.probe_group(&files, ctx)?;
            let content = hash.clone();
            let mut copies: Vec<FileCopy> = files
                .into_iter()
                .map(|f| {
                    let registered = ctx.roots.iter().any(|r| f.primary.path.starts_with(r));
                    FileCopy {
                        path: f.primary.path,
                        aliases: f.aliases,
                        size: f.primary.size,
                        mtime_ns: f.primary.mtime_ns,
                        info: info.clone(),
                        registered,
                        content: Some(content.clone()),
                    }
                })
                .collect();
            copies.sort_by(match kind {
                GroupKind::Video => keep_order,
                GroupKind::Photo => keep_order_photo,
            });
            groups.push(Group {
                kind,
                similar: false,
                hash,
                size,
                media: Some(media),
                copies,
            });
        }
        Ok(Some(groups))
    }

    /// The copies are the same bytes, so one probe serves them all: the cached one if any copy
    /// has it, else a fresh probe of the first, cached for every copy.
    pub(super) fn probe_group(&self, files: &[OneFile], ctx: &ScanContext) -> Result<FileInfo> {
        for f in files {
            let p = &f.primary;
            if let Some(r) = self.scan_row(&p.path, p.size, p.mtime_ns)?
                && r.probed
            {
                return Ok(FileInfo {
                    width: r.width,
                    height: r.height,
                    codec: r.codec,
                    duration: r.duration,
                });
            }
        }
        let found = (ctx.probe)(&files[0].primary.path).unwrap_or_default();
        for f in files {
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
        Ok(found)
    }
}

pub(super) fn stopped(ctx: &ScanContext) -> bool {
    ctx.cancel.load(Ordering::Relaxed)
}

/// Step 1 and 2: the candidates that are files, one entry per file (however many names it has),
/// grouped by size; only sizes with more than one file are kept. `None` if cancelled.
fn list_by_size(candidates: &[PathBuf], ctx: &ScanContext) -> Option<Vec<Vec<OneFile>>> {
    let mut by_size: HashMap<u64, Vec<Entry>> = HashMap::new();
    let mut seen = std::collections::HashSet::new();
    for (i, path) in candidates.iter().enumerate() {
        if i % 256 == 0 {
            if stopped(ctx) {
                return None;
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

    let mut files_by_size: Vec<Vec<OneFile>> = Vec::new();
    for (_, entries) in by_size {
        let files = collapse_names(entries);
        if files.len() > 1 {
            files_by_size.push(files);
        }
    }
    // Stable order, so a resumed scan goes the same way.
    files_by_size.sort_by(|a, b| a[0].primary.path.cmp(&b[0].primary.path));
    Some(files_by_size)
}

/// Files of one size that share a v1 fingerprint.
struct SameSample {
    media: MediaId,
    files: Vec<OneFile>,
}

/// Files whose whole content has this hash.
struct Confirmed {
    media: MediaId,
    hash: String,
    files: Vec<OneFile>,
}

#[derive(Debug, Clone)]
pub(super) struct Entry {
    pub(super) path: PathBuf,
    pub(super) size: u64,
    pub(super) mtime_ns: i64,
    pub(super) symlink: bool,
}

/// One file on disk with every path it was found under. `primary` is a real path (not a
/// symlink); the others are aliases.
pub(super) struct OneFile {
    pub(super) primary: Entry,
    pub(super) aliases: Vec<PathBuf>,
}

/// Groups `entries` (all one size) by the file they name. A group with only symlinks has no
/// real path among the candidates and is dropped: it would be a link to a file we were not
/// given.
pub(super) fn collapse_names(mut entries: Vec<Entry>) -> Vec<OneFile> {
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

/// The file still has the size and modification time it was listed with.
pub(super) fn unchanged(e: &Entry) -> bool {
    std::fs::metadata(&e.path).is_ok_and(|m| m.len() == e.size && mtime_ns(&m) == e.mtime_ns)
}

pub(super) struct Control<'a> {
    pub(super) cancel: &'a AtomicBool,
    pub(super) paused: &'a dyn Fn() -> bool,
    pub(super) throttle: Throttle,
}

impl<'a> Control<'a> {
    fn of(ctx: &ScanContext<'a>) -> Self {
        Control {
            cancel: ctx.cancel,
            paused: ctx.paused,
            throttle: ctx.throttle,
        }
    }
}

/// BLAKE3 of the whole file, read in 1 MiB chunks. `None` if the scan was cancelled, the file
/// cannot be read, or it is not `size` bytes long.
pub(super) fn hash_content(path: &Path, size: u64, control: &Control) -> Option<String> {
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
pub(crate) fn hash_file_now(path: &Path, size: u64, cancel: &AtomicBool) -> Option<String> {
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
