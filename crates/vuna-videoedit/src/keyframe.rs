//! Rectangles that move: the keyframes of masks ([`crate::Mask`]) and of the videos placed over
//! the picture ([`crate::OverlayClip`]). Rectangles are normalised to the picture (0..1, display
//! coordinates); keyframe times are media seconds. Between two keyframes a rectangle moves in a
//! straight line; before the first it is the first, after the last the last.

use serde::{Deserialize, Serialize};

/// The smallest side of a rectangle, as a fraction of the picture.
pub const MIN_SIDE: f64 = 0.01;

/// A rectangle normalised to the picture: `x`, `y` the top left corner, 0..1.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    /// The whole picture.
    pub const FULL: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 1.0,
        h: 1.0,
    };

    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    /// Inside the picture, no side under [`MIN_SIDE`].
    pub fn clamped(self) -> Rect {
        let fix = |v: f64, d: f64| if v.is_finite() { v } else { d };
        let w = fix(self.w, 0.2).clamp(MIN_SIDE, 1.0);
        let h = fix(self.h, 0.2).clamp(MIN_SIDE, 1.0);
        Rect {
            x: fix(self.x, 0.0).clamp(0.0, 1.0 - w),
            y: fix(self.y, 0.0).clamp(0.0, 1.0 - h),
            w,
            h,
        }
    }

    fn lerp(a: Rect, b: Rect, f: f64) -> Rect {
        let l = |p: f64, q: f64| p + (q - p) * f;
        Rect::new(l(a.x, b.x), l(a.y, b.y), l(a.w, b.w), l(a.h, b.h))
    }

    /// The smallest rectangle holding both.
    fn union(self, o: Rect) -> Rect {
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        Rect {
            x,
            y,
            w: (self.x + self.w).max(o.x + o.w) - x,
            h: (self.y + self.h).max(o.y + o.h) - y,
        }
    }
}

/// Where the rectangle is at time `t` (media seconds).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaskKey {
    pub t: f64,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl MaskKey {
    pub fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.w, self.h)
    }

    pub fn at(t: f64, r: Rect) -> MaskKey {
        MaskKey {
            t,
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
        }
    }
}

/// At least one keyframe, every number finite, every size above 0.
pub fn valid(keys: &[MaskKey]) -> bool {
    !keys.is_empty()
        && keys.iter().all(|k| {
            [k.t, k.x, k.y, k.w, k.h].iter().all(|v| v.is_finite()) && k.w > 0.0 && k.h > 0.0
        })
}

/// The rectangle at `t` along `keys` (sorted by time). The whole picture when there is none.
pub fn rect_at(keys: &[MaskKey], t: f64) -> Rect {
    let Some(first) = keys.first() else {
        return Rect::FULL;
    };
    if t <= first.t || keys.len() == 1 {
        return first.rect().clamped();
    }
    let i = keys.partition_point(|key| key.t <= t);
    if i >= keys.len() {
        return keys[keys.len() - 1].rect().clamped();
    }
    let (a, b) = (&keys[i - 1], &keys[i]);
    let span = b.t - a.t;
    let f = if span > 0.0 { (t - a.t) / span } else { 1.0 };
    Rect::lerp(a.rect(), b.rect(), f.clamp(0.0, 1.0)).clamped()
}

/// Whether the rectangle changes along `keys`.
pub fn moves(keys: &[MaskKey]) -> bool {
    keys.windows(2)
        .any(|w| w[0].rect().clamped() != w[1].rect().clamped())
}

/// The box every keyframe's rectangle fits in (a moving rectangle never leaves it).
pub fn bounds(keys: &[MaskKey]) -> Rect {
    keys.iter()
        .map(|k| k.rect().clamped())
        .reduce(Rect::union)
        .unwrap_or(Rect::FULL)
}

/// Puts `rect` at time `t`: the keyframe within `tolerance` seconds of `t` is changed, otherwise
/// one is added there. Returns the keyframe's index.
pub fn set(keys: &mut Vec<MaskKey>, t: f64, rect: Rect, tolerance: f64) -> usize {
    let rect = rect.clamped();
    if keys.is_empty() {
        *keys = vec![MaskKey::at(t, rect)];
        return 0;
    }
    if let Some(i) = keys.iter().position(|k| (k.t - t).abs() <= tolerance) {
        keys[i] = MaskKey::at(keys[i].t, rect);
        return i;
    }
    insert(keys, t, rect)
}

