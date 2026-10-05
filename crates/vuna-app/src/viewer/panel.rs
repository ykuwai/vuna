//! The photo viewer's side panel, the list of the folder's photos and videos next to the picture:
//! the same panel a video tab has (`ui/panel.slint`), over the viewer's own list. This is its pure
//! half: where the order of the list is remembered, the order a remembered order or a pick puts
//! the list in, what the order menu offers, which rows exist at the scroll position, in what
//! order their thumbnails are wanted, and what the arrow keys mean while it is open. The window
//! half is `app/photo_panel.rs`.
//!
//! The list can hold thousands of photos, so the window only ever builds the rows in sight and a
//! few around them; the list's full height is told to the panel from the count.

use crate::folder::{apply_custom, move_item, name_cmp, sort_items};
use crate::home::FolderSort;
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Rows built above and below the ones in sight, so a short scroll shows no gap.
pub const OVERSCAN: usize = 6;

/// The panel's width range (logical pixels), the one of a video tab's panel.
pub const WIDTH_MIN: f32 = 280.0;
pub const WIDTH_MAX: f32 = 640.0;

/// The width the user dragged the panel to, as it is kept: 0 for "not dragged", else inside the
/// range (a viewer too narrow for it narrows it further, in `ui/photoview.slint`).
pub fn kept_width(dragged: f32) -> u32 {
    if dragged.is_finite() && dragged > 0.0 {
        dragged.clamp(WIDTH_MIN, WIDTH_MAX).round() as u32
    } else {
        0
    }
}

/// Whether the panel has put the order a viewer's list is in under its own care yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PanelOrder {
    /// The page's own, the way the viewer was opened: the panel has not been opened on it.
    #[default]
    Page,
    /// The panel arranged it (what was remembered for the folder, or a pick or a drag since), and
    /// leaves it alone from then on.
    Arranged,
}

/// Where the order of a viewer's list is remembered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// Every photo and video of one folder (a folder page): the order a user gives it is the
    /// folder's, remembered like the side panel of a video tab does (D-060).
    Folder(PathBuf),
    /// A page's own list (the favorites, a search, several folders): an order given here is for
    /// this viewer only.
    Page,
}

impl Source {
    /// The code the window uses for where the list comes from (see `SidePanel.source`).
    pub fn code(&self) -> i32 {
        match self {
            Source::Folder(_) => 0,
            Source::Page => 3,
        }
    }

    pub fn folder(&self) -> Option<&Path> {
        match self {
            Source::Folder(dir) => Some(dir),
            Source::Page => None,
        }
    }
}

/// What a folder holds: every media file in it, and the videos among them that the user marked
/// "not interested" (a page leaves those out while their fold is shut).
pub struct Listing {
    pub files: Vec<PathBuf>,
    pub hidden: HashSet<PathBuf>,
}

/// Where the order of `list` is remembered: `Folder` when it is the media of one folder, all of
/// it (less what a page folds away), in whatever order, else `Page`. `listing` reads a folder.
pub fn source_of(list: &[PathBuf], listing: impl FnOnce(&Path) -> Listing) -> Source {
    let Some(dir) = list.first().and_then(|p| p.parent()) else {
        return Source::Page;
    };
    if list.iter().any(|p| p.parent() != Some(dir)) {
        return Source::Page;
    }
    let all = listing(dir);
    let held: HashSet<&PathBuf> = list.iter().collect();
    let in_folder: HashSet<&PathBuf> = all.files.iter().collect();
    let nothing_foreign = held.iter().all(|p| in_folder.contains(*p));
    let nothing_left_out = all
        .files
        .iter()
        .all(|p| held.contains(p) || all.hidden.contains(p));
    if nothing_foreign && nothing_left_out {
        Source::Folder(dir.to_path_buf())
    } else {
        Source::Page
    }
}

/// `list` put in the order `sort` names, ties in natural name order. `length` gives a video's
/// length where it is known and `taken` when a photo was taken (unix seconds). `key` stands for
/// the list where a random order is kept (the folder, for a folder's list).
pub fn sorted(
    mut list: Vec<PathBuf>,
    key: &Path,
    sort: FolderSort,
    length: impl Fn(&Path) -> Option<f64>,
    taken: impl Fn(&Path) -> Option<i64>,
) -> Vec<PathBuf> {
    list.sort_by(|a, b| name_cmp(a, b));
    sort_items(
        &mut list,
        key,
        |p| p.as_path(),
        |p| length(p),
        |p| taken(p),
        sort,
    );
    list
}

