//! Saving a picture at another size: the size arithmetic, the resampling (Lanczos3, through
//! `vuna_image`), and the estimate of how big the file will be.

use crate::error::Result;
use crate::pixels::RgbaImage;
use crate::save::{SaveOptions, encode};

/// The long edges offered as presets, in pixels.
pub const LONG_EDGES: [u32; 6] = [3840, 2560, 1920, 1280, 1024, 800];
/// The percentages offered as presets.
pub const PERCENTS: [u32; 3] = [75, 50, 25];

/// How big the resized copy is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeSpec {
    /// The longer side at most this many pixels; a picture already within it keeps its size.
    LongEdge(u32),
    /// This share of the size (1 to 100: a percentage never enlarges).
    Percent(u32),
    /// Exactly this size, as typed. The only way to enlarge, and only when typed so.
    Exact { width: u32, height: u32 },
}

/// The size `spec` gives a `width` x `height` picture, at least 1x1. The aspect ratio is kept
/// except for an exact size.
pub fn target_size(spec: ResizeSpec, (width, height): (u32, u32)) -> (u32, u32) {
    let (w, h) = (width.max(1), height.max(1));
    let scaled = |k: f64| {
        (
            ((f64::from(w) * k).round() as u32).max(1),
            ((f64::from(h) * k).round() as u32).max(1),
        )
    };
    match spec {
        ResizeSpec::LongEdge(edge) => {
            let long = w.max(h);
            if edge == 0 || long <= edge {
                (w, h)
            } else {
                scaled(f64::from(edge) / f64::from(long))
            }
        }
        ResizeSpec::Percent(p) => scaled(f64::from(p.clamp(1, 100)) / 100.0),
        ResizeSpec::Exact { width, height } => (width.max(1), height.max(1)),
    }
}

/// The other side for a side typed with the aspect ratio locked: the height for a typed width
/// (`typed_width`), else the width for a typed height.
pub fn other_side(typed: u32, (width, height): (u32, u32), typed_width: bool) -> u32 {
    let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let v = if typed_width {
        f64::from(typed) * h / w
    } else {
        f64::from(typed) * w / h
    };
    (v.round() as u32).max(1)
}

/// The picture at `size`, resampled with Lanczos3 (alpha premultiplied where there is any). The
/// same picture when the size does not change.
pub fn resized(image: &RgbaImage, size: (u32, u32)) -> Result<RgbaImage> {
    if size == image.size() {
        return Ok(image.clone());
    }
    let rgba = vuna_image::resize_rgba(&image.rgba, image.width, image.height, size.0, size.1)?;
    Ok(RgbaImage {
        width: size.0,
        height: size.1,
        rgba,
    })
}

/// About how many bytes a file of `size` pixels will take, from `sample`, the picture at any
/// smaller size: the sample is encoded as `options` say and its bytes per pixel scaled up. A
/// rough figure (a small sample has more detail per pixel than the whole), for the dialog only.
pub fn estimate_bytes(sample: &RgbaImage, options: &SaveOptions, size: (u32, u32)) -> Result<u64> {
    let bytes = encode(sample, options, None)?.len() as f64;
    let ratio = (f64::from(size.0) * f64::from(size.1))
        / (f64::from(sample.width) * f64::from(sample.height));
    Ok((bytes * ratio).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save::OutputFormat;

    #[test]
    fn long_edges_never_enlarge() {
        assert_eq!(
            target_size(ResizeSpec::LongEdge(1920), (6000, 4000)),
            (1920, 1280)
        );
        assert_eq!(
            target_size(ResizeSpec::LongEdge(1920), (4000, 6000)),
            (1280, 1920)
        );
        assert_eq!(
            target_size(ResizeSpec::LongEdge(3840), (1600, 1200)),
            (1600, 1200)
        );
        assert_eq!(target_size(ResizeSpec::LongEdge(800), (801, 1)), (800, 1));
        assert_eq!(target_size(ResizeSpec::LongEdge(0), (10, 5)), (10, 5));
    }

    #[test]
    fn percents_round_and_stay_at_most_whole() {
        assert_eq!(
            target_size(ResizeSpec::Percent(50), (6000, 4000)),
            (3000, 2000)
        );
        assert_eq!(target_size(ResizeSpec::Percent(25), (3, 3)), (1, 1));
        assert_eq!(
            target_size(ResizeSpec::Percent(75), (1001, 667)),
            (751, 500)
        );
        assert_eq!(target_size(ResizeSpec::Percent(400), (10, 10)), (10, 10));
    }

    #[test]
    fn an_exact_size_is_what_was_typed() {
        let spec = ResizeSpec::Exact {
            width: 8000,
            height: 10,
        };
        assert_eq!(target_size(spec, (100, 100)), (8000, 10));
        let zero = ResizeSpec::Exact {
            width: 0,
            height: 0,
        };
        assert_eq!(target_size(zero, (100, 100)), (1, 1));
        assert_eq!(other_side(1920, (6000, 4000), true), 1280);
        assert_eq!(other_side(1280, (6000, 4000), false), 1920);
        assert_eq!(other_side(1, (6000, 4000), true), 1);
    }

    #[test]
    fn resampling_keeps_a_flat_colour_and_the_estimate_scales() {
        let img = RgbaImage::new(64, 48, [30u8, 160, 90, 255].repeat(64 * 48)).unwrap();
        let small = resized(&img, (16, 12)).unwrap();
        assert_eq!(small.size(), (16, 12));
        assert!(small.rgba.as_chunks::<4>().0.iter().all(|p| {
            p[0].abs_diff(30) <= 1 && p[1].abs_diff(160) <= 1 && p[2].abs_diff(90) <= 1
        }));
        assert_eq!(resized(&img, (64, 48)).unwrap(), img);
        let options = SaveOptions::new(OutputFormat::Png);
        let one = estimate_bytes(&small, &options, (16, 12)).unwrap();
        let four = estimate_bytes(&small, &options, (32, 24)).unwrap();
        assert_eq!(four, one * 4);
    }
}
