//! Photo duplicates (D-132): grouping by perceptual hash, no false merges, the cache, and the
//! cleanup of a group of similar photos. The hash is faked: a test photo is a file whose first
//! bytes are the hash, the aspect, the contrast and the size in pixels, so what is under test is
//! the grouping and not the decoder (that is `vuna-image`'s test, against real pictures).

use super::*;
use crate::Library;
use crate::test_support::{bytes, open_temp, write};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

/// A fixed spread of 99 bits for "a picture"; a different `n` is a different picture.
fn bits_of(n: u64) -> [u64; 2] {
    let mut z = n.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(1);
    let mut next = || {
        z ^= z >> 30;
        z = z.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z ^= z >> 27;
        z = z.wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    [next(), next() & ((1 << 35) - 1)]
}

/// `bits` with its first `flips` bits turned over.
fn off_by(bits: [u64; 2], flips: u32) -> [u64; 2] {
    let mut out = bits;
    for b in 0..flips as usize {
        out[b / 64] ^= 1 << (b % 64);
    }
    out
}

struct Pic {
    bits: [u64; 2],
    aspect: f32,
    contrast: u8,
    w: u32,
    h: u32,
    /// Total length of the file.
    len: usize,
    /// Changes the bytes (so equal sizes do not mean equal files).
    seed: u8,
}

impl Pic {
    fn new(bits: [u64; 2], len: usize) -> Pic {
        Pic {
            bits,
            aspect: 1.5,
            contrast: 40,
            w: 3000,
            h: 2000,
            len,
            seed: 1,
        }
    }

    fn write(&self, path: &Path) -> PathBuf {
        let mut data = Vec::new();
        data.extend_from_slice(&self.bits[0].to_le_bytes());
        data.extend_from_slice(&self.bits[1].to_le_bytes());
        data.extend_from_slice(&self.aspect.to_le_bytes());
        data.push(self.contrast);
        data.extend_from_slice(&self.w.to_le_bytes());
        data.extend_from_slice(&self.h.to_le_bytes());
        data.extend(bytes(self.len - data.len(), self.seed));
        write(path, &data)
    }
}

fn read_sig(path: &Path) -> Option<PhotoSig> {
    let data = std::fs::read(path).ok()?;
    if data.len() < 21 || data.starts_with(b"BROKEN") {
        return None;
    }
    Some(PhotoSig {
        bits: [
            u64::from_le_bytes(data[..8].try_into().ok()?),
            u64::from_le_bytes(data[8..16].try_into().ok()?),
        ],
        aspect: f32::from_le_bytes(data[16..20].try_into().ok()?),
        contrast: data[20],
    })
}

fn read_dims(path: &Path) -> Option<FileInfo> {
    let data = std::fs::read(path).ok()?;
    if data.len() < 29 || data.starts_with(b"BROKEN") {
        return None;
    }
    Some(FileInfo {
        width: Some(u32::from_le_bytes(data[21..25].try_into().ok()?)),
        height: Some(u32::from_le_bytes(data[25..29].try_into().ok()?)),
        codec: Some("fake".into()),
        duration: None,
    })
}

fn is_photo(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("jpg" | "png" | "heic")
    )
}

struct Counter {
    hashed: Cell<usize>,
    probed: Cell<usize>,
    seen: RefCell<Vec<PathBuf>>,
}

impl Counter {
    fn new() -> Counter {
        Counter {
            hashed: Cell::new(0),
            probed: Cell::new(0),
            seen: RefCell::new(Vec::new()),
        }
    }
}

fn run(
    lib: &Library,
    files: &[PathBuf],
    similarity: Similarity,
    algo: &str,
    count: &Counter,
    cancel: &AtomicBool,
) -> Scan {
    let hash = |p: &Path| {
        count.hashed.set(count.hashed.get() + 1);
        count.seen.borrow_mut().push(p.to_path_buf());
        read_sig(p)
    };
    let probe = |p: &Path| {
        count.probed.set(count.probed.get() + 1);
        read_dims(p)
    };
    lib.find_duplicates(
        files,
        &ScanContext {
            cancel,
            paused: &|| false,
            progress: &|_| {},
            probe: &probe,
            roots: &[],
            throttle: Throttle::NONE,
            photos: Some(PhotoScan {
                is_photo: &is_photo,
                algo,
                hash: &hash,
                similarity,
            }),
        },
    )
    .unwrap()
}

