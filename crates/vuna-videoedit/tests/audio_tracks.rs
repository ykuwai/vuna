//! The edit's sound, end to end with a real ffmpeg on clips made here with lavfi: the original
//! is a 440 Hz tone, every clip a 1000 Hz tone, so what is heard where can be measured. A test
//! skips itself (with a note on stderr) when ffmpeg or an encoder it needs is missing.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use vuna_videoedit::audio::EDGE_FADE;
use vuna_videoedit::plan::preview_mix;
use vuna_videoedit::{
    AudioClip, AudioTimeline, Backend, CancelFlag, ClipKind, ClipMode, ExportPlan, ExportRequest,
    ExportResult, Ffmpeg, MediaIndex, PlanOptions, Precision, StreamKind, TrackKind, plan,
};

const RATE: u32 = 48_000;
/// lavfi's `sine` amplitude.
const TONE: f64 = 0.125;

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

/// 640x360 30 fps H.264 with a keyframe every 2 s and two B frames; a 440 Hz tone (stereo
/// unless `mono`, none when `audio` is false). `container` is `mp4` or `ts`.
fn source(ff: &Ffmpeg, dir: &Path, secs: u32, container: &str, audio: bool) -> PathBuf {
    let out = dir.join(format!("clip.{container}"));
    let video = format!("testsrc2=s=640x360:r=30:d={secs}");
    let tone = format!("sine=f=440:r={RATE}:d={secs}");
    let mut args: Vec<&str> = vec!["-f", "lavfi", "-i", &video];
    if audio {
        args.extend(["-f", "lavfi", "-i", &tone]);
    }
    args.extend([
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
    ]);
    if audio {
        // Stereo with the tone at full level on each side (ffmpeg's own upmix would put it
        // 3 dB down on each).
        args.extend([
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-af",
            "pan=stereo|c0=c0|c1=c0",
        ]);
    }
    if container == "ts" {
        args.extend(["-f", "mpegts"]);
    }
    args.push(s(&out));
    ffmpeg(ff, &args);
    out
}

/// A 1000 Hz tone, `secs` long, mono 16-bit WAV.
fn tone_wav(ff: &Ffmpeg, dir: &Path, name: &str, secs: f64) -> PathBuf {
    tone_wav_hz(ff, dir, name, secs, 1000)
}

/// A `hz` tone, `secs` long, mono 16-bit WAV.
fn tone_wav_hz(ff: &Ffmpeg, dir: &Path, name: &str, secs: f64, hz: u32) -> PathBuf {
    let out = dir.join(name);
    let tone = format!("sine=f={hz}:r={RATE}:d={secs}");
    ffmpeg(
        ff,
        &["-f", "lavfi", "-i", &tone, "-c:a", "pcm_s16le", s(&out)],
    );
    out
}

fn index_of(ff: &Ffmpeg, path: &Path) -> MediaIndex {
    ff.probe(path, &CancelFlag::new()).unwrap()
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
    audio: &AudioTimeline,
) -> Case {
    let index = Arc::new(index_of(ff, src));
    let options = PlanOptions {
        precision,
        audio: Some(audio.clone()),
        ..PlanOptions::default()
    };
    let plan = plan(&index, keep, &options).unwrap();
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
    let index = index_of(ff, &result.path);
    Case {
        plan,
        result,
        index,
    }
}