/// The order a folder's list has when the panel is opened on it: its remembered sort (the page's
/// order without one), with the order the user dragged it into laid over that, as a video tab's
/// panel does.
pub fn remembered(
    page: Vec<PathBuf>,
    sorted: Option<Vec<PathBuf>>,
    dragged: &[PathBuf],
) -> Vec<PathBuf> {
    apply_custom(sorted.unwrap_or(page), dragged)
}

/// `list` with the item at `from` moved to `to` (the place it has afterwards). `None` when
/// nothing moves.
pub fn dragged(list: &[PathBuf], from: usize, to: usize) -> Option<Vec<PathBuf>> {
    let mut moved = list.to_vec();
    move_item(&mut moved, from, to).then_some(moved)
}

/// What the panel's order control shows of how a list is ordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrderShown {
    /// -1 for the page's order or an order the user dragged the rows into, else the index of a
    /// named sort in `FolderSort::ALL`.
    pub sort: i32,
    /// With `sort` -1: the list is in the order of its page, not one of the user's own.
    pub page_order: bool,
}

pub fn order_shown(sort: Option<FolderSort>, custom: bool) -> OrderShown {
    if custom {
        return OrderShown {
            sort: -1,
            page_order: false,
        };
    }
    match sort.and_then(|s| FolderSort::ALL.iter().position(|a| *a == s)) {
        Some(i) => OrderShown {
            sort: i as i32,
            page_order: false,
        },
        None => OrderShown {
            sort: -1,
            page_order: true,
        },
    }
}

/// The criteria the order menu offers for a list: name, date and size always, the length where
/// there are videos and the date taken where there are photos (the numbers are the order a
/// criterion starts with, see `ui/sorts.slint`).
pub fn sort_keys(videos: bool, photos: bool) -> Vec<i32> {
    let mut keys = vec![0, 1, 2];
    if videos {
        keys.push(3);
    }
    if photos {
        keys.push(6);
    }
    keys
}

/// The items in sight, as the list reports them: the first that shows at all, and the one after
/// the last. Whatever the list says is kept inside the items there are.
pub fn visible_rows(first: i32, end: i32, count: usize) -> Range<usize> {
    let first = (first.max(0) as usize).min(count);
    let end = (end.max(0) as usize).clamp(first, count);
    first..end
}

/// The items the window holds: those in sight and `overscan` on each side.
pub fn built_rows(visible: &Range<usize>, count: usize, overscan: usize) -> Range<usize> {
    if visible.is_empty() {
        return 0..0;
    }
    visible.start.saturating_sub(overscan)..(visible.end + overscan).min(count)
}

/// The order to ask for thumbnails in: the items in sight first, then the ones around them,
/// nearest first (below before above at the same distance, as that is the way one scrolls).
pub fn fetch_order(visible: &Range<usize>, built: &Range<usize>, overscan: usize) -> Vec<usize> {
    let mut order: Vec<usize> = visible.clone().collect();
    for step in 1..=overscan {
        let below = visible.end + step - 1;
        if below < built.end {
            order.push(below);
        }
        if visible.start >= step && visible.start - step >= built.start {
            order.push(visible.start - step);
        }
    }
    order
}

/// What Up and Down do in front of a photo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpDown {
    /// Move a zoomed picture.
    Pan,
    /// Go to the previous or the next photo, like the panel's list.
    Step,
}

