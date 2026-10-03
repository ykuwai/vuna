//! The pure pixel functions behind the edit operations. Each takes an image and gives a new one;
//! none keeps state.

use crate::geometry::{Recipe, RectF, render_region};
use crate::ops::{EditOp, Rect};
use crate::pixels::RgbaImage;
use vuna_image::{Orientation, apply_orientation};

/// The edited picture at full resolution: `ops` folded into a [`Recipe`], its geometry rendered,
/// then its adjustments applied.
pub fn apply_ops(image: RgbaImage, ops: &[EditOp]) -> RgbaImage {
    let recipe = Recipe::from_ops(ops, image.size());
    let mut out = render_full(&image, &recipe);
    recipe.adjust.apply(&mut out);
    out
}

/// The geometry of `recipe` on `image` (upright, full resolution), without the adjustments. The
/// picture itself when the geometry changes nothing.
pub fn render_full(image: &RgbaImage, recipe: &Recipe) -> RgbaImage {
    if recipe.geometry_is_identity() {
        return image.clone();
    }
    let r = recipe.crop_rect(image.size());
    render_region(
        image,
        image.size(),
        recipe,
        RectF::from_rect(r),
        (r.width, r.height),
    )
}

fn reoriented(image: RgbaImage, orientation: Orientation) -> RgbaImage {
    let (rgba, width, height) =
        apply_orientation(image.rgba, image.width, image.height, orientation);
    RgbaImage {
        width,
        height,
        rgba,
    }
}

/// Rotates clockwise by `quarter_turns` quarter turns (counted modulo 4, so `-1` turns left).
pub fn rotate_quarter_turns(image: RgbaImage, quarter_turns: i8) -> RgbaImage {
    match quarter_turns.rem_euclid(4) {
        1 => reoriented(image, Orientation::Rotate90),
        2 => reoriented(image, Orientation::Rotate180),
        3 => reoriented(image, Orientation::Rotate270),
        _ => image,
    }
}

pub fn flip(image: RgbaImage, horizontal: bool, vertical: bool) -> RgbaImage {
    match (horizontal, vertical) {
        (false, false) => image,
        (true, false) => reoriented(image, Orientation::MirrorHorizontal),
        (false, true) => reoriented(image, Orientation::MirrorVertical),
        (true, true) => reoriented(image, Orientation::Rotate180),
    }
}

/// Copies the part of the picture inside `rect`, which is clamped to the picture first (so the
/// result is never empty).
pub fn crop(image: &RgbaImage, rect: Rect) -> RgbaImage {
    let r = rect.clamped(image.width, image.height);
    let stride = image.width as usize * 4;
    let row_len = r.width as usize * 4;
    let mut rgba = Vec::with_capacity(row_len * r.height as usize);
    for y in r.y..r.y + r.height {
        let start = y as usize * stride + r.x as usize * 4;
        rgba.extend_from_slice(&image.rgba[start..start + row_len]);
    }
    RgbaImage {
        width: r.width,
        height: r.height,
        rgba,
    }
}

/// The largest axis aligned rectangle that fits inside a `w` x `h` picture rotated by `degrees`
/// (any angle, either direction), as floats `(width, height)` in the frame of the rotated
/// picture. This is the usual closed form: when the short side is at most `2 sin cos` of the long
/// side the rectangle touches the rotated picture on two sides only, otherwise on all four.
pub fn inner_rect(w: f64, h: f64, degrees: f64) -> (f64, f64) {
    if w <= 0.0 || h <= 0.0 {
        return (0.0, 0.0);
    }
    let a = degrees.to_radians();
    let (sin, cos) = (a.sin().abs(), a.cos().abs());
    let width_is_longer = w >= h;
    let (long, short) = if width_is_longer { (w, h) } else { (h, w) };
    if short <= 2.0 * sin * cos * long || (sin - cos).abs() < 1e-10 {
        let x = 0.5 * short;
        if width_is_longer {
            (x / sin, x / cos)
        } else {
            (x / cos, x / sin)
        }
    } else {
        let cos2 = cos * cos - sin * sin;
        ((w * cos - h * sin) / cos2, (h * cos - w * sin) / cos2)
    }
}

