use super::*;
use crate::edl::EditList;
use crate::sidecar::{EditState, Sidecar};

fn moving() -> Mask {
    let mut m = Mask::new(
        1,
        MaskKind::Mosaic { block: 16.0 },
        2.0,
        8.0,
        Rect::new(0.1, 0.1, 0.2, 0.2),
    );
    m.insert_key(6.0, Rect::new(0.5, 0.3, 0.4, 0.2));
    m
}

fn close(a: Rect, b: Rect) -> bool {
    (a.x - b.x).abs() < 1e-9
        && (a.y - b.y).abs() < 1e-9
        && (a.w - b.w).abs() < 1e-9
        && (a.h - b.h).abs() < 1e-9
}

#[test]
fn a_rectangle_moves_in_a_straight_line_between_keyframes() {
    let m = moving();
    // Before the first keyframe and after the last: held.
    assert!(close(m.rect_at(0.0), Rect::new(0.1, 0.1, 0.2, 0.2)));
    assert!(close(m.rect_at(2.0), Rect::new(0.1, 0.1, 0.2, 0.2)));
    assert!(close(m.rect_at(6.0), Rect::new(0.5, 0.3, 0.4, 0.2)));
    assert!(close(m.rect_at(99.0), Rect::new(0.5, 0.3, 0.4, 0.2)));
    // Halfway, a quarter of the way.
    assert!(close(m.rect_at(4.0), Rect::new(0.3, 0.2, 0.3, 0.2)));
    assert!(close(m.rect_at(3.0), Rect::new(0.2, 0.15, 0.25, 0.2)));
    assert!(m.moves());
    // Three keyframes: each stretch on its own.
    let mut m = moving();
    m.insert_key(7.0, Rect::new(0.5, 0.5, 0.4, 0.2));
    assert!(close(m.rect_at(6.5), Rect::new(0.5, 0.4, 0.4, 0.2)));
    assert_eq!(
        m.keyframes.iter().map(|k| k.t).collect::<Vec<_>>(),
        [2.0, 6.0, 7.0]
    );
}

#[test]
fn a_single_keyframe_is_a_still_mask() {
    let m = Mask::new(
        1,
        MaskKind::Blur { sigma: 8.0 },
        1.0,
        2.0,
        Rect::new(0.2, 0.2, 0.3, 0.1),
    );
    for t in [0.0, 1.0, 1.5, 3.0] {
        assert!(close(m.rect_at(t), Rect::new(0.2, 0.2, 0.3, 0.1)));
    }
    assert!(!m.moves());
    assert!(m.active_at(1.0) && m.active_at(1.99) && !m.active_at(2.0) && !m.active_at(0.99));
}

#[test]
fn dragging_changes_a_close_keyframe_or_adds_one() {
    let mut m = Mask::new(
        1,
        MaskKind::Blur { sigma: 8.0 },
        0.0,
        10.0,
        Rect::new(0.0, 0.0, 0.2, 0.2),
    );
    // Dragged at its own keyframe's moment, a still mask just moves.
    m.set_key(0.02, Rect::new(0.4, 0.4, 0.2, 0.2), 0.05);
    assert_eq!(m.keyframes.len(), 1);
    assert_eq!(m.keyframes[0].t, 0.0);
    assert!(close(m.rect_at(5.0), Rect::new(0.4, 0.4, 0.2, 0.2)));
    assert!(!m.moves());
    // Dragged at another moment, it gets a keyframe there and moves.
    assert_eq!(m.set_key(4.0, Rect::new(0.6, 0.4, 0.2, 0.2), 0.05), 1);
    assert!(m.moves());
    assert!(close(m.rect_at(2.0), Rect::new(0.5, 0.4, 0.2, 0.2)));
    // A drag elsewhere adds a keyframe and one near a keyframe changes it.
    assert_eq!(m.set_key(8.0, Rect::new(0.7, 0.7, 0.2, 0.2), 0.05), 2);
    assert_eq!(m.set_key(4.02, Rect::new(0.5, 0.5, 0.2, 0.2), 0.05), 1);
    assert_eq!(m.keyframes.len(), 3);
    assert_eq!(m.keyframes[1].t, 4.0);
    assert!(close(m.rect_at(4.0), Rect::new(0.5, 0.5, 0.2, 0.2)));
    assert!(m.remove_key(1));
    assert!(m.remove_key(0));
    assert!(!m.remove_key(0), "the last keyframe stays");
}

