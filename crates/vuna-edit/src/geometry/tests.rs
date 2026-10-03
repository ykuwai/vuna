use super::*;
use vuna_image::{Orientation, apply_orientation};

/// A picture whose pixel (x, y) is [x, y, 7, 255].
fn coords(w: u32, h: u32) -> RgbaImage {
    let mut rgba = Vec::new();
    for y in 0..h {
        for x in 0..w {
            rgba.extend_from_slice(&[x as u8, y as u8, 7, 255]);
        }
    }
    RgbaImage::new(w, h, rgba).unwrap()
}

fn rendered(img: &RgbaImage, ops: &[EditOp]) -> RgbaImage {
    let r = Recipe::from_ops(ops, img.size());
    let region = RectF::from_rect(r.crop_rect(img.size()));
    render_region(
        img,
        img.size(),
        &r,
        region,
        (region.w as u32, region.h as u32),
    )
}

fn oriented(img: &RgbaImage, o: Orientation) -> RgbaImage {
    let (rgba, width, height) = apply_orientation(img.rgba.clone(), img.width, img.height, o);
    RgbaImage {
        width,
        height,
        rgba,
    }
}

#[test]
fn every_turn_and_flip_matches_the_exif_orientations() {
    let img = coords(5, 3);
    let h = EditOp::Flip {
        horizontal: true,
        vertical: false,
    };
    let v = EditOp::Flip {
        horizontal: false,
        vertical: true,
    };
    let t = |n| EditOp::Rotate { quarter_turns: n };
    let cases: [(&[EditOp], Orientation); 8] = [
        (&[], Orientation::Normal),
        (&[t(1)], Orientation::Rotate90),
        (&[t(2)], Orientation::Rotate180),
        (&[t(-1)], Orientation::Rotate270),
        (&[h], Orientation::MirrorHorizontal),
        (&[v], Orientation::MirrorVertical),
        (&[h, t(1)], Orientation::Transverse),
        (&[h, t(-1)], Orientation::Transpose),
    ];
    for (ops, o) in cases {
        assert_eq!(rendered(&img, ops), oriented(&img, o), "{ops:?} vs {o:?}");
    }
    // Flips after turns compose as they would on pixels.
    let seq = [t(1), h, t(1), v, t(-1)];
    let mut step = img.clone();
    for op in &seq {
        step = rendered(&step, std::slice::from_ref(op));
    }
    assert_eq!(rendered(&img, &seq), step);
}

#[test]
fn a_crop_turns_and_flips_with_the_picture() {
    let img = coords(10, 6);
    let crop = EditOp::Crop {
        rect: Rect::new(2, 1, 4, 3),
        aspect_lock: AspectLock::Free,
    };
    // Cropping then turning is the same as turning the crop.
    for after in [
        EditOp::Rotate { quarter_turns: 1 },
        EditOp::Rotate { quarter_turns: 2 },
        EditOp::Rotate { quarter_turns: 3 },
        EditOp::Flip {
            horizontal: true,
            vertical: false,
        },
        EditOp::Flip {
            horizontal: false,
            vertical: true,
        },
    ] {
        let cropped = rendered(&img, &[crop]);
        let expected = rendered(&cropped, &[after]);
        assert_eq!(rendered(&img, &[crop, after]), expected, "{after:?}");
    }
    // An exact copy of the pixels: no resampling without an angle.
    let c = rendered(&img, &[crop]);
    assert_eq!(c.pixel(0, 0), [2, 1, 7, 255]);
    assert_eq!(c.pixel(3, 2), [5, 3, 7, 255]);
}

#[test]
fn straightening_keeps_the_crop_inside_and_the_lock() {
    let size = (400, 300);
    let ops = [
        EditOp::Crop {
            rect: Rect::new(0, 0, 400, 300),
            aspect_lock: AspectLock::Original,
        },
        EditOp::Straighten { degrees: 10.0 },
    ];
    let r = Recipe::from_ops(&ops, size);
    let c = r.crop.unwrap();
    assert!(c.width < 400 && c.height < 300);
    // Same ratio within rounding, and no empty corner.
    let ratio = f64::from(c.width) / f64::from(c.height);
    assert!((ratio - 4.0 / 3.0).abs() < 0.02, "{ratio}");
    assert!(is_inside(RectF::from_rect(c), size, 10.0));
    assert_eq!(r.aspect, AspectLock::Original);
    // The angle is clamped and replaced, not added.
    let r = Recipe::from_ops(
        &[
            EditOp::Straighten { degrees: 80.0 },
            EditOp::Straighten { degrees: -3.0 },
        ],
        size,
    );
    assert_eq!(r.angle, -3.0);
    assert_eq!(
        Recipe::from_ops(&[EditOp::Straighten { degrees: 80.0 }], size).angle,
        45.0
    );
}

