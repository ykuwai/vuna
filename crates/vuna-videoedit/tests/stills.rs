//! Pictures placed over the video (images and texts), drawn by real exports on a clip made here
//! with lavfi. A test skips itself (with a note on stderr) when ffmpeg, libx264 or mpv is
//! missing.
//!
//! The picture over the video is 200x100: its left half opaque white, its right half fully
//! transparent (so a picture's own transparency must stay), unless a test says otherwise. The
//! main clip is [`PATTERN`], waves that never look white or flat.

mod common;

use common::*;
use std::fs;
use std::path::{Path, PathBuf};
use vuna_videoedit::mask::Rect;
use vuna_videoedit::overlay::{
    self, Anim, AnimKind, Content, Crop, OverlayClip, TextSpec, preview_graph, preview_tracks,
};
use vuna_videoedit::{CancelFlag, Ffmpeg, OverlayMedia, Picture, Precision};

/// Unchanged: below what re-encoding alone does.
const SAME: f64 = 4.0;

/// A picture of `size` with its pixels from the gbrap expressions `r g b a`.
fn picture(ff: &Ffmpeg, dir: &Path, name: &str, size: &str, exprs: [&str; 4]) -> PathBuf {
    let out = dir.join(name);
    ffmpeg(
        ff,
        &[
            "-f",
            "lavfi",
            "-i",
            &format!(
                "color=c=black:s={size}:r=1:d=1,format=gbrap,geq=r='{}':g='{}':b='{}':a='{}'",
                exprs[0], exprs[1], exprs[2], exprs[3]
            ),
            "-frames:v",
            "1",
            "-pix_fmt",
            "rgba",
            "-y",
            s(&out),
        ],
    );
    out
}

/// White on the left half, nothing on the right.
fn half_white(ff: &Ffmpeg, dir: &Path) -> PathBuf {
    picture(
        ff,
        dir,
        "half.png",
        "200x100",
        ["255", "255", "255", "if(lt(X,W/2),255,0)"],
    )
}

/// An image overlay of `file` from `at` for `len` seconds, in `rect`.
fn image(ff: &Ffmpeg, file: &Path, at: f64, len: f64, rect: Rect) -> OverlayClip {
    let media = ff.overlay_media(file, &CancelFlag::new()).unwrap();
    let mut o = OverlayClip::image(file, media, at, len, rect);
    o.id = 1;
    o
}

/// The part of the overlay (contained in `rect` on a `dw` x `dh` picture) at fractions of its
/// own width and height.
fn part(rect: Rect, dw: f64, dh: f64, aspect: f64, f: (f64, f64, f64, f64)) -> Rect {
    let (sw, sh) = (rect.w * dw, rect.h * dh);
    let w = sw.min(sh * aspect);
    let h = w / aspect;
    let x = rect.x * dw + (sw - w) / 2.0;
    let y = rect.y * dh + (sh - h) / 2.0;
    Rect::new(
        (x + f.0 * w) / dw,
        (y + f.1 * h) / dh,
        f.2 * w / dw,
        f.3 * h / dh,
    )
}

fn export_over(ff: &Ffmpeg, src: &Path, out: &Path, o: &OverlayClip, precision: Precision) -> Case {
    export_with(ff, src, out, &[(0.0, 20.0)], precision, &[], |opt| {
        opt.overlays = vec![o.clone()]
    })
}

