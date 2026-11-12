//! What the videos below each subfolder tile add up to: how long they are and how much room they
//! take. The walk of a big folder takes a while, so it runs on a thread of its own after the page
//! is up, one tile at a time in the order of the tiles, and tells the page as each one is done
//! (the tiles are rewritten in place, nothing else on the page is built again). Answers are kept
//! by the scanner of `media_tree`, which forgets them when the folder changes, so a page read
//! again shows what is known at once.

use super::media_tree;
#[cfg(test)]
use super::media_tree::Totals;
use crate::home::HomeData;
use crate::sync::MutexExt;
use std::path::PathBuf;
use std::sync::Mutex;
use vuna_library::Library;

/// The tiles of the page in `slot` that still need their totals, with their folders.
pub fn todo(home: &HomeData) -> Vec<PathBuf> {
    home.page_folders
        .iter()
        .filter(|f| f.counted && f.totals.is_none())
        .map(|f| f.path.clone())
        .collect()
}

/// Works out the totals of `dirs` (tiles of the folder page `page_dir`) and puts them into the
/// page, telling the window with `tick` as they come. Stops when `latest` says the page was read
/// again. Blocking; call it on a worker.
pub fn run(
    lib: &Library,
    slot: &Mutex<HomeData>,
    page_dir: &std::path::Path,
    dirs: Vec<PathBuf>,
    latest: &dyn Fn() -> bool,
    tick: &dyn Fn(),
    sort: crate::home::FolderSort,
) {
    if dirs.is_empty() {
        return;
    }
    let known = crate::folder::KnownLengths::load(lib, page_dir);
    let cancel = || !latest();
    let mut told = std::time::Instant::now();
    let mut pending = false;
    for dir in dirs {
        let mut length = |p: &std::path::Path| {
            known
                .get_below(page_dir, p)
                .or_else(|| crate::home::probed_length(lib, p))
        };
        let Some(totals) = media_tree::shared().totals_below(&dir, &mut length, &cancel) else {
            if cancel() {
                return;
            }
            continue;
        };
        let mut home = slot.locked();
        if !latest() {
            return;
        }
        if home.set_totals(&dir, totals) {
            home.bump_tiles();
            pending = true;
        }
        drop(home);
        if pending && told.elapsed() >= std::time::Duration::from_millis(150) {
            tick();
            told = std::time::Instant::now();
            pending = false;
        }
    }
    // Once all are in, a Size or Length order puts the tiles in their places.
    let mut home = slot.locked();
    if !latest() {
        return;
    }
    let before: Vec<PathBuf> = home.page_folders.iter().map(|f| f.path.clone()).collect();
    home.order_folders(sort);
    if home.page_folders.iter().map(|f| &f.path).ne(before.iter()) {
        home.version += 1;
        pending = true;
    }
    drop(home);
    if pending {
        tick();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home::{FolderSort, SubfolderEntry};

    fn tile(path: &str, counted: bool) -> SubfolderEntry {
        SubfolderEntry {
            path: path.into(),
            name: path.into(),
            videos: 0,
            folders: 0,
            photos: 0,
            songs: 0,
            cover: None,
            below: None,
            totals: None,
            modified: None,
            rank: 0,
            counted,
        }
    }

    fn totals(bytes: u64, seconds: f64) -> Totals {
        Totals {
            videos: 1,
            bytes,
            seconds,
            unknown: 0,
        }
    }

    #[test]
    fn tiles_get_their_totals_and_size_and_length_orders_use_them() {
        let mut home = HomeData {
            page_folders: vec![tile("/a", true), tile("/b", true), tile("/c", false)],
            ..HomeData::default()
        };
        // The tile that was not read has nothing to wait for.
        assert_eq!(todo(&home), [PathBuf::from("/a"), PathBuf::from("/b")]);
        assert!(home.set_totals(std::path::Path::new("/a"), totals(10, 500.0)));
        assert!(home.set_totals(std::path::Path::new("/b"), totals(99, 20.0)));
        // The same answer again changes nothing; a path off the page is ignored.
        assert!(!home.set_totals(std::path::Path::new("/a"), totals(10, 500.0)));
        assert!(!home.set_totals(std::path::Path::new("/zzz"), totals(1, 1.0)));
        assert!(todo(&home).is_empty());
        let names = |h: &HomeData| -> Vec<String> {
            h.page_folders.iter().map(|f| f.name.clone()).collect()
        };
        home.order_folders(FolderSort::Size);
        assert_eq!(names(&home), ["/b", "/a", "/c"]);
        home.order_folders(FolderSort::SizeAsc);
        assert_eq!(names(&home), ["/a", "/b", "/c"]);
        home.order_folders(FolderSort::Length);
        assert_eq!(names(&home), ["/a", "/b", "/c"]);
        home.order_folders(FolderSort::LengthAsc);
        assert_eq!(names(&home), ["/b", "/a", "/c"]);
        // Other orders leave the tiles where they are.
        home.order_folders(FolderSort::Newest);
        assert_eq!(names(&home), ["/b", "/a", "/c"]);
    }
}
