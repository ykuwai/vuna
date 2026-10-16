//! A sound that runs on past the end of the video, exported with a real ffmpeg on clips made
//! here with lavfi: the picture gets a tail (the last frame held, or black) as long as the
//! sound, the video before it is still copied packet for packet, and the sound stays in step.
//! The original is a 440 Hz tone, the clip a 1000 Hz tone. A test skips itself (with a note on
//! stderr) when ffmpeg or an encoder it needs is missing.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use vuna_videoedit::mask::Rect;
use vuna_videoedit::{
    AudioClip, AudioTimeline, Backend, CancelFlag, ClipKind, ClipMode, ExportPlan, ExportRequest,
    ExportResult, Ffmpeg, Mask, MaskKind, MediaIndex, PlanOptions, Precision, StreamKind, TailMode,
    VideoPiece, plan_with_masks,
};

const RATE: u32 = 48_000;
const TONE: f64 = 0.125;
const FPS: f64 = 30.0;
const W: usize = 320;
const H: usize = 180;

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

fn ffmpeg_out(ff: &Ffmpeg, args: &[&str]) -> Vec<u8> {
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
    out.stdout
}

/// 320x180 30 fps H.264, `secs` long, a keyframe every 2 s with two B frames, and a 440 Hz
/// stereo tone. A moving picture, so the last frame is told apart from the others.
fn source(ff: &Ffmpeg, dir: &Path, secs: u32, container: &str) -> PathBuf {
    let out = dir.join(format!("clip.{container}"));
    let video = format!("testsrc2=s={W}x{H}:r=30:d={secs}");
    let tone = format!("sine=f=440:r={RATE}:d={secs}");
    let mut args = vec![
        "-f",
        "lavfi",
        "-i",
        &video,
        "-f",
        "lavfi",
        "-i",
        &tone,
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
        "-b:a",
        "192k",
        "-ac",
        "2",
    ];
    if container == "ts" {
        args.extend(["-f", "mpegts"]);
    }
    args.push(s(&out));
    ffmpeg_out(ff, &args);
    out
}

fn tone_wav(ff: &Ffmpeg, dir: &Path, secs: f64) -> PathBuf {
    let out = dir.join("take.wav");
    let tone = format!("sine=f=1000:r={RATE}:d={secs}");
    ffmpeg_out(
        ff,
        &["-f", "lavfi", "-i", &tone, "-c:a", "pcm_s16le", s(&out)],
    );
    out
}

struct Case {
    plan: ExportPlan,
    result: ExportResult,
    index: MediaIndex,
}

#[allow(clippy::too_many_arguments)]
fn export(
    ff: &Ffmpeg,
    src: &Path,
    out: &Path,
    keep: &[(f64, f64)],
    precision: Precision,
    audio: &AudioTimeline,
    mode: TailMode,
    masks: &[Mask],
) -> Case {
    let index = Arc::new(ff.probe(src, &CancelFlag::new()).unwrap());
    let options = PlanOptions {
        precision,
        audio: Some(audio.clone()),
        tail_mode: mode,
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
        .unwrap_or_else(|e| panic!("export: {e}"));
    let index = ff.probe(&result.path, &CancelFlag::new()).unwrap();
    Case {
        plan,
        result,
        index,
    }
}

fn take(file: &Path, secs: f64, at: f64) -> AudioTimeline {
    let mut c = AudioClip::new(file, secs, at, ClipKind::Recording);
    c.mode = ClipMode::Replace;
    let mut t = AudioTimeline::default();
    t.add(c);
    t
}

/// Every frame of the main video, gray, `W`x`H`.
fn gray_frames(ff: &Ffmpeg, path: &Path) -> Vec<Vec<u8>> {
    let raw = ffmpeg_out(
        ff,
        &[
            "-i",
            s(path),
            "-map",
            "0:v:0",
            "-vf",
            "format=gray",
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "-",
        ],
    );
    raw.chunks(W * H).map(<[u8]>::to_vec).collect()
}

fn mean_abs_diff(a: &[u8], b: &[u8]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| f64::from(x.abs_diff(*y)))
        .sum::<f64>()
        / a.len() as f64
}

fn mean(a: &[u8]) -> f64 {
    a.iter().map(|&x| f64::from(x)).sum::<f64>() / a.len() as f64
}

