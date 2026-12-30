//! Masks drawn by real exports, on synthetic clips made here with lavfi. A test skips itself
//! (with a note on stderr) when ffmpeg or libx264 is missing.

mod common;

use common::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use vuna_videoedit::audio::EDGE_FADE;
use vuna_videoedit::mask::{Rect, filter_chain};
use vuna_videoedit::{
    AudioClip, AudioTimeline, Backend, CancelFlag, ClipKind, ClipMode, ExportRequest, Ffmpeg, Mask,
    MaskKind, MaskShape, Picture, PlanOptions, Precision, StreamKind, VideoPiece, encoded_seconds,
    plan_with_masks,
};

const W: usize = 640;
const H: usize = 360;

/// The main video ([`pattern_clip`]) with its tone.
fn clip(ff: &Ffmpeg, dir: &Path, container: &str, rotation: i32) -> PathBuf {
    pattern_clip(ff, dir, container, rotation, false)
}

/// Changed: well above what re-encoding alone does. Unchanged: below it.
const CHANGED: f64 = 12.0;
const SAME: f64 = 4.0;

fn mosaic(start: f64, end: f64, r: Rect) -> Mask {
    Mask::new(1, MaskKind::Mosaic { block: 20.0 }, start, end, r)
}

/// One frame as mpv shows it with `vf` as its video filter (as the editor sets it).
fn mpv_vf(ff: &Ffmpeg, src: &Path, vf: &str, start: f64, dir: &Path) -> Vec<u8> {
    mpv_frame(ff, src, &[format!("--vf={vf}")], start, dir)
}

#[test]
fn a_still_mosaic_changes_its_region_only_and_copies_every_other_gop() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = clip(&ff, dir.path(), "mp4", 0);
    let before = fs::read(&src).unwrap();
    let out = tempfile::tempdir().unwrap();
    let r = Rect::new(0.25, 0.25, 0.25, 0.25);
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(0.0, 100.0)],
        Precision::Fast,
        &[mosaic(5.0, 7.0, r)],
        |_| {},
    );
    // Only the GOPs from 4 s to 8 s are made again.
    let enc: Vec<(f64, f64)> = case
        .plan
        .video_pieces
        .iter()
        .filter_map(|p| match p {
            VideoPiece::Encode { start, end, .. } => Some((*start, *end)),
            _ => None,
        })
        .collect();
    assert_eq!(enc.len(), 1, "{:?}", case.plan.video_pieces);
    assert!(
        (enc[0].0 - 4.0).abs() < 0.02 && (enc[0].1 - 8.0).abs() < 0.02,
        "{enc:?}"
    );
    assert!((encoded_seconds(&case.plan) - 4.0).abs() < 0.05);
    assert_in_step(&case);
    assert_eq!(decode_errors(&ff, &case.result.path), "");
    let v = case.index.main_video().unwrap();
    assert!((span(&case.index, v) - 20.0).abs() < 0.05);

    // Inside the time and the region: changed. Outside the region: as it was. Before and after
    // the mask in the re-encoded GOPs: as it was.
    let frames = [100, 130, 150, 180, 209, 215, 300];
    let (w, h, a) = gray_frames(&ff, &src, &frames);
    let (_, _, b) = gray_frames(&ff, &case.result.path, &frames);
    let outside = Rect::new(0.6, 0.6, 0.35, 0.35);
    for (i, &n) in frames.iter().enumerate() {
        let masked = (150..210).contains(&n);
        let inside = diff(w, h, &a[i], &b[i], r);
        let rest = diff(w, h, &a[i], &b[i], outside);
        assert!(rest < SAME, "frame {n}: outside changed by {rest}");
        if masked {
            assert!(
                inside > CHANGED,
                "frame {n}: inside changed by only {inside}"
            );
        } else {
            assert!(inside < SAME, "frame {n}: inside changed by {inside}");
        }
    }

    // The copied GOPs decode to exactly the same pictures, and their packets hold the same
    // coded pictures, byte for byte.
    let (fa, fb) = (
        frame_hashes(&ff, &src),
        frame_hashes(&ff, &case.result.path),
    );
    assert_eq!(fa.len(), fb.len());
    for k in (0..120).chain(240..fa.len()) {
        assert_eq!(fa[k], fb[k], "frame {k} of a copied GOP differs");
    }
    assert!((120..240).any(|k| fa[k] != fb[k]), "nothing was re-encoded");
    let (pa, pb) = (packets(&ff, &src), packets(&ff, &case.result.path));
    let tb = case.index.streams[v].time_base.unwrap();
    let pick = |p: &[(i64, String, String)], tbp: vuna_videoedit::TimeBase| {
        let mut v: Vec<(i64, String, String)> = p
            .iter()
            .map(|(pts, size, hash)| {
                (
                    (tbp.secs(*pts) * 30.0).round() as i64,
                    size.clone(),
                    hash.clone(),
                )
            })
            .filter(|(f, _, _)| {
                let t = *f as f64 / 30.0;
                !(3.99..8.0).contains(&t)
            })
            .collect();
        v.sort();
        v
    };
    let src_index = index_of(&ff, &src);
    let stb = src_index.streams[src_index.main_video().unwrap()]
        .time_base
        .unwrap();
    assert_eq!(pick(&pa, stb), pick(&pb, tb));
    assert_eq!(fs::read(&src).unwrap(), before, "the source was modified");
}

