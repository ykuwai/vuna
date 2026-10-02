/// The eight EXIF orientations (tag 0x0112): how the stored pixels must be transformed to show
/// the picture upright.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Orientation {
    /// 1, as stored.
    #[default]
    Normal,
    /// 2, mirrored left to right.
    MirrorHorizontal,
    /// 3, rotated 180 degrees.
    Rotate180,
    /// 4, mirrored top to bottom.
    MirrorVertical,
    /// 5, mirrored along the main diagonal (transpose).
    Transpose,
    /// 6, rotate 90 degrees clockwise to display.
    Rotate90,
    /// 7, mirrored along the anti diagonal (transverse).
    Transverse,
    /// 8, rotate 270 degrees clockwise (90 counter clockwise) to display.
    Rotate270,
}

impl Orientation {
    /// From the EXIF value; anything outside 1 to 8 is `Normal`.
    pub fn from_exif(value: u16) -> Self {
        match value {
            2 => Self::MirrorHorizontal,
            3 => Self::Rotate180,
            4 => Self::MirrorVertical,
            5 => Self::Transpose,
            6 => Self::Rotate90,
            7 => Self::Transverse,
            8 => Self::Rotate270,
            _ => Self::Normal,
        }
    }

    pub fn exif_value(self) -> u16 {
        match self {
            Self::Normal => 1,
            Self::MirrorHorizontal => 2,
            Self::Rotate180 => 3,
            Self::MirrorVertical => 4,
            Self::Transpose => 5,
            Self::Rotate90 => 6,
            Self::Transverse => 7,
            Self::Rotate270 => 8,
        }
    }

    /// Whether width and height trade places (5 to 8).
    pub fn swaps_axes(self) -> bool {
        matches!(
            self,
            Self::Transpose | Self::Rotate90 | Self::Transverse | Self::Rotate270
        )
    }

