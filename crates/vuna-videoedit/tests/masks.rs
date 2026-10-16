//! Masks drawn by real exports, on synthetic clips made here with lavfi. A test skips itself
//! (with a note on stderr) when ffmpeg or libx264 is missing.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use vuna_videoedit::mask::{Rect, filter_chain};
use vuna_videoedit::{
    Backend, CancelFlag, ExportPlan, ExportRequest, ExportResult, Ffmpeg, Mask, MaskKind,
    MaskShape, MediaIndex, Picture, PlanOptions, Precision, StreamKind, VideoPiece,
    encoded_seconds, plan_with_masks,
};

const W: usize = 640;
const H: usize = 360;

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

/// Fine waves that move every frame: a mosaic or a blur changes them a lot, encoding a little.
const PATTERN: &str = "nullsrc=s=160x90:r=30:d=20,\
    geq=lum='128+90*sin(X*1.3+N*0.2)*sin(Y*1.1+N*0.05)':cb='128+40*sin(X*0.2)':cr=128,\
    scale=640:360:flags=bicubic";

/// 640x360 30 fps, 20 s, a keyframe every 2 s with two B frames, AAC; `container` mp4 or ts;
/// `rotation` a display rotation (counter clockwise degrees) or 0.
fn clip(ff: &Ffmpeg, dir: &Path, container: &str, rotation: i32) -> PathBuf {
    let base = dir.join(format!("base.{container}"));
    let mut args: Vec<String> = [
        "-f",
        "lavfi",
        "-i",
        PATTERN,
        "-f",
        "lavfi",
        "-i",
        "sine=f=440:r=48000:d=20",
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
    ]
    .iter()
    .map(|a| a.to_string())
    .collect();
    if container == "ts" {
        args.extend(["-f".into(), "mpegts".into()]);
    }
    args.push(s(&base).into());
    ffmpeg(ff, &args.iter().map(String::as_str).collect::<Vec<_>>());
    if rotation == 0 {
        return base;
    }
    let out = dir.join(format!("clip.{container}"));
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

struct Case {
    plan: ExportPlan,
    result: ExportResult,
    index: MediaIndex,
}

fn export(
    ff: &Ffmpeg,
    src: &Path,
    out: &Path,
    keep: &[(f64, f64)],
    precision: Precision,
    masks: &[Mask],
) -> Case {
    let index = Arc::new(ff.probe(src, &CancelFlag::new()).unwrap());
    let options = PlanOptions {
        precision,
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
    let result = ff
        .export(&request, &mut |_| {}, &CancelFlag::new())
        .unwrap();
    let index = ff.probe(&result.path, &CancelFlag::new()).unwrap();
    Case {
        plan,
        result,
        index,
    }
}

/// Gray frames `n` (frame numbers) of the main video, upright as shown, `w`x`h` each.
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

/// Mean absolute difference of two gray frames over a region (fractions of the picture).
fn diff(w: usize, h: usize, a: &[u8], b: &[u8], r: Rect) -> f64 {
    let (x0, y0) = ((r.x * w as f64) as usize, (r.y * h as f64) as usize);
    let (x1, y1) = (
        ((r.x + r.w) * w as f64) as usize,
        ((r.y + r.h) * h as f64) as usize,
    );
    let mut sum = 0u64;
    let mut n = 0u64;
    for y in y0..y1.min(h) {
        for x in x0..x1.min(w) {
            sum += u64::from(a[y * w + x].abs_diff(b[y * w + x]));
            n += 1;
        }
    }
    sum as f64 / n.max(1) as f64
}

/// Changed: well above what re-encoding alone does. Unchanged: below it.
const CHANGED: f64 = 12.0;
const SAME: f64 = 4.0;

fn mosaic(start: f64, end: f64, r: Rect) -> Mask {
    Mask::new(1, MaskKind::Mosaic { block: 20.0 }, start, end, r)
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

/// `(pts, size, hash)` of every packet of the main video in copy mode, without the parameter
/// sets and access unit delimiters that a copy through MPEG-TS adds (the coded pictures are left).
fn packets(ff: &Ffmpeg, path: &Path) -> Vec<(i64, String, String)> {
    let text = String::from_utf8(ffmpeg_out(
        ff,
        &[
            "-i",
            s(path),
            "-map",
            "0:v:0",
            "-c",
            "copy",
            "-bsf:v",
            "filter_units=remove_types=7|8|9",
            "-f",
            "framemd5",
            "-",
        ],
    ))
    .unwrap();
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| {
            let f: Vec<&str> = l.split(',').map(str::trim).collect();
            (f[2].parse().unwrap(), f[4].to_string(), f[5].to_string())
        })
        .collect()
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

#[test]
fn a_still_mosaic_changes_its_region_only_and_copies_every_other_gop() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = clip(&ff, dir.path(), "mp4", 0);
    let before = fs::read(&src).unwrap();
    let out = tempfile::tempdir().unwrap();
    let r = Rect::new(0.25, 0.25, 0.25, 0.25);
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 100.0)],
        Precision::Fast,
        &[mosaic(5.0, 7.0, r)],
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
    let src_index = ff.probe(&src, &CancelFlag::new()).unwrap();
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
            // The end is trimmed so that the export without the mask is not a plain copy.
            let keep = [(0.0, 19.5)];
            let case = export(
                &ff,
                &src,
                out.path(),
                &keep,
                precision,
                &[Mask::new(1, MaskKind::Blur { sigma: 12.0 }, 5.0, 6.0, r)],
            );
            // The sound is exactly as far from the picture as without the mask.
            let plain = export(&ff, &src, out.path(), &keep, precision, &[]);
            let gap = |c: &Case| {
                let v = c.index.main_video().unwrap();
                let a = (0..c.index.streams.len())
                    .find(|&i| c.index.streams[i].kind == Some(StreamKind::Audio))
                    .unwrap();
                span(&c.index, a) - span(&c.index, v)
            };
            assert!(
                (gap(&case) - gap(&plain)).abs() < 0.002,
                "{container} {precision:?}: {} against {}",
                gap(&case),
                gap(&plain)
            );
            assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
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
        let case = export(
            &ff,
            &src,
            out.path(),
            &[(0.0, 100.0)],
            precision,
            &[mosaic(5.0, 7.0, r)],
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
fn a_moving_ellipse_follows_its_keyframes() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = clip(&ff, dir.path(), "mp4", 0);
    let out = tempfile::tempdir().unwrap();
    let left = Rect::new(0.05, 0.3, 0.3, 0.4);
    let right = Rect::new(0.65, 0.3, 0.3, 0.4);
    let mut m = mosaic(4.5, 7.5, left);
    m.shape = MaskShape::Ellipse;
    m.insert_key(5.0, left);
    m.insert_key(7.0, right);
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 100.0)],
        Precision::Fast,
        &[m],
    );
    assert_in_step(&case);
    // The middle of each ellipse (its corners are outside it).
    let core = |r: Rect| Rect::new(r.x + r.w * 0.3, r.y + r.h * 0.3, r.w * 0.4, r.h * 0.4);
    let corner = |r: Rect| Rect::new(r.x, r.y, r.w * 0.12, r.h * 0.12);
    // 5 s (frame 150) on the left, 7 s (frame 210) on the right, 6 s in the middle.
    let (w, h, a) = gray_frames(&ff, &src, &[150, 180, 210]);
    let (_, _, b) = gray_frames(&ff, &case.result.path, &[150, 180, 210]);
    assert!(diff(w, h, &a[0], &b[0], core(left)) > CHANGED);
    assert!(diff(w, h, &a[0], &b[0], core(right)) < SAME);
    assert!(
        diff(w, h, &a[0], &b[0], corner(left)) < SAME,
        "an ellipse leaves its corners"
    );
    assert!(diff(w, h, &a[2], &b[2], core(right)) > CHANGED);
    assert!(diff(w, h, &a[2], &b[2], core(left)) < SAME);
    let middle = Rect::new(0.35, 0.3, 0.3, 0.4);
    assert!(diff(w, h, &a[1], &b[1], core(middle)) > CHANGED);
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
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 100.0)],
        Precision::Fast,
        &[m],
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
    let plain = dir.path().join("plain.mp4");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=0x3366CC:s=320x180:r=30:d=2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            s(&plain),
        ],
    );
    let f = ff.frame_at(&plain, 1.0, &CancelFlag::new()).unwrap();
    let c = f.sample(0.3, 0.7, 1).unwrap();
    for (g, want) in c.iter().zip([0x33u8, 0x66, 0xCC]) {
        assert!(g.abs_diff(want) <= 6, "{c:?}");
    }
}

