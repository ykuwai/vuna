//! The list of groups on the duplicates page, worked out on the window's side: where each group
//! goes, which groups the window builds (only those near the view), which pictures are wanted
//! at once (a bounded number, nearest first) and which of them to ask for. Pure, so the rules are
//! tested without a window.
//!
//! A page of a thousand groups of photos builds a screenful of them, and holds the pictures of
//! that screenful: scrolling asks for the next ones, and nothing is asked again while the view
//! stays where it is.

use crate::photo::thumbs::Lru;
use std::collections::HashSet;
use std::hash::Hash;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// The height of the heading where the videos or the photos begin (as the page draws it).
pub const HEADING: f32 = 52.0;
/// The line between two groups of the same kind.
pub const DIVIDER: f32 = 1.0;
/// The space between two groups (the page's spacing).
pub const GAP: f32 = 18.0;

/// Pictures wanted at once: those of the groups in view first, then of the groups beside it. A
/// screen of a 4K monitor full of photo tiles is about 130.
pub const WANTED: usize = 160;
/// Pictures held beyond what is wanted: the video groups' pictures, and what was just scrolled
/// past, so scrolling back does not read it again.
pub const SPARE: usize = 64;

/// What the page measured of blocks it never shows, so groups that are not built can be placed.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Metrics {
    pub width: f32,
    /// A group of two videos, and one of three.
    pub video_two: f32,
    pub video_three: f32,
    /// A group of identical photos, and one of photos that look alike, with one row of pictures.
    pub photo_same: f32,
    pub photo_alike: f32,
    /// Each further row of pictures.
    pub photo_row: f32,
    /// Pictures in a row.
    pub photo_cols: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Video,
    /// Photos with the same content.
    Same,
    /// Photos that look alike.
    Alike,
}

/// One group as the layout sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub kind: Kind,
    pub copies: usize,
    /// The first group of its kind, under a heading.
    pub heading: bool,
    /// A line above it.
    pub divider: bool,
}

impl Metrics {
    /// Whether the page has said anything yet.
    pub fn known(&self) -> bool {
        self.width >= 1.0 && self.video_two > 0.0 && self.photo_same > 0.0
    }

    /// How tall the block of `s` is.
    pub fn height(&self, s: &Shape) -> f32 {
        let block = match s.kind {
            Kind::Video => {
                let step = (self.video_three - self.video_two).max(0.0);
                self.video_two + step * s.copies.saturating_sub(2) as f32
            }
            Kind::Same | Kind::Alike => {
                let one = if s.kind == Kind::Same {
                    self.photo_same
                } else {
                    self.photo_alike
                };
                let rows = s.copies.max(1).div_ceil(self.photo_cols.max(1));
                one + self.photo_row * (rows - 1) as f32
            }
        };
        block + if s.heading { HEADING } else { 0.0 } + if s.divider { DIVIDER } else { 0.0 }
    }
}

/// Where the groups go, top to bottom.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub tops: Vec<f32>,
    pub heights: Vec<f32>,
    pub total: f32,
}

pub fn layout(shapes: &[Shape], m: &Metrics) -> Layout {
    let mut out = Layout {
        tops: Vec::with_capacity(shapes.len()),
        heights: Vec::with_capacity(shapes.len()),
        total: 0.0,
    };
    let mut y = 0.0;
    for (i, s) in shapes.iter().enumerate() {
        if i > 0 {
            y += GAP;
        }
        let h = m.height(s);
        out.tops.push(y);
        out.heights.push(h);
        y += h;
    }
    out.total = y;
    out
}

impl Layout {
    /// The groups that reach into `top..bottom`.
    pub fn overlapping(&self, top: f32, bottom: f32) -> Range<usize> {
        let start = self
            .tops
            .iter()
            .zip(&self.heights)
            .position(|(t, h)| t + h > top)
            .unwrap_or(self.tops.len());
        let end = start + self.tops[start..].partition_point(|t| *t < bottom);
        start..end.max(start)
    }

    /// The groups the window builds while the view is `height` tall and starts `above` below the
    /// top of the list: those in view and those within half a view of it on each side.
    pub fn held(&self, above: f32, height: f32) -> Range<usize> {
        let margin = height.max(300.0) / 2.0;
        self.overlapping(above - margin, above + height + margin)
    }

    /// The groups of `held` in the order their pictures are wanted: those in view from the top,
    /// then the others, nearest first.
    pub fn picture_order(&self, held: Range<usize>, above: f32, height: f32) -> Vec<usize> {
        let view = self.overlapping(above, above + height);
        let mut out: Vec<usize> = view.clone().filter(|i| held.contains(i)).collect();
        let distance = |i: usize| {
            if self.tops[i] >= above + height {
                self.tops[i] - (above + height)
            } else {
                above - (self.tops[i] + self.heights[i])
            }
        };
        let mut rest: Vec<usize> = held.filter(|i| !view.contains(i)).collect();
        rest.sort_by(|a, b| distance(*a).total_cmp(&distance(*b)));
        out.extend(rest);
        out
    }
}