#[test]
fn without_a_crop_the_angle_takes_the_largest_clean_rectangle() {
    let r = Recipe::from_ops(&[EditOp::Straighten { degrees: 5.0 }], (64, 48));
    assert_eq!(r.output_size((64, 48)), inner_size(64, 48, 5.0));
    // A flat picture stays flat: no corner was sampled from outside.
    let flat = RgbaImage::new(120, 80, [90u8, 120, 150, 255].repeat(120 * 80)).unwrap();
    for deg in [-45.0f32, -12.0, 3.0, 30.0] {
        let out = rendered(&flat, &[EditOp::Straighten { degrees: deg }]);
        assert!(
            out.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [90, 120, 150, 255]),
            "{deg}"
        );
    }
}

#[test]
fn the_empty_corners_of_a_straightened_canvas_are_empty() {
    let flat = RgbaImage::new(120, 80, [90u8, 120, 150, 255].repeat(120 * 80)).unwrap();
    let r = Recipe::from_ops(&[EditOp::Straighten { degrees: 20.0 }], (120, 80));
    let whole = RectF::new(0.0, 0.0, 120.0, 80.0);
    let canvas = render_region(&flat, (120, 80), &r, whole, (120, 80));
    assert_eq!(canvas.pixel(0, 0), [0, 0, 0, 0]);
    assert_eq!(canvas.pixel(119, 79), [0, 0, 0, 0]);
    assert_eq!(canvas.pixel(60, 40), [90, 120, 150, 255]);
}

#[test]
fn a_flip_mirrors_the_angle() {
    let r = Recipe::from_ops(
        &[
            EditOp::Straighten { degrees: 7.0 },
            EditOp::Flip {
                horizontal: true,
                vertical: false,
            },
        ],
        (100, 80),
    );
    assert_eq!(r.angle, -7.0);
    // And a turn keeps it.
    let r = Recipe::from_ops(
        &[
            EditOp::Straighten { degrees: 7.0 },
            EditOp::Rotate { quarter_turns: 1 },
        ],
        (100, 80),
    );
    assert_eq!(r.angle, 7.0);
    assert_eq!(r.canvas_size((100, 80)), (80, 100));
}

#[test]
fn a_working_copy_gives_the_same_picture_smaller() {
    // A 2x downscale of a picture with 2x2 blocks of one colour.
    let mut big = Vec::new();
    let mut small = Vec::new();
    for y in 0..20u32 {
        for x in 0..30u32 {
            big.extend_from_slice(&[(x / 2 * 8) as u8, (y / 2 * 12) as u8, 9, 255]);
        }
    }
    for y in 0..10u32 {
        for x in 0..15u32 {
            small.extend_from_slice(&[(x * 8) as u8, (y * 12) as u8, 9, 255]);
        }
    }
    let big = RgbaImage::new(30, 20, big).unwrap();
    let small = RgbaImage::new(15, 10, small).unwrap();
    let ops = [
        EditOp::Rotate { quarter_turns: 1 },
        EditOp::Crop {
            rect: Rect::new(4, 6, 12, 20),
            aspect_lock: AspectLock::Free,
        },
    ];
    let r = Recipe::from_ops(&ops, (30, 20));
    let region = RectF::from_rect(r.crop_rect((30, 20)));
    let full = render_region(&big, (30, 20), &r, region, (12, 20));
    let half = render_region(&small, (30, 20), &r, region, (6, 10));
    for y in 0..10 {
        for x in 0..6 {
            assert_eq!(half.pixel(x, y), full.pixel(x * 2, y * 2), "{x},{y}");
        }
    }
}

#[test]
fn dragging_a_corner_with_a_ratio_keeps_it_and_the_far_corner() {
    let canvas = (400, 300);
    let start = RectF::new(100.0, 100.0, 160.0, 90.0);
    let out = drag_frame(
        start,
        Handle::BottomRight,
        (40.0, 0.0),
        Some(16.0 / 9.0),
        canvas,
        0.0,
        16.0,
    );
    assert!((out.w / out.h - 16.0 / 9.0).abs() < 1e-9);
    assert_eq!((out.x, out.y), (100.0, 100.0));
    assert!((out.w - 200.0).abs() < 1e-9);
    // The top left corner drags the other way, keeping the bottom right.
    let out = drag_frame(
        start,
        Handle::TopLeft,
        (-20.0, -50.0),
        None,
        canvas,
        0.0,
        16.0,
    );
    assert_eq!(out, RectF::new(80.0, 50.0, 180.0, 140.0));
    // A side with a ratio grows about the middle of the other axis.
    let out = drag_frame(
        start,
        Handle::Right,
        (32.0, 0.0),
        Some(16.0 / 9.0),
        canvas,
        0.0,
        16.0,
    );
    assert!((out.centre().1 - start.centre().1).abs() < 1e-9);
    assert!((out.w - 192.0).abs() < 1e-9 && (out.h - 108.0).abs() < 1e-9);
}

