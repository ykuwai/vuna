//! A sound that runs on past the end of the video, exported with a real ffmpeg on clips made
//! here with lavfi: the picture gets a tail (the last frame held, or black) as long as the
//! sound, the video before it is still copied packet for packet, and the sound stays in step.
//! The original is a 440 Hz tone, the clip a 1000 Hz tone. A test skips itself (with a note on
//! stderr) when ffmpeg or an encoder it needs is missing.

mod common;

use common::*;
use std::fs;
use std::path::{Path, PathBuf};
use vuna_videoedit::mask::Rect;
use vuna_videoedit::{
    AudioClip, AudioTimeline, CancelFlag, ClipKind, ClipMode, ExportPlan, Ffmpeg, Mask, MaskKind,
    Precision, StreamKind, TailMode, VideoPiece,
};

const W: usize = 320;
const H: usize = 180;

/// 320x180 with a tone ([`tone_source`]).
fn source(ff: &Ffmpeg, dir: &Path, secs: u32, container: &str) -> PathBuf {
    tone_source(ff, dir, &format!("{W}x{H}"), secs, container, true)
}

fn take(file: &Path, secs: f64, at: f64) -> AudioTimeline {
    let mut c = AudioClip::new(file, secs, at, ClipKind::Recording);
    c.mode = ClipMode::Replace;
    let mut t = AudioTimeline::default();
    t.add(c);
    t
}

/// Every frame of the main video, gray.
fn frames(ff: &Ffmpeg, path: &Path) -> Vec<Vec<u8>> {
    gray_frames(ff, path, &[]).2
}

fn mean_abs_diff(a: &[u8], b: &[u8]) -> f64 {
    diff(W, H, a, b, WHOLE)
}

fn mean_of(a: &[u8]) -> f64 {
    mean(W, H, a, WHOLE)
}

/// `(size, hash)` of every coded picture of the main video.
fn coded(ff: &Ffmpeg, path: &Path) -> Vec<(String, String)> {
    packets(ff, path)
        .into_iter()
        .map(|(_, s, h)| (s, h))
        .collect()
}

/// The checks every export with a tail passes: the verifier is content, the picture is the
/// planned length (the video plus the tail), the sound as long as the picture, no decode
/// errors, and the tail's sound is the clip's to its very end. Returns the sound.
fn assert_tailed(ff: &Ffmpeg, case: &Case, tail_secs: f64) -> Vec<f32> {
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    let v = span_of(&case.index, StreamKind::Video);
    assert!(
        (v - case.plan.duration).abs() < 1.5 / FPS,
        "picture {v} s against {}",
        case.plan.duration
    );
    let a = span_of(&case.index, StreamKind::Audio);
    assert!((a - v).abs() < 0.03, "sound {a} s against picture {v} s");
    assert_eq!(decode_errors(ff, &case.result.path), "");
    let x = samples(ff, &case.result.path);
    let end = case.plan.duration;
    for t in [end - tail_secs + 0.1, end - tail_secs / 2.0, end - 0.05] {
        assert_clip_alone(&x, t);
    }
    x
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
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.5, 1000);
    let out = tempfile::tempdir().unwrap();
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(0.0, 6.0)],
        Precision::Fast,
        &[],
        |opt| {
            opt.audio = Some(take(&wav, 2.5, 4.5).clone());
            opt.tail_mode = TailMode::Hold;
        },
    );
    assert_eq!(fs::read(&src).unwrap(), before, "the source was modified");
    assert_eq!(case.plan.precision, Precision::Smart);
    assert_eq!(tail_frames(&case.plan), 30);
    assert!((case.plan.duration - 7.0).abs() < 1e-6);
    let x = assert_tailed(&ff, &case, 1.0);
    assert_original(&x, 2.0);
    assert_clip_alone(&x, 5.0);

    // 180 frames of the video, then 30 of the tail, each the video's last frame.
    let (a, b) = (frames(&ff, &src), frames(&ff, &case.result.path));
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
    let (pa, pb) = (coded(&ff, &src), coded(&ff, &case.result.path));
    assert_eq!(pa[..], pb[..180], "the copied packets differ");
}

#[test]
fn a_hold_stretches_the_last_picture_with_no_sound_added() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 6, "mp4");
    let out = tempfile::tempdir().unwrap();
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(0.0, 6.0)],
        Precision::Fast,
        &[],
        |opt| {
            opt.hold_until = 6.0 + 2.0;
        },
    );
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    assert_eq!(tail_frames(&case.plan), 60);
    assert!((case.plan.duration - 8.0).abs() < 1e-6);
    let v = span_of(&case.index, StreamKind::Video);
    assert!((v - 8.0).abs() < 1.5 / FPS, "picture {v} s");
    let a = span_of(&case.index, StreamKind::Audio);
    assert!((a - v).abs() < 0.03, "sound {a} s against picture {v} s");
    assert_eq!(decode_errors(&ff, &case.result.path), "");
    // The original sound stops where the video did; the stretch is silent.
    let x = samples(&ff, &case.result.path);
    assert_original(&x, 2.0);
    let rate = x.len() as f64 / 8.0;
    let quiet = &x[(6.3 * rate) as usize..(7.8 * rate) as usize];
    assert!(
        quiet.iter().all(|s| s.abs() < 0.01),
        "the stretch is silent"
    );
    let (a, b) = (frames(&ff, &src), frames(&ff, &case.result.path));
    assert_eq!(b.len(), 240);
    for f in &b[180..] {
        assert!(mean_abs_diff(&a[179], f) < 1.0);
    }
}

