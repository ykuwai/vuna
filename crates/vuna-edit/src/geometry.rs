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
mod tests;
