//! Videos next to the current one, for the "same folder" panel and Shift+N / Shift+P.

use crate::app::is_video_file;
use crate::home::{FolderSort, NotInterested};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use vuna_library::Library;

pub mod media_tree;

/// A kind of media vuna lists. Photos and music will join (Video, Image, Audio, D-083), each
/// with its own extensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    /// Stands in for a second kind in tests.
    #[cfg(test)]
    Probe,
}

impl MediaKind {
    /// The kind of the file at `path`, going by its extension. The extension lists live here
    /// and nowhere else.
    pub fn of(path: &Path) -> Option<MediaKind> {
        // macOS writes "._name" beside every file it copies to exFAT and FAT volumes: a small
        // metadata record that only looks like the video (D-084).
        if file_name(path).starts_with("._") {
            return None;
        }
        // The one video test: the extension list, and for `.mod` a look at the first bytes.
        if is_video_file(path) {
            return Some(MediaKind::Video);
        }
        #[cfg(test)]
        if crate::app::has_extension(path, &["probe"]) {
            return Some(MediaKind::Probe);
        }
        None
    }

    fn bit(self) -> u8 {
        match self {
            MediaKind::Video => 1,
            #[cfg(test)]
            MediaKind::Probe => 2,
        }
    }
}

/// A set of media kinds: what a view asks for (all media, videos only, ...) and what a folder
/// was found to hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MediaKinds(u8);

impl MediaKinds {
    pub const NONE: MediaKinds = MediaKinds(0);
    pub const VIDEO: MediaKinds = MediaKinds(1);
    /// What the "all media" view shows: video and photos, but not music, which is a scope of
    /// its own (D-083). Only video exists so far; the test kind stands for the photos.
    #[cfg(test)]
    pub const ALL_VISUAL: MediaKinds = MediaKinds(3);

    pub fn of(kind: MediaKind) -> MediaKinds {
        MediaKinds(kind.bit())
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn union(self, other: MediaKinds) -> MediaKinds {
        MediaKinds(self.0 | other.0)
    }

    /// The two sets share a kind.
    pub fn overlaps(self, other: MediaKinds) -> bool {
        self.0 & other.0 != 0
    }
}

/// The kinds the view being shown asks for. Today every view is about videos; a view for
/// photos, or for all media, will answer here (per browse tab), and everything that lists or
/// hides folders takes the answer as a parameter.
pub fn active_media_kinds() -> MediaKinds {
    MediaKinds::VIDEO
}

/// Whether `path` is a file of one of `kinds`: the one place that says what "media" is.
/// Folders without media (D-081) go through it too.
pub fn is_media_file(path: &Path, kinds: MediaKinds) -> bool {
    MediaKind::of(path).is_some_and(|k| kinds.overlaps(MediaKinds::of(k)))
}

/// Video files in `dir`, in natural order ("ep2" before "ep10"). Unreadable folders give an
/// empty list (no error dialogs for folders we may not read).
pub fn videos_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| is_media_file(p, MediaKinds::VIDEO))
        .collect();
    files.sort_by(|a, b| natural_cmp(&file_name(a), &file_name(b)));
    files
}

/// Subfolders of `dir` in natural order, hidden ones skipped. Unreadable folders give an empty
/// list.
pub fn subfolders(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .filter(|p| !file_name(p).starts_with('.'))
        // The folders systems keep on volumes for themselves ($RECYCLE.BIN, lost+found...).
        .filter(|p| !media_tree::is_system_folder(&file_name(p)))
        // Folders we can't read are left out, like the scanner does.
        .filter(|p| std::fs::read_dir(p).is_ok())
        .collect();
    dirs.sort_by(|a, b| natural_cmp(&file_name(a), &file_name(b)));
    dirs
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The file name without its extension: how a video without a title of its own is named.
pub fn stem_title(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `title`, or the file's name when the library holds none.
pub fn title_or_name(title: &str, path: &Path) -> String {
    if title.is_empty() {
        file_name(path)
    } else {
        title.to_owned()
    }
}

/// `path` as the library records paths: the real case, no symlinked folder in between.
/// A path that can't be resolved (gone, no permission) stays as it is.
pub fn canonical(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Unix seconds now.
pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// The items whose folder is not inside another item's folder, outermost first (a sidebar
/// folder inside another one is walked once). Folders of equal depth keep their order.
pub fn outermost<T>(mut items: Vec<T>, path: impl Fn(&T) -> &Path) -> Vec<T> {
    items.sort_by_key(|i| path(i).components().count());
    let mut kept: Vec<T> = Vec::new();
    for item in items {
        if !kept.iter().any(|k| path(&item).starts_with(path(k))) {
            kept.push(item);
        }
    }
    kept
}

/// Case-insensitive comparison where digit runs compare by value.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let na = take_number(&mut a);
                let nb = take_number(&mut b);
                // Compare by value, then by length so "01" and "1" are stable.
                let ord = na
                    .trim_start_matches('0')
                    .len()
                    .cmp(&nb.trim_start_matches('0').len())
                    .then_with(|| na.trim_start_matches('0').cmp(nb.trim_start_matches('0')))
                    .then_with(|| na.len().cmp(&nb.len()));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(x), Some(y)) => {
                let ord = x.to_lowercase().cmp(y.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                a.next();
                b.next();
            }
        }
    }
}