/// An image is drawn where and when it is asked, its transparent half leaves the video as it
/// was, and nothing outside its time or its rectangle changes. Exact and smart exports alike.
#[test]
fn an_image_is_drawn_with_its_own_transparency_for_its_time() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = pattern_clip(&ff, dir.path(), "mp4", 0, true);
    let before = fs::read(&src).unwrap();
    let png = half_white(&ff, dir.path());
    let rect = Rect::new(0.3, 0.2, 0.4, 0.5);
    let o = image(&ff, &png, 5.0, 4.0, rect);
    assert_eq!((o.media.width, o.media.height), (200, 100));
    assert!(!o.media.has_audio && o.is_still());
    for precision in [Precision::Fast, Precision::Exact] {
        let out = tempfile::tempdir().unwrap();
        let case = export_over(&ff, &src, out.path(), &o, precision);
        assert_in_step(&case);
        assert_eq!(decode_errors(&ff, &case.result.path), "");
        let frames = [100, 149, 150, 200, 269, 270, 330];
        let (w, h, a) = gray_frames(&ff, &src, &frames);
        let (_, _, b) = gray_frames(&ff, &case.result.path, &frames);
        let white = part(rect, w as f64, h as f64, 2.0, (0.05, 0.1, 0.4, 0.8));
        let clear = part(rect, w as f64, h as f64, 2.0, (0.55, 0.1, 0.4, 0.8));
        for (i, &n) in frames.iter().enumerate() {
            let t = n as f64 / FPS;
            if (5.0..9.0).contains(&(t + 1e-6)) {
                let on = mean(w, h, &b[i], white);
                assert!(on > 245.0, "{precision:?} frame {n}: white reads {on}");
                let d = diff(w, h, &a[i], &b[i], clear);
                assert!(
                    d < SAME,
                    "{precision:?} frame {n}: the clear half changed by {d}"
                );
            } else {
                let d = diff(w, h, &a[i], &b[i], WHOLE);
                assert!(
                    d < SAME,
                    "{precision:?} frame {n}: changed by {d} outside its time"
                );
            }
        }
    }
    assert_eq!(fs::read(&src).unwrap(), before, "the source was modified");
}

/// Opacity multiplies the picture's own alpha; rounded corners cut the corners of what shows.
#[test]
fn opacity_and_corners_work_on_the_pictures_own_alpha() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = pattern_clip(&ff, dir.path(), "mp4", 0, true);
    // Opaque white all over.
    let png = picture(
        &ff,
        dir.path(),
        "white.png",
        "200x100",
        ["255", "255", "255", "255"],
    );
    let rect = Rect::new(0.2, 0.2, 0.6, 0.6);
    let mut half = image(&ff, &png, 2.0, 6.0, rect);
    half.opacity = 0.5;
    let out = tempfile::tempdir().unwrap();
    let case = export_over(&ff, &src, out.path(), &half, Precision::Exact);
    let (w, h, a) = gray_frames(&ff, &src, &[100]);
    let (_, _, b) = gray_frames(&ff, &case.result.path, &[100]);
    let inner = part(rect, w as f64, h as f64, 2.0, (0.2, 0.2, 0.6, 0.6));
    let (before, after) = (mean(w, h, &a[0], inner), mean(w, h, &b[0], inner));
    let want = (before + 255.0) / 2.0;
    assert!(
        (after - want).abs() < 8.0,
        "half opaque white over {before} should read about {want}, reads {after}"
    );

    let mut round = image(&ff, &png, 2.0, 6.0, rect);
    round.radius = overlay::MAX_RADIUS;
    let out = tempfile::tempdir().unwrap();
    let case = export_over(&ff, &src, out.path(), &round, Precision::Exact);
    let (_, _, c) = gray_frames(&ff, &case.result.path, &[100]);
    // The middle is white; the very corner of the picture's box shows the video.
    let middle = part(rect, w as f64, h as f64, 2.0, (0.4, 0.4, 0.2, 0.2));
    assert!(mean(w, h, &c[0], middle) > 245.0);
    let corner = part(rect, w as f64, h as f64, 2.0, (0.0, 0.0, 0.04, 0.08));
    let d = diff(w, h, &a[0], &c[0], corner);
    assert!(d < 12.0, "the corner is cut away, it differs by {d}");
}