#[test]
fn cuts_and_masks_together() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = clip(&ff, dir.path(), "mp4", 0);
    let out = tempfile::tempdir().unwrap();
    let r = Rect::new(0.2, 0.2, 0.3, 0.3);
    // A smart cut with a head to re-encode, a mask across the removed part.
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(1.5, 6.5), (12.3, 18.0)],
        Precision::Smart,
        &[mosaic(5.0, 13.0, r)],
    );
    assert_in_step(&case);
    assert_eq!(decode_errors(&ff, &case.result.path), "");
    let v = case.index.main_video().unwrap();
    assert!((span(&case.index, v) - case.plan.duration).abs() < 0.05);
    // 5.0 s of the source is output 3.5 s (frame 105); 12.3 s is output 5.0 s (frame 150).
    let (w, h, b) = gray_frames(&ff, &case.result.path, &[90, 105, 150, 170]);
    let (_, _, a) = gray_frames(&ff, &src, &[135, 150, 369, 389]);
    assert!(diff(w, h, &a[0], &b[0], r) < SAME, "before the mask");
    assert!(diff(w, h, &a[1], &b[1], r) > CHANGED);
    assert!(diff(w, h, &a[2], &b[2], r) > CHANGED);
    assert!(diff(w, h, &a[3], &b[3], r) > CHANGED);
}

