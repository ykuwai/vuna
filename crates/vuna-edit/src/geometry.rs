//! The geometry of an edit as one canonical state, and the pixels it gives.
//!
//! A stack of operations folds into a [`Recipe`]: the picture is first turned upright by its EXIF
//! orientation (decoding does that), then mirrored and turned by quarter turns ([`Orient`], the
//! eight states of a rectangle), then straightened by a small angle about its centre, then
//! cropped, then adjusted ([`crate::Adjustments`]). The order never depends on the order the user
//! did things in, so the crop tool can always show the whole picture with the frame on it, and a
//! turn after a crop turns the crop with the picture.
//!
//! Coordinates. The *canvas* is the picture after the quarter turns and the mirror: `W` x `H`
//! pixels. Straightening turns the picture about the canvas centre and keeps the canvas size, so
//! the canvas corners are empty when the angle is not zero. A crop is a rectangle in canvas pixels
//! that must lie inside the turned picture. Without a crop the largest rectangle with no empty
//! corners is used ([`crate::transform::inner_rect`]).
//!
//! Every output pixel is one bilinear sample of the source through one affine map, so a crop
//! without an angle copies pixels exactly, and a downscaled working copy gives the same picture
//! as the full resolution one, only smaller.

use serde::{Deserialize, Serialize};

use crate::adjust::Adjustments;
use crate::ops::{AspectLock, EditOp, Rect};
use crate::pixels::RgbaImage;
use crate::transform::{inner_rect, inner_size};

/// The largest straightening angle, either way, in degrees.
pub const MAX_ANGLE: f32 = 45.0;

/// The eight ways a rectangle can lie: mirrored left to right first (or not), then turned
/// clockwise by `turns` quarter turns. Every combination of turns and flips is one of these.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Orient {
    pub turns: u8,
    pub mirror: bool,
}

impl Orient {
    /// Turned `quarter_turns` more clockwise (negative turns go left).
    pub fn rotated(self, quarter_turns: i8) -> Orient {
        let turns = (i16::from(self.turns) + i16::from(quarter_turns)).rem_euclid(4) as u8;
        Orient { turns, ..self }
    }

    /// Flipped left to right after what it is: a mirror reverses the sense of the turns.
    pub fn flipped_horizontally(self) -> Orient {
        Orient {
            turns: (4 - self.turns % 4) % 4,
            mirror: !self.mirror,
        }
    }

    /// Flipped top to bottom: a left to right flip and a half turn.
    pub fn flipped_vertically(self) -> Orient {
        self.flipped_horizontally().rotated(2)
    }

    /// The size of a `w` x `h` picture lying this way.
    pub fn size(self, (w, h): (u32, u32)) -> (u32, u32) {
        if self.turns % 2 == 1 { (h, w) } else { (w, h) }
    }

    pub fn is_identity(self) -> bool {
        self.turns.is_multiple_of(4) && !self.mirror
    }
}

/// A rectangle with fractional edges, in canvas pixels: what the crop frame is while it is
/// dragged.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RectF {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl RectF {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn from_rect(r: Rect) -> Self {
        Self::new(
            f64::from(r.x),
            f64::from(r.y),
            f64::from(r.width),
            f64::from(r.height),
        )
    }

    /// The whole pixels inside this rectangle, at least 1x1, within a `w` x `h` canvas.
    pub fn to_rect(self, (cw, ch): (u32, u32)) -> Rect {
        let x0 = (self.x - 1e-6).ceil().max(0.0);
        let y0 = (self.y - 1e-6).ceil().max(0.0);
        let x1 = (self.x + self.w + 1e-6).floor().min(f64::from(cw));
        let y1 = (self.y + self.h + 1e-6).floor().min(f64::from(ch));
        let w = (x1 - x0).max(1.0) as u32;
        let h = (y1 - y0).max(1.0) as u32;
        Rect::new(x0 as u32, y0 as u32, w, h).clamped(cw.max(1), ch.max(1))
    }

    pub fn centre(self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    fn lerp(a: RectF, b: RectF, t: f64) -> RectF {
        RectF {
            x: a.x + (b.x - a.x) * t,
            y: a.y + (b.y - a.y) * t,
            w: a.w + (b.w - a.w) * t,
            h: a.h + (b.h - a.h) * t,
        }
    }
}

/// The whole edit folded into one state. Pure data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Recipe {
    pub orient: Orient,
    /// Clockwise degrees, within plus or minus [`MAX_ANGLE`].
    pub angle: f32,
    /// In canvas pixels. `None`: the whole canvas, or with an angle the largest rectangle without
    /// empty corners.
    pub crop: Option<Rect>,
    pub aspect: AspectLock,
    pub adjust: Adjustments,
}

impl Recipe {
    /// The state after `ops`, for a source (upright) of `source` pixels.
    pub fn from_ops(ops: &[EditOp], source: (u32, u32)) -> Recipe {
        let mut r = Recipe::default();
        for op in ops {
            r.apply(op, source);
        }
        r
    }