/// Lengths in seconds vuna has seen for files, from the library alone (no file is read for
/// this). The library records canonical paths, so files are also looked up in the canonical
/// form of their folder.
pub struct KnownLengths {
    known: std::collections::HashMap<PathBuf, f64>,
    real: PathBuf,
}

impl KnownLengths {
    /// For files in `dir`.
    pub fn load(lib: &Library, dir: &Path) -> Self {
        let known = lib
            .search("", usize::MAX)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|k| Some((k.path, k.duration.filter(|d| *d > 0.0)?)))
            .collect();
        KnownLengths {
            known,
            real: canonical(dir),
        }
    }

    pub fn get(&self, path: &Path) -> Option<f64> {
        self.known
            .get(path)
            .or_else(|| self.known.get(&self.real.join(path.file_name()?)))
            .copied()
    }
}

/// Puts `items` (in natural name order, each with a path in the folder) in the order `sort`
/// names. Ties keep the name order. `length` gives an item's length when it is known. `dir` is
/// the folder the items are in (the key of its shuffled order).
pub fn sort_items<T>(
    items: &mut [T],
    dir: &Path,
    path: impl Fn(&T) -> &Path,
    length: impl Fn(&T) -> Option<f64>,
    sort: FolderSort,
) {
    let meta = |i: &T| std::fs::metadata(path(i)).ok();
    match sort {
        FolderSort::Name => {}
        FolderSort::Shuffle => {
            let paths: Vec<PathBuf> = items.iter().map(|i| path(i).to_path_buf()).collect();
            let rank: std::collections::HashMap<&Path, usize> =
                crate::shuffle::arrange(dir, &paths)
                    .into_iter()
                    .enumerate()
                    .map(|(at, from)| (paths[from].as_path(), at))
                    .collect();
            items.sort_by_cached_key(|i| rank.get(path(i)).copied());
        }
        FolderSort::Newest => {
            items.sort_by_cached_key(|i| std::cmp::Reverse(meta(i).and_then(|m| m.modified().ok())))
        }
        FolderSort::Oldest => items.sort_by_cached_key(|i| meta(i).and_then(|m| m.modified().ok())),
        FolderSort::Size => {
            items.sort_by_cached_key(|i| std::cmp::Reverse(meta(i).map(|m| m.len())))
        }
        // Longest first, unknown lengths last (the sort is stable).
        FolderSort::Length => items.sort_by(|a, b| match (length(a), length(b)) {
            (Some(x), Some(y)) => y.total_cmp(&x),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }),
    }
}

/// Puts `files` (all in `dir`, in natural name order) in the order `sort` names. Ties keep the
/// name order. Without a library, lengths are unknown and that sort leaves the order alone.
pub fn sort_paths(lib: Option<&Library>, dir: &Path, files: &mut [PathBuf], sort: FolderSort) {
    let lengths = match (sort, lib) {
        (FolderSort::Length, None) => return,
        (FolderSort::Length, Some(lib)) => Some(KnownLengths::load(lib, dir)),
        _ => None,
    };
    sort_items(
        files,
        dir,
        |p| p.as_path(),
        |p| lengths.as_ref().and_then(|l| l.get(p)),
        sort,
    );
}

/// The user's own order laid over `sorted`: the files in `saved` first, in that order, then the
/// files that are not in it (new ones) in their `sorted` order. Saved paths that are no longer
/// in the folder drop out.
pub fn apply_custom(sorted: Vec<PathBuf>, saved: &[PathBuf]) -> Vec<PathBuf> {
    let present: std::collections::HashSet<&PathBuf> = sorted.iter().collect();
    let mut placed = std::collections::HashSet::new();
    let mut out: Vec<PathBuf> = saved
        .iter()
        .filter(|p| present.contains(p) && placed.insert((*p).clone()))
        .cloned()
        .collect();
    out.extend(sorted.into_iter().filter(|p| !placed.contains(p)));
    out
}

/// The videos of a folder as the side panel lists them (D-060).
pub struct FolderList {
    /// In the order shown: the user's own if there is one, else the folder's named sort.
    pub files: Vec<PathBuf>,
    /// The files are in an order the user gave by dragging.
    pub custom: bool,
    /// Marked "not interested" (D-034) and left out, except the one playing.
    pub kept_playing: Option<PathBuf>,
}

