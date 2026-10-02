//! The photo viewer's side panel (the list of the folder's photos next to the picture): which
//! rows exist at the scroll position, in what order their thumbnails are wanted, and what the
//! up and down keys mean while it is open. Pure; the window half is `app/photo_panel.rs` and
//! `ui/photopanel.slint`.
//!
//! The list can hold thousands of photos, so the window only ever builds the rows in sight and a
//! few around them; the list's full height is told to the scrollbar from the count.

use std::ops::Range;

/// Rows built above and below the ones in sight, so a short scroll shows no gap.
pub const OVERSCAN: usize = 6;

/// The rows in sight, as the list reports them: the first row that shows at all, and the one
/// after the last. Whatever the list says is kept inside the photos there are.
pub fn visible_rows(first: i32, end: i32, count: usize) -> Range<usize> {
    let first = (first.max(0) as usize).min(count);
    let end = (end.max(0) as usize).clamp(first, count);
    first..end
}

/// The rows the window holds: those in sight and `OVERSCAN` on each side.
pub fn built_rows(visible: &Range<usize>, count: usize) -> Range<usize> {
    if visible.is_empty() {
        return 0..0;
    }
    visible.start.saturating_sub(OVERSCAN)..(visible.end + OVERSCAN).min(count)
}

/// The order to ask for thumbnails in: the rows in sight first, then the ones around them,
/// nearest first (below before above at the same distance, as that is the way one scrolls).
pub fn fetch_order(visible: &Range<usize>, built: &Range<usize>) -> Vec<usize> {
    let mut order: Vec<usize> = visible.clone().collect();
    for step in 1..=OVERSCAN {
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
        assert_eq!(built_rows(&visible, 3000), 94..116);
        assert_eq!(built_rows(&(0..10), 3000), 0..16);
        assert_eq!(built_rows(&(2995..3000), 3000), 2989..3000);
        assert_eq!(built_rows(&(0..0), 3000), 0..0);
        // Never more rows than there are, however long the list.
        let big = visible_rows(900_000, 900_010, 3000);
        assert!(built_rows(&big, 3000).len() <= 3000);
    }

    #[test]
    fn thumbnails_are_asked_for_in_sight_first_then_outwards() {
        let visible = 100..104;
        let built = built_rows(&visible, 3000);
        let order = fetch_order(&visible, &built);
        assert_eq!(&order[..4], &[100, 101, 102, 103]);
        assert_eq!(&order[4..8], &[104, 99, 105, 98]);
        // Every built row is asked for exactly once.
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, built.clone().collect::<Vec<_>>());
        // At the top there is nothing above to ask for.
        let visible = 0..4;
        let order = fetch_order(&visible, &built_rows(&visible, 3000));
        assert_eq!(order, (0..10).collect::<Vec<_>>());
        // Near the end the rows beyond it are not invented.
        let visible = 2996..3000;
        let order = fetch_order(&visible, &built_rows(&visible, 3000));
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
}