#[test]
fn rectangles_stay_inside_the_picture() {
    let r = Rect::new(0.9, -0.2, 0.3, 0.0).clamped();
    assert!((r.x - 0.7).abs() < 1e-9 && r.y == 0.0 && r.h == MIN_SIDE);
    let r = Rect::new(f64::NAN, 0.5, 2.0, 0.5).clamped();
    assert!(r.x == 0.0 && r.w == 1.0);
}

#[test]
fn moving_in_time_takes_the_keyframes_along() {
    let mut m = moving();
    m.shift(1.5, 20.0);
    assert_eq!((m.start, m.end), (3.5, 9.5));
    assert_eq!(m.keyframes[0].t, 3.5);
    assert_eq!(m.keyframes[1].t, 7.5);
    // Not past the end of the video.
    m.shift(100.0, 20.0);
    assert_eq!((m.start, m.end), (14.0, 20.0));
    m.set_span(5.0, 4.99, 0.1, 20.0);
    assert!((m.end - m.start - 0.1).abs() < 1e-9);
}

#[test]
fn turning_display_rectangles_into_frame_rectangles() {
    let r = Rect::new(0.1, 0.2, 0.3, 0.4);
    let pic = |q| Picture {
        width: 100,
        height: 50,
        quarter_turns: q,
        ten_bit: false,
        mirrored: false,
    };
    assert_eq!(pic(0).to_frame(r), r);
    // Turned a quarter clockwise for display: the display's left edge is the frame's bottom.
    assert!(close(pic(1).to_frame(r), Rect::new(0.2, 0.6, 0.4, 0.3)));
    assert!(close(pic(2).to_frame(r), Rect::new(0.6, 0.4, 0.3, 0.4)));
    assert!(close(pic(3).to_frame(r), Rect::new(0.4, 0.1, 0.4, 0.3)));
    // A point goes back where it came from.
    for q in 0..4 {
        let p = pic(q);
        let f = p.to_frame(Rect::new(0.25, 0.75, 0.0, 0.0));
        let (x, y) = p.frame_to_display(f.x, f.y);
        // The corner of an empty rectangle is the point itself, up to which corner it is.
        assert!(
            (x - 0.25).abs() < 1e-9 && (y - 0.75).abs() < 1e-9,
            "q {q}: {x} {y}"
        );
    }
    assert_eq!(quarter_turns(Some(-90.0)), 1);
    assert_eq!(quarter_turns(Some(90.0)), 3);
    assert_eq!(quarter_turns(Some(180.0)), 2);
    assert_eq!(quarter_turns(None), 0);
    assert_eq!(pic(1).display_size(), (50, 100));
}

#[test]
fn pixel_boxes_are_even_and_inside_the_frame() {
    let b = pixel_box(Rect::new(0.1, 0.1, 0.5, 0.5), 641, 361).unwrap();
    assert_eq!((b.x % 2, b.y % 2), (0, 0));
    assert!(b.x + b.w <= 641 && b.y + b.h <= 361);
    // At the odd edge the box takes in the last column and row (an odd size, cropped exactly).
    let b = pixel_box(Rect::new(0.5, 0.5, 0.5, 0.5), 641, 361).unwrap();
    assert_eq!((b.x + b.w, b.y + b.h), (641, 361));
    assert_eq!((b.x % 2, b.y % 2), (0, 0));
    // Short of the edge it stays even.
    let b = pixel_box(Rect::new(0.5, 0.5, 0.4, 0.4), 641, 361).unwrap();
    assert_eq!((b.w % 2, b.h % 2), (0, 0));
    let pic = Picture::new(641, 361);
    let edge = Mask::new(
        1,
        MaskKind::Blur { sigma: 20.0 },
        0.0,
        1.0,
        Rect::new(0.5, 0.5, 0.5, 0.5),
    );
    let g = filter_chain(&[edge], &pic, 0.0, None).unwrap();
    assert!(g.contains("crop=321:181:320:180:exact=1"), "{g}");
    // Covers what was asked for.
    let b = pixel_box(Rect::new(0.123, 0.456, 0.2, 0.1), 1000, 1000).unwrap();
    assert!(b.x <= 123 && b.x + b.w >= 323 && b.y <= 456 && b.y + b.h >= 556);
}