/// The first audio stream of `path` decoded to mono f32 at [`RATE`], lined up by timestamps so
/// that sample 0 is the moment the picture starts (as a player lines them up: an MPEG-TS file
/// keeps the AAC encoder's priming before it, an MP4 hides it with an edit list).
fn samples(ff: &Ffmpeg, path: &Path) -> Vec<f32> {
    let index = index_of(ff, path);
    let start = index.main_video().map_or(0.0, |v| {
        let tb = index.streams[v].time_base.unwrap();
        tb.secs(index.packets[v].iter().map(|p| p.pts).min().unwrap())
    });
    // The left side alone: levels as they are on one side (a downmix would add the two).
    let align = format!(
        "aresample=async=1:min_hard_comp=0.001:first_pts={},pan=mono|c0=c0",
        (start * f64::from(RATE)).round() as i64
    );
    let out = Command::new(&ff.ffmpeg)
        .args([
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-copyts",
            "-i",
            s(path),
        ])
        .args(["-map", "0:a:0", "-af", &align, "-ar", &RATE.to_string()])
        .args(["-f", "f32le", "-"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

/// The amplitude of the `hz` component in `window` seconds centred at `t` (Goertzel).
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

/// Where the source moment `t` lands in the output of `plan` (seconds).
fn out_time(plan: &ExportPlan, t: f64) -> f64 {
    for k in &plan.kept {
        if t >= k.effective.0 && t < k.effective.1 {
            return k.out_start + (t - k.effective.0);
        }
    }
    panic!("{t} is not kept");
}

/// The output's sound at output time `t`: (440 Hz, 1000 Hz) amplitudes over 40 ms.
fn heard(x: &[f32], t: f64) -> (f64, f64) {
    (amplitude(x, 440.0, t, 0.04), amplitude(x, 1000.0, t, 0.04))
}

fn assert_original(x: &[f32], t: f64) {
    let (a, b) = heard(x, t);
    assert!(
        a > TONE * 0.8 && b < TONE * 0.05,
        "at {t:.3}: 440 Hz {a:.4}, 1000 Hz {b:.4}"
    );
}

fn assert_clip_alone(x: &[f32], t: f64) {
    let (a, b) = heard(x, t);
    assert!(
        a < TONE * 0.05 && b > TONE * 0.8,
        "at {t:.3}: 440 Hz {a:.4}, 1000 Hz {b:.4}"
    );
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

/// `framemd5` lines of the video stream in copy mode (timestamps, sizes, hashes).
fn video_packets(ff: &Ffmpeg, path: &Path) -> Vec<String> {
    let out = Command::new(&ff.ffmpeg)
        .args(["-hide_banner", "-nostdin", "-v", "error", "-i", s(path)])
        .args(["-map", "0:v:0", "-c", "copy", "-f", "framemd5", "-"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(str::to_string)
        .collect()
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
    let src = source(&ff, dir.path(), 12, "mp4", true);
    let before = fs::read(&src).unwrap();
    let wav = tone_wav(&ff, dir.path(), "take.wav", 3.0);
    let out = tempfile::tempdir().unwrap();
    let t = timeline(vec![take(&wav, 3.0, 5.0, ClipMode::Replace)]);
    let case = export(&ff, &src, out.path(), &[(0.0, 12.0)], Precision::Fast, &t);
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
    let (a, v) = (
        span(&case.index, StreamKind::Audio),
        span(&case.index, StreamKind::Video),
    );
    assert!((a - v).abs() < 0.03, "audio {a} video {v}");
}

#[test]
fn a_mixed_clip_is_added_at_full_level() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 8, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "music.wav", 2.0);
    let out = tempfile::tempdir().unwrap();
    let t = timeline(vec![take(&wav, 2.0, 3.0, ClipMode::Mix)]);
    let case = export(&ff, &src, out.path(), &[(0.0, 8.0)], Precision::Fast, &t);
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
    let case = export(&ff, &src, out.path(), &[(0.0, 8.0)], Precision::Fast, &t);
    let x = samples(&ff, &case.result.path);
    assert_clip_alone(&x, 4.0);
    let (a, b) = heard(&x, 6.0);
    assert!(a < 0.005 && b < 0.005, "silence expected, {a} {b}");
}

#[test]
fn a_take_across_a_cut_is_cut_with_the_picture() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 20, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 4.0);
    let out = tempfile::tempdir().unwrap();
    // The take covers 6 to 10 s; 8 to 12 s is removed (12 s is a keyframe).
    let t = timeline(vec![take(&wav, 4.0, 6.0, ClipMode::Replace)]);
    let case = export(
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
    let (a, v) = (
        span(&case.index, StreamKind::Audio),
        span(&case.index, StreamKind::Video),
    );
    assert!((a - v).abs() < 0.03, "audio {a} video {v}");
    assert!((v - case.plan.duration).abs() < 0.05);
}

#[test]
fn smart_and_exact_cuts_carry_the_new_sound_too() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 20, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0);
    let index = index_of(&ff, &src);
    let out = tempfile::tempdir().unwrap();
    let t = timeline(vec![take(&wav, 2.0, 13.0, ClipMode::Replace)]);
    for precision in [Precision::Smart, Precision::Exact] {
        if let Err(why) = ff.supports(precision, &index) {
            eprintln!("skipped {precision:?}: {why}");
            continue;
        }
        // Cuts between keyframes: the picture is made again around them.
        let case = export(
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
        let (a, v) = (
            span(&case.index, StreamKind::Audio),
            span(&case.index, StreamKind::Video),
        );
        assert!((a - v).abs() < 0.04, "{precision:?}: audio {a} video {v}");
    }
}

#[test]
fn a_transport_stream_that_starts_late_keeps_the_take_in_place() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 12, "ts", true);
    let index = index_of(&ff, &src);
    assert!(index.start_secs > 0.5, "start {}", index.start_secs);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0);
    let out = tempfile::tempdir().unwrap();
    let t = timeline(vec![take(&wav, 2.0, 3.0, ClipMode::Replace)]);
    let case = export(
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
    let src = source(&ff, dir.path(), 8, "mp4", false);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0);
    let out = tempfile::tempdir().unwrap();
    let t = timeline(vec![take(&wav, 2.0, 2.0, ClipMode::Mix)]);
    let case = export(&ff, &src, out.path(), &[(0.0, 8.0)], Precision::Fast, &t);
    assert!(case.result.report.ok(), "{:?}", case.result.report.problems);
    let x = samples(&ff, &case.result.path);
    assert_clip_alone(&x, 3.0);
    let (a, b) = heard(&x, 6.0);
    assert!(a < 0.005 && b < 0.005, "silence expected, {a} {b}");
    let (a, v) = (
        span(&case.index, StreamKind::Audio),
        span(&case.index, StreamKind::Video),
    );
    assert!((a - v).abs() < 0.03, "audio {a} video {v}");
}

