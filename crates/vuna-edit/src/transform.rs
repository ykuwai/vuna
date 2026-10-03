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
mod tests;