#[test]
fn a_still_rectangle_is_a_crop_and_an_overlay_and_a_still_colour_one_drawbox() {
    let pic = Picture::new(640, 360);
    let m = Mask::new(
        1,
        MaskKind::Mosaic { block: 16.0 },
        1.0,
        3.0,
        Rect::new(0.25, 0.5, 0.25, 0.25),
    );
    let g = filter_chain(std::slice::from_ref(&m), &pic, 0.0, None).unwrap();
    assert_eq!(
        g,
        "split=2[mmain][ms0];[ms0]crop=160:90:160:180,scale=10:6:flags=area,scale=160:90:flags=neighbor[m0f];\
         [mmain][m0f]overlay=x=160:y=180:format=yuv420:enable='gte(t,0.9995)*lt(t,2.9995)'"
    );
    let solid = Mask::new(
        2,
        MaskKind::Solid {
            rgba: [255, 0, 16, 128],
        },
        1.0,
        3.0,
        Rect::new(0.25, 0.5, 0.25, 0.25),
    );
    let g = filter_chain(std::slice::from_ref(&solid), &pic, 1.0, None).unwrap();
    assert_eq!(
        g,
        "drawbox=x=160:y=180:w=160:h=90:color=0xFF0010@0.501961:t=fill:enable='gte(t,-0.0005)*lt(t,1.9995)'"
    );
    // Masks outside the window are left out; none at all is no chain.
    assert!(filter_chain(std::slice::from_ref(&m), &pic, 0.0, Some((5.0, 9.0))).is_none());
    assert!(filter_chain(&[], &pic, 0.0, None).is_none());
    // Two masks are chained through a label.
    let g = labelled_chain(&[m, solid], &pic, 0.0, None, "[0:0]", "[vm]").unwrap();
    assert!(g.starts_with("[0:0]split=2[mmain][ms0];"), "{g}");
    assert!(g.contains("[m0o];[m0o]drawbox="), "{g}");
    assert!(g.ends_with("[vm]"), "{g}");
}

#[test]
fn a_moving_or_round_mask_gets_an_alpha() {
    let pic = Picture::new(1280, 720);
    let g = filter_chain(&[moving()], &pic, 2.0, None).unwrap();
    assert!(g.contains("geq=lum='st(0,T+2);"), "{g}");
    assert!(g.contains("alphamerge"), "{g}");
    // The box holds both keyframes: x from 0.1 to 0.9, y from 0.1 to 0.5.
    assert!(g.contains("crop=1024:288:128:72"), "{g}");
    let mut round = Mask::new(
        1,
        MaskKind::Blur { sigma: 10.0 },
        0.0,
        1.0,
        Rect::new(0.25, 0.25, 0.5, 0.5),
    );
    round.shape = MaskShape::Ellipse;
    let g = filter_chain(&[round], &pic, 0.0, None).unwrap();
    // A blur of 10 is drawn as asked (the floor is far below it).
    assert!(
        g.contains("gblur=sigma=10:") && g.contains("hypot(ld(5)/max(ld(3)"),
        "{g}"
    );
}