#[test]
fn the_preview_renders_the_uncut_mix() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 8, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0);
    let index = index_of(&ff, &src);
    let t = timeline(vec![take(&wav, 2.0, 3.0, ClipMode::Replace)]);
    let out = dir.path().join("preview.wav");
    let mix = preview_mix(&index, &t);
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

/// Gray frames `n` of the main video (640x360, unrotated).
fn gray_frames(ff: &Ffmpeg, path: &Path, n: &[usize]) -> Vec<Vec<u8>> {
    let select = n
        .iter()
        .map(|k| format!("eq(n\\,{k})"))
        .collect::<Vec<_>>()
        .join("+");
    let out = Command::new(&ff.ffmpeg)
        .args(["-hide_banner", "-nostdin", "-v", "error", "-i", s(path)])
        .args(["-map", "0:v:0", "-vf"])
        .arg(format!("select='{select}',format=gray"))
        .args(["-fps_mode", "passthrough", "-f", "rawvideo", "-"])
        .output()
        .unwrap();
    let size = 640 * 360;
    assert_eq!(out.stdout.len(), size * n.len(), "frames {n:?}");
    out.stdout.chunks(size).map(<[u8]>::to_vec).collect()
}

/// Mean absolute difference of two 640x360 gray frames over a region (fractions).
fn region_diff(a: &[u8], b: &[u8], r: vuna_videoedit::mask::Rect) -> f64 {
    let (w, h) = (640usize, 360usize);
    let (x0, y0) = ((r.x * w as f64) as usize, (r.y * h as f64) as usize);
    let (x1, y1) = (
        ((r.x + r.w) * w as f64) as usize,
        ((r.y + r.h) * h as f64) as usize,
    );
    let (mut sum, mut n) = (0u64, 0u64);
    for y in y0..y1.min(h) {
        for x in x0..x1.min(w) {
            sum += u64::from(a[y * w + x].abs_diff(b[y * w + x]));
            n += 1;
        }
    }
    sum as f64 / n.max(1) as f64
}