/// Lists `dir` for the panel, Shift+N / Shift+P and autoplay, which all follow this one order:
/// the custom order kept in the library if there is one, else `sort`. Videos marked not
/// interested are left out, except `playing`. Blocking (the disk and the database): call on a
/// worker where the folder can be large.
pub fn list_folder(
    lib: Option<&Library>,
    dir: &Path,
    sort: FolderSort,
    playing: Option<&Path>,
) -> FolderList {
    let mut files = videos_in(dir);
    sort_paths(lib, dir, &mut files, sort);
    let mut custom = false;
    let mut kept_playing = None;
    if let Some(lib) = lib {
        let saved = lib.folder_order(dir).unwrap_or_default();
        if !saved.is_empty() {
            custom = true;
            files = apply_custom(files, &saved);
        }
        let mut marked = NotInterested::load(lib).in_folder(dir, &files).into_iter();
        files.retain(|f| {
            let keep = !marked.next().unwrap_or(false);
            if !keep && playing == Some(f.as_path()) {
                kept_playing = Some(f.clone());
                return true;
            }
            keep
        });
    }
    FolderList {
        files,
        custom,
        kept_playing,
    }
}

/// Moves the item at `from` to index `to` (the index it has afterwards).
pub fn move_item<T>(items: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from >= items.len() || to >= items.len() || from == to {
        return false;
    }
    let item = items.remove(from);
    items.insert(to, item);
    true
}

/// What autoplay plays after `current` in `order` (D-060): the first later file that `skip`
/// does not turn down. `None` at the end of the list (no wrap) and when `current` is not in it.
pub fn next_after(
    order: &[PathBuf],
    current: &Path,
    skip: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let at = order.iter().position(|p| p == current)?;
    order[at + 1..].iter().find(|p| !skip(p)).cloned()
}

/// The next video of a folder: missing files are skipped, and so are the ones marked not
/// interested (D-034, like Shift+N).
pub fn next_in_folder(
    order: &[PathBuf],
    current: &Path,
    exists: impl Fn(&Path) -> bool,
    not_interested: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    next_after(order, current, |p| !exists(p) || not_interested(p))
}

/// The next video of a playlist. Only missing files are skipped: what the user put in a
/// playlist is theirs, not-interested or not (D-034).
pub fn next_in_playlist(
    order: &[PathBuf],
    current: &Path,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    next_after(order, current, |p| !exists(p))
}

