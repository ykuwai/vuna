//! Photos that show the same picture (D-132): resized, recompressed, saved in another format,
//! turned by an EXIF tag, a little cropped.
//!
//! Every photo gets a perceptual hash (made by the caller, cached here in `photo_hash`). The
//! hashes are searched with a [`NearIndex`] and grouped like this: the photos are taken in the
//! order a keeper would be chosen (the larger file first), and each photo that is not in a group
//! yet becomes the centre of a new one, taking every other free photo within the radius of it.
//! Every member of a group is therefore close to the group's centre (never only to another
//! member), so a chain of shots that each differ a little from the next, as in a burst, does not
//! grow into one group. A photo is in at most one group, and a group has at most `MAX_GROUP`.
//!
//! Left out on purpose: pictures with almost no structure (a flat colour or a smooth sky has
//! hash bits made of rounding noise and would match anything), pairs whose width over height
//! differ by more than the similarity allows, and everything that cannot be decoded (RAW files,
//! which have no hash, so a RAW and the JPEG next to it are never offered as each other's copy).

use super::index::NearIndex;
use super::scan::{Control, Entry, OneFile, collapse_names, hash_content, stopped, unchanged};
use super::{
    FileCopy, FileInfo, Group, GroupKind, Phase, Progress, ScanContext, keep_order_photo, mtime_ns,
};
use crate::{Library, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The most photos in one group. A page of hundreds of tiles is no use for judging, and a
/// collection of near-blank pictures (screenshots of a white page) could otherwise make one group
/// of thousands. Photos beyond it start groups of their own.
const MAX_GROUP: usize = 48;

/// Pictures whose grey values vary less than this (standard deviation, 0 to 255) are not
/// compared by look.
pub const MIN_CONTRAST: u8 = 8;

/// A perceptual hash with what is needed to judge a match: the same as
/// `vuna_image::PerceptualHash`, which this crate does not depend on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhotoSig {
    /// 99 bits.
    pub bits: [u64; 2],
    /// Width over height of the upright picture.
    pub aspect: f32,
    /// Spread of the grey values, 0 to 255.
    pub contrast: u8,
}

impl PhotoSig {
    pub(super) fn to_bytes(self) -> [u8; 21] {
        let mut out = [0u8; 21];
        out[..8].copy_from_slice(&self.bits[0].to_le_bytes());
        out[8..16].copy_from_slice(&self.bits[1].to_le_bytes());
        out[16..20].copy_from_slice(&self.aspect.to_le_bytes());
        out[20] = self.contrast;
        out
    }

    pub(super) fn from_bytes(b: &[u8]) -> Option<PhotoSig> {
        let b: &[u8; 21] = b.try_into().ok()?;
        let aspect = f32::from_le_bytes(b[16..20].try_into().ok()?);
        if !aspect.is_finite() || aspect <= 0.0 {
            return None;
        }
        Some(PhotoSig {
            bits: [
                u64::from_le_bytes(b[..8].try_into().ok()?),
                u64::from_le_bytes(b[8..16].try_into().ok()?),
            ],
            aspect,
            contrast: b[20],
        })
    }

    /// Whether the picture has enough structure for its hash to mean something.
    pub fn comparable(&self) -> bool {
        self.contrast >= MIN_CONTRAST
    }
}

/// How alike two photos must look to be offered as copies of one picture. The numbers are bits
/// of the 99 that differ, and were chosen from measurements on synthetic scenes (see the tests
/// of `vuna-image` and `tests::similarity_thresholds_*`): strict keeps resizing, recompression
/// and format changes; normal also keeps a small crop and heavy recompression; loose reaches a
/// crop of about 4 percent on every side, and starts to merge shots of the same scene.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Similarity {
    Strict,
    #[default]
    Normal,
    Loose,
}

impl Similarity {
    pub const ALL: [Similarity; 3] = [Similarity::Strict, Similarity::Normal, Similarity::Loose];