#[test]
fn masks_a_take_and_a_cut_in_one_export() {
    use vuna_videoedit::mask::Rect;
    use vuna_videoedit::{Mask, MaskKind, plan_with_masks};
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let src = source(&ff, dir.path(), 16, "mp4", true);
    let before = fs::read(&src).unwrap();
    let wav = tone_wav(&ff, dir.path(), "take.wav", 1.0);
    let index = Arc::new(index_of(&ff, &src));
    if let Err(why) = ff.supports(Precision::Smart, &index) {
        eprintln!("skipped: {why}");
        return;
    }
    // A mosaic over 3 to 5 s, a take replacing 4 to 5 s, and 6 to 10 s removed.
    let r = Rect::new(0.2, 0.2, 0.3, 0.3);
    let masks = [Mask::new(1, MaskKind::Mosaic { block: 20.0 }, 3.0, 5.0, r)];
    let t = timeline(vec![take(&wav, 1.0, 4.0, ClipMode::Replace)]);
    let options = PlanOptions {
        audio: Some(t),
        ..PlanOptions::default()
    };
    let plan = plan_with_masks(&index, &[(0.0, 6.0), (10.0, 16.0)], &options, &masks).unwrap();
    assert_eq!(plan.precision, Precision::Smart);
    assert!(plan.audio_mix.is_some());
    let out = tempfile::tempdir().unwrap();
    let request = ExportRequest {
        source: src.clone(),
        index,
        plan: plan.clone(),
        dest_dir: Some(out.path().to_path_buf()),
        temps: Default::default(),
    };
    let result = ff
        .export(&request, &mut |_| {}, &CancelFlag::new())
        .unwrap_or_else(|e| panic!("export: {e}"));
    assert!(result.report.ok(), "{:?}", result.report.problems);
    assert_eq!(fs::read(&src).unwrap(), before, "the source was modified");
    let out_index = index_of(&ff, &result.path);
    // The picture: the region changed under the mask (4 s, frame 120), not before it (1 s)
    // nor after the cut (12 s of the source, 8 s of the output).
    let b = gray_frames(&ff, &result.path, &[30, 120, 240]);
    let a = gray_frames(&ff, &src, &[30, 120, 360]);
    assert!(region_diff(&a[0], &b[0], r) < 4.0, "before the mask");
    assert!(region_diff(&a[1], &b[1], r) > 12.0, "under the mask");
    assert!(region_diff(&a[2], &b[2], r) < 4.0, "after the cut");
    // The sound: the take in its place, the original around it and after the cut.
    let x = samples(&ff, &result.path);
    assert_original(&x, out_time(&plan, 2.0));
    assert_clip_alone(&x, out_time(&plan, 4.5));
    assert_original(&x, out_time(&plan, 5.5));
    assert_original(&x, out_time(&plan, 12.0));
    let want = out_time(&plan, 4.0) + EDGE_FADE / 2.0;
    let at = onset(&x, want);
    assert!((at - want).abs() < 0.004, "{at} against {want}");
    // Sound and picture end together.
    let (a, v) = (
        span(&out_index, StreamKind::Audio),
        span(&out_index, StreamKind::Video),
    );
    assert!((a - v).abs() < 0.04, "audio {a} video {v}");
    assert!((v - plan.duration).abs() < 0.05);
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
    let (a, v) = (
        span(&case.index, StreamKind::Audio),
        span(&case.index, StreamKind::Video),
    );
    assert!((a - v).abs() < 0.03, "audio {a} video {v}");
    assert!(
        (v - case.plan.duration).abs() < 0.05,
        "video {v} plan {}",
        case.plan.duration
    );
}