#[test]
fn the_floor_is_only_a_small_safety_whatever_the_box() {
    // Blocks of at least 2 px and a blur of at least half a pixel, on any box.
    assert_eq!(MaskKind::Mosaic { block: 0.0 }.floor(), 2.0);
    assert_eq!(MaskKind::Blur { sigma: 0.0 }.floor(), 0.5);
    let pic = Picture::new(1280, 720);
    let fine = Mask::new(
        1,
        MaskKind::Mosaic { block: 4.0 },
        0.0,
        1.0,
        Rect::new(0.25, 0.25, 0.5, 0.5),
    );
    // 640 x 360 box: blocks of 4 px as asked, 160 x 90 of them.
    let g = filter_chain(&[fine], &pic, 0.0, None).unwrap();
    assert!(g.contains("scale=160:90:flags=area"), "{g}");
    // Below the floor: 2 px blocks.
    let finer = Mask::new(
        1,
        MaskKind::Mosaic { block: 0.5 },
        0.0,
        1.0,
        Rect::new(0.25, 0.25, 0.5, 0.5),
    );
    let g = filter_chain(&[finer], &pic, 0.0, None).unwrap();
    assert!(g.contains("scale=320:180:flags=area"), "{g}");
}

#[test]
fn a_mirroring_matrix_swaps_left_and_right_before_the_turn() {
    let info = crate::index::StreamInfo {
        width: Some(200),
        height: Some(100),
        rotation: Some(-180.0),
        mirrored: true,
        ..Default::default()
    };
    // ffprobe's -180 of a plain left-right mirror: no turn, mirrored.
    let pic = Picture::coded(&info);
    assert_eq!((pic.quarter_turns, pic.mirrored), (0, true));
    let r = pic.to_frame(Rect::new(0.1, 0.2, 0.3, 0.4));
    assert!((r.x - 0.6).abs() < 1e-12 && (r.y - 0.2).abs() < 1e-12);
    assert_eq!(pic.frame_to_display(0.6, 0.2), (0.4, 0.2));
    // Mirrored and turned (ffprobe 90: a quarter turn clockwise after the mirror).
    let turned = Picture::coded(&crate::index::StreamInfo {
        rotation: Some(90.0),
        ..info
    });
    assert_eq!(
        (turned.quarter_turns, turned.display_size()),
        (1, (100, 200))
    );
    // Round trip of a point.
    let r = turned.to_frame(Rect::new(0.2, 0.3, 0.0, 0.0));
    let (x, y) = turned.frame_to_display(r.x, r.y);
    assert!(
        (x - 0.2).abs() < 1e-12 && (y - 0.3).abs() < 1e-12,
        "{x} {y}"
    );
}

#[test]
fn keyframes_far_from_a_piece_are_left_out_of_its_chain() {
    let mut m = Mask::new(
        1,
        MaskKind::Blur { sigma: 30.0 },
        0.0,
        100.0,
        Rect::new(0.1, 0.1, 0.2, 0.2),
    );
    for k in 1..60 {
        let x = if k % 2 == 0 { 0.1 } else { 0.6 };
        m.insert_key(f64::from(k), Rect::new(x, 0.1, 0.2, 0.2));
    }
    let pic = Picture::new(1280, 720);
    let whole = filter_chain(std::slice::from_ref(&m), &pic, 0.0, None).unwrap();
    let piece = filter_chain(std::slice::from_ref(&m), &pic, 0.0, Some((10.2, 11.5))).unwrap();
    assert!(
        piece.len() * 4 < whole.len(),
        "{} {}",
        piece.len(),
        whole.len()
    );
    // Keyframes 10, 11 and 12 are what the piece needs.
    assert!(piece.matches("if(lte(").count() <= 4 * 2, "{piece}");
}

#[test]
fn an_export_refuses_masks_it_cannot_place() {
    let m = Mask::new(
        7,
        MaskKind::Blur { sigma: 30.0 },
        0.0,
        1.0,
        Rect::new(0.1, 0.1, 0.2, 0.2),
    );
    let unknown = Picture::new(0, 0);
    assert_eq!(
        try_labelled_chain(std::slice::from_ref(&m), &unknown, 0.0, None, "", ""),
        Err(MaskError::UnknownSize)
    );
    // The preview just draws nothing.
    assert_eq!(
        filter_chain(std::slice::from_ref(&m), &unknown, 0.0, None),
        None
    );
    // Masks outside the window: nothing to draw, not an error.
    assert_eq!(
        try_labelled_chain(&[m], &unknown, 0.0, Some((5.0, 6.0)), "", ""),
        Ok(None)
    );
}