    /// Folds one more step in.
    pub fn apply(&mut self, op: &EditOp, source: (u32, u32)) {
        let canvas = self.canvas_size(source);
        match *op {
            EditOp::Rotate { quarter_turns } => {
                let n = quarter_turns.rem_euclid(4);
                let mut size = canvas;
                for _ in 0..n {
                    if let Some(c) = self.crop.as_mut() {
                        *c = turn_rect_clockwise(*c, size);
                    }
                    size = (size.1, size.0);
                }
                self.orient = self.orient.rotated(n);
                // The lock turns with the frame.
                if n % 2 == 1
                    && let AspectLock::Ratio(w, h) = self.aspect
                {
                    self.aspect = AspectLock::Ratio(h, w);
                }
            }
            EditOp::Flip {
                horizontal,
                vertical,
            } => {
                if horizontal {
                    self.orient = self.orient.flipped_horizontally();
                    self.angle = -self.angle;
                    if let Some(c) = self.crop.as_mut() {
                        c.x = canvas.0 - (c.x + c.width).min(canvas.0);
                    }
                }
                if vertical {
                    self.orient = self.orient.flipped_vertically();
                    self.angle = -self.angle;
                    if let Some(c) = self.crop.as_mut() {
                        c.y = canvas.1 - (c.y + c.height).min(canvas.1);
                    }
                }
            }
            EditOp::Straighten { degrees } => {
                self.angle = if degrees.is_finite() {
                    degrees.clamp(-MAX_ANGLE, MAX_ANGLE)
                } else {
                    0.0
                };
                if let Some(c) = self.crop {
                    let fitted = fit_inside(RectF::from_rect(c), canvas, self.angle);
                    self.crop = Some(fitted.to_rect(canvas));
                }
            }
            EditOp::Crop { rect, aspect_lock } => {
                let r = rect.clamped(canvas.0.max(1), canvas.1.max(1));
                let fitted = fit_inside(RectF::from_rect(r), canvas, self.angle);
                self.crop = Some(fitted.to_rect(canvas));
                self.aspect = aspect_lock;
            }
            EditOp::Adjust(a) => self.adjust = a,
            EditOp::ResetGeometry => {
                self.orient = Orient::default();
                self.angle = 0.0;
                self.crop = None;
                self.aspect = AspectLock::Free;
            }
            EditOp::Reset => *self = Recipe::default(),
        }
    }

    /// The canvas: the source after the turns and the mirror.
    pub fn canvas_size(&self, source: (u32, u32)) -> (u32, u32) {
        self.orient.size(source)
    }

    /// The rectangle of the canvas the output shows.
    pub fn crop_rect(&self, source: (u32, u32)) -> Rect {
        let (w, h) = self.canvas_size(source);
        if let Some(c) = self.crop {
            return c.clamped(w.max(1), h.max(1));
        }
        auto_rect(w, h, self.angle)
    }

    /// The size of the output in pixels.
    pub fn output_size(&self, source: (u32, u32)) -> (u32, u32) {
        let r = self.crop_rect(source);
        (r.width, r.height)
    }

    /// Whether the geometry is the source as it is (no turn, flip, angle or crop).
    pub fn geometry_is_identity(&self) -> bool {
        self.orient.is_identity() && self.angle.abs() < 1e-4 && self.crop.is_none()
    }

    /// The map from a point of the canvas (full resolution) to the point of the source it shows,
    /// in the pixels of a source copy of `scaled` pixels made from one of `source` pixels.
    pub fn canvas_to_source(&self, source: (u32, u32), scaled: (u32, u32)) -> Affine {
        let (cw, ch) = self.canvas_size(source);
        let (cx, cy) = (f64::from(cw) / 2.0, f64::from(ch) / 2.0);
        let theta = f64::from(self.angle).to_radians();
        let (sin, cos) = theta.sin_cos();
        // The inverse of a clockwise turn about the centre (y points down).
        let mut m = if self.angle.abs() < 1e-6 {
            Affine::IDENTITY
        } else {
            Affine {
                a: cos,
                b: sin,
                c: cx - cx * cos - cy * sin,
                d: -sin,
                e: cos,
                f: cy + cx * sin - cy * cos,
            }
        };
        // Undo the quarter turns, one at a time: in a picture of `(a, b)` that was turned
        // clockwise, the point (x, y) came from (y, a - x).
        let mut size = (f64::from(cw), f64::from(ch));
        for _ in 0..self.orient.turns % 4 {
            m = Affine {
                a: 0.0,
                b: 1.0,
                c: 0.0,
                d: -1.0,
                e: 0.0,
                f: size.0,
            }
            .then(m);
            size = (size.1, size.0);
        }
        if self.orient.mirror {
            m = Affine {
                a: -1.0,
                b: 0.0,
                c: f64::from(source.0),
                d: 0.0,
                e: 1.0,
                f: 0.0,
            }
            .then(m);
        }
        let sx = f64::from(scaled.0) / f64::from(source.0.max(1));
        let sy = f64::from(scaled.1) / f64::from(source.1.max(1));
        Affine {
            a: sx,
            b: 0.0,
            c: 0.0,
            d: 0.0,
            e: sy,
            f: 0.0,
        }
        .then(m)
    }
}

