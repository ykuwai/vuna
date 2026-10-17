//! The edit's sound, end to end with a real ffmpeg on clips made here with lavfi: the original
//! is a 440 Hz tone, every clip a 1000 Hz tone, so what is heard where can be measured. A test
//! skips itself (with a note on stderr) when ffmpeg or an encoder it needs is missing.

mod common;

use common::*;
use std::fs;
use std::path::Path;
use vuna_videoedit::audio::EDGE_FADE;
use vuna_videoedit::mask::Rect;
use vuna_videoedit::plan::preview_mix_to;
use vuna_videoedit::{
    AudioClip, AudioTimeline, Backend, CancelFlag, ClipKind, ClipMode, ExportPlan, Ffmpeg, Mask,
    MaskKind, MaskShape, PlanOptions, Precision, StreamKind, TrackKind,
};

fn export_sound(
    ff: &Ffmpeg,
    src: &Path,
    out: &Path,
    keep: &[(f64, f64)],
    precision: Precision,
    audio: &AudioTimeline,
) -> Case {
    let options = PlanOptions {
        precision,
        audio: Some(audio.clone()),
        ..PlanOptions::default()
    };
    export(ff, src, out, keep, &options, &[])
}

/// Where the source moment `t` lands in the output of `plan` (seconds).
fn out_time(plan: &ExportPlan, t: f64) -> f64 {
    for k in &plan.kept {
        if t >= k.effective.0 && t < k.effective.1 {
            return k.out_start + (t - k.effective.0);
        }
    }
    panic!("{t} is not kept");
}

fn assert_both(x: &[f32], t: f64) {
    let (a, b) = heard(x, t);
    assert!(
        (a - TONE).abs() < TONE * 0.15 && (b - TONE).abs() < TONE * 0.15,
        "at {t:.3}: 440 Hz {a:.4}, 1000 Hz {b:.4}"
    );
}

/// The moment the 1000 Hz tone reaches half its level, searched in 0.5 ms steps around `near`
/// with 4 ms windows.
fn onset(x: &[f32], near: f64) -> f64 {
    let mut t = near - 0.03;
    while t < near + 0.03 {
        if amplitude(x, 1000.0, t, 0.004) > TONE * 0.5 {
            return t;
        }
        t += 0.0005;
    }
    panic!("no onset near {near}");
}

/// Sound and picture end together.
fn assert_ends_together(case: &Case, tolerance: f64) {
    let (a, v) = (
        span_of(&case.index, StreamKind::Audio),
        span_of(&case.index, StreamKind::Video),
    );
    assert!((a - v).abs() < tolerance, "audio {a} video {v}");
}

fn take(file: &Path, secs: f64, at: f64, mode: ClipMode) -> AudioClip {
    let mut c = AudioClip::new(file, secs, at, ClipKind::Recording);
    c.mode = mode;
    c
}

fn timeline(clips: Vec<AudioClip>) -> AudioTimeline {
    let mut t = AudioTimeline::default();
    for c in clips {
        t.add(c);
    }
    t
}

#[test]
fn a_sound_only_change_copies_the_picture_and_replaces_the_take_span() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 12, "mp4", true);
    let before = fs::read(&src).unwrap();
    let wav = tone_wav(&ff, dir.path(), "take.wav", 3.0, 1000);
    let out = tempfile::tempdir().unwrap();
    let t = timeline(vec![take(&wav, 3.0, 5.0, ClipMode::Replace)]);
    let case = export_sound(&ff, &src, out.path(), &[(0.0, 12.0)], Precision::Fast, &t);
    assert!(case.plan.identity);
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    // The picture is the source's, packet for packet.
    assert_eq!(
        video_packets(&ff, &case.result.path),
        video_packets(&ff, &src)
    );
    assert_eq!(fs::read(&src).unwrap(), before, "the source was modified");
    // The sound: the original, the take alone for its span, the original again.
    let x = samples(&ff, &case.result.path);
    for t in [1.0, 4.9, 8.1, 11.5] {
        assert_original(&x, t);
    }
    for t in [5.05, 6.5, 7.95] {
        assert_clip_alone(&x, t);
    }
    // The take starts where it was put, within a couple of milliseconds (its edge fade
    // reaches half level halfway).
    let at = onset(&x, 5.0);
    assert!(
        (at - (5.0 + EDGE_FADE / 2.0)).abs() < 0.003,
        "the take starts at {at:.4}"
    );
    // Sound and picture end together.
    assert_ends_together(&case, 0.03);
}