/// Decoded frame hashes of the main video.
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

/// `(size, hash)` of every packet of the main video in copy mode, without the parameter sets
/// and access unit delimiters that a copy through MPEG-TS adds.
fn packets(ff: &Ffmpeg, path: &Path) -> Vec<(String, String)> {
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
            (f[4].to_string(), f[5].to_string())
        })
        .collect()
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

fn span(index: &MediaIndex, kind: StreamKind) -> f64 {
    let i = (0..index.streams.len())
        .find(|&i| index.streams[i].kind == Some(kind))
        .expect("stream");
    let tb = index.streams[i].time_base.unwrap();
    let pk = &index.packets[i];
    let first = pk.iter().map(|p| p.pts).min().unwrap().max(0);
    let end = pk.iter().map(|p| p.pts + p.duration).max().unwrap();
    tb.secs(end - first)
}

/// The first audio stream decoded to mono f32 at [`RATE`], sample 0 where the picture starts.
fn samples(ff: &Ffmpeg, path: &Path) -> Vec<f32> {
    let index = ff.probe(path, &CancelFlag::new()).unwrap();
    let start = index.main_video().map_or(0.0, |v| {
        let tb = index.streams[v].time_base.unwrap();
        tb.secs(index.packets[v].iter().map(|p| p.pts).min().unwrap())
    });
    let align = format!(
        "aresample=async=1:min_hard_comp=0.001:first_pts={}",
        (start * f64::from(RATE)).round() as i64
    );
    let out = ffmpeg_out(
        ff,
        &[
            "-copyts",
            "-i",
            s(path),
            "-map",
            "0:a:0",
            "-af",
            &align,
            "-ac",
            "1",
            "-ar",
            &RATE.to_string(),
            "-f",
            "f32le",
            "-",
        ],
    );
    out.as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

/// The amplitude of `hz` in `window` seconds centred at `t` (Goertzel).
fn amplitude(x: &[f32], hz: f64, t: f64, window: f64) -> f64 {
    let n = (window * f64::from(RATE)) as usize;
    let start = ((t - window / 2.0) * f64::from(RATE)).round().max(0.0) as usize;
    let end = (start + n).min(x.len());
    if end <= start {
        return 0.0;
    }
    let w = 2.0 * std::f64::consts::PI * hz / f64::from(RATE);
    let coeff = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for &v in &x[start..end] {
        let s0 = f64::from(v) + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    let power = s1 * s1 + s2 * s2 - coeff * s1 * s2;
    2.0 * power.max(0.0).sqrt() / (end - start) as f64
}

fn assert_original(x: &[f32], t: f64) {
    let (a, b) = (amplitude(x, 440.0, t, 0.04), amplitude(x, 1000.0, t, 0.04));
    assert!(
        a > TONE * 0.8 && b < TONE * 0.05,
        "at {t:.3}: 440 Hz {a:.4}, 1000 Hz {b:.4}"
    );
}

fn assert_clip_alone(x: &[f32], t: f64) {
    let (a, b) = (amplitude(x, 440.0, t, 0.04), amplitude(x, 1000.0, t, 0.04));
    assert!(
        a < TONE * 0.05 && b > TONE * 0.8,
        "at {t:.3}: 440 Hz {a:.4}, 1000 Hz {b:.4}"
    );
}

/// The checks every export with a tail passes: the verifier is content, the picture is the
/// planned length (the video plus the tail), the sound as long as the picture, no decode
/// errors, and the tail's sound is the clip's to its very end.
fn assert_tailed(ff: &Ffmpeg, case: &Case, tail_secs: f64) {
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    let v = span(&case.index, StreamKind::Video);
    assert!(
        (v - case.plan.duration).abs() < 1.5 / FPS,
        "picture {v} s against {}",
        case.plan.duration
    );
    let a = span(&case.index, StreamKind::Audio);
    assert!((a - v).abs() < 0.03, "sound {a} s against picture {v} s");
    assert_eq!(decode_errors(ff, &case.result.path), "");
    let x = samples(ff, &case.result.path);
    let end = case.plan.duration;
    for t in [end - tail_secs + 0.1, end - tail_secs / 2.0, end - 0.05] {
        assert_clip_alone(&x, t);
    }
}

fn tail_frames(plan: &ExportPlan) -> usize {
    match plan.video_pieces.last() {
        Some(VideoPiece::Tail { frames, .. }) => *frames,
        other => panic!("no tail: {other:?}"),
    }
}

#[test]
fn the_last_frame_is_held_while_the_take_runs_on_and_the_video_is_still_copied() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 6, "mp4");
    let before = fs::read(&src).unwrap();
    // A take from 4.5 s, 2.5 s long: 1 s past the end.
    let wav = tone_wav(&ff, dir.path(), 2.5);
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 6.0)],
        Precision::Fast,
        &take(&wav, 2.5, 4.5),
        TailMode::Hold,
        &[],
    );
    assert_eq!(fs::read(&src).unwrap(), before, "the source was modified");
    assert_eq!(case.plan.precision, Precision::Smart);
    assert_eq!(tail_frames(&case.plan), 30);
    assert!((case.plan.duration - 7.0).abs() < 1e-6);
    assert_tailed(&ff, &case, 1.0);
    let x = samples(&ff, &case.result.path);
    assert_original(&x, 2.0);
    assert_clip_alone(&x, 5.0);

    // 180 frames of the video, then 30 of the tail, each the video's last frame.
    let (a, b) = (gray_frames(&ff, &src), gray_frames(&ff, &case.result.path));
    assert_eq!(a.len(), 180);
    assert_eq!(b.len(), 210);
    let last = &a[179];
    assert!(mean_abs_diff(last, &a[178]) > 2.0, "the picture moves");
    for (k, f) in b[180..].iter().enumerate() {
        let d = mean_abs_diff(last, f);
        assert!(d < 1.0, "tail frame {k} is {d} off the last frame");
    }
    // The video itself is the source's: the same pictures, the same coded packets.
    let (ha, hb) = (
        frame_hashes(&ff, &src),
        frame_hashes(&ff, &case.result.path),
    );
    assert_eq!(ha[..], hb[..180]);
    let (pa, pb) = (packets(&ff, &src), packets(&ff, &case.result.path));
    assert_eq!(pa[..], pb[..180], "the copied packets differ");
}

