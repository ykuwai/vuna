//! Where the picture sits in the viewer: fit, fill, and the zoom and pan in between.
//!
//! Everything is a pure function of the picture's size, the viewer's size and the window's scale
//! factor, so the whole of it is tested without a window. Sizes of the picture are in its own
//! pixels (after the EXIF orientation), sizes of the viewer in logical pixels. "100%" means one
//! picture pixel on one physical pixel, so on a 2x display the picture is drawn at half its pixel
//! count in logical pixels.

/// A size in logical pixels or picture pixels.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Size {
    pub w: f32,
    pub h: f32,
}

impl Size {
    pub fn new(w: f32, h: f32) -> Self {
        Size { w, h }
    }

    pub fn of(w: u32, h: u32) -> Self {
        Size::new(w as f32, h as f32)
    }
}

/// A rectangle in logical pixels (the viewer's own coordinates) or in picture pixels.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Rect { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn area(&self) -> f32 {
        self.w * self.h
    }

    /// Whether `other` lies inside this rectangle (a small tolerance for rounding).
    pub fn contains(&self, other: &Rect) -> bool {
        const EPS: f32 = 0.5;
        other.x >= self.x - EPS
            && other.y >= self.y - EPS
            && other.right() <= self.right() + EPS
            && other.bottom() <= self.bottom() + EPS
    }
}

/// How the picture is laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    /// The whole picture, as large as the viewer allows (tiny pictures are enlarged only a
    /// little, see [`TINY_PICTURE`]).
    #[default]
    Fit,
    /// The viewer is filled, the picture is cut off along one side.
    Fill,
    /// The user zoomed: `View::zoom` and `View::center` say where.
    Custom,
}

impl Mode {
    /// The number the window knows the mode by (2 was the 100% mode, which is gone).
    pub fn code(self) -> i32 {
        match self {
            Mode::Fit => 0,
            Mode::Fill => 1,
            Mode::Custom => 3,
        }
    }
}

/// A tiny picture is not stretched past this many physical pixels per picture pixel when it is
/// fitted (a 100 pixel icon stays an icon and is not blown up to the window).
pub const FIT_UPSCALE_MAX: f32 = 2.0;

/// A picture whose longer side has at most this many pixels is tiny (an icon, a sticker). Any
/// larger one is fitted to the viewer ("contain"), however much that enlarges it, so that it
/// looks the same in the play page's player and in full screen.
pub const TINY_PICTURE: f32 = 256.0;

/// The most the viewer magnifies, in physical pixels per picture pixel.
pub const MAX_MAGNIFICATION: f32 = 16.0;

/// Zoom within this fraction of 100% snaps to exactly 100%.
const SNAP: f32 = 0.04;

/// The ratio of one wheel step, and of one key step.
pub const STEP: f32 = 1.25;

/// How far a double click zooms in at least, as a multiple of the whole picture's zoom.
const DOUBLE_CLICK_ZOOM: f32 = 2.0;

/// What the viewer needs to know to place a picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// The picture's size in its own pixels.
    pub image: Size,
    /// The viewer's size in logical pixels.
    pub viewport: Size,
    /// Physical pixels per logical pixel.
    pub scale: f32,
}

impl Frame {
    fn usable(&self) -> bool {
        self.image.w >= 1.0
            && self.image.h >= 1.0
            && self.viewport.w >= 1.0
            && self.viewport.h >= 1.0
            && self.scale > 0.0
    }

    /// The zoom (logical pixels per picture pixel) that is 100%.
    pub fn actual_zoom(&self) -> f32 {
        1.0 / self.scale
    }

    /// The zoom that shows the whole picture, before the cap on enlarging small pictures.
    fn whole_zoom(&self) -> f32 {
        (self.viewport.w / self.image.w).min(self.viewport.h / self.image.h)
    }

    /// The zoom of [`Mode::Fit`].
    pub fn fit_zoom(&self) -> f32 {
        if self.image.w.max(self.image.h) > TINY_PICTURE {
            return self.whole_zoom();
        }
        self.whole_zoom().min(FIT_UPSCALE_MAX / self.scale)
    }