#[test]
fn a_mixed_clip_is_added_at_full_level() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 8, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "music.wav", 2.0, 1000);
    let out = tempfile::tempdir().unwrap();
    let t = timeline(vec![take(&wav, 2.0, 3.0, ClipMode::Mix)]);
    let case = export_sound(&ff, &src, out.path(), &[(0.0, 8.0)], Precision::Fast, &t);
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    let x = samples(&ff, &case.result.path);
    assert_original(&x, 2.0);
    for t in [3.1, 4.0, 4.9] {
        assert_both(&x, t);
    }
    assert_original(&x, 5.5);
    // Muting the original leaves the clip alone over silence.
    let mut t = t.clone();
    t.set_original_muted(true);
    let case = export_sound(&ff, &src, out.path(), &[(0.0, 8.0)], Precision::Fast, &t);
    let x = samples(&ff, &case.result.path);
    assert_clip_alone(&x, 4.0);
    let (a, b) = heard(&x, 6.0);
    assert!(a < 0.005 && b < 0.005, "silence expected, {a} {b}");
}

#[test]
fn a_take_across_a_cut_is_cut_with_the_picture() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 20, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 4.0, 1000);
    let out = tempfile::tempdir().unwrap();
    // The take covers 6 to 10 s; 8 to 12 s is removed (12 s is a keyframe).
    let t = timeline(vec![take(&wav, 4.0, 6.0, ClipMode::Replace)]);
    let case = export_sound(
        &ff,
        &src,
        out.path(),
        &[(0.0, 8.0), (12.0, 20.0)],
        Precision::Fast,
        &t,
    );
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    let x = samples(&ff, &case.result.path);
    assert_original(&x, out_time(&case.plan, 5.0));
    assert_clip_alone(&x, out_time(&case.plan, 7.0));
    assert_clip_alone(&x, out_time(&case.plan, 7.95));
    assert_original(&x, out_time(&case.plan, 12.1));
    assert_original(&x, out_time(&case.plan, 19.0));
    assert_in_sync(&case);
}

#[test]
fn smart_and_exact_cuts_carry_the_new_sound_too() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 20, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0, 1000);
    let index = index_of(&ff, &src);
    let out = tempfile::tempdir().unwrap();
    let t = timeline(vec![take(&wav, 2.0, 13.0, ClipMode::Replace)]);
    for precision in [Precision::Smart, Precision::Exact] {
        if let Err(why) = ff.supports(precision, &index) {
            eprintln!("skipped {precision:?}: {why}");
            continue;
        }
        // Cuts between keyframes: the picture is made again around them.
        let case = export_sound(
            &ff,
            &src,
            out.path(),
            &[(0.0, 7.5), (12.3, 20.0)],
            precision,
            &t,
        );
        assert_eq!(case.plan.precision, precision);
        assert!(
            case.result.report.ok(),
            "{precision:?}: {:?}",
            case.result.report.problems
        );
        let x = samples(&ff, &case.result.path);
        assert_original(&x, out_time(&case.plan, 5.0));
        assert_original(&x, out_time(&case.plan, 12.5));
        assert_clip_alone(&x, out_time(&case.plan, 14.0));
        assert_original(&x, out_time(&case.plan, 16.0));
        let want = out_time(&case.plan, 13.0) + EDGE_FADE / 2.0;
        let at = onset(&x, want);
        assert!(
            (at - want).abs() < 0.004,
            "{precision:?}: {at} against {want}"
        );
        assert_ends_together(&case, 0.04);
    }
}