    /// The most bits that may differ.
    pub const fn radius(self) -> u32 {
        match self {
            Similarity::Strict => 6,
            Similarity::Normal => 14,
            Similarity::Loose => 24,
        }
    }

    /// The most that the width over height of two photos may differ, as a ratio of the larger to
    /// the smaller (a resize that rounds to whole pixels stays well within 1.01).
    pub const fn aspect_ratio(self) -> f32 {
        match self {
            Similarity::Strict => 1.03,
            Similarity::Normal => 1.06,
            Similarity::Loose => 1.15,
        }
    }

    pub const fn index(self) -> i32 {
        match self {
            Similarity::Strict => 0,
            Similarity::Normal => 1,
            Similarity::Loose => 2,
        }
    }

    pub const fn from_index(i: i32) -> Similarity {
        match i {
            0 => Similarity::Strict,
            2 => Similarity::Loose,
            _ => Similarity::Normal,
        }
    }
}

/// What the photo part of a scan needs from the app.
pub struct PhotoScan<'a> {
    /// Which candidates are photos (the others are videos).
    pub is_photo: &'a dyn Fn(&Path) -> bool,
    /// Names the hash algorithm. Cached hashes of another name are made again.
    pub algo: &'a str,
    /// The perceptual hash of a photo, `None` when it cannot be decoded. Slow: it reads the
    /// file. The scan only calls it from its own thread, between its pauses.
    pub hash: &'a dyn Fn(&Path) -> Option<PhotoSig>,
    pub similarity: Similarity,
}

fn aspect_fits(a: &PhotoSig, b: &PhotoSig, ratio: f32) -> bool {
    let (hi, lo) = if a.aspect >= b.aspect {
        (a.aspect, b.aspect)
    } else {
        (b.aspect, a.aspect)
    };
    hi / lo <= ratio
}

/// Puts the photo groups found by the similarity step among the groups of identical files:
/// identical photos that landed in a group of look-alikes are listed there, not twice.
pub(super) fn merge(exact: &mut Vec<Group>, found: Vec<Group>) {
    let taken: std::collections::HashSet<&Path> = found
        .iter()
        .flat_map(|g| g.copies.iter())
        .flat_map(|c| {
            std::iter::once(c.path.as_path()).chain(c.aliases.iter().map(PathBuf::as_path))
        })
        .collect();
    let mut keep: Vec<Group> = Vec::new();
    for mut g in std::mem::take(exact) {
        if g.kind == GroupKind::Photo {
            g.copies.retain(|c| !taken.contains(c.path.as_path()));
        }
        if g.copies.len() > 1 {
            keep.push(g);
        }
    }
    keep.extend(found);
    *exact = keep;
}