#[test]
fn piecewise_values_follow_the_keyframes() {
    assert_eq!(piecewise(&[(0.0, 5.0), (1.0, 5.0)]), "5");
    assert_eq!(
        piecewise(&[(1.0, 0.0), (3.0, 10.0)]),
        "0+(10)*clip((ld(0)-1)/2,0,1)"
    );
}

#[test]
fn masks_are_kept_in_the_edit_file_with_what_this_build_does_not_know() {
    let e = EditList::new(10.0);
    let mut sc = Sidecar::new(&e, EditState::Editing);
    assert!(read(&sc.extra).is_empty());
    let mut m = moving();
    m.shape = MaskShape::Rounded;
    m.feather = 3.0;
    write(&mut sc.extra, std::slice::from_ref(&m));
    let text = serde_json::to_string(&sc).unwrap();
    let back: Sidecar = serde_json::from_str(&text).unwrap();
    assert_eq!(read(&back.extra), vec![m.clone()]);
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["masks"]["version"], 1);
    assert_eq!(v["masks"]["items"][0]["kind"]["type"], "mosaic");

    // A newer file: an unknown kind, an unknown field, a newer block version, and an item that
    // cannot even be placed.
    let newer = r#"{"duration": 10.0, "segments": [{"start": 0.0, "end": 10.0, "kept": true}],
        "masks": {"version": 3, "note": "x", "items": [
          {"id": 1, "kind": {"type": "swirl", "turns": 2}, "start": 0, "end": 1,
           "keyframes": [{"t": 0, "x": 0, "y": 0, "w": 0.5, "h": 0.5}]},
          {"id": 2, "kind": {"type": "blur", "sigma": 4}, "shape": "star", "start": 1, "end": 2,
           "keyframes": [{"t": 1, "x": 0, "y": 0, "w": 0.5, "h": 0.5}], "glow": true},
          {"id": 3, "kind": {"type": "path"}, "from": 3, "to": 4, "points": []}
        ]}, "audio_tracks": [1]}"#;
    let mut sc: Sidecar = serde_json::from_str(newer).unwrap();
    let original: Value =
        serde_json::from_str::<Value>(newer).unwrap()["masks"]["items"][0].clone();
    let got = read(&sc.extra);
    // The swirl is drawn as an opaque stand-in over its place and time.
    assert_eq!(got.len(), 2);
    assert!(got[0].extra.contains_key(STAND_IN_KEY));
    assert_eq!(
        got[0].kind,
        MaskKind::Solid {
            rgba: [0, 0, 0, 255]
        }
    );
    assert_eq!((got[0].start, got[0].end), (0.0, 1.0));
    assert_eq!(got[0].bounds(), Rect::new(0.0, 0.0, 0.5, 0.5));
    assert_eq!(got[1].shape, MaskShape::Rect);
    assert_eq!(got[1].extra["glow"], true);
    assert_eq!(undrawable(&sc.extra), 1, "the item with no place");
    // Written back unchanged: the swirl as it was, nothing added, read again the same.
    for _ in 0..2 {
        let again = read(&sc.extra);
        write(&mut sc.extra, &again);
        let v = serde_json::to_value(&sc).unwrap();
        assert_eq!(v["masks"]["version"], 3);
        assert_eq!(v["masks"]["note"], "x");
        let items = v["masks"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0], original);
        assert_eq!(items[1]["glow"], true);
        assert_eq!(items[2]["kind"]["type"], "path");
        assert_eq!(v["audio_tracks"][0], 1);
        assert_eq!(read(&sc.extra), got);
    }
    // A stand-in that was moved is written as the mask it now is.
    let mut moved = got.clone();
    moved[0].set_key(0.0, Rect::new(0.2, 0.2, 0.3, 0.3), 0.01);
    write(&mut sc.extra, &moved);
    let v = serde_json::to_value(&sc).unwrap();
    assert_eq!(v["masks"]["items"][0]["kind"]["type"], "solid");
    assert!(v["masks"]["items"][0].get("vuna_unreadable_item").is_none());
    // Clearing keeps only what cannot be placed (a deleted stand-in is gone).
    write(&mut sc.extra, &[]);
    let items = serde_json::to_value(&sc).unwrap()["masks"]["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(items[0]["kind"]["type"], "path");
    // A sidecar with no masks at all has no key.
    let mut plain = Sidecar::new(&e, EditState::Editing);
    write(&mut plain.extra, &[]);
    assert!(!serde_json::to_string(&plain).unwrap().contains("masks"));
    // The edit list's masks are what is written.
    let with = e.clone().with_masks(vec![m.clone()]);
    let sc = Sidecar::new(&e, EditState::Editing).updated(&with, EditState::Exported);
    assert_eq!(read(&sc.extra), vec![m]);
}