#[test]
fn a_transport_stream_that_starts_late_keeps_the_take_in_place() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 12, "ts", true);
    let index = index_of(&ff, &src);
    assert!(index.start_secs > 0.5, "start {}", index.start_secs);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0, 1000);
    let out = tempfile::tempdir().unwrap();
    let t = timeline(vec![take(&wav, 2.0, 3.0, ClipMode::Replace)]);
    let case = export_sound(
        &ff,
        &src,
        out.path(),
        &[(0.0, 6.0), (8.0, 12.0)],
        Precision::Fast,
        &t,
    );
    assert_eq!(case.result.path.extension().unwrap(), "ts");
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    let x = samples(&ff, &case.result.path);
    assert_original(&x, out_time(&case.plan, 2.0));
    assert_clip_alone(&x, out_time(&case.plan, 4.0));
    assert_original(&x, out_time(&case.plan, 9.0));
    let want = out_time(&case.plan, 3.0) + EDGE_FADE / 2.0;
    let at = onset(&x, want);
    assert!((at - want).abs() < 0.004, "{at} against {want}");
}

#[test]
fn a_video_without_sound_gets_a_track_for_its_clips() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 8, "mp4", false);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0, 1000);
    let out = tempfile::tempdir().unwrap();
    let t = timeline(vec![take(&wav, 2.0, 2.0, ClipMode::Mix)]);
    let case = export_sound(&ff, &src, out.path(), &[(0.0, 8.0)], Precision::Fast, &t);
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    let x = samples(&ff, &case.result.path);
    assert_clip_alone(&x, 3.0);
    let (a, b) = heard(&x, 6.0);
    assert!(a < 0.005 && b < 0.005, "silence expected, {a} {b}");
    assert_ends_together(&case, 0.03);
}

#[test]
fn the_preview_renders_the_uncut_mix() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 8, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0, 1000);
    let index = index_of(&ff, &src);
    let t = timeline(vec![take(&wav, 2.0, 3.0, ClipMode::Replace)]);
    let out = dir.path().join("preview.wav");
    let mix = preview_mix_to(&index, &t, 0.0);
    ff.render_mix(&src, &mix, &out, &CancelFlag::new(), &mut |_| {})
        .unwrap();
    let x = samples(&ff, &out);
    assert!(
        (x.len() as f64 / f64::from(RATE) - index.duration_secs).abs() < 0.002,
        "{} samples",
        x.len()
    );
    assert_original(&x, 2.0);
    assert_clip_alone(&x, 4.0);
    assert_original(&x, 6.0);
    // The file's length as ffprobe says it, for a dropped file.
    let secs = ff.audio_secs(&wav, &CancelFlag::new()).unwrap();
    assert!((secs - 2.0).abs() < 0.01, "{secs}");
    assert_eq!(
        ff.audio_secs(&dir.path().join("nothing.wav"), &CancelFlag::new()),
        None
    );
}

#[test]
fn masks_a_take_and_a_cut_in_one_export() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 16, "mp4", true);
    let before = fs::read(&src).unwrap();
    let wav = tone_wav(&ff, dir.path(), "take.wav", 1.0, 1000);
    if let Err(why) = ff.supports(Precision::Smart, &index_of(&ff, &src)) {
        vuna_core::tools_missing(&why.to_string());
        return;
    }
    // A mosaic over 3 to 5 s, a take replacing 4 to 5 s, and 6 to 10 s removed.
    let r = Rect::new(0.2, 0.2, 0.3, 0.3);
    let masks = [Mask::new(1, MaskKind::Mosaic { block: 20.0 }, 3.0, 5.0, r)];
    let options = PlanOptions {
        audio: Some(timeline(vec![take(&wav, 1.0, 4.0, ClipMode::Replace)])),
        ..PlanOptions::default()
    };
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 6.0), (10.0, 16.0)],
        &options,
        &masks,
    );
    let plan = &case.plan;
    assert_eq!(plan.precision, Precision::Smart);
    assert!(plan.audio_mix.is_some());
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    assert_eq!(fs::read(&src).unwrap(), before, "the source was modified");
    // The picture: the region changed under the mask (4 s, frame 120), not before it (1 s)
    // nor after the cut (12 s of the source, 8 s of the output).
    let (w, h, b) = gray_frames(&ff, &case.result.path, &[30, 120, 240]);
    let (_, _, a) = gray_frames(&ff, &src, &[30, 120, 360]);
    assert!(diff(w, h, &a[0], &b[0], r) < 4.0, "before the mask");
    assert!(diff(w, h, &a[1], &b[1], r) > 12.0, "under the mask");
    assert!(diff(w, h, &a[2], &b[2], r) < 4.0, "after the cut");
    // The sound: the take in its place, the original around it and after the cut.
    let x = samples(&ff, &case.result.path);
    assert_original(&x, out_time(plan, 2.0));
    assert_clip_alone(&x, out_time(plan, 4.5));
    assert_original(&x, out_time(plan, 5.5));
    assert_original(&x, out_time(plan, 12.0));
    let want = out_time(plan, 4.0) + EDGE_FADE / 2.0;
    let at = onset(&x, want);
    assert!((at - want).abs() < 0.004, "{at} against {want}");
    assert_ends_together(&case, 0.04);
    assert!((span_of(&case.index, StreamKind::Video) - plan.duration).abs() < 0.05);
}