/// The pixel size [`straighten`] gives for a `w` x `h` picture.
pub fn inner_size(w: u32, h: u32, degrees: f32) -> (u32, u32) {
    if !degrees.is_finite() || degrees.abs() < 1e-4 {
        return (w, h);
    }
    let (fw, fh) = inner_rect(f64::from(w), f64::from(h), f64::from(degrees));
    let fit = |v: f64, max: u32| ((v + 1e-4).floor().max(1.0) as u32).min(max);
    (fit(fw, w), fit(fh, h))
}

/// Rotates by `degrees` (clockwise when positive) around the centre and keeps the largest
/// axis aligned rectangle that has no empty corners, so there is no transparent border and no
/// fill colour to choose. Pixels are bilinear samples with alpha weighting. The output is
/// smaller than the input by [`inner_size`].
pub fn straighten(image: &RgbaImage, degrees: f32) -> RgbaImage {
    let (ow, oh) = inner_size(image.width, image.height, degrees);
    if !degrees.is_finite() || degrees.abs() < 1e-4 {
        return image.clone();
    }
    let theta = f64::from(degrees).to_radians();
    let (sin, cos) = theta.sin_cos();
    let (cx, cy) = (f64::from(image.width) / 2.0, f64::from(image.height) / 2.0);
    let mut rgba = Vec::with_capacity(ow as usize * oh as usize * 4);
    for j in 0..oh {
        let v = f64::from(j) + 0.5 - f64::from(oh) / 2.0;
        for i in 0..ow {
            let u = f64::from(i) + 0.5 - f64::from(ow) / 2.0;
            // The inverse of a clockwise turn (y points down).
            let sx = cx + u * cos + v * sin;
            let sy = cy - u * sin + v * cos;
            rgba.extend_from_slice(&bilinear(image, sx, sy));
        }
    }
    RgbaImage {
        width: ow,
        height: oh,
        rgba,
    }
}

/// A sample at continuous coordinates where pixel `i` covers `i..i+1` (its centre is `i + 0.5`).
/// Colour is weighted by alpha so a transparent pixel does not bleed its colour in.
fn bilinear(image: &RgbaImage, x: f64, y: f64) -> [u8; 4] {
    let gx = x - 0.5;
    let gy = y - 0.5;
    let (x0, y0) = (gx.floor(), gy.floor());
    let (tx, ty) = (gx - x0, gy - y0);
    let clamp = |v: f64, max: u32| (v.max(0.0) as u32).min(max - 1);
    let xs = [clamp(x0, image.width), clamp(x0 + 1.0, image.width)];
    let ys = [clamp(y0, image.height), clamp(y0 + 1.0, image.height)];
    let weights = [
        (1.0 - tx) * (1.0 - ty),
        tx * (1.0 - ty),
        (1.0 - tx) * ty,
        tx * ty,
    ];
    let taps = [
        (xs[0], ys[0]),
        (xs[1], ys[0]),
        (xs[0], ys[1]),
        (xs[1], ys[1]),
    ];
    let mut color = [0.0f64; 3];
    let mut alpha = 0.0f64;
    for ((px, py), w) in taps.into_iter().zip(weights) {
        let p = image.pixel(px, py);
        let a = f64::from(p[3]) * w;
        alpha += a;
        for c in 0..3 {
            color[c] += f64::from(p[c]) * a;
        }
    }
    if alpha <= 0.0 {
        return [0, 0, 0, 0];
    }
    let q = |v: f64| v.round().clamp(0.0, 255.0) as u8;
    [
        q(color[0] / alpha),
        q(color[1] / alpha),
        q(color[2] / alpha),
        q(alpha),
    ]
}

