//! The flat listing of a folder and everything below it (D-132): the "include subfolders" view
//! of a folder page. This file holds the parts that decide something and need no window or
//! library: the bounded, cancellable walk of the tree, the order of the result, and the caption
//! that says which subfolder a file is in.
//!
//! The walk is depth first, and in each folder it lists the folder's own files before it goes
//! into the subfolders. That is exactly "relative folder, then name", so a listing by name
//! arrives already in its final order and a page that shows it as it comes only ever appends.

use super::media_tree::is_system_folder;
use super::{MediaKind, MediaKinds, file_name, natural_cmp};
use crate::home::FolderSort;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// The most files a flat listing holds. A tree with more shows its first files (in the order of
/// the listing) and says so.
pub const MAX_ITEMS: usize = 50_000;
/// The same limit for a removable volume, which may be slow and is only read for the page the
/// user opened (D-084).
pub const DEVICE_MAX_ITEMS: usize = 5_000;
/// The most folders one walk reads.
pub const MAX_DIRS: usize = 30_000;
/// The deepest folder followed. Real trees are far shallower; this ends a runaway tree (a loop
/// that the loop guard cannot see, such as a mount that mirrors its parent).
pub const MAX_DEPTH: usize = 40;

/// What bounds a walk, and which folders it leaves alone.
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_items: usize,
    pub max_dirs: usize,
    pub max_depth: usize,
    /// Folders that are not the user's media: vuna's own cache, settings and data. A folder
    /// inside one of them is left out too.
    pub skip: Vec<PathBuf>,
    /// A wait after each folder read. Zero, except where a test slows the walk down to look at
    /// a tree being read (`VUNA_FLAT_PAUSE_MS`, as `VUNA_WATCH_BUDGET` does for the watcher).
    pub pause: std::time::Duration,
}

/// The most files a flat listing of `root` holds.
pub fn item_limit(root: &Path) -> usize {
    if crate::volumes::is_removable_path(root) {
        DEVICE_MAX_ITEMS
    } else {
        MAX_ITEMS
    }
}

impl Limits {
    /// The limits for a walk of `root`, with vuna's own folders left out.
    pub fn for_root(root: &Path) -> Limits {
        Limits {
            max_items: item_limit(root),
            max_dirs: MAX_DIRS,
            max_depth: MAX_DEPTH,
            skip: own_folders(),
            pause: std::env::var("VUNA_FLAT_PAUSE_MS")
                .ok()
                .and_then(|v| v.parse().ok())
                .map(std::time::Duration::from_millis)
                .unwrap_or_default(),
        }
    }
}

/// vuna's cache, settings and data folders, as the OS names them (they are not dot folders on
/// macOS and Windows), in the spelling a walk compares with.
fn own_folders() -> Vec<PathBuf> {
    let Some(profile) = vuna_library::profile::profile() else {
        return Vec::new();
    };
    [profile.cache, profile.config, profile.data]
        .iter()
        .map(|p| super::canonical(p))
        .collect()
}

/// One media file found by the walk.
#[derive(Clone, Debug, PartialEq)]
pub struct FlatFile {
    pub path: PathBuf,
    pub kind: MediaKind,
    pub size: u64,
    pub mtime_ns: i64,
}

/// The wanted files of one folder, in natural name order.
#[derive(Clone, Debug)]
pub struct DirFiles {
    /// The folder, spelled as the walk reached it (below the root as it was given).
    pub dir: PathBuf,
    /// The folder below the root, with `/` between the names; empty for the root itself.
    pub rel: String,
    pub files: Vec<FlatFile>,
}

/// How a walk ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Files handed over.
    pub items: usize,
    /// Folders read.
    pub dirs: usize,
    /// A limit stopped the walk with something left unread.
    pub capped: bool,
    /// `keep_going` said no.
    pub cancelled: bool,
}