/// The frame numbers at the edges of a mask from 5 s to 6 s at 30 fps, and whether each is
/// masked.
const EDGES: [(usize, bool); 5] = [
    (148, false),
    (149, false),
    (150, true),
    (179, true),
    (180, false),
];

fn assert_edges(ff: &Ffmpeg, src: &Path, out: &Path, r: Rect) {
    let n: Vec<usize> = EDGES.iter().map(|e| e.0).collect();
    let (w, h, a) = gray_frames(ff, src, &n);
    let (_, _, b) = gray_frames(ff, out, &n);
    for (i, &(k, masked)) in EDGES.iter().enumerate() {
        let d = diff(w, h, &a[i], &b[i], r);
        if masked {
            assert!(d > CHANGED, "frame {k} should be masked: {d}");
        } else {
            assert!(d < SAME, "frame {k} should not be masked: {d}");
        }
    }
}

#[test]
fn the_mask_starts_and_ends_on_the_right_frame_in_every_mode_and_container() {
    let Some(ff) = tools() else { return };
    let r = Rect::new(0.1, 0.5, 0.3, 0.3);
    for container in ["mp4", "ts"] {
        let dir = tempfile::tempdir().unwrap();
        let src = clip(&ff, dir.path(), container, 0);
        for precision in [Precision::Fast, Precision::Exact] {
            let out = tempfile::tempdir().unwrap();
            // The end is trimmed, so the parts without the mask are no plain copy either.
            let keep = [(0.0, 19.5)];
            let case = export_with(
                &ff,
                &src,
                out.path(),
                &keep,
                precision,
                &[Mask::new(1, MaskKind::Blur { sigma: 12.0 }, 5.0, 6.0, r)],
                |_| {},
            );
            assert_in_step(&case);
            assert_edges(&ff, &src, &case.result.path, r);
        }
    }
}

#[test]
fn rotated_videos_are_masked_where_the_viewer_sees_it() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = clip(&ff, dir.path(), "mp4", 90);
    // The top left of the upright picture (which is 360 wide and 640 high).
    let r = Rect::new(0.05, 0.05, 0.4, 0.3);
    let elsewhere = Rect::new(0.55, 0.6, 0.4, 0.35);
    for precision in [Precision::Fast, Precision::Exact] {
        let out = tempfile::tempdir().unwrap();
        let case = export_with(
            &ff,
            &src,
            out.path(),
            &[(0.0, 100.0)],
            precision,
            &[mosaic(5.0, 7.0, r)],
            |_| {},
        );
        let (w, h, a) = gray_frames(&ff, &src, &[180]);
        let (w2, h2, b) = gray_frames(&ff, &case.result.path, &[180]);
        assert_eq!((w, h), (H, W), "the source is shown upright");
        assert_eq!((w2, h2), (w, h), "{precision:?}: shown the same way");
        let inside = diff(w, h, &a[0], &b[0], r);
        let rest = diff(w, h, &a[0], &b[0], elsewhere);
        assert!(inside > CHANGED, "{precision:?}: inside {inside}");
        assert!(rest < SAME, "{precision:?}: elsewhere {rest}");
    }
}

#[test]
fn a_solid_colour_is_that_colour_and_the_picker_reads_the_source() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = clip(&ff, dir.path(), "mp4", 0);
    let out = tempfile::tempdir().unwrap();
    let r = Rect::new(0.4, 0.4, 0.2, 0.2);
    let m = Mask::new(
        1,
        MaskKind::Solid {
            rgba: [40, 200, 90, 255],
        },
        2.0,
        3.0,
        r,
    );
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(0.0, 100.0)],
        Precision::Fast,
        &[m],
        |_| {},
    );
    assert_in_step(&case);
    let frame = ff
        .frame_at(&case.result.path, 2.5, &CancelFlag::new())
        .unwrap();
    assert_eq!((frame.width, frame.height), (W as u32, H as u32));
    let got = frame.sample(0.5, 0.5, 2).unwrap();
    for (g, want) in got.iter().zip([40u8, 200, 90]) {
        assert!(g.abs_diff(want) <= 12, "{got:?}");
    }
    // The picker reads the file, not a picture with masks on it.
    let plain = made(
        &ff,
        dir.path(),
        "plain.mp4",
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=0x3366CC:s=320x180:r=30:d=2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ],
    );
    let f = ff.frame_at(&plain, 1.0, &CancelFlag::new()).unwrap();
    let c = f.sample(0.3, 0.7, 1).unwrap();
    for (g, want) in c.iter().zip([0x33u8, 0x66, 0xCC]) {
        assert!(g.abs_diff(want) <= 6, "{c:?}");
    }
}

