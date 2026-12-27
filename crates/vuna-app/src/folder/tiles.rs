//! The subfolder tiles a folder page had no time to look into (`SubfolderEntry::counted` is
//! false): a folder with hundreds of subfolders, or one on a slow or distant disk, comes up with
//! those by name, and this looks into them one after the other while the page is in use.

use super::MediaKinds;
use super::media_tree;
use crate::home::{FolderSort, HomeData, NotInterested, SubfolderEntry};
use crate::sync::MutexExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use vuna_library::Library;

/// The time one folder's search may take. A folder that needs longer keeps an answer without
/// counts, as on any page.
const PER_FOLDER: Duration = Duration::from_millis(1500);
/// How often the page is told, at least: each time all of its tiles are built again.
const TELL_EVERY: Duration = Duration::from_millis(500);

/// A tile to look into: its place in name order, and its folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Todo {
    pub rank: usize,
    pub dir: PathBuf,
}

/// The tiles of `home` that are only names yet. On a removable volume only the first `limit`
/// folders are ever looked into (D-085).
pub fn todo(home: &HomeData, limit: usize) -> Vec<Todo> {
    home.page_folders
        .iter()
        .filter(|f| !f.counted && f.rank < limit)
        .map(|f| Todo {
            rank: f.rank,
            dir: f.path.clone(),
        })
        .collect()
}

/// A page read again: the tiles it had no time for show what the page knew of them before, and
/// those that were found to hold nothing stay away, until they are looked into again. A page
/// that was still being looked into says nothing of a tile it does not have.
pub fn carry(new: &mut HomeData, old: &HomeData) {
    if new.page != old.page || old.stopped || old.flat.is_some() {
        return;
    }
    new.page_folders = std::mem::take(&mut new.page_folders)
        .into_iter()
        .filter_map(|tile| {
            if tile.counted {
                return Some(tile);
            }
            let known = old
                .page_folders
                .iter()
                .find(|o| o.path.starts_with(&tile.path))
                .map(|o| SubfolderEntry {
                    rank: tile.rank,
                    ..o.clone()
                });
            known.or_else(|| old.looking.then_some(tile))
        })
        .collect();
}

/// How the page in `slot` shows its tiles.
#[derive(Clone, Copy)]
pub struct View {
    pub tidy: bool,
    pub sort: FolderSort,
}

/// Looks into the folders of `todo` and puts them on the page, then makes the covers of those
/// tiles. Stops when `latest` says the page was read again. Returns the folders whose totals are
/// not known as they are now: a tile may go on showing older ones. Blocking: a worker.
pub fn run(
    lib: &Library,
    slot: &Mutex<HomeData>,
    todo: Vec<Todo>,
    view: View,
    latest: &dyn Fn() -> bool,
    tick: &dyn Fn(),
) -> Vec<PathBuf> {
    let mut unknown = Vec::new();
    let kinds = slot.locked().hidden_tiles_kind;
    let hidden = NotInterested::load(lib);
    let mut found: Vec<(usize, Option<SubfolderEntry>)> = Vec::new();
    let mut told = Instant::now();
    let mut covers: Vec<PathBuf> = Vec::new();
    let count = todo.len();
    for (at, item) in todo.into_iter().enumerate() {
        if !latest() {
            return unknown;
        }
        let tile = look(&item.dir, view.tidy, kinds, &hidden).map(|tile| SubfolderEntry {
            rank: item.rank,
            ..tile
        });
        if let Some(tile) = tile.as_ref().filter(|t| t.cover.is_some()) {
            covers.push(tile.path.clone());
        }
        if let Some(tile) = tile.as_ref().filter(|t| t.totals.is_none()) {
            unknown.push(tile.path.clone());
        }
        found.push((item.rank, tile));
        let last = at + 1 == count;
        if last || told.elapsed() >= TELL_EVERY {
            let mut home = slot.locked();
            if !latest() {
                return unknown;
            }
            put(&mut home, std::mem::take(&mut found));
            home.order_folders(view.sort);
            home.looking = !last;
            home.version += 1;
            drop(home);
            tick();
            told = Instant::now();
        }
    }
    for dir in covers {
        if !latest() {
            return unknown;
        }
        let cover = slot
            .locked()
            .page_folders
            .iter()
            .find(|f| f.path == dir)
            .and_then(|f| f.cover.clone());
        let Some(cover) = cover.and_then(|c| with_picture(lib, c)) else {
            continue;
        };
        let mut home = slot.locked();
        if !latest() {
            return unknown;
        }
        if let Some(tile) = home.page_folders.iter_mut().find(|f| f.path == dir) {
            tile.cover = Some(cover);
            home.bump_tiles();
        }
        drop(home);
        tick();
    }
    unknown
}

