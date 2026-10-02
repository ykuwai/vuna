use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};

use crate::{Error, Result};

/// The size of `width` x `height` shrunk to fit inside `max`, keeping the aspect ratio. A picture
/// that already fits is not enlarged. Never returns a zero side.
pub(crate) fn fit_within(width: u32, height: u32, max: (u32, u32)) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (width, height);
    }
    let (max_w, max_h) = (max.0.max(1), max.1.max(1));
    if width <= max_w && height <= max_h {
        return (width, height);
    }
    let scale = (f64::from(max_w) / f64::from(width)).min(f64::from(max_h) / f64::from(height));
    let w = ((f64::from(width) * scale).round() as u32).clamp(1, max_w);
    let h = ((f64::from(height) * scale).round() as u32).clamp(1, max_h);
    (w, h)
}

/// Resizes tightly packed RGBA8 pixels of `width` x `height` to `dst_w` x `dst_h`. Lanczos3
/// normally, bilinear when `fast` is set. Alpha is premultiplied for the resize, so transparent
/// edges do not bleed.
pub(crate) fn resize_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    dst_w: u32,
    dst_h: u32,
    fast: bool,
) -> Result<Vec<u8>> {
    let src = ImageRef::new(width, height, rgba, PixelType::U8x4)
        .map_err(|e| Error::Malformed(e.to_string()))?;
    let mut dst = Image::new(dst_w, dst_h, PixelType::U8x4);
    let filter = if fast {
        FilterType::Bilinear
    } else {
        FilterType::Lanczos3
    };
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter));
    Resizer::new()
        .resize(&src, &mut dst, &options)
        .map_err(|e| Error::Malformed(e.to_string()))?;
    Ok(dst.into_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_within_keeps_the_aspect_ratio_and_never_enlarges() {
        assert_eq!(fit_within(4000, 3000, (480, 480)), (480, 360));
        assert_eq!(fit_within(3000, 4000, (480, 480)), (360, 480));
        assert_eq!(fit_within(100, 50, (480, 480)), (100, 50));
        assert_eq!(fit_within(4000, 3000, (480, u32::MAX)), (480, 360));
        assert_eq!(fit_within(10_000, 1, (100, 100)), (100, 1));
        assert_eq!(fit_within(0, 5, (10, 10)), (0, 5));
    }

    #[test]
    fn resizing_a_flat_picture_keeps_its_colour() {
        let src: Vec<u8> = std::iter::repeat_n([10u8, 200, 30, 255], 64 * 48)
            .flatten()
            .collect();
        let out = resize_rgba(&src, 64, 48, 16, 12, false).unwrap();
        assert_eq!(out.len(), 16 * 12 * 4);
        for px in out.chunks_exact(4) {
            assert!(px[0].abs_diff(10) <= 1 && px[1].abs_diff(200) <= 1 && px[2].abs_diff(30) <= 1);
            assert_eq!(px[3], 255);
        }
    }
}