#[test]
fn black_after_a_cut_end_in_a_transport_stream() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 6, "ts");
    let wav = tone_wav(&ff, dir.path(), 3.0);
    let out = tempfile::tempdir().unwrap();
    // The middle and the last two seconds are removed; the take runs from 3.5 s to 0.5 s past
    // the end: its sound in the removed end is gone, 0.5 s of it make the tail.
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 2.0), (2.5, 4.0)],
        Precision::Smart,
        &take(&wav, 3.0, 3.5),
        TailMode::Black,
        &[],
    );
    assert_eq!(tail_frames(&case.plan), 15);
    assert_tailed(&ff, &case, 0.5);
    let frames = gray_frames(&ff, &case.result.path);
    let n = frames.len();
    // The kept video (its first part ends on a clean boundary a frame early), then the tail.
    assert_eq!(n, ((case.plan.duration - 0.5) * FPS).round() as usize + 15);
    assert!(n >= 118, "{n} frames");
    assert!(mean(&frames[n - 16]) > 40.0, "the last frame of the video");
    for f in &frames[n - 15..] {
        // Video black (16 of limited range) is 0 in gray.
        let m = mean(f);
        assert!(m < 1.0, "a black frame is {m}");
    }
}

#[test]
fn exact_mode_pads_the_picture_and_a_masked_last_frame_stays_masked() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 6, "mp4");
    let wav = tone_wav(&ff, dir.path(), 1.0);
    let out = tempfile::tempdir().unwrap();
    let audio = take(&wav, 1.0, 5.5);
    // Exact: everything made again, the last frame cloned.
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 6.0)],
        Precision::Exact,
        &audio,
        TailMode::Hold,
        &[],
    );
    assert_eq!(case.plan.precision, Precision::Exact);
    assert_tailed(&ff, &case, 0.5);
    let b = gray_frames(&ff, &case.result.path);
    assert_eq!(b.len(), 195);
    for f in &b[180..] {
        assert!(mean_abs_diff(&b[179], f) < 1.0);
    }
    // Exact and black.
    let out_black = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out_black.path(),
        &[(0.0, 6.0)],
        Precision::Exact,
        &audio,
        TailMode::Black,
        &[],
    );
    assert_tailed(&ff, &case, 0.5);
    let b = gray_frames(&ff, &case.result.path);
    assert_eq!(b.len(), 195);
    assert!(mean(&b[179]) > 40.0);
    for f in &b[180..] {
        assert!(mean(f) < 1.0, "a black frame is {}", mean(f));
    }

    // A mask over the last second: the held frame is the masked one, in both ways of making it.
    let r = Rect::new(0.25, 0.25, 0.5, 0.5);
    let solid = Mask::new(1, MaskKind::Mosaic { block: 40.0 }, 5.0, 6.0, r);
    let plain = gray_frames(&ff, &src);
    for precision in [Precision::Fast, Precision::Exact] {
        let out = tempfile::tempdir().unwrap();
        let case = export(
            &ff,
            &src,
            out.path(),
            &[(0.0, 6.0)],
            precision,
            &audio,
            TailMode::Hold,
            std::slice::from_ref(&solid),
        );
        assert_tailed(&ff, &case, 0.5);
        let b = gray_frames(&ff, &case.result.path);
        assert_eq!(b.len(), 195, "{precision:?}");
        let masked_last = &b[179];
        assert!(
            mean_abs_diff(masked_last, &plain[179]) > 1.5,
            "{precision:?}: the last frame is masked"
        );
        for f in &b[180..] {
            assert!(
                mean_abs_diff(masked_last, f) < 1.0,
                "{precision:?}: the tail holds the masked frame"
            );
        }
    }
}