/// Shrinks the picture to fit inside `max_width` x `max_height`, keeping the aspect ratio, by
/// averaging the source area under each output pixel. A picture already inside is returned
/// as it is (never enlarged).
pub fn downscale_to_fit(image: RgbaImage, max_width: u32, max_height: u32) -> RgbaImage {
    let (w, h) = (image.width, image.height);
    if max_width == 0 || max_height == 0 || (w <= max_width && h <= max_height) {
        return image;
    }
    let scale = (f64::from(max_width) / f64::from(w)).min(f64::from(max_height) / f64::from(h));
    let ow = ((f64::from(w) * scale).round() as u32).clamp(1, max_width);
    let oh = ((f64::from(h) * scale).round() as u32).clamp(1, max_height);
    let (sw, sh) = (w as usize, h as usize);
    let (kx, ky) = (f64::from(w) / f64::from(ow), f64::from(h) / f64::from(oh));

    // Coverage of a source index by the output cell `o` of `k` source pixels per cell.
    let cell = |o: u32, k: f64, n: usize| {
        let (a, b) = (f64::from(o) * k, f64::from(o + 1) * k);
        let first = a.floor() as usize;
        let last = (b.ceil() as usize).min(n);
        (first..last).map(move |i| {
            let cover = (b.min((i + 1) as f64) - a.max(i as f64)).max(0.0);
            (i, cover / k)
        })
    };

    let mut out = Vec::with_capacity(ow as usize * oh as usize * 4);
    // Per output row: premultiplied sums of the source rows under it, then the columns.
    let mut acc = vec![0.0f64; sw * 4];
    for oy in 0..oh {
        acc.fill(0.0);
        for (sy, wy) in cell(oy, ky, sh) {
            let row = &image.rgba[sy * sw * 4..(sy + 1) * sw * 4];
            for (a, px) in acc
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(row.as_chunks::<4>().0.iter())
            {
                let alpha = f64::from(px[3]) * wy;
                a[0] += f64::from(px[0]) * alpha;
                a[1] += f64::from(px[1]) * alpha;
                a[2] += f64::from(px[2]) * alpha;
                a[3] += alpha;
            }
        }
        for ox in 0..ow {
            let mut sum = [0.0f64; 4];
            for (sx, wx) in cell(ox, kx, sw) {
                for c in 0..4 {
                    sum[c] += acc[sx * 4 + c] * wx;
                }
            }
            if sum[3] <= 0.0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                let q = |v: f64| v.round().clamp(0.0, 255.0) as u8;
                out.extend_from_slice(&[
                    q(sum[0] / sum[3]),
                    q(sum[1] / sum[3]),
                    q(sum[2] / sum[3]),
                    q(sum[3]),
                ]);
            }
        }
    }
    RgbaImage {
        width: ow,
        height: oh,
        rgba: out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture whose pixel (x, y) is [x, y, 7, 255], so every position is identifiable.
    fn coords(w: u32, h: u32) -> RgbaImage {
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[x as u8, y as u8, 7, 255]);
            }
        }
        RgbaImage::new(w, h, rgba).unwrap()
    }

    #[test]
    fn rotations_move_pixels_clockwise() {
        let img = coords(3, 2);
        let r = rotate_quarter_turns(img.clone(), 1);
        assert_eq!(r.size(), (2, 3));
        // The top left pixel goes to the top right, the top right to the bottom right.
        assert_eq!(r.pixel(1, 0), [0, 0, 7, 255]);
        assert_eq!(r.pixel(1, 2), [2, 0, 7, 255]);
        let r2 = rotate_quarter_turns(img.clone(), 2);
        assert_eq!(r2.size(), (3, 2));
        assert_eq!(r2.pixel(2, 1), [0, 0, 7, 255]);
        let r3 = rotate_quarter_turns(img.clone(), 3);
        assert_eq!(r3.pixel(0, 2), [0, 0, 7, 255]);
        assert_eq!(rotate_quarter_turns(img.clone(), 4), img);
        assert_eq!(rotate_quarter_turns(img.clone(), -1), r3);
        assert_eq!(rotate_quarter_turns(img.clone(), 5), r);
        // Four turns of one are the identity.
        let mut x = img.clone();
        for _ in 0..4 {
            x = rotate_quarter_turns(x, 1);
        }
        assert_eq!(x, img);
    }

    #[test]
    fn flips() {
        let img = coords(3, 2);
        let h = flip(img.clone(), true, false);
        assert_eq!(h.pixel(0, 0), [2, 0, 7, 255]);
        let v = flip(img.clone(), false, true);
        assert_eq!(v.pixel(0, 0), [0, 1, 7, 255]);
        let both = flip(img.clone(), true, true);
        assert_eq!(both, rotate_quarter_turns(img.clone(), 2));
        assert_eq!(flip(img.clone(), false, false), img);
        assert_eq!(flip(flip(img.clone(), true, false), true, false), img);
    }

    #[test]
    fn crop_with_clamping() {
        let img = coords(10, 8);
        let c = crop(&img, Rect::new(2, 3, 4, 2));
        assert_eq!(c.size(), (4, 2));
        assert_eq!(c.pixel(0, 0), [2, 3, 7, 255]);
        assert_eq!(c.pixel(3, 1), [5, 4, 7, 255]);
        // Past the edge: cut to what is inside.
        let c = crop(&img, Rect::new(8, 6, 10, 10));
        assert_eq!(c.size(), (2, 2));
        assert_eq!(c.pixel(0, 0), [8, 6, 7, 255]);
        // Fully outside: one pixel at the corner. Zero size: one pixel.
        assert_eq!(crop(&img, Rect::new(50, 50, 3, 3)).size(), (1, 1));
        assert_eq!(crop(&img, Rect::new(1, 1, 0, 0)).size(), (1, 1));
    }

    #[test]
    fn inner_rect_known_values() {
        // A square turned 45 degrees: the inscribed square has side 100 / sqrt 2.
        let (w, h) = inner_rect(100.0, 100.0, 45.0);
        assert!((w - 70.7107).abs() < 1e-3 && (h - 70.7107).abs() < 1e-3);
        // No turn, or a half turn: the whole picture.
        let (w, h) = inner_rect(200.0, 100.0, 0.0);
        assert!((w - 200.0).abs() < 1e-9 && (h - 100.0).abs() < 1e-9);
        let (w, h) = inner_rect(200.0, 100.0, 180.0);
        assert!((w - 200.0).abs() < 1e-6 && (h - 100.0).abs() < 1e-6);
        // A quarter turn swaps the frame.
        let (w, h) = inner_rect(200.0, 100.0, 90.0);
        assert!((w - 100.0).abs() < 1e-6 && (h - 200.0).abs() < 1e-6);
        // Direction does not matter.
        assert_eq!(
            inner_rect(200.0, 100.0, 7.0),
            inner_rect(200.0, 100.0, -7.0)
        );
        // 200x100 turned 10 degrees: all four corners of the result lie inside the picture.
        let (rw, rh) = inner_rect(200.0, 100.0, 10.0);
        assert!(rw < 200.0 && rh < 100.0 && rw > 150.0 && rh > 40.0);
    }

    /// The four corners of the straightened rectangle, mapped back, stay inside the source.
    #[test]
    fn inner_rect_corners_stay_inside_the_picture() {
        for &(w, h) in &[
            (200.0f64, 100.0f64),
            (100.0, 200.0),
            (300.0, 300.0),
            (640.0, 90.0),
        ] {
            for deg in [
                -45.0f64, -20.0, -3.0, 0.5, 3.0, 12.5, 30.0, 44.9, 45.0, 60.0, 89.0,
            ] {
                let (rw, rh) = inner_rect(w, h, deg);
                let t = deg.to_radians();
                let (s, c) = t.sin_cos();
                for (u, v) in [(-rw, -rh), (rw, -rh), (-rw, rh), (rw, rh)] {
                    let (u, v) = (u / 2.0, v / 2.0);
                    let x = u * c + v * s;
                    let y = -u * s + v * c;
                    assert!(x.abs() <= w / 2.0 + 1e-6, "{w}x{h} {deg}: x {x}");
                    assert!(y.abs() <= h / 2.0 + 1e-6, "{w}x{h} {deg}: y {y}");
                }
            }
        }
    }

    #[test]
    fn straighten_identity_and_size() {
        let img = coords(50, 40);
        assert_eq!(straighten(&img, 0.0), img);
        assert_eq!(straighten(&img, f32::NAN), img);
        let s = straighten(&img, 5.0);
        assert_eq!((s.width, s.height), inner_size(50, 40, 5.0));
        assert!(s.width < 50 && s.height < 40);
        assert_eq!(s.rgba.len(), (s.width * s.height * 4) as usize);
    }

    #[test]
    fn straighten_keeps_the_centre_and_has_no_empty_corners() {
        // A flat grey picture stays flat and opaque everywhere, so no corner was sampled from
        // outside the picture.
        let img = RgbaImage::new(120, 80, [90u8, 120, 150, 255].repeat(120 * 80)).unwrap();
        for deg in [-30.0f32, -4.0, 8.0, 25.0, 45.0] {
            let s = straighten(&img, deg);
            assert!(
                s.rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| *p == [90, 120, 150, 255]),
                "{deg}"
            );
        }
        // The centre pixel comes from the centre of the source.
        let img = coords(101, 101);
        let s = straighten(&img, 17.0);
        let p = s.pixel(s.width / 2, s.height / 2);
        assert!((i32::from(p[0]) - 50).abs() <= 1 && (i32::from(p[1]) - 50).abs() <= 1);
    }

    #[test]
    fn straighten_positive_angle_turns_clockwise() {
        // A white dot to the right of the centre moves down when turned clockwise.
        let mut img = RgbaImage::new(201, 201, [0u8, 0, 0, 255].repeat(201 * 201)).unwrap();
        for dy in 0..3u32 {
            for dx in 0..3u32 {
                let i = (((100 - 1 + dy) * 201 + 130 - 1 + dx) * 4) as usize;
                img.rgba[i..i + 3].copy_from_slice(&[255, 255, 255]);
            }
        }
        let s = straighten(&img, 10.0);
        let (cx, cy) = (f64::from(s.width) / 2.0, f64::from(s.height) / 2.0);
        // Where the dot (30 px right of the centre) lands: 30 cos 10, 30 sin 10 from the centre.
        let (ex, ey) = (
            cx + 30.0 * 10f64.to_radians().cos(),
            cy + 30.0 * 10f64.to_radians().sin(),
        );
        let mut best = (0.0f64, 0.0f64, 0u32);
        for y in 0..s.height {
            for x in 0..s.width {
                let v = u32::from(s.pixel(x, y)[0]);
                if v > best.2 {
                    best = (f64::from(x) + 0.5, f64::from(y) + 0.5, v);
                }
            }
        }
        assert!(best.2 > 100, "dot not found");
        assert!(
            (best.0 - ex).abs() < 2.0 && (best.1 - ey).abs() < 2.0,
            "{best:?} vs {ex},{ey}"
        );
        assert!(best.1 > cy, "must have moved down");
    }

    #[test]
    fn straighten_does_not_bleed_transparent_colour() {
        let mut rgba = Vec::new();
        for x in 0..40 {
            rgba.extend_from_slice(&if x < 20 {
                [10, 20, 30, 255]
            } else {
                [255, 0, 0, 0]
            });
        }
        let img = RgbaImage::new(40, 40, rgba.repeat(40)).unwrap();
        let s = straighten(&img, 2.0);
        // Every visible pixel keeps the opaque colour, only alpha varies.
        assert!(
            s.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] > 0)
                .all(|p| p[..3] == [10, 20, 30])
        );
    }

    #[test]
    fn downscale_averages_and_never_enlarges() {
        let img = coords(8, 8);
        let same = downscale_to_fit(img.clone(), 100, 100);
        assert_eq!(same, img);
        let half = downscale_to_fit(img.clone(), 4, 4);
        assert_eq!(half.size(), (4, 4));
        // Output (0,0) is the mean of the 2x2 block at the origin: x in {0,1}, y in {0,1}.
        let p = half.pixel(0, 0);
        assert!(p[0] <= 1 && p[1] <= 1 && p[2] == 7 && p[3] == 255, "{p:?}");
        // Aspect ratio kept and limits obeyed.
        let wide = RgbaImage::new(40, 10, [5u8, 5, 5, 255].repeat(400)).unwrap();
        let s = downscale_to_fit(wide, 20, 20);
        assert_eq!(s.size(), (20, 5));
        assert!(
            s.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [5, 5, 5, 255])
        );
        // A non integer ratio keeps a flat colour flat.
        let flat = RgbaImage::new(7, 5, [9u8, 8, 7, 255].repeat(35)).unwrap();
        let s = downscale_to_fit(flat, 3, 3);
        assert!(
            s.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [9, 8, 7, 255])
        );
    }

    #[test]
    fn ops_compose_in_order() {
        use crate::ops::AspectLock;
        let img = coords(10, 6);
        let ops = [
            EditOp::Crop {
                rect: Rect::new(2, 0, 4, 6),
                aspect_lock: AspectLock::Free,
            },
            EditOp::Rotate { quarter_turns: 1 },
            EditOp::Flip {
                horizontal: true,
                vertical: false,
            },
        ];
        let out = apply_ops(img.clone(), &ops);
        assert_eq!(out.size(), (6, 4));
        assert_eq!(out.size(), crate::ops::output_size(&ops, img.size()));
        // Source (2,0) -> crop (0,0) -> turned right (5,0) -> flipped (0,0).
        assert_eq!(out.pixel(0, 0), [2, 0, 7, 255]);
        // The other order gives a different picture.
        let swapped = [ops[1], ops[0]];
        assert_ne!(apply_ops(img, &swapped).size(), out.size());
    }
}
