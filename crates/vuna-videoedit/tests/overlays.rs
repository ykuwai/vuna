//! Videos placed over the picture, drawn by real exports on clips made here with lavfi. A test
//! skips itself (with a note on stderr) when ffmpeg or libx264 is missing.
//!
//! The overlay clips are portrait (360x640, like a phone's screen recording) and say what they
//! are in their luma: the top half is `16 + 7 * (frame number mod 30)`, so the frame shown can be
//! read back from the export, the bottom left quarter is white and the bottom right black, so a
//! picture turned the wrong way shows.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use vuna_videoedit::mask::{MaskKey, Rect};
use vuna_videoedit::overlay::{self, OverlayClip, preview_graph, preview_tracks};
use vuna_videoedit::{
    AudioClip, AudioTimeline, Backend, CancelFlag, ClipKind, ClipMode, ExportError, ExportPlan,
    ExportRequest, ExportResult, Ffmpeg, Fit, Mask, MaskKind, MaskShape, MediaIndex, OverlayMedia,
    Picture, PlanOptions, Precision, StreamKind, VideoPiece, plan_with_masks,
};

const FPS: f64 = 30.0;
const RATE: u32 = 48_000;
/// Unchanged: below what re-encoding alone does.
const SAME: f64 = 4.0;

fn tools() -> Option<Ffmpeg> {
    match Ffmpeg::locate(None) {
        Ok(ff) if ff.caps.libx264 && ff.caps.aac => Some(ff),
        Ok(_) => {
            eprintln!("skipped: no libx264 or aac encoder");
            None
        }
        Err(e) => {
            eprintln!("skipped: {e}");
            None
        }
    }
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn ffmpeg(ff: &Ffmpeg, args: &[&str]) {
    let out = Command::new(&ff.ffmpeg)
        .args(["-hide_banner", "-nostdin", "-v", "error", "-y"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "ffmpeg {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn ffmpeg_out(ff: &Ffmpeg, args: &[&str]) -> Vec<u8> {
    let out = Command::new(&ff.ffmpeg)
        .args(["-hide_banner", "-nostdin", "-v", "error"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "ffmpeg {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// Fine waves that move every frame (the masks' test pattern).
const PATTERN: &str = "nullsrc=s=160x90:r=30:d=20,\
    geq=lum='128+90*sin(X*1.3+N*0.2)*sin(Y*1.1+N*0.05)':cb='128+40*sin(X*0.2)':cr=128,\
    scale=640:360:flags=bicubic";

/// The main video: 640x360 30 fps, 20 s, a keyframe every 2 s with two B frames, AAC (a 440 Hz
/// tone, or silence); `rotation` a display rotation (counter clockwise degrees) or 0.
fn main_clip(ff: &Ffmpeg, dir: &Path, rotation: i32, silent: bool) -> PathBuf {
    let base = dir.join("base.mp4");
    let sound = if silent {
        "anullsrc=r=48000:cl=stereo:d=20"
    } else {
        "sine=f=440:r=48000:d=20"
    };
    ffmpeg(
        ff,
        &[
            "-f",
            "lavfi",
            "-i",
            PATTERN,
            "-f",
            "lavfi",
            "-i",
            sound,
            "-t",
            "20",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-g",
            "60",
            "-keyint_min",
            "60",
            "-sc_threshold",
            "0",
            "-bf",
            "2",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            s(&base),
        ],
    );
    if rotation == 0 {
        return base;
    }
    let out = dir.join("main.mp4");
    ffmpeg(
        ff,
        &[
            "-display_rotation",
            &rotation.to_string(),
            "-i",
            s(&base),
            "-c",
            "copy",
            s(&out),
        ],
    );
    out
}

/// The overlay's picture: which frame it is in the top half, white and black below.
const MARKED: &str = "nullsrc=s=360x640:r=30:d=12,\
    geq=lum='if(lt(Y,H/2),16+7*mod(N,30),if(lt(X,W/2),235,16))':cb=128:cr=128";

/// The overlay as shown is [`MARKED`]; `vf` changes its frames (a still stretch), `turned`
/// stores it turned a quarter clockwise with a display matrix that turns it back.
fn overlay_clip(ff: &Ffmpeg, dir: &Path, name: &str, vf: Option<&str>, turned: bool) -> PathBuf {
    let out = dir.join(name);
    let coded = if turned {
        dir.join(format!("coded-{name}"))
    } else {
        out.clone()
    };
    let mut filters = String::from("format=yuv420p");
    if let Some(f) = vf {
        filters = format!("{f},{filters}");
    }
    if turned {
        filters.push_str(",transpose=clock");
    }
    ffmpeg(
        ff,
        &[
            "-f",
            "lavfi",
            "-i",
            MARKED,
            "-f",
            "lavfi",
            "-i",
            "sine=f=880:r=48000:d=12",
            "-vf",
            &filters,
            "-fps_mode",
            "vfr",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "12",
            "-c:a",
            "aac",
            "-shortest",
            s(&coded),
        ],
    );
    if turned {
        ffmpeg(
            ff,
            &[
                "-display_rotation",
                "90",
                "-i",
                s(&coded),
                "-c",
                "copy",
                s(&out),
            ],
        );
    }
    out
}

/// An overlay of `file` at `at` (media seconds) showing its `src_in..src_out`, in `rect`.
fn placed(ff: &Ffmpeg, file: &Path, at: f64, src: (f64, f64), rect: Rect) -> OverlayClip {
    let media = ff.overlay_media(file, &CancelFlag::new()).unwrap();
    let mut o = OverlayClip::new(file, media, at, media.duration, rect);
    o.id = 1;
    o.source_in = src.0;
    o.source_out = src.1;
    o
}

struct Case {
    plan: ExportPlan,
    result: ExportResult,
    index: MediaIndex,
}

#[allow(clippy::too_many_arguments)]
fn try_export(
    ff: &Ffmpeg,
    src: &Path,
    out: &Path,
    keep: &[(f64, f64)],
    precision: Precision,
    masks: &[Mask],
    overlays: &[OverlayClip],
    audio: Option<AudioTimeline>,
) -> Result<Case, ExportError> {
    let index = Arc::new(ff.probe(src, &CancelFlag::new()).unwrap());
    let options = PlanOptions {
        precision,
        overlays: overlays.to_vec(),
        audio,
        ..PlanOptions::default()
    };
    let plan = plan_with_masks(&index, keep, &options, masks).unwrap();
    let request = ExportRequest {
        source: src.to_path_buf(),
        index,
        plan: plan.clone(),
        dest_dir: Some(out.to_path_buf()),
        temps: Default::default(),
    };
    let result = ff.export(&request, &mut |_| {}, &CancelFlag::new())?;
    let index = ff.probe(&result.path, &CancelFlag::new()).unwrap();
    Ok(Case {
        plan,
        result,
        index,
    })
}

fn export(
    ff: &Ffmpeg,
    src: &Path,
    out: &Path,
    keep: &[(f64, f64)],
    precision: Precision,
    masks: &[Mask],
    overlays: &[OverlayClip],
) -> Case {
    try_export(ff, src, out, keep, precision, masks, overlays, None).unwrap()
}

/// Gray frames `n` (frame numbers) of the main video, upright as shown: width, height, frames.
fn gray_frames(ff: &Ffmpeg, path: &Path, n: &[usize]) -> (usize, usize, Vec<Vec<u8>>) {
    let select = n
        .iter()
        .map(|k| format!("eq(n\\,{k})"))
        .collect::<Vec<_>>()
        .join("+");
    let raw = ffmpeg_out(
        ff,
        &[
            "-i",
            s(path),
            "-map",
            "0:v:0",
            "-vf",
            &format!("select='{select}',format=gray"),
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "-",
        ],
    );
    let index = ff.probe(path, &CancelFlag::new()).unwrap();
    let pic = Picture::coded(&index.streams[index.main_video().unwrap()]);
    let (w, h) = pic.display_size();
    let (w, h) = (w as usize, h as usize);
    assert_eq!(raw.len(), w * h * n.len(), "frames {n:?}");
    (w, h, raw.chunks(w * h).map(<[u8]>::to_vec).collect())
}

fn pixels(w: usize, h: usize, r: Rect) -> (usize, usize, usize, usize) {
    let x0 = (r.x * w as f64) as usize;
    let y0 = (r.y * h as f64) as usize;
    let x1 = (((r.x + r.w) * w as f64) as usize).min(w);
    let y1 = (((r.y + r.h) * h as f64) as usize).min(h);
    (x0, y0, x1, y1)
}

/// Mean absolute difference of two gray frames over a region (fractions of the picture).
fn diff(w: usize, h: usize, a: &[u8], b: &[u8], r: Rect) -> f64 {
    let (x0, y0, x1, y1) = pixels(w, h, r);
    let mut sum = 0u64;
    let mut n = 0u64;
    for y in y0..y1 {
        for x in x0..x1 {
            sum += u64::from(a[y * w + x].abs_diff(b[y * w + x]));
            n += 1;
        }
    }
    sum as f64 / n.max(1) as f64
}

fn mean(w: usize, h: usize, a: &[u8], r: Rect) -> f64 {
    let (x0, y0, x1, y1) = pixels(w, h, r);
    let mut sum = 0u64;
    let mut n = 0u64;
    for y in y0..y1 {
        for x in x0..x1 {
            sum += u64::from(a[y * w + x]);
            n += 1;
        }
    }
    sum as f64 / n.max(1) as f64
}

/// Where an overlay of proportions `aspect`, contained in `rect`, shows on a `dw` x `dh`
/// picture: the inner parts of its top half, its bottom left and bottom right quarters.
fn parts(rect: Rect, dw: f64, dh: f64, aspect: f64) -> (Rect, Rect, Rect) {
    let (sw, sh) = (rect.w * dw, rect.h * dh);
    let w = sw.min(sh * aspect);
    let h = w / aspect;
    let x = rect.x * dw + (sw - w) / 2.0;
    let y = rect.y * dh + (sh - h) / 2.0;
    let r = |fx: f64, fy: f64, fw: f64, fh: f64| {
        Rect::new(
            (x + fx * w) / dw,
            (y + fy * h) / dh,
            fw * w / dw,
            fh * h / dh,
        )
    };
    (
        r(0.15, 0.08, 0.7, 0.34),
        r(0.1, 0.6, 0.3, 0.3),
        r(0.6, 0.6, 0.3, 0.3),
    )
}

/// The gray the overlay shows in its top half at source time `src`: its luma
/// `16 + 7 * (frame mod 30)`, read back as full range gray (`format=gray`).
fn marker(src: f64) -> f64 {
    let n = (src * FPS + 1e-6).floor() as i64;
    7.0 * (n.rem_euclid(30)) as f64 * 255.0 / 219.0
}

/// The overlay is there, upright, showing the frame of source time `src`.
fn assert_overlay(w: usize, h: usize, frame: &[u8], p: &(Rect, Rect, Rect), src: f64, what: &str) {
    let top = mean(w, h, frame, p.0);
    let want = marker(src);
    assert!(
        (top - want).abs() < 3.5,
        "{what}: the frame of {src:.3} s ({want}) should show, its top reads {top:.1}"
    );
    let (white, black) = (mean(w, h, frame, p.1), mean(w, h, frame, p.2));
    assert!(
        white > 225.0 && black < 26.0,
        "{what}: upright? bottom left {white:.1}, bottom right {black:.1}"
    );
}

fn span(index: &MediaIndex, stream: usize) -> f64 {
    let tb = index.streams[stream].time_base.unwrap();
    let pk = &index.packets[stream];
    let first = pk.iter().map(|p| p.pts).min().unwrap().max(0);
    let end = pk.iter().map(|p| p.pts + p.duration).max().unwrap();
    tb.secs(end - first)
}

fn assert_in_step(case: &Case) {
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    let v = case.index.main_video().unwrap();
    for a in (0..case.index.streams.len())
        .filter(|&i| case.index.streams[i].kind == Some(StreamKind::Audio))
    {
        let d = (span(&case.index, a) - span(&case.index, v)).abs();
        assert!(d < 0.05, "audio {d} s off");
    }
}

fn decode_errors(ff: &Ffmpeg, path: &Path) -> String {
    let out = Command::new(&ff.ffmpeg)
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-i",
            s(path),
            "-f",
            "null",
            "-",
        ])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .filter(|l| !l.contains("non monotonically increasing dts"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Decoded frame hashes of the main video, one per frame.
fn frame_hashes(ff: &Ffmpeg, path: &Path) -> Vec<String> {
    let text = String::from_utf8(ffmpeg_out(
        ff,
        &["-i", s(path), "-map", "0:v:0", "-f", "framemd5", "-"],
    ))
    .unwrap();
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| l.rsplit(',').next().unwrap().trim().to_string())
        .collect()
}

fn encoded(plan: &ExportPlan) -> Vec<(f64, f64)> {
    plan.video_pieces
        .iter()
        .filter_map(|p| match p {
            VideoPiece::Encode { start, end, .. } => Some((*start, *end)),
            _ => None,
        })
        .collect()
}

/// A screen recording in the right part of the picture, shown from 5 s to 9 s (its seconds 1 to
/// 5): drawn there, upright, frame for frame, nothing else touched, and only the GOPs from 4 s to
/// 10 s made again.
#[test]
fn an_overlay_is_drawn_frame_for_frame_and_only_its_gops_are_made_again() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = main_clip(&ff, dir.path(), 0, false);
    let before = fs::read(&src).unwrap();
    let ov = overlay_clip(&ff, dir.path(), "screen.mp4", None, false);
    let rect = Rect::new(0.55, 0.05, 0.4, 0.9);
    let o = placed(&ff, &ov, 5.0, (1.0, 5.0), rect);
    assert_eq!((o.media.width, o.media.height), (360, 640));
    assert!(o.media.has_audio);
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 100.0)],
        Precision::Fast,
        &[],
        std::slice::from_ref(&o),
    );
    let enc = encoded(&case.plan);
    assert_eq!(enc.len(), 1, "{:?}", case.plan.video_pieces);
    assert!(
        (enc[0].0 - 4.0).abs() < 0.02 && (enc[0].1 - 10.0).abs() < 0.02,
        "{enc:?}"
    );
    assert_in_step(&case);
    assert_eq!(decode_errors(&ff, &case.result.path), "");
    let v = case.index.main_video().unwrap();
    assert!((span(&case.index, v) - 20.0).abs() < 0.05);

    let frames = [140, 149, 150, 151, 165, 200, 269, 270, 290];
    let (w, h, a) = gray_frames(&ff, &src, &frames);
    let (_, _, b) = gray_frames(&ff, &case.result.path, &frames);
    let p = parts(rect, w as f64, h as f64, 360.0 / 640.0);
    let outside = Rect::new(0.02, 0.1, 0.45, 0.8);
    for (i, &n) in frames.iter().enumerate() {
        let t = n as f64 / FPS;
        assert!(
            diff(w, h, &a[i], &b[i], outside) < SAME,
            "frame {n}: the rest of the picture changed"
        );
        if (5.0..9.0).contains(&(t + 1e-6)) {
            assert_overlay(w, h, &b[i], &p, 1.0 + (t - 5.0), &format!("frame {n}"));
        } else {
            let whole = diff(w, h, &a[i], &b[i], Rect::new(0.0, 0.0, 1.0, 1.0));
            assert!(
                whole < SAME,
                "frame {n}: changed by {whole} outside its time"
            );
        }
    }
    // The copied GOPs decode to exactly the same pictures.
    let (fa, fb) = (
        frame_hashes(&ff, &src),
        frame_hashes(&ff, &case.result.path),
    );
    assert_eq!(fa.len(), fb.len());
    for k in (0..120).chain(300..fa.len()) {
        assert_eq!(fa[k], fb[k], "frame {k} of a copied GOP differs");
    }
    assert_eq!(fs::read(&src).unwrap(), before, "the source was modified");
}

#[test]
fn an_exact_export_draws_the_same() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = main_clip(&ff, dir.path(), 0, false);
    let ov = overlay_clip(&ff, dir.path(), "screen.mp4", None, false);
    let rect = Rect::new(0.1, 0.1, 0.3, 0.8);
    let mut o = placed(&ff, &ov, 3.0, (2.0, 8.0), rect);
    o.fit = Fit::Stretch;
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(1.0, 19.0)],
        Precision::Exact,
        &[],
        std::slice::from_ref(&o),
    );
    assert_in_step(&case);
    // Output frame k is source frame k + 30. Stretched: the whole rectangle is the overlay.
    let (w, h, b) = gray_frames(&ff, &case.result.path, &[60, 61, 150, 239, 240]);
    let top = Rect::new(0.13, 0.15, 0.24, 0.3);
    for (i, k) in [60usize, 61, 150, 239].iter().enumerate() {
        let t = (*k + 30) as f64 / FPS;
        let want = marker(2.0 + t - 3.0);
        let got = mean(w, h, &b[i], top);
        assert!((got - want).abs() < 3.5, "frame {k}: {got} against {want}");
    }
    // 9 s on: gone.
    let (_, _, a) = gray_frames(&ff, &src, &[270]);
    assert!(diff(w, h, &a[0], &b[4], rect) < SAME);
}

