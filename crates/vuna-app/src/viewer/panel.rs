//! The photo viewer's side panel (the list of the folder's photos next to the picture): the
//! order it puts the photos in, how its rows or tiles are laid out, which of them exist at the
//! scroll position, in what order their thumbnails are wanted, and what the arrow keys mean while
//! it is open. Pure; the window half is `app/photo_panel.rs` and `ui/photopanel.slint`.
//!
//! The list can hold thousands of photos, so the window only ever builds the rows in sight and a
//! few around them; the list's full height is told to the scrollbar from the count.

use crate::folder::name_cmp;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Rows built above and below the ones in sight, so a short scroll shows no gap.
pub const OVERSCAN: usize = 6;

/// What the panel orders the photos by. Mirrors the criteria of the folder page (name, date,
/// size, date taken) and is the one place to swap for the listing's shared criterion type, once
/// there is one (`from_folder_sort` and `to_folder_sort` are the bridge).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortBy {
    Name,
    /// The file's modification time.
    Date,
    Size,
    /// The date taken, the modification time for a photo without one.
    Taken,
}

impl SortBy {
    /// In the order of the menu, after "as on the page".
    pub const ALL: [SortBy; 4] = [SortBy::Name, SortBy::Date, SortBy::Size, SortBy::Taken];

    /// The direction the folder page gives the criterion (A to Z, the rest biggest or newest
    /// first); picking the criterion starts there.
    pub fn default_descending(self) -> bool {
        self != SortBy::Name
    }

    /// The code the window uses: 0 is "as on the page", then the place in `ALL` plus one.
    pub fn code(by: Option<SortBy>) -> i32 {
        by.and_then(|b| SortBy::ALL.iter().position(|a| *a == b))
            .map_or(0, |i| i as i32 + 1)
    }

    pub fn from_code(code: i32) -> Option<SortBy> {
        usize::try_from(code - 1)
            .ok()
            .and_then(|i| SortBy::ALL.get(i).copied())
    }

    /// The criterion and direction a page's named sort stands for, if the panel has one.
    #[allow(dead_code)] // The bridge to the listing's sort model, for when the two are merged.
    pub fn from_folder_sort(sort: crate::home::FolderSort) -> Option<(SortBy, bool)> {
        use crate::home::FolderSort as F;
        match sort {
            F::Name => Some((SortBy::Name, false)),
            F::Newest => Some((SortBy::Date, true)),
            F::Oldest => Some((SortBy::Date, false)),
            F::Size => Some((SortBy::Size, true)),
            F::Taken => Some((SortBy::Taken, true)),
            F::NameDesc => Some((SortBy::Name, true)),
            F::SizeAsc => Some((SortBy::Size, false)),
            F::TakenOldest => Some((SortBy::Taken, false)),
            F::Length | F::LengthAsc | F::Shuffle => None,
        }
    }

    /// The page's named sort that is this criterion and direction, if there is one.
    #[allow(dead_code)] // See `from_folder_sort`.
    pub fn to_folder_sort(self, descending: bool) -> Option<crate::home::FolderSort> {
        use crate::home::FolderSort as F;
        match (self, descending) {
            (SortBy::Name, false) => Some(F::Name),
            (SortBy::Name, true) => Some(F::NameDesc),
            (SortBy::Size, false) => Some(F::SizeAsc),
            (SortBy::Taken, false) => Some(F::TakenOldest),
            (SortBy::Date, true) => Some(F::Newest),
            (SortBy::Date, false) => Some(F::Oldest),
            (SortBy::Size, true) => Some(F::Size),
            (SortBy::Taken, true) => Some(F::Taken),
        }
    }
}

/// The order the photos of a viewer are in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PanelOrder {
    /// The page's own, the way the viewer was opened.
    #[default]
    Page,
    /// By a criterion, the last one first when the flag is set.
    Sorted(SortBy, bool),
    Shuffle,
}

/// What the panel remembers between runs, for every folder alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelPrefs {
    /// `None`: as on the page.
    pub by: Option<SortBy>,
    pub descending: bool,
    pub shuffle: bool,
    /// Tiles without names instead of the list with them.
    pub tiles: bool,
    /// The edge of a tile, in logical pixels.
    pub tile: u32,
    /// The width the panel was dragged to, 0 for the default.
    pub width: u32,
}