fn take_number(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut s = String::new();
    while let Some(c) = it.peek().copied().filter(|c| c.is_ascii_digit()) {
        s.push(c);
        it.next();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec![
            "ep10.mp4",
            "ep2.mp4",
            "Ep1.mp4",
            "ep02b.mp4",
            "clip (1).mp4",
            "clip.mp4",
        ];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            v,
            [
                "clip (1).mp4",
                "clip.mp4",
                "Ep1.mp4",
                "ep2.mp4",
                "ep02b.mp4",
                "ep10.mp4"
            ]
        );
    }

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names
            .iter()
            .map(|n| PathBuf::from(format!("/v/{n}")))
            .collect()
    }

    #[test]
    fn custom_order_goes_first_then_new_files_then_gone_ones_drop_out() {
        let sorted = paths(&["a", "b", "c", "d"]);
        let saved = paths(&["c", "gone", "a", "c"]);
        assert_eq!(
            apply_custom(sorted.clone(), &saved),
            paths(&["c", "a", "b", "d"])
        );
        assert_eq!(apply_custom(sorted.clone(), &[]), sorted);
    }

    #[test]
    fn nested_folders_leave_only_the_outermost() {
        let dirs = paths(&["a/b/c", "x", "a", "a/d", "ab"]);
        let kept = outermost(dirs, |p| p.as_path());
        assert_eq!(kept, paths(&["x", "a", "ab"]));
    }

    #[test]
    fn moving_an_item_lands_on_the_target_index() {
        let mut v = vec![1, 2, 3, 4];
        assert!(move_item(&mut v, 0, 2));
        assert_eq!(v, [2, 3, 1, 4]);
        assert!(move_item(&mut v, 3, 0));
        assert_eq!(v, [4, 2, 3, 1]);
        assert!(!move_item(&mut v, 1, 1));
        assert!(!move_item(&mut v, 1, 9));
    }

    #[test]
    fn autoplay_takes_the_next_file_and_stops_at_the_end() {
        let order = paths(&["a", "b", "c"]);
        let (there, none) = (|_: &Path| true, |_: &Path| false);
        assert_eq!(
            next_in_folder(&order, Path::new("/v/a"), there, none),
            Some(PathBuf::from("/v/b"))
        );
        // The last file has no next one: the list does not wrap.
        assert_eq!(next_in_folder(&order, Path::new("/v/c"), there, none), None);
        // A file that is not in the list (renamed, other folder) has none either.
        assert_eq!(
            next_in_folder(&order, Path::new("/v/zz"), there, none),
            None
        );
    }

    #[test]
    fn folder_autoplay_skips_missing_and_not_interested_files() {
        let order = paths(&["a", "b", "c", "d", "e"]);
        let exists = |p: &Path| p != Path::new("/v/b");
        let marked = |p: &Path| p == Path::new("/v/c");
        assert_eq!(
            next_in_folder(&order, Path::new("/v/a"), exists, marked),
            Some(PathBuf::from("/v/d"))
        );
        // Everything after it is turned down: the list ends.
        let all_marked = |p: &Path| p != Path::new("/v/a");
        assert_eq!(
            next_in_folder(&order, Path::new("/v/a"), exists, all_marked),
            None
        );
    }

    #[test]
    fn playlist_autoplay_skips_only_missing_files() {
        let order = paths(&["a", "b", "c"]);
        let exists = |p: &Path| p != Path::new("/v/b");
        assert_eq!(
            next_in_playlist(&order, Path::new("/v/a"), exists),
            Some(PathBuf::from("/v/c"))
        );
        assert_eq!(next_in_playlist(&order, Path::new("/v/c"), exists), None);
        // Nothing asks whether a playlist's video is marked not interested.
        assert_eq!(
            next_in_playlist(&order, Path::new("/v/a"), |_| true),
            Some(PathBuf::from("/v/b"))
        );
    }

    /// What macOS, Windows and Linux leave on a removable volume is not the user's media.
    #[test]
    fn system_entries_of_a_device_are_not_listed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for name in [
            "clip.mp4",
            "._clip.mp4",
            "._other.mov",
            "$RECYCLE.BIN/x.mp4",
            "System Volume Information/y.mp4",
            "FOUND.000/z.mp4",
            "lost+found/w.mp4",
            ".Trashes/501/v.mp4",
            ".Spotlight-V100/u.mp4",
            ".fseventsd/t.mp4",
            "DCIM/100/a.mp4",
        ] {
            let p = root.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::File::create(p).unwrap();
        }
        let names = |v: Vec<PathBuf>| v.iter().map(|p| file_name(p)).collect::<Vec<_>>();
        assert_eq!(names(videos_in(root)), ["clip.mp4"]);
        assert_eq!(names(subfolders(root)), ["DCIM"]);
        assert!(MediaKind::of(Path::new("/x/._clip.mp4")).is_none());
        assert!(MediaKind::of(Path::new("/x/clip.mp4")).is_some());
    }

    #[test]
    fn named_sorts_order_by_time() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let mut files = Vec::new();
        for (name, secs) in [("a.mp4", 300), ("b.mp4", 100), ("c.mp4", 200)] {
            let p = dir.join(name);
            let f = std::fs::File::create(&p).unwrap();
            f.set_modified(
                std::time::SystemTime::UNIX_EPOCH
                    + std::time::Duration::from_secs(1_000_000 + secs),
            )
            .unwrap();
            files.push(p);
        }
        let names = |v: &[PathBuf]| v.iter().map(|p| file_name(p)).collect::<Vec<_>>();
        let mut v = files.clone();
        sort_paths(None, &dir, &mut v, FolderSort::Newest);
        assert_eq!(names(&v), ["a.mp4", "c.mp4", "b.mp4"]);
        let mut v = files.clone();
        sort_paths(None, &dir, &mut v, FolderSort::Oldest);
        assert_eq!(names(&v), ["b.mp4", "c.mp4", "a.mp4"]);
        let mut v = files;
        sort_paths(None, &dir, &mut v, FolderSort::Name);
        assert_eq!(names(&v), ["a.mp4", "b.mp4", "c.mp4"]);
    }

    /// The folder listing on a camcorder card's layout (`cargo xtask testdata`).
    #[test]
    fn folder_listing_finds_camcorder_clips_and_leaves_a_tracker_mod() {
        let root =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/camcorder");
        if !root.is_dir() {
            eprintln!(
                "skipping: {} missing (run `cargo xtask testdata`)",
                root.display()
            );
            return;
        }
        let list =
            |dir: &Path| -> Vec<String> { videos_in(dir).iter().map(|p| file_name(p)).collect() };
        assert_eq!(list(&root), ["dv.dv", "hdv.m2t", "xavc-s.mp4"]);
        // tracker.mod has the name of a video but not the contents of one.
        assert_eq!(list(&root.join("MOD")), ["MOV001.MOD"]);
        assert_eq!(list(&root.join("PRIVATE/AVCHD/BDMV/STREAM")), ["00001.MTS"]);
        assert_eq!(subfolders(&root).len(), 2);
    }
}
