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