/// Adds a keyframe at `t` (one at the same moment is replaced). Returns its index.
pub fn insert(keys: &mut Vec<MaskKey>, t: f64, rect: Rect) -> usize {
    let i = keys.partition_point(|k| k.t < t);
    let key = MaskKey::at(t, rect.clamped());
    if keys.get(i).is_some_and(|k| (k.t - t).abs() < 1e-6) {
        keys[i] = key;
    } else {
        keys.insert(i, key);
    }
    i
}

/// Removes keyframe `i`, never the last one left.
pub fn remove(keys: &mut Vec<MaskKey>, i: usize) -> bool {
    if keys.len() <= 1 || i >= keys.len() {
        return false;
    }
    keys.remove(i);
    true
}

/// Moves keyframe `i` to time `t`, kept between its neighbours (at least `gap` from each) and
/// inside `[lo, hi]` (the item's span). `false` when it did not move.
pub fn move_key(keys: &mut [MaskKey], i: usize, t: f64, gap: f64, lo: f64, hi: f64) -> bool {
    if i >= keys.len() || !t.is_finite() {
        return false;
    }
    let gap = gap.max(0.0);
    let low = if i > 0 { keys[i - 1].t + gap } else { lo };
    let high = if i + 1 < keys.len() {
        keys[i + 1].t - gap
    } else {
        hi
    };
    if low > high {
        return false;
    }
    let t = t.clamp(low.max(lo), high.min(hi).max(low.max(lo)));
    if (keys[i].t - t).abs() < 1e-9 {
        return false;
    }
    keys[i].t = t;
    true
}

/// The keyframe nearest to time `t`.
pub fn nearest_key(keys: &[MaskKey], t: f64) -> Option<usize> {
    (0..keys.len()).min_by(|&a, &b| (keys[a].t - t).abs().total_cmp(&(keys[b].t - t).abs()))
}

/// The keyframe at time `t` (within `tolerance`), if one is.
pub fn key_at(keys: &[MaskKey], t: f64, tolerance: f64) -> Option<usize> {
    nearest_key(keys, t).filter(|&i| (keys[i].t - t).abs() <= tolerance)
}

/// Only the keyframe nearest `t` is left, its rectangle still: no motion.
pub fn clear_motion(keys: &mut Vec<MaskKey>, t: f64) -> bool {
    if keys.len() <= 1 {
        return false;
    }
    let Some(i) = nearest_key(keys, t) else {
        return false;
    };
    *keys = vec![keys[i]];
    true
}

/// Moves every keyframe by `dt` seconds.
pub fn shift(keys: &mut [MaskKey], dt: f64) {
    for k in keys {
        k.t += dt;
    }
}

/// Keyframes sorted by time, rectangles inside the picture.
pub fn normalise(keys: &mut [MaskKey]) {
    keys.sort_by(|a, b| a.t.total_cmp(&b.t));
    for k in keys.iter_mut() {
        *k = MaskKey::at(k.t, k.rect().clamped());
    }
}

/// The keyframes that matter inside `[a, b)`: from the last one at or before `a` to the first
/// one at or after `b` (the place there depends on no other).
pub(crate) fn around(keys: &[MaskKey], a: f64, b: f64) -> Vec<MaskKey> {
    if keys.len() <= 2 {
        return keys.to_vec();
    }
    let first = keys.partition_point(|k| k.t <= a).saturating_sub(1);
    let last = keys.partition_point(|k| k.t < b).min(keys.len() - 1);
    keys[first..=last.max(first)].to_vec()
}

/// The most keyframes a mask's or an overlay's filter is made from ([`simplified`]); the file
/// keeps every one.
pub const MAX_FILTER_KEYS: usize = 400;

/// The edges of a rectangle (left, top, right, bottom): a moving rectangle's edges move in
/// straight lines too.
fn edges(r: Rect) -> [f64; 4] {
    [r.x, r.y, r.x + r.w, r.y + r.h]
}

