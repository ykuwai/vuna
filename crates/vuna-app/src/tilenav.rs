//! Moving a keyboard focus over the cards of a listing: left and right go along the reading
//! order (across rows), up and down go to the card nearest in x in the row above or below, and a
//! card that left the window is scrolled back into it.
//!
//! The rows are the ones Rust already lays out (`photo::justified` for the folder page, a fixed
//! number of columns for the card pages), so everything here is a pure function of positions: no
//! widget is looked at, and a folder of a hundred thousand cards costs what a row costs.

use crate::photo::justified::{Item, Layout};
use std::ops::Range;

/// Where one card is, in the section's own coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Cell {
    pub fn center_x(&self) -> f32 {
        self.x + self.w / 2.0
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// The rows of a listing, read-only. Indices count the cards in the order they are shown.
pub trait Grid {
    fn len(&self) -> usize;
    fn row_count(&self) -> usize;
    /// The cards of row `row`.
    fn row(&self, row: usize) -> Range<usize>;
    /// The row card `i` is in.
    fn row_of(&self, i: usize) -> usize;
    fn cell(&self, i: usize) -> Option<Cell>;
}

/// The justified rows of the folder page, as the presenter laid them out.
pub struct Justified<'a> {
    pub layout: &'a Layout,
    pub items: &'a [Item],
}

impl Grid for Justified<'_> {
    fn len(&self) -> usize {
        self.items.len()
    }

    fn row_count(&self) -> usize {
        self.layout.rows.len()
    }

    fn row(&self, row: usize) -> Range<usize> {
        self.layout.rows.get(row).map_or(0..0, |r| r.items.clone())
    }

    fn row_of(&self, i: usize) -> usize {
        self.layout
            .rows
            .partition_point(|r| r.items.end <= i)
            .min(self.layout.rows.len().saturating_sub(1))
    }

    fn cell(&self, i: usize) -> Option<Cell> {
        let slot = self.layout.slot(self.items, i)?;
        Some(Cell {
            x: slot.x,
            y: slot.y,
            w: slot.w,
            h: slot.h + slot.below,
        })
    }
}

/// Cards of one size in `columns` columns, the way the card pages (History, Favorites, a
/// playlist) place them.
pub struct Columns {
    pub len: usize,
    pub columns: usize,
    pub cell_w: f32,
    pub cell_h: f32,
}

impl Grid for Columns {
    fn len(&self) -> usize {
        self.len
    }

    fn row_count(&self) -> usize {
        self.len.div_ceil(self.columns.max(1))
    }

    fn row(&self, row: usize) -> Range<usize> {
        let c = self.columns.max(1);
        (row * c).min(self.len)..((row + 1) * c).min(self.len)
    }

    fn row_of(&self, i: usize) -> usize {
        i / self.columns.max(1)
    }