/// Puts each key in the lane it had, and the new ones in free lanes, so a group that stays near
/// the view keeps its instance (its hover, its pictures) while the page scrolls. Empty lanes at
/// the end are dropped.
pub fn assign_lanes<K: Clone + Eq + Hash>(prev: &[Option<K>], want: &[K]) -> Vec<Option<K>> {
    let wanted: HashSet<&K> = want.iter().collect();
    let mut lanes: Vec<Option<K>> = prev
        .iter()
        .map(|k| k.clone().filter(|k| wanted.contains(k)))
        .collect();
    let placed: HashSet<K> = lanes.iter().flatten().cloned().collect();
    for k in want.iter().filter(|k| !placed.contains(*k)) {
        match lanes.iter().position(Option::is_none) {
            Some(l) => lanes[l] = Some(k.clone()),
            None => lanes.push(Some(k.clone())),
        }
    }
    while lanes.last().is_some_and(Option::is_none) {
        lanes.pop();
    }
    lanes
}

/// The pictures of the page: those held (a bounded LRU larger than what is ever wanted at once,
/// so a picture that is wanted is never pushed out by another that is) and those asked for.
pub struct Pictures<V> {
    held: Lru<V>,
    /// Asked for and not arrived. A picture that never comes (an unreadable file) stays here, so
    /// it is not asked for again while the same pictures are wanted.
    asked: HashSet<PathBuf>,
}

impl<V: Clone> Default for Pictures<V> {
    fn default() -> Self {
        Pictures {
            held: Lru::new(WANTED + SPARE),
            asked: HashSet::new(),
        }
    }
}

impl<V: Clone> Pictures<V> {
    /// The picture of `path`, counted as used.
    pub fn get(&mut self, path: &Path) -> Option<V> {
        self.held.get(path).cloned()
    }

    /// A picture arrived.
    pub fn put(&mut self, path: PathBuf, picture: V) {
        self.asked.remove(&path);
        self.held.insert(path, picture);
    }

    pub fn held(&self) -> usize {
        self.held.len()
    }

    /// The pictures to ask for now, of `wanted` (at most [`WANTED`] of them, the most wanted
    /// first; the rest are cut): the ones not held, in that order, when something among them was
    /// not asked for yet. `None` when there is nothing new to ask: what is missing is on its way
    /// or cannot be had. Each call that returns a list replaces what was asked before.
    pub fn ask_for(&mut self, wanted: &[PathBuf]) -> Option<Vec<PathBuf>> {
        let missing: Vec<PathBuf> = wanted
            .iter()
            .take(WANTED)
            // Counted as used: what is wanted now is never the first to go.
            .filter(|p| self.held.get(p).is_none())
            .cloned()
            .collect();
        if missing.iter().all(|p| self.asked.contains(p)) {
            return None;
        }
        self.asked = missing.iter().cloned().collect();
        Some(missing)
    }