/// A smart cut with a head to re-encode, a mask across the removed part and a take replacing a
/// second before it, in one export: the mask is drawn where it was put on both sides of the
/// cut, the take is heard in its place with the original around it and after the cut, and the
/// sound ends with the picture.
#[test]
fn cuts_and_masks_together() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = clip(&ff, dir.path(), "mp4", 0);
    let before = fs::read(&src).unwrap();
    if let Err(why) = ff.supports(Precision::Smart, &index_of(&ff, &src)) {
        vuna_core::tools_missing(&why.to_string());
        return;
    }
    let wav = tone_wav(&ff, dir.path(), "take.wav", 1.0, 1000);
    let mut take = AudioClip::new(&wav, 1.0, 4.0, ClipKind::Recording);
    take.mode = ClipMode::Replace;
    let mut audio = AudioTimeline::default();
    audio.add(take);
    let out = tempfile::tempdir().unwrap();
    let r = Rect::new(0.2, 0.2, 0.3, 0.3);
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(1.5, 6.5), (12.3, 18.0)],
        Precision::Smart,
        &[mosaic(5.0, 13.0, r)],
        |o| o.audio = Some(audio),
    );
    let plan = &case.plan;
    assert_eq!(plan.precision, Precision::Smart);
    assert!(plan.audio_mix.is_some());
    assert_in_step(&case);
    assert_eq!(fs::read(&src).unwrap(), before, "the source was modified");
    assert_eq!(decode_errors(&ff, &case.result.path), "");
    let v = case.index.main_video().unwrap();
    assert!((span(&case.index, v) - plan.duration).abs() < 0.05);
    // 5.0 s of the source is output 3.5 s (frame 105); 12.3 s is output 5.0 s (frame 150).
    let (w, h, b) = gray_frames(&ff, &case.result.path, &[90, 105, 150, 170]);
    let (_, _, a) = gray_frames(&ff, &src, &[135, 150, 369, 389]);
    assert!(diff(w, h, &a[0], &b[0], r) < SAME, "before the mask");
    assert!(diff(w, h, &a[1], &b[1], r) > CHANGED);
    assert!(diff(w, h, &a[2], &b[2], r) > CHANGED);
    assert!(diff(w, h, &a[3], &b[3], r) > CHANGED);
    // The sound: the take in its place, the original around it and after the cut.
    let x = samples(&ff, &case.result.path);
    assert_original(&x, out_time(plan, 2.0));
    assert_clip_alone(&x, out_time(plan, 4.5));
    assert_original(&x, out_time(plan, 5.5));
    assert_original(&x, out_time(plan, 14.0));
    let want = out_time(plan, 4.0) + EDGE_FADE / 2.0;
    let at = onset(&x, want);
    assert!((at - want).abs() < 0.004, "{at} against {want}");
    let (sa, sv) = (
        span_of(&case.index, StreamKind::Audio),
        span_of(&case.index, StreamKind::Video),
    );
    assert!((sa - sv).abs() < 0.04, "audio {sa} video {sv}");
}

/// The player draws what the export draws: the editor's `vf` string (mpv's quoting, the
/// export's chain on the frames as decoded, mpv's time) on a turned clip, a moving rounded mask.
#[test]
fn the_players_filter_draws_what_the_export_draws() {
    let Some(ff) = tools() else { return };
    if !has_mpv() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = clip(&ff, dir.path(), "mp4", 90);
    let a = Rect::new(0.1, 0.1, 0.4, 0.3);
    let b = Rect::new(0.45, 0.55, 0.45, 0.3);
    let mut m = mosaic(4.0, 9.0, a);
    m.shape = MaskShape::Rounded;
    m.insert_key(5.0, a);
    m.insert_key(7.0, b);
    let index = index_of(&ff, &src);
    let pic = Picture::coded(&index.streams[index.main_video().unwrap()]);
    let chain = filter_chain(std::slice::from_ref(&m), &pic, 0.0, None).unwrap();
    let vf = vuna_videoedit::mask::player_vf(&chain);
    let out = tempfile::tempdir().unwrap();
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(0.0, 100.0)],
        Precision::Fast,
        &[m],
        |_| {},
    );
    // 6 s (a keyframe, where mpv lands exactly): the mask halfway between its two places.
    let (w, h) = (H, W);
    let middle = Rect::new(0.275 + 0.4 * 0.25, 0.325 + 0.3 * 0.25, 0.4 * 0.5, 0.3 * 0.5);
    let far = Rect::new(0.0, 0.85, 0.3, 0.15);
    let masked = mpv_vf(&ff, &src, &vf, 6.0, dir.path());
    let plain = mpv_vf(&ff, &src, "", 6.0, dir.path());
    let exported = mpv_vf(&ff, &case.result.path, "", 6.0, dir.path());
    assert_eq!(masked.len(), w * h, "shown upright");
    assert!(
        diff(w, h, &masked, &plain, middle) > CHANGED,
        "the player draws the mask"
    );
    assert!(
        diff(w, h, &masked, &plain, far) < SAME,
        "and nothing elsewhere"
    );
    let same = diff(w, h, &masked, &exported, middle);
    assert!(same < SAME, "the export draws the same: {same}");
    assert!(diff(w, h, &masked, &exported, Rect::new(0.0, 0.0, 1.0, 1.0)) < SAME);
    // Outside the mask's time the player shows the picture as it is.
    let before = mpv_vf(&ff, &src, &vf, 2.0, dir.path());
    let plain_before = mpv_vf(&ff, &src, "", 2.0, dir.path());
    assert!(diff(w, h, &before, &plain_before, a) < 0.5);
}