impl Library {
    /// Groups the photos among `candidates` that show the same picture. `None` if cancelled.
    pub(super) fn group_similar_photos(
        &self,
        candidates: &[PathBuf],
        photos: &PhotoScan,
        ctx: &ScanContext,
        control: &Control,
    ) -> Result<Option<Vec<Group>>> {
        let Some(files) = list_photos(candidates, photos, ctx) else {
            return Ok(None);
        };
        let Some(hashed) = self.hash_photos(files, photos, ctx, control)? else {
            return Ok(None);
        };

        // The order a keeper would be chosen in: the larger file first (more pixels or less
        // compression), then the older, then the path, so the result never depends on the order
        // the candidates came in.
        let mut order: Vec<usize> = (0..hashed.len()).collect();
        order.sort_by(|&a, &b| {
            let (pa, pb) = (&hashed[a].file.primary, &hashed[b].file.primary);
            pb.size
                .cmp(&pa.size)
                .then_with(|| pa.mtime_ns.cmp(&pb.mtime_ns))
                .then_with(|| pa.path.cmp(&pb.path))
        });
        let mut rank = vec![0usize; hashed.len()];
        for (r, &i) in order.iter().enumerate() {
            rank[i] = r;
        }
        let radius = photos.similarity.radius();
        let ratio = photos.similarity.aspect_ratio();
        let mut index = NearIndex::build(hashed.iter().map(|h| h.sig.bits).collect(), radius);
        tracing::debug!(
            photos = hashed.len(),
            radius,
            strategy = ?index.strategy(),
            "photo similarity index"
        );
        let mut taken = vec![false; hashed.len()];
        let mut clusters: Vec<Vec<usize>> = Vec::new();
        let mut hits: Vec<(usize, u32)> = Vec::new();
        for (n, &seed) in order.iter().enumerate() {
            if n % 64 == 0 && stopped(ctx) {
                return Ok(None);
            }
            if taken[seed] {
                continue;
            }
            hits.clear();
            index.within(&hashed[seed].sig.bits, &mut hits);
            let mut near: Vec<(u32, usize)> = hits
                .iter()
                .filter(|&&(i, _)| {
                    i != seed && !taken[i] && aspect_fits(&hashed[seed].sig, &hashed[i].sig, ratio)
                })
                .map(|&(i, d)| (d, i))
                .collect();
            if near.is_empty() {
                continue;
            }
            // The closest to the centre stay; the others are free for groups of their own.
            near.sort_by_key(|&(d, i)| (d, rank[i]));
            near.truncate(MAX_GROUP - 1);
            let mut members: Vec<usize> = near.into_iter().map(|(_, i)| i).collect();
            members.sort_by_key(|&i| rank[i]);
            members.insert(0, seed);
            for &i in &members {
                taken[i] = true;
            }
            clusters.push(members);
        }

        let mut groups = Vec::new();
        for (n, members) in clusters.into_iter().enumerate() {
            if stopped(ctx) {
                return Ok(None);
            }
            (ctx.progress)(Progress {
                phase: Phase::Probing,
                done: n,
                total: 0,
            });
            let files: Vec<&OneFile> = members.iter().map(|&i| &hashed[i].file).collect();
            let Some(group) = self.build_similar_group(&files, ctx, control)? else {
                if stopped(ctx) {
                    return Ok(None);
                }
                continue;
            };
            groups.push(group);
        }
        Ok(Some(groups))
    }

    /// The perceptual hash of every photo, from the cache or made now. A photo that cannot be
    /// hashed, or has too little structure, is left out.
    fn hash_photos(
        &self,
        files: Vec<OneFile>,
        photos: &PhotoScan,
        ctx: &ScanContext,
        control: &Control,
    ) -> Result<Option<Vec<Hashed>>> {
        let total = files.len();
        let mut out = Vec::new();
        let mut last = Instant::now();
        for (n, file) in files.into_iter().enumerate() {
            if stopped(ctx) {
                return Ok(None);
            }
            if n % 16 == 0 || last.elapsed() > Duration::from_millis(200) {
                last = Instant::now();
                (ctx.progress)(Progress {
                    phase: Phase::Pictures,
                    done: n,
                    total,
                });
            }
            let p = &file.primary;
            let sig = match self.photo_sig(&p.path, p.size, p.mtime_ns, photos.algo)? {
                Some(cached) => cached,
                None => {
                    // A video playing, or the owner busy elsewhere: wait.
                    while (control.paused)() {
                        if stopped(ctx) {
                            return Ok(None);
                        }
                        std::thread::sleep(Duration::from_millis(250));
                    }
                    let started = Instant::now();
                    let sig = (photos.hash)(&p.path);
                    ctx.throttle.rest(started.elapsed());
                    if stopped(ctx) {
                        return Ok(None);
                    }
                    // Not recorded for a file that changed while it was read.
                    if !unchanged(p) {
                        continue;
                    }
                    self.put_photo_sig(&p.path, p.size, p.mtime_ns, photos.algo, sig.as_ref())?;
                    sig
                }
            };
            if let Some(sig) = sig.filter(PhotoSig::comparable) {
                out.push(Hashed { file, sig });
            }
        }
        (ctx.progress)(Progress {
            phase: Phase::Pictures,
            done: total,
            total,
        });
        Ok(Some(out))
    }