/// The second take's tone: clear of 440 Hz's harmonics and of 1000 Hz.
const SECOND_HZ: f64 = 1500.0;

/// (440 Hz, 1000 Hz, 1500 Hz) amplitudes at output time `t`, over 40 ms.
fn heard3(x: &[f32], t: f64) -> (f64, f64, f64) {
    (
        amplitude(x, 440.0, t, 0.04),
        amplitude(x, 1000.0, t, 0.04),
        amplitude(x, SECOND_HZ, t, 0.04),
    )
}

/// Which of the three tones are heard at `t` (at about full level), and that the others are
/// not; `level` scales what "full" is for the ones heard.
fn assert_tones(x: &[f32], t: f64, want: (bool, bool, bool), level: (f64, f64, f64)) {
    let got = heard3(x, t);
    let check = |name: &str, on: bool, a: f64, l: f64| {
        if on {
            assert!(
                (a - TONE * l).abs() < TONE * l * 0.15,
                "at {t:.3}: {name} {a:.4}, wanted {:.4} ({got:?})",
                TONE * l
            );
        } else {
            assert!(
                a < TONE * 0.05,
                "at {t:.3}: {name} {a:.4} should be silent ({got:?})"
            );
        }
    };
    check("440 Hz", want.0, got.0, level.0);
    check("1000 Hz", want.1, got.1, level.1);
    check("1500 Hz", want.2, got.2, level.2);
}

fn assert_in_sync(case: &Case) {
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    assert_ends_together(case, 0.03);
    let v = span_of(&case.index, StreamKind::Video);
    assert!(
        (v - case.plan.duration).abs() < 0.05,
        "video {v} plan {}",
        case.plan.duration
    );
}

/// Two takes recorded over the same moment, placed as the editor places them: one track each.
fn two_takes(ff: &Ffmpeg, dir: &Path) -> (AudioTimeline, u64, u64) {
    let first = tone_wav(ff, dir, "take-1.wav", 3.0, 1000);
    let second = tone_wav(ff, dir, "take-2.wav", 3.0, SECOND_HZ as u32);
    let mut t = AudioTimeline::default();
    let a = t.place(take(&first, 3.0, 3.0, ClipMode::Replace), None);
    let b = t.place(take(&second, 3.0, 4.0, ClipMode::Replace), None);
    let (ta, tb) = (t.clip(a).unwrap().track, t.clip(b).unwrap().track);
    assert_ne!(ta, tb, "the second take goes on a track of its own");
    (t, ta, tb)
}

const ALL: (f64, f64, f64) = (1.0, 1.0, 1.0);