/// A phone records nothing while its screen is still: the frame before the still stretch is the
/// one to show through it, also in a re-encoded piece that starts inside it (after a cut).
#[test]
fn a_still_stretch_of_a_screen_recording_holds_its_last_frame() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = main_clip(&ff, dir.path(), 0, false);
    // No frame from 3 s to 6 s of the overlay.
    let ov = overlay_clip(
        &ff,
        dir.path(),
        "still.mp4",
        Some("select='not(between(t\\,3\\,6))'"),
        false,
    );
    let rect = Rect::new(0.55, 0.05, 0.4, 0.9);
    let o = placed(&ff, &ov, 5.0, (1.0, 9.0), rect);
    let out = tempfile::tempdir().unwrap();
    // 6 s to 8 s cut: the second part starts on the keyframe at 8 s, 3 s into the overlay's
    // still stretch, as a piece of its own.
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 6.0), (8.0, 20.0)],
        Precision::Smart,
        &[],
        std::slice::from_ref(&o),
    );
    assert_in_step(&case);
    assert_eq!(decode_errors(&ff, &case.result.path), "");
    let (w, h, b) = gray_frames(&ff, &case.result.path, &[150, 175, 180, 195, 241, 260]);
    let p = parts(rect, w as f64, h as f64, 360.0 / 640.0);
    // Output 5.0 s is the source's 5.0 s (overlay second 1), 5.833 its 7.0 s ... and output
    // 6.0 s is the source's 8.0 s: overlay second 4, in the still stretch, which shows its frame
    // 89. Its frame 181 (6.033 s) shows from output 8.033 s.
    assert_overlay(w, h, &b[0], &p, 1.0, "output 5.0 s");
    assert_overlay(w, h, &b[1], &p, 2.8334, "output 5.833 s");
    assert_overlay(
        w,
        h,
        &b[2],
        &p,
        89.0 / 30.0,
        "output 6.0 s, in the still stretch",
    );
    assert_overlay(
        w,
        h,
        &b[3],
        &p,
        89.0 / 30.0,
        "output 6.5 s, in the still stretch",
    );
    assert_overlay(w, h, &b[4], &p, 181.0 / 30.0, "output 8.033 s, after it");
    assert_overlay(w, h, &b[5], &p, 1.0 + 10.6667 - 5.0, "output 8.667 s");
}