/// Four masks of every kind at once (a moving mosaic, a feathered rounded colour, a still blur and
/// a still colour): the chain of them all must be a graph ffmpeg accepts, also turned.
fn every_kind() -> [Mask; 4] {
    let mut moving = mosaic(0.2, 0.8, Rect::new(0.1, 0.1, 0.3, 0.3));
    moving.insert_key(0.6, Rect::new(0.5, 0.5, 0.45, 0.45));
    let mut rounded = Mask::new(
        2,
        MaskKind::Solid {
            rgba: [255, 255, 255, 200],
        },
        0.0,
        1.0,
        Rect::new(0.0, 0.0, 1.0, 1.0),
    );
    rounded.shape = MaskShape::Rounded;
    rounded.feather = 4.0;
    let still_blur = Mask::new(
        3,
        MaskKind::Blur { sigma: 30.0 },
        0.0,
        1.0,
        Rect::new(0.9, 0.9, 0.1, 0.1),
    );
    let still_solid = Mask::new(
        4,
        MaskKind::Solid {
            rgba: [0, 0, 0, 255],
        },
        0.0,
        1.0,
        Rect::new(0.5, 0.0, 0.5, 0.5),
    );
    [moving, rounded, still_blur, still_solid]
}

/// Over a region of a gray `w`x`h` frame: the mean difference of horizontal neighbours, the
/// share of all that difference found in the largest eighth of the differences (near 1 for the
/// steps of a mosaic, low for a smooth blur), the standard deviation.
fn texture(w: usize, h: usize, g: &[u8], r: Rect) -> (f64, f64, f64) {
    let (x0, x1) = ((r.x * w as f64) as usize, ((r.x + r.w) * w as f64) as usize);
    let (y0, y1) = ((r.y * h as f64) as usize, ((r.y + r.h) * h as f64) as usize);
    let mut diffs = Vec::new();
    let mut vals = Vec::new();
    for y in y0..y1.min(h) {
        for x in x0..x1.min(w) - 1 {
            let (a, b) = (f64::from(g[y * w + x]), f64::from(g[y * w + x + 1]));
            diffs.push((a - b).abs());
            vals.push(a);
        }
    }
    let total: f64 = diffs.iter().sum();
    diffs.sort_by(|a, b| b.total_cmp(a));
    let top: f64 = diffs.iter().take(diffs.len() / 8).sum();
    let mean = vals.iter().sum::<f64>() / vals.len() as f64;
    let var = vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / vals.len() as f64;
    (
        total / diffs.len() as f64,
        if total > 0.0 { top / total } else { 1.0 },
        var.sqrt(),
    )
}

/// One frame (at `t`) of fine checks on a slow wave, `size` and `fmt`, through `vf`, gray.
fn filtered_frame(ff: &Ffmpeg, size: &str, fmt: &str, vf: Option<&str>, t: f64) -> Vec<u8> {
    let src = format!(
        "nullsrc=s={size}:r=10:d=3,format=yuv420p,geq=lum='128+60*sin(2*PI*X/64)+45*(2*mod(floor(X/2)+floor(Y/2),2)-1)':cb=128:cr=128,format={fmt}"
    );
    // 10 bit frames are read as 10 bit gray and shifted (a conversion to 8 bit would dither).
    let ten = fmt.contains("10");
    let gray = if ten { "gray10le" } else { "gray" };
    let chain = match vf {
        Some(v) => format!("{v},trim=start={t},format={gray}"),
        None => format!("trim=start={t},format={gray}"),
    };
    let raw = ffmpeg_out(
        ff,
        &[
            "-f",
            "lavfi",
            "-i",
            &src,
            "-vf",
            &chain,
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-",
        ],
    );
    if ten {
        raw.chunks(2)
            .map(|p| (u16::from_le_bytes([p[0], p[1]]) >> 2) as u8)
            .collect()
    } else {
        raw
    }
}

