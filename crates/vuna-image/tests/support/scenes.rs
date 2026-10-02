//! Synthetic "photographs" for the perceptual hash tests: seeded pictures with the 1/f spectrum
//! of a real scene (fractal value noise per channel), a few coloured shapes with hard edges and
//! a vignette, and the ways a copy of a picture gets changed (resized, recompressed, another
//! format, cropped, turned by an EXIF tag, brightened, blurred).
//!
//! Shared by `tests/phash.rs` and, through `#[path]`, the duplicate tests of the app.
#![allow(dead_code)]

use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use image::{ExtendedColorType, ImageEncoder, Rgba, RgbaImage};
use std::path::Path;

/// xorshift64*: the same numbers on every machine.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// 0.0 up to 1.0.
    pub fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

fn value_noise(rng: &mut Rng, w: usize, h: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; w * h];
    let mut amp = 1.0f32;
    let mut cells = 3usize;
    let mut total = 0.0;
    while cells < w.min(h) / 2 {
        let grid: Vec<f32> = (0..(cells + 1) * (cells + 1)).map(|_| rng.unit()).collect();
        for y in 0..h {
            let fy = y as f32 * cells as f32 / h as f32;
            let (y0, ty) = (fy as usize, fy.fract());
            for x in 0..w {
                let fx = x as f32 * cells as f32 / w as f32;
                let (x0, tx) = (fx as usize, fx.fract());
                let at = |gx: usize, gy: usize| grid[gy * (cells + 1) + gx];
                let top = at(x0, y0) * (1.0 - tx) + at(x0 + 1, y0) * tx;
                let bottom = at(x0, y0 + 1) * (1.0 - tx) + at(x0 + 1, y0 + 1) * tx;
                out[y * w + x] += amp * (top * (1.0 - ty) + bottom * ty);
            }
        }
        total += amp;
        amp *= 0.55;
        cells *= 2;
    }
    out.iter_mut().for_each(|v| *v /= total);
    out
}

/// A picture of `w` x `h` that depends only on `seed`.
pub fn scene(seed: u64, w: u32, h: u32) -> RgbaImage {
    let mut rng = Rng::new(seed);
    let (wu, hu) = (w as usize, h as usize);
    let channels: Vec<Vec<f32>> = (0..3).map(|_| value_noise(&mut rng, wu, hu)).collect();
    let mut img = RgbaImage::new(w, h);
    for y in 0..hu {
        for x in 0..wu {
            let i = y * wu + x;
            // The vignette: corners darker.
            let dx = x as f32 / wu as f32 - 0.5;
            let dy = y as f32 / hu as f32 - 0.5;
            let v = 1.0 - 0.6 * (dx * dx + dy * dy);
            let px = |c: usize| ((channels[c][i] * 1.4 - 0.2).clamp(0.0, 1.0) * v * 255.0) as u8;
            img.put_pixel(x as u32, y as u32, Rgba([px(0), px(1), px(2), 255]));
        }
    }
    // Shapes with hard edges: the things in a picture.
    for _ in 0..(4 + rng.next() % 4) {
        let (cx, cy) = (rng.unit() * w as f32, rng.unit() * h as f32);
        let (rx, ry) = (
            (0.05 + rng.unit() * 0.2) * w as f32,
            (0.05 + rng.unit() * 0.2) * h as f32,
        );
        let colour = [
            (rng.unit() * 255.0) as u8,
            (rng.unit() * 255.0) as u8,
            (rng.unit() * 255.0) as u8,
        ];
        let ellipse = rng.next().is_multiple_of(2);
        for y in 0..h {
            for x in 0..w {
                let (ux, uy) = ((x as f32 - cx) / rx, (y as f32 - cy) / ry);
                let inside = if ellipse {
                    ux * ux + uy * uy < 1.0
                } else {
                    ux.abs() < 1.0 && uy.abs() < 1.0
                };
                if inside {
                    img.put_pixel(x, y, Rgba([colour[0], colour[1], colour[2], 255]));
                }
            }
        }
    }
    img
}

/// A copy cut down by `percent` of the width and height on every side.
pub fn crop_percent(img: &RgbaImage, percent: f32) -> RgbaImage {
    let (w, h) = img.dimensions();
    let (cx, cy) = (
        (w as f32 * percent / 100.0) as u32,
        (h as f32 * percent / 100.0) as u32,
    );
    imageops::crop_imm(img, cx, cy, w - 2 * cx, h - 2 * cy).to_image()
}

pub fn resized(img: &RgbaImage, factor: f32) -> RgbaImage {
    let (w, h) = img.dimensions();
    imageops::resize(
        img,
        (w as f32 * factor).round() as u32,
        (h as f32 * factor).round() as u32,
        FilterType::Lanczos3,
    )
}

/// Brightness added (-255 to 255) and contrast factor, the way a quick "auto enhance" does.
pub fn adjusted(img: &RgbaImage, brightness: f32, contrast: f32) -> RgbaImage {
    let mut out = img.clone();
    for p in out.pixels_mut() {
        for c in 0..3 {
            p.0[c] = ((f32::from(p.0[c]) - 128.0) * contrast + 128.0 + brightness).clamp(0.0, 255.0)
                as u8;
        }
    }
    out
}

pub fn blurred(img: &RgbaImage, sigma: f32) -> RgbaImage {
    imageops::blur(img, sigma)
}

pub fn jpeg_bytes(img: &RgbaImage, quality: u8) -> Vec<u8> {
    let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality)
        .write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            ExtendedColorType::Rgb8,
        )
        .unwrap();
    out
}

pub fn save_jpeg(img: &RgbaImage, path: &Path, quality: u8) {
    std::fs::write(path, jpeg_bytes(img, quality)).unwrap();
}

/// Writes `img` in the format the extension names (png, bmp, tiff, webp, gif).
pub fn save_as(img: &RgbaImage, path: &Path) {
    image::DynamicImage::ImageRgba8(img.clone())
        .save(path)
        .unwrap();
}
