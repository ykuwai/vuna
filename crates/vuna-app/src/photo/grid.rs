//! The math of a grid that builds only the cards in view (`ui/photogrid.slint`), and the order
//! the pictures of a long folder are made in. `photogrid.slint` repeats the arithmetic of the
//! first half in Slint (it has to run there, every frame); the tests here pin the rules both
//! sides follow.

// The first half is the arithmetic that `photogrid.slint` repeats in Slint, where it has to run on
// every frame; here it is only exercised by the tests that pin the rules both sides follow.
#![cfg_attr(not(test), allow(dead_code))]

use std::ops::Range;

/// How many rows of `items` cards there are with `columns` to a row.
pub fn rows_total(items: usize, columns: usize) -> usize {
    items.div_ceil(columns.max(1))
}

/// The rows that a window onto the grid shows. `top` is how far the window's top edge is below
/// the grid's top edge (negative: the grid starts lower in the window) and `height` the window's
/// height, both in pixels; `row_height` includes the gap under the row. `None` when the window
/// shows no row at all.
pub fn visible_rows(top: f32, height: f32, row_height: f32, rows: usize) -> Option<Range<usize>> {
    if rows == 0 || row_height <= 0.0 || height <= 0.0 {
        return None;
    }
    let bottom = top + height;
    if bottom <= 0.0 || top >= rows as f32 * row_height {
        return None;
    }
    let first = (top / row_height).floor().max(0.0) as usize;
    // The row holding the last pixel row of the window.
    let last = ((bottom / row_height).ceil() as usize)
        .saturating_sub(1)
        .min(rows - 1);
    Some(first.min(rows - 1)..last + 1)
}

/// The items (indices) on the rows of `rows`.
pub fn items_of_rows(rows: &Range<usize>, columns: usize, items: usize) -> Range<usize> {
    let columns = columns.max(1);
    (rows.start * columns).min(items)..(rows.end * columns).min(items)
}

/// The window's items: `visible_rows` and `items_of_rows` together.
pub fn visible_items(
    top: f32,
    height: f32,
    row_height: f32,
    columns: usize,
    items: usize,
) -> Range<usize> {
    match visible_rows(top, height, row_height, rows_total(items, columns)) {
        Some(rows) => items_of_rows(&rows, columns, items),
        None => 0..0,
    }
}

/// How many rows of cards the grid builds: the rows a window of `view_height` can show at once
/// (one more than it holds, for the row cut by an edge) and `buffer` more above and below, but
/// never more than there are rows.
pub fn pool_rows(view_height: f32, row_height: f32, buffer: usize, rows: usize) -> usize {
    if row_height <= 0.0 {
        return rows.min(1);
    }
    let on_screen = (view_height.max(0.0) / row_height).ceil() as usize + 1;
    (on_screen + 2 * buffer).min(rows)
}

/// The first row of the built block when the window's first visible row is `top_row`: `buffer`
/// rows above it, kept inside the grid.
pub fn first_pool_row(top_row: usize, buffer: usize, pool: usize, rows: usize) -> usize {
    top_row
        .saturating_sub(buffer)
        .min(rows.saturating_sub(pool))
}

/// The row of the grid that the `k`th built row (0 to `pool` minus 1) shows when the block starts
/// at row `first`. A built row keeps its place while the block moves: scrolling by one row
/// changes what exactly one built row shows (the one that leaves at the top reappears at the
/// bottom), so a scroll rebinds one row of cards, not all of them.
pub fn pooled_row(k: usize, first: usize, pool: usize) -> usize {
    first + (k + pool - first % pool) % pool
}

/// The item that the card in `slot` (`columns` per built row) shows.
pub fn pooled_item(slot: usize, columns: usize, first: usize, pool: usize) -> usize {
    let columns = columns.max(1);
    pooled_row(slot / columns, first, pool) * columns + slot % columns
}

/// How soon a picture is wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// On screen now.
    Visible,
    /// Within a few screens of it: made next, and kept ready to show.
    Near,
    /// The rest of the folder, made last and only into the disk cache.
    Rest,
}

