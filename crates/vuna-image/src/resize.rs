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

/// How the bytes of a picture are laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Channels {
    /// Three bytes per pixel, opaque.
    Rgb,
    /// Four bytes per pixel. `transparent` says some pixel may have an alpha below 255, which
    /// makes the resize premultiply alpha so transparent edges do not bleed colour.
    Rgba { transparent: bool },
}

impl Channels {
    pub(crate) fn bytes(self) -> usize {
        match self {
            Channels::Rgb => 3,
            Channels::Rgba { .. } => 4,
        }
    }
}

/// Resizes tightly packed 8 bit pixels of `width` x `height` to `dst_w` x `dst_h`. Lanczos3
/// normally, bilinear when `fast` is set.
pub(crate) fn resize(
    pixels: &[u8],
    width: u32,
    height: u32,
    dst_w: u32,
    dst_h: u32,
    channels: Channels,
    fast: bool,
) -> Result<Vec<u8>> {
    let pixel_type = match channels {
        Channels::Rgb => PixelType::U8x3,
        Channels::Rgba { .. } => PixelType::U8x4,
    };
    let src = ImageRef::new(width, height, pixels, pixel_type)
        .map_err(|e| Error::Malformed(e.to_string()))?;
    let mut dst = Image::new(dst_w, dst_h, pixel_type);
    let filter = if fast {
        FilterType::Bilinear
    } else {
        FilterType::Lanczos3
    };
    let transparent = matches!(channels, Channels::Rgba { transparent: true });
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(filter))
        .use_alpha(transparent);
    Resizer::new()
        .resize(&src, &mut dst, &options)
        .map_err(|e| Error::Malformed(e.to_string()))?;
    Ok(dst.into_vec())
}

/// Resizes tightly packed RGBA8 pixels of `width` x `height` to `dst_w` x `dst_h` with Lanczos3,
/// premultiplying alpha when some pixel is not opaque: what a "resize and save" uses.
pub fn resize_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    dst_w: u32,
    dst_h: u32,
) -> Result<Vec<u8>> {
    if dst_w == 0 || dst_h == 0 {
        return Err(Error::Malformed("empty target size".into()));
    }
    let transparent = !is_opaque(rgba);
    resize(
        rgba,
        width,
        height,
        dst_w,
        dst_h,
        Channels::Rgba { transparent },
        false,
    )
}

/// Whether every pixel of tightly packed RGBA8 data is fully opaque.
pub(crate) fn is_opaque(rgba: &[u8]) -> bool {
    rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255)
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
        let out = resize(
            &src,
            64,
            48,
            16,
            12,
            Channels::Rgba { transparent: true },
            false,
        )
        .unwrap();
        assert_eq!(out.len(), 16 * 12 * 4);
        for px in out.as_chunks::<4>().0 {
            assert!(px[0].abs_diff(10) <= 1 && px[1].abs_diff(200) <= 1 && px[2].abs_diff(30) <= 1);
            assert_eq!(px[3], 255);
        }
    }

    #[test]
    fn rgb_resizing_keeps_colour_too() {
        let src: Vec<u8> = std::iter::repeat_n([10u8, 200, 30], 64 * 48)
            .flatten()
            .collect();
        let out = resize(&src, 64, 48, 16, 12, Channels::Rgb, true).unwrap();
        assert_eq!(out.len(), 16 * 12 * 3);
        assert!(
            out.as_chunks::<3>()
                .0
                .iter()
                .all(|p| p[0].abs_diff(10) <= 1 && p[1].abs_diff(200) <= 1)
        );
        assert!(is_opaque(&[1, 2, 3, 255, 4, 5, 6, 255]));
        assert!(!is_opaque(&[1, 2, 3, 255, 4, 5, 6, 254]));
    }
}
