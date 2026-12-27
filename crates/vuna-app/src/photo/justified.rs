//! The justified rows of a folder page: every card keeps the aspect ratio of its picture (a
//! portrait video or photo is narrow, a panorama wide), a row holds as many cards as fill the
//! width at about one height, and the pictures of a row are all that high. The last row is not
//! stretched. Videos and photos flow in the same rows; a video's title and details, and a photo's name, go under the
//! picture only if names are shown (otherwise over it, while pointed at). Only the rows near the window are handed to
//! the UI (see `ui/justifiedgrid.slint`), so a folder of thousands builds a few dozen tiles.
//!
//! Everything here is a pure function of the cards' shapes and the width.

use std::ops::Range;

/// What a photo is assumed to be until its size is known (a camera's 4:3).
pub const UNKNOWN_ASPECT: f32 = 4.0 / 3.0;
/// What a video is assumed to be until its thumbnail is known.
pub const VIDEO_ASPECT: f32 = 16.0 / 9.0;
/// The narrowest and widest a picture may be drawn, so a damaged header cannot make a sliver or a
/// ribbon of unbounded length.
const ASPECT_MIN: f32 = 0.2;
const ASPECT_MAX: f32 = 8.0;

/// Space between cards, both ways (what hangs under a card comes on top of it).
pub const GAP: f32 = 6.0;
/// The same on a page of nothing but videos with their titles, which stands like a video site's
/// grid: room for the plate that comes up behind the card under the pointer (hoverplate.slint).
pub const ROOMY_GAP: f32 = 16.0;
/// What such a page gives each card on top of [`VIDEO_TEXT`], for its larger title. The interface
/// tells its cards by it (`compact` in justifiedgrid.slint).
const ROOMY_TEXT: f32 = 24.0;
/// The height of the name under a photo while names are shown.
pub const CAPTION: f32 = 24.0;
/// The height of the title and details under a video's picture.
pub const VIDEO_TEXT: f32 = 56.0;

/// One card to lay out: the shape of its picture, and how tall what hangs under it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Item {
    pub aspect: f32,
    pub below: f32,
    pub video: bool,
}

impl Item {
    /// A video, 16:9 until its thumbnail says otherwise, with its title and details under it.
    pub fn video(aspect: Option<f32>) -> Item {
        Item::video_with(aspect, true)
    }

    /// A video with room under its picture for the title and details only if `named`; without,
    /// its title comes up over the picture while it is pointed at.
    pub fn video_with(aspect: Option<f32>, named: bool) -> Item {
        Item {
            aspect: aspect.map_or(VIDEO_ASPECT, |a| a.clamp(ASPECT_MIN, ASPECT_MAX)),
            below: if named { VIDEO_TEXT } else { 0.0 },
            video: true,
        }
    }

    /// A photo of this size (0 if unknown), with its name under it if `named`.
    pub fn photo(width: u32, height: u32, named: bool) -> Item {
        Item {
            aspect: aspect_of(width, height),
            below: if named { CAPTION } else { 0.0 },
            video: false,
        }
    }
}

/// The aspect ratio (width over height) a photo is laid out with: its own once the size is
/// known, a camera's 4:3 before.
pub fn aspect_of(width: u32, height: u32) -> f32 {
    if width == 0 || height == 0 {
        UNKNOWN_ASPECT
    } else {
        (width as f32 / height as f32).clamp(ASPECT_MIN, ASPECT_MAX)
    }
}

/// The height rows aim for at this width: taller on wide windows, never too small to see.
pub fn target_height(width: f32) -> f32 {
    (width * 0.18).clamp(150.0, 240.0)
}

/// The sizes of the rows the user can pick, as multiples of `target_height`. The step in the
/// preference counts from the usual size (0), so a missing preference is the usual size.
pub const SCALES: [f32; 9] = [0.6, 0.75, 0.9, 1.0, 1.25, 1.5, 1.8, 2.1, 2.5];
/// The index in `SCALES` of the usual size.
pub const USUAL_LEVEL: i32 = 3;

/// The level (an index into `SCALES`) of a preference step, kept within the sizes there are.
pub fn level_of(step: i32) -> i32 {
    step.saturating_add(USUAL_LEVEL)
        .clamp(0, SCALES.len() as i32 - 1)
}

/// The multiple of the usual row height for a preference step.
pub fn scale_of(step: i32) -> f32 {
    SCALES[level_of(step) as usize]
}

