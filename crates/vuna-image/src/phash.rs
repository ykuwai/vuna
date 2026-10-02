//! A perceptual hash of a picture, for finding the same picture saved another way (photo
//! duplicates, D-132).
//!
//! The picture is made upright (EXIF orientation, HEIF rotation), converted to sRGB and shrunk to
//! a grey 32 x 32 grid by area averaging. The grid's 2D DCT is taken and its 10 x 10 lowest
//! frequencies, without the average brightness, are compared with their median: 99 bits that say
//! which way each coarse pattern leans. Brightness and contrast changes, resizing, JPEG and
//! other recompression and a change of format leave those bits almost alone; a different picture
//! changes about half of them. The distance of two hashes is the number of bits that differ.
//!
//! The hash is of the whole picture: a copy cropped by more than a few percent, turned by 90
//! degrees without an orientation tag, or mirrored is a different picture to it. The decoded
//! shape is also kept (`aspect`) so that callers can refuse pictures of very different shapes,
//! and `contrast`, the spread of the grey values, because a picture with (almost) no structure
//! has bits made of rounding noise and matches anything flat.
//!
//! Pure Rust, no dependency beyond what decoding already needs.

use crate::thumb::{Fit, ThumbSpec, thumbnail};
use crate::{CancelToken, Error, Result};
use std::path::Path;

/// Names the algorithm. Hashes made by another algorithm (or another version of this one) must
/// not be compared with these.
pub const PERCEPTUAL_ALGO: &str = "dct99-v1";

/// The grid the picture is shrunk to.
const GRID: usize = 32;
/// The low frequencies kept, per direction.
const KEPT: usize = 10;
/// The long side of the picture that is decoded before it is shrunk to the grid. Decoders of
/// JPEG and others can produce it without reading every pixel at full size.
const DECODE_EDGE: u32 = 128;

/// A perceptual hash and what is needed to judge a match.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PerceptualHash {
    /// 99 bits (the rest are 0).
    pub bits: [u64; 2],
    /// Width over height of the upright picture.
    pub aspect: f32,
    /// Standard deviation of the grey values (0 to 255, rounded). Below about 6 the picture is
    /// flat enough to look like any other flat picture.
    pub contrast: u8,
}

impl PerceptualHash {
    /// The number of bits that differ, 0 to 99.
    pub fn distance(&self, other: &PerceptualHash) -> u32 {
        distance(&self.bits, &other.bits)
    }
}

/// The number of bits that differ between two hashes.
pub fn distance(a: &[u64; 2], b: &[u64; 2]) -> u32 {
    a.iter().zip(b).map(|(x, y)| (x ^ y).count_ones()).sum()
}

/// The perceptual hash of the picture at `path`. Animations are hashed by their first frame.
/// Fails like [`crate::decode`] does (unsupported formats, damaged files, too many pixels).
pub fn perceptual_hash(path: &Path, cancel: Option<&CancelToken>) -> Result<PerceptualHash> {
    let spec = ThumbSpec {
        width: DECODE_EDGE,
        height_max: DECODE_EDGE,
        fit: Fit::Contain,
        // The picture inside a camera file can be an older or differently framed version.
        use_embedded: false,
        cancel: cancel.cloned(),
        ..ThumbSpec::default()
    };
    let t = thumbnail(path, &spec)?;
    perceptual_hash_rgba(&t.rgba, t.width, t.height)
}

/// The perceptual hash of upright sRGB pixels (RGBA8, tightly packed).
pub fn perceptual_hash_rgba(rgba: &[u8], width: u32, height: u32) -> Result<PerceptualHash> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return Err(Error::Malformed("no pixels to hash".into()));
    }
    let mut grey = Vec::with_capacity(w * h);
    for px in rgba.as_chunks::<4>().0.iter().take(w * h) {
        // Transparent pixels count as middle grey.
        let a = f32::from(px[3]) / 255.0;
        let luma = 0.299 * f32::from(px[0]) + 0.587 * f32::from(px[1]) + 0.114 * f32::from(px[2]);
        grey.push(luma * a + 128.0 * (1.0 - a));
    }
    let grid = shrink(&grey, w, h);
    let mean = grid.iter().sum::<f32>() / grid.len() as f32;
    let var = grid.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / grid.len() as f32;
    let contrast = var.sqrt().round().clamp(0.0, 255.0) as u8;
    Ok(PerceptualHash {
        bits: dct_bits(&grid),
        aspect: width as f32 / height as f32,
        contrast,
    })
}