fn scan_with(lib: &Library, files: &[PathBuf], similarity: Similarity) -> Scan {
    run(
        lib,
        files,
        similarity,
        "test-v1",
        &Counter::new(),
        &AtomicBool::new(false),
    )
}

fn names(g: &Group) -> Vec<String> {
    let mut v: Vec<String> = g
        .copies
        .iter()
        .map(|c| c.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn sets(scan: &Scan) -> Vec<Vec<String>> {
    let mut v: Vec<_> = scan.groups.iter().map(names).collect();
    v.sort();
    v
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// The invariant every result must keep: a path (or one of its aliases) is in one group only.
fn assert_disjoint(scan: &Scan) {
    let mut seen = HashSet::new();
    for g in &scan.groups {
        assert!(g.copies.len() >= 2, "a group of one");
        for c in &g.copies {
            for p in std::iter::once(&c.path).chain(&c.aliases) {
                assert!(seen.insert(p.clone()), "{} is in two groups", p.display());
            }
        }
    }
}

#[test]
fn look_alikes_group_by_threshold_and_unrelated_pictures_do_not() {
    let (_d, lib) = open_temp();
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let a = bits_of(1);
    let files = vec![
        Pic::new(a, 9000).write(&r.join("a/orig.jpg")),
        Pic::new(off_by(a, 3), 5000).write(&r.join("b/resized.jpg")),
        Pic::new(off_by(a, 11), 4000).write(&r.join("c/recompressed.png")),
        Pic::new(off_by(a, 22), 3000).write(&r.join("d/cropped.heic")),
        Pic::new(bits_of(2), 8000).write(&r.join("e/other.jpg")),
        Pic::new(bits_of(3), 7000).write(&r.join("e/another.jpg")),
    ];
    let strict = scan_with(&lib, &files, Similarity::Strict);
    assert_eq!(sets(&strict), [s(&["orig.jpg", "resized.jpg"])]);
    let normal = scan_with(&lib, &files, Similarity::Normal);
    assert_eq!(
        sets(&normal),
        [s(&["orig.jpg", "recompressed.png", "resized.jpg"])]
    );
    let loose = scan_with(&lib, &files, Similarity::Loose);
    assert_eq!(
        sets(&loose),
        [s(&[
            "cropped.heic",
            "orig.jpg",
            "recompressed.png",
            "resized.jpg"
        ])]
    );
    for scan in [&strict, &normal, &loose] {
        assert_disjoint(scan);
        let g = &scan.groups[0];
        assert_eq!((g.kind, g.similar), (GroupKind::Photo, true));
        assert!(g.hash.starts_with("near:"));
        assert!(g.media.is_none());
        // The suggested keeper is the biggest picture, not the one the scan met first.
        assert!(g.copies[0].path.ends_with("orig.jpg"));
    }
}

#[test]
fn a_chain_of_shots_does_not_become_one_group() {
    let (_d, lib) = open_temp();
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    // a to b 10 bits, b to c 10 bits, a to c 20 bits: c is not a copy of a.
    let a = bits_of(5);
    let b = off_by(a, 10);
    let mut c = b;
    for bit in 40..50 {
        c[bit / 64] ^= 1 << (bit % 64);
    }
    assert_eq!((a[0] ^ c[0]).count_ones() + (a[1] ^ c[1]).count_ones(), 20);
    let files = vec![
        Pic::new(a, 9000).write(&r.join("a.jpg")),
        Pic::new(b, 8000).write(&r.join("b.jpg")),
        Pic::new(c, 7000).write(&r.join("c.jpg")),
    ];
    let found = scan_with(&lib, &files, Similarity::Normal);
    // The centre is the largest file, a; b is within 14 of it, c is not.
    assert_eq!(sets(&found), [s(&["a.jpg", "b.jpg"])]);
    assert_disjoint(&found);
}

#[test]
fn different_shapes_flat_pictures_and_failures_are_never_merged() {
    let (_d, lib) = open_temp();
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let a = bits_of(7);
    let mut square = Pic::new(a, 5000);
    square.aspect = 1.0;
    let mut flat1 = Pic::new(a, 6000);
    flat1.contrast = 2;
    let mut flat2 = Pic::new(a, 6500);
    flat2.contrast = 2;
    let files = vec![
        Pic::new(a, 9000).write(&r.join("wide.jpg")),
        square.write(&r.join("square.jpg")),
        flat1.write(&r.join("flat1.jpg")),
        flat2.write(&r.join("flat2.jpg")),
        write(
            &r.join("broken1.jpg"),
            &[b"BROKEN".as_slice(), &[1; 200]].concat(),
        ),
        write(
            &r.join("broken2.jpg"),
            &[b"BROKEN".as_slice(), &[2; 300]].concat(),
        ),
    ];
    let found = scan_with(&lib, &files, Similarity::Loose);
    assert!(found.groups.is_empty(), "{:?}", sets(&found));
}

#[test]
fn identical_photos_are_an_exact_group_and_inside_a_look_alike_group_they_are_listed_once() {
    let (_d, lib) = open_temp();
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let a = bits_of(9);
    let orig = Pic::new(a, 9000);
    let files = vec![
        orig.write(&r.join("one/orig.jpg")),
        orig.write(&r.join("two/orig copy.jpg")),
    ];
    // Only byte-identical photos: an exact group, with the full hash as its key.
    let exact = scan_with(&lib, &files, Similarity::Normal);
    assert_eq!(exact.groups.len(), 1);
    let g = &exact.groups[0];
    assert_eq!((g.kind, g.similar), (GroupKind::Photo, false));
    assert!(!g.hash.starts_with("near:"));
    assert_eq!(g.copies[0].content.as_deref(), Some(g.hash.as_str()));

    // A smaller look-alike joins them: one group of three, similar, not two groups.
    let mut files = files;
    files.push(Pic::new(off_by(a, 4), 4000).write(&r.join("three/small.jpg")));
    let found = scan_with(&lib, &files, Similarity::Normal);
    assert_eq!(found.groups.len(), 1, "{:?}", sets(&found));
    assert_eq!(names(&found.groups[0]).len(), 3);
    assert!(found.groups[0].similar);
    assert_disjoint(&found);

    // Without photo scanning (a video-only scan) photos are not touched at all.
    let probe = |_: &Path| None;
    let video_only = lib
        .find_duplicates(
            &files,
            &ScanContext {
                cancel: &AtomicBool::new(false),
                paused: &|| false,
                progress: &|_| {},
                probe: &probe,
                roots: &[],
                throttle: Throttle::NONE,
                photos: None,
            },
        )
        .unwrap();
    assert!(video_only.groups.iter().all(|g| g.kind == GroupKind::Video));
}

#[test]
fn videos_and_photos_stay_in_their_own_groups() {
    let (_d, lib) = open_temp();
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let a = bits_of(11);
    let video = bytes(9000, 3);
    let files = vec![
        write(&r.join("a/clip.mp4"), &video),
        write(&r.join("b/clip copy.mp4"), &video),
        Pic::new(a, 9000).write(&r.join("a/pic.jpg")),
        Pic::new(off_by(a, 2), 5000).write(&r.join("b/pic small.jpg")),
    ];
    let found = scan_with(&lib, &files, Similarity::Normal);
    let kinds: HashMap<Vec<String>, GroupKind> =
        found.groups.iter().map(|g| (names(g), g.kind)).collect();
    assert_eq!(kinds[&s(&["clip copy.mp4", "clip.mp4"])], GroupKind::Video);
    assert_eq!(kinds[&s(&["pic small.jpg", "pic.jpg"])], GroupKind::Photo);
    assert_eq!(found.groups.len(), 2);
}

#[cfg(unix)]
#[test]
fn a_hard_link_is_one_photo_not_a_copy_of_itself() {
    let (_d, lib) = open_temp();
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let a = Pic::new(bits_of(13), 9000).write(&r.join("a.jpg"));
    let link = r.join("a link.jpg");
    std::fs::hard_link(&a, &link).unwrap();
    assert!(
        scan_with(&lib, &[a.clone(), link.clone()], Similarity::Loose)
            .groups
            .is_empty()
    );
    let small = Pic::new(off_by(bits_of(13), 2), 4000).write(&r.join("small.jpg"));
    let found = scan_with(&lib, &[a.clone(), link, small], Similarity::Normal);
    assert_eq!(found.groups.len(), 1);
    let copy = found.groups[0]
        .copies
        .iter()
        .find(|c| c.path == a || c.aliases.contains(&a))
        .unwrap();
    assert_eq!(copy.aliases.len(), 1);
    assert_disjoint(&found);
}

#[test]
fn hashes_are_cached_by_path_size_mtime_and_algorithm() {
    let (_d, lib) = open_temp();
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let a = bits_of(15);
    let files = vec![
        Pic::new(a, 9000).write(&r.join("a.jpg")),
        Pic::new(off_by(a, 2), 5000).write(&r.join("b.jpg")),
        write(
            &r.join("broken.jpg"),
            &[b"BROKEN".as_slice(), &[1; 100]].concat(),
        ),
    ];
    let cancel = AtomicBool::new(false);
    let first = Counter::new();
    let one = run(&lib, &files, Similarity::Normal, "test-v1", &first, &cancel);
    assert_eq!(
        first.hashed.get(),
        3,
        "every photo once, the broken one too"
    );
    assert_eq!(one.groups.len(), 1);

    // A rescan reads nothing again, not even the file that failed.
    let second = Counter::new();
    let two = run(
        &lib,
        &files,
        Similarity::Normal,
        "test-v1",
        &second,
        &cancel,
    );
    assert_eq!(second.hashed.get(), 0);
    assert_eq!(second.probed.get(), 0);
    assert_eq!(sets(&two), sets(&one));
    // Another similarity needs no new hashes either.
    let third = Counter::new();
    run(&lib, &files, Similarity::Strict, "test-v1", &third, &cancel);
    assert_eq!(third.hashed.get(), 0);

    // A changed file is hashed again, the others are not.
    let t = UNIX_EPOCH + Duration::from_secs(1_500_000_000);
    std::fs::File::options()
        .write(true)
        .open(&files[1])
        .unwrap()
        .set_modified(t)
        .unwrap();
    let fourth = Counter::new();
    run(
        &lib,
        &files,
        Similarity::Normal,
        "test-v1",
        &fourth,
        &cancel,
    );
    assert_eq!(*fourth.seen.borrow(), [files[1].clone()]);

    // A new algorithm name makes them all again.
    let fifth = Counter::new();
    run(&lib, &files, Similarity::Normal, "test-v2", &fifth, &cancel);
    assert_eq!(fifth.hashed.get(), 3);

    // Rows of files that are gone are pruned with the scan cache.
    std::fs::remove_file(&files[0]).unwrap();
    assert!(lib.prune_scan_cache().unwrap() >= 1);
    let left: i64 = lib
        .lock()
        .query_row("SELECT COUNT(*) FROM photo_hash", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 2);
}

#[test]
fn a_cancelled_photo_scan_stops_and_keeps_what_it_hashed() {
    let (_d, lib) = open_temp();
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let files: Vec<PathBuf> = (0..6)
        .map(|n| Pic::new(bits_of(20 + n), 5000 + n as usize).write(&r.join(format!("{n}.jpg"))))
        .collect();
    let cancel = AtomicBool::new(false);
    let count = Cell::new(0);
    let hash = |p: &Path| {
        count.set(count.get() + 1);
        if count.get() == 3 {
            cancel.store(true, Ordering::Relaxed);
        }
        read_sig(p)
    };
    let probe = |_: &Path| None;
    let result = lib
        .find_duplicates(
            &files,
            &ScanContext {
                cancel: &cancel,
                paused: &|| false,
                progress: &|_| {},
                probe: &probe,
                roots: &[],
                throttle: Throttle::NONE,
                photos: Some(PhotoScan {
                    is_photo: &is_photo,
                    algo: "test-v1",
                    hash: &hash,
                    similarity: Similarity::Normal,
                }),
            },
        )
        .unwrap();
    assert!(result.cancelled && result.groups.is_empty());
    assert_eq!(count.get(), 3);
    let cached: i64 = lib
        .lock()
        .query_row("SELECT COUNT(*) FROM photo_hash", [], |r| r.get(0))
        .unwrap();
    assert!(cached >= 2, "what was hashed stays cached, {cached}");
}

#[test]
fn the_keeper_is_the_sharpest_then_the_largest_then_the_oldest() {
    let copy = |name: &str, w: u32, h: u32, size: u64, mtime: i64| FileCopy {
        path: PathBuf::from(name),
        aliases: vec![],
        size,
        mtime_ns: mtime,
        info: FileInfo {
            width: Some(w),
            height: Some(h),
            ..FileInfo::default()
        },
        registered: false,
        content: None,
    };
    let mut c = [
        copy("/z/small-new", 1000, 700, 900, 9),
        copy("/z/big-light", 4000, 3000, 2_000, 5),
        copy("/z/big-heavy", 4000, 3000, 6_000, 8),
        copy("/z/big-heavy-old", 4000, 3000, 6_000, 1),
        copy("/a/big-heavy-old", 4000, 3000, 6_000, 1),
    ];
    c.sort_by(keep_order_photo);
    let order: Vec<_> = c.iter().map(|c| c.path.to_str().unwrap()).collect();
    assert_eq!(
        order,
        [
            "/a/big-heavy-old",
            "/z/big-heavy-old",
            "/z/big-heavy",
            "/z/big-light",
            "/z/small-new"
        ]
    );
}

#[test]
fn a_crowd_of_look_alikes_is_split_into_groups_of_a_manageable_size() {
    let (_d, lib) = open_temp();
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    // 130 different files that all look the same (as near-blank screenshots would).
    let files: Vec<PathBuf> = (0..130usize)
        .map(|n| Pic::new(bits_of(3), 4000 + n).write(&r.join(format!("{n:03}.png"))))
        .collect();
    let found = scan_with(&lib, &files, Similarity::Normal);
    assert_disjoint(&found);
    let sizes: Vec<usize> = found.groups.iter().map(|g| g.copies.len()).collect();
    assert!(sizes.iter().all(|&n| (2..=48).contains(&n)), "{sizes:?}");
    assert_eq!(sizes.iter().sum::<usize>(), 130, "{sizes:?}");
}

#[test]
fn many_photos_group_correctly_through_the_index() {
    // 300 pictures in 100 families of three (a copy a few bits off, and one further off):
    // every family is found and nothing else, whichever index strategy the size picks.
    let (_d, lib) = open_temp();
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let mut files = Vec::new();
    for n in 0..100u64 {
        let base = bits_of(1000 + n);
        files.push(Pic::new(base, 9000).write(&r.join(format!("{n}-a.jpg"))));
        files.push(Pic::new(off_by(base, 3), 6000).write(&r.join(format!("{n}-b.jpg"))));
        files.push(Pic::new(off_by(base, 9), 4000).write(&r.join(format!("{n}-c.jpg"))));
    }
    let found = scan_with(&lib, &files, Similarity::Normal);
    assert_disjoint(&found);
    assert_eq!(found.groups.len(), 100);
    for g in &found.groups {
        let family: HashSet<String> = g
            .copies
            .iter()
            .map(|c| {
                c.path.file_name().unwrap().to_string_lossy()[..c
                    .path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .find('-')
                    .unwrap()]
                    .to_string()
            })
            .collect();
        assert_eq!(family.len(), 1, "{:?}", names(g));
        assert_eq!(g.copies.len(), 3);
    }
}

// ---------------------------------------------------------------------------------------------
// Cleanup of a group of similar photos.

struct Bin {
    dir: PathBuf,
}

impl Trasher for Bin {
    fn send_to_trash(&self, path: &Path) -> std::result::Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        std::fs::rename(path, self.dir.join(path.file_name().unwrap())).map_err(|e| e.to_string())
    }
}

fn similar_group(lib: &Library, r: &Path) -> (Group, Vec<PathBuf>) {
    let a = bits_of(31);
    let files = vec![
        Pic::new(a, 9000).write(&r.join("keep.jpg")),
        Pic::new(off_by(a, 3), 5000).write(&r.join("small.jpg")),
        Pic::new(off_by(a, 5), 4000).write(&r.join("tiny.png")),
    ];
    let found = scan_with(lib, &files, Similarity::Normal);
    assert_eq!(found.groups.len(), 1);
    let g = found.groups[0].clone();
    assert!(g.similar);
    assert!(g.copies[0].path.ends_with("keep.jpg"));
    (g, files)
}

#[test]
fn a_similar_group_is_cleaned_up_against_what_was_shown_not_a_shared_hash() {
    let (_d, lib) = open_temp();
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let (g, _) = similar_group(&lib, r);
    let keep = r.join("keep.jpg");
    let victims = vec![r.join("small.jpg"), r.join("tiny.png")];
    let plan = plan_cleanup(&g, &keep, &victims, &|_| false).unwrap();
    let bin = Bin { dir: r.join("bin") };
    let out = execute_cleanup(&lib, &g, &plan, &bin, &|_| false, &AtomicBool::new(false));
    assert_eq!(out.trashed.len(), 2, "{out:?}");
    assert!(out.refused.is_empty() && out.failed.is_empty());
    assert!(keep.exists() && !victims[0].exists() && !victims[1].exists());
    assert!(r.join("bin/small.jpg").exists());
}

#[test]
fn a_similar_group_refuses_a_victim_or_a_keeper_that_changed_after_the_scan() {
    let (_d, lib) = open_temp();
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let (g, _) = similar_group(&lib, r);
    let keep = r.join("keep.jpg");
    let small = r.join("small.jpg");
    // Same size, same modification time, different bytes: only the content check can tell.
    let size = std::fs::metadata(&small).unwrap().len();
    let mtime = std::fs::metadata(&small).unwrap().modified().unwrap();
    let mut data = std::fs::read(&small).unwrap();
    let last = data.len() - 1;
    data[last] ^= 0xff;
    std::fs::write(&small, &data).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&small)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    assert_eq!(std::fs::metadata(&small).unwrap().len(), size);

    let plan = plan_cleanup(&g, &keep, std::slice::from_ref(&small), &|_| false).unwrap();
    let bin = Bin { dir: r.join("bin") };
    let out = execute_cleanup(&lib, &g, &plan, &bin, &|_| false, &AtomicBool::new(false));
    assert!(out.trashed.is_empty());
    assert_eq!(
        out.refused,
        [(small.clone(), Refusal::ContentDiffers(small.clone()))]
    );
    assert!(small.exists());

    // The kept file replaced by something else: nothing at all is trashed.
    let kept_mtime = std::fs::metadata(&keep).unwrap().modified().unwrap();
    let mut kd = std::fs::read(&keep).unwrap();
    let last = kd.len() - 1;
    kd[last] ^= 0xff;
    std::fs::write(&keep, &kd).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&keep)
        .unwrap()
        .set_modified(kept_mtime)
        .unwrap();
    let tiny = r.join("tiny.png");
    let plan = plan_cleanup(&g, &keep, std::slice::from_ref(&tiny), &|_| false).unwrap();
    let out = execute_cleanup(&lib, &g, &plan, &bin, &|_| false, &AtomicBool::new(false));
    assert!(out.trashed.is_empty() && tiny.exists());
    assert!(matches!(out.refused[0].1, Refusal::Changed(_)));
}

#[test]
fn trashing_a_different_picture_does_not_move_the_kept_files_history() {
    let (_d, lib) = open_temp();
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    let (g, _) = similar_group(&lib, r);
    let keep = r.join("keep.jpg");
    let small = r.join("small.jpg");
    let media_small = crate::fingerprint(&small).unwrap();
    lib.record_open(&media_small, &small, "small", None)
        .unwrap();
    let plan = plan_cleanup(&g, &keep, std::slice::from_ref(&small), &|_| false).unwrap();
    let bin = Bin { dir: r.join("bin") };
    let out = execute_cleanup(&lib, &g, &plan, &bin, &|_| false, &AtomicBool::new(false));
    assert_eq!(out.trashed.len(), 1);
    // The small picture is another file than the kept one: its record stays with it.
    assert_eq!(lib.paths(&media_small).unwrap(), [small]);
}