/// The step of the level `level` of `SCALES` (the other way round of `level_of`).
pub fn step_of_level(level: i32) -> i32 {
    level.clamp(0, SCALES.len() as i32 - 1) - USUAL_LEVEL
}

/// One row of cards.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The cards of the row, as indices into the list that was laid out.
    pub items: Range<usize>,
    /// Top edge, from the top of the section.
    pub y: f32,
    /// Height of the pictures.
    pub h: f32,
    /// Height of what hangs under them: the tallest of the row's cards.
    pub below: f32,
    /// Pixel width for a row of equal shapes, independent of shapes in other rows.
    cell: Option<f32>,
}

impl Row {
    /// Where the row ends, with what hangs under it.
    fn bottom(&self) -> f32 {
        self.y + self.h + self.below
    }
}

/// Where one card goes, relative to the section.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub index: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub below: f32,
    pub video: bool,
}

/// The cards laid out for one width.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub width: f32,
    pub rows: Vec<Row>,
    /// Height of the whole section.
    pub height: f32,
    /// Space between the cards, both ways.
    gap: f32,
}

/// How far the shapes of cards may differ (relative) and still count as one shape.
const SAME_SHAPE: f32 = 0.01;

/// The aspect all of `items` share, when they have one shape and the same room under them.
fn common_aspect(items: &[Item]) -> Option<f32> {
    let first = items.first()?;
    items
        .iter()
        .all(|i| {
            (i.aspect - first.aspect).abs() <= first.aspect * SAME_SHAPE && i.below == first.below
        })
        .then_some(first.aspect)
}

/// Cards of one shape in a grid: how many go in a row, and the height of every picture, a whole
/// number of pixels, so the tiles are pixel-identical in every row. The count is the one that
/// brings the height nearest the target; what is left of the width stays empty at the right.
fn uniform_grid(aspect: f32, width: f32, target: f32, gap: f32) -> (usize, f32, f32) {
    let mut best = (1usize, f32::MAX, 0.0f32, 0.0f32);
    let max_cols = ((width + gap) / (gap + 1.0)).floor().max(1.0) as usize;
    for n in 1..=max_cols {
        let tile_w = ((width - (n as f32 - 1.0) * gap) / n as f32).floor();
        let h = (tile_w / aspect).floor();
        if h < 1.0 {
            break;
        }
        let off = (h - target).abs();
        if off < best.1 {
            best = (n, off, h, tile_w);
        }
        // Past the target the tiles only get smaller.
        if h < target {
            break;
        }
    }
    if best.2 < 1.0 {
        let h = (width / aspect).floor().max(1.0);
        return (1, h, width.floor().max(1.0));
    }
    (best.0, best.2, best.3)
}

impl Layout {
    /// Lays `items` out in rows that fill `width`, at the usual height.
    #[cfg(test)]
    pub fn new(items: &[Item], width: f32) -> Layout {
        Layout::scaled(items, width, 1.0)
    }

    /// `new` with rows `scale` times as high as usual.
    pub fn scaled(items: &[Item], width: f32, scale: f32) -> Layout {
        let roomy = items.iter().all(|i| i.video && i.below > 0.0);
        let (gap, more) = if roomy {
            (ROOMY_GAP, ROOMY_TEXT)
        } else {
            (GAP, 0.0)
        };
        let mut layout = Layout {
            width,
            gap,
            ..Layout::default()
        };
        if items.is_empty() || width < 1.0 {
            return layout;
        }
        let target = target_height(width) * scale;
        let mut y = 0.0;
        let mut at = 0;
        let mut shape = None;
        let mut grid = (0, 0.0, 0.0);
        while at < items.len() {
            // A distant size arriving must not switch the whole page between two layout
            // algorithms. Equal-shaped rows use the same pixel grid as a uniform folder.
            if shape != Some(items[at].aspect) {
                grid = uniform_grid(items[at].aspect, width, target, gap);
                shape = Some(items[at].aspect);
            }
            let (cols, uniform_h, cell) = grid;
            let end = (at + cols).min(items.len());
            let same = common_aspect(&items[at..end]).is_some();
            let (end, h, cell) = if same {
                (end - at, uniform_h, Some(cell))
            } else {
                let (end, h) = next_row(&items[at..], width, target, gap);
                (end, h, None)
            };
            let below = items[at..at + end]
                .iter()
                .map(|i| i.below)
                .fold(0.0, f32::max)
                + more;
            layout.rows.push(Row {
                items: at..at + end,
                y,
                h,
                below,
                cell,
            });
            y += h + below + gap;
            at += end;
        }
        layout.height = (y - gap).max(0.0);
        layout
    }