/// `(x, y) -> (a x + b y + c, d x + e y + f)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Affine {
    pub const IDENTITY: Affine = Affine {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 0.0,
        e: 1.0,
        f: 0.0,
    };

    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a * x + self.b * y + self.c,
            self.d * x + self.e * y + self.f,
        )
    }

    /// `self` after `first`: the map `p -> self(first(p))`.
    pub fn then(self, first: Affine) -> Affine {
        Affine {
            a: self.a * first.a + self.b * first.d,
            b: self.a * first.b + self.b * first.e,
            c: self.a * first.c + self.b * first.f + self.c,
            d: self.d * first.a + self.e * first.d,
            e: self.d * first.b + self.e * first.e,
            f: self.d * first.c + self.e * first.f + self.f,
        }
    }
}

/// The largest rectangle without empty corners in a `w` x `h` canvas straightened by `angle`,
/// centred (the whole canvas without an angle).
pub fn auto_rect(w: u32, h: u32, angle: f32) -> Rect {
    let (iw, ih) = inner_size(w, h, angle);
    Rect::new((w - iw) / 2, (h - ih) / 2, iw, ih)
}

/// A rectangle turned with its canvas of `(w, h)` by one clockwise quarter turn.
fn turn_rect_clockwise(r: Rect, (_w, h): (u32, u32)) -> Rect {
    Rect::new(
        h.saturating_sub(r.y + r.height),
        r.x,
        r.height.max(1),
        r.width.max(1),
    )
}

/// How far a canvas corner may sit outside the turned picture, in pixels, and still count as
/// inside (rounding to whole pixels).
const SLACK: f64 = 0.75;

/// Whether the point of the canvas shows the picture (not an empty corner).
fn shows_picture((cw, ch): (u32, u32), angle: f32, (x, y): (f64, f64)) -> bool {
    let (w, h) = (f64::from(cw), f64::from(ch));
    let (cx, cy) = (w / 2.0, h / 2.0);
    let (sin, cos) = f64::from(angle).to_radians().sin_cos();
    let (u, v) = (x - cx, y - cy);
    let sx = cx + u * cos + v * sin;
    let sy = cy - u * sin + v * cos;
    sx >= -SLACK && sx <= w + SLACK && sy >= -SLACK && sy <= h + SLACK
}

/// Whether all of `r` lies in the canvas and shows the picture.
pub fn is_inside(r: RectF, canvas: (u32, u32), angle: f32) -> bool {
    let (w, h) = (f64::from(canvas.0), f64::from(canvas.1));
    if r.w <= 0.0 || r.h <= 0.0 {
        return false;
    }
    if r.x < -1e-6 || r.y < -1e-6 || r.x + r.w > w + 1e-6 || r.y + r.h > h + 1e-6 {
        return false;
    }
    [
        (r.x, r.y),
        (r.x + r.w, r.y),
        (r.x, r.y + r.h),
        (r.x + r.w, r.y + r.h),
    ]
    .into_iter()
    .all(|p| shows_picture(canvas, angle, p))
}