/// Two takes recorded over the same moment, placed as the editor places them: one track each.
fn two_takes(ff: &Ffmpeg, dir: &Path) -> (AudioTimeline, u64, u64) {
    let first = tone_wav(ff, dir, "take-1.wav", 3.0);
    let second = tone_wav_hz(ff, dir, "take-2.wav", 3.0, SECOND_HZ as u32);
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
    let src = source(&ff, dir.path(), 10, "mp4", true);
    let (t, _, _) = two_takes(&ff, dir.path());
    let out = tempfile::tempdir().unwrap();
    let case = export(&ff, &src, out.path(), &[(0.0, 10.0)], Precision::Fast, &t);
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
        &preview_mix(&index, &t),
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
    let src = source(&ff, dir.path(), 10, "mp4", true);
    let (base, ta, tb) = two_takes(&ff, dir.path());
    let out = tempfile::tempdir().unwrap();
    let run = |t: &AudioTimeline| {
        let case = export(&ff, &src, out.path(), &[(0.0, 10.0)], Precision::Fast, t);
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
    let src = source(&ff, dir.path(), 6, "mp4", true);
    let wav = tone_wav_hz(&ff, dir.path(), "late.wav", 2.5, SECOND_HZ as u32);
    let first = tone_wav(&ff, dir.path(), "early.wav", 2.0);
    let mut t = AudioTimeline::default();
    t.place(take(&first, 2.0, 1.0, ClipMode::Replace), None);
    let voice = t.add_track(TrackKind::Voice, 9);
    // 4.5 s to 7 s: 1 s past the end, on a track of its own.
    t.add(take(&wav, 2.5, 4.5, ClipMode::Replace).on(voice));
    let out = tempfile::tempdir().unwrap();
    let case = export(&ff, &src, out.path(), &[(0.0, 6.0)], Precision::Fast, &t);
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
    let case = export(&ff, &src, out.path(), &[(0.0, 6.0)], Precision::Fast, &t);
    assert!(
        (case.plan.duration - 6.0).abs() < 0.05,
        "{}",
        case.plan.duration
    );
    assert_in_sync(&case);
    let x = samples(&ff, &case.result.path);
    assert_tones(&x, 5.0, (true, false, false), ALL);
}

/// One side of a file's first sound stream, aligned like [`samples`]: `side` 0 left, 1 right.
fn side(ff: &Ffmpeg, path: &Path, side: usize) -> Vec<f32> {
    let out = Command::new(&ff.ffmpeg)
        .args(["-hide_banner", "-nostdin", "-v", "error", "-i", s(path)])
        .args(["-map", "0:a:0", "-af", &format!("pan=mono|c0=c{side}")])
        .args(["-ar", &RATE.to_string(), "-f", "f32le", "-"])
        .output()
        .unwrap();
    assert!(out.status.success());
    out.stdout
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

fn render(ff: &Ffmpeg, src: &Path, t: &AudioTimeline, out: &Path) -> Vec<f32> {
    let index = index_of(ff, src);
    ff.render_mix(
        src,
        &preview_mix(&index, t),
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
    let src = source(&ff, dir.path(), 6, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0);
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
    let src = source(&ff, dir.path(), 6, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0);
    let t = timeline(vec![take(&wav, 2.0, 2.0, ClipMode::Replace)]);
    let out = dir.path().join("p.wav");
    let index = index_of(&ff, &src);
    ff.render_mix(
        &src,
        &preview_mix(&index, &t),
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
    let case = export(&ff, &src, o.path(), &[(0.0, 6.0)], Precision::Fast, &t);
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
    let src = source(&ff, dir.path(), 6, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 2.0);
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
    let src = source(&ff, dir.path(), 4, "mp4", true);
    let gone = dir.path().join("gone take.wav");
    let t = timeline(vec![take(&gone, 1.0, 1.0, ClipMode::Replace)]);
    let index = index_of(&ff, &src);
    let err = ff
        .render_mix(
            &src,
            &preview_mix(&index, &t),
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
    let src = source(&ff, dir.path(), 20, "mp4", true);
    let wav = tone_wav(&ff, dir.path(), "take.wav", 0.2);
    let clips: Vec<AudioClip> = (0..70)
        .map(|k| take(&wav, 0.2, 0.5 + f64::from(k) * 0.27, ClipMode::Replace))
        .collect();
    let t = timeline(clips);
    let masks: Vec<vuna_videoedit::Mask> = (0..30)
        .map(|k| {
            use vuna_videoedit::mask::Rect;
            let mut m = vuna_videoedit::Mask::new(
                k + 1,
                vuna_videoedit::MaskKind::Solid {
                    rgba: [0, 0, 0, 255],
                },
                4.1,
                4.6,
                Rect::new(0.0, 0.0, 0.1, 0.1),
            );
            m.shape = vuna_videoedit::MaskShape::Ellipse;
            for j in 0..12 {
                let x = f64::from((j + k as u32) % 9) * 0.1;
                m.insert_key(4.1 + f64::from(j) * 0.04, Rect::new(x, 0.3, 0.1, 0.1));
            }
            m
        })
        .collect();
    let index = Arc::new(index_of(&ff, &src));
    for (precision, masks) in [
        (Precision::Smart, &masks[..]),
        (Precision::Exact, &masks[..2]),
    ] {
        let options = PlanOptions {
            precision,
            audio: Some(t.clone()),
            ..PlanOptions::default()
        };
        let plan =
            vuna_videoedit::plan_with_masks(&index, &[(0.0, 20.0)], &options, masks).unwrap();
        let o = tempfile::tempdir().unwrap();
        let request = ExportRequest {
            source: src.clone(),
            index: index.clone(),
            plan,
            dest_dir: Some(o.path().to_path_buf()),
            temps: Default::default(),
        };
        let result = ff
            .export(&request, &mut |_| {}, &CancelFlag::new())
            .unwrap_or_else(|e| panic!("{precision:?}: {e}"));
        let x = samples(&ff, &result.path);
        // Take 10 (2.2 s to 2.4 s) and take 60 (16.7 s to 16.9 s) are heard, the original
        // before the first.
        assert_clip_alone(&x, 2.3);
        assert_clip_alone(&x, 16.8);
        assert_original(&x, 0.25);
    }
}
