use vuna_image::DecodedImage;

use crate::error::Result;
use crate::ops::EditOp;
use crate::pixels::RgbaImage;
use crate::save::{SaveOptions, encode};
use crate::transform::{apply_ops, downscale_to_fit};

/// The picture with `ops` applied, shrunk to fit `max_size` (width, height) when given, for the
/// screen. Never enlarges. The steps run on the full resolution pixels given, then the result is
/// shrunk, so crop rectangles and angles mean the same here as in [`export`]. (A later phase can
/// run the steps on a reduced copy for speed on very large pictures; the result must stay the
/// same within a pixel.)
///
/// `source` should be a full resolution decode (`max_size: None` in `DecodeOptions`); a picture
/// decoded with orientation not applied is turned upright first.
pub fn render(source: &DecodedImage, ops: &[EditOp], max_size: Option<(u32, u32)>) -> RgbaImage {
    let edited = apply_ops(RgbaImage::from_decoded(source), ops);
    match max_size {
        Some((w, h)) => downscale_to_fit(edited, w, h),
        None => edited,
    }
}

/// The full resolution result of `ops`, encoded for saving. The caller picks where it goes
/// (`save_copy`, `save_copy_to`); this is for callers that want the bytes themselves.
pub fn export(
    source: &DecodedImage,
    ops: &[EditOp],
    options: &SaveOptions,
    exif_tiff: Option<&[u8]>,
) -> Result<Vec<u8>> {
    encode(&render(source, ops, None), options, exif_tiff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{AspectLock, Rect};
    use crate::save::OutputFormat;
    use vuna_image::{DecodeOptions, Orientation, decode_bytes};

    fn decoded(w: u32, h: u32, orientation: Orientation, applied: bool) -> DecodedImage {
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[x as u8, y as u8, 0, 255]);
            }
        }
        DecodedImage {
            width: w,
            height: h,
            rgba,
            source_width: w,
            source_height: h,
            orientation,
            orientation_applied: applied,
            color_converted: true,
        }
    }

    #[test]
    fn render_applies_ops_then_fits() {
        let src = decoded(100, 60, Orientation::Normal, true);
        let ops = [
            EditOp::Crop {
                rect: Rect::new(0, 0, 80, 40),
                aspect_lock: AspectLock::Free,
            },
            EditOp::Rotate { quarter_turns: 1 },
        ];
        let full = render(&src, &ops, None);
        assert_eq!(full.size(), (40, 80));
        let small = render(&src, &ops, Some((20, 20)));
        assert_eq!(small.size(), (10, 20));
        // Not enlarged, and an empty stack gives the source back.
        assert_eq!(render(&src, &[], Some((500, 500))).size(), (100, 60));
        assert_eq!(render(&src, &[], None).rgba, src.rgba);
    }

    #[test]
    fn a_picture_not_yet_turned_is_turned_first() {
        // Stored 4x2 with orientation 6 (rotate 90 clockwise to display): shown 2x4.
        let src = decoded(4, 2, Orientation::Rotate90, false);
        assert_eq!(render(&src, &[], None).size(), (2, 4));
    }

    #[test]
    fn export_produces_a_decodable_file_of_the_edited_size() {
        let src = decoded(64, 48, Orientation::Normal, true);
        let ops = [EditOp::Straighten { degrees: 6.0 }];
        let bytes = export(&src, &ops, &SaveOptions::new(OutputFormat::Png), None).unwrap();
        let back = decode_bytes(&bytes, &DecodeOptions::default()).unwrap();
        assert_eq!(
            (back.width, back.height),
            crate::ops::output_size(&ops, (64, 48))
        );
    }
}