/// `r` itself when it is inside; otherwise `r` shrunk about its centre, its centre drawn toward
/// the canvas centre as it shrinks, until it is (the aspect ratio stays). What a crop does when
/// the angle changes under it.
pub fn fit_inside(r: RectF, canvas: (u32, u32), angle: f32) -> RectF {
    if is_inside(r, canvas, angle) {
        return r;
    }
    let (ccx, ccy) = (f64::from(canvas.0) / 2.0, f64::from(canvas.1) / 2.0);
    let (rcx, rcy) = r.centre();
    let at = |t: f64| {
        let (cx, cy) = (rcx + (ccx - rcx) * t, rcy + (ccy - rcy) * t);
        let (w, h) = (r.w * (1.0 - t), r.h * (1.0 - t));
        RectF::new(cx - w / 2.0, cy - h / 2.0, w, h)
    };
    // `t = 1` is a point at the centre, which is always inside.
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..40 {
        let mid = (lo + hi) / 2.0;
        if is_inside(at(mid), canvas, angle) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let fitted = at(hi);
    if fitted.w < 1.0 || fitted.h < 1.0 {
        // Too small to matter: a pixel at the centre.
        return RectF::new(ccx.floor(), ccy.floor(), 1.0, 1.0);
    }
    fitted
}

/// Which part of the crop frame is dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    Move,
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Handle {
    /// The handles by number, as the UI sends them: 0 move, then top, bottom, left, right, top
    /// left, top right, bottom left, bottom right.
    pub fn from_index(i: i32) -> Option<Handle> {
        use Handle::*;
        [
            Move,
            Top,
            Bottom,
            Left,
            Right,
            TopLeft,
            TopRight,
            BottomLeft,
            BottomRight,
        ]
        .get(usize::try_from(i).ok()?)
        .copied()
    }

    fn edges(self) -> (bool, bool, bool, bool) {
        use Handle::*;
        // (left, right, top, bottom) move
        match self {
            Move => (true, true, true, true),
            Top => (false, false, true, false),
            Bottom => (false, false, false, true),
            Left => (true, false, false, false),
            Right => (false, true, false, false),
            TopLeft => (true, false, true, false),
            TopRight => (false, true, true, false),
            BottomLeft => (true, false, false, true),
            BottomRight => (false, true, false, true),
        }
    }
}

/// The frame after dragging `handle` of `start` by `(dx, dy)` canvas pixels. With a `ratio`
/// (width over height) the frame keeps it: a corner keeps the opposite corner in place, a side
/// keeps the middle of the other axis. The frame never gets smaller than `min` on a side, never
/// leaves the canvas and never takes in an empty corner: a drag that would is cut short where
/// the frame meets the edge. `start` must be inside.
pub fn drag_frame(
    start: RectF,
    handle: Handle,
    (dx, dy): (f64, f64),
    ratio: Option<f64>,
    canvas: (u32, u32),
    angle: f32,
    min: f64,
) -> RectF {
    let (cw, ch) = (f64::from(canvas.0), f64::from(canvas.1));
    let min = min.min(cw).min(ch).max(1.0);
    let candidate = if handle == Handle::Move {
        let x = (start.x + dx).clamp(0.0, (cw - start.w).max(0.0));
        let y = (start.y + dy).clamp(0.0, (ch - start.h).max(0.0));
        RectF::new(x, y, start.w, start.h)
    } else {
        resized(start, handle, dx, dy, ratio, min)
    };
    if is_inside(candidate, canvas, angle) {
        return candidate;
    }
    if !is_inside(start, canvas, angle) {
        return fit_inside(candidate, canvas, angle);
    }
    // As far toward the wanted frame as stays inside.
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..40 {
        let mid = (lo + hi) / 2.0;
        if is_inside(RectF::lerp(start, candidate, mid), canvas, angle) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    RectF::lerp(start, candidate, lo)
}

fn resized(s: RectF, handle: Handle, dx: f64, dy: f64, ratio: Option<f64>, min: f64) -> RectF {
    let (left, right, top, bottom) = handle.edges();
    let (mut x0, mut y0, mut x1, mut y1) = (s.x, s.y, s.x + s.w, s.y + s.h);
    if left {
        x0 = (x0 + dx).min(x1 - min);
    }
    if right {
        x1 = (x1 + dx).max(x0 + min);
    }
    if top {
        y0 = (y0 + dy).min(y1 - min);
    }
    if bottom {
        y1 = (y1 + dy).max(y0 + min);
    }
    let Some(ratio) = ratio.filter(|r| r.is_finite() && *r > 0.0) else {
        return RectF::new(x0, y0, x1 - x0, y1 - y0);
    };
    let (mut w, mut h) = (x1 - x0, y1 - y0);
    let horizontal = left || right;
    let vertical = top || bottom;
    if horizontal && vertical {
        // A corner: the side that moved more (relative to the ratio) leads.
        if w / ratio >= h {
            h = w / ratio;
        } else {
            w = h * ratio;
        }
    } else if horizontal {
        h = w / ratio;
    } else {
        w = h * ratio;
    }
    // Keep the frame at least `min` on both sides.
    if w < min {
        w = min;
        h = w / ratio;
    }
    if h < min {
        h = min;
        w = h * ratio;
    }
    let (cx, cy) = s.centre();
    let x = if left && !right {
        x1 - w
    } else if right && !left {
        x0
    } else {
        cx - w / 2.0
    };
    let y = if top && !bottom {
        y1 - h
    } else if bottom && !top {
        y0
    } else {
        cy - h / 2.0
    };
    RectF::new(x, y, w, h)
}

/// The frame a ratio preset gives: the largest rectangle of that ratio (width over height) about
/// the canvas centre that shows only picture. `None` is the whole free area (the automatic
/// rectangle).
pub fn preset_frame(ratio: Option<f64>, canvas: (u32, u32), angle: f32) -> RectF {
    let (cw, ch) = (f64::from(canvas.0), f64::from(canvas.1));
    let base = match ratio.filter(|r| r.is_finite() && *r > 0.0) {
        None => {
            let (iw, ih) = inner_rect(cw, ch, f64::from(angle));
            let (iw, ih) = (iw.min(cw), ih.min(ch));
            return RectF::new((cw - iw) / 2.0, (ch - ih) / 2.0, iw, ih);
        }
        Some(r) => {
            let (w, h) = if cw / ch > r {
                (ch * r, ch)
            } else {
                (cw, cw / r)
            };
            RectF::new((cw - w) / 2.0, (ch - h) / 2.0, w, h)
        }
    };
    fit_inside(base, canvas, angle)
}

/// The ratio (width over height) a lock asks for in a canvas of `canvas` pixels, `None` when free.
pub fn lock_ratio(lock: AspectLock, canvas: (u32, u32)) -> Option<f64> {
    match lock {
        AspectLock::Free => None,
        AspectLock::Original => Some(f64::from(canvas.0.max(1)) / f64::from(canvas.1.max(1))),
        AspectLock::Ratio(w, h) if w > 0 && h > 0 => Some(f64::from(w) / f64::from(h)),
        AspectLock::Ratio(..) => None,
    }
}

/// Renders the part `region` (canvas pixels, full resolution) of the edited picture at `out`
/// pixels, from `source`, an upright copy of the picture made at any size from one of
/// `source_full` pixels. Geometry only: adjustments are applied by the caller afterwards
/// ([`Adjustments::apply`]). Rows `rows` of the output are written into `dest` (four bytes a
/// pixel, the rows of the range only), so a caller may split the work.
pub fn render_rows(
    source: &RgbaImage,
    source_full: (u32, u32),
    recipe: &Recipe,
    region: RectF,
    out: (u32, u32),
    rows: std::ops::Range<u32>,
    dest: &mut [u8],
) {
    let map = recipe.canvas_to_source(source_full, source.size());
    let (ow, oh) = (out.0.max(1), out.1.max(1));
    let kx = region.w / f64::from(ow);
    let ky = region.h / f64::from(oh);
    let row_len = ow as usize * 4;
    // A sample further than a pixel outside the picture is an empty corner of the canvas.
    let (limit_x, limit_y) = (
        f64::from(source.width) + OUTSIDE,
        f64::from(source.height) + OUTSIDE,
    );
    for (j, row) in rows.zip(dest.chunks_exact_mut(row_len)) {
        let py = region.y + (f64::from(j) + 0.5) * ky;
        for (i, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let p = region.x + (i as f64 + 0.5) * kx;
            let (sx, sy) = map.apply(p, py);
            *px = if sx < -OUTSIDE || sy < -OUTSIDE || sx > limit_x || sy > limit_y {
                [0, 0, 0, 0]
            } else {
                bilinear(source, sx, sy)
            };
        }
    }
}

/// How far outside the picture (in its pixels) a sample still takes the edge's colour.
const OUTSIDE: f64 = 1.0;

/// [`render_rows`] for the whole output, in one buffer.
pub fn render_region(
    source: &RgbaImage,
    source_full: (u32, u32),
    recipe: &Recipe,
    region: RectF,
    out: (u32, u32),
) -> RgbaImage {
    let (ow, oh) = (out.0.max(1), out.1.max(1));
    let mut rgba = vec![0u8; ow as usize * oh as usize * 4];
    render_rows(
        source,
        source_full,
        recipe,
        region,
        (ow, oh),
        0..oh,
        &mut rgba,
    );
    RgbaImage {
        width: ow,
        height: oh,
        rgba,
    }
}

/// A sample at continuous coordinates where pixel `i` covers `i..i+1` (its centre is `i + 0.5`).
/// Colour is weighted by alpha so a transparent pixel does not bleed its colour in. A sample at a
/// pixel centre is that pixel exactly.
pub(crate) fn bilinear(image: &RgbaImage, x: f64, y: f64) -> [u8; 4] {
    let gx = x - 0.5;
    let gy = y - 0.5;
    let (x0, y0) = (gx.floor(), gy.floor());
    let (tx, ty) = (gx - x0, gy - y0);
    let clamp = |v: f64, max: u32| (v.max(0.0) as u32).min(max - 1);
    if tx == 0.0 && ty == 0.0 {
        return image.pixel(clamp(x0, image.width), clamp(y0, image.height));
    }
    let stride = image.width as usize * 4;
    let (xa, xb) = (
        clamp(x0, image.width) as usize * 4,
        clamp(x0 + 1.0, image.width) as usize * 4,
    );
    let (ya, yb) = (
        clamp(y0, image.height) as usize * stride,
        clamp(y0 + 1.0, image.height) as usize * stride,
    );
    let px = |i: usize| -> [u8; 4] {
        let p = &image.rgba[i..i + 4];
        [p[0], p[1], p[2], p[3]]
    };
    let taps = [px(ya + xa), px(ya + xb), px(yb + xa), px(yb + xb)];
    let (tx, ty) = (tx as f32, ty as f32);
    let weights = [
        (1.0 - tx) * (1.0 - ty),
        tx * (1.0 - ty),
        (1.0 - tx) * ty,
        tx * ty,
    ];
    let q = |v: f32| v.round().clamp(0.0, 255.0) as u8;
    if taps.iter().all(|p| p[3] == 255) {
        // Opaque, the usual case: a plain weighted mean.
        let mut color = [0.0f32; 3];
        for (p, w) in taps.iter().zip(weights) {
            for c in 0..3 {
                color[c] += f32::from(p[c]) * w;
            }
        }
        return [q(color[0]), q(color[1]), q(color[2]), 255];
    }
    let mut color = [0.0f32; 3];
    let mut alpha = 0.0f32;
    for (p, w) in taps.iter().zip(weights) {
        let a = f32::from(p[3]) * w;
        alpha += a;
        for c in 0..3 {
            color[c] += f32::from(p[c]) * a;
        }
    }
    if alpha <= 0.0 {
        return [0, 0, 0, 0];
    }
    [
        q(color[0] / alpha),
        q(color[1] / alpha),
        q(color[2] / alpha),
        q(alpha),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_image::{Orientation, apply_orientation};

    /// A picture whose pixel (x, y) is [x, y, 7, 255].
    fn coords(w: u32, h: u32) -> RgbaImage {
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[x as u8, y as u8, 7, 255]);
            }
        }
        RgbaImage::new(w, h, rgba).unwrap()
    }

    fn rendered(img: &RgbaImage, ops: &[EditOp]) -> RgbaImage {
        let r = Recipe::from_ops(ops, img.size());
        let region = RectF::from_rect(r.crop_rect(img.size()));
        render_region(
            img,
            img.size(),
            &r,
            region,
            (region.w as u32, region.h as u32),
        )
    }

    fn oriented(img: &RgbaImage, o: Orientation) -> RgbaImage {
        let (rgba, width, height) = apply_orientation(img.rgba.clone(), img.width, img.height, o);
        RgbaImage {
            width,
            height,
            rgba,
        }
    }

    #[test]
    fn every_turn_and_flip_matches_the_exif_orientations() {
        let img = coords(5, 3);
        let h = EditOp::Flip {
            horizontal: true,
            vertical: false,
        };
        let v = EditOp::Flip {
            horizontal: false,
            vertical: true,
        };
        let t = |n| EditOp::Rotate { quarter_turns: n };
        let cases: [(&[EditOp], Orientation); 8] = [
            (&[], Orientation::Normal),
            (&[t(1)], Orientation::Rotate90),
            (&[t(2)], Orientation::Rotate180),
            (&[t(-1)], Orientation::Rotate270),
            (&[h], Orientation::MirrorHorizontal),
            (&[v], Orientation::MirrorVertical),
            (&[h, t(1)], Orientation::Transverse),
            (&[h, t(-1)], Orientation::Transpose),
        ];
        for (ops, o) in cases {
            assert_eq!(rendered(&img, ops), oriented(&img, o), "{ops:?} vs {o:?}");
        }
        // Flips after turns compose as they would on pixels.
        let seq = [t(1), h, t(1), v, t(-1)];
        let mut step = img.clone();
        for op in &seq {
            step = rendered(&step, std::slice::from_ref(op));
        }
        assert_eq!(rendered(&img, &seq), step);
    }

    #[test]
    fn a_crop_turns_and_flips_with_the_picture() {
        let img = coords(10, 6);
        let crop = EditOp::Crop {
            rect: Rect::new(2, 1, 4, 3),
            aspect_lock: AspectLock::Free,
        };
        // Cropping then turning is the same as turning the crop.
        for after in [
            EditOp::Rotate { quarter_turns: 1 },
            EditOp::Rotate { quarter_turns: 2 },
            EditOp::Rotate { quarter_turns: 3 },
            EditOp::Flip {
                horizontal: true,
                vertical: false,
            },
            EditOp::Flip {
                horizontal: false,
                vertical: true,
            },
        ] {
            let cropped = rendered(&img, &[crop]);
            let expected = rendered(&cropped, &[after]);
            assert_eq!(rendered(&img, &[crop, after]), expected, "{after:?}");
        }
        // An exact copy of the pixels: no resampling without an angle.
        let c = rendered(&img, &[crop]);
        assert_eq!(c.pixel(0, 0), [2, 1, 7, 255]);
        assert_eq!(c.pixel(3, 2), [5, 3, 7, 255]);
    }

    #[test]
    fn straightening_keeps_the_crop_inside_and_the_lock() {
        let size = (400, 300);
        let ops = [
            EditOp::Crop {
                rect: Rect::new(0, 0, 400, 300),
                aspect_lock: AspectLock::Original,
            },
            EditOp::Straighten { degrees: 10.0 },
        ];
        let r = Recipe::from_ops(&ops, size);
        let c = r.crop.unwrap();
        assert!(c.width < 400 && c.height < 300);
        // Same ratio within rounding, and no empty corner.
        let ratio = f64::from(c.width) / f64::from(c.height);
        assert!((ratio - 4.0 / 3.0).abs() < 0.02, "{ratio}");
        assert!(is_inside(RectF::from_rect(c), size, 10.0));
        assert_eq!(r.aspect, AspectLock::Original);
        // The angle is clamped and replaced, not added.
        let r = Recipe::from_ops(
            &[
                EditOp::Straighten { degrees: 80.0 },
                EditOp::Straighten { degrees: -3.0 },
            ],
            size,
        );
        assert_eq!(r.angle, -3.0);
        assert_eq!(
            Recipe::from_ops(&[EditOp::Straighten { degrees: 80.0 }], size).angle,
            45.0
        );
    }

    #[test]
    fn without_a_crop_the_angle_takes_the_largest_clean_rectangle() {
        let r = Recipe::from_ops(&[EditOp::Straighten { degrees: 5.0 }], (64, 48));
        assert_eq!(r.output_size((64, 48)), inner_size(64, 48, 5.0));
        // A flat picture stays flat: no corner was sampled from outside.
        let flat = RgbaImage::new(120, 80, [90u8, 120, 150, 255].repeat(120 * 80)).unwrap();
        for deg in [-45.0f32, -12.0, 3.0, 30.0] {
            let out = rendered(&flat, &[EditOp::Straighten { degrees: deg }]);
            assert!(
                out.rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| *p == [90, 120, 150, 255]),
                "{deg}"
            );
        }
    }

    #[test]
    fn the_empty_corners_of_a_straightened_canvas_are_empty() {
        let flat = RgbaImage::new(120, 80, [90u8, 120, 150, 255].repeat(120 * 80)).unwrap();
        let r = Recipe::from_ops(&[EditOp::Straighten { degrees: 20.0 }], (120, 80));
        let whole = RectF::new(0.0, 0.0, 120.0, 80.0);
        let canvas = render_region(&flat, (120, 80), &r, whole, (120, 80));
        assert_eq!(canvas.pixel(0, 0), [0, 0, 0, 0]);
        assert_eq!(canvas.pixel(119, 79), [0, 0, 0, 0]);
        assert_eq!(canvas.pixel(60, 40), [90, 120, 150, 255]);
    }

    #[test]
    fn a_flip_mirrors_the_angle() {
        let r = Recipe::from_ops(
            &[
                EditOp::Straighten { degrees: 7.0 },
                EditOp::Flip {
                    horizontal: true,
                    vertical: false,
                },
            ],
            (100, 80),
        );
        assert_eq!(r.angle, -7.0);
        // And a turn keeps it.
        let r = Recipe::from_ops(
            &[
                EditOp::Straighten { degrees: 7.0 },
                EditOp::Rotate { quarter_turns: 1 },
            ],
            (100, 80),
        );
        assert_eq!(r.angle, 7.0);
        assert_eq!(r.canvas_size((100, 80)), (80, 100));
    }

    #[test]
    fn a_working_copy_gives_the_same_picture_smaller() {
        // A 2x downscale of a picture with 2x2 blocks of one colour.
        let mut big = Vec::new();
        let mut small = Vec::new();
        for y in 0..20u32 {
            for x in 0..30u32 {
                big.extend_from_slice(&[(x / 2 * 8) as u8, (y / 2 * 12) as u8, 9, 255]);
            }
        }
        for y in 0..10u32 {
            for x in 0..15u32 {
                small.extend_from_slice(&[(x * 8) as u8, (y * 12) as u8, 9, 255]);
            }
        }
        let big = RgbaImage::new(30, 20, big).unwrap();
        let small = RgbaImage::new(15, 10, small).unwrap();
        let ops = [
            EditOp::Rotate { quarter_turns: 1 },
            EditOp::Crop {
                rect: Rect::new(4, 6, 12, 20),
                aspect_lock: AspectLock::Free,
            },
        ];
        let r = Recipe::from_ops(&ops, (30, 20));
        let region = RectF::from_rect(r.crop_rect((30, 20)));
        let full = render_region(&big, (30, 20), &r, region, (12, 20));
        let half = render_region(&small, (30, 20), &r, region, (6, 10));
        for y in 0..10 {
            for x in 0..6 {
                assert_eq!(half.pixel(x, y), full.pixel(x * 2, y * 2), "{x},{y}");
            }
        }
    }

    #[test]
    fn dragging_a_corner_with_a_ratio_keeps_it_and_the_far_corner() {
        let canvas = (400, 300);
        let start = RectF::new(100.0, 100.0, 160.0, 90.0);
        let out = drag_frame(
            start,
            Handle::BottomRight,
            (40.0, 0.0),
            Some(16.0 / 9.0),
            canvas,
            0.0,
            16.0,
        );
        assert!((out.w / out.h - 16.0 / 9.0).abs() < 1e-9);
        assert_eq!((out.x, out.y), (100.0, 100.0));
        assert!((out.w - 200.0).abs() < 1e-9);
        // The top left corner drags the other way, keeping the bottom right.
        let out = drag_frame(
            start,
            Handle::TopLeft,
            (-20.0, -50.0),
            None,
            canvas,
            0.0,
            16.0,
        );
        assert_eq!(out, RectF::new(80.0, 50.0, 180.0, 140.0));
        // A side with a ratio grows about the middle of the other axis.
        let out = drag_frame(
            start,
            Handle::Right,
            (32.0, 0.0),
            Some(16.0 / 9.0),
            canvas,
            0.0,
            16.0,
        );
        assert!((out.centre().1 - start.centre().1).abs() < 1e-9);
        assert!((out.w - 192.0).abs() < 1e-9 && (out.h - 108.0).abs() < 1e-9);
    }

    #[test]
    fn a_drag_stops_at_the_edge_and_at_the_minimum() {
        let canvas = (400, 300);
        let start = RectF::new(100.0, 100.0, 100.0, 100.0);
        let out = drag_frame(start, Handle::Right, (500.0, 0.0), None, canvas, 0.0, 16.0);
        assert!((out.x + out.w - 400.0).abs() < 1e-6);
        let out = drag_frame(start, Handle::Right, (-500.0, 0.0), None, canvas, 0.0, 16.0);
        assert!((out.w - 16.0).abs() < 1e-9 && out.x == 100.0);
        // Moving keeps the size and stays on the canvas.
        let out = drag_frame(
            start,
            Handle::Move,
            (1000.0, -1000.0),
            None,
            canvas,
            0.0,
            16.0,
        );
        assert_eq!(out, RectF::new(300.0, 0.0, 100.0, 100.0));
        // With an angle the frame stops before the empty corner.
        let angle = 12.0;
        let start = preset_frame(None, canvas, angle);
        let small = RectF::new(start.x + 40.0, start.y + 40.0, 60.0, 60.0);
        let out = drag_frame(
            small,
            Handle::TopLeft,
            (-500.0, -500.0),
            None,
            canvas,
            angle,
            16.0,
        );
        assert!(is_inside(out, canvas, angle));
        assert!(out.w > 60.0);
    }

    #[test]
    fn presets_are_the_largest_frame_of_their_ratio() {
        let canvas = (400, 300);
        let sq = preset_frame(Some(1.0), canvas, 0.0);
        assert_eq!(sq, RectF::new(50.0, 0.0, 300.0, 300.0));
        let wide = preset_frame(Some(16.0 / 9.0), canvas, 0.0);
        assert_eq!((wide.w, wide.h), (400.0, 225.0));
        let tall = preset_frame(Some(9.0 / 16.0), canvas, 0.0);
        assert!((tall.h - 300.0).abs() < 1e-9 && (tall.w - 168.75).abs() < 1e-9);
        // With an angle: smaller, the ratio kept, inside.
        let tilted = preset_frame(Some(1.0), canvas, 8.0);
        assert!(tilted.w < 300.0 && (tilted.w - tilted.h).abs() < 1e-6);
        assert!(is_inside(tilted, canvas, 8.0));
        assert_eq!(
            lock_ratio(AspectLock::Original, (400, 300)),
            Some(4.0 / 3.0)
        );
        assert_eq!(lock_ratio(AspectLock::Ratio(3, 2), (1, 1)), Some(1.5));
        assert_eq!(lock_ratio(AspectLock::Free, (1, 1)), None);
    }

    #[test]
    fn fitting_shrinks_toward_the_centre() {
        let canvas = (300, 200);
        let r = fit_inside(RectF::new(0.0, 0.0, 300.0, 200.0), canvas, 20.0);
        assert!(is_inside(r, canvas, 20.0));
        assert!((r.w / r.h - 1.5).abs() < 1e-6);
        // Already inside: kept as it is.
        let inside = RectF::new(120.0, 80.0, 40.0, 30.0);
        assert_eq!(fit_inside(inside, canvas, 20.0), inside);
        // Whole pixels after rounding stay inside too.
        let px = r.to_rect(canvas);
        assert!(is_inside(RectF::from_rect(px), canvas, 20.0));
    }

    #[test]
    fn affine_composition() {
        let shift = Affine {
            c: 3.0,
            f: -2.0,
            ..Affine::IDENTITY
        };
        let scale = Affine {
            a: 2.0,
            e: 2.0,
            ..Affine::IDENTITY
        };
        assert_eq!(scale.then(shift).apply(1.0, 1.0), (8.0, -2.0));
        assert_eq!(shift.then(scale).apply(1.0, 1.0), (5.0, 0.0));
    }

    #[test]
    fn handles_by_number() {
        assert_eq!(Handle::from_index(0), Some(Handle::Move));
        assert_eq!(Handle::from_index(8), Some(Handle::BottomRight));
        assert_eq!(Handle::from_index(9), None);
        assert_eq!(Handle::from_index(-1), None);
    }
}