    /// The rows that touch the window from `top` to `bottom` (relative to the section), with
    /// `buffer` more rows on each side. A window wholly above or below the section touches none.
    pub fn rows_near(&self, top: f32, bottom: f32, buffer: usize) -> Range<usize> {
        if self.rows.is_empty() || bottom < top {
            return 0..0;
        }
        // The first row that ends below `top`, and the first that starts below `bottom`.
        let first = self.rows.partition_point(|r| r.bottom() <= top);
        let end = self.rows.partition_point(|r| r.y < bottom);
        if first >= self.rows.len() || end <= first {
            return 0..0;
        }
        first.saturating_sub(buffer)..(end + buffer).min(self.rows.len())
    }

    /// The cards of the rows in `rows`, where they go.
    pub fn slots(&self, items: &[Item], rows: Range<usize>) -> Vec<Slot> {
        let mut out = Vec::new();
        let rows = rows.start.min(self.rows.len())..rows.end.min(self.rows.len());
        for row in &self.rows[rows] {
            let mut x = 0.0;
            for i in row.items.clone() {
                let w = match row.cell {
                    Some(cell) => cell,
                    None => items[i].aspect * row.h,
                };
                out.push(Slot {
                    index: i,
                    x,
                    y: row.y,
                    w,
                    h: row.h,
                    below: row.below,
                    video: items[i].video,
                });
                x += w + self.gap;
            }
        }
        out
    }

    /// Where card `i` goes, if the layout has it.
    pub fn slot(&self, items: &[Item], i: usize) -> Option<Slot> {
        let at = self.rows.partition_point(|r| r.items.end <= i);
        let row = self.rows.get(at).filter(|r| r.items.contains(&i))?;
        let width = |c: &Item| match row.cell {
            Some(cell) => cell,
            None => c.aspect * row.h,
        };
        let x: f32 = items[row.items.start..i]
            .iter()
            .map(|c| width(c) + self.gap)
            .sum();
        Some(Slot {
            index: i,
            x,
            y: row.y,
            w: width(&items[i]),
            h: row.h,
            below: row.below,
            video: items[i].video,
        })
    }

    /// The cards of the rows that touch the window itself, without the buffer.
    pub fn items_in(&self, top: f32, bottom: f32) -> Range<usize> {
        let rows = self.rows_near(top, bottom, 0);
        let first = self.rows.get(rows.start);
        let last = rows.end.checked_sub(1).and_then(|e| self.rows.get(e));
        match (first, last) {
            (Some(first), Some(last)) if !rows.is_empty() => first.items.start..last.items.end,
            _ => 0..0,
        }
    }
}