#[test]
fn a_held_frame_gets_exactly_the_masks_the_body_draws_on_it() {
    let pic = Picture::new(640, 360);
    let r = Rect::new(0.1, 0.1, 0.2, 0.2);
    let held = 9.4667;
    // Starts 0.3 ms after the frame: `enable` draws it there (the slack), so the tail must too.
    let late = Mask::new(1, MaskKind::Blur { sigma: 30.0 }, held + 0.0003, 12.0, r);
    let w = Some(frame_window(held));
    assert!(
        try_labelled_chain(std::slice::from_ref(&late), &pic, held, w, "", "")
            .unwrap()
            .is_some()
    );
    // Ends 0.3 ms after it: not drawn on it, nor in the tail.
    let ended = Mask::new(2, MaskKind::Blur { sigma: 30.0 }, 1.0, held + 0.0003, r);
    assert!(
        try_labelled_chain(&[ended], &pic, held, w, "", "")
            .unwrap()
            .is_none()
    );
    // Starting a millisecond later: not drawn.
    let later = Mask::new(3, MaskKind::Blur { sigma: 30.0 }, held + 0.001, 12.0, r);
    assert!(
        try_labelled_chain(&[later], &pic, held, w, "", "")
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_moving_mask_is_as_strong_in_every_chain() {
    let pic = Picture::new(1920, 1080);
    // 48 x 54 px, moving across the whole picture.
    let mut m = Mask::new(
        1,
        MaskKind::Mosaic { block: 4.0 },
        0.0,
        10.0,
        Rect::new(0.0, 0.0, 0.025, 0.05),
    );
    m.insert_key(5.0, Rect::new(0.5, 0.5, 0.025, 0.05));
    m.insert_key(10.0, Rect::new(0.975, 0.95, 0.025, 0.05));
    let block = |g: &str| {
        // The box over the mosaic's tiles: "crop=W:..." then "scale=nw:nh:flags=area".
        let w: f64 = g
            .split("crop=")
            .nth(1)
            .unwrap()
            .split(':')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let nw: f64 = g
            .split("scale=")
            .nth(1)
            .unwrap()
            .split(':')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        w / nw
    };
    let whole = filter_chain(std::slice::from_ref(&m), &pic, 0.0, None).unwrap();
    let piece = filter_chain(std::slice::from_ref(&m), &pic, 0.0, Some((6.0, 7.0))).unwrap();
    // Its own 4 px blocks, whatever the box it moves in, in the whole and in a piece.
    assert!((block(&whole) - 4.0).abs() < 0.5, "{}", block(&whole));
    assert!((block(&piece) - 4.0).abs() < 0.5, "{}", block(&piece));
}

#[test]
fn a_colour_stays_on_top_of_a_mosaic_it_overlaps() {
    let pic = Picture::new(640, 360);
    let r = Rect::new(0.1, 0.1, 0.4, 0.4);
    let solid = Mask::new(
        1,
        MaskKind::Solid {
            rgba: [0, 0, 0, 255],
        },
        0.0,
        5.0,
        r,
    );
    let mosaic = Mask::new(2, MaskKind::Mosaic { block: 16.0 }, 0.0, 5.0, r);
    for list in [[solid.clone(), mosaic.clone()], [mosaic, solid]] {
        let g = filter_chain(&list, &pic, 0.0, None).unwrap();
        let (m, d) = (g.find("overlay=").unwrap(), g.find("drawbox=x=").unwrap());
        assert!(d > m, "the colour is drawn last: {g}");
    }
}

/// A stand-in on a lane keeps its lane, and one spread up to a free lane (it overlapped another
/// mask on its own) is still written as the item it stands for, on its new lane.
#[test]
fn a_stand_in_keeps_its_item_when_it_changes_lane() {
    let text = r#"{"duration": 10.0, "segments": [{"start": 0.0, "end": 10.0, "kept": true}],
        "masks": {"version": 1, "items": [
          {"id": 1, "kind": {"type": "blur", "sigma": 4}, "start": 0, "end": 5,
           "keyframes": [{"t": 0, "x": 0, "y": 0, "w": 0.5, "h": 0.5}]},
          {"id": 2, "kind": {"type": "swirl"}, "start": 2, "end": 3,
           "keyframes": [{"t": 2, "x": 0, "y": 0, "w": 0.5, "h": 0.5}]},
          {"id": 3, "kind": {"type": "swirl"}, "start": 6, "end": 7, "lane": 4,
           "keyframes": [{"t": 6, "x": 0, "y": 0, "w": 0.5, "h": 0.5}]}
        ]}}"#;
    let mut sc: Sidecar = serde_json::from_str(text).unwrap();
    let got = read(&sc.extra);
    let lanes: Vec<(u64, u32)> = got.iter().map(|m| (m.id, m.lane)).collect();
    assert_eq!(lanes, vec![(1, 0), (2, 1), (3, 4)]);
    write(&mut sc.extra, &got);
    let items = serde_json::to_value(&sc).unwrap()["masks"]["items"].clone();
    assert_eq!(items[1]["kind"]["type"], "swirl");
    assert_eq!(items[1]["lane"], 1);
    assert_eq!(items[2]["kind"]["type"], "swirl");
    assert_eq!(items[2]["lane"], 4);
}

/// A lane that is not a non-negative integer (a float, a negative number, null, one too big for
/// a lane) reads as lane 0 rather than making the mask undrawable and the export refused; that
/// goes for a mask this build knows and for the place of one it stands in for.
#[test]
fn a_malformed_lane_is_lane_0_and_the_mask_still_draws() {
    for bad in ["2.0", "-1", "null", "1e20"] {
        let text = format!(
            r#"{{"duration": 10.0, "segments": [{{"start": 0.0, "end": 10.0, "kept": true}}],
            "masks": {{"version": 1, "items": [
              {{"id": 1, "kind": {{"type": "blur", "sigma": 4}}, "start": 0, "end": 2,
               "lane": {bad}, "keyframes": [{{"t": 0, "x": 0, "y": 0, "w": 0.5, "h": 0.5}}]}},
              {{"id": 2, "kind": {{"type": "swirl"}}, "start": 4, "end": 5, "lane": {bad},
               "keyframes": [{{"t": 4, "x": 0, "y": 0, "w": 0.5, "h": 0.5}}]}}
            ]}}}}"#
        );
        let sc: Sidecar = serde_json::from_str(&text).unwrap();
        let got = read(&sc.extra);
        assert_eq!(got.len(), 2, "{bad}");
        assert_eq!(undrawable(&sc.extra), 0, "{bad}");
        assert!(!got[0].extra.contains_key(STAND_IN_KEY), "{bad}");
        assert!(got[1].extra.contains_key(STAND_IN_KEY), "{bad}");
        assert_eq!((got[0].lane, got[1].lane), (0, 0), "{bad}");
    }
    let huge = r#"{"id": 1, "kind": {"type": "blur", "sigma": 4}, "start": 0, "end": 2,
        "lane": 99999999999, "keyframes": [{"t": 0, "x": 0, "y": 0, "w": 0.5, "h": 0.5}]}"#;
    let m: Mask = serde_json::from_str(huge).unwrap();
    assert_eq!(m.lane, u32::MAX);
}