#[test]
fn two_takes_over_the_same_moment_on_two_tracks_are_both_heard() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 10, "mp4", true);
    let (t, _, _) = two_takes(&ff, dir.path());
    let out = tempfile::tempdir().unwrap();
    let case = export_sound(&ff, &src, out.path(), &[(0.0, 10.0)], Precision::Fast, &t);
    assert_in_sync(&case);
    let x = samples(&ff, &case.result.path);
    assert_tones(&x, 2.0, (true, false, false), ALL);
    assert_tones(&x, 3.5, (false, true, false), ALL);
    // Both takes together, the original silenced by both.
    assert_tones(&x, 5.0, (false, true, true), ALL);
    assert_tones(&x, 6.5, (false, false, true), ALL);
    assert_tones(&x, 8.0, (true, false, false), ALL);
    // The second take starts where it was put.
    let w = 0.004;
    let mut at = 3.97;
    while amplitude(&x, SECOND_HZ, at, w) < TONE * 0.5 {
        at += 0.0005;
        assert!(at < 4.03, "no onset of the second take");
    }
    assert!((at - (4.0 + EDGE_FADE / 2.0)).abs() < 0.003, "onset {at}");
    // The preview renders the same.
    let index = index_of(&ff, &src);
    let wav = dir.path().join("preview.wav");
    ff.render_mix(
        &src,
        &preview_mix_to(&index, &t, 0.0),
        &wav,
        &CancelFlag::new(),
        &mut |_| {},
    )
    .unwrap();
    let p = samples(&ff, &wav);
    assert_tones(&p, 5.0, (false, true, true), ALL);
    assert_tones(&p, 6.5, (false, false, true), ALL);
}

#[test]
fn track_mute_solo_and_volume_are_honoured_in_the_export() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 10, "mp4", true);
    let (base, ta, tb) = two_takes(&ff, dir.path());
    let out = tempfile::tempdir().unwrap();
    let run = |t: &AudioTimeline| {
        let case = export_sound(&ff, &src, out.path(), &[(0.0, 10.0)], Precision::Fast, t);
        assert_in_sync(&case);
        samples(&ff, &case.result.path)
    };

    // The second track muted: it neither sounds nor silences.
    let mut t = base.clone();
    t.set_track_muted(tb, true);
    let x = run(&t);
    assert_tones(&x, 5.0, (false, true, false), ALL);
    assert_tones(&x, 6.5, (true, false, false), ALL);

    // The second track soloed: it alone, over silence.
    let mut t = base.clone();
    t.set_track_solo(tb, true);
    let x = run(&t);
    assert_tones(&x, 2.0, (false, false, false), ALL);
    assert_tones(&x, 5.0, (false, false, true), ALL);

    // The Original soloed: the video's own sound, whole.
    let mut t = base.clone();
    t.set_original_solo(true);
    assert!(!t.changes_sound());
    let x = run(&t);
    for at in [2.0, 3.5, 5.0, 6.5] {
        assert_tones(&x, at, (true, false, false), ALL);
    }

    // The first track 6 dB down: its tone at half the level, the other's as it was.
    let mut t = base.clone();
    t.set_track_gain(ta, -6.0206);
    let x = run(&t);
    assert_tones(&x, 3.5, (false, true, false), (1.0, 0.5, 1.0));
    assert_tones(&x, 5.0, (false, true, true), (1.0, 0.5, 1.0));
}

#[test]
fn a_take_past_the_end_makes_a_tail_only_while_its_track_is_heard() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 6, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "late.wav", 2.5, SECOND_HZ as u32);
    let first = tone_wav(&ff, dir.path(), "early.wav", 2.0, 1000);
    let mut t = AudioTimeline::default();
    t.place(take(&first, 2.0, 1.0, ClipMode::Replace), None);
    let voice = t.add_track(TrackKind::Voice, 9);
    // 4.5 s to 7 s: 1 s past the end, on a track of its own.
    t.add(take(&wav, 2.5, 4.5, ClipMode::Replace).on(voice));
    let out = tempfile::tempdir().unwrap();
    let case = export_sound(&ff, &src, out.path(), &[(0.0, 6.0)], Precision::Fast, &t);
    assert!(
        (case.plan.duration - 7.0).abs() < 1e-6,
        "{}",
        case.plan.duration
    );
    assert_in_sync(&case);
    let x = samples(&ff, &case.result.path);
    assert_tones(&x, 2.0, (false, true, false), ALL);
    assert_tones(&x, 5.0, (false, false, true), ALL);
    assert_tones(&x, 6.5, (false, false, true), ALL);
    // Its track muted: no tail, and the original is back under it.
    t.set_track_muted(voice, true);
    let case = export_sound(&ff, &src, out.path(), &[(0.0, 6.0)], Precision::Fast, &t);
    assert!(
        (case.plan.duration - 6.0).abs() < 0.05,
        "{}",
        case.plan.duration
    );
    assert_in_sync(&case);
    let x = samples(&ff, &case.result.path);
    assert_tones(&x, 5.0, (true, false, false), ALL);
}

