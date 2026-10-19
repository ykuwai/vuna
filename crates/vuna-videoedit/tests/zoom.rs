//! Zooms (a mask of the kind Zoom: the picture magnified so a rectangle fills it), drawn by real
//! exports on the pattern clip. A test skips itself (with a note on stderr) when ffmpeg or
//! libx264 is missing.

mod common;

use common::*;
use std::path::Path;
use vuna_videoedit::mask::{MaskKey, Rect, filter_chain};
use vuna_videoedit::{Ffmpeg, Mask, MaskKind, Picture, Precision};

const W: usize = 640;
const H: usize = 360;

fn zoom(start: f64, end: f64, r: Rect) -> Mask {
    Mask::new(1, MaskKind::Zoom, start, end, r)
}

/// Frame `n` of `src` with `crop` (`w:h:x:y`) cut out and scaled to the whole picture, gray.
fn reference(ff: &Ffmpeg, src: &Path, n: usize, crop: &str) -> Vec<u8> {
    ffmpeg_out(
        ff,
        &[
            "-i",
            s(src),
            "-vf",
            &format!("select=eq(n\\,{n}),crop={crop},scale={W}:{H}:flags=bicubic,format=gray"),
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-",
        ],
    )
}

/// How far two gray frames are apart in the mean of each of 8x6 cells (fine texture and
/// re-encoding noise average out; a picture in another place does not).
fn cells(a: &[u8], b: &[u8]) -> f64 {
    let (cw, ch) = (W / 8, H / 6);
    let mut worst = 0.0f64;
    for cy in 0..6 {
        for cx in 0..8 {
            let mean = |f: &[u8]| {
                let mut sum = 0u64;
                for y in cy * ch..(cy + 1) * ch {
                    for x in cx * cw..(cx + 1) * cw {
                        sum += u64::from(f[y * W + x]);
                    }
                }
                sum as f64 / (cw * ch) as f64
            };
            worst = worst.max((mean(a) - mean(b)).abs());
        }
    }
    worst
}

#[test]
fn a_zoom_fills_the_picture_with_its_rectangle_and_only_for_its_time() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = pattern_clip(&ff, dir.path(), "mp4", 0, true);
    for precision in [Precision::Fast, Precision::Exact] {
        let out = tempfile::tempdir().unwrap();
        let z = zoom(5.0, 9.0, Rect::new(0.5, 0.5, 0.5, 0.5));
        let case = export_with(
            &ff,
            &src,
            out.path(),
            &[(0.0, 20.0)],
            precision,
            &[z],
            |_| {},
        );
        assert_in_step(&case);
        assert_eq!(decode_errors(&ff, &case.result.path), "");
        let frames = [100, 150, 210, 269, 300];
        let (_, _, a) = gray_frames(&ff, &src, &frames);
        let (_, _, b) = gray_frames(&ff, &case.result.path, &frames);
        for (i, &n) in frames.iter().enumerate() {
            let t = n as f64 / FPS;
            if (5.0..9.0).contains(&(t + 1e-6)) {
                let want = reference(&ff, &src, n, "320:180:320:180");
                let d = cells(&b[i], &want);
                assert!(
                    d < 9.0,
                    "{precision:?} frame {n}: not the lower right quarter ({d})"
                );
            } else {
                let d = diff(W, H, &a[i], &b[i], WHOLE);
                assert!(
                    d < 4.0,
                    "{precision:?} frame {n}: changed by {d} outside its time"
                );
            }
        }
    }
}

#[test]
fn a_moving_zoom_pans_between_its_keyframes() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = pattern_clip(&ff, dir.path(), "mp4", 0, true);
    let mut z = zoom(5.0, 9.0, Rect::new(0.0, 0.0, 0.5, 0.5));
    z.keyframes
        .push(MaskKey::at(9.0, Rect::new(0.5, 0.5, 0.5, 0.5)));
    let out = tempfile::tempdir().unwrap();
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(0.0, 20.0)],
        Precision::Exact,
        &[z],
        |_| {},
    );
    // Halfway (7 s) the part is the middle one: from (0.25, 0.25), half the picture.
    let (_, _, b) = gray_frames(&ff, &case.result.path, &[210, 151]);
    let want = reference(&ff, &src, 210, "320:180:160:90");
    let d = cells(&b[0], &want);
    assert!(d < 9.0, "halfway it shows the middle part ({d})");
    // At the start it is the upper left quarter.
    let start = reference(&ff, &src, 151, "320:180:0:0");
    let d = cells(&b[1], &start);
    assert!(d < 12.0, "at its start the upper left quarter ({d})");
}

/// Zoomed after the other masks: a mosaic is magnified with the rest. The chain is a graph
/// ffmpeg takes on odd sizes, turned pictures and 10 bit frames.
#[test]
fn every_zoom_chain_runs_in_ffmpeg() {
    let Some(ff) = tools() else { return };
    let mut moving = zoom(0.2, 0.9, Rect::new(0.1, 0.1, 0.4, 0.4));
    moving
        .keyframes
        .push(MaskKey::at(0.8, Rect::new(0.5, 0.5, 0.45, 0.45)));
    let mosaic = Mask::new(
        2,
        MaskKind::Mosaic { block: 8.0 },
        0.0,
        1.0,
        Rect::new(0.2, 0.2, 0.3, 0.3),
    );
    for (size, fmt, ten, turns) in [
        ("641x361", "yuv420p", false, 0u8),
        ("320x240", "yuv420p10le", true, 1),
        ("361x641", "yuv420p", false, 3),
    ] {
        let (w, h) = size.split_once('x').unwrap();
        let pic = Picture {
            width: w.parse().unwrap(),
            height: h.parse().unwrap(),
            quarter_turns: turns,
            ten_bit: ten,
            mirrored: false,
        };
        for masks in [vec![moving.clone()], vec![mosaic.clone(), moving.clone()]] {
            let chain = filter_chain(&masks, &pic, 0.0, None).expect("a chain");
            let (ok, _, err) = run(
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
            assert!(ok, "{size}: {}\n{chain}", String::from_utf8_lossy(&err));
        }
    }
}

/// The editor's player draws the zoom as the export does (its `vf`).
#[test]
fn the_player_zooms_as_the_export_does() {
    let Some(ff) = tools() else { return };
    if !has_mpv() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = pattern_clip(&ff, dir.path(), "mp4", 0, true);
    let z = zoom(5.0, 9.0, Rect::new(0.5, 0.5, 0.5, 0.5));
    let index = index_of(&ff, &src);
    let pic = Picture::coded(&index.streams[index.main_video().unwrap()]);
    let chain = filter_chain(std::slice::from_ref(&z), &pic, 0.0, None).unwrap();
    let vf = vuna_videoedit::mask::player_vf(&chain);
    let shown = mpv_frame(&ff, &src, &[format!("--vf={vf}")], 7.0, dir.path());
    let want = reference(&ff, &src, 210, "320:180:320:180");
    let d = cells(&shown, &want);
    assert!(d < 9.0, "the player shows the lower right quarter ({d})");
    let before = mpv_frame(&ff, &src, &[format!("--vf={vf}")], 3.0, dir.path());
    let plain = mpv_frame(&ff, &src, &[], 3.0, dir.path());
    assert!(diff(W, H, &before, &plain, WHOLE) < 4.0);
}
