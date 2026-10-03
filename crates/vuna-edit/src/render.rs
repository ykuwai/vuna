use vuna_image::DecodedImage;

use crate::adjust::sharpen_rows;
use crate::error::Result;
use crate::geometry::{Recipe, RectF, render_rows};
use crate::ops::EditOp;
use crate::pixels::RgbaImage;
use crate::save::{SaveOptions, encode};
use crate::transform::{apply_ops, downscale_to_fit};

/// The picture with `ops` applied, shrunk to fit `max_size` (width, height) when given. Never
/// enlarges. The steps run on the full resolution pixels given, then the result is shrunk; for
/// the screen [`render_preview`] on a working copy is much cheaper and gives the same picture.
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

/// What the edit canvas shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewArea {
    /// The whole straightened canvas, for the crop tool to draw its frame on.
    Canvas,
    /// What will be saved: the crop.
    Output,
}

/// Where a preview comes from and how big it is: `region` of the canvas (full resolution
/// pixels) at `size` pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewPlan {
    pub region: RectF,
    pub size: (u32, u32),
}

/// The plan for a preview of `area` made from a working copy of `work` pixels of a source of
/// `source` pixels: the working copy's scale, so nothing is enlarged past what it holds.
pub fn preview_plan(
    recipe: &Recipe,
    source: (u32, u32),
    work: (u32, u32),
    area: PreviewArea,
) -> PreviewPlan {
    let region = match area {
        PreviewArea::Canvas => {
            let (w, h) = recipe.canvas_size(source);
            RectF::new(0.0, 0.0, f64::from(w), f64::from(h))
        }
        PreviewArea::Output => RectF::from_rect(recipe.crop_rect(source)),
    };
    let scale = (f64::from(work.0) / f64::from(source.0.max(1)))
        .max(f64::from(work.1) / f64::from(source.1.max(1)))
        .min(1.0);
    let side = |v: f64| ((v * scale).round() as u32).max(1);
    PreviewPlan {
        region,
        size: (side(region.w), side(region.h)),
    }
}

/// A preview of `area` from `work`, an upright working copy (any size) of a source of `source`
/// pixels, with the adjustments applied: what the edit canvas shows while the user works. The
/// same picture as the saved one, at the working copy's scale.
pub fn render_preview(
    work: &RgbaImage,
    source: (u32, u32),
    recipe: &Recipe,
    area: PreviewArea,
) -> RgbaImage {
    let plan = preview_plan(recipe, source, work.size(), area);
    let (w, h) = plan.size;
    let mut rgba = vec![0u8; w as usize * h as usize * 4];
    preview_band(work, source, recipe, &plan, 0..h, &mut rgba);
    let mut out = RgbaImage {
        width: w,
        height: h,
        rgba,
    };
    if recipe.adjust.sharpness != 0.0 {
        let mut sharp = vec![0u8; out.rgba.len()];
        sharpen_rows(&out, recipe.adjust.sharpness, 0..h, &mut sharp);
        out.rgba = sharp;
    }
    out
}

/// The rows `rows` of a preview made by `plan`, with every adjustment but the sharpness (which
/// needs the rows around it: [`sharpen_rows`] on the whole result afterwards). For a caller that
/// splits [`render_preview`] across threads; the bands together are the same picture.
pub fn preview_band(
    work: &RgbaImage,
    source: (u32, u32),
    recipe: &Recipe,
    plan: &PreviewPlan,
    rows: std::ops::Range<u32>,
    dest: &mut [u8],
) {
    render_rows(work, source, recipe, plan.region, plan.size, rows, dest);
    recipe.adjust.apply_tones(dest);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adjust::{Adjustments, Slider};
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

    #[test]
    fn a_preview_at_full_scale_is_the_saved_picture() {
        let src = decoded(64, 48, Orientation::Normal, true);
        let work = RgbaImage::from_decoded(&src);
        let ops = [
            EditOp::Rotate { quarter_turns: -1 },
            EditOp::Crop {
                rect: Rect::new(5, 6, 30, 20),
                aspect_lock: AspectLock::Free,
            },
            EditOp::Adjust(Adjustments::default().with(Slider::Contrast, 40.0)),
        ];
        let recipe = Recipe::from_ops(&ops, (64, 48));
        let preview = render_preview(&work, (64, 48), &recipe, PreviewArea::Output);
        assert_eq!(preview, render(&src, &ops, None));
        // The canvas preview is the whole turned picture.
        let canvas = render_preview(&work, (64, 48), &recipe, PreviewArea::Canvas);
        assert_eq!(canvas.size(), (48, 64));
    }

    #[test]
    fn a_working_copy_previews_smaller() {
        let recipe = Recipe::default();
        let plan = preview_plan(&recipe, (4000, 3000), (1000, 750), PreviewArea::Output);
        assert_eq!(plan.size, (1000, 750));
        let cropped = Recipe::from_ops(
            &[EditOp::Crop {
                rect: Rect::new(0, 0, 2000, 1000),
                aspect_lock: AspectLock::Free,
            }],
            (4000, 3000),
        );
        let plan = preview_plan(&cropped, (4000, 3000), (1000, 750), PreviewArea::Output);
        assert_eq!(plan.size, (500, 250));
        // Never past the source.
        let plan = preview_plan(&recipe, (40, 30), (40, 30), PreviewArea::Canvas);
        assert_eq!(plan.size, (40, 30));
    }
}