/// One side of a file's first sound stream: `side` 0 left, 1 right.
fn side(ff: &Ffmpeg, path: &Path, side: usize) -> Vec<f32> {
    let pan = format!("pan=mono|c0=c{side}");
    let rate = RATE.to_string();
    let raw = ffmpeg_out(
        ff,
        &[
            "-i",
            s(path),
            "-map",
            "0:a:0",
            "-af",
            &pan,
            "-ar",
            &rate,
            "-f",
            "f32le",
            "-",
        ],
    );
    raw.as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

fn render(ff: &Ffmpeg, src: &Path, t: &AudioTimeline, out: &Path) -> Vec<f32> {
    let index = index_of(ff, src);
    ff.render_mix(
        src,
        &preview_mix_to(&index, t, 0.0),
        out,
        &CancelFlag::new(),
        &mut |_| {},
    )
    .unwrap();
    samples(ff, out)
}

/// 0 percent is silence: a clip at 0, a clip on a track at 0, the original at 0. A replacing
/// clip at 0 still silences the original where it is.
#[test]
fn zero_percent_is_silence() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 6, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0, 1000);
    let floor = vuna_videoedit::audio::GAIN_RANGE.0;
    let out = dir.path().join("p.wav");
    // A replacing take at 0 percent: silence where it is.
    let mut c = take(&wav, 2.0, 2.0, ClipMode::Replace);
    c.gain_db = floor;
    let x = render(&ff, &src, &timeline(vec![c.clone()]), &out);
    let (a, b) = heard(&x, 3.0);
    assert!(a < 1e-4 && b < 1e-4, "silence: {a} {b}");
    assert_original(&x, 1.0);
    // A mixed one: the original alone.
    c.mode = ClipMode::Mix;
    let x = render(&ff, &src, &timeline(vec![c.clone()]), &out);
    let (a, b) = heard(&x, 3.0);
    assert!((a - TONE).abs() < TONE * 0.1 && b < TONE * 0.05, "{a} {b}");
    // A take at 100 percent on a track at 0 percent.
    let mut t = timeline(vec![take(&wav, 2.0, 2.0, ClipMode::Mix)]);
    let track = t.clips[0].track;
    t.tracks.iter_mut().find(|k| k.id == track).unwrap().gain_db = floor;
    let x = render(&ff, &src, &t, &out);
    assert!(heard(&x, 3.0).1 < TONE * 0.05);
    // The original at 0 percent.
    let mut t = AudioTimeline::default();
    t.set_original_gain(floor);
    let x = render(&ff, &src, &t, &out);
    assert!(x.iter().all(|v| v.abs() < 1e-4), "the original is silent");
    // A silent take past the end makes no tail.
    let mut late = take(&wav, 2.0, 5.0, ClipMode::Replace);
    late.gain_db = floor;
    assert_eq!(vuna_videoedit::tail::sound_end(&timeline(vec![late])), 0.0);
}

