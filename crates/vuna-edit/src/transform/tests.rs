use super::*;

/// A picture whose pixel (x, y) is [x, y, 7, 255], so every position is identifiable.
fn coords(w: u32, h: u32) -> RgbaImage {
    let mut rgba = Vec::new();
    for y in 0..h {
        for x in 0..w {
            rgba.extend_from_slice(&[x as u8, y as u8, 7, 255]);
        }
    }
    RgbaImage::new(w, h, rgba).unwrap()
}

#[test]
fn rotations_move_pixels_clockwise() {
    let img = coords(3, 2);
    let r = rotate_quarter_turns(img.clone(), 1);
    assert_eq!(r.size(), (2, 3));
    // The top left pixel goes to the top right, the top right to the bottom right.
    assert_eq!(r.pixel(1, 0), [0, 0, 7, 255]);
    assert_eq!(r.pixel(1, 2), [2, 0, 7, 255]);
    let r2 = rotate_quarter_turns(img.clone(), 2);
    assert_eq!(r2.size(), (3, 2));
    assert_eq!(r2.pixel(2, 1), [0, 0, 7, 255]);
    let r3 = rotate_quarter_turns(img.clone(), 3);
    assert_eq!(r3.pixel(0, 2), [0, 0, 7, 255]);
    assert_eq!(rotate_quarter_turns(img.clone(), 4), img);
    assert_eq!(rotate_quarter_turns(img.clone(), -1), r3);
    assert_eq!(rotate_quarter_turns(img.clone(), 5), r);
    // Four turns of one are the identity.
    let mut x = img.clone();
    for _ in 0..4 {
        x = rotate_quarter_turns(x, 1);
    }
    assert_eq!(x, img);
}

#[test]
fn flips() {
    let img = coords(3, 2);
    let h = flip(img.clone(), true, false);
    assert_eq!(h.pixel(0, 0), [2, 0, 7, 255]);
    let v = flip(img.clone(), false, true);
    assert_eq!(v.pixel(0, 0), [0, 1, 7, 255]);
    let both = flip(img.clone(), true, true);
    assert_eq!(both, rotate_quarter_turns(img.clone(), 2));
    assert_eq!(flip(img.clone(), false, false), img);
    assert_eq!(flip(flip(img.clone(), true, false), true, false), img);
}

#[test]
fn crop_with_clamping() {
    let img = coords(10, 8);
    let c = crop(&img, Rect::new(2, 3, 4, 2));
    assert_eq!(c.size(), (4, 2));
    assert_eq!(c.pixel(0, 0), [2, 3, 7, 255]);
    assert_eq!(c.pixel(3, 1), [5, 4, 7, 255]);
    // Past the edge: cut to what is inside.
    let c = crop(&img, Rect::new(8, 6, 10, 10));
    assert_eq!(c.size(), (2, 2));
    assert_eq!(c.pixel(0, 0), [8, 6, 7, 255]);
    // Fully outside: one pixel at the corner. Zero size: one pixel.
    assert_eq!(crop(&img, Rect::new(50, 50, 3, 3)).size(), (1, 1));
    assert_eq!(crop(&img, Rect::new(1, 1, 0, 0)).size(), (1, 1));
}

#[test]
fn inner_rect_known_values() {
    // A square turned 45 degrees: the inscribed square has side 100 / sqrt 2.
    let (w, h) = inner_rect(100.0, 100.0, 45.0);
    assert!((w - 70.7107).abs() < 1e-3 && (h - 70.7107).abs() < 1e-3);
    // No turn, or a half turn: the whole picture.
    let (w, h) = inner_rect(200.0, 100.0, 0.0);
    assert!((w - 200.0).abs() < 1e-9 && (h - 100.0).abs() < 1e-9);
    let (w, h) = inner_rect(200.0, 100.0, 180.0);
    assert!((w - 200.0).abs() < 1e-6 && (h - 100.0).abs() < 1e-6);
    // A quarter turn swaps the frame.
    let (w, h) = inner_rect(200.0, 100.0, 90.0);
    assert!((w - 100.0).abs() < 1e-6 && (h - 200.0).abs() < 1e-6);
    // Direction does not matter.
    assert_eq!(
        inner_rect(200.0, 100.0, 7.0),
        inner_rect(200.0, 100.0, -7.0)
    );
    // 200x100 turned 10 degrees: all four corners of the result lie inside the picture.
    let (rw, rh) = inner_rect(200.0, 100.0, 10.0);
    assert!(rw < 200.0 && rh < 100.0 && rw > 150.0 && rh > 40.0);
}

/// The four corners of the straightened rectangle, mapped back, stay inside the source.
#[test]
fn inner_rect_corners_stay_inside_the_picture() {
    for &(w, h) in &[
        (200.0f64, 100.0f64),
        (100.0, 200.0),
        (300.0, 300.0),
        (640.0, 90.0),
    ] {
        for deg in [
            -45.0f64, -20.0, -3.0, 0.5, 3.0, 12.5, 30.0, 44.9, 45.0, 60.0, 89.0,
        ] {
            let (rw, rh) = inner_rect(w, h, deg);
            let t = deg.to_radians();
            let (s, c) = t.sin_cos();
            for (u, v) in [(-rw, -rh), (rw, -rh), (-rw, rh), (rw, rh)] {
                let (u, v) = (u / 2.0, v / 2.0);
                let x = u * c + v * s;
                let y = -u * s + v * c;
                assert!(x.abs() <= w / 2.0 + 1e-6, "{w}x{h} {deg}: x {x}");
                assert!(y.abs() <= h / 2.0 + 1e-6, "{w}x{h} {deg}: y {y}");
            }
        }
    }
}