/// With the list open the arrows walk it, unless there is a zoomed picture to move around:
/// then they pan, as they do without the list.
pub fn up_down(panel_open: bool, can_pan: bool) -> UpDown {
    if panel_open && !can_pan {
        UpDown::Step
    } else {
        UpDown::Pan
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names
            .iter()
            .map(|n| PathBuf::from(format!("/d/{n}")))
            .collect()
    }

    fn names(v: &[PathBuf]) -> Vec<String> {
        v.iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn the_rows_in_sight_are_kept_inside_the_list() {
        assert_eq!(visible_rows(0, 10, 3000), 0..10);
        assert_eq!(visible_rows(500, 510, 3000), 500..510);
        assert_eq!(visible_rows(2995, 3005, 3000), 2995..3000);
        assert_eq!(visible_rows(9000, 9010, 3000), 3000..3000);
        // A bounce above the top, a nonsense report, an empty list.
        assert_eq!(visible_rows(-3, 7, 3000), 0..7);
        assert_eq!(visible_rows(10, 4, 3000), 10..10);
        assert_eq!(visible_rows(0, 10, 0), 0..0);
        // A short list is all in sight.
        assert_eq!(visible_rows(0, 10, 3), 0..3);
    }

    #[test]
    fn a_few_rows_are_built_around_the_ones_in_sight() {
        let visible = 100..110;
        assert_eq!(built_rows(&visible, 3000, OVERSCAN), 94..116);
        assert_eq!(built_rows(&(0..10), 3000, OVERSCAN), 0..16);
        assert_eq!(built_rows(&(2995..3000), 3000, OVERSCAN), 2989..3000);
        assert_eq!(built_rows(&(0..0), 3000, OVERSCAN), 0..0);
        // Never more rows than there are, however long the list.
        let big = visible_rows(900_000, 900_010, 3000);
        assert!(built_rows(&big, 3000, OVERSCAN).len() <= 3000);
    }

    #[test]
    fn thumbnails_are_asked_for_in_sight_first_then_outwards() {
        let visible = 100..104;
        let built = built_rows(&visible, 3000, OVERSCAN);
        let order = fetch_order(&visible, &built, OVERSCAN);
        assert_eq!(&order[..4], &[100, 101, 102, 103]);
        assert_eq!(&order[4..8], &[104, 99, 105, 98]);
        // Every built row is asked for exactly once.
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, built.clone().collect::<Vec<_>>());
        // At the top there is nothing above to ask for.
        let visible = 0..4;
        let order = fetch_order(&visible, &built_rows(&visible, 3000, OVERSCAN), OVERSCAN);
        assert_eq!(order, (0..10).collect::<Vec<_>>());
        // Near the end the rows beyond it are not invented.
        let visible = 2996..3000;
        let order = fetch_order(&visible, &built_rows(&visible, 3000, OVERSCAN), OVERSCAN);
        assert!(order.iter().all(|&r| r < 3000));
        assert_eq!(order.len(), 10);
    }

    #[test]
    fn up_and_down_walk_the_list_unless_the_picture_can_be_moved() {
        assert_eq!(up_down(true, false), UpDown::Step);
        assert_eq!(up_down(true, true), UpDown::Pan);
        assert_eq!(up_down(false, false), UpDown::Pan);
        assert_eq!(up_down(false, true), UpDown::Pan);
    }

    #[test]
    fn the_dragged_width_is_kept_inside_its_range() {
        assert_eq!(kept_width(0.0), 0);
        assert_eq!(kept_width(-5.0), 0);
        assert_eq!(kept_width(f32::NAN), 0);
        assert_eq!(kept_width(100.0), 280);
        assert_eq!(kept_width(333.4), 333);
        assert_eq!(kept_width(9000.0), 640);
    }

    fn listing(files: &[&str], hidden: &[&str]) -> impl FnOnce(&Path) -> Listing {
        let files = paths(files);
        let hidden: HashSet<PathBuf> = paths(hidden).into_iter().collect();
        move |_| Listing { files, hidden }
    }

    #[test]
    fn the_order_of_a_whole_folder_is_the_folders_and_any_other_list_keeps_its_own() {
        let dir = |d: &str| Source::Folder(PathBuf::from(d));
        // The folder's media in any order.
        let all = paths(&["b.jpg", "a.mp4", "c.png"]);
        assert_eq!(
            source_of(&all, listing(&["a.mp4", "b.jpg", "c.png"], &[])),
            dir("/d")
        );
        // A page folds away the videos marked not interested; they are still the folder's.
        let shown = paths(&["a.mp4", "b.jpg"]);
        assert_eq!(
            source_of(&shown, listing(&["a.mp4", "b.jpg", "c.mp4"], &["c.mp4"])),
            dir("/d")
        );
        // A part of the folder (a filter, the favorites) is not the folder's order.
        assert_eq!(
            source_of(&shown, listing(&["a.mp4", "b.jpg", "c.png"], &[])),
            Source::Page
        );
        // Files from two folders, a file the folder does not have, and nothing at all.
        let two = vec![PathBuf::from("/d/a.jpg"), PathBuf::from("/e/b.jpg")];
        assert_eq!(source_of(&two, listing(&[], &[])), Source::Page);
        assert_eq!(
            source_of(&paths(&["gone.jpg"]), listing(&["a.jpg"], &[])),
            Source::Page
        );
        assert_eq!(source_of(&[], listing(&[], &[])), Source::Page);
        assert_eq!(dir("/d").code(), 0);
        assert_eq!(Source::Page.code(), 3);
        assert_eq!(dir("/d").folder(), Some(Path::new("/d")));
        assert_eq!(Source::Page.folder(), None);
    }

    #[test]
    fn photos_and_videos_are_sorted_together_by_what_each_has() {
        let list = paths(&["img10.jpg", "clip.mp4", "img2.jpg", "other.mp4"]);
        let key = Path::new("/d");
        let by_name = sorted(list.clone(), key, FolderSort::Name, |_| None, |_| None);
        assert_eq!(
            names(&by_name),
            ["clip.mp4", "img2.jpg", "img10.jpg", "other.mp4"]
        );
        let backwards = sorted(list.clone(), key, FolderSort::NameDesc, |_| None, |_| None);
        assert_eq!(
            names(&backwards),
            ["other.mp4", "img10.jpg", "img2.jpg", "clip.mp4"]
        );
        // Longest first: a photo has no length and goes last, the videos by their lengths.
        let len = |p: &Path| match p.file_name()?.to_str()? {
            "clip.mp4" => Some(5.0),
            "other.mp4" => Some(60.0),
            _ => None,
        };
        let by_length = sorted(list.clone(), key, FolderSort::Length, len, |_| None);
        assert_eq!(
            names(&by_length),
            ["other.mp4", "clip.mp4", "img2.jpg", "img10.jpg"]
        );
        // Date taken, newest first: the photos by their date, the others by the file's time (none
        // here, so they follow in name order).
        let taken = |p: &Path| match p.file_name()?.to_str()? {
            "img2.jpg" => Some(100),
            "img10.jpg" => Some(200),
            _ => None,
        };
        let by_taken = sorted(list, key, FolderSort::Taken, |_| None, taken);
        assert_eq!(by_taken[..2], paths(&["img10.jpg", "img2.jpg"]));
    }

    #[test]
    fn the_remembered_order_is_the_sort_with_the_dragged_order_over_it() {
        let page = paths(&["a", "b", "c", "d"]);
        // Nothing remembered: the page's order.
        assert_eq!(remembered(page.clone(), None, &[]), page);
        // A sort replaces the page's order.
        let sorted_list = paths(&["d", "c", "b", "a"]);
        assert_eq!(
            remembered(page.clone(), Some(sorted_list.clone()), &[]),
            sorted_list
        );
        // The dragged order goes first, what it never had follows in the sort's order, and what
        // is gone drops out.
        let kept = paths(&["c", "gone", "a"]);
        assert_eq!(
            names(&remembered(page.clone(), None, &kept)),
            ["c", "a", "b", "d"]
        );
        assert_eq!(
            names(&remembered(page, Some(sorted_list), &kept)),
            ["c", "a", "d", "b"]
        );
    }

    #[test]
    fn a_drag_moves_one_row_to_where_it_is_dropped() {
        let list = paths(&["a", "b", "c", "d"]);
        assert_eq!(names(&dragged(&list, 0, 2).unwrap()), ["b", "c", "a", "d"]);
        assert_eq!(names(&dragged(&list, 3, 1).unwrap()), ["a", "d", "b", "c"]);
        // Dropped where it was, or somewhere that is not in the list: nothing moves.
        assert_eq!(dragged(&list, 2, 2), None);
        assert_eq!(dragged(&list, 1, 9), None);
        assert_eq!(dragged(&list, 9, 1), None);
    }

    #[test]
    fn the_order_control_says_how_the_list_is_ordered() {
        assert_eq!(
            order_shown(None, false),
            OrderShown {
                sort: -1,
                page_order: true
            }
        );
        // The user's own order covers any sort under it.
        assert_eq!(
            order_shown(Some(FolderSort::Size), true),
            OrderShown {
                sort: -1,
                page_order: false
            }
        );
        let shuffle = FolderSort::ALL
            .iter()
            .position(|s| *s == FolderSort::Shuffle)
            .unwrap() as i32;
        assert_eq!(shuffle, 5);
        assert_eq!(
            order_shown(Some(FolderSort::Shuffle), false),
            OrderShown {
                sort: 5,
                page_order: false
            }
        );
        assert_eq!(order_shown(Some(FolderSort::Name), false).sort, 0);
    }

    #[test]
    fn the_order_menu_offers_what_the_list_has() {
        assert_eq!(sort_keys(true, false), [0, 1, 2, 3]);
        assert_eq!(sort_keys(false, true), [0, 1, 2, 6]);
        assert_eq!(sort_keys(true, true), [0, 1, 2, 3, 6]);
        assert_eq!(sort_keys(false, false), [0, 1, 2]);
    }
}