    /// The size of the upright picture for stored pixels of `width` x `height`.
    pub fn display_size(self, width: u32, height: u32) -> (u32, u32) {
        if self.swaps_axes() {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// The stored coordinate that lands on output pixel `(dx, dy)`, for a stored picture of
    /// `w` x `h`.
    fn source(self, dx: usize, dy: usize, w: usize, h: usize) -> (usize, usize) {
        match self {
            Self::Normal => (dx, dy),
            Self::MirrorHorizontal => (w - 1 - dx, dy),
            Self::Rotate180 => (w - 1 - dx, h - 1 - dy),
            Self::MirrorVertical => (dx, h - 1 - dy),
            Self::Transpose => (dy, dx),
            Self::Rotate90 => (dy, h - 1 - dx),
            Self::Transverse => (w - 1 - dy, h - 1 - dx),
            Self::Rotate270 => (w - 1 - dy, dx),
        }
    }
}

/// Applies `orientation` to tightly packed RGBA8 pixels. Returns the new pixels and size.
/// `Normal` returns the input untouched.
pub fn apply_orientation(
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    orientation: Orientation,
) -> (Vec<u8>, u32, u32) {
    let (w, h) = (width as usize, height as usize);
    if orientation == Orientation::Normal || w == 0 || h == 0 || rgba.len() != w * h * 4 {
        return (rgba, width, height);
    }
    let (ow, oh) = orientation.display_size(width, height);
    let mut out = vec![0u8; rgba.len()];
    match orientation {
        Orientation::MirrorHorizontal => {
            for (src_row, dst_row) in rgba.chunks_exact(w * 4).zip(out.chunks_exact_mut(w * 4)) {
                let (src_px, _) = src_row.as_chunks::<4>();
                let (dst_px, _) = dst_row.as_chunks_mut::<4>();
                for (s, d) in src_px.iter().zip(dst_px.iter_mut().rev()) {
                    *d = *s;
                }
            }
        }
        Orientation::Rotate180 => {
            let (src_px, _) = rgba.as_chunks::<4>();
            let (dst_px, _) = out.as_chunks_mut::<4>();
            for (s, d) in src_px.iter().zip(dst_px.iter_mut().rev()) {
                *d = *s;
            }
        }
        Orientation::MirrorVertical => {
            for (src_row, dst_row) in rgba
                .chunks_exact(w * 4)
                .zip(out.chunks_exact_mut(w * 4).rev())
            {
                dst_row.copy_from_slice(src_row);
            }
        }
        _ => {
            let (ow, oh) = (ow as usize, oh as usize);
            for dy in 0..oh {
                for dx in 0..ow {
                    let (sx, sy) = orientation.source(dx, dy, w, h);
                    let s = (sy * w + sx) * 4;
                    let d = (dy * ow + dx) * 4;
                    out[d..d + 4].copy_from_slice(&rgba[s..s + 4]);
                }
            }
        }
    }
    (out, ow, oh)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 3x2 picture whose pixels are numbered 0..6 in the red channel.
    fn numbered() -> Vec<u8> {
        (0u8..6).flat_map(|i| [i, 0, 0, 255]).collect()
    }

    fn reds(rgba: &[u8]) -> Vec<u8> {
        rgba.as_chunks::<4>().0.iter().map(|p| p[0]).collect()
    }

    #[test]
    fn the_eight_orientations_move_pixels_as_the_exif_standard_says() {
        // Stored, in rows: [0 1 2] [3 4 5].
        let want: [(u16, (u32, u32), [u8; 6]); 8] = [
            (1, (3, 2), [0, 1, 2, 3, 4, 5]),
            (2, (3, 2), [2, 1, 0, 5, 4, 3]),
            (3, (3, 2), [5, 4, 3, 2, 1, 0]),
            (4, (3, 2), [3, 4, 5, 0, 1, 2]),
            // Transpose: rows become columns.
            (5, (2, 3), [0, 3, 1, 4, 2, 5]),
            // Rotate 90 clockwise: the left column read bottom to top is the first row.
            (6, (2, 3), [3, 0, 4, 1, 5, 2]),
            // Transverse.
            (7, (2, 3), [5, 2, 4, 1, 3, 0]),
            // Rotate 270 clockwise: the right column read top to bottom is the first row.
            (8, (2, 3), [2, 5, 1, 4, 0, 3]),
        ];
        for (value, size, pixels) in want {
            let o = Orientation::from_exif(value);
            assert_eq!(o.exif_value(), value);
            let (out, w, h) = apply_orientation(numbered(), 3, 2, o);
            assert_eq!((w, h), size, "orientation {value}");
            assert_eq!(reds(&out), pixels, "orientation {value}");
            assert_eq!(o.display_size(3, 2), size);
        }
    }

    #[test]
    fn agrees_with_the_image_crate_on_every_orientation() {
        let (w, h) = (7u32, 4u32);
        let rgba: Vec<u8> = (0..w * h)
            .flat_map(|i| [i as u8, (i * 7) as u8, 9, 255])
            .collect();
        for value in 1..=8u16 {
            let theirs = image::metadata::Orientation::from_exif(value as u8).unwrap();
            let mut img = image::DynamicImage::ImageRgba8(
                image::RgbaImage::from_raw(w, h, rgba.clone()).unwrap(),
            );
            img.apply_orientation(theirs);
            let (out, ow, oh) =
                apply_orientation(rgba.clone(), w, h, Orientation::from_exif(value));
            assert_eq!((ow, oh), (img.width(), img.height()), "orientation {value}");
            assert_eq!(out, img.into_rgba8().into_raw(), "orientation {value}");
        }
    }

    #[test]
    fn odd_values_and_bad_buffers_are_left_alone() {
        assert_eq!(Orientation::from_exif(0), Orientation::Normal);
        assert_eq!(Orientation::from_exif(9), Orientation::Normal);
        let (out, w, h) = apply_orientation(vec![1, 2, 3], 5, 5, Orientation::Rotate90);
        assert_eq!((out, w, h), (vec![1, 2, 3], 5, 5));
    }
}