/// The tile of `dir`; `None` for a folder the page does not show.
fn look(
    dir: &Path,
    tidy: bool,
    kinds: MediaKinds,
    hidden: &NotInterested,
) -> Option<SubfolderEntry> {
    let deadline = Instant::now() + PER_FOLDER;
    let chain = media_tree::page_entry(dir, tidy, kinds, deadline)?;
    Some(SubfolderEntry::read(chain, hidden, kinds, deadline))
}

/// Puts what was found in the places of the tiles that were names; a tile without anything to
/// show goes away.
fn put(home: &mut HomeData, found: Vec<(usize, Option<SubfolderEntry>)>) {
    for (rank, tile) in found {
        let at = home.page_folders.iter().position(|f| f.rank == rank);
        match (at, tile) {
            (Some(at), Some(tile)) => {
                // A picture and totals known from before stay until there are new ones.
                let old = &home.page_folders[at];
                let mut tile = tile;
                if tile.totals.is_none() && old.path == tile.path {
                    tile.totals = old.totals;
                }
                if let (Some(new), Some(old)) = (&mut tile.cover, &old.cover)
                    && new.path == old.path
                    && new.thumbnail.is_none()
                {
                    new.thumbnail = old.thumbnail.clone();
                }
                home.page_folders[at] = tile;
            }
            (Some(at), None) => {
                home.page_folders.remove(at);
            }
            (None, Some(tile)) => home.page_folders.push(tile),
            (None, None) => {}
        }
    }
}

