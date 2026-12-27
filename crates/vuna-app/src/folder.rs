//! Videos next to the current one, for the "same folder" panel and Shift+N / Shift+P.

use crate::home::{FolderSort, NotInterested};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use vuna_library::Library;

pub mod background;
pub mod flat;
pub mod flat_page;
pub mod kinds;
pub mod media_tree;
pub mod tiles;
pub mod totals;

pub use kinds::{
    MediaKind, MediaKinds, active_media_kinds, is_audio_file, is_media_file, is_photo_file,
    is_video_file,
};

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
        .filter(|p| is_video_file(p))
        .collect();
    files.sort_by(|a, b| name_cmp(a, b));
    files
}

/// Subfolders of `dir` in natural order, hidden ones skipped. Unreadable folders give an empty
/// list. Looks into every one of them once (see [`subfolders_by_name`]).
pub fn subfolders(dir: &Path) -> Vec<PathBuf> {
    let mut dirs = subfolders_by_name(dir);
    // Folders we can't read are left out, like the scanner does.
    dirs.retain(|p| std::fs::read_dir(p).is_ok());
    dirs
}

/// [`subfolders`] from one read of `dir` alone: none of the folders is opened, so one that cannot
/// be read is listed too. For a listing that must not take longer the more folders there are.
pub fn subfolders_by_name(dir: &Path) -> Vec<PathBuf> {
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

/// Changes only a file-derived label. Metadata titles and arbitrary chapter names stay intact.
/// Mode 0 preserves the spelling that each view used before this preference existed.
pub fn display_title(title: &str, path: &Path, mode: i32) -> String {
    if !matches!(mode, 1 | 2) || path.file_name().is_none() {
        return title.to_owned();
    }
    let stem = stem_title(path);
    let name = file_name(path);
    if title != stem && title != name {
        return title.to_owned();
    }
    if mode == 1 { name } else { stem }
}

/// A `file://` URL for `path`, as a drag to another app (`text/uri-list`) and the system's media
/// controls (the cover) want it: every byte that is not plain ASCII or a separator written as
/// `%XX` (spaces, names in Japanese). A Unix path is taken as its raw bytes, so a name that is
/// not UTF-8 survives; a Windows path gets `/` separators and the third slash of `file:///C:/`.
pub fn file_uri(path: &Path) -> String {
    #[cfg(unix)]
    let bytes: Vec<u8> = {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    };
    #[cfg(not(unix))]
    let bytes: Vec<u8> = {
        let mut text = path.to_string_lossy().replace('\\', "/");
        if !text.starts_with('/') {
            text.insert(0, '/');
        }
        text.into_bytes()
    };
    let mut out = String::from("file://");
    for (i, &b) in bytes.iter().enumerate() {
        // The colon of a drive letter (`/C:/`) stays as it is.
        let drive = b == b':' && i == 2 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic();
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) || drive {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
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

/// Unix seconds of `time` (negative before 1970).
pub fn unix_secs(time: std::time::SystemTime) -> i64 {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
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

/// [`natural_cmp`] of the names of two paths, without making a `String` of either.
pub fn name_cmp(a: &Path, b: &Path) -> Ordering {
    fn name(p: &Path) -> std::borrow::Cow<'_, str> {
        p.file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default()
    }
    natural_cmp(&name(a), &name(b))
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
                // The same order as the general case, without its iterators, for the names that
                // are plain ASCII (nearly all): a folder of a hundred thousand sorts in a
                // fraction of the time.
                let ord = if x.is_ascii() && y.is_ascii() {
                    x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase())
                } else {
                    x.to_lowercase().cmp(y.to_lowercase())
                };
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

    /// `get` for a file anywhere below `root`, the folder this was loaded for: the canonical
    /// form is tried with the whole way below `root`, not only the file's name.
    pub fn get_below(&self, root: &Path, path: &Path) -> Option<f64> {
        self.known
            .get(path)
            .or_else(|| {
                self.known
                    .get(&self.real.join(path.strip_prefix(root).ok()?))
            })
            .copied()
    }
}

/// Puts `items` (in natural name order, each with a path in the folder) in the order `sort`
/// names. Ties keep the name order. `length` gives an item's length when it is known, and
/// `taken` when a photo was taken (unix seconds). `dir` is the folder the items are in (the key
/// of its shuffled order).
pub fn sort_items<T>(
    items: &mut [T],
    dir: &Path,
    path: impl Fn(&T) -> &Path,
    length: impl Fn(&T) -> Option<f64>,
    taken: impl Fn(&T) -> Option<i64>,
    sort: FolderSort,
) {
    let meta = |i: &T| std::fs::metadata(path(i)).ok();
    match sort {
        FolderSort::Name => {}
        FolderSort::NameDesc => items.reverse(),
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
        // Newest first by the date taken; what has none (videos, photos without EXIF) goes by
        // its modification time, so one grid of both stays in one time order.
        FolderSort::Taken => items.sort_by_cached_key(|i| {
            std::cmp::Reverse(
                taken(i).or_else(|| meta(i).and_then(|m| m.modified().ok()).map(unix_secs)),
            )
        }),
        FolderSort::TakenOldest => items.sort_by_cached_key(|i| {
            taken(i).or_else(|| meta(i).and_then(|m| m.modified().ok()).map(unix_secs))
        }),
        FolderSort::Size => {
            items.sort_by_cached_key(|i| std::cmp::Reverse(meta(i).map(|m| m.len())))
        }
        FolderSort::SizeAsc => items.sort_by_cached_key(|i| meta(i).map(|m| m.len())),
        // Longest first, unknown lengths last (the sort is stable).
        FolderSort::Length => items.sort_by(|a, b| match (length(a), length(b)) {
            (Some(x), Some(y)) => y.total_cmp(&x),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }),
        // Shortest first, unknown lengths still last.
        FolderSort::LengthAsc => items.sort_by(|a, b| match (length(a), length(b)) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }),
    }
}

/// Puts `files` (all in `dir`, in natural name order) in the order `sort` names. Ties keep the
/// name order. Without a library, lengths are unknown and that sort leaves the order alone.
pub fn sort_paths(lib: Option<&Library>, dir: &Path, files: &mut [PathBuf], sort: FolderSort) {
    let by_length = sort.key() == crate::home::SortKey::Length;
    let lengths = match (by_length, lib) {
        (true, None) => return,
        (true, Some(lib)) => Some(KnownLengths::load(lib, dir)),
        _ => None,
    };
    sort_items(
        files,
        dir,
        |p| p.as_path(),
        |p| lengths.as_ref().and_then(|l| l.get(p)),
        |_| None,
        sort,
    );
}

/// Puts `paths`, which may lie in any folders, in the order `sort` names: the way a playlist or
/// a list of results is sorted in the side panel. Ties go by name, as on a folder page. `key`
/// stands for the list where a random order is kept.
pub fn sort_listed(
    lib: Option<&Library>,
    key: &Path,
    mut paths: Vec<PathBuf>,
    sort: FolderSort,
) -> Vec<PathBuf> {
    paths.sort_by(|a, b| name_cmp(a, b));
    let lengths = match (sort.key() == crate::home::SortKey::Length, lib) {
        (true, Some(lib)) => paths
            .first()
            .and_then(|p| p.parent())
            .map(|dir| KnownLengths::load(lib, dir)),
        _ => None,
    };
    sort_items(
        &mut paths,
        key,
        |p| p.as_path(),
        |p| lengths.as_ref().and_then(|l| l.get(p)),
        |_| None,
        sort,
    );
    paths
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
/// the custom order kept in the library if there is one, else `sort`. While a song plays, the
/// folder's songs in album order instead (see `music::order`). Videos marked not
/// interested are left out, except `playing`. Blocking (the disk and the database): call on a
/// worker where the folder can be large.
pub fn list_folder(
    lib: Option<&Library>,
    dir: &Path,
    sort: FolderSort,
    playing: Option<&Path>,
) -> FolderList {
    // A song plays among the songs of its folder, in album order (D-083).
    if playing.is_some_and(|p| MediaKind::of(p) == Some(MediaKind::Audio)) {
        return FolderList {
            files: crate::music::order::songs_in(lib, dir),
            custom: false,
            kept_playing: None,
        };
    }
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

/// Shift+N / Shift+P: the file `step` places (negative: back) from `current` in `order`, passing
/// over the ones `skip` turns down. `None` at either end (no wrap) and when `current` is not in
/// the list. A step of 0 stays where it is.
pub fn step_in(
    order: &[PathBuf],
    current: &Path,
    step: isize,
    skip: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let at = order.iter().position(|p| p == current)?;
    if step == 0 {
        return Some(order[at].clone());
    }
    let mut left = step.unsigned_abs();
    let mut i = at as isize;
    let dir = step.signum();
    loop {
        i += dir;
        let candidate = usize::try_from(i).ok().and_then(|i| order.get(i))?;
        if skip(candidate) {
            continue;
        }
        left -= 1;
        if left == 0 {
            return Some(candidate.clone());
        }
    }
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
    #[test]
    fn extension_preferences_change_only_file_derived_display_labels() {
        let path = Path::new("/videos/旅行.part.ONE.MP4");
        for title in ["旅行.part.ONE", "旅行.part.ONE.MP4"] {
            assert_eq!(display_title(title, path, 0), title);
            assert_eq!(display_title(title, path, 1), "旅行.part.ONE.MP4");
            assert_eq!(display_title(title, path, 2), "旅行.part.ONE");
            assert_eq!(display_title(title, path, 99), title);
        }
        assert_eq!(display_title("Metadata title", path, 1), "Metadata title");
        assert_eq!(display_title("Metadata title", path, 2), "Metadata title");
        for name in ["README", ".hidden"] {
            for mode in [0, 1, 2] {
                assert_eq!(display_title(name, Path::new(name), mode), name);
            }
        }
        assert_eq!(path.file_name().unwrap(), "旅行.part.ONE.MP4");
    }

    #[test]
    fn a_path_becomes_a_file_uri() {
        use std::path::Path;
        assert_eq!(
            super::file_uri(Path::new("/Music/a b/カバー.jpg")),
            "file:///Music/a%20b/%E3%82%AB%E3%83%90%E3%83%BC.jpg"
        );
        assert_eq!(
            super::file_uri(Path::new("/c/x#1:2.png")),
            "file:///c/x%231%3A2.png"
        );
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let raw = std::ffi::OsStr::from_bytes(b"/m/\xff\xfe.mp3");
            assert_eq!(super::file_uri(Path::new(raw)), "file:///m/%FF%FE.mp3");
        }
        #[cfg(windows)]
        assert_eq!(
            super::file_uri(Path::new(r"C:\Music\a b.mp3")),
            "file:///C:/Music/a%20b.mp3"
        );
    }

    use super::*;

    /// What autoplay in a folder skips: missing files and the ones marked not interested (D-034).
    fn next_in_folder(
        order: &[PathBuf],
        current: &Path,
        exists: impl Fn(&Path) -> bool,
        not_interested: impl Fn(&Path) -> bool,
    ) -> Option<PathBuf> {
        next_after(order, current, |p| !exists(p) || not_interested(p))
    }

    /// What autoplay in a playlist skips: only missing files; what the user put in a playlist is
    /// theirs, not interested or not (D-034).
    fn next_in_playlist(
        order: &[PathBuf],
        current: &Path,
        exists: impl Fn(&Path) -> bool,
    ) -> Option<PathBuf> {
        next_after(order, current, |p| !exists(p))
    }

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

    #[test]
    fn stepping_skips_missing_files_and_stops_at_the_ends() {
        let order = paths(&["a", "b", "c", "d"]);
        let exists = |p: &Path| p != Path::new("/v/b") && p != Path::new("/v/d");
        let skip = |p: &Path| !exists(p);
        assert_eq!(
            step_in(&order, Path::new("/v/a"), 1, skip),
            Some(PathBuf::from("/v/c"))
        );
        assert_eq!(
            step_in(&order, Path::new("/v/c"), -1, skip),
            Some(PathBuf::from("/v/a"))
        );
        // Only missing files lie ahead: the end, not a wrap.
        assert_eq!(step_in(&order, Path::new("/v/c"), 1, skip), None);
        assert_eq!(step_in(&order, Path::new("/v/a"), -1, skip), None);
        assert_eq!(step_in(&order, Path::new("/v/zz"), 1, skip), None);
        assert_eq!(
            step_in(&order, Path::new("/v/a"), 0, skip),
            Some(PathBuf::from("/v/a"))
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
        sort_paths(None, &dir, &mut v, FolderSort::NameDesc);
        assert_eq!(names(&v), ["c.mp4", "b.mp4", "a.mp4"]);
    }

    #[test]
    fn taken_sorts_photos_by_their_date_and_the_rest_by_modification_time() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        // (name, modified, taken): a photo whose file was touched long after it was taken, one
        // without a date, and two videos.
        let rows: [(&str, i64, Option<i64>); 5] = [
            ("p-old-shot.jpg", 5_000_000, Some(1_000_000)),
            ("p-no-date.jpg", 3_000_000, None),
            ("v-newest.mp4", 4_000_000, None),
            ("p-new-shot.jpg", 1_500_000, Some(4_500_000)),
            ("v-older.mp4", 2_000_000, None),
        ];
        let mut items: Vec<(PathBuf, Option<i64>)> = Vec::new();
        for (name, modified, taken) in rows {
            let p = dir.join(name);
            std::fs::File::create(&p)
                .unwrap()
                .set_modified(
                    std::time::UNIX_EPOCH + std::time::Duration::from_secs(modified as u64),
                )
                .unwrap();
            items.push((p, taken));
        }
        sort_items(
            &mut items,
            &dir,
            |i| i.0.as_path(),
            |_| None,
            |i| i.1,
            FolderSort::Taken,
        );
        let names: Vec<String> = items.iter().map(|i| file_name(&i.0)).collect();
        // Newest first, photos by the date taken and the others by the file's time.
        assert_eq!(
            names,
            [
                "p-new-shot.jpg",
                "v-newest.mp4",
                "p-no-date.jpg",
                "v-older.mp4",
                "p-old-shot.jpg"
            ]
        );
        // Equal times keep the natural name order they came in.
        let mut same: Vec<(PathBuf, Option<i64>)> = ["a.jpg", "b.jpg", "c.jpg"]
            .iter()
            .map(|n| (dir.join(n), Some(7)))
            .collect();
        sort_items(
            &mut same,
            &dir,
            |i| i.0.as_path(),
            |_| None,
            |i| i.1,
            FolderSort::Taken,
        );
        let names: Vec<String> = same.iter().map(|i| file_name(&i.0)).collect();
        assert_eq!(names, ["a.jpg", "b.jpg", "c.jpg"]);
    }

    #[test]
    fn taken_means_newest_where_there_are_no_photos() {
        use crate::folder::MediaKinds;
        assert_eq!(
            FolderSort::Taken.within(MediaKinds::VIDEO),
            FolderSort::Newest
        );
        assert_eq!(
            FolderSort::Taken.within(MediaKinds::ALL_VISUAL),
            FolderSort::Taken
        );
        assert_eq!(
            FolderSort::Taken.within(MediaKinds::IMAGE),
            FolderSort::Taken
        );
        assert_eq!(FolderSort::Size.within(MediaKinds::VIDEO), FolderSort::Size);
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

    #[test]
    fn a_list_from_several_folders_is_sorted_by_name_time_and_size() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let make = |rel: &str, bytes: usize, secs: u64| {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, vec![0u8; bytes]).unwrap();
            let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(t)
                .unwrap();
            p
        };
        let a = make("one/ep10.mp4", 10, 300);
        let b = make("two/ep2.mp4", 30, 100);
        let c = make("one/ep3.mp4", 20, 200);
        let list = vec![a.clone(), b.clone(), c.clone()];
        let sorted = |sort| sort_listed(None, Path::new("key"), list.clone(), sort);
        assert_eq!(sorted(FolderSort::Name), [b.clone(), c.clone(), a.clone()]);
        assert_eq!(
            sorted(FolderSort::NameDesc),
            [a.clone(), c.clone(), b.clone()]
        );
        assert_eq!(
            sorted(FolderSort::Newest),
            [a.clone(), c.clone(), b.clone()]
        );
        assert_eq!(
            sorted(FolderSort::Oldest),
            [b.clone(), c.clone(), a.clone()]
        );
        assert_eq!(sorted(FolderSort::Size), [b.clone(), c.clone(), a.clone()]);
        assert_eq!(sorted(FolderSort::SizeAsc), [a, c, b]);
        // A random order keeps every video once.
        let mut shuffled = sorted(FolderSort::Shuffle);
        shuffled.sort();
        let mut all = list.clone();
        all.sort();
        assert_eq!(shuffled, all);
    }
}