    /// The page was left: nothing is held or asked for.
    pub fn clear(&mut self) {
        self.held.clear();
        self.asked.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics() -> Metrics {
        Metrics {
            width: 1000.0,
            video_two: 200.0,
            video_three: 260.0,
            photo_same: 400.0,
            photo_alike: 420.0,
            photo_row: 290.0,
            photo_cols: 4,
        }
    }

    fn shape(kind: Kind, copies: usize) -> Shape {
        Shape {
            kind,
            copies,
            heading: false,
            divider: false,
        }
    }

    #[test]
    fn a_group_is_as_tall_as_its_copies_and_rows_of_pictures() {
        let m = metrics();
        assert_eq!(m.height(&shape(Kind::Video, 2)), 200.0);
        assert_eq!(m.height(&shape(Kind::Video, 4)), 320.0);
        assert_eq!(m.height(&shape(Kind::Same, 3)), 400.0);
        assert_eq!(m.height(&shape(Kind::Same, 4)), 400.0);
        assert_eq!(m.height(&shape(Kind::Same, 5)), 690.0);
        assert_eq!(m.height(&shape(Kind::Alike, 9)), 420.0 + 2.0 * 290.0);
        let first = Shape {
            heading: true,
            ..shape(Kind::Same, 2)
        };
        assert_eq!(m.height(&first), 400.0 + HEADING);
        let next = Shape {
            divider: true,
            ..shape(Kind::Same, 2)
        };
        assert_eq!(m.height(&next), 400.0 + DIVIDER);
    }

    #[test]
    fn groups_stack_with_the_page_spacing() {
        let l = layout(
            &[
                shape(Kind::Video, 2),
                shape(Kind::Same, 2),
                shape(Kind::Same, 2),
            ],
            &metrics(),
        );
        assert_eq!(l.tops, [0.0, 200.0 + GAP, 600.0 + 2.0 * GAP]);
        assert_eq!(l.total, 1000.0 + 2.0 * GAP);
        assert_eq!(layout(&[], &metrics()).total, 0.0);
    }

    fn photos(n: usize) -> Layout {
        layout(&vec![shape(Kind::Same, 2); n], &metrics())
    }

    #[test]
    fn only_the_groups_near_the_view_are_built() {
        // 2000 groups of 418 px each (with the gap): a view of 1000 px builds a handful.
        let l = photos(2000);
        let held = l.held(100_000.0, 1000.0);
        assert!(held.len() <= 6, "{held:?}");
        assert!(held.contains(&(100_000 / 418)));
        // The top of the list, and past its end.
        assert_eq!(l.held(0.0, 1000.0).start, 0);
        assert!(l.held(10_000_000.0, 1000.0).is_empty());
        assert!(layout(&[], &metrics()).held(0.0, 1000.0).is_empty());
    }

    #[test]
    fn overlapping_counts_a_group_that_reaches_in_from_above() {
        let l = photos(10);
        // The second group runs from 418 to 818, the third from 836.
        assert_eq!(l.overlapping(800.0, 820.0), 1..2);
        assert_eq!(l.overlapping(810.0, 840.0), 1..3);
        assert_eq!(l.overlapping(817.0, 830.0), 1..2);
        // In the gap between them: none.
        assert!(l.overlapping(820.0, 830.0).is_empty());
    }

    #[test]
    fn pictures_in_view_are_wanted_first_then_the_nearest() {
        let l = photos(50);
        let (above, height) = (418.0 * 10.0, 900.0);
        let held = l.held(above, height);
        assert_eq!(held, 8..14);
        let order = l.picture_order(held.clone(), above, height);
        // Those in view from the top, then the others by how far they are: 9 ends 18 px above
        // the view, 13 starts 354 px below it, 8 ends 436 px above it.
        assert_eq!(order, [10, 11, 12, 9, 13, 8]);
    }

    #[test]
    fn a_group_keeps_its_lane_while_it_stays_near() {
        let lanes = assign_lanes::<u32>(&[], &[1, 2, 3]);
        assert_eq!(lanes, [Some(1), Some(2), Some(3)]);
        // Scrolled down by one: 1 leaves, 4 takes its lane, 2 and 3 stay put.
        let lanes = assign_lanes(&lanes, &[2, 3, 4]);
        assert_eq!(lanes, [Some(4), Some(2), Some(3)]);
        // Fewer: the free lane in the middle stays free, the ones at the end go.
        let lanes = assign_lanes(&lanes, &[4, 2]);
        assert_eq!(lanes, [Some(4), Some(2)]);
        let lanes = assign_lanes(&lanes, &[2]);
        assert_eq!(lanes, [None, Some(2)]);
        assert!(assign_lanes::<u32>(&lanes, &[]).is_empty());
    }

    fn paths(range: Range<usize>) -> Vec<PathBuf> {
        range
            .map(|i| PathBuf::from(format!("/p/{i}.jpg")))
            .collect()
    }

    #[test]
    fn what_is_wanted_is_asked_for_once() {
        let mut pics = Pictures::<u32>::default();
        let want = paths(0..30);
        assert_eq!(pics.ask_for(&want), Some(want.clone()));
        // Nothing arrived yet: nothing new to ask, however often the page looks.
        for _ in 0..100 {
            assert_eq!(pics.ask_for(&want), None);
        }
        for (i, p) in want.iter().enumerate().take(29) {
            pics.put(p.clone(), i as u32);
        }
        // The last one never comes (a file that cannot be read): still not asked again.
        assert_eq!(pics.ask_for(&want), None);
        // The view moves on: the new ones are asked for, with the one still missing.
        let moved = paths(20..50);
        let asked = pics.ask_for(&moved).unwrap();
        assert_eq!(asked, paths(29..50));
    }

    #[test]
    fn a_wanted_picture_is_never_pushed_out_by_another_wanted_one() {
        let mut pics = Pictures::<usize>::default();
        // The view goes down a long list, a screenful at a time.
        for screen in 0..20 {
            let want = paths(screen * 100..screen * 100 + WANTED);
            if let Some(asked) = pics.ask_for(&want) {
                for p in asked {
                    pics.put(p, screen);
                }
            }
            for p in &want {
                assert!(pics.get(p).is_some(), "{} was pushed out", p.display());
            }
            assert!(pics.held() <= WANTED + SPARE);
            // Once all are in, the page looking again asks for nothing.
            assert_eq!(pics.ask_for(&want), None);
        }
    }

    #[test]
    fn more_wanted_than_the_bound_is_cut_to_the_most_wanted() {
        let mut pics = Pictures::<u8>::default();
        let asked = pics.ask_for(&paths(0..1000)).unwrap();
        assert_eq!(asked, paths(0..WANTED));
    }
}