/// Cropping a side takes it out of what shows: the left white half cut off leaves the clear half.
#[test]
fn a_crop_leaves_only_the_part_asked_for() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = pattern_clip(&ff, dir.path(), "mp4", 0, true);
    let png = half_white(&ff, dir.path());
    let rect = Rect::new(0.2, 0.2, 0.6, 0.6);
    let mut o = image(&ff, &png, 2.0, 6.0, rect);
    o.crop = Crop {
        left: 0.5,
        ..Crop::default()
    };
    assert!((o.shown_aspect() - 1.0).abs() < 1e-9, "100x100 left");
    let out = tempfile::tempdir().unwrap();
    let case = export_over(&ff, &src, out.path(), &o, Precision::Exact);
    let (w, h, a) = gray_frames(&ff, &src, &[100]);
    let (_, _, b) = gray_frames(&ff, &case.result.path, &[100]);
    // What is left is the clear half, drawn as a square in the middle of the rectangle.
    let all = part(rect, w as f64, h as f64, 1.0, (0.0, 0.0, 1.0, 1.0));
    let d = diff(w, h, &a[0], &b[0], all);
    assert!(
        d < SAME,
        "only transparency is left, the video shows (differs by {d})"
    );
    // Cropped the other side the white half stays and fills the square.
    o.crop = Crop {
        right: 0.5,
        ..Crop::default()
    };
    let out = tempfile::tempdir().unwrap();
    let case = export_over(&ff, &src, out.path(), &o, Precision::Exact);
    let (_, _, c) = gray_frames(&ff, &case.result.path, &[100]);
    let inner = part(rect, w as f64, h as f64, 1.0, (0.1, 0.1, 0.8, 0.8));
    assert!(mean(w, h, &c[0], inner) > 245.0);
}

/// A fade in and a fade out: the picture is mostly the video at the start and the end, white in
/// the middle. A slide moves it, a zoom makes it grow.
#[test]
fn animations_fade_slide_and_zoom() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = pattern_clip(&ff, dir.path(), "mp4", 0, true);
    let png = picture(
        &ff,
        dir.path(),
        "white.png",
        "200x100",
        ["255", "255", "255", "255"],
    );
    let rect = Rect::new(0.2, 0.3, 0.6, 0.4);
    let mut o = image(&ff, &png, 4.0, 4.0, rect);
    o.anim = Anim {
        enter: AnimKind::Fade,
        exit: AnimKind::Fade,
        enter_secs: 1.0,
        exit_secs: 1.0,
    };
    let out = tempfile::tempdir().unwrap();
    let case = export_over(&ff, &src, out.path(), &o, Precision::Exact);
    let frames = [121, 135, 150, 165, 200, 225, 239];
    let (w, h, a) = gray_frames(&ff, &src, &frames);
    let (_, _, b) = gray_frames(&ff, &case.result.path, &frames);
    let inner = part(rect, w as f64, h as f64, 2.0, (0.1, 0.1, 0.8, 0.8));
    let level = |i: usize| {
        // 0: the video's own, 1: white.
        let (v, x) = (mean(w, h, &a[i], inner), mean(w, h, &b[i], inner));
        (x - v) / (255.0 - v)
    };
    assert!(level(0) < 0.15, "starts as the video: {}", level(0));
    assert!((level(1) - 0.5).abs() < 0.2, "half in: {}", level(1));
    assert!(level(2) > 0.9 && level(3) > 0.9 && level(4) > 0.9, "full");
    assert!((level(5) - 0.5).abs() < 0.25, "half out: {}", level(5));
    assert!(level(6) < 0.15, "ends as the video: {}", level(6));

    // Sliding up: while it comes in it is lower than where it settles; the white is below
    // the rectangle's bottom edge at the start and gone from there at the end.
    let mut slid = image(&ff, &png, 4.0, 4.0, rect);
    slid.anim = Anim {
        enter: AnimKind::Up,
        exit: AnimKind::None,
        enter_secs: 1.0,
        exit_secs: 0.5,
    };
    let out = tempfile::tempdir().unwrap();
    let case = export_over(&ff, &src, out.path(), &slid, Precision::Exact);
    let (_, _, c) = gray_frames(&ff, &case.result.path, &[121, 180]);
    let below = Rect::new(0.2, rect.y + rect.h + 0.02, 0.6, 0.06);
    let (_, _, v) = gray_frames(&ff, &src, &[121, 180]);
    assert!(
        mean(w, h, &c[0], below) > mean(w, h, &v[0], below) + 25.0,
        "at its start it hangs below its rectangle"
    );
    assert!(
        diff(w, h, &c[1], &v[1], below) < SAME,
        "once in it stays inside its rectangle"
    );

    // Zooming: at the start it is smaller than its rectangle's inner part.
    let mut zoomed = image(&ff, &png, 4.0, 4.0, rect);
    zoomed.anim = Anim {
        enter: AnimKind::Zoom,
        exit: AnimKind::None,
        enter_secs: 1.0,
        exit_secs: 0.5,
    };
    let out = tempfile::tempdir().unwrap();
    let case = export_over(&ff, &src, out.path(), &zoomed, Precision::Exact);
    let (_, _, z) = gray_frames(&ff, &case.result.path, &[121, 180]);
    let edge = part(rect, w as f64, h as f64, 2.0, (0.0, 0.4, 0.06, 0.2));
    assert!(
        diff(w, h, &z[0], &v[0], edge) < SAME,
        "small at its start: the edge is the video's"
    );
    assert!(mean(w, h, &z[1], edge) > 245.0, "full size once in");
}