#[test]
fn a_drag_stops_at_the_edge_and_at_the_minimum() {
    let canvas = (400, 300);
    let start = RectF::new(100.0, 100.0, 100.0, 100.0);
    let out = drag_frame(start, Handle::Right, (500.0, 0.0), None, canvas, 0.0, 16.0);
    assert!((out.x + out.w - 400.0).abs() < 1e-6);
    let out = drag_frame(start, Handle::Right, (-500.0, 0.0), None, canvas, 0.0, 16.0);
    assert!((out.w - 16.0).abs() < 1e-9 && out.x == 100.0);
    // Moving keeps the size and stays on the canvas.
    let out = drag_frame(
        start,
        Handle::Move,
        (1000.0, -1000.0),
        None,
        canvas,
        0.0,
        16.0,
    );
    assert_eq!(out, RectF::new(300.0, 0.0, 100.0, 100.0));
    // With an angle the frame stops before the empty corner.
    let angle = 12.0;
    let start = preset_frame(None, canvas, angle);
    let small = RectF::new(start.x + 40.0, start.y + 40.0, 60.0, 60.0);
    let out = drag_frame(
        small,
        Handle::TopLeft,
        (-500.0, -500.0),
        None,
        canvas,
        angle,
        16.0,
    );
    assert!(is_inside(out, canvas, angle));
    assert!(out.w > 60.0);
}

#[test]
fn presets_are_the_largest_frame_of_their_ratio() {
    let canvas = (400, 300);
    let sq = preset_frame(Some(1.0), canvas, 0.0);
    assert_eq!(sq, RectF::new(50.0, 0.0, 300.0, 300.0));
    let wide = preset_frame(Some(16.0 / 9.0), canvas, 0.0);
    assert_eq!((wide.w, wide.h), (400.0, 225.0));
    let tall = preset_frame(Some(9.0 / 16.0), canvas, 0.0);
    assert!((tall.h - 300.0).abs() < 1e-9 && (tall.w - 168.75).abs() < 1e-9);
    // With an angle: smaller, the ratio kept, inside.
    let tilted = preset_frame(Some(1.0), canvas, 8.0);
    assert!(tilted.w < 300.0 && (tilted.w - tilted.h).abs() < 1e-6);
    assert!(is_inside(tilted, canvas, 8.0));
    assert_eq!(
        lock_ratio(AspectLock::Original, (400, 300)),
        Some(4.0 / 3.0)
    );
    assert_eq!(lock_ratio(AspectLock::Ratio(3, 2), (1, 1)), Some(1.5));
    assert_eq!(lock_ratio(AspectLock::Free, (1, 1)), None);
}

#[test]
fn fitting_shrinks_toward_the_centre() {
    let canvas = (300, 200);
    let r = fit_inside(RectF::new(0.0, 0.0, 300.0, 200.0), canvas, 20.0);
    assert!(is_inside(r, canvas, 20.0));
    assert!((r.w / r.h - 1.5).abs() < 1e-6);
    // Already inside: kept as it is.
    let inside = RectF::new(120.0, 80.0, 40.0, 30.0);
    assert_eq!(fit_inside(inside, canvas, 20.0), inside);
    // Whole pixels after rounding stay inside too.
    let px = r.to_rect(canvas);
    assert!(is_inside(RectF::from_rect(px), canvas, 20.0));
}

#[test]
fn affine_composition() {
    let shift = Affine {
        c: 3.0,
        f: -2.0,
        ..Affine::IDENTITY
    };
    let scale = Affine {
        a: 2.0,
        e: 2.0,
        ..Affine::IDENTITY
    };
    assert_eq!(scale.then(shift).apply(1.0, 1.0), (8.0, -2.0));
    assert_eq!(shift.then(scale).apply(1.0, 1.0), (5.0, 0.0));
}

#[test]
fn handles_by_number() {
    assert_eq!(Handle::from_index(0), Some(Handle::Move));
    assert_eq!(Handle::from_index(8), Some(Handle::BottomRight));
    assert_eq!(Handle::from_index(9), None);
    assert_eq!(Handle::from_index(-1), None);
}