/// `cover` with its picture; `None` when it has one already or none can be made.
fn with_picture(
    lib: &Library,
    mut cover: crate::home::VideoEntry,
) -> Option<crate::home::VideoEntry> {
    if cover.thumbnail.is_some() {
        return None;
    }
    if cover.kind == crate::photo::EntryKind::Photo {
        let _reading = crate::volumes::read_guard(&cover.path);
        cover.thumbnail = crate::photo::thumbs::cover_png(&crate::photo::thumbs::Request {
            path: cover.path.clone(),
            size: cover.photo.size,
            mtime: cover.photo.mtime(),
            edge: crate::photo::thumbs::LONG_EDGE,
            show: false,
        });
    } else {
        crate::home::complete_picture(lib, &mut cover, 0);
    }
    cover.thumbnail.is_some().then_some(cover)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home::Page;

    fn course(root: &Path, name: &str, file: &str) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(file), b"x").unwrap();
    }

    fn names(home: &HomeData) -> Vec<(String, bool)> {
        home.page_folders
            .iter()
            .map(|f| (f.name.clone(), f.counted))
            .collect()
    }

    fn fixture() -> (tempfile::TempDir, Library, Page) {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::folder::canonical(tmp.path());
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        let top = root.join("courses");
        course(&top, "a", "1.mp4");
        course(&top, "b", "notes.txt");
        course(&top, "c/inner", "2.mp4");
        std::fs::write(top.join("intro.mp4"), b"x").unwrap();
        (tmp, lib, Page::Folder(top))
    }

    #[test]
    fn a_quick_page_lists_names_only_and_the_tiles_are_filled_in_after_it() {
        let (_tmp, lib, page) = fixture();
        let quick =
            HomeData::load_quick(&lib, &page, FolderSort::Name, true, MediaKinds::ALL_VISUAL);
        assert!(quick.looking);
        assert_eq!(quick.page_videos.len(), 1, "its own files are there");
        let named = |n: &str| (n.to_owned(), false);
        assert_eq!(names(&quick), [named("a"), named("b"), named("c")]);

        let todo = todo(&quick, usize::MAX);
        assert_eq!(todo.len(), 3);
        let slot = Mutex::new(HomeData {
            hidden_tiles_kind: MediaKinds::EVERYTHING,
            ..quick
        });
        let view = View {
            tidy: true,
            sort: FolderSort::Name,
        };
        run(&lib, &slot, todo, view, &|| true, &|| {});
        let home = slot.into_inner().unwrap();
        assert!(!home.looking);
        assert_eq!(
            names(&home),
            [("a".to_owned(), true), ("c / inner".to_owned(), true)],
            "the folder without media is gone, the chain is one tile"
        );
    }

    #[test]
    fn a_page_that_moved_on_is_left_alone() {
        let (_tmp, lib, page) = fixture();
        let quick =
            HomeData::load_quick(&lib, &page, FolderSort::Name, true, MediaKinds::ALL_VISUAL);
        let todo = todo(&quick, usize::MAX);
        let slot = Mutex::new(quick);
        let view = View {
            tidy: true,
            sort: FolderSort::Name,
        };
        run(&lib, &slot, todo, view, &|| false, &|| panic!("told"));
        assert!(
            slot.into_inner()
                .unwrap()
                .page_folders
                .iter()
                .all(|f| !f.counted)
        );
    }

    #[test]
    fn a_page_read_again_shows_what_it_knew_of_the_tiles_it_has_no_time_for() {
        let (_tmp, lib, page) = fixture();
        let load = || HomeData::load(&lib, &page, FolderSort::Name, true, MediaKinds::ALL_VISUAL);
        let old = load();
        assert_eq!(old.page_folders.len(), 2);
        let mut new = HomeData {
            looking: false,
            ..HomeData::load_quick(&lib, &page, FolderSort::Name, true, MediaKinds::ALL_VISUAL)
        };
        assert_eq!(todo(&new, usize::MAX).len(), 3);
        carry(&mut new, &old);
        assert_eq!(
            names(&new),
            [("a".to_owned(), true), ("c / inner".to_owned(), true)]
        );
        // A page that was still being looked into keeps what it found, and the names of the rest.
        let mut again =
            HomeData::load_quick(&lib, &page, FolderSort::Name, true, MediaKinds::ALL_VISUAL);
        carry(
            &mut again,
            &HomeData {
                looking: true,
                ..old
            },
        );
        assert_eq!(
            names(&again),
            [
                ("a".to_owned(), true),
                ("b".to_owned(), false),
                ("c / inner".to_owned(), true)
            ]
        );
    }

    #[test]
    fn totals_carried_over_from_before_are_worked_out_again() {
        let (_tmp, lib, page) = fixture();
        let load = || HomeData::load(&lib, &page, FolderSort::Name, true, MediaKinds::ALL_VISUAL);
        let mut old = load();
        let a = old.page_folders[0].path.clone();
        let stale = crate::folder::media_tree::Totals::default();
        assert!(old.set_totals(&a, stale));
        let mut new =
            HomeData::load_quick(&lib, &page, FolderSort::Name, true, MediaKinds::ALL_VISUAL);
        let todo = todo(&new, usize::MAX);
        carry(&mut new, &old);
        assert!(new.page_folders[0].totals.is_some(), "shown meanwhile");
        let slot = Mutex::new(new);
        let view = View {
            tidy: true,
            sort: FolderSort::Name,
        };
        let unknown = run(&lib, &slot, todo, view, &|| true, &|| {});
        assert!(unknown.contains(&a));
        assert!(slot.locked().page_folders[0].totals.is_some());
    }
}