/// Every style on every shape, still and moving, on odd and 10 bit frames (an even one is the
/// other tests' every day): a mosaic is flat blocks, a blur is smooth and keeps the wave, a
/// colour is that colour; a rounded rectangle and an ellipse leave the box's corner; a box
/// reaching the edge of an odd sized frame covers its last column and row. And the chain of
/// every kind at once on a turned picture of each size is a graph ffmpeg accepts.
#[test]
fn every_style_and_shape_draws_what_it_should() {
    let Some(ff) = tools() else { return };
    for (size, fmt, ten) in [
        ("641x361", "yuv420p", false),
        ("320x240", "yuv420p10le", true),
    ] {
        let (w, h) = size.split_once('x').unwrap();
        let (w, h): (usize, usize) = (w.parse().unwrap(), h.parse().unwrap());
        let pic = Picture {
            width: w as u32,
            height: h as u32,
            quarter_turns: 0,
            ten_bit: ten,
            mirrored: false,
        };
        let turned = Picture {
            quarter_turns: 1,
            ..pic
        };
        let chain = filter_chain(&every_kind(), &turned, 0.0, None).unwrap();
        ffmpeg(
            &ff,
            &[
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc2=s={size}:r=10:d=1,format={fmt}"),
                "-vf",
                &chain,
                "-f",
                "null",
                "-",
            ],
        );
        let plain = filtered_frame(&ff, size, fmt, None, 1.0);
        assert_eq!(plain.len(), w * h);
        // To the bottom right corner, so the odd frame's last column and row are inside.
        let place = Rect::new(0.5, 0.5, 0.5, 0.5);
        let core = Rect::new(0.65, 0.65, 0.2, 0.2);
        let corner = Rect::new(0.5, 0.5, 4.0 / w as f64, 4.0 / h as f64);
        let (src_d, _, _) = texture(w, h, &plain, core);
        assert!(src_d > 30.0, "{size}: the source has fine checks");
        for kind in [
            MaskKind::Mosaic { block: 16.0 },
            MaskKind::Blur { sigma: 12.0 },
            MaskKind::Solid {
                rgba: [40, 200, 90, 255],
            },
        ] {
            for shape in [MaskShape::Rect, MaskShape::Rounded, MaskShape::Ellipse] {
                for moving in [false, true] {
                    let mut m = Mask::new(1, kind, 0.0, 3.0, place);
                    m.shape = shape;
                    if moving {
                        // From the top left at 0 s to the bottom right at 1 s, there at 1 s.
                        m.insert_key(0.0, Rect::new(0.0, 0.0, 0.5, 0.5));
                        m.insert_key(1.0, place);
                    }
                    let what = format!("{size} {kind:?} {shape:?} moving {moving}");
                    let chain = filter_chain(std::slice::from_ref(&m), &pic, 0.0, None)
                        .unwrap_or_else(|| panic!("{what}: no chain"));
                    let f = filtered_frame(&ff, size, fmt, Some(&chain), 1.0);
                    let (d, eq, sd) = texture(w, h, &f, core);
                    match kind {
                        MaskKind::Mosaic { .. } => assert!(
                            d < 8.0 && eq > 0.7 && sd > 8.0,
                            "{what}: not a mosaic: {d} {eq} {sd}"
                        ),
                        MaskKind::Blur { .. } => assert!(
                            d < 8.0 && eq < 0.5 && sd > 8.0,
                            "{what}: not a blur: {d} {eq} {sd}"
                        ),
                        MaskKind::Solid { .. } => {
                            assert!(d < 2.0 && sd < 3.0, "{what}: not one colour: {d} {sd}");
                        }
                        MaskKind::Zoom => unreachable!("not among the kinds tried here"),
                    }
                    // Outside: as it was.
                    let outside = Rect::new(0.05, 0.6, 0.3, 0.3);
                    let (od, _, _) = texture(w, h, &f, outside);
                    let (pd, _, _) = texture(w, h, &plain, outside);
                    assert!((od - pd).abs() < 3.0, "{what}: outside changed");
                    // The corner: covered by a rectangle only.
                    let (cd, _, _) = texture(w, h, &f, corner);
                    if shape == MaskShape::Rect {
                        assert!(cd < 20.0, "{what}: corner {cd}");
                    } else {
                        assert!(cd > 30.0, "{what}: the corner is the picture: {cd}");
                    }
                    // The last column and row (odd frames too): covered.
                    let (lx, ly) = (w - 1, h - 1);
                    let col: Vec<i32> = (h * 3 / 4..h - 2)
                        .map(|y| i32::from(f[y * w + lx]) - i32::from(plain[y * w + lx]))
                        .collect();
                    let row: Vec<i32> = (w * 3 / 4..w - 2)
                        .map(|x| i32::from(f[ly * w + x]) - i32::from(plain[ly * w + x]))
                        .collect();
                    if shape == MaskShape::Rect {
                        let changed = |v: &[i32]| v.iter().filter(|d| d.abs() > 10).count();
                        assert!(
                            changed(&col) * 3 > col.len(),
                            "{what}: last column not covered"
                        );
                        assert!(
                            changed(&row) * 3 > row.len(),
                            "{what}: last row not covered"
                        );
                    }
                }
            }
        }
    }
}