/// How far, edge by edge, `keys[i]` is from where the line from `keys[a]` to `keys[b]` puts it.
fn off_line(keys: &[MaskKey], a: usize, i: usize, b: usize) -> f64 {
    let (ka, kb) = (&keys[a], &keys[b]);
    let span = kb.t - ka.t;
    let f = if span > 0.0 {
        ((keys[i].t - ka.t) / span).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let (ea, eb, ei) = (
        edges(ka.rect().clamped()),
        edges(kb.rect().clamped()),
        edges(keys[i].rect().clamped()),
    );
    (0..4)
        .map(|c| (ea[c] + (eb[c] - ea[c]) * f - ei[c]).abs())
        .fold(0.0, f64::max)
}

/// `keys` (sorted by time) with at most `max` keyframes (at least two), for a filter: the ones
/// the line through their neighbours already passes through are left out (nothing moves), and
/// while there are still too many, the one whose leaving out moves the rectangle least. With the
/// largest distance any edge moved anywhere along the path (0 when only the first kind went).
pub fn simplified(keys: &[MaskKey], max: usize) -> (Vec<MaskKey>, f64) {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    const SAME: f64 = 1e-9;
    let n = keys.len();
    if n <= 2 {
        return (keys.to_vec(), 0.0);
    }
    let max = max.max(2);
    // A list linked both ways over the kept ones, and a heap of costs (stale ones skipped).
    let mut prev: Vec<usize> = (0..n).map(|i| i.saturating_sub(1)).collect();
    let mut next: Vec<usize> = (0..n).map(|i| (i + 1).min(n - 1)).collect();
    let mut gone = vec![false; n];
    let mut stamp = vec![0u32; n];
    let key = |c: f64| Reverse(c.max(0.0).to_bits());
    let mut heap: BinaryHeap<(Reverse<u64>, u32, usize)> = (1..n - 1)
        .map(|i| (key(off_line(keys, i - 1, i, i + 1)), 0, i))
        .collect();
    let mut left = n;
    while let Some((Reverse(bits), s, i)) = heap.pop() {
        if gone[i] || s != stamp[i] {
            continue;
        }
        if f64::from_bits(bits) > SAME && left <= max {
            break;
        }
        gone[i] = true;
        left -= 1;
        let (a, b) = (prev[i], next[i]);
        next[a] = b;
        prev[b] = a;
        for j in [a, b] {
            if j != 0 && j != n - 1 {
                stamp[j] += 1;
                heap.push((key(off_line(keys, prev[j], j, next[j])), stamp[j], j));
            }
        }
    }
    let out: Vec<MaskKey> = (0..n).filter(|&i| !gone[i]).map(|i| keys[i]).collect();
    // The paths are straight between the kept keyframes, so they are furthest apart at a
    // keyframe left out.
    let err = (0..n)
        .filter(|&i| gone[i])
        .map(|i| {
            let a = (0..i).rev().find(|&j| !gone[j]).unwrap_or(0);
            let b = (i + 1..n).find(|&j| !gone[j]).unwrap_or(n - 1);
            off_line(keys, a, i, b)
        })
        .fold(0.0, f64::max);
    (out, if err > SAME { err } else { 0.0 })
}

/// `keys` with every rectangle grown by `by` on each side (inside the picture): covers every
/// rectangle within `by` of it, edge by edge.
pub fn grown(keys: &[MaskKey], by: f64) -> Vec<MaskKey> {
    if by <= 0.0 {
        return keys.to_vec();
    }
    keys.iter()
        .map(|k| {
            let r = k.rect().clamped();
            let (x0, y0) = ((r.x - by).max(0.0), (r.y - by).max(0.0));
            let (x1, y1) = ((r.x + r.w + by).min(1.0), (r.y + r.h + by).min(1.0));
            MaskKey::at(k.t, Rect::new(x0, y0, x1 - x0, y1 - y0))
        })
        .collect()
}

#[cfg(test)]
mod edit_tests {
    use super::*;

    fn keys() -> Vec<MaskKey> {
        vec![
            MaskKey::at(1.0, Rect::new(0.0, 0.0, 0.2, 0.2)),
            MaskKey::at(2.0, Rect::new(0.4, 0.0, 0.2, 0.2)),
            MaskKey::at(3.0, Rect::new(0.8, 0.0, 0.2, 0.2)),
        ]
    }

    #[test]
    fn a_point_moves_between_its_neighbours_and_the_place_follows() {
        let mut k = keys();
        let gap = 1.0 / 30.0;
        assert!(move_key(&mut k, 1, 2.5, gap, 0.0, 5.0));
        assert_eq!(k[1].t, 2.5);
        // Halfway between the first and the moved one, the rectangle is halfway too.
        assert!((rect_at(&k, 1.75).x - 0.2).abs() < 1e-9);
        // Never past a neighbour: a frame short of it.
        assert!(move_key(&mut k, 1, 9.0, gap, 0.0, 5.0));
        assert!((k[1].t - (3.0 - gap)).abs() < 1e-9);
        // The first and last stay inside the item's span.
        assert!(move_key(&mut k, 0, -4.0, gap, 0.5, 5.0));
        assert_eq!(k[0].t, 0.5);
        assert!(move_key(&mut k, 2, 9.0, gap, 0.5, 4.0));
        assert_eq!(k[2].t, 4.0);
        assert!(!move_key(&mut k, 2, 4.0, gap, 0.5, 4.0), "no move");
        assert!(!move_key(&mut k, 7, 1.0, gap, 0.0, 5.0));
    }

    #[test]
    fn the_nearest_point_and_clearing_the_motion() {
        let mut k = keys();
        assert_eq!(nearest_key(&k, 2.4), Some(1));
        assert_eq!(key_at(&k, 2.01, 0.02), Some(1));
        assert_eq!(key_at(&k, 2.5, 0.02), None);
        assert!(clear_motion(&mut k, 2.9));
        assert_eq!(k.len(), 1);
        assert_eq!(k[0].t, 3.0);
        assert!(!moves(&k));
        assert!(!clear_motion(&mut k, 0.0), "one point is no motion");
        assert!(!remove(&mut k, 0), "the last point stays");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(n: usize, f: impl Fn(f64) -> Rect) -> Vec<MaskKey> {
        (0..n)
            .map(|i| {
                let t = i as f64 * 0.1;
                MaskKey::at(t, f(t).clamped())
            })
            .collect()
    }

    #[test]
    fn keyframes_on_a_straight_line_are_left_out_without_a_change() {
        let keys = path(1000, |t| Rect::new(0.001 * t, 0.2, 0.1 + 0.001 * t, 0.2));
        let (out, err) = simplified(&keys, MAX_FILTER_KEYS);
        assert_eq!(out.len(), 2);
        assert_eq!(err, 0.0);
        for t in [0.0, 13.37, 50.0, 99.9, 120.0] {
            let (a, b) = (rect_at(&keys, t), rect_at(&out, t));
            assert!(
                edges(a)
                    .iter()
                    .zip(edges(b))
                    .all(|(p, q)| (p - q).abs() < 1e-9)
            );
        }
        // A few corners stay.
        let zig = path(9, |t| {
            Rect::new(
                if (t * 10.0).round() as i64 % 4 == 0 {
                    0.1
                } else {
                    0.3
                },
                0.2,
                0.2,
                0.2,
            )
        });
        let (out, err) = simplified(&zig, MAX_FILTER_KEYS);
        assert_eq!(err, 0.0);
        assert!(out.len() < zig.len() && out.len() >= 5, "{}", out.len());
        assert_eq!(simplified(&zig[..2], 1).0.len(), 2);
    }

    #[test]
    fn a_long_winding_path_is_cut_to_the_cap_and_the_error_is_measured() {
        let keys = path(5000, |t| {
            Rect::new(
                0.4 + 0.3 * (t * 0.05).sin(),
                0.4 + 0.3 * (t * 0.09).cos(),
                0.15,
                0.1,
            )
        });
        let (out, err) = simplified(&keys, MAX_FILTER_KEYS);
        assert!(out.len() <= MAX_FILTER_KEYS, "{}", out.len());
        assert_eq!(out.first(), keys.first());
        assert_eq!(out.last(), keys.last());
        assert!(err > 0.0 && err < 0.01, "{err}");
        // Grown by the error, the simplified path covers the original everywhere.
        let wide = grown(&out, err);
        for i in 0..keys.len() * 3 {
            let t = i as f64 * 0.1 / 3.0;
            let (a, b) = (rect_at(&keys, t), rect_at(&wide, t));
            let tol = 1e-9;
            assert!(b.x <= a.x + tol && b.y <= a.y + tol, "{t}");
            assert!(
                b.x + b.w >= a.x + a.w - tol && b.y + b.h >= a.y + a.h - tol,
                "{t}"
            );
        }
    }
}