/// A phone video turned by its display matrix, over a main video turned by its own: both shown
/// upright, in every mode.
#[test]
fn turned_videos_are_shown_upright() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = main_clip(&ff, dir.path(), 90, false);
    let ov = overlay_clip(&ff, dir.path(), "turned.mp4", None, true);
    let rect = Rect::new(0.05, 0.05, 0.6, 0.5);
    let o = placed(&ff, &ov, 5.0, (1.0, 5.0), rect);
    assert_ne!(o.media.rotation, 0.0);
    assert_eq!(o.media.display_size(), (360, 640));
    for precision in [Precision::Fast, Precision::Exact] {
        let out = tempfile::tempdir().unwrap();
        let case = export(
            &ff,
            &src,
            out.path(),
            &[(0.0, 100.0)],
            precision,
            &[],
            std::slice::from_ref(&o),
        );
        assert_in_step(&case);
        let (w, h, b) = gray_frames(&ff, &case.result.path, &[180, 225]);
        assert_eq!(
            (w, h),
            (360, 640),
            "{precision:?}: the main video is shown upright"
        );
        let p = parts(rect, w as f64, h as f64, 360.0 / 640.0);
        assert_overlay(w, h, &b[0], &p, 2.0, &format!("{precision:?} 6.0 s"));
        assert_overlay(w, h, &b[1], &p, 3.5, &format!("{precision:?} 7.5 s"));
    }
}