#[test]
fn black_after_a_cut_end_in_a_transport_stream() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 6, "ts");
    let wav = tone_wav(&ff, dir.path(), "take.wav", 3.0, 1000);
    let out = tempfile::tempdir().unwrap();
    // The middle and the last two seconds are removed; the take runs from 3.5 s to 0.5 s past
    // the end: its sound in the removed end is gone, 0.5 s of it make the tail.
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(0.0, 2.0), (2.5, 4.0)],
        Precision::Smart,
        &[],
        |opt| {
            opt.audio = Some(take(&wav, 3.0, 3.5).clone());
            opt.tail_mode = TailMode::Black;
        },
    );
    assert_eq!(tail_frames(&case.plan), 15);
    assert_tailed(&ff, &case, 0.5);
    let all = frames(&ff, &case.result.path);
    let n = all.len();
    // The kept video (its first part ends on a clean boundary a frame early), then the tail.
    assert_eq!(n, ((case.plan.duration - 0.5) * FPS).round() as usize + 15);
    assert!(n >= 118, "{n} frames");
    assert!(mean_of(&all[n - 16]) > 40.0, "the last frame of the video");
    for f in &all[n - 15..] {
        // Video black (16 of limited range) is 0 in gray.
        let m = mean_of(f);
        assert!(m < 1.0, "a black frame is {m}");
    }
}

#[test]
fn exact_mode_pads_the_picture_and_a_masked_last_frame_stays_masked() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 6, "mp4");
    let wav = tone_wav(&ff, dir.path(), "take.wav", 1.0, 1000);
    let audio = take(&wav, 1.0, 5.5);
    // Exact (everything made again) and black; exact and held: with the mask below.
    let out_black = tempfile::tempdir().unwrap();
    let case = export_with(
        &ff,
        &src,
        out_black.path(),
        &[(0.0, 6.0)],
        Precision::Exact,
        &[],
        |opt| {
            opt.audio = Some(audio.clone());
            opt.tail_mode = TailMode::Black;
        },
    );
    assert_eq!(case.plan.precision, Precision::Exact);
    assert_tailed(&ff, &case, 0.5);
    let b = frames(&ff, &case.result.path);
    assert_eq!(b.len(), 195);
    assert!(mean_of(&b[179]) > 40.0);
    for f in &b[180..] {
        assert!(mean_of(f) < 1.0, "a black frame is {}", mean_of(f));
    }

    // A mask over the last second: the held frame is the masked one, in both ways of making it.
    let r = Rect::new(0.25, 0.25, 0.5, 0.5);
    let solid = Mask::new(1, MaskKind::Mosaic { block: 40.0 }, 5.0, 6.0, r);
    let plain = frames(&ff, &src);
    for precision in [Precision::Fast, Precision::Exact] {
        let out = tempfile::tempdir().unwrap();
        let case = export_with(
            &ff,
            &src,
            out.path(),
            &[(0.0, 6.0)],
            precision,
            std::slice::from_ref(&solid),
            |opt| {
                opt.audio = Some(audio.clone());
                opt.tail_mode = TailMode::Hold;
            },
        );
        assert_tailed(&ff, &case, 0.5);
        let b = frames(&ff, &case.result.path);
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
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0, 1000);
    let index = index_of(&ff, &src);
    let mix = vuna_videoedit::plan::preview_mix_to(&index, &take(&wav, 2.0, 3.0), 0.0);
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

/// A transport stream cut before its end, its last kept frame held: the tail holds that frame,
/// not one from the part cut away (ffmpeg's seek there lands after the asked time).
#[test]
fn the_held_frame_of_a_transport_stream_is_the_last_kept_one() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 12, "ts");
    let wav = tone_wav(&ff, dir.path(), "take.wav", 3.0, 1000);
    let out = tempfile::tempdir().unwrap();
    // Kept to 9.5 s; the take from 10.5 s runs 1.5 s past the end of the video (12 s).
    let case = export_with(
        &ff,
        &src,
        out.path(),
        &[(0.0, 9.5)],
        Precision::Smart,
        &[],
        |opt| {
            opt.audio = Some(take(&wav, 3.0, 10.5).clone());
            opt.tail_mode = TailMode::Hold;
        },
    );
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    let n = tail_frames(&case.plan);
    assert!(n >= 40, "{n} tail frames");
    let (a, b) = (frames(&ff, &src), frames(&ff, &case.result.path));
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