/// A mono take into a stereo video is at its own level on both sides (not 3 dB down).
#[test]
fn a_mono_take_is_at_its_own_level_on_both_sides() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 6, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0, 1000);
    let t = timeline(vec![take(&wav, 2.0, 2.0, ClipMode::Replace)]);
    let out = dir.path().join("p.wav");
    let index = index_of(&ff, &src);
    ff.render_mix(
        &src,
        &preview_mix_to(&index, &t, 0.0),
        &out,
        &CancelFlag::new(),
        &mut |_| {},
    )
    .unwrap();
    for k in 0..2 {
        let x = side(&ff, &out, k);
        let b = amplitude(&x, 1000.0, 3.0, 0.04);
        assert!((b - TONE).abs() < TONE * 0.05, "side {k}: {b}");
        let a = amplitude(&x, 440.0, 1.0, 0.04);
        assert!(
            (a - TONE).abs() < TONE * 0.05,
            "side {k}, the original: {a}"
        );
    }
    // And in an export.
    let o = tempfile::tempdir().unwrap();
    let case = export_sound(&ff, &src, o.path(), &[(0.0, 6.0)], Precision::Fast, &t);
    for k in 0..2 {
        let x = side(&ff, &case.result.path, k);
        let b = amplitude(&x, 1000.0, 3.0, 0.04);
        assert!((b - TONE).abs() < TONE * 0.08, "export side {k}: {b}");
    }
}

/// Layers summed above full scale are limited to -1 dBFS; a sum that cannot go over is left
/// as it is.
#[test]
fn the_sum_is_limited_below_full_scale() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 6, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0, 1000);
    let mut c = take(&wav, 2.0, 2.0, ClipMode::Mix);
    c.gain_db = 20.0; // 1.25 alone, more with the original.
    let out = dir.path().join("p.wav");
    let x = render(&ff, &src, &timeline(vec![c]), &out);
    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(peak <= 0.8913 + 1e-3 && peak > 0.8, "peak {peak}");
    // Away from the loud part, the original is untouched.
    assert_original(&x, 0.5);
}

/// The waveform of a sound that starts after the picture starts that late; a clip's waveform
/// starts at its first sample.
#[test]
fn the_waveform_of_a_late_sound_starts_late() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("late.mp4");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=30:d=4",
            "-itsoffset",
            "0.5",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=3.5",
            "-c:v",
            "libx264",
            "-c:a",
            "aac",
            s(&src),
        ],
    );
    let index = index_of(&ff, &src);
    let peaks = ff
        .waveform_of_video(&src, &index, &CancelFlag::new())
        .unwrap()
        .unwrap();
    let per_sec = peaks.levels.len() as f64 / index.duration_secs;
    let first = peaks.levels.iter().position(|&l| l > 100).unwrap() as f64 / per_sec;
    assert!((first - 0.5).abs() < 0.05, "the sound starts at {first} s");
    let from_first = ff
        .waveform(&src, index.duration_secs, &CancelFlag::new())
        .unwrap()
        .unwrap();
    let f0 = from_first.levels.iter().position(|&l| l > 100).unwrap() as f64 / per_sec;
    assert!(f0 < 0.1, "from the first sample: {f0}");
}

/// A clip file that is gone stops the mix with its name, before ffmpeg runs.
#[test]
fn a_missing_clip_file_is_named() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 4, "mp4", true);
    let gone = dir.path().join("gone take.wav");
    let t = timeline(vec![take(&gone, 1.0, 1.0, ClipMode::Replace)]);
    let index = index_of(&ff, &src);
    let err = ff
        .render_mix(
            &src,
            &preview_mix_to(&index, &t, 0.0),
            &dir.path().join("p.wav"),
            &CancelFlag::new(),
            &mut |_| {},
        )
        .unwrap_err();
    assert!(err.to_string().contains("gone take.wav"), "{err}");
}