/// Two at once: the higher lane is drawn over the lower one.
#[test]
fn two_overlays_stack_by_lane() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = main_clip(&ff, dir.path(), 0, false);
    let marked = overlay_clip(&ff, dir.path(), "screen.mp4", None, false);
    let flat = dir.path().join("flat.mp4");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=0xC8C8C8:s=320x180:r=30:d=6",
            "-vf",
            "format=yuv420p",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            s(&flat),
        ],
    );
    let full = Rect::new(0.0, 0.0, 1.0, 1.0);
    let small = Rect::new(0.4, 0.3, 0.2, 0.2);
    let mut list = Vec::new();
    let mut audio = AudioTimeline::default();
    let a = overlay::add(
        &mut list,
        &mut audio,
        placed(&ff, &marked, 5.0, (0.0, 5.0), full),
        false,
    );
    let b = overlay::add(
        &mut list,
        &mut audio,
        placed(&ff, &flat, 5.0, (0.0, 5.0), small),
        false,
    );
    assert_eq!(overlay::get(&list, b).unwrap().lane, 1);
    let inside_small = Rect::new(0.42, 0.33, 0.16, 0.14);
    let read = |list: &[OverlayClip]| {
        let out = tempfile::tempdir().unwrap();
        let case = export(
            &ff,
            &src,
            out.path(),
            &[(0.0, 100.0)],
            Precision::Fast,
            &[],
            list,
        );
        assert_in_step(&case);
        let (w, h, f) = gray_frames(&ff, &case.result.path, &[210]);
        mean(w, h, &f[0], inside_small)
    };
    let top = read(&list);
    assert!((top - 200.0).abs() < 4.0, "the small one on top: {top}");
    assert!((top - marker(2.0)).abs() > 20.0);
    // Swapped: the marked one covers it.
    overlay::set_lane(&mut list, a, 2);
    let top = read(&list);
    assert!((top - marker(2.0)).abs() < 3.5, "the big one on top: {top}");
}