/// The order in which to make the pictures of a folder of `items` cards while `visible` is on
/// screen: the visible ones top to bottom, then the ones within `near` items of them, each step
/// further down and then further up, then the rest by their distance from the window, at most
/// `rest_cap` of them.
pub fn priorities(
    items: usize,
    visible: Range<usize>,
    near: usize,
    rest_cap: usize,
) -> Vec<(usize, Tier)> {
    let visible = visible.start.min(items)..visible.end.min(items);
    let mut out: Vec<(usize, Tier)> = visible.clone().map(|i| (i, Tier::Visible)).collect();
    let mut below = visible.end;
    let mut above = visible.start;
    let (mut taken_near, mut taken_rest) = (0, 0);
    // Alternate below and above; whichever side runs out lets the other go on.
    while below < items || above > 0 {
        for side in 0..2 {
            let i = if side == 0 && below < items {
                below += 1;
                below - 1
            } else if side == 1 && above > 0 {
                above -= 1;
                above
            } else {
                continue;
            };
            if taken_near < 2 * near {
                taken_near += 1;
                out.push((i, Tier::Near));
            } else if taken_rest < rest_cap {
                taken_rest += 1;
                out.push((i, Tier::Rest));
            }
        }
        if taken_near >= 2 * near && taken_rest >= rest_cap {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_counted_up() {
        assert_eq!(rows_total(0, 4), 0);
        assert_eq!(rows_total(1, 4), 1);
        assert_eq!(rows_total(4, 4), 1);
        assert_eq!(rows_total(5, 4), 2);
        assert_eq!(rows_total(3000, 5), 600);
        assert_eq!(rows_total(7, 0), 7);
    }

    #[test]
    fn the_visible_rows_follow_the_window() {
        // Rows of 100 px, 10 of them, a window of 250 px.
        let rows = |top, height| visible_rows(top, height, 100.0, 10);
        assert_eq!(rows(0.0, 250.0), Some(0..3));
        assert_eq!(rows(50.0, 250.0), Some(0..3));
        assert_eq!(rows(51.0, 250.0), Some(0..4));
        assert_eq!(rows(100.0, 100.0), Some(1..2));
        assert_eq!(rows(430.0, 250.0), Some(4..7));
        // The window reaches past the end: the last row is the last row.
        assert_eq!(rows(900.0, 500.0), Some(9..10));
        // The grid starts lower in the window than its top edge.
        assert_eq!(rows(-300.0, 450.0), Some(0..2));
        // Nothing of the grid in the window.
        assert_eq!(rows(-300.0, 250.0), None);
        assert_eq!(rows(1000.0, 250.0), None);
        assert_eq!(visible_rows(0.0, 250.0, 100.0, 0), None);
        assert_eq!(visible_rows(0.0, 0.0, 100.0, 10), None);
        assert_eq!(visible_rows(0.0, 250.0, 0.0, 10), None);
    }

    #[test]
    fn the_visible_items_end_with_the_list() {
        // 23 items, 5 to a row: rows of 5, 5, 5, 5, 3.
        assert_eq!(visible_items(0.0, 150.0, 100.0, 5, 23), 0..10);
        assert_eq!(visible_items(250.0, 400.0, 100.0, 5, 23), 10..23);
        assert_eq!(visible_items(0.0, 150.0, 100.0, 5, 0), 0..0);
        // The window is resized: the same position shows more rows, and a different number of
        // columns regroups the same items.
        assert_eq!(visible_items(0.0, 350.0, 100.0, 5, 23), 0..20);
        assert_eq!(visible_items(0.0, 150.0, 100.0, 3, 23), 0..6);
        assert_eq!(visible_items(0.0, 150.0, 100.0, 1, 23), 0..2);
    }

    #[test]
    fn the_pool_covers_the_window_and_a_buffer() {
        // A window of 450 px over rows of 100 shows at most 6 rows (one is cut by an edge).
        assert_eq!(pool_rows(450.0, 100.0, 0, 600), 6);
        assert_eq!(pool_rows(450.0, 100.0, 2, 600), 10);
        // Never more than the grid has.
        assert_eq!(pool_rows(450.0, 100.0, 2, 4), 4);
        assert_eq!(pool_rows(450.0, 100.0, 2, 0), 0);
        // A taller window needs a bigger pool.
        assert!(pool_rows(1200.0, 100.0, 1, 600) > pool_rows(450.0, 100.0, 1, 600));
    }

    #[test]
    fn the_block_starts_above_the_window_and_stays_inside_the_grid() {
        assert_eq!(first_pool_row(0, 2, 10, 600), 0);
        assert_eq!(first_pool_row(1, 2, 10, 600), 0);
        assert_eq!(first_pool_row(50, 2, 10, 600), 48);
        // Near the end the block is pushed back so it still has `pool` rows.
        assert_eq!(first_pool_row(599, 2, 10, 600), 590);
        assert_eq!(first_pool_row(596, 2, 10, 600), 590);
        assert_eq!(first_pool_row(3, 2, 10, 5), 0);
    }

    #[test]
    fn every_row_of_the_block_is_built_once() {
        for (pool, first) in [(10, 0), (10, 3), (10, 37), (6, 599 - 5), (1, 9), (7, 1000)] {
            let mut rows: Vec<usize> = (0..pool).map(|k| pooled_row(k, first, pool)).collect();
            rows.sort_unstable();
            let expected: Vec<usize> = (first..first + pool).collect();
            assert_eq!(rows, expected, "pool {pool}, first {first}");
        }
    }

    #[test]
    fn scrolling_one_row_rebinds_one_built_row() {
        let pool = 10;
        for first in 0..40 {
            let before: Vec<usize> = (0..pool).map(|k| pooled_row(k, first, pool)).collect();
            let after: Vec<usize> = (0..pool).map(|k| pooled_row(k, first + 1, pool)).collect();
            let changed = before.iter().zip(&after).filter(|(a, b)| a != b).count();
            assert_eq!(changed, 1, "first {first}");
            // The row that left at the top is the one that came in at the bottom.
            let at = before.iter().position(|r| *r == first).unwrap();
            assert_eq!(after[at], first + pool);
        }
    }

    #[test]
    fn a_slot_shows_the_item_of_its_row_and_column() {
        // 5 columns, a block of 4 rows starting at row 6 (item 30).
        let item = |slot| pooled_item(slot, 5, 6, 4);
        assert_eq!(
            (0..20).map(item).collect::<Vec<_>>(),
            // Built row 0 shows row 8 (6 % 4 = 2, so k = 0 sits two rows into the block), and the
            // built rows 2 and 3 show rows 6 and 7.
            vec![
                40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39
            ]
        );
    }

    #[test]
    fn the_visible_pictures_come_first_then_the_near_ones_then_the_rest() {
        let order = priorities(100, 40..45, 3, 4);
        let ids: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        let tiers: Vec<Tier> = order.iter().map(|(_, t)| *t).collect();
        assert_eq!(&ids[..5], &[40, 41, 42, 43, 44]);
        assert!(tiers[..5].iter().all(|t| *t == Tier::Visible));
        // Six near ones, alternating below and above, each step further out.
        assert_eq!(&ids[5..11], &[45, 39, 46, 38, 47, 37]);
        assert!(tiers[5..11].iter().all(|t| *t == Tier::Near));
        // Then four of the rest, by distance.
        assert_eq!(&ids[11..], &[48, 36, 49, 35]);
        assert!(tiers[11..].iter().all(|t| *t == Tier::Rest));
    }

    #[test]
    fn the_order_has_no_repeats_and_stays_in_the_list() {
        for (items, visible, near, cap) in [
            (10, 0..4, 2, 100),
            (10, 6..10, 20, 3),
            (3, 0..3, 5, 5),
            (0, 0..0, 5, 5),
            (50, 49..50, 0, 7),
            (50, 0..0, 3, 3),
        ] {
            let order = priorities(items, visible.clone(), near, cap);
            let mut seen = std::collections::HashSet::new();
            for (i, _) in &order {
                assert!(*i < items, "{items} {visible:?}");
                assert!(seen.insert(*i), "{i} twice for {items} {visible:?}");
            }
            let rest = order.iter().filter(|(_, t)| *t == Tier::Rest).count();
            assert!(rest <= cap);
        }
        // With room for everything, everything is in the order.
        assert_eq!(priorities(10, 3..5, 20, 100).len(), 10);
    }

    #[test]
    fn a_window_at_an_edge_goes_on_the_other_side() {
        let order = priorities(20, 0..3, 2, 2);
        let ids: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(ids, vec![0, 1, 2, 3, 4, 5, 6, 7, 8]);
        let order = priorities(20, 17..20, 2, 1);
        let ids: Vec<usize> = order.iter().map(|(i, _)| *i).collect();
        assert_eq!(ids, vec![17, 18, 19, 16, 15, 14, 13, 12]);
    }
}