/// Stand-ins for items with no id get ids of their own (so overlapping ones are spread over
/// lanes and can be told apart), and the ids are not written into the items.
#[test]
fn stand_ins_without_an_id_get_ids_of_their_own_not_written() {
    let text = r#"{"duration": 10.0, "segments": [{"start": 0.0, "end": 10.0, "kept": true}],
        "masks": {"version": 1, "items": [
          {"id": 4, "kind": {"type": "blur", "sigma": 4}, "start": 6, "end": 8,
           "keyframes": [{"t": 6, "x": 0, "y": 0, "w": 0.5, "h": 0.5}]},
          {"kind": {"type": "swirl"}, "start": 0, "end": 5,
           "keyframes": [{"t": 0, "x": 0, "y": 0, "w": 0.5, "h": 0.5}]},
          {"kind": {"type": "swirl"}, "start": 1, "end": 4,
           "keyframes": [{"t": 1, "x": 0.2, "y": 0, "w": 0.5, "h": 0.5}]}
        ]}}"#;
    let mut sc: Sidecar = serde_json::from_str(text).unwrap();
    let got = read(&sc.extra);
    let mut ids: Vec<u64> = got.iter().map(|m| m.id).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![4, 5, 6]);
    assert_eq!(read(&sc.extra), got, "the same ids on every read");
    let swirls: Vec<&Mask> = got.iter().filter(|m| m.id != 4).collect();
    assert_ne!(
        swirls[0].lane, swirls[1].lane,
        "overlapping stand-ins spread over lanes"
    );
    write(&mut sc.extra, &got);
    let items = serde_json::to_value(&sc).unwrap()["masks"]["items"].clone();
    let items = items.as_array().unwrap();
    assert_eq!(items.len(), 3);
    let swirls: Vec<&Value> = items
        .iter()
        .filter(|v| v["kind"]["type"] == "swirl")
        .collect();
    assert_eq!(swirls.len(), 2);
    assert!(swirls.iter().all(|v| v.get("id").is_none()), "{swirls:?}");
    let place = |l: &[Mask]| l.iter().map(|m| (m.id, m.lane)).collect::<Vec<_>>();
    assert_eq!(place(&read(&sc.extra)), place(&got));
}