/// Seventy takes and thirty moving masks: graphs far longer than a command line may be (the
/// limit on Windows is 32,767 characters) go to ffmpeg in files, and the export is right. The
/// masks are short (drawing thirty moving masks over a whole video takes ffmpeg long), their
/// keyframes many.
#[test]
fn seventy_takes_and_thirty_moving_masks_fit() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 20, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 0.2, 1000);
    let clips: Vec<AudioClip> = (0..70)
        .map(|k| take(&wav, 0.2, 0.5 + f64::from(k) * 0.27, ClipMode::Replace))
        .collect();
    let t = timeline(clips);
    let masks: Vec<Mask> = (0..30)
        .map(|k| {
            let solid = MaskKind::Solid {
                rgba: [0, 0, 0, 255],
            };
            let mut m = Mask::new(k + 1, solid, 4.1, 4.6, Rect::new(0.0, 0.0, 0.1, 0.1));
            m.shape = MaskShape::Ellipse;
            for j in 0..12 {
                let x = f64::from((j + k as u32) % 9) * 0.1;
                m.insert_key(4.1 + f64::from(j) * 0.04, Rect::new(x, 0.3, 0.1, 0.1));
            }
            m
        })
        .collect();
    for (precision, masks) in [
        (Precision::Smart, &masks[..]),
        (Precision::Exact, &masks[..2]),
    ] {
        let options = PlanOptions {
            precision,
            audio: Some(t.clone()),
            ..PlanOptions::default()
        };
        let o = tempfile::tempdir().unwrap();
        let case = export(&ff, &src, o.path(), &[(0.0, 20.0)], &options, masks);
        let x = samples(&ff, &case.result.path);
        // Take 10 (2.2 s to 2.4 s) and take 60 (16.7 s to 16.9 s) are heard, the original
        // before the first.
        assert_clip_alone(&x, 2.3);
        assert_clip_alone(&x, 16.8);
        assert_original(&x, 0.25);
    }
}

/// Part of the original muted, another made louder: silence only in the muted part, with soft
/// edges (no jump from one sample to the next), +6 dB in the louder one, and the export sounds
/// like the preview.
#[test]
fn a_muted_and_a_louder_part_of_the_original() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = tone_source(&ff, dir.path(), "640x360", 7, "mp4", true);
    let mut t = AudioTimeline::default();
    let muted = t.add_region(None, 2.0, 3.0, 0.0).unwrap();
    t.set_region_muted(muted, true);
    t.add_region(None, 4.0, 5.0, 6.0).unwrap();
    let x = render(&ff, &src, &t, &dir.path().join("p.wav"));
    assert_original(&x, 1.5);
    assert!(
        heard(&x, 2.5).0 < TONE * 0.01,
        "silent where muted: {}",
        heard(&x, 2.5).0
    );
    assert_original(&x, 3.5);
    let loud = heard(&x, 4.5).0;
    assert!((loud / TONE - 2.0).abs() < 0.1, "+6 dB: {}", loud / TONE);
    assert_original(&x, 6.0);
    // The edges are ramps, not steps: no sample jumps more than the tone itself moves.
    let rate = f64::from(RATE);
    let steepest = |a: f64, b: f64| {
        let (a, b) = ((a * rate) as usize, (b * rate) as usize);
        x[a..b]
            .windows(2)
            .fold(0f32, |m, w| m.max((w[1] - w[0]).abs()))
    };
    let steady = steepest(1.0, 1.5);
    for edge in [2.0, 3.0, 4.0, 5.0] {
        let s = steepest(edge - 0.02, edge + 0.02);
        assert!(s <= steady * 2.1 + 1e-4, "at {edge}: {s} against {steady}");
    }
    // The export (cut nowhere) has the same sound.
    let case = export_sound(&ff, &src, dir.path(), &[(0.0, 7.0)], Precision::Fast, &t);
    let y = samples(&ff, &case.result.path);
    for at in [1.5, 2.5, 3.5, 4.5, 6.0] {
        let (p, e) = (heard(&x, at).0, heard(&y, at).0);
        assert!(
            (p - e).abs() < TONE * 0.08,
            "at {at}: preview {p}, export {e}"
        );
    }
}

/// A region is one step of the edit's history, and comes back with Undo and Redo.
#[test]
fn a_region_is_undone_and_redone() {
    let mut e = vuna_videoedit::EditList::new(10.0);
    assert!(e.edit_audio(|a| a.add_region(None, 1.0, 2.0, -6.0).is_some()));
    assert_eq!(e.audio().regions(None).len(), 1);
    assert!(e.has_changes());
    assert!(e.undo());
    assert!(e.audio().regions(None).is_empty());
    assert!(!e.has_changes());
    assert!(e.redo());
    assert_eq!(e.audio().regions(None)[0].gain_db, -6.0);
}