    /// The zoom of [`Mode::Fill`].
    pub fn fill_zoom(&self) -> f32 {
        (self.viewport.w / self.image.w).max(self.viewport.h / self.image.h)
    }

    /// The smallest zoom the user can reach: the whole picture in view.
    pub fn min_zoom(&self) -> f32 {
        self.fit_zoom().min(self.actual_zoom())
    }

    /// The largest zoom the user can reach.
    pub fn max_zoom(&self) -> f32 {
        (MAX_MAGNIFICATION / self.scale).max(self.fit_zoom())
    }
}

/// The view of one picture: a mode, and for [`Mode::Custom`] a zoom and the picture point at the
/// middle of the viewer. The point is in picture pixels, so it stays where it is when the window
/// is resized.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub mode: Mode,
    pub zoom: f32,
    pub center: (f32, f32),
}

impl Default for View {
    fn default() -> Self {
        View {
            mode: Mode::Fit,
            zoom: 1.0,
            center: (0.0, 0.0),
        }
    }
}

impl View {
    /// The zoom in effect (logical pixels per picture pixel).
    pub fn effective_zoom(&self, f: &Frame) -> f32 {
        if !f.usable() {
            return 1.0;
        }
        match self.mode {
            Mode::Fit => f.fit_zoom(),
            Mode::Fill => f.fill_zoom(),
            Mode::Custom => self.zoom.clamp(f.min_zoom(), f.max_zoom()),
        }
    }

    /// The picture point at the middle of the viewer.
    fn center_in(&self, f: &Frame) -> (f32, f32) {
        match self.mode {
            Mode::Custom => self.center,
            _ => (f.image.w / 2.0, f.image.h / 2.0),
        }
    }

    /// Where the picture is drawn, in the viewer's coordinates. Along an axis where the picture
    /// is smaller than the viewer it is centred; where it is larger it never leaves a gap at
    /// either edge.
    pub fn placement(&self, f: &Frame) -> Rect {
        if !f.usable() {
            return Rect::default();
        }
        let z = self.effective_zoom(f);
        let (cx, cy) = self.center_in(f);
        let (w, h) = (f.image.w * z, f.image.h * z);
        Rect::new(
            axis(w, f.viewport.w, f.viewport.w / 2.0 - cx * z),
            axis(h, f.viewport.h, f.viewport.h / 2.0 - cy * z),
            w,
            h,
        )
    }

    /// The part of the picture in view, in picture pixels.
    pub fn visible(&self, f: &Frame) -> Rect {
        let p = self.placement(f);
        let z = self.effective_zoom(f);
        if p.w <= 0.0 || z <= 0.0 {
            return Rect::default();
        }
        let x0 = (-p.x / z).max(0.0);
        let y0 = (-p.y / z).max(0.0);
        let x1 = ((f.viewport.w - p.x) / z).min(f.image.w);
        let y1 = ((f.viewport.h - p.y) / z).min(f.image.h);
        Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    }

    /// Makes the view explicit so that it can be changed: the zoom and the centre of what is
    /// shown now.
    fn pin(&mut self, f: &Frame) {
        if self.mode == Mode::Custom {
            return;
        }
        let z = self.effective_zoom(f);
        let p = self.placement(f);
        let cx = (f.viewport.w / 2.0 - p.x) / z;
        let cy = (f.viewport.h / 2.0 - p.y) / z;
        self.zoom = z;
        self.center = (cx.max(0.5), cy.max(0.5));
        self.mode = Mode::Custom;
    }

    /// Settles a custom view that came to rest at one of the named zooms.
    fn settle(&mut self, f: &Frame) {
        if self.mode != Mode::Custom {
            return;
        }
        let z = self.zoom.clamp(f.min_zoom(), f.max_zoom());
        self.zoom = z;
        if (z - f.fit_zoom()).abs() <= f.fit_zoom() * 0.002 + 1e-6 {
            *self = View::default();
        } else if (z - f.actual_zoom()).abs() <= f.actual_zoom() * SNAP {
            self.zoom = f.actual_zoom();
        }
        self.clamp_center(f);
    }