/// Past [`keyframe::MAX_FILTER_KEYS`] keyframes a rectangle's filter is cut down (and grown to
/// cover its path); an ellipse or a rounded rectangle, which a larger box does not always cover,
/// keeps every keyframe that is not on a line between its neighbours.
#[test]
fn only_a_rectangle_is_cut_down_to_the_cap() {
    let mut m = Mask::new(
        1,
        MaskKind::Solid {
            rgba: [0, 0, 0, 255],
        },
        0.0,
        100.0,
        Rect::new(0.1, 0.1, 0.2, 0.2),
    );
    for k in 0..1000 {
        let t = f64::from(k) * 0.1;
        m.insert_key(t, Rect::new(0.4 + 0.3 * (t * 0.3).sin(), 0.3, 0.2, 0.2));
    }
    m.insert_key(100.0, Rect::new(0.4, 0.3, 0.2, 0.2));
    let n = m.keyframes.len();
    let pic = Picture::new(640, 360);
    let stretches = |m: &Mask| {
        let chain = filter_chain(std::slice::from_ref(m), &pic, 0.0, None).unwrap();
        let cx = chain
            .split("st(1,")
            .nth(1)
            .unwrap()
            .split(";st(2,")
            .next()
            .unwrap();
        cx.matches("clip(").count()
    };
    m.shape = MaskShape::Rect;
    m.feather = 1.0;
    assert!(stretches(&m) < keyframe::MAX_FILTER_KEYS);
    for shape in [MaskShape::Ellipse, MaskShape::Rounded] {
        m.shape = shape;
        assert_eq!(stretches(&m), n - 1, "{shape:?}");
    }
}