/// The cards of the next row of `items` and the height of the row. A row closes at the card that
/// brings its height down to `target` or below, taking whichever of that card being in or out
/// leaves the height nearer the target. What remains at the end of the list is a row at the
/// target height, not stretched.
fn next_row(items: &[Item], width: f32, target: f32, gap: f32) -> (usize, f32) {
    let mut sum = 0.0;
    for (n, item) in items.iter().enumerate() {
        let a = item.aspect;
        sum += a;
        let count = (n + 1) as f32;
        let h = (width - (count - 1.0) * gap) / sum;
        if h <= target {
            if n > 0 {
                let before = (width - (count - 2.0) * gap) / (sum - a);
                if (before - target).abs() < (target - h).abs() {
                    return (n, before);
                }
            }
            return (n + 1, h);
        }
    }
    (items.len(), target)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn right_edge(layout: &Layout, items: &[Item], row: usize) -> f32 {
        let slots = layout.slots(items, row..row + 1);
        let last = slots.last().unwrap();
        last.x + last.w
    }

    #[test]
    fn distant_dimensions_and_appends_do_not_reflow_completed_rows() {
        let items = photos(&[UNKNOWN_ASPECT; 600]);
        for width in [640.0, 1000.0, 1600.0] {
            let before = Layout::new(&items, width);
            let mut next = items.clone();
            next[599].aspect = 0.75;
            next.extend(photos(&[2.0; 200]));
            let after = Layout::new(&next, width);
            for i in 0..500 {
                assert_eq!(before.slot(&items, i), after.slot(&next, i));
            }
        }
    }

    #[test]
    fn an_unknown_size_is_four_to_three_and_a_strange_one_is_bounded() {
        assert_eq!(aspect_of(0, 0), UNKNOWN_ASPECT);
        assert_eq!(aspect_of(100, 0), UNKNOWN_ASPECT);
        assert!((aspect_of(4000, 3000) - 4.0 / 3.0).abs() < 1e-6);
        assert!((aspect_of(3000, 4000) - 0.75).abs() < 1e-6);
        assert_eq!(aspect_of(100_000, 10), ASPECT_MAX);
        assert_eq!(aspect_of(10, 100_000), ASPECT_MIN);
        // A video is 16:9 until its thumbnail says more, and a portrait one is narrow.
        assert_eq!(Item::video(None).aspect, VIDEO_ASPECT);
        assert!((Item::video(Some(9.0 / 16.0)).aspect - 0.5625).abs() < 1e-6);
    }

    #[test]
    fn full_rows_fill_the_width_exactly_and_keep_every_aspect() {
        // Landscape, portrait, a square and a panorama, over and over.
        let pattern = [1.5, 0.667, 1.0, 3.2, 1.78, 0.75];
        let aspects: Vec<f32> = pattern.iter().cycle().take(60).copied().collect();
        let items = photos(&aspects);
        let layout = Layout::new(&items, 1000.0);
        assert!(layout.rows.len() > 3);
        let last = layout.rows.len() - 1;
        for (n, row) in layout.rows.iter().enumerate() {
            for s in layout.slots(&items, n..n + 1) {
                assert!(
                    (s.w / s.h - aspects[s.index]).abs() < 1e-3,
                    "aspect of {}",
                    s.index
                );
                assert_eq!(s.h, row.h);
            }
            if n < last {
                let edge = right_edge(&layout, &items, n);
                assert!((edge - 1000.0).abs() < 0.05, "row {n}: {edge}");
            }
        }
    }

    #[test]
    fn the_steps_are_the_sizes_and_the_usual_one_is_step_zero() {
        assert_eq!(scale_of(0), 1.0);
        assert_eq!(scale_of(-3), 0.6);
        assert_eq!(scale_of(5), 2.5);
        // A step from a damaged file stays within the sizes there are.
        assert_eq!(scale_of(i32::MIN), 0.6);
        assert_eq!(scale_of(i32::MAX), 2.5);
        for level in 0..SCALES.len() as i32 {
            assert_eq!(level_of(step_of_level(level)), level);
        }
        assert!(SCALES.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn larger_rows_are_taller_and_hold_fewer_cards_and_every_card_still_fits_its_row() {
        let items = photos(&[1.5, 0.75, 1.78, 1.0].repeat(30));
        let usual = Layout::new(&items, 1000.0);
        let mut last_height = usual.height;
        for scale in [1.25, 1.8, 2.5] {
            let big = Layout::scaled(&items, 1000.0, scale);
            // Fewer cards to a row, so more and taller rows.
            assert!(big.rows.len() >= usual.rows.len(), "{scale}");
            assert!(big.height > last_height, "{scale}");
            last_height = big.height;
            assert!(big.rows[0].h > usual.rows[0].h);
            for n in 0..big.rows.len() {
                let edge = right_edge(&big, &items, n);
                assert!(edge <= 1000.01, "row {n} runs to {edge} at {scale}");
            }
        }
        // Smaller ones are the other way.
        let small = Layout::scaled(&items, 1000.0, 0.6);
        assert!(small.rows.len() < usual.rows.len() && small.height < usual.height);
        assert_eq!(Layout::scaled(&items, 1000.0, 1.0), usual);
    }

    #[test]
    fn a_lone_portrait_card_at_the_largest_size_does_not_overflow_a_narrow_width() {
        let layout = Layout::scaled(&photos(&[0.5, 0.5, 0.5]), 400.0, 2.5);
        for n in 0..layout.rows.len() {
            assert!(right_edge(&layout, &photos(&[0.5, 0.5, 0.5]), n) <= 400.01);
        }
    }

    #[test]
    fn rows_stay_near_the_target_height() {
        let layout = Layout::new(&photos(&[1.5; 200]), 1200.0);
        let target = target_height(1200.0);
        for row in &layout.rows[..layout.rows.len() - 1] {
            assert!(row.h > target * 0.6 && row.h < target * 1.4, "{}", row.h);
        }
    }

    #[test]
    fn cards_of_one_shape_are_one_size_in_every_row_at_every_width_and_zoom() {
        for count in [1usize, 2, 3, 7, 16, 23, 100, 101] {
            let items: Vec<Item> = (0..count).map(|_| Item::video(None)).collect();
            for width in (300..2600).step_by(37) {
                for scale in SCALES {
                    let width = width as f32;
                    let layout = Layout::scaled(&items, width, scale);
                    let slots = layout.slots(&items, 0..layout.rows.len());
                    assert_eq!(slots.len(), count);
                    let (w, h) = (slots[0].w, slots[0].h);
                    assert!(h >= 1.0 && h.fract() == 0.0, "{width} {scale}: {h}");
                    // Whole pixels across too, so every tile is drawn alike.
                    assert!(w >= 1.0 && w.fract() == 0.0, "{width} {scale}: width {w}");
                    for s in &slots {
                        assert_eq!((s.w, s.h), (w, h), "{count} at {width} x{scale}");
                        assert_eq!(s.x.fract(), 0.0, "{width} {scale}: x {}", s.x);
                        assert!(s.x + s.w <= width + 0.01, "{width} x{scale}");
                    }
                    // Every row but the last is full; the last starts at the left like them.
                    let cols = layout.rows[0].items.len();
                    for r in &layout.rows[..layout.rows.len() - 1] {
                        assert_eq!(r.items.len(), cols);
                    }
                    assert!(layout.rows.last().unwrap().items.len() <= cols);
                    for s in &slots {
                        assert_eq!(layout.slot(&items, s.index), Some(*s));
                    }
                }
            }
        }
    }

    #[test]
    fn the_last_row_is_not_stretched() {
        let items = photos(&[1.5, 1.0, 1.5, 1.0, 1.5, 1.0, 1.5]);
        let layout = Layout::new(&items, 1000.0);
        let last = layout.rows.last().unwrap();
        assert_eq!(last.h, target_height(1000.0));
        // It is left aligned and short of the width.
        assert!(right_edge(&layout, &items, layout.rows.len() - 1) < 1000.0);
    }

    #[test]
    fn a_panorama_alone_is_a_row_and_a_lone_card_is_not_blown_up() {
        let layout = Layout::new(&photos(&[8.0, 1.5]), 800.0);
        assert_eq!(layout.rows[0].items, 0..1);
        assert!((layout.rows[0].h - 100.0).abs() < 1e-3);
        let one = Layout::new(&photos(&[0.5]), 1000.0);
        assert_eq!(one.rows.len(), 1);
        assert!((one.rows[0].h - target_height(1000.0)).abs() < 12.0);
    }

    #[test]
    fn every_card_is_in_exactly_one_row_and_rows_do_not_overlap() {
        let mut items = photos(
            &(0..500)
                .map(|i| 0.5 + (i % 7) as f32 * 0.35)
                .collect::<Vec<_>>(),
        );
        for (i, item) in items.iter_mut().enumerate() {
            if i % 11 == 0 {
                *item = Item::video(Some(item.aspect));
            }
        }
        for width in [320.0, 700.0, 1500.0, 3000.0] {
            let layout = Layout::new(&items, width);
            let mut next = 0;
            let mut y = 0.0;
            for row in &layout.rows {
                assert_eq!(row.items.start, next);
                assert!(row.items.end > row.items.start);
                assert!((row.y - y).abs() < 1e-3);
                next = row.items.end;
                y = row.bottom() + GAP;
            }
            assert_eq!(next, items.len());
            assert!((layout.height - (y - GAP)).abs() < 1e-3);
        }
    }

    #[test]
    fn no_cards_or_no_width_is_an_empty_layout() {
        assert_eq!(Layout::new(&[], 1000.0).height, 0.0);
        assert!(Layout::new(&photos(&[1.5]), 0.0).rows.is_empty());
        let empty = Layout::new(&[], 1000.0);
        assert_eq!(empty.rows_near(0.0, 500.0, 2), 0..0);
        assert_eq!(empty.items_in(0.0, 500.0), 0..0);
    }

    #[test]
    fn the_window_picks_its_rows_and_a_buffer_around_them() {
        let layout = Layout::new(&photos(&[1.5; 400]), 1000.0);
        let h = layout.rows[0].h + GAP;
        // The window shows rows 10 and 11 (and the edge of 12).
        let near = layout.rows_near(h * 10.0 + 1.0, h * 12.0 + 3.0, 0);
        assert_eq!(near, 10..13);
        assert_eq!(layout.rows_near(h * 10.0 + 1.0, h * 12.0 + 3.0, 2), 8..15);
        // The ends clamp.
        assert_eq!(layout.rows_near(0.0, 10.0, 3).start, 0);
        let n = layout.rows.len();
        let below = layout.rows_near(layout.height - 5.0, layout.height + 900.0, 3);
        assert_eq!(below.end, n);
        // A window wholly above or below the section shows nothing of it.
        assert_eq!(layout.rows_near(-900.0, -10.0, 2), 0..0);
        let past = layout.rows_near(layout.height + 10.0, layout.height + 900.0, 2);
        assert_eq!(past, 0..0);
        // The cards in view are the whole rows' cards.
        let items = layout.items_in(h * 10.0 + 1.0, h * 12.0 + 3.0);
        assert_eq!(items.start, layout.rows[10].items.start);
        assert_eq!(items.end, layout.rows[12].items.end);
    }

    #[test]
    fn a_video_row_is_tall_enough_for_its_text_and_a_photo_row_for_nothing() {
        // Two 16:9 videos and then photos, wide enough for two to a row.
        let mut items = vec![Item::video(None), Item::video(None)];
        items.extend(photos(&[1.5; 12]));
        let layout = Layout::new(&items, 700.0);
        let first = &layout.rows[0];
        assert!(first.items.end >= 2 && first.below == VIDEO_TEXT);
        let photo_row = layout.rows.iter().find(|r| r.items.start >= 2).unwrap();
        assert_eq!(photo_row.below, 0.0);
        // A row that mixes both is as tall under as the video needs.
        let mixed = vec![Item::video(None), photos(&[1.5])[0], photos(&[1.5])[0]];
        let layout = Layout::new(&mixed, 900.0);
        assert_eq!(layout.rows[0].below, VIDEO_TEXT);
    }

    #[test]
    fn a_page_of_nothing_but_named_videos_is_roomier() {
        let videos = vec![Item::video(None); 9];
        let layout = Layout::new(&videos, 1300.0);
        let slots = layout.slots(&videos, 0..layout.rows.len());
        assert_eq!(slots[1].x - slots[0].w, ROOMY_GAP);
        assert_eq!(layout.rows[0].below, VIDEO_TEXT + ROOMY_TEXT);
        assert_eq!(layout.rows[1].y, layout.rows[0].bottom() + ROOMY_GAP);
        // One photo among them, or no names, and the cards stand close as ever.
        let mut mixed = videos.clone();
        mixed.push(Item::photo(300, 200, true));
        let bare = vec![Item::video_with(None, false); 9];
        for items in [mixed, bare] {
            let layout = Layout::new(&items, 1300.0);
            let slots = layout.slots(&items, 0..1);
            assert!((slots[1].x - slots[0].w - GAP).abs() < 1e-3);
        }
    }

    #[test]
    fn names_under_photos_make_each_row_taller_and_nothing_else() {
        let bare: Vec<Item> = (0..30).map(|_| Item::photo(300, 200, false)).collect();
        let named: Vec<Item> = (0..30).map(|_| Item::photo(300, 200, true)).collect();
        let (a, b) = (Layout::new(&bare, 1000.0), Layout::new(&named, 1000.0));
        assert_eq!(a.rows.len(), b.rows.len());
        assert!(b.height > a.height);
        assert_eq!(a.rows[0].h, b.rows[0].h);
    }

    #[test]
    fn one_card_can_be_looked_up_without_laying_out_its_row() {
        let items = photos(&[1.5, 1.0, 2.0, 0.5, 1.2, 1.7, 0.8, 1.1, 1.3]);
        let layout = Layout::new(&items, 700.0);
        let all = layout.slots(&items, 0..layout.rows.len());
        for slot in &all {
            assert_eq!(layout.slot(&items, slot.index), Some(*slot));
        }
        assert_eq!(layout.slot(&items, items.len()), None);
    }

    #[test]
    fn a_stale_row_range_is_clamped_not_a_panic() {
        let items = photos(&[1.5; 10]);
        let layout = Layout::new(&items, 1000.0);
        assert!(layout.slots(&items, 5..99).is_empty());
        assert_eq!(layout.slots(&items, 0..99).len(), 10);
    }
}