#[test]
fn straighten_identity_and_size() {
    let img = coords(50, 40);
    assert_eq!(straighten(&img, 0.0), img);
    assert_eq!(straighten(&img, f32::NAN), img);
    let s = straighten(&img, 5.0);
    assert_eq!((s.width, s.height), inner_size(50, 40, 5.0));
    assert!(s.width < 50 && s.height < 40);
    assert_eq!(s.rgba.len(), (s.width * s.height * 4) as usize);
}

#[test]
fn straighten_keeps_the_centre_and_has_no_empty_corners() {
    // A flat grey picture stays flat and opaque everywhere, so no corner was sampled from
    // outside the picture.
    let img = RgbaImage::new(120, 80, [90u8, 120, 150, 255].repeat(120 * 80)).unwrap();
    for deg in [-30.0f32, -4.0, 8.0, 25.0, 45.0] {
        let s = straighten(&img, deg);
        assert!(
            s.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [90, 120, 150, 255]),
            "{deg}"
        );
    }
    // The centre pixel comes from the centre of the source.
    let img = coords(101, 101);
    let s = straighten(&img, 17.0);
    let p = s.pixel(s.width / 2, s.height / 2);
    assert!((i32::from(p[0]) - 50).abs() <= 1 && (i32::from(p[1]) - 50).abs() <= 1);
}

#[test]
fn straighten_positive_angle_turns_clockwise() {
    // A white dot to the right of the centre moves down when turned clockwise.
    let mut img = RgbaImage::new(201, 201, [0u8, 0, 0, 255].repeat(201 * 201)).unwrap();
    for dy in 0..3u32 {
        for dx in 0..3u32 {
            let i = (((100 - 1 + dy) * 201 + 130 - 1 + dx) * 4) as usize;
            img.rgba[i..i + 3].copy_from_slice(&[255, 255, 255]);
        }
    }
    let s = straighten(&img, 10.0);
    let (cx, cy) = (f64::from(s.width) / 2.0, f64::from(s.height) / 2.0);
    // Where the dot (30 px right of the centre) lands: 30 cos 10, 30 sin 10 from the centre.
    let (ex, ey) = (
        cx + 30.0 * 10f64.to_radians().cos(),
        cy + 30.0 * 10f64.to_radians().sin(),
    );
    let mut best = (0.0f64, 0.0f64, 0u32);
    for y in 0..s.height {
        for x in 0..s.width {
            let v = u32::from(s.pixel(x, y)[0]);
            if v > best.2 {
                best = (f64::from(x) + 0.5, f64::from(y) + 0.5, v);
            }
        }
    }
    assert!(best.2 > 100, "dot not found");
    assert!(
        (best.0 - ex).abs() < 2.0 && (best.1 - ey).abs() < 2.0,
        "{best:?} vs {ex},{ey}"
    );
    assert!(best.1 > cy, "must have moved down");
}

#[test]
fn straighten_does_not_bleed_transparent_colour() {
    let mut rgba = Vec::new();
    for x in 0..40 {
        rgba.extend_from_slice(&if x < 20 {
            [10, 20, 30, 255]
        } else {
            [255, 0, 0, 0]
        });
    }
    let img = RgbaImage::new(40, 40, rgba.repeat(40)).unwrap();
    let s = straighten(&img, 2.0);
    // Every visible pixel keeps the opaque colour, only alpha varies.
    assert!(
        s.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] > 0)
            .all(|p| p[..3] == [10, 20, 30])
    );
}

#[test]
fn downscale_averages_and_never_enlarges() {
    let img = coords(8, 8);
    let same = downscale_to_fit(img.clone(), 100, 100);
    assert_eq!(same, img);
    let half = downscale_to_fit(img.clone(), 4, 4);
    assert_eq!(half.size(), (4, 4));
    // Output (0,0) is the mean of the 2x2 block at the origin: x in {0,1}, y in {0,1}.
    let p = half.pixel(0, 0);
    assert!(p[0] <= 1 && p[1] <= 1 && p[2] == 7 && p[3] == 255, "{p:?}");
    // Aspect ratio kept and limits obeyed.
    let wide = RgbaImage::new(40, 10, [5u8, 5, 5, 255].repeat(400)).unwrap();
    let s = downscale_to_fit(wide, 20, 20);
    assert_eq!(s.size(), (20, 5));
    assert!(
        s.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [5, 5, 5, 255])
    );
    // A non integer ratio keeps a flat colour flat.
    let flat = RgbaImage::new(7, 5, [9u8, 8, 7, 255].repeat(35)).unwrap();
    let s = downscale_to_fit(flat, 3, 3);
    assert!(
        s.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [9, 8, 7, 255])
    );
}

#[test]
fn ops_compose_in_order() {
    use crate::ops::AspectLock;
    let img = coords(10, 6);
    let ops = [
        EditOp::Crop {
            rect: Rect::new(2, 0, 4, 6),
            aspect_lock: AspectLock::Free,
        },
        EditOp::Rotate { quarter_turns: 1 },
        EditOp::Flip {
            horizontal: true,
            vertical: false,
        },
    ];
    let out = apply_ops(img.clone(), &ops);
    assert_eq!(out.size(), (6, 4));
    assert_eq!(out.size(), crate::ops::output_size(&ops, img.size()));
    // Source (2,0) -> crop (0,0) -> turned right (5,0) -> flipped (0,0).
    assert_eq!(out.pixel(0, 0), [2, 0, 7, 255]);
    // The other order gives a different picture.
    let swapped = [ops[1], ops[0]];
    assert_ne!(apply_ops(img, &swapped).size(), out.size());
}