/// A cut, a mask, a recorded take and an overlay together: the mask is drawn on the main picture
/// only (the overlay over it is untouched), the take is heard, the overlay follows the cut.
#[test]
fn an_overlay_a_mask_a_cut_and_a_take_together() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = main_clip(&ff, dir.path(), 0, false);
    let ov = overlay_clip(&ff, dir.path(), "screen.mp4", None, false);
    let rect = Rect::new(0.55, 0.05, 0.4, 0.9);
    let o = placed(&ff, &ov, 5.0, (1.0, 9.0), rect);
    let take = dir.path().join("take.wav");
    ffmpeg(
        &ff,
        &["-f", "lavfi", "-i", "sine=f=1000:r=48000:d=2", s(&take)],
    );
    let mut audio = AudioTimeline::default();
    let mut clip = AudioClip::new(&take, 2.0, 2.0, ClipKind::Recording);
    clip.mode = ClipMode::Mix;
    audio.place(clip, None);
    // A black box over the middle right, from 4 s to 12 s: partly under the overlay.
    let black = Mask::new(
        1,
        MaskKind::Solid {
            rgba: [0, 0, 0, 255],
        },
        4.0,
        12.0,
        Rect::new(0.45, 0.4, 0.35, 0.3),
    );
    let out = tempfile::tempdir().unwrap();
    let case = try_export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 6.5), (9.3, 20.0)],
        Precision::Smart,
        std::slice::from_ref(&black),
        std::slice::from_ref(&o),
        Some(audio),
    )
    .unwrap();
    assert_in_step(&case);
    assert_eq!(decode_errors(&ff, &case.result.path), "");
    assert!(case.plan.audio_mix.is_some());
    // Output 6.0 s is the source's 6.0 s; output 7.7 s the source's 10.5 s.
    let (w, h, b) = gray_frames(&ff, &case.result.path, &[180, 231]);
    let p = parts(rect, w as f64, h as f64, 360.0 / 640.0);
    assert_overlay(w, h, &b[0], &p, 2.0, "output 6.0 s");
    assert_overlay(w, h, &b[1], &p, 6.5, "output 7.7 s");
    // Left of the overlay the mask is black; under the overlay its white quarter is untouched.
    let masked_only = Rect::new(0.47, 0.45, 0.07, 0.2);
    for f in &b {
        assert!(mean(w, h, f, masked_only) < 24.0, "the mask is drawn");
        assert!(mean(w, h, f, p.1) > 225.0, "the overlay is over the mask");
    }
    // The take is heard at 3 s.
    let pcm = ffmpeg_out(
        &ff,
        &[
            "-i",
            s(&case.result.path),
            "-map",
            "0:a:0",
            "-ac",
            "1",
            "-ar",
            "48000",
            "-f",
            "f32le",
            "-",
        ],
    );
    let x: Vec<f32> = pcm
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    let at = |t: f64| (t * f64::from(RATE)) as usize;
    let loud = |a: usize, b: usize| {
        x[a..b]
            .iter()
            .map(|v| f64::from(v.abs()))
            .fold(0.0, f64::max)
    };
    assert!(loud(at(2.9), at(3.1)) > loud(at(0.5), at(0.7)) * 1.3);
}