/// An MPEG-TS clip cut with a smart head inside a GOP, masks in the head and right after it:
/// the output's frames are the source's from the cut on (none missing, none twice) and the
/// masked moments are masked. ffmpeg's seek in a transport stream lands after the asked time.
#[test]
fn a_smart_cut_head_in_a_transport_stream_masks_the_right_frames() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = clip(&ff, dir.path(), "ts", 0);
    let out = tempfile::tempdir().unwrap();
    let r = Rect::new(0.1, 0.1, 0.3, 0.3);
    let solid = |id, a: f64, b: f64| {
        let mut m = Mask::new(
            id,
            MaskKind::Solid {
                rgba: [255, 255, 255, 255],
            },
            a,
            b,
            r,
        );
        m.shape = MaskShape::Rect;
        m
    };
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(1.5, 19.0)],
        Precision::Smart,
        &[solid(1, 1.5, 1.9), solid(2, 2.5, 3.3)],
        |_| {},
    );
    assert_in_step(&case);
    assert_eq!(decode_errors(&ff, &case.result.path), "");
    // Output frame k is source frame 45 + k.
    let out_frames = [0usize, 5, 11, 12, 14, 15, 29, 30, 50, 60, 120, 400];
    let src_frames: Vec<usize> = out_frames.iter().map(|k| k + 45).collect();
    let (w, h, b) = gray_frames(&ff, &case.result.path, &out_frames);
    let (_, _, a) = gray_frames(&ff, &src, &src_frames);
    let elsewhere = Rect::new(0.5, 0.5, 0.45, 0.45);
    for (i, &k) in out_frames.iter().enumerate() {
        let t = (k + 45) as f64 / 30.0;
        let rest = diff(w, h, &a[i], &b[i], elsewhere);
        assert!(
            rest < SAME,
            "output frame {k} is not source frame {}: {rest}",
            k + 45
        );
        let masked = (1.5..1.9).contains(&t) || (2.5..3.3).contains(&t);
        let inside = diff(w, h, &a[i], &b[i], r);
        if masked {
            assert!(
                inside > CHANGED,
                "frame {k} ({t} s) should be masked: {inside}"
            );
        } else {
            assert!(
                inside < SAME,
                "frame {k} ({t} s) should not be masked: {inside}"
            );
        }
    }
}

/// A video mirrored by its display matrix: no smart cut (its pieces could not be mirrored back),
/// an exact export masks what the viewer sees, and so does the player's filter.
#[test]
fn a_mirrored_video_is_masked_where_the_viewer_sees_it() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let base = clip(&ff, dir.path(), "mp4", 0);
    let src = derived(
        &ff,
        dir.path(),
        "mirrored.mp4",
        &base,
        &["-display_hflip"],
        &["-c", "copy"],
    );
    let index = index_of(&ff, &src);
    let v = index.main_video().unwrap();
    assert!(index.streams[v].mirrored);
    let r = Rect::new(0.05, 0.1, 0.3, 0.3);
    let m = mosaic(4.0, 8.0, r);
    for p in [Precision::Fast, Precision::Smart] {
        let o = PlanOptions {
            precision: p,
            ..PlanOptions::default()
        };
        let got = plan_with_masks(&index, &[(0.0, 100.0)], &o, std::slice::from_ref(&m));
        assert!(
            matches!(got, Err(vuna_videoedit::PlanError::SmartUnavailable(_))),
            "{p:?}: {got:?}"
        );
    }
    let out = tempfile::tempdir().unwrap();
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(0.0, 100.0)],
        Precision::Exact,
        std::slice::from_ref(&m),
        |_| {},
    );
    // Shown as the viewer sees it (ffmpeg turns and mirrors the frames).
    let (w, h, a) = gray_frames(&ff, &src, &[180]);
    let (_, _, b) = gray_frames(&ff, &case.result.path, &[180]);
    let mirror_of_r = Rect::new(1.0 - r.x - r.w, r.y, r.w, r.h);
    assert!(
        diff(w, h, &a[0], &b[0], r) > CHANGED,
        "where the viewer sees it"
    );
    assert!(diff(w, h, &a[0], &b[0], mirror_of_r) < SAME, "not mirrored");
    // Not checked here: the player. mpv 0.41 shows such a video mirrored, but turned half a
    // turn instead as soon as any video filter is set (seen with `--vo=image`), so the preview
    // of masks on a mirrored video cannot match its picture (the export is right).
}

/// An export never goes on without masks it was asked to draw.
#[test]
fn masks_that_cannot_be_drawn_fail_the_export() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = clip(&ff, dir.path(), "mp4", 0);
    let mut index = index_of(&ff, &src);
    let v = index.main_video().unwrap();
    // A picture of unknown size: the masks cannot be placed.
    index.streams[v].width = None;
    index.streams[v].height = None;
    let index = Arc::new(index);
    let m = mosaic(5.0, 7.0, Rect::new(0.2, 0.2, 0.3, 0.3));
    let out = tempfile::tempdir().unwrap();
    for precision in [Precision::Smart, Precision::Exact] {
        let options = PlanOptions {
            precision,
            ..PlanOptions::default()
        };
        let plan =
            plan_with_masks(&index, &[(0.0, 100.0)], &options, std::slice::from_ref(&m)).unwrap();
        let request = ExportRequest {
            source: src.clone(),
            index: index.clone(),
            plan,
            dest_dir: Some(out.path().to_path_buf()),
            dest_name: None,
            temps: Default::default(),
        };
        let got = ff.export(&request, &mut |_| {}, &CancelFlag::new());
        assert!(got.is_err(), "{precision:?}: exported without its masks");
    }
    // A copy plan that has masks (never made by the planner) is refused.
    let index = Arc::new(index_of(&ff, &src));
    let mut plan = plan_with_masks(
        &index,
        &[(0.0, 100.0)],
        &PlanOptions::default(),
        std::slice::from_ref(&m),
    )
    .unwrap();
    plan.precision = Precision::Fast;
    let request = ExportRequest {
        source: src.clone(),
        index,
        plan,
        dest_dir: Some(out.path().to_path_buf()),
        dest_name: None,
        temps: Default::default(),
    };
    assert!(
        ff.export(&request, &mut |_| {}, &CancelFlag::new())
            .is_err()
    );
    assert_eq!(
        fs::read_dir(out.path()).unwrap().count(),
        0,
        "nothing left behind"
    );
}