    /// Keeps the centre where the picture still covers the viewer.
    fn clamp_center(&mut self, f: &Frame) {
        if self.mode != Mode::Custom {
            return;
        }
        let z = self.zoom;
        let clamp = |c: f32, image: f32, view: f32| {
            let half = view / (2.0 * z);
            if half * 2.0 >= image {
                image / 2.0
            } else {
                c.clamp(half, image - half)
            }
        };
        self.center = (
            clamp(self.center.0, f.image.w, f.viewport.w),
            clamp(self.center.1, f.image.h, f.viewport.h),
        );
    }

    /// Zooms by `factor`, keeping the picture point under `anchor` (viewer coordinates) where it
    /// is. The wheel anchors at the pointer, the keys at the middle.
    pub fn zoom_at(&mut self, f: &Frame, factor: f32, anchor: (f32, f32)) {
        if !f.usable() || !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let before = self.placement(f);
        let z0 = self.effective_zoom(f);
        let z1 = (z0 * factor).clamp(f.min_zoom(), f.max_zoom());
        // The picture point under the anchor, in picture pixels.
        let px = (anchor.0 - before.x) / z0;
        let py = (anchor.1 - before.y) / z0;
        // Centre such that the same point stays under the anchor.
        let cx = px + (f.viewport.w / 2.0 - anchor.0) / z1;
        let cy = py + (f.viewport.h / 2.0 - anchor.1) / z1;
        *self = View {
            mode: Mode::Custom,
            zoom: z1,
            center: (cx, cy),
        };
        self.settle(f);
    }

    /// Moves the picture by `dx`, `dy` logical pixels (a drag).
    pub fn pan_by(&mut self, f: &Frame, dx: f32, dy: f32) {
        if !f.usable() || self.mode == Mode::Fit {
            return;
        }
        self.pin(f);
        let z = self.zoom;
        self.center = (self.center.0 - dx / z, self.center.1 - dy / z);
        self.clamp_center(f);
    }

    /// Whether dragging moves the picture: it is larger than the viewer along some axis.
    pub fn can_pan(&self, f: &Frame) -> bool {
        let p = self.placement(f);
        p.w > f.viewport.w + 0.5 || p.h > f.viewport.h + 0.5
    }

    /// A double click: the window filled, or the whole picture again (from fill or from any zoom
    /// the wheel made).
    pub fn toggle_fill(&mut self) {
        let mode = if self.mode == Mode::Fit {
            Mode::Fill
        } else {
            Mode::Fit
        };
        self.set_mode(mode);
    }

    /// A double click on the picture at `anchor` (viewer coordinates): from the whole picture it
    /// zooms in about that point (the point stays under the pointer), to the window filled or to
    /// [`DOUBLE_CLICK_ZOOM`] times the whole picture, whichever is more, so that it also zooms
    /// when the picture's shape is the viewer's. From any other view it goes back to the whole
    /// picture.
    pub fn double_click_at(&mut self, f: &Frame, anchor: (f32, f32)) {
        if self.mode != Mode::Fit || !f.usable() {
            self.set_mode(Mode::Fit);
            return;
        }
        let target = f
            .fill_zoom()
            .max(f.fit_zoom() * DOUBLE_CLICK_ZOOM)
            .min(f.max_zoom());
        self.zoom_at(f, target / f.fit_zoom(), anchor);
    }

    /// Sets a named mode.
    pub fn set_mode(&mut self, mode: Mode) {
        *self = View {
            mode,
            ..View::default()
        };
    }

    /// The zoom as the percentage the user reads: 100 means one picture pixel per physical
    /// pixel.
    pub fn percent(&self, f: &Frame) -> u32 {
        (self.effective_zoom(f) * f.scale * 100.0).round() as u32
    }
}

/// The offset of a picture of length `len` in a viewer of length `view` along one axis, wanting
/// `want`: centred when it is smaller, edge to edge when it is larger.
fn axis(len: f32, view: f32, want: f32) -> f32 {
    if len <= view {
        (view - len) / 2.0
    } else {
        want.clamp(view - len, 0.0)
    }
}