/// An overlay that runs on past the end of the video: the last frame is held under it, the
/// sound runs on with the picture, the copied GOPs stay copies.
#[test]
fn an_overlay_past_the_end_plays_over_the_held_last_frame() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = main_clip(&ff, dir.path(), 0, false);
    let ov = overlay_clip(&ff, dir.path(), "screen.mp4", None, false);
    let rect = Rect::new(0.55, 0.05, 0.4, 0.9);
    let o = placed(&ff, &ov, 17.0, (0.0, 6.0), rect);
    for precision in [Precision::Fast, Precision::Exact] {
        let out = tempfile::tempdir().unwrap();
        let case = export(
            &ff,
            &src,
            out.path(),
            &[(0.0, 100.0)],
            precision,
            &[],
            std::slice::from_ref(&o),
        );
        assert!(
            (case.plan.duration - 23.0).abs() < 0.05,
            "{}",
            case.plan.duration
        );
        assert!(case.plan.audio_mix.is_some(), "the sound is made to run on");
        assert_in_step(&case);
        let v = case.index.main_video().unwrap();
        assert!((span(&case.index, v) - 23.0).abs() < 0.05);
        let (w, h, b) = gray_frames(&ff, &case.result.path, &[540, 630, 645, 680]);
        let p = parts(rect, w as f64, h as f64, 360.0 / 640.0);
        assert_overlay(w, h, &b[0], &p, 1.0, &format!("{precision:?} 18 s"));
        assert_overlay(
            w,
            h,
            &b[1],
            &p,
            4.0,
            &format!("{precision:?} 21 s, in the tail"),
        );
        assert_overlay(w, h, &b[2], &p, 4.5, &format!("{precision:?} 21.5 s"));
        // Beside it the last frame of the video, held.
        let beside = Rect::new(0.02, 0.1, 0.45, 0.8);
        assert!(
            diff(w, h, &b[1], &b[3], beside) < 1.5,
            "{precision:?}: held"
        );
        if precision == Precision::Fast {
            let (fa, fb) = (
                frame_hashes(&ff, &src),
                frame_hashes(&ff, &case.result.path),
            );
            for k in 0..480 {
                assert_eq!(fa[k], fb[k], "frame {k} of a copied GOP differs");
            }
        }
    }
}

/// The overlay's own sound plays with its picture: a flash and a beep at its second 2, shown and
/// heard at the same moment of the export.
#[test]
fn the_overlays_sound_is_heard_with_its_picture() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = main_clip(&ff, dir.path(), 0, true);
    let flash = dir.path().join("flash.mp4");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "nullsrc=s=320x180:r=30:d=6,geq=lum='if(between(N\\,60\\,62)\\,235\\,16)':cb=128:cr=128",
            "-f",
            "lavfi",
            "-i",
            "aevalsrc='if(between(t\\,2\\,2.1)\\,0.5*sin(2*PI*1000*t)\\,0)':s=48000:d=6",
            "-vf",
            "format=yuv420p",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-c:a",
            "aac",
            "-shortest",
            s(&flash),
        ],
    );
    let rect = Rect::new(0.6, 0.6, 0.3, 0.3);
    let mut list = Vec::new();
    let mut audio = AudioTimeline::default();
    let id = overlay::add(
        &mut list,
        &mut audio,
        placed(&ff, &flash, 5.0, (1.0, 5.0), rect),
        true,
    );
    assert!(overlay::has_sound(overlay::get(&list, id).unwrap(), &audio));
    for precision in [Precision::Fast, Precision::Exact] {
        let out = tempfile::tempdir().unwrap();
        let case = try_export(
            &ff,
            &src,
            out.path(),
            &[(0.0, 100.0)],
            precision,
            &[],
            &list,
            Some(audio.clone()),
        )
        .unwrap();
        assert_flash_and_beep(&ff, &case, precision);
    }
}

fn assert_flash_and_beep(ff: &Ffmpeg, case: &Case, precision: Precision) {
    assert_in_step(case);
    // The flash: the first frame whose rectangle is bright.
    let frames: Vec<usize> = (170..190).collect();
    let (w, h, b) = gray_frames(ff, &case.result.path, &frames);
    let inner = Rect::new(0.65, 0.65, 0.2, 0.2);
    let lit = frames
        .iter()
        .zip(&b)
        .find(|(_, f)| mean(w, h, f, inner) > 128.0)
        .map(|(n, _)| *n)
        .expect("a flash");
    let seen = lit as f64 / FPS;
    // The beep: the first loud sample.
    let pcm = ffmpeg_out(
        ff,
        &[
            "-i",
            s(&case.result.path),
            "-map",
            "0:a:0",
            "-ac",
            "1",
            "-ar",
            "48000",
            "-f",
            "f32le",
            "-",
        ],
    );
    let x: Vec<f32> = pcm
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    let first = x.iter().position(|v| v.abs() > 0.1).expect("a beep");
    let heard = first as f64 / f64::from(RATE);
    assert!(
        (seen - 6.0).abs() < 0.5 / FPS,
        "{precision:?}: seen at {seen}"
    );
    assert!(
        (heard - seen).abs() < 1.0 / FPS,
        "{precision:?}: heard at {heard}, seen at {seen}"
    );
}

#[test]
fn a_missing_overlay_file_is_a_clear_error() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = main_clip(&ff, dir.path(), 0, false);
    let ov = overlay_clip(&ff, dir.path(), "gone.mp4", None, false);
    let o = placed(&ff, &ov, 5.0, (0.0, 3.0), Rect::new(0.5, 0.5, 0.3, 0.3));
    fs::remove_file(&ov).unwrap();
    let out = tempfile::tempdir().unwrap();
    let err = try_export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 100.0)],
        Precision::Fast,
        &[],
        std::slice::from_ref(&o),
        None,
    )
    .err()
    .expect("an error");
    match err {
        ExportError::OverlayMissing(p) => assert_eq!(p, ov),
        other => panic!("{other}"),
    }
    assert_eq!(
        fs::read_dir(out.path()).unwrap().count(),
        0,
        "nothing left behind"
    );
}