/// Many masks at once run as fast as a few: each takes its copy of the frames from one split
/// (masks that each split the previous one's output made ffmpeg's frame requests double with
/// every mask: 14 masks took a minute before the first frame, 30 never finished). Ten times the
/// masks may take about ten times as long. It is timed against the few, not against a number of
/// seconds, which a busy computer goes over.
#[test]
fn thirty_masks_run_as_fast_as_a_few() {
    let Some(ff) = tools() else { return };
    let pic = Picture::new(640, 360);
    let masks: Vec<Mask> = (0..30)
        .map(|k| {
            let mut m = mosaic(0.0, 2.0, Rect::new(0.0, 0.0, 0.1, 0.1));
            m.id = k + 1;
            m.shape = MaskShape::Ellipse;
            m.insert_key(1.0, Rect::new((k % 9) as f64 * 0.1, 0.5, 0.1, 0.1));
            m
        })
        .collect();
    let time = |masks: &[Mask]| {
        let chain = filter_chain(masks, &pic, 0.0, None).unwrap();
        let started = std::time::Instant::now();
        ffmpeg(
            &ff,
            &[
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=640x360:r=30:d=2",
                "-vf",
                &chain,
                "-f",
                "null",
                "-",
            ],
        );
        started.elapsed()
    };
    let few = time(&masks[..3]);
    let many = time(&masks);
    println!("3 masks took {few:?}, 30 took {many:?}");
    assert!(
        many < few * 50,
        "3 masks over 60 frames took {few:?}, 30 took {many:?}"
    );
}

/// A white mask that sways left and right along `n` keyframes from 2 s to 18 s (a curve, so
/// few of them lie on a line between their neighbours).
fn swaying(n: usize) -> Mask {
    let at = |t: f64| {
        Rect::new(
            0.3 + 0.25 * (t * std::f64::consts::TAU / 4.0).sin(),
            0.3,
            0.2,
            0.4,
        )
    };
    let mut m = Mask::new(
        1,
        MaskKind::Solid {
            rgba: [255, 255, 255, 255],
        },
        2.0,
        18.0,
        at(2.0),
    );
    m.shape = MaskShape::Ellipse;
    for k in 0..n {
        let t = 2.0 + 16.0 * k as f64 / (n - 1) as f64;
        m.insert_key(t, at(t));
    }
    assert_eq!(m.keyframes.len(), n);
    m
}

/// The middle of the mask's rectangle at `t`, and a part of the picture well away from it.
fn core_and_away(m: &Mask, t: f64) -> (Rect, Rect) {
    let r = m.rect_at(t);
    let core = Rect::new(r.x + r.w * 0.3, r.y + r.h * 0.3, r.w * 0.4, r.h * 0.4);
    let away = if r.x < 0.3 {
        Rect::new(0.75, 0.3, 0.2, 0.4)
    } else {
        Rect::new(0.0, 0.3, 0.2, 0.4)
    };
    (core, away)
}

/// Masks with 150 and 1000 keyframes (ffmpeg's expression parser refused a chain of one nested
/// `if` per keyframe past about a hundred) export, one in the smart and the other in the exact
/// mode, and the mask is where its keyframes put it.
#[test]
fn masks_with_many_keyframes_export() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = clip(&ff, dir.path(), "mp4", 0);
    let frames = [75, 100, 222, 301, 444, 500];
    let (w, h, a) = gray_frames(&ff, &src, &frames);
    for (n, precision) in [(150, Precision::Smart), (1000, Precision::Exact)] {
        let m = swaying(n);
        let out = tempfile::tempdir().unwrap();
        let case = export_with(
            &ff,
            &src,
            out.path(),
            &[(0.0, 100.0)],
            precision,
            std::slice::from_ref(&m),
            |_| {},
        );
        assert_in_step(&case);
        assert_eq!(decode_errors(&ff, &case.result.path), "");
        let (_, _, b) = gray_frames(&ff, &case.result.path, &frames);
        for (i, &f) in frames.iter().enumerate() {
            let (core, away) = core_and_away(&m, f as f64 / 30.0);
            let what = format!("{n} keys {precision:?} frame {f}");
            assert!(mean(w, h, &b[i], core) > 230.0, "{what}: not white");
            assert!(
                diff(w, h, &a[i], &b[i], away) < SAME,
                "{what}: away changed"
            );
        }
    }
}