/// The smallest and the largest tile, and the step of the size control.
pub const TILE_MIN: u32 = 64;
pub const TILE_MAX: u32 = 160;
pub const TILE_STEP: u32 = 16;
pub const TILE_DEFAULT: u32 = 96;
/// The panel's width range (logical pixels).
pub const WIDTH_MIN: f32 = 220.0;
pub const WIDTH_MAX: f32 = 480.0;

impl Default for PanelPrefs {
    fn default() -> Self {
        PanelPrefs {
            by: None,
            descending: false,
            shuffle: false,
            tiles: false,
            tile: TILE_DEFAULT,
            width: 0,
        }
    }
}

impl PanelPrefs {
    /// The order the viewer's photos should be in.
    pub fn order(&self) -> PanelOrder {
        if self.shuffle {
            PanelOrder::Shuffle
        } else {
            self.by.map_or(PanelOrder::Page, |by| {
                PanelOrder::Sorted(by, self.descending)
            })
        }
    }

    /// The tile size, kept on a step inside the range.
    pub fn tile_size(&self) -> u32 {
        snap_tile(self.tile)
    }

    /// Picks the criterion (`None`: as on the page), starting in its usual direction. Picking the
    /// one that is on already keeps the direction. Shuffle goes off: a chosen order replaces it.
    pub fn pick_by(&mut self, by: Option<SortBy>) {
        if self.by != by {
            self.by = by;
            self.descending = by.is_some_and(SortBy::default_descending);
        }
        self.shuffle = false;
    }
}

/// `size` on the step grid inside the tile range.
pub fn snap_tile(size: u32) -> u32 {
    let size = size.clamp(TILE_MIN, TILE_MAX);
    TILE_MIN + (size - TILE_MIN + TILE_STEP / 2) / TILE_STEP * TILE_STEP
}

/// The number of positions of the size control.
pub const TILE_LEVELS: i32 = ((TILE_MAX - TILE_MIN) / TILE_STEP + 1) as i32;

pub fn tile_level(size: u32) -> i32 {
    ((snap_tile(size) - TILE_MIN) / TILE_STEP) as i32
}

pub fn tile_of_level(level: i32) -> u32 {
    TILE_MIN + level.clamp(0, TILE_LEVELS - 1) as u32 * TILE_STEP
}

/// The width the user dragged the panel to, as it is kept: 0 for "not dragged", else inside the
/// range (a viewer too narrow for it narrows it further, in `ui/photoview.slint`).
pub fn kept_width(dragged: f32) -> u32 {
    if dragged.is_finite() && dragged > 0.0 {
        dragged.clamp(WIDTH_MIN, WIDTH_MAX).round() as u32
    } else {
        0
    }
}

/// `photos` put in the order of `by`, biggest, newest or last first when `descending`. `key`
/// gives the number to order by (a missing one goes last in either direction); a name order
/// does not ask for it. Ties, and the photos without a key, keep the natural name order
/// whichever the direction is.
pub fn sort_photos(
    photos: &[PathBuf],
    by: SortBy,
    descending: bool,
    key: impl Fn(&Path) -> Option<i64>,
) -> Vec<PathBuf> {
    let mut rows: Vec<(&PathBuf, Option<i64>)> = photos
        .iter()
        .map(|p| (p, (by != SortBy::Name).then(|| key(p)).flatten()))
        .collect();
    rows.sort_by(|(a, ka), (b, kb)| {
        let by_key = match by {
            SortBy::Name => {
                let o = name_cmp(a, b);
                if descending { o.reverse() } else { o }
            }
            _ => match (ka, kb) {
                (Some(x), Some(y)) if descending => y.cmp(x),
                (Some(x), Some(y)) => x.cmp(y),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            },
        };
        by_key.then_with(|| name_cmp(a, b)).then_with(|| a.cmp(b))
    });
    rows.into_iter().map(|(p, _)| p.clone()).collect()
}

/// The page's order again: the photos of `page` that are still in `now`, then the ones of `now`
/// that `page` never had (in the order they are in now).
pub fn restore_page(page: &[PathBuf], now: &[PathBuf]) -> Vec<PathBuf> {
    let have: HashSet<&PathBuf> = now.iter().collect();
    let mut seen: HashSet<&PathBuf> = HashSet::new();
    let mut out: Vec<PathBuf> = page
        .iter()
        .filter(|p| have.contains(p) && seen.insert(p))
        .cloned()
        .collect();
    out.extend(now.iter().filter(|p| !seen.contains(p)).cloned());
    out
}