#[test]
fn the_preview_of_the_sound_runs_through_the_tail() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 4, "mp4");
    let wav = tone_wav(&ff, dir.path(), 2.0);
    let index = ff.probe(&src, &CancelFlag::new()).unwrap();
    let mix = vuna_videoedit::plan::preview_mix(&index, &take(&wav, 2.0, 3.0));
    assert!((mix.duration - 5.0).abs() < 1e-9);
    let out = dir.path().join("preview.wav");
    ff.render_mix(&src, &mix, &out, &CancelFlag::new(), &mut |_| {})
        .unwrap();
    let x = samples_of_wav(&ff, &out);
    let secs = x.len() as f64 / f64::from(RATE);
    assert!((secs - 5.0).abs() < 0.01, "{secs} s");
    assert_original(&x, 1.5);
    for t in [3.5, 4.5, 4.9] {
        assert_clip_alone(&x, t);
    }
}

fn samples_of_wav(ff: &Ffmpeg, path: &Path) -> Vec<f32> {
    let out = ffmpeg_out(
        ff,
        &[
            "-i",
            s(path),
            "-ac",
            "1",
            "-ar",
            &RATE.to_string(),
            "-f",
            "f32le",
            "-",
        ],
    );
    out.as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

/// A transport stream cut before its end, its last kept frame held: the tail holds that frame,
/// not one from the part cut away (ffmpeg's seek there lands after the asked time).
#[test]
fn the_held_frame_of_a_transport_stream_is_the_last_kept_one() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 12, "ts");
    let wav = tone_wav(&ff, dir.path(), 3.0);
    let out = tempfile::tempdir().unwrap();
    // Kept to 9.5 s; the take from 10.5 s runs 1.5 s past the end of the video (12 s).
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 9.5)],
        Precision::Smart,
        &take(&wav, 3.0, 10.5),
        TailMode::Hold,
        &[],
    );
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    let n = tail_frames(&case.plan);
    assert!(n >= 40, "{n} tail frames");
    let (a, b) = (gray_frames(&ff, &src), gray_frames(&ff, &case.result.path));
    let kept = b.len() - n;
    // The last kept frame of the output is a source frame shortly before 9.5 s.
    let last = &b[kept - 1];
    let k = (0..a.len())
        .min_by(|&i, &j| mean_abs_diff(&a[i], last).total_cmp(&mean_abs_diff(&a[j], last)))
        .unwrap();
    assert!(
        (k as f64 / FPS - 9.45).abs() < 0.1,
        "the last kept frame is source frame {k}"
    );
    for (i, f) in b[kept..].iter().enumerate() {
        let d = mean_abs_diff(last, f);
        assert!(d < 1.5, "tail frame {i} is {d} off the last kept frame");
    }
    // Not a frame of the part cut away.
    assert!(mean_abs_diff(&a[300], &b[kept]) > 2.0);
}