/// One frame as mpv shows it, gray and upright, with the player's graph and overlay tracks.
fn mpv_frame(ff: &Ffmpeg, src: &Path, extra: &[String], start: f64, dir: &Path) -> Vec<u8> {
    let out = tempfile::tempdir_in(dir).unwrap();
    let run = Command::new("mpv")
        .args([
            "--no-config",
            "--really-quiet",
            "--ao=null",
            "--vo=image",
            "--vo-image-format=png",
            "--frames=1",
            "--hr-seek=yes",
        ])
        .arg(format!("--start={start}"))
        .arg(format!("--vo-image-outdir={}", out.path().display()))
        .args(extra)
        .arg(src)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let png = out.path().join("00000001.png");
    ffmpeg_out(
        ff,
        &["-i", s(&png), "-vf", "format=gray", "-f", "rawvideo", "-"],
    )
}

/// The player draws what the export draws: the editor's overlay track (an EDL running ahead) and
/// graph on a turned main video, with a mask under the overlay.
#[test]
fn the_players_graph_draws_what_the_export_draws() {
    let Some(ff) = tools() else { return };
    if Command::new("mpv").arg("--version").output().is_err() {
        eprintln!("skipped: no mpv");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = main_clip(&ff, dir.path(), 90, false);
    let ov = overlay_clip(&ff, dir.path(), "screen.mp4", None, false);
    let rect = Rect::new(0.05, 0.05, 0.6, 0.5);
    let mut o = placed(&ff, &ov, 5.0, (1.0, 5.0), rect);
    o.radius = 0.1;
    let mask = Mask::new(
        1,
        MaskKind::Solid {
            rgba: [0, 0, 0, 255],
        },
        4.0,
        9.0,
        Rect::new(0.5, 0.4, 0.4, 0.3),
    );
    let index = ff.probe(&src, &CancelFlag::new()).unwrap();
    let pic = Picture::coded(&index.streams[index.main_video().unwrap()]);
    let tracks = preview_tracks(std::slice::from_ref(&o));
    let graph = preview_graph(
        std::slice::from_ref(&mask),
        std::slice::from_ref(&o),
        &tracks,
        &pic,
    )
    .replace("[main]", "[vid1]")
    .replace("[ext0]", "[vid2]");
    let extra = vec![
        format!("--external-file={}", tracks[0].url),
        format!("--lavfi-complex={graph}"),
    ];
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 100.0)],
        Precision::Fast,
        std::slice::from_ref(&mask),
        std::slice::from_ref(&o),
    );
    let (w, h) = (360, 640);
    let p = parts(rect, w as f64, h as f64, 360.0 / 640.0);
    for t in [6.0, 7.4] {
        let shown = mpv_frame(&ff, &src, &extra, t, dir.path());
        let exported = mpv_frame(&ff, &case.result.path, &[], t, dir.path());
        assert_eq!(shown.len(), w * h, "shown upright");
        // Both through the same PNG route: compare them, and the frame each shows.
        let d = diff(w, h, &shown, &exported, p.0);
        assert!(d < 3.0, "at {t}: the player and the export differ by {d}");
        let (a, b) = (mean(w, h, &shown, p.0), mean(w, h, &exported, p.0));
        assert!((a - b).abs() < 3.0, "at {t}: {a} against {b}");
        let mask_only = Rect::new(0.7, 0.45, 0.15, 0.2);
        assert!(
            diff(w, h, &shown, &exported, mask_only) < SAME,
            "the mask too"
        );
    }
    // Before its time the player shows the video as the export does.
    let shown = mpv_frame(&ff, &src, &extra, 3.0, dir.path());
    let exported = mpv_frame(&ff, &case.result.path, &[], 3.0, dir.path());
    assert!(diff(w, h, &shown, &exported, rect) < SAME);
}

/// Moving and growing with two keyframes, in a re-encoded piece and in an exact export: where
/// the rectangle is at 5 s, halfway at 6 s, and at 7 s.
#[test]
fn a_moving_overlay_follows_its_keyframes() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = main_clip(&ff, dir.path(), 0, false);
    let ov = overlay_clip(&ff, dir.path(), "screen.mp4", None, false);
    let small = Rect::new(0.05, 0.05, 0.25, 0.8);
    let big = Rect::new(0.55, 0.05, 0.4, 0.9);
    let mut o = placed(&ff, &ov, 5.0, (1.0, 5.0), small);
    o.motion = true;
    o.keyframes = vec![MaskKey::at(5.0, small), MaskKey::at(7.0, big)];
    let middle = o.rect_at(6.0);
    for precision in [Precision::Fast, Precision::Exact] {
        let out = tempfile::tempdir().unwrap();
        let case = export(
            &ff,
            &src,
            out.path(),
            &[(0.0, 100.0)],
            precision,
            &[],
            std::slice::from_ref(&o),
        );
        assert_in_step(&case);
        assert_eq!(decode_errors(&ff, &case.result.path), "");
        let (w, h, b) = gray_frames(&ff, &case.result.path, &[150, 180, 210]);
        let at = |r: Rect| parts(r, w as f64, h as f64, 360.0 / 640.0);
        assert_overlay(w, h, &b[0], &at(small), 1.0, &format!("{precision:?} 5 s"));
        assert_overlay(w, h, &b[1], &at(middle), 2.0, &format!("{precision:?} 6 s"));
        assert_overlay(w, h, &b[2], &at(big), 3.0, &format!("{precision:?} 7 s"));
    }
}