    fn cell(&self, i: usize) -> Option<Cell> {
        if i >= self.len {
            return None;
        }
        let c = self.columns.max(1);
        Some(Cell {
            x: (i % c) as f32 * self.cell_w,
            y: (i / c) as f32 * self.cell_h,
            w: self.cell_w,
            h: self.cell_h,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// Where a step from card `from` lands. Left and right go to the neighbour in reading order and
/// forget the column; up and down go to the card of the next row whose middle is nearest to
/// `goal_x` (the x the walk started from, so a walk down a ragged column does not drift).
/// Returns the card and the x to remember. At an edge the card stays.
pub fn step<G: Grid>(grid: &G, from: usize, dir: Dir, goal_x: Option<f32>) -> (usize, Option<f32>) {
    let n = grid.len();
    if n == 0 {
        return (0, None);
    }
    let from = from.min(n - 1);
    match dir {
        Dir::Left => (from.saturating_sub(1), None),
        Dir::Right => ((from + 1).min(n - 1), None),
        Dir::Up | Dir::Down => {
            let row = grid.row_of(from);
            let target = if dir == Dir::Up {
                row.checked_sub(1)
            } else {
                Some(row + 1).filter(|&r| r < grid.row_count())
            };
            let x = goal_x.or_else(|| grid.cell(from).map(|c| c.center_x()));
            let Some(target) = target else {
                return (from, x);
            };
            match x {
                Some(x) => (nearest_in_row(grid, target, x).unwrap_or(from), Some(x)),
                None => (from, None),
            }
        }
    }
}

/// The card of row `row` whose middle is nearest to `x`.
pub fn nearest_in_row<G: Grid>(grid: &G, row: usize, x: f32) -> Option<usize> {
    grid.row(row)
        .filter_map(|i| Some((i, (grid.cell(i)?.center_x() - x).abs())))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The first card with some of it below the line `top` (section coordinates), or the first card
/// of the last row when the window is below all of them.
pub fn first_in_view<G: Grid>(grid: &G, top: f32) -> Option<usize> {
    if grid.len() == 0 {
        return None;
    }
    let rows = grid.row_count();
    // Rows are in order of y: find the first one that ends below `top`.
    let (mut lo, mut hi) = (0, rows);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let ends = grid
            .row(mid)
            .filter_map(|i| grid.cell(i))
            .map(|c| c.bottom())
            .fold(f32::MIN, f32::max);
        if ends <= top {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let row = lo.min(rows.saturating_sub(1));
    grid.row(row).next()
}

/// The card to focus after the page was scrolled to `new_top`: in the row that has the focused
/// card's offset from the window's top (kept within the window), at the focused card's x.
pub fn follow_page<G: Grid>(
    grid: &G,
    from: usize,
    old_top: f32,
    new_top: f32,
    view_h: f32,
    goal_x: Option<f32>,
) -> Option<usize> {
    let cell = grid.cell(from)?;
    let offset = (cell.y - old_top).clamp(0.0, (view_h - cell.h).max(0.0));
    let y = new_top + offset;
    let x = goal_x.unwrap_or(cell.center_x());
    let row = row_at(grid, y);
    nearest_in_row(grid, row, x)
}

/// The row that holds the line `y`: the last row that starts at or above it.
pub fn row_at<G: Grid>(grid: &G, y: f32) -> usize {
    let rows = grid.row_count();
    if rows == 0 {
        return 0;
    }
    let (mut lo, mut hi) = (0, rows);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let top = grid
            .row(mid)
            .next()
            .and_then(|i| grid.cell(i))
            .map_or(f32::MAX, |c| c.y);
        if top <= y {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo.saturating_sub(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo::justified::GAP;

    fn photos(aspects: &[f32]) -> Vec<Item> {
        aspects
            .iter()
            .map(|&aspect| Item {
                aspect,
                below: 0.0,
                video: false,
            })
            .collect()
    }

    fn laid(items: &[Item], width: f32) -> Layout {
        Layout::scaled(items, width, 1.0)
    }

    #[test]
    fn left_and_right_follow_the_reading_order_across_rows() {
        let items = photos(&[1.5; 12]);
        let layout = laid(&items, 800.0);
        let g = Justified {
            layout: &layout,
            items: &items,
        };
        assert!(g.row_count() > 1);
        let end_of_first = g.row(0).end - 1;
        assert_eq!(step(&g, end_of_first, Dir::Right, None).0, end_of_first + 1);
        assert_eq!(step(&g, end_of_first + 1, Dir::Left, None).0, end_of_first);
        // The ends stay.
        assert_eq!(step(&g, 0, Dir::Left, None).0, 0);
        assert_eq!(step(&g, 11, Dir::Right, None).0, 11);
    }

    #[test]
    fn up_and_down_take_the_card_nearest_in_x_and_remember_the_column() {
        // Rows of different shapes: a wide card sits over several narrow ones.
        let items = photos(&[
            4.0, 4.0, 4.0, // a row of three wide cards
            1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, // narrow ones
        ]);
        let layout = laid(&items, 1000.0);
        let g = Justified {
            layout: &layout,
            items: &items,
        };
        let first_row = g.row(0);
        let second = g.row(1);
        assert!(first_row.len() < second.len(), "the wide row holds fewer");
        let from = first_row.start + 1;
        let cx = g.cell(from).unwrap().center_x();
        let (down, goal) = step(&g, from, Dir::Down, None);
        assert!(second.contains(&down));
        // Nobody in the row below is nearer to the starting middle.
        let best = second
            .clone()
            .map(|i| (g.cell(i).unwrap().center_x() - cx).abs())
            .fold(f32::MAX, f32::min);
        assert!((g.cell(down).unwrap().center_x() - cx).abs() <= best + 1e-3);
        assert_eq!(goal, Some(cx));
        // Going back up lands on the card it came from, because the column was remembered.
        assert_eq!(step(&g, down, Dir::Up, goal).0, from);
    }

    #[test]
    fn up_from_the_first_row_and_down_from_the_last_stay_put() {
        let items = photos(&[1.5; 9]);
        let layout = laid(&items, 600.0);
        let g = Justified {
            layout: &layout,
            items: &items,
        };
        assert_eq!(step(&g, 1, Dir::Up, None).0, 1);
        let last = g.len() - 1;
        assert_eq!(step(&g, last, Dir::Down, None).0, last);
    }

    #[test]
    fn a_short_last_row_still_takes_the_nearest_card() {
        let items = photos(&[1.5; 7]);
        let layout = laid(&items, 800.0);
        let g = Justified {
            layout: &layout,
            items: &items,
        };
        let last_row = g.row_count() - 1;
        let far_right = g.row(last_row - 1).end - 1;
        let (down, _) = step(&g, far_right, Dir::Down, None);
        assert!(g.row(last_row).contains(&down));
        // The nearest in a short row is its rightmost card.
        assert_eq!(down, g.row(last_row).end - 1);
    }

    #[test]
    fn columns_step_by_the_number_of_columns() {
        let g = Columns {
            len: 10,
            columns: 4,
            cell_w: 100.0,
            cell_h: 80.0,
        };
        assert_eq!(g.row_count(), 3);
        assert_eq!(step(&g, 1, Dir::Down, None).0, 5);
        assert_eq!(step(&g, 5, Dir::Down, None).0, 9);
        // The last row has two cards: column 3 of it is not there, so the nearest is 9.
        assert_eq!(step(&g, 7, Dir::Down, None).0, 9);
        assert_eq!(step(&g, 5, Dir::Up, None).0, 1);
        assert_eq!(step(&g, 3, Dir::Right, None).0, 4);
        assert_eq!(
            g.cell(6),
            Some(Cell {
                x: 200.0,
                y: 80.0,
                w: 100.0,
                h: 80.0
            })
        );
    }

    #[test]
    fn one_column_is_a_list() {
        let g = Columns {
            len: 3,
            columns: 1,
            cell_w: 300.0,
            cell_h: 60.0,
        };
        assert_eq!(step(&g, 0, Dir::Down, None).0, 1);
        assert_eq!(step(&g, 2, Dir::Down, None).0, 2);
        assert_eq!(step(&g, 1, Dir::Up, None).0, 0);
    }

    #[test]
    fn an_empty_listing_has_nowhere_to_go() {
        let g = Columns {
            len: 0,
            columns: 3,
            cell_w: 1.0,
            cell_h: 1.0,
        };
        assert_eq!(step(&g, 0, Dir::Down, None), (0, None));
        assert_eq!(first_in_view(&g, 0.0), None);
    }

    #[test]
    fn the_first_card_in_view_is_the_first_of_the_first_row_that_reaches_the_window() {
        let g = Columns {
            len: 40,
            columns: 4,
            cell_w: 100.0,
            cell_h: 80.0,
        };
        assert_eq!(first_in_view(&g, 0.0), Some(0));
        // A row that ends exactly at the top edge is out of view.
        assert_eq!(first_in_view(&g, 80.0), Some(4));
        assert_eq!(first_in_view(&g, 85.0), Some(4));
        // Below everything: the last row.
        assert_eq!(first_in_view(&g, 100_000.0), Some(36));
    }

    #[test]
    fn the_row_at_a_line_is_the_last_row_that_starts_above_it() {
        let items = photos(&[1.5; 30]);
        let layout = laid(&items, 600.0);
        let g = Justified {
            layout: &layout,
            items: &items,
        };
        assert_eq!(row_at(&g, 0.0), 0);
        let second_top = layout.rows[1].y;
        assert_eq!(row_at(&g, second_top - 0.5), 0);
        assert_eq!(row_at(&g, second_top), 1);
        assert_eq!(row_at(&g, 1.0e9), g.row_count() - 1);
    }

    #[test]
    fn a_page_jump_keeps_the_card_at_the_same_place_in_the_window() {
        let g = Columns {
            len: 100,
            columns: 4,
            cell_w: 100.0,
            cell_h: 100.0,
        };
        // Card 9 is in row 2 (y 200); the window shows 100..700, so it sits 100 down in it.
        let to = follow_page(&g, 9, 100.0, 600.0, 600.0, None).unwrap();
        // The window now starts at 600: the same offset (100) is the line 700, row 7, column 1.
        assert_eq!(to, 7 * 4 + 1);
        // At the top of the page the offset is clamped into the window.
        let to = follow_page(&g, 0, 0.0, 0.0, 600.0, None).unwrap();
        assert_eq!(to, 0);
    }

    #[test]
    fn the_gap_between_rows_does_not_make_a_row_unreachable() {
        // Rows are 6px apart: a line in the gap belongs to the row above.
        let items = photos(&[1.5; 20]);
        let layout = laid(&items, 600.0);
        let g = Justified {
            layout: &layout,
            items: &items,
        };
        let r0 = &layout.rows[0];
        assert_eq!(row_at(&g, r0.y + r0.h + GAP / 2.0), 0);
    }
}