/// How many physical pixels the picture's texture should have along each side, for a viewer of
/// `viewport` logical pixels at `scale`: twice the viewer so that zooming a little stays sharp,
/// never more than `edge` on a side, and never more than `max_pixels` in all. The picture is
/// fitted inside it (it is never enlarged past its own size by the decoder).
pub fn texture_box(viewport: Size, scale: f32, edge: u32, max_pixels: u64) -> (u32, u32) {
    // Rounded up to whole steps, so that a window being dragged larger asks for a new picture
    // once in a while and not at every pixel.
    let up = |v: f32| (f64::from(v * scale * 2.0).max(1.0) / STEP_PIXELS).ceil() * STEP_PIXELS;
    let (w, h) = (up(viewport.w), up(viewport.h));
    // One factor for both sides, so that the box keeps the window's shape.
    let k = (f64::from(edge) / w)
        .min(f64::from(edge) / h)
        .min((max_pixels as f64 / (w * h)).sqrt())
        .min(1.0);
    (
        ((w * k).floor() as u32).clamp(MIN_TEXTURE.min(edge), edge),
        ((h * k).floor() as u32).clamp(MIN_TEXTURE.min(edge), edge),
    )
}

/// The texture box grows in steps of this many pixels.
const STEP_PIXELS: f64 = 512.0;

/// No texture box is smaller than this on a side: a tiny window still gets a usable picture.
const MIN_TEXTURE: u32 = 256;

/// The size of a picture of `image` pixels when fitted inside `bounds`, keeping its aspect and
/// never larger than itself: what the decoder will return for a texture box.
pub fn fitted(image: (u32, u32), bounds: (u32, u32)) -> (u32, u32) {
    let (w, h) = image;
    if w == 0 || h == 0 || (w <= bounds.0 && h <= bounds.1) {
        return image;
    }
    let k = (bounds.0 as f64 / w as f64).min(bounds.1 as f64 / h as f64);
    (
        ((w as f64 * k).round() as u32).clamp(1, bounds.0.max(1)),
        ((h as f64 * k).round() as u32).clamp(1, bounds.1.max(1)),
    )
}

/// How many texture pixels one picture pixel has (1.0 when the texture is the picture itself).
pub fn texture_scale(texture: (u32, u32), source: (u32, u32)) -> f32 {
    if source.0 == 0 {
        return 1.0;
    }
    texture.0 as f32 / source.0 as f32
}

/// The most picture pixels a detail piece holds (a crop at the picture's own resolution).
pub const DETAIL_MAX_PIXELS: f32 = 16.0 * 1024.0 * 1024.0;

/// The piece of the picture to decode at full resolution for the view, in picture pixels, or
/// `None` when the texture is sharp enough (the zoom is less than a quarter above what the
/// texture has) or the piece would be too large. The piece is the visible part with a margin of
/// half the viewer on each side, so a small pan needs no new piece; the margin shrinks until the
/// piece fits `DETAIL_MAX_PIXELS`, down to nothing.
pub fn detail_piece(view: &View, f: &Frame, texture: (u32, u32)) -> Option<Rect> {
    if !f.usable() {
        return None;
    }
    let source = (f.image.w as u32, f.image.h as u32);
    let have = texture_scale(texture, source).min(1.0);
    if have >= 1.0 {
        return None;
    }
    let z = view.effective_zoom(f);
    // Texture pixels per physical pixel is `have / (z * scale)`: sharp enough above 0.8.
    if have >= z * f.scale * 0.8 {
        return None;
    }
    let seen = view.visible(f);
    if seen.w <= 0.0 || seen.h <= 0.0 {
        return None;
    }
    let mut margin = 0.5_f32;
    loop {
        let (mx, my) = (seen.w * margin, seen.h * margin);
        let x0 = (seen.x - mx).max(0.0).floor();
        let y0 = (seen.y - my).max(0.0).floor();
        let x1 = (seen.right() + mx).min(f.image.w).ceil();
        let y1 = (seen.bottom() + my).min(f.image.h).ceil();
        let piece = Rect::new(x0, y0, x1 - x0, y1 - y0);
        if piece.area() <= DETAIL_MAX_PIXELS {
            return Some(piece);
        }
        if margin <= 0.0 {
            return None;
        }
        margin = if margin > 0.1 { margin - 0.1 } else { 0.0 };
    }
}