    /// The group for photos that look alike: the content hash of each (so cleanup can check that
    /// a file is still what was shown), what the probe knows of each, and the order to keep in.
    /// `None` if cancelled, or if fewer than two of them could be read.
    fn build_similar_group(
        &self,
        files: &[&OneFile],
        ctx: &ScanContext,
        control: &Control,
    ) -> Result<Option<Group>> {
        let mut copies: Vec<FileCopy> = Vec::new();
        for f in files {
            let p = &f.primary;
            let cached = self.scan_row(&p.path, p.size, p.mtime_ns)?;
            let full = match cached.as_ref().and_then(|r| r.full.clone()) {
                Some(h) => h,
                None => {
                    let Some(h) = hash_content(&p.path, p.size, control) else {
                        if stopped(ctx) {
                            return Ok(None);
                        }
                        continue;
                    };
                    if !unchanged(p) {
                        continue;
                    }
                    self.update_scan_row(&p.path, p.size, p.mtime_ns, |r| {
                        r.full = Some(h.clone())
                    })?;
                    h
                }
            };
            let info = match cached.filter(|r| r.probed) {
                Some(r) => FileInfo {
                    width: r.width,
                    height: r.height,
                    codec: r.codec,
                    duration: r.duration,
                },
                None => {
                    let found = (ctx.probe)(&p.path).unwrap_or_default();
                    let i = found.clone();
                    self.update_scan_row(&p.path, p.size, p.mtime_ns, |r| {
                        r.width = i.width;
                        r.height = i.height;
                        r.codec = i.codec;
                        r.duration = i.duration;
                        r.probed = true;
                    })?;
                    found
                }
            };
            copies.push(FileCopy {
                path: p.path.clone(),
                aliases: f.aliases.clone(),
                size: p.size,
                mtime_ns: p.mtime_ns,
                info,
                registered: ctx.roots.iter().any(|r| p.path.starts_with(r)),
                content: Some(full),
            });
        }
        if copies.len() < 2 {
            return Ok(None);
        }
        copies.sort_by(keep_order_photo);
        let same = copies.iter().all(|c| c.content == copies[0].content);
        let hash = if same {
            copies[0].content.clone().unwrap_or_default()
        } else {
            let first = copies.iter().map(|c| &c.path).min().unwrap();
            let key = blake3::hash(first.to_string_lossy().as_bytes()).to_hex();
            format!("near:{}", &key.as_str()[..16])
        };
        Ok(Some(Group {
            kind: GroupKind::Photo,
            similar: !same,
            hash,
            size: copies[0].size,
            media: None,
            copies,
        }))
    }
}

struct Hashed {
    file: OneFile,
    sig: PhotoSig,
}

/// The photo candidates that are files, one entry per file however many names it has. Entries
/// that are only symlinks to files not among the candidates are dropped, like for videos.
/// `None` if cancelled.
fn list_photos(
    candidates: &[PathBuf],
    photos: &PhotoScan,
    ctx: &ScanContext,
) -> Option<Vec<OneFile>> {
    let mut by_size: HashMap<u64, Vec<Entry>> = HashMap::new();
    let mut seen = std::collections::HashSet::new();
    for (i, path) in candidates.iter().enumerate() {
        if i % 256 == 0 && stopped(ctx) {
            return None;
        }
        if !(photos.is_photo)(path) || !seen.insert(path.clone()) {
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
    // Names of one file have one size, so collapsing within each size finds them all.
    let mut files: Vec<OneFile> = by_size.into_values().flat_map(collapse_names).collect();
    files.sort_by(|a, b| a.primary.path.cmp(&b.primary.path));
    Some(files)
}