/// How the rows or tiles are laid out in the panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    /// Items in a row: 1 in the list.
    pub cols: usize,
    /// The edge of a tile (in the list, the row's height) and the space between rows.
    pub cell: f32,
    pub gap: f32,
}

/// The height of a row of the list, and the space under it.
pub const LIST_ROW: f32 = 60.0;
pub const LIST_GAP: f32 = 4.0;
/// The space between tiles.
pub const TILE_GAP: f32 = 4.0;

impl Grid {
    pub fn list() -> Grid {
        Grid {
            cols: 1,
            cell: LIST_ROW,
            gap: LIST_GAP,
        }
    }

    /// Square tiles of about `tile` pixels filling `width` exactly: as many as fit in a row, each
    /// widened a little to take up the room that is left.
    pub fn tiles(width: f32, tile: f32) -> Grid {
        let tile = tile.max(1.0);
        let cols = (((width + TILE_GAP) / (tile + TILE_GAP)).floor() as usize).max(1);
        let cell = ((width - (cols - 1) as f32 * TILE_GAP) / cols as f32).max(1.0);
        Grid {
            cols,
            cell,
            gap: TILE_GAP,
        }
    }

    /// From one row's top to the next one's.
    pub fn pitch(&self) -> f32 {
        self.cell + self.gap
    }

    pub fn row_of(&self, index: usize) -> usize {
        index / self.cols
    }

    pub fn rows(&self, count: usize) -> usize {
        count.div_ceil(self.cols)
    }

    /// The top of the row of `index`, in the content's own coordinates.
    pub fn top_of(&self, index: usize) -> f32 {
        self.row_of(index) as f32 * self.pitch()
    }

    /// Where to scroll so that `index` is in the middle of a view `view` high, kept inside the
    /// content of `count` items; `None` when it is in sight whole already at `scrolled`.
    pub fn reveal(&self, index: usize, count: usize, scrolled: f32, view: f32) -> Option<f32> {
        let top = self.top_of(index);
        if top >= scrolled && top + self.cell <= scrolled + view {
            return None;
        }
        let height = (self.rows(count) as f32 * self.pitch() - self.gap).max(0.0);
        let most = (height - view).max(0.0);
        Some((top - (view - self.cell) / 2.0).clamp(0.0, most))
    }

    /// The items in sight, given the rows the window reports (the first that shows at all, and
    /// the one after the last).
    pub fn visible(&self, first_row: i32, end_row: i32, count: usize) -> Range<usize> {
        let scale = |r: i32| (i64::from(r) * self.cols as i64).clamp(0, i64::from(i32::MAX)) as i32;
        visible_rows(scale(first_row), scale(end_row), count)
    }

    /// Items built beyond the ones in sight: `OVERSCAN` rows.
    pub fn overscan(&self) -> usize {
        OVERSCAN * self.cols
    }
}