/// The player's chain of a mask with 150 and 1000 keyframes is a graph ffmpeg takes, and the
/// mask's left edge is where the straight lines between the keyframes put it (up to the
/// alpha's growth).
#[test]
fn the_preview_chain_of_many_keyframes_runs_and_follows_them() {
    let Some(ff) = tools() else { return };
    let (fw, fh) = (320usize, 180usize);
    let pic = Picture::new(fw as u32, fh as u32);
    for n in [150, 1000] {
        let mut m = swaying(n);
        m.shape = MaskShape::Rect;
        let chain = filter_chain(std::slice::from_ref(&m), &pic, 0.0, None).unwrap();
        let times = [2.0, 3.3, 5.0, 9.9, 12.4, 17.5];
        let select: Vec<String> = times
            .iter()
            .map(|t| format!("eq(n\\,{})", (t * 10.0_f64).round() as i64))
            .collect();
        let raw = ffmpeg_out(
            &ff,
            &[
                "-f",
                "lavfi",
                "-i",
                &format!("color=c=black:s={fw}x{fh}:r=10:d=20,format=yuv420p"),
                "-vf",
                &format!("{chain},select='{}',format=gray", select.join("+")),
                "-fps_mode",
                "passthrough",
                "-f",
                "rawvideo",
                "-",
            ],
        );
        assert_eq!(raw.len(), fw * fh * times.len(), "{n} keys");
        for (i, &t) in times.iter().enumerate() {
            let frame = &raw[i * fw * fh..(i + 1) * fw * fh];
            let row = &frame[(fh / 2) * fw..(fh / 2 + 1) * fw];
            let left = row.iter().position(|&v| v > 128).expect("a white mask") as f64;
            let want = m.rect_at(t).x * fw as f64;
            // A moving mask's alpha is grown by one of its pixels (here two of the frame's).
            assert!(
                left <= want + 1.0 && left >= want - 4.0,
                "{n} keys at {t}: left edge {left}, keyframes say {want}"
            );
        }
    }
}

/// The shapes as the filter draws them: a rounded rectangle covers its box up to the round of
/// its corners (the radius of `ROUNDED_RADIUS`, as the window's outline), an ellipse is an
/// ellipse, and their edges are anti-aliased (levels between covered and not, no staircase of
/// only 0 and 255).
#[test]
fn rounded_and_ellipse_are_their_shapes_with_smooth_edges() {
    let Some(ff) = tools() else { return };
    let (w, h) = (640usize, 360usize);
    let pic = Picture::new(w as u32, h as u32);
    let frame = |shape: MaskShape| {
        let mut m = Mask::new(
            1,
            MaskKind::Solid {
                rgba: [255, 255, 255, 255],
            },
            0.0,
            3.0,
            Rect::new(0.25, 0.25, 0.5, 0.5),
        );
        m.shape = shape;
        let chain = filter_chain(std::slice::from_ref(&m), &pic, 0.0, None).unwrap();
        let src = "color=c=black:s=640x360:r=10:d=3,format=yuv420p";
        let vf = format!("{chain},trim=start=1,format=gray");
        ffmpeg_out(
            &ff,
            &[
                "-f",
                "lavfi",
                "-i",
                src,
                "-vf",
                &vf,
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-",
            ],
        )
    };
    let (rounded, ellipse) = (frame(MaskShape::Rounded), frame(MaskShape::Ellipse));
    assert_eq!(rounded.len(), w * h);
    let at = |f: &[u8], x: usize, y: usize| f[y * w + x];
    // The box is 160..480 by 90..270; the rounded one's corners have a radius of 36 px.
    assert!((vuna_videoedit::mask::ROUNDED_RADIUS * 180.0 - 36.0).abs() < 1e-9);
    // Near the corner, inside the round: covered by the rounded rectangle, not by the ellipse.
    assert!(at(&rounded, 176, 106) > 200, "{}", at(&rounded, 176, 106));
    assert!(at(&ellipse, 176, 106) < 50, "{}", at(&ellipse, 176, 106));
    // The very corner: neither.
    assert!(at(&rounded, 162, 92) < 50 && at(&ellipse, 162, 92) < 50);
    // The middles of the edges: both, and outside the box: neither.
    for (x, y) in [(163, 180), (477, 180), (320, 93), (320, 267)] {
        assert!(
            at(&rounded, x, y) > 200 && at(&ellipse, x, y) > 200,
            "({x}, {y})"
        );
    }
    for (x, y) in [(150, 180), (490, 180), (320, 80), (320, 280)] {
        assert!(
            at(&rounded, x, y) < 30 && at(&ellipse, x, y) < 30,
            "({x}, {y})"
        );
    }
    // Across the ellipse's slanted edge, levels between the two (anti-aliased, scaled up
    // smoothly), not a step from black to white.
    for y in [110, 130, 230, 250] {
        let row: Vec<u8> = (160..320).map(|x| at(&ellipse, x, y)).collect();
        let between = row.iter().filter(|v| **v > 20 && **v < 235).count();
        assert!(between >= 2, "row {y}: {row:?}");
    }
}