/// One frame as mpv shows it (`vf` set as the editor sets it on its player), gray, upright.
fn mpv_frame(ff: &Ffmpeg, src: &Path, vf: &str, start: f64, dir: &Path) -> Vec<u8> {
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
        .arg(format!("--vf={vf}"))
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

/// The player draws what the export draws: the editor's `vf` string (mpv's quoting, the
/// export's chain on the frames as decoded, mpv's time) on a turned clip, a moving rounded mask.
#[test]
fn the_players_filter_draws_what_the_export_draws() {
    let Some(ff) = tools() else { return };
    if Command::new("mpv").arg("--version").output().is_err() {
        eprintln!("skipped: no mpv");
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
    let index = ff.probe(&src, &CancelFlag::new()).unwrap();
    let pic = Picture::coded(&index.streams[index.main_video().unwrap()]);
    let chain = filter_chain(std::slice::from_ref(&m), &pic, 0.0, None).unwrap();
    let vf = format!("@vunamasks:lavfi=graph=%{}%{chain}", chain.len());
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 100.0)],
        Precision::Fast,
        &[m],
    );
    // 6 s (a keyframe, where mpv lands exactly): the mask halfway between its two places.
    let (w, h) = (H, W);
    let middle = Rect::new(0.275 + 0.4 * 0.25, 0.325 + 0.3 * 0.25, 0.4 * 0.5, 0.3 * 0.5);
    let far = Rect::new(0.0, 0.85, 0.3, 0.15);
    let masked = mpv_frame(&ff, &src, &vf, 6.0, dir.path());
    let plain = mpv_frame(&ff, &src, "", 6.0, dir.path());
    let exported = mpv_frame(&ff, &case.result.path, "", 6.0, dir.path());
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
    let before = mpv_frame(&ff, &src, &vf, 2.0, dir.path());
    let plain_before = mpv_frame(&ff, &src, "", 2.0, dir.path());
    assert!(diff(w, h, &before, &plain_before, a) < 0.5);
}

/// Every kind of chain is a graph ffmpeg accepts, on odd sizes and 10 bit frames too.
#[test]
fn every_chain_runs_in_ffmpeg() {
    let Some(ff) = tools() else { return };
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
    let masks = [moving, rounded, still_blur, still_solid];
    for (size, fmt, ten) in [
        ("641x361", "yuv420p", false),
        ("320x240", "yuv420p10le", true),
    ] {
        let (w, h) = size.split_once('x').unwrap();
        let pic = Picture {
            width: w.parse().unwrap(),
            height: h.parse().unwrap(),
            quarter_turns: 1,
            ten_bit: ten,
        };
        let chain = filter_chain(&masks, &pic, 0.0, None).unwrap();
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
    }
}