/// The same picture and graph the editor's player gets, in mpv, shows what the export shows.
#[test]
fn the_players_graph_draws_an_image_as_the_export_does() {
    let Some(ff) = tools() else { return };
    if !has_mpv() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = pattern_clip(&ff, dir.path(), "mp4", 0, true);
    let png = half_white(&ff, dir.path());
    let rect = Rect::new(0.3, 0.2, 0.4, 0.5);
    let mut o = image(&ff, &png, 5.0, 4.0, rect);
    o.radius = 0.1;
    o.anim.enter = AnimKind::Fade;
    let index = index_of(&ff, &src);
    let pic = Picture::coded(&index.streams[index.main_video().unwrap()]);
    let tracks = preview_tracks(std::slice::from_ref(&o));
    assert_eq!(tracks[0].url, s(&png), "the file as it is");
    let graph = preview_graph(&[], std::slice::from_ref(&o), &tracks, &pic)
        .replace("[main]", "[vid1]")
        .replace("[ext0]", "[vid2]");
    let extra = vec![
        format!("--external-file={}", tracks[0].url),
        format!("--lavfi-complex={graph}"),
    ];
    let out = tempfile::tempdir().unwrap();
    let case = export_over(&ff, &src, out.path(), &o, Precision::Fast);
    let (w, h) = (640, 360);
    let white = part(rect, w as f64, h as f64, 2.0, (0.05, 0.1, 0.4, 0.8));
    for t in [6.0, 7.5] {
        let shown = mpv_frame(&ff, &src, &extra, t, dir.path());
        let exported = mpv_frame(&ff, &case.result.path, &[], t, dir.path());
        let d = diff(w, h, &shown, &exported, WHOLE);
        assert!(d < 3.0, "at {t}: the player and the export differ by {d}");
        assert!(
            mean(w, h, &shown, white) > 240.0,
            "at {t}: white in the player"
        );
    }
    // Before its time the player shows the video.
    let shown = mpv_frame(&ff, &src, &extra, 3.0, dir.path());
    let plain = mpv_frame(&ff, &src, &[], 3.0, dir.path());
    assert!(diff(w, h, &shown, &plain, WHOLE) < SAME);
}

/// A text overlay is an image of its words once the app has drawn it: it needs a file and a
/// size to be drawn, and keeps the words it was made from.
#[test]
fn a_text_overlay_waits_for_its_picture() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = pattern_clip(&ff, dir.path(), "mp4", 0, true);
    let spec = TextSpec::title("Hello");
    let mut o = OverlayClip::text(spec, 2.0, 3.0, Rect::new(0.3, 0.4, 0.4, 0.2));
    o.id = 1;
    assert_eq!(o.content, Content::Text);
    assert!(o.is_valid() && !o.is_drawable(), "no picture yet");
    // Nothing to draw: an export is the plain video.
    let out = tempfile::tempdir().unwrap();
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(0.0, 20.0)],
        Precision::Fast,
        &[],
        |opt| opt.overlays = vec![o.clone()],
    );
    assert!(case.plan.identity, "{:?}", case.plan.video_pieces);
    // Given its picture, it is drawn.
    let png = half_white(&ff, dir.path());
    o.file = png;
    o.media = OverlayMedia {
        width: 200,
        height: 100,
        ..OverlayMedia::default()
    };
    assert!(o.is_drawable());
    let out = tempfile::tempdir().unwrap();
    let case = export_over(&ff, &src, out.path(), &o, Precision::Fast);
    assert!(!case.plan.identity);
}