/// A file shorter than the time it was given: it goes when it runs out, the video shows again.
#[test]
fn an_overlay_shorter_than_its_slot_goes_when_it_ends() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = main_clip(&ff, dir.path(), 0, false);
    // 12 s long, given 18 s from 1 s: it runs out at 13 s.
    let ov = overlay_clip(&ff, dir.path(), "screen.mp4", None, false);
    let rect = Rect::new(0.55, 0.05, 0.4, 0.9);
    let o = placed(&ff, &ov, 1.0, (0.0, 18.0), rect);
    for precision in [Precision::Fast, Precision::Exact] {
        let out = tempfile::tempdir().unwrap();
        let case = export(
            &ff,
            &src,
            out.path(),
            &[(0.0, 100.0)],
            precision,
            &[],
            std::slice::from_ref(&o),
        );
        assert_in_step(&case);
        let (w, h, b) = gray_frames(&ff, &case.result.path, &[360, 420, 480]);
        let (_, _, a) = gray_frames(&ff, &src, &[360, 420, 480]);
        let p = parts(rect, w as f64, h as f64, 360.0 / 640.0);
        assert_overlay(w, h, &b[0], &p, 11.0, &format!("{precision:?} 12 s"));
        for i in 1..3 {
            let d = diff(w, h, &a[i], &b[i], rect);
            assert!(
                d < SAME,
                "{precision:?}: after its file ended the video shows: {d}"
            );
        }
    }
}

/// A moving rounded mosaic under an overlay, in a re-encoded piece: the mask's chain of several
/// parts goes in the piece's graph before the overlay.
#[test]
fn a_moving_rounded_mask_under_an_overlay() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = main_clip(&ff, dir.path(), 0, false);
    let ov = overlay_clip(&ff, dir.path(), "screen.mp4", None, false);
    let rect = Rect::new(0.55, 0.05, 0.4, 0.9);
    let o = placed(&ff, &ov, 5.0, (1.0, 5.0), rect);
    let (a0, a1) = (
        Rect::new(0.02, 0.3, 0.3, 0.4),
        Rect::new(0.6, 0.3, 0.35, 0.4),
    );
    let mut m = Mask::new(1, MaskKind::Mosaic { block: 20.0 }, 4.5, 8.5, a0);
    m.shape = MaskShape::Rounded;
    m.insert_key(5.0, a0);
    m.insert_key(8.0, a1);
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 100.0)],
        Precision::Fast,
        std::slice::from_ref(&m),
        std::slice::from_ref(&o),
    );
    assert_in_step(&case);
    assert_eq!(decode_errors(&ff, &case.result.path), "");
    let (w, h, b) = gray_frames(&ff, &case.result.path, &[150, 240]);
    let (_, _, a) = gray_frames(&ff, &src, &[150, 240]);
    let p = parts(rect, w as f64, h as f64, 360.0 / 640.0);
    // At 5 s the mask is on the left, the overlay on the right; at 8 s the mask is under it.
    let core = Rect::new(0.07, 0.4, 0.2, 0.2);
    assert!(diff(w, h, &a[0], &b[0], core) > 12.0, "the mask is drawn");
    assert_overlay(w, h, &b[0], &p, 1.0, "5 s");
    assert_overlay(w, h, &b[1], &p, 4.0, "8 s, over the mask");
}

/// Every kind of chain is a graph ffmpeg accepts: odd sizes, 10 bit frames, turned pictures on
/// both sides, each fit, a border, corners, opacity and motion.
#[test]
fn every_overlay_chain_runs_in_ffmpeg() {
    let Some(ff) = tools() else { return };
    let media = |rotation: f64| OverlayMedia {
        width: 359,
        height: 641,
        rotation,
        duration: 1.0,
        ..OverlayMedia::default()
    };
    let mut boxed = OverlayClip::new(
        "ov",
        media(0.0),
        0.1,
        1.0,
        Rect::new(0.31, 0.12, 0.33, 0.51),
    );
    boxed.fit = Fit::Cover;
    boxed.radius = 0.2;
    boxed.opacity = 0.7;
    boxed.border = Some(vuna_videoedit::overlay::Border {
        width: 3.0,
        rgba: [255, 255, 255, 255],
    });
    let mut moving = OverlayClip::new("ov", media(-90.0), 0.0, 1.0, Rect::new(0.0, 0.0, 0.3, 0.3));
    moving.motion = true;
    moving.radius = 0.1;
    moving
        .keyframes
        .push(MaskKey::at(0.8, Rect::new(0.5, 0.41, 0.49, 0.57)));
    let mut stretched = OverlayClip::new(
        "ov",
        media(180.0),
        0.2,
        1.0,
        Rect::new(0.6, 0.6, 0.39, 0.39),
    );
    stretched.fit = Fit::Stretch;
    for (size, fmt, ten, turns) in [
        ("641x361", "yuv420p", false, 1u8),
        ("320x240", "yuv420p10le", true, 0),
        ("361x641", "yuv420p", false, 3),
    ] {
        let (w, hgt) = size.split_once('x').unwrap();
        let pic = Picture {
            width: w.parse().unwrap(),
            height: hgt.parse().unwrap(),
            quarter_turns: turns,
            ten_bit: ten,
            mirrored: false,
        };
        for clip in [&boxed, &moving, &stretched] {
            let s = overlay::Source {
                clip,
                input: "[1:v]".into(),
                shift: 0.0,
            };
            let chain =
                overlay::labelled_chain(&[s], &pic, 0.0, None, "[0:v]", "[out]", "t").unwrap();
            ffmpeg(
                &ff,
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("testsrc2=s={size}:r=10:d=1,format={fmt}"),
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=s=359x641:r=7:d=1",
                    "-filter_complex",
                    &chain,
                    "-map",
                    "[out]",
                    "-f",
                    "null",
                    "-",
                ],
            );
        }
    }
}