/// The comparison of the walk's order: the folder below the root, name by name (the root first,
/// a folder before its subfolders), then the file name. Ties on the natural comparison fall back
/// to the plain one, so the order does not depend on the disk's.
#[cfg(test)]
pub fn compare(a: (&str, &str), b: (&str, &str)) -> Ordering {
    let mut left = a.0.split('/').filter(|s| !s.is_empty());
    let mut right = b.0.split('/').filter(|s| !s.is_empty());
    loop {
        match (left.next(), right.next()) {
            (None, None) => break,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let ord = natural_cmp(x, y).then_with(|| x.cmp(y));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
    natural_cmp(a.1, b.1).then_with(|| a.1.cmp(b.1))
}

/// Walks `root` and everything below it, calling `on_dir` with each folder's wanted files as the
/// folder is read. Symlinked folders are not followed (like the subfolder tiles and the
/// sidebar), and a folder is read once even if a mount or junction leads back to it. Dot
/// folders, the systems' own folders, the folders in `limits.skip` and folders that cannot be
/// read are left out. `keep_going` is asked before each folder; the walk ends with `cancelled`
/// when it says no.
pub fn walk(
    root: &Path,
    want: MediaKinds,
    limits: &Limits,
    mut keep_going: impl FnMut() -> bool,
    mut on_dir: impl FnMut(DirFiles),
) -> Outcome {
    let mut out = Outcome::default();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    seen.insert(super::canonical(root));
    // Folders still to read, the next one last: a folder's subfolders are pushed in reverse.
    let mut stack: Vec<(PathBuf, String, usize)> = vec![(root.to_path_buf(), String::new(), 0)];
    while let Some((dir, rel, depth)) = stack.pop() {
        if !keep_going() {
            out.cancelled = true;
            return out;
        }
        if out.dirs >= limits.max_dirs {
            out.capped = true;
            return out;
        }
        // An eject waits for this read to end.
        let _reading = crate::volumes::read_guard(&dir);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        out.dirs += 1;
        if !limits.pause.is_zero() {
            std::thread::sleep(limits.pause);
        }
        let mut files: Vec<FlatFile> = Vec::new();
        let mut subdirs: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.filter_map(|e| e.ok()) {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_file() {
                let Some(media) = MediaKind::of(&path) else {
                    continue;
                };
                if !want.overlaps(MediaKinds::of(media)) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                files.push(FlatFile {
                    kind: media,
                    size: meta.len(),
                    mtime_ns: vuna_library::mtime_ns(&meta),
                    path,
                });
            } else if kind.is_dir() {
                let name = file_name(&path);
                if name.starts_with('.') || is_system_folder(&name) {
                    continue;
                }
                subdirs.push((name, path));
            }
        }
        files.sort_by(|a, b| {
            let (x, y) = (file_name(&a.path), file_name(&b.path));
            natural_cmp(&x, &y).then_with(|| x.cmp(&y))
        });
        let room = limits.max_items - out.items;
        let truncated = files.len() > room;
        files.truncate(room);
        out.items += files.len();
        if !files.is_empty() {
            on_dir(DirFiles {
                dir: dir.clone(),
                rel: rel.clone(),
                files,
            });
        }
        if truncated || out.items >= limits.max_items {
            // Something is left only if this folder had more, or other folders are still queued
            // (they may well hold nothing, but nothing says so without reading them).
            out.capped = truncated || !stack.is_empty() || !subdirs.is_empty();
            return out;
        }
        if depth >= limits.max_depth {
            if !subdirs.is_empty() {
                out.capped = true;
            }
            continue;
        }
        subdirs.sort_by(|a, b| natural_cmp(&a.0, &b.0).then_with(|| a.0.cmp(&b.0)));
        for (name, path) in subdirs.into_iter().rev() {
            let real = super::canonical(&path);
            if limits.skip.iter().any(|s| real.starts_with(s)) || !seen.insert(real) {
                continue;
            }
            let below = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            stack.push((path, below, depth + 1));
        }
    }
    out
}

/// The facts a sort needs about one file.
#[derive(Clone, Copy, Debug, Default)]
pub struct Keys {
    pub size: u64,
    pub mtime_ns: i64,
    /// When a photo was taken, unix seconds, if known.
    pub taken: Option<i64>,
    pub duration: Option<f64>,
}

/// The order `sort` puts files in, as indices into `keys`, which are in the walk's order. Ties
/// keep that order (folder, then name). Name keeps it as it is; Shuffle is not decided here (it
/// needs the paths, see `crate::shuffle`).
pub fn order(sort: FolderSort, keys: &[Keys]) -> Vec<usize> {
    let mut at: Vec<usize> = (0..keys.len()).collect();
    match sort {
        FolderSort::Name | FolderSort::Shuffle => {}
        FolderSort::NameDesc => at.reverse(),
        FolderSort::Newest => at.sort_by_key(|&i| std::cmp::Reverse(keys[i].mtime_ns)),
        FolderSort::Oldest => at.sort_by_key(|&i| keys[i].mtime_ns),
        // What has no date taken goes by its modification time, like the folder page's own.
        FolderSort::Taken => at.sort_by_key(|&i| {
            std::cmp::Reverse(
                keys[i]
                    .taken
                    .unwrap_or_else(|| keys[i].mtime_ns.div_euclid(1_000_000_000)),
            )
        }),
        FolderSort::TakenOldest => at.sort_by_key(|&i| {
            keys[i]
                .taken
                .unwrap_or_else(|| keys[i].mtime_ns.div_euclid(1_000_000_000))
        }),
        FolderSort::Size => at.sort_by_key(|&i| std::cmp::Reverse(keys[i].size)),
        FolderSort::SizeAsc => at.sort_by_key(|&i| keys[i].size),
        FolderSort::LengthAsc => at.sort_by(|&a, &b| match (keys[a].duration, keys[b].duration) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }),
        FolderSort::Length => at.sort_by(|&a, &b| match (keys[a].duration, keys[b].duration) {
            (Some(x), Some(y)) => y.total_cmp(&x),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }),
    }
    at
}

/// Columns of the folder caption under a tile. A longer path keeps its first name and its last
/// two, with "…" between.
const CAPTION_WIDTH: usize = 34;

/// The caption that says which subfolder a file is in: the folder below the root, shortened in
/// the middle when it is long. Empty for a file directly in the root.
pub fn caption(rel: &str) -> String {
    if rel.chars().count() <= CAPTION_WIDTH {
        return rel.to_owned();
    }
    let parts: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() > 3 {
        let shorter = format!("{}/…/{}", parts[0], parts[parts.len() - 2..].join("/"));
        if shorter.chars().count() <= CAPTION_WIDTH {
            return shorter;
        }
    }
    // A name too long to fit by itself: the tail is the part that tells folders apart.
    let tail: String = rel
        .chars()
        .rev()
        .take(CAPTION_WIDTH - 1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("…{tail}")
}

/// `rel` and the file name, the way a tooltip says where a file is.
pub fn relative_name(rel: &str, name: &str) -> String {
    if rel.is_empty() {
        name.to_owned()
    } else {
        format!("{rel}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(root: &Path, rel: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }

    fn rels(root: &Path, want: MediaKinds, limits: &Limits) -> (Vec<String>, Outcome) {
        let mut seen = Vec::new();
        let outcome = walk(
            root,
            want,
            limits,
            || true,
            |d| {
                for f in &d.files {
                    seen.push(relative_name(&d.rel, &file_name(&f.path)));
                }
            },
        );
        (seen, outcome)
    }

    fn limits() -> Limits {
        Limits {
            max_items: MAX_ITEMS,
            max_dirs: MAX_DIRS,
            max_depth: MAX_DEPTH,
            skip: Vec::new(),
            pause: std::time::Duration::ZERO,
        }
    }

    fn tree() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for rel in [
            "b.jpg",
            "a10.jpg",
            "a2.jpg",
            "clip.mp4",
            "notes.txt",
            // Songs are a scope of their own (D-083): no listing of a page takes them in.
            "song.mp3",
            "2020/jan/episode.m4b",
            "2020/z.jpg",
            "2020/jan/a.jpg",
            "2020/jan/deep/b.png",
            "2020/feb/c.mp4",
            "2021/a.jpg",
            "Album 10/x.jpg",
            "Album 2/y.jpg",
        ] {
            touch(tmp.path(), rel);
        }
        tmp
    }

    #[test]
    fn the_walk_lists_a_folder_before_its_subfolders_and_each_by_name() {
        let tmp = tree();
        let (seen, out) = rels(tmp.path(), MediaKinds::ALL_VISUAL, &limits());
        assert_eq!(
            seen,
            [
                "a2.jpg",
                "a10.jpg",
                "b.jpg",
                "clip.mp4",
                "2020/z.jpg",
                "2020/feb/c.mp4",
                "2020/jan/a.jpg",
                "2020/jan/deep/b.png",
                "2021/a.jpg",
                "Album 2/y.jpg",
                "Album 10/x.jpg",
            ]
        );
        assert_eq!(out.items, 11);
        assert!(!out.capped && !out.cancelled);
        // Every other kind of listing is filtered the same way.
        let (videos, _) = rels(tmp.path(), MediaKinds::VIDEO, &limits());
        assert_eq!(videos, ["clip.mp4", "2020/feb/c.mp4"]);
    }

    #[test]
    fn the_order_of_the_walk_is_the_order_of_the_comparison() {
        let tmp = tree();
        let (seen, _) = rels(tmp.path(), MediaKinds::ALL_VISUAL, &limits());
        let split = |s: &String| match s.rsplit_once('/') {
            Some((rel, name)) => (rel.to_owned(), name.to_owned()),
            None => (String::new(), s.clone()),
        };
        let mut shuffled: Vec<(String, String)> = seen.iter().rev().map(split).collect();
        shuffled.sort_by(|a, b| compare((&a.0, &a.1), (&b.0, &b.1)));
        let again: Vec<String> = shuffled.iter().map(|(r, n)| relative_name(r, n)).collect();
        assert_eq!(again, seen);
    }

    #[test]
    fn hidden_system_and_own_folders_are_left_out() {
        let tmp = tempfile::tempdir().unwrap();
        for rel in [
            "keep/a.jpg",
            ".hidden/b.jpg",
            "keep/.thumbs/c.jpg",
            "$RECYCLE.BIN/d.jpg",
            "@eaDir/e.jpg",
            "cache/vuna/f.jpg",
            "cache/vuna/inner/g.jpg",
            "other/h.jpg",
            "._junk.jpg",
        ] {
            touch(tmp.path(), rel);
        }
        let mut limits = limits();
        limits.skip = vec![super::super::canonical(&tmp.path().join("cache/vuna"))];
        let (seen, out) = rels(tmp.path(), MediaKinds::ALL_VISUAL, &limits);
        assert_eq!(seen, ["keep/a.jpg", "other/h.jpg"]);
        assert!(!out.capped);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_read_is_skipped() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        touch(tmp.path(), "open/a.jpg");
        touch(tmp.path(), "locked/b.jpg");
        touch(tmp.path(), "z/c.jpg");
        let locked = tmp.path().join("locked");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let (seen, out) = rels(tmp.path(), MediaKinds::ALL_VISUAL, &limits());
        // The permissions are given back so the directory can be removed.
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        // A user who can read it anyway (root) sees it; nobody else may.
        if seen.iter().any(|s| s.starts_with("locked/")) {
            eprintln!("skipping the unreadable check: permissions do not apply");
            return;
        }
        assert_eq!(seen, ["open/a.jpg", "z/c.jpg"]);
        assert!(!out.capped && !out.cancelled);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_loop_ends_and_lists_each_file_once() {
        let tmp = tempfile::tempdir().unwrap();
        touch(tmp.path(), "a/one.jpg");
        touch(tmp.path(), "a/b/two.jpg");
        // A link back to the root, one to a parent, and a link to a folder elsewhere in the tree.
        std::os::unix::fs::symlink(tmp.path(), tmp.path().join("a/b/up-to-root")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("a"), tmp.path().join("a/b/up")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("a/b"), tmp.path().join("a/again")).unwrap();
        let (seen, out) = rels(tmp.path(), MediaKinds::ALL_VISUAL, &limits());
        assert_eq!(seen, ["a/one.jpg", "a/b/two.jpg"]);
        assert!(!out.capped);
    }

    #[test]
    fn the_item_limit_stops_the_walk_and_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        for d in 0..4 {
            for f in 0..5 {
                touch(tmp.path(), &format!("d{d}/{f}.jpg"));
            }
        }
        let mut limits = limits();
        limits.max_items = 12;
        let (seen, out) = rels(tmp.path(), MediaKinds::ALL_VISUAL, &limits);
        assert_eq!(seen.len(), 12);
        assert_eq!(out.items, 12);
        assert!(out.capped);
        // The files kept are the first ones of the listing.
        assert_eq!(seen[0], "d0/0.jpg");
        assert_eq!(seen[11], "d2/1.jpg");

        // A limit that is exactly the number of files is no cut.
        limits.max_items = 20;
        let (seen, out) = rels(tmp.path(), MediaKinds::ALL_VISUAL, &limits);
        assert_eq!(seen.len(), 20);
        assert!(!out.capped, "nothing was left unread");
    }

    #[test]
    fn the_folder_and_depth_limits_stop_the_walk_too() {
        let tmp = tempfile::tempdir().unwrap();
        for d in 0..6 {
            touch(tmp.path(), &format!("d{d}/a.jpg"));
        }
        let mut few = limits();
        few.max_dirs = 3;
        let (seen, out) = rels(tmp.path(), MediaKinds::ALL_VISUAL, &few);
        assert_eq!(seen.len(), 2);
        assert!(out.capped);

        let tmp = tempfile::tempdir().unwrap();
        touch(tmp.path(), "a/b/c/d/e.jpg");
        touch(tmp.path(), "top.jpg");
        let mut shallow = limits();
        shallow.max_depth = 2;
        let (seen, out) = rels(tmp.path(), MediaKinds::ALL_VISUAL, &shallow);
        assert_eq!(seen, ["top.jpg"]);
        assert!(out.capped);
    }

    #[test]
    fn the_walk_stops_between_folders_when_it_is_told_to() {
        let tmp = tempfile::tempdir().unwrap();
        for d in 0..5 {
            touch(tmp.path(), &format!("d{d}/a.jpg"));
        }
        let mut asked = 0;
        let mut got = 0;
        let out = walk(
            tmp.path(),
            MediaKinds::ALL_VISUAL,
            &limits(),
            || {
                asked += 1;
                asked <= 3
            },
            |d| got += d.files.len(),
        );
        assert!(out.cancelled && !out.capped);
        // The root (nothing in it) and the first two folders were read.
        assert_eq!(got, 2);
    }

    #[test]
    fn a_missing_root_is_an_empty_listing() {
        let tmp = tempfile::tempdir().unwrap();
        let (seen, out) = rels(&tmp.path().join("gone"), MediaKinds::ALL_VISUAL, &limits());
        assert!(seen.is_empty());
        assert_eq!(out, Outcome::default());
    }

    #[test]
    fn files_carry_the_size_and_time_the_listing_saw() {
        let tmp = tempfile::tempdir().unwrap();
        touch(tmp.path(), "s/a.jpg");
        let mut found = Vec::new();
        walk(
            tmp.path(),
            MediaKinds::ALL_VISUAL,
            &limits(),
            || true,
            |d| found.extend(d.files),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].size, 1);
        assert!(found[0].mtime_ns > 0);
        assert_eq!(found[0].kind, MediaKind::Image);
    }

    #[test]
    fn sorts_use_the_facts_of_the_walk_and_break_ties_by_the_listing_order() {
        let key = |size: u64, mtime_s: i64, taken: Option<i64>, duration: Option<f64>| Keys {
            size,
            mtime_ns: mtime_s * 1_000_000_000,
            taken,
            duration,
        };
        let keys = [
            key(30, 100, None, None),
            key(10, 300, Some(50), Some(5.0)),
            key(30, 200, None, Some(9.0)),
            key(20, 300, None, None),
        ];
        assert_eq!(order(FolderSort::Name, &keys), [0, 1, 2, 3]);
        assert_eq!(order(FolderSort::Newest, &keys), [1, 3, 2, 0]);
        assert_eq!(order(FolderSort::Oldest, &keys), [0, 2, 1, 3]);
        assert_eq!(order(FolderSort::Size, &keys), [0, 2, 3, 1]);
        // Taken: the photo's date, else the file's time; newest first.
        assert_eq!(order(FolderSort::Taken, &keys), [3, 2, 0, 1]);
        // Longest first, unknown lengths last in the listing's order.
        assert_eq!(order(FolderSort::Length, &keys), [2, 1, 0, 3]);
        // The other directions of the same criteria.
        assert_eq!(order(FolderSort::NameDesc, &keys), [3, 2, 1, 0]);
        assert_eq!(order(FolderSort::SizeAsc, &keys), [1, 3, 0, 2]);
        assert_eq!(order(FolderSort::TakenOldest, &keys), [1, 0, 2, 3]);
        // Shortest first, unknown lengths still last.
        assert_eq!(order(FolderSort::LengthAsc, &keys), [1, 2, 0, 3]);
    }

    #[test]
    fn the_caption_names_the_subfolder_and_shortens_a_long_path_in_the_middle() {
        assert_eq!(caption(""), "");
        assert_eq!(caption("2020/jan"), "2020/jan");
        let long = "2020/travel to somewhere/day one/morning/shots";
        let c = caption(long);
        assert!(c.chars().count() <= CAPTION_WIDTH, "{c}");
        assert!(
            c.starts_with("2020/…/") && c.ends_with("morning/shots"),
            "{c}"
        );
        // One huge name keeps its tail.
        let huge = "x".repeat(80);
        let c = caption(&huge);
        assert_eq!(c.chars().count(), CAPTION_WIDTH);
        assert!(c.starts_with('…'));
        assert_eq!(relative_name("", "a.jpg"), "a.jpg");
        assert_eq!(relative_name("2020/jan", "a.jpg"), "2020/jan/a.jpg");
    }
}