/// The items in sight, as the list reports them: the first that shows at all, and the one after
/// the last. Whatever the list says is kept inside the photos there are.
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
    fn names_go_in_natural_order_either_way() {
        let p = paths(&["img10.jpg", "img2.jpg", "IMG1.jpg"]);
        let up = sort_photos(&p, SortBy::Name, false, |_| None);
        assert_eq!(names(&up), ["IMG1.jpg", "img2.jpg", "img10.jpg"]);
        let down = sort_photos(&p, SortBy::Name, true, |_| None);
        assert_eq!(names(&down), ["img10.jpg", "img2.jpg", "IMG1.jpg"]);
    }

    #[test]
    fn a_key_order_flips_with_the_direction_but_ties_keep_name_order() {
        let p = paths(&["a", "b", "c", "d", "e"]);
        let key = |path: &Path| match path.file_name().unwrap().to_str().unwrap() {
            "a" => Some(5),
            "b" => Some(1),
            "c" => Some(5),
            "d" => None,
            _ => Some(3),
        };
        let small_first = sort_photos(&p, SortBy::Size, false, key);
        assert_eq!(names(&small_first), ["b", "e", "a", "c", "d"]);
        // Biggest first: the ties a and c are still a before c, and the one without a key is
        // last in either direction.
        let big_first = sort_photos(&p, SortBy::Size, true, key);
        assert_eq!(names(&big_first), ["a", "c", "e", "b", "d"]);
    }

    #[test]
    fn the_page_order_comes_back_around_what_changed() {
        let page = paths(&["c", "a", "b", "gone"]);
        let now = paths(&["a", "b", "c", "new"]);
        assert_eq!(names(&restore_page(&page, &now)), ["c", "a", "b", "new"]);
        assert_eq!(restore_page(&[], &now), now);
    }

    #[test]
    fn criteria_map_to_the_pages_named_sorts_and_back() {
        use crate::home::FolderSort as F;
        for sort in [
            F::Name,
            F::NameDesc,
            F::Newest,
            F::Oldest,
            F::Size,
            F::SizeAsc,
            F::Taken,
            F::TakenOldest,
        ] {
            let (by, desc) = SortBy::from_folder_sort(sort).unwrap();
            assert_eq!(by.to_folder_sort(desc), Some(sort));
        }
        assert_eq!(SortBy::from_folder_sort(F::Length), None);
        assert_eq!(SortBy::from_folder_sort(F::LengthAsc), None);
        assert_eq!(SortBy::from_folder_sort(F::Shuffle), None);
        // The page has no date taken ascending by another name, and no photo length.
        assert_eq!(SortBy::Date.to_folder_sort(true), Some(F::Newest));
        for by in SortBy::ALL {
            assert_eq!(SortBy::from_code(SortBy::code(Some(by))), Some(by));
        }
        assert_eq!(SortBy::code(None), 0);
        assert_eq!(SortBy::from_code(0), None);
        assert_eq!(SortBy::from_code(99), None);
    }

    #[test]
    fn picking_a_criterion_starts_in_its_usual_direction_and_ends_a_shuffle() {
        let mut p = PanelPrefs::default();
        assert_eq!(p.order(), PanelOrder::Page);
        p.pick_by(Some(SortBy::Date));
        assert_eq!(p.order(), PanelOrder::Sorted(SortBy::Date, true));
        p.descending = false;
        p.pick_by(Some(SortBy::Date));
        assert_eq!(p.order(), PanelOrder::Sorted(SortBy::Date, false));
        p.pick_by(Some(SortBy::Name));
        assert_eq!(p.order(), PanelOrder::Sorted(SortBy::Name, false));
        p.shuffle = true;
        assert_eq!(p.order(), PanelOrder::Shuffle);
        p.pick_by(Some(SortBy::Name));
        assert_eq!(p.order(), PanelOrder::Sorted(SortBy::Name, false));
        p.pick_by(None);
        assert_eq!(p.order(), PanelOrder::Page);
    }

    #[test]
    fn what_the_panel_remembers_survives_a_round_trip_and_odd_files() {
        let p = PanelPrefs {
            by: Some(SortBy::Taken),
            descending: true,
            shuffle: true,
            tiles: true,
            tile: 128,
            width: 400,
        };
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<PanelPrefs>(&json).unwrap(), p);
        // Fields that are missing take their defaults.
        let few: PanelPrefs = serde_json::from_str(r#"{"tiles":true}"#).unwrap();
        assert_eq!(
            few,
            PanelPrefs {
                tiles: true,
                ..PanelPrefs::default()
            }
        );
    }

    #[test]
    fn the_tile_size_stays_on_its_steps() {
        assert_eq!(snap_tile(0), 64);
        assert_eq!(snap_tile(64), 64);
        assert_eq!(snap_tile(71), 64);
        assert_eq!(snap_tile(73), 80);
        assert_eq!(snap_tile(1000), 160);
        assert_eq!(TILE_LEVELS, 7);
        for level in 0..TILE_LEVELS {
            assert_eq!(tile_level(tile_of_level(level)), level);
        }
        assert_eq!(tile_of_level(-4), 64);
        assert_eq!(tile_of_level(40), 160);
    }

    #[test]
    fn the_dragged_width_is_kept_inside_its_range() {
        assert_eq!(kept_width(0.0), 0);
        assert_eq!(kept_width(-5.0), 0);
        assert_eq!(kept_width(f32::NAN), 0);
        assert_eq!(kept_width(100.0), 220);
        assert_eq!(kept_width(333.4), 333);
        assert_eq!(kept_width(9000.0), 480);
    }

    #[test]
    fn tiles_fill_the_width_with_as_many_columns_as_fit() {
        let g = Grid::tiles(296.0, 96.0);
        assert_eq!(g.cols, 3);
        // Three tiles and two gaps take the whole width.
        assert!((g.cell * 3.0 + g.gap * 2.0 - 296.0).abs() < 1e-3);
        assert!(g.cell >= 96.0);
        // Never fewer than one column, never a tile wider than the room.
        let narrow = Grid::tiles(50.0, 160.0);
        assert_eq!(narrow.cols, 1);
        assert_eq!(narrow.cell, 50.0);
        // The most columns: 64 pixel tiles in the widest panel.
        let wide = Grid::tiles(456.0, 64.0);
        assert_eq!(wide.cols, 6);
        assert!(wide.cell >= 64.0 && wide.cell < 64.0 + 68.0 / 6.0 + 1.0);
        // A tile never gets smaller than asked, whatever the width.
        for w in (100..=480).step_by(7) {
            for t in (64..=160).step_by(16) {
                let g = Grid::tiles(w as f32, t as f32);
                assert!(g.cols >= 1);
                assert!(g.cell >= t.min(w) as f32 - 1e-3, "{w} {t} {g:?}");
                assert!(
                    (g.cell * g.cols as f32 + g.gap * (g.cols - 1) as f32 - w as f32).abs() < 1e-2
                        || g.cols == 1
                );
            }
        }
    }

    #[test]
    fn rows_and_places_of_the_grid() {
        let g = Grid {
            cols: 4,
            cell: 70.0,
            gap: 4.0,
        };
        assert_eq!(g.pitch(), 74.0);
        assert_eq!(g.row_of(0), 0);
        assert_eq!(g.row_of(3), 0);
        assert_eq!(g.row_of(4), 1);
        assert_eq!(g.rows(0), 0);
        assert_eq!(g.rows(8), 2);
        assert_eq!(g.rows(9), 3);
        assert_eq!(g.top_of(9), 148.0);
        // The rows the window reports are rows; the photos in sight are the ones in them.
        assert_eq!(g.visible(2, 5, 3000), 8..20);
        assert_eq!(g.visible(2, 5, 15), 8..15);
        assert_eq!(g.visible(-1, 2, 3000), 0..8);
        assert_eq!(g.visible(i32::MAX, i32::MAX, 3000), 3000..3000);
        // The list is one photo to a row, as before.
        let list = Grid::list();
        assert_eq!(list.pitch(), 64.0);
        assert_eq!(list.visible(10, 20, 3000), 10..20);
        assert_eq!(list.top_of(5), 320.0);
    }

    #[test]
    fn the_photo_on_screen_is_brought_to_the_middle_unless_it_is_in_sight() {
        let g = Grid::list();
        // In sight whole: nothing to do.
        assert_eq!(g.reveal(3, 100, 0.0, 400.0), None);
        // Below the view: centred (60 high row in 400).
        assert_eq!(g.reveal(50, 100, 0.0, 400.0), Some(3200.0 - 170.0));
        // Near the top and the end it stays inside the content.
        assert_eq!(g.reveal(1, 100, 500.0, 400.0), Some(0.0));
        let end = g.reveal(99, 100, 0.0, 400.0).unwrap();
        assert_eq!(end, 100.0 * 64.0 - 4.0 - 400.0);
        // A row cut off at the bottom edge counts as out of sight.
        assert!(g.reveal(6, 100, 0.0, 400.0).is_some());
        // The same in tiles: the row of the photo decides.
        let t = Grid {
            cols: 3,
            cell: 90.0,
            gap: 4.0,
        };
        assert_eq!(t.reveal(5, 300, 0.0, 400.0), None);
        assert_eq!(t.reveal(150, 300, 0.0, 400.0), Some(50.0 * 94.0 - 155.0));
    }

    #[test]
    fn a_window_of_tiles_stays_well_inside_what_the_list_keeps() {
        // The most that is built: the smallest tiles in the widest panel on a tall screen.
        let g = Grid::tiles(456.0, 64.0);
        let view_rows = (2000.0 / g.pitch()).ceil() as i32 + 1;
        let visible = g.visible(40, 40 + view_rows, 3000);
        let built = built_rows(&visible, 3000, g.overscan());
        assert!(built.len() < 400, "{} items built", built.len());
        // The thumbnails of everything built are asked for once.
        let order = fetch_order(&visible, &built, g.overscan());
        assert_eq!(order.len(), built.len());
        // The list at the same height holds far fewer.
        let l = Grid::list();
        let visible = l.visible(40, 40 + (2000.0 / l.pitch()).ceil() as i32 + 1, 3000);
        assert!(built_rows(&visible, 3000, l.overscan()).len() < 60);
    }
}