/// Which way the user was going through the folder, for what to read ahead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Direction {
    #[default]
    Forward,
    Backward,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(image: (u32, u32), viewport: (f32, f32), scale: f32) -> Frame {
        Frame {
            image: Size::of(image.0, image.1),
            viewport: Size::new(viewport.0, viewport.1),
            scale,
        }
    }

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.05
    }

    #[test]
    fn fit_shows_the_whole_picture_centred() {
        let f = frame((4000, 3000), (1000.0, 800.0), 1.0);
        let p = View::default().placement(&f);
        // 4:3 in a 5:4 viewer: limited by the width.
        assert!(approx(p.w, 1000.0) && approx(p.h, 750.0));
        assert!(approx(p.x, 0.0) && approx(p.y, 25.0));
        // A panorama has bars above and below.
        let f = frame((6000, 1000), (1000.0, 800.0), 1.0);
        let p = View::default().placement(&f);
        assert!(approx(p.w, 1000.0) && approx(p.h, 166.67));
        assert!(approx(p.y, (800.0 - p.h) / 2.0));
    }

    #[test]
    fn a_picture_of_a_few_hundred_pixels_is_fitted_to_the_viewer() {
        // Like the 640 px photo of a phone's chat: as large as the player, at any scale.
        for scale in [1.0, 2.0] {
            let f = frame((640, 640), (1000.0, 800.0), scale);
            let p = View::default().placement(&f);
            assert!(approx(p.h, 800.0), "contain at {scale}x, got {}", p.h);
        }
        let stage = frame((1080, 1080), (752.0, 423.0), 2.0);
        let full = frame((1080, 1080), (1728.0, 1117.0), 2.0);
        assert!(approx(View::default().placement(&stage).h, 423.0));
        assert!(approx(View::default().placement(&full).h, 1117.0));
    }

    #[test]
    fn a_small_picture_is_enlarged_only_a_little_when_fitted() {
        let f = frame((100, 100), (1000.0, 800.0), 1.0);
        let p = View::default().placement(&f);
        assert!(approx(p.w, 200.0), "2x at most, got {}", p.w);
        // On a 2x display the cap is two physical pixels per pixel, so 1 logical.
        let f = frame((100, 100), (1000.0, 800.0), 2.0);
        assert!(approx(View::default().placement(&f).w, 100.0));
    }

    #[test]
    fn a_zoom_to_100_percent_is_one_pixel_per_physical_pixel() {
        let f = frame((4000, 3000), (1000.0, 800.0), 2.0);
        let mut v = View::default();
        let seen = v.placement(&f);
        let anchor = (seen.x + seen.w / 2.0, seen.y + seen.h / 2.0);
        v.zoom_at(&f, f.actual_zoom() / f.fit_zoom(), anchor);
        let p = v.placement(&f);
        assert!(approx(p.w, 2000.0) && approx(p.h, 1500.0));
        assert_eq!(v.percent(&f), 100);
        // Centred on the picture's middle.
        assert!(approx(p.x, -500.0) && approx(p.y, -350.0));
    }

    #[test]
    fn fill_covers_the_viewer() {
        let f = frame((4000, 3000), (1000.0, 800.0), 1.0);
        let mut v = View::default();
        v.set_mode(Mode::Fill);
        let p = v.placement(&f);
        assert!(p.w >= 1000.0 - 0.1 && p.h >= 800.0 - 0.1);
        assert!(approx(p.h, 800.0));
    }

    #[test]
    fn the_wheel_zooms_at_the_pointer() {
        let f = frame((4000, 3000), (1000.0, 750.0), 1.0);
        let mut v = View::default();
        // The picture point under (700, 200) before and after must be the same.
        let anchor = (700.0, 200.0);
        let before = v.placement(&f);
        let z0 = v.effective_zoom(&f);
        let point = ((anchor.0 - before.x) / z0, (anchor.1 - before.y) / z0);
        v.zoom_at(&f, 4.0, anchor);
        assert_eq!(v.mode, Mode::Custom);
        let after = v.placement(&f);
        let z1 = v.effective_zoom(&f);
        assert!(approx(z1, z0 * 4.0));
        let again = ((anchor.0 - after.x) / z1, (anchor.1 - after.y) / z1);
        assert!(
            approx(again.0, point.0) && approx(again.1, point.1),
            "{again:?} {point:?}"
        );
    }

    #[test]
    fn zooming_out_stops_at_fit_and_returns_to_it() {
        let f = frame((4000, 3000), (1000.0, 750.0), 1.0);
        let mut v = View::default();
        v.zoom_at(&f, 3.0, (500.0, 375.0));
        assert_eq!(v.mode, Mode::Custom);
        v.zoom_at(&f, 0.01, (200.0, 100.0));
        assert_eq!(v.mode, Mode::Fit);
        assert_eq!(v, View::default());
        // Out at fit does nothing.
        v.zoom_at(&f, 0.5, (0.0, 0.0));
        assert_eq!(v.mode, Mode::Fit);
    }

    #[test]
    fn zoom_is_limited_and_snaps_to_100_percent() {
        let f = frame((4000, 3000), (1000.0, 750.0), 1.0);
        let mut v = View::default();
        v.zoom_at(&f, 1000.0, (500.0, 375.0));
        assert!(approx(v.effective_zoom(&f), MAX_MAGNIFICATION));
        // From fit (0.25) to just under 100%.
        let mut v = View::default();
        v.zoom_at(&f, 3.9, (500.0, 375.0));
        assert_eq!(v.percent(&f), 100, "snapped");
        assert_eq!(v.zoom, f.actual_zoom());
    }

    #[test]
    fn a_zoomed_picture_never_leaves_a_gap_at_the_edges() {
        let f = frame((4000, 3000), (1000.0, 750.0), 1.0);
        let mut v = View::default();
        // Zoom at the top left corner, then try to pan far past it.
        v.zoom_at(&f, 8.0, (0.0, 0.0));
        v.pan_by(&f, 100000.0, 100000.0);
        let p = v.placement(&f);
        assert!(p.x <= 0.0 && p.y <= 0.0);
        assert!(approx(p.x, 0.0) && approx(p.y, 0.0));
        v.pan_by(&f, -100000.0, -100000.0);
        let p = v.placement(&f);
        assert!(
            approx(p.right(), 1000.0) && approx(p.bottom(), 750.0),
            "{p:?}"
        );
        // The visible part is always inside the picture.
        let seen = v.visible(&f);
        assert!(Rect::new(0.0, 0.0, 4000.0, 3000.0).contains(&seen));
    }

    #[test]
    fn pan_does_nothing_when_the_picture_fits() {
        let f = frame((4000, 3000), (1000.0, 750.0), 1.0);
        let mut v = View::default();
        v.pan_by(&f, 50.0, 50.0);
        assert_eq!(v, View::default());
        assert!(!v.can_pan(&f));
        v.zoom_at(&f, 2.0, (500.0, 375.0));
        assert!(v.can_pan(&f));
    }

    #[test]
    fn a_picture_narrow_in_the_viewer_is_centred_along_that_axis_when_zoomed() {
        // A tall picture zoomed so that it is taller than the viewer but still narrower.
        let f = frame((1000, 6000), (1000.0, 800.0), 1.0);
        let mut v = View::default();
        v.zoom_at(&f, 2.0, (500.0, 400.0));
        let p = v.placement(&f);
        assert!(p.w < 1000.0 && p.h > 800.0);
        assert!(approx(p.x, (1000.0 - p.w) / 2.0));
    }

    #[test]
    fn a_double_click_toggles_between_fit_and_fill() {
        let mut v = View::default();
        v.toggle_fill();
        assert_eq!(v.mode, Mode::Fill);
        v.toggle_fill();
        assert_eq!(v, View::default());
        // From a zoom the wheel made, it goes back to the whole picture.
        let f = frame((4000, 3000), (1000.0, 750.0), 1.0);
        v.zoom_at(&f, 3.0, (500.0, 375.0));
        assert_eq!(v.mode, Mode::Custom);
        v.toggle_fill();
        assert_eq!(v, View::default());
    }

    #[test]
    fn a_double_click_zooms_in_about_the_point_and_a_second_one_goes_back() {
        let f = frame((4000, 3000), (1000.0, 750.0), 1.0);
        let mut v = View::default();
        let anchor = (850.0, 200.0);
        let before = v.placement(&f);
        let z0 = v.effective_zoom(&f);
        let point = ((anchor.0 - before.x) / z0, (anchor.1 - before.y) / z0);
        v.double_click_at(&f, anchor);
        assert_eq!(v.mode, Mode::Custom);
        let z1 = v.effective_zoom(&f);
        assert!(z1 >= z0 * DOUBLE_CLICK_ZOOM - 1e-4);
        // The picture point that was under the pointer still is, as far as the edges allow.
        let after = v.placement(&f);
        let again = ((anchor.0 - after.x) / z1, (anchor.1 - after.y) / z1);
        assert!(approx(again.0, point.0) && approx(again.1, point.1));
        v.double_click_at(&f, anchor);
        assert_eq!(v, View::default());
    }

    #[test]
    fn a_double_click_zooms_a_picture_of_the_viewers_own_shape_too() {
        // Fill is the same as fit here, so the zoom is the fixed one.
        let f = frame((4000, 3000), (1000.0, 750.0), 1.0);
        assert!(approx(f.fill_zoom(), f.fit_zoom()));
        let mut v = View::default();
        v.double_click_at(&f, (500.0, 375.0));
        assert!(approx(
            v.effective_zoom(&f),
            f.fit_zoom() * DOUBLE_CLICK_ZOOM
        ));
        // From the filled window it goes back to the whole picture.
        let mut v = View::default();
        v.set_mode(Mode::Fill);
        v.double_click_at(&f, (10.0, 10.0));
        assert_eq!(v, View::default());
    }

    #[test]
    fn a_double_click_on_a_picture_that_cannot_be_laid_out_does_nothing_odd() {
        let f = frame((0, 0), (0.0, 0.0), 1.0);
        let mut v = View::default();
        v.double_click_at(&f, (5.0, 5.0));
        assert_eq!(v, View::default());
    }

    #[test]
    fn the_centre_survives_a_resize() {
        let f = frame((4000, 3000), (1000.0, 750.0), 1.0);
        let mut v = View::default();
        v.zoom_at(&f, 8.0, (900.0, 100.0));
        let seen = v.visible(&f);
        let middle = (seen.x + seen.w / 2.0, seen.y + seen.h / 2.0);
        let bigger = frame((4000, 3000), (1600.0, 1200.0), 1.0);
        let seen2 = v.visible(&bigger);
        let middle2 = (seen2.x + seen2.w / 2.0, seen2.y + seen2.h / 2.0);
        assert!((middle.0 - middle2.0).abs() < 3.0 && (middle.1 - middle2.1).abs() < 3.0);
    }

    #[test]
    fn a_degenerate_frame_does_not_panic() {
        let f = frame((0, 0), (0.0, 0.0), 1.0);
        let mut v = View::default();
        assert_eq!(v.placement(&f), Rect::default());
        v.zoom_at(&f, 2.0, (0.0, 0.0));
        v.pan_by(&f, 1.0, 1.0);
        v.toggle_fill();
        assert_eq!(v.visible(&f), Rect::default());
        let nan = frame((10, 10), (100.0, 100.0), 1.0);
        let mut v = View::default();
        v.zoom_at(&nan, f32::NAN, (0.0, 0.0));
        assert_eq!(v, View::default());
    }

    #[test]
    fn the_texture_box_follows_the_window_within_the_limits() {
        // A 1080p window at 1x: twice the window, in whole steps.
        assert_eq!(
            texture_box(Size::new(1920.0, 1080.0), 1.0, 8192, 40_000_000),
            (4096, 2560)
        );
        // A window a few pixels larger asks for the same picture.
        assert_eq!(
            texture_box(Size::new(1930.0, 1085.0), 1.0, 8192, 40_000_000),
            (4096, 2560)
        );
        // A huge window is held at the edge limit.
        let (w, h) = texture_box(Size::new(7000.0, 4000.0), 1.0, 8192, 100_000_000);
        assert!(w <= 8192 && h <= 8192);
        // And at the pixel budget, keeping the aspect.
        let (w, h) = texture_box(Size::new(3840.0, 2160.0), 2.0, 8192, 24_000_000);
        assert!(u64::from(w) * u64::from(h) <= 24_000_000);
        // The shape of the window is kept, within the steps it grew in.
        assert!(((w as f32 / h as f32) - 16.0 / 9.0).abs() < 0.25);
        // A tiny window still gets a usable texture.
        let (w, h) = texture_box(Size::new(10.0, 10.0), 1.0, 8192, 24_000_000);
        assert!(w >= 256 && h >= 256);
    }

    #[test]
    fn the_12000_pixel_picture_never_gets_a_texture_over_the_limit() {
        let (bw, bh) = texture_box(Size::new(5000.0, 3000.0), 2.0, 8192, 24_000_000);
        let (w, h) = fitted((12000, 8000), (bw, bh));
        assert!(w <= 8192 && h <= 8192);
        assert!(u64::from(w) * u64::from(h) <= 24_000_000);
        // Aspect kept (within a pixel).
        assert!(((w as f32 / h as f32) - 1.5).abs() < 0.01);
    }

    #[test]
    fn fitted_never_enlarges() {
        assert_eq!(fitted((800, 600), (4000, 4000)), (800, 600));
        assert_eq!(fitted((8000, 4000), (2000, 2000)), (2000, 1000));
        assert_eq!(fitted((0, 0), (10, 10)), (0, 0));
    }

    #[test]
    fn detail_is_asked_for_only_when_the_texture_is_too_coarse() {
        // 12000x8000 with a 3840x2560 texture (0.32 texture pixels per picture pixel).
        let f = frame((12000, 8000), (1920.0, 1080.0), 1.0);
        let tex = (3840, 2560);
        let fit = View::default();
        assert_eq!(detail_piece(&fit, &f, tex), None, "fit is sharp");
        let mut v = View::default();
        v.zoom_at(&f, f.actual_zoom() / f.fit_zoom(), (960.0, 540.0));
        let piece = detail_piece(&v, &f, tex).expect("100% needs detail");
        // It covers what is visible, within the picture, and is not larger than the limit.
        let seen = v.visible(&f);
        assert!(piece.contains(&seen));
        assert!(Rect::new(0.0, 0.0, 12000.0, 8000.0).contains(&piece));
        assert!(piece.area() <= DETAIL_MAX_PIXELS);
        // A picture the texture holds completely never needs it.
        let small = frame((3000, 2000), (1920.0, 1080.0), 1.0);
        let mut v = View::default();
        v.zoom_at(
            &small,
            small.actual_zoom() / small.fit_zoom(),
            (960.0, 540.0),
        );
        assert_eq!(detail_piece(&v, &small, (3000, 2000)), None);
    }

    #[test]
    fn detail_gives_up_when_even_the_visible_part_is_too_large() {
        let f = frame((60000, 40000), (1920.0, 1080.0), 1.0);
        let mut v = View::default();
        v.zoom_at(&f, 2.0, (960.0, 540.0));
        // Visible part is about 40000 pixels wide: far above the limit.
        assert_eq!(detail_piece(&v, &f, (3840, 2560)), None);
    }

    #[test]
    fn percent_reads_in_physical_pixels() {
        let f = frame((4000, 3000), (1000.0, 750.0), 2.0);
        // 0.25 logical pixels per picture pixel is half a physical pixel on a 2x display.
        assert_eq!(View::default().percent(&f), 50);
    }
}