/// Every kind of chain is a graph ffmpeg accepts: each fit, crops, borders, corners, opacity,
/// every animation, turned pictures, 10 bit frames, a moving rectangle.
#[test]
fn every_still_chain_runs_in_ffmpeg() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let png = half_white(&ff, dir.path());
    let media = |rotation: f64| OverlayMedia {
        width: 200,
        height: 100,
        rotation,
        ..OverlayMedia::default()
    };
    let kinds = [
        AnimKind::None,
        AnimKind::Fade,
        AnimKind::Up,
        AnimKind::Down,
        AnimKind::Left,
        AnimKind::Right,
        AnimKind::Zoom,
    ];
    let mut clips = Vec::new();
    for (k, enter) in kinds.iter().enumerate() {
        let mut o = OverlayClip::image(
            &png,
            media(0.0),
            0.1,
            0.9,
            Rect::new(0.31, 0.12, 0.33, 0.51),
        );
        o.anim = Anim {
            enter: *enter,
            exit: kinds[(k + 3) % kinds.len()],
            enter_secs: 0.3,
            exit_secs: 0.3,
        };
        o.fit = [
            overlay::Fit::Contain,
            overlay::Fit::Cover,
            overlay::Fit::Stretch,
        ][k % 3];
        o.radius = 0.2 * (k % 2) as f64;
        o.opacity = if k % 3 == 0 { 0.7 } else { 1.0 };
        o.border = (k % 4 == 1).then_some(overlay::Border {
            width: 3.0,
            rgba: [255, 255, 255, 255],
        });
        o.crop = Crop {
            left: 0.1 * (k % 3) as f64,
            top: 0.05,
            right: 0.0,
            bottom: 0.1 * (k % 2) as f64,
        };
        o.motion = k % 2 == 0;
        if o.motion {
            o.keyframes.push(vuna_videoedit::mask::MaskKey::at(
                0.8,
                Rect::new(0.5, 0.41, 0.49, 0.57),
            ));
        }
        clips.push(o);
    }
    // A turned picture.
    clips.push(OverlayClip::image(
        &png,
        media(-90.0),
        0.0,
        1.0,
        Rect::new(0.1, 0.1, 0.5, 0.5),
    ));
    for (size, fmt, ten, turns) in [
        ("641x361", "yuv420p", false, 1u8),
        ("320x240", "yuv420p10le", true, 0),
        ("361x641", "yuv420p", false, 3),
        ("360x640", "yuv420p", false, 2),
    ] {
        let (w, hgt) = size.split_once('x').unwrap();
        let pic = Picture {
            width: w.parse().unwrap(),
            height: hgt.parse().unwrap(),
            quarter_turns: turns,
            ten_bit: ten,
            mirrored: false,
        };
        for clip in &clips {
            let src = overlay::Source {
                clip,
                input: "[1:v]".into(),
                shift: 0.0,
            };
            let chain =
                overlay::labelled_chain(&[src], &pic, 0.0, None, "[0:v]", "[out]", "t").unwrap();
            let (ok, _, err) = run(
                &ff,
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("testsrc2=s={size}:r=10:d=1,format={fmt}"),
                    "-i",
                    s(&png),
                    "-filter_complex",
                    &chain,
                    "-map",
                    "[out]",
                    "-f",
                    "null",
                    "-",
                ],
            );
            assert!(
                ok,
                "{size} {:?}: {}\n{chain}",
                clip.anim,
                String::from_utf8_lossy(&err)
            );
        }
    }
}