/// Area average to `GRID` x `GRID`: every grid cell takes the mean of the part of the picture it
/// covers (partial pixels weighted by how much of them is covered), so the aspect ratio is
/// stretched to a square and a picture smaller than the grid is enlarged without steps.
fn shrink(grey: &[f32], w: usize, h: usize) -> Vec<f32> {
    let weights = |len: usize| -> Vec<Vec<(usize, f32)>> {
        (0..GRID)
            .map(|cell| {
                let from = cell as f32 * len as f32 / GRID as f32;
                let to = (cell + 1) as f32 * len as f32 / GRID as f32;
                let first = from.floor() as usize;
                let last = (to.ceil() as usize).min(len);
                (first..last)
                    .map(|i| {
                        let cover = (to.min(i as f32 + 1.0) - from.max(i as f32)).max(0.0);
                        (i, cover)
                    })
                    .filter(|(_, c)| *c > 0.0)
                    .collect()
            })
            .collect()
    };
    let (wx, wy) = (weights(w), weights(h));
    let mut out = vec![0.0f32; GRID * GRID];
    for (gy, ys) in wy.iter().enumerate() {
        for (gx, xs) in wx.iter().enumerate() {
            let mut sum = 0.0f32;
            let mut total = 0.0f32;
            for &(y, cy) in ys {
                for &(x, cx) in xs {
                    let c = cx * cy;
                    sum += grey[y * w + x] * c;
                    total += c;
                }
            }
            out[gy * GRID + gx] = if total > 0.0 { sum / total } else { 128.0 };
        }
    }
    out
}

/// The sign of each low frequency against the median of them, 99 bits.
fn dct_bits(grid: &[f32]) -> [u64; 2] {
    // cos[k][n] = cos(pi (2n + 1) k / 2N)
    let mut cos = [[0.0f32; GRID]; KEPT];
    for (k, row) in cos.iter_mut().enumerate() {
        for (n, c) in row.iter_mut().enumerate() {
            *c = (std::f32::consts::PI * (2 * n + 1) as f32 * k as f32 / (2 * GRID) as f32).cos();
        }
    }
    // Rows first: the KEPT lowest horizontal frequencies of every row.
    let mut rows = vec![0.0f32; GRID * KEPT];
    for y in 0..GRID {
        for (u, c) in cos.iter().enumerate() {
            rows[y * KEPT + u] = (0..GRID).map(|x| grid[y * GRID + x] * c[x]).sum();
        }
    }
    let mut coefs = Vec::with_capacity(KEPT * KEPT - 1);
    for (v, c) in cos.iter().enumerate() {
        for u in 0..KEPT {
            if u == 0 && v == 0 {
                continue;
            }
            coefs.push((0..GRID).map(|y| rows[y * KEPT + u] * c[y]).sum::<f32>());
        }
    }
    let mut sorted = coefs.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = sorted[sorted.len() / 2];
    let mut bits = [0u64; 2];
    for (i, c) in coefs.iter().enumerate() {
        if *c > median {
            bits[i / 64] |= 1 << (i % 64);
        }
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_counts_differing_bits() {
        assert_eq!(distance(&[0, 0], &[u64::MAX, 1]), 65);
        assert_eq!(distance(&[5, 6], &[5, 6]), 0);
    }

    #[test]
    fn flat_pictures_report_no_contrast() {
        let rgba = vec![200u8; 64 * 48 * 4];
        let h = perceptual_hash_rgba(&rgba, 64, 48).unwrap();
        assert_eq!(h.contrast, 0);
        assert!((h.aspect - 64.0 / 48.0).abs() < 1e-6);
    }

    #[test]
    fn rejects_empty_input() {
        assert!(perceptual_hash_rgba(&[], 0, 0).is_err());
        assert!(perceptual_hash_rgba(&[0; 4], 2, 2).is_err());
    }

    #[test]
    fn blocks_hash_the_same_at_other_sizes() {
        // A few flat blocks of different brightness: structure that survives any scaling.
        let make = |w: usize, h: usize| {
            let mut v = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    let g = match (x * 4 / w, y * 3 / h) {
                        (0, 0) | (3, 2) => 30,
                        (1, 1) | (2, 0) => 220,
                        (3, 0) | (0, 2) => 120,
                        _ => 170,
                    };
                    v.extend_from_slice(&[g, g, g, 255]);
                }
            }
            v
        };
        let a = perceptual_hash_rgba(&make(64, 48), 64, 48).unwrap();
        let b = perceptual_hash_rgba(&make(400, 300), 400, 300).unwrap();
        assert!(a.distance(&b) <= 4, "distance {}", a.distance(&b));
        assert!(a.contrast > 40);
    }
}
