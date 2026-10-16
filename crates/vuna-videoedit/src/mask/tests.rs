use super::*;
use crate::edl::EditList;
use crate::sidecar::EditState;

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
    // At the odd edge the box ends a pixel short, its size even (as `crop` makes it).
    let b = pixel_box(Rect::new(0.5, 0.5, 0.5, 0.5), 641, 361).unwrap();
    assert_eq!((b.x + b.w, b.y + b.h), (640, 360));
    assert_eq!((b.w % 2, b.h % 2), (0, 0));
    // Covers what was asked for.
    let b = pixel_box(Rect::new(0.123, 0.456, 0.2, 0.1), 1000, 1000).unwrap();
    assert!(b.x <= 123 && b.x + b.w >= 323 && b.y <= 456 && b.y + b.h >= 556);
}

#[test]
fn a_still_rectangle_is_a_crop_and_an_overlay_and_a_still_colour_one_drawbox() {
    let pic = Picture {
        width: 640,
        height: 360,
        quarter_turns: 0,
        ten_bit: false,
    };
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
        "split[m0a][m0c];[m0c]crop=160:90:160:180,scale=10:6:flags=area,scale=160:90:flags=neighbor[m0f];\
         [m0a][m0f]overlay=x=160:y=180:format=yuv420:enable='gte(t,0.9995)*lt(t,2.9995)'"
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
    assert!(g.starts_with("[0:0]split[m0a][m0c];"), "{g}");
    assert!(g.contains("[m0o];[m0o]drawbox="), "{g}");
    assert!(g.ends_with("[vm]"), "{g}");
}

#[test]
fn a_moving_or_round_mask_gets_an_alpha() {
    let pic = Picture {
        width: 1280,
        height: 720,
        quarter_turns: 0,
        ten_bit: false,
    };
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
    assert!(
        g.contains("gblur=sigma=10") && g.contains("pow(ld(5)"),
        "{g}"
    );
}

#[test]
fn piecewise_values_follow_the_keyframes() {
    assert_eq!(piecewise(&[(0.0, 5.0), (1.0, 5.0)]), "5");
    assert_eq!(
        piecewise(&[(1.0, 0.0), (3.0, 10.0)]),
        "if(lte(ld(0),3),0+(10)*clip((ld(0)-1)/2,0,1),10)"
    );
}

#[test]
fn masks_are_kept_in_the_edit_file_with_what_this_build_does_not_know() {
    let e = EditList::new(10.0);
    let mut sc = Sidecar::new(&e, EditState::Editing);
    assert!(read(&sc).is_empty());
    let mut m = moving();
    m.shape = MaskShape::Rounded;
    m.feather = 3.0;
    write(&mut sc, std::slice::from_ref(&m));
    let text = serde_json::to_string(&sc).unwrap();
    let back: Sidecar = serde_json::from_str(&text).unwrap();
    assert_eq!(read(&back), vec![m.clone()]);
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["masks"]["version"], 1);
    assert_eq!(v["masks"]["items"][0]["kind"]["type"], "mosaic");

    // A newer file: an unknown kind, an unknown field, a newer block version.
    let newer = r#"{"duration": 10.0, "segments": [{"start": 0.0, "end": 10.0, "kept": true}],
        "masks": {"version": 3, "note": "x", "items": [
          {"id": 1, "kind": {"type": "swirl", "turns": 2}, "start": 0, "end": 1,
           "keyframes": [{"t": 0, "x": 0, "y": 0, "w": 0.5, "h": 0.5}]},
          {"id": 2, "kind": {"type": "blur", "sigma": 4}, "shape": "star", "start": 1, "end": 2,
           "keyframes": [{"t": 1, "x": 0, "y": 0, "w": 0.5, "h": 0.5}], "glow": true}
        ]}, "audio_tracks": [1]}"#;
    let mut sc: Sidecar = serde_json::from_str(newer).unwrap();
    let got = read(&sc);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].shape, MaskShape::Rect);
    assert_eq!(got[0].extra["glow"], true);
    write(&mut sc, &got);
    let v = serde_json::to_value(&sc).unwrap();
    assert_eq!(v["masks"]["version"], 3);
    assert_eq!(v["masks"]["note"], "x");
    assert_eq!(v["masks"]["items"].as_array().unwrap().len(), 2);
    assert_eq!(v["masks"]["items"][0]["glow"], true);
    assert_eq!(v["masks"]["items"][1]["kind"]["type"], "swirl");
    assert_eq!(v["audio_tracks"][0], 1);
    // Clearing keeps what could not be read.
    write(&mut sc, &[]);
    assert_eq!(
        serde_json::to_value(&sc).unwrap()["masks"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // A sidecar with no masks at all has no key.
    let mut plain = Sidecar::new(&e, EditState::Editing);
    write(&mut plain, &[]);
    assert!(!serde_json::to_string(&plain).unwrap().contains("masks"));
    // An edit of the cuts keeps the masks.
    let mut plain2 = Sidecar::new(&e, EditState::Editing);
    write(&mut plain2, std::slice::from_ref(&m));
    assert_eq!(read(&plain2.updated(&e, EditState::Exported)), vec![m]);
}

#[test]
fn covered_ranges_merge() {
    let a = Mask::new(
        1,
        MaskKind::Blur { sigma: 2.0 },
        1.0,
        3.0,
        Rect::new(0.0, 0.0, 0.1, 0.1),
    );
    let b = Mask::new(
        2,
        MaskKind::Blur { sigma: 2.0 },
        2.0,
        4.0,
        Rect::new(0.0, 0.0, 0.1, 0.1),
    );
    let c = Mask::new(
        3,
        MaskKind::Blur { sigma: 2.0 },
        6.0,
        7.0,
        Rect::new(0.0, 0.0, 0.1, 0.1),
    );
    assert_eq!(covered(&[c, a, b]), vec![(1.0, 4.0), (6.0, 7.0)]);
}
