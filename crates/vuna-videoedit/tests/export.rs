//! End to end exports with a real ffmpeg on synthetic clips made here with lavfi. A test skips
//! itself (with a note on stderr) when ffmpeg or an encoder it needs is missing.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vuna_videoedit::{
    Backend, CancelFlag, ExportError, ExportPlan, ExportRequest, ExportResult, Ffmpeg, MediaIndex,
    NO_TS, PlanOptions, Precision, StreamKind, VideoPiece, plan,
};

fn tools() -> Option<Ffmpeg> {
    match Ffmpeg::locate(None) {
        Ok(ff) => Some(ff),
        Err(e) => {
            eprintln!("skipped: {e}");
            None
        }
    }
}

/// Like [`tools`], and the encoders in `needs` must exist (`libx264`, `libx265`, `aac`).
fn tools_with(needs: &[&str]) -> Option<Ffmpeg> {
    let ff = tools()?;
    for n in needs {
        let ok = match *n {
            "libx264" => ff.caps.libx264,
            "libx265" => ff.caps.libx265,
            "aac" => ff.caps.aac,
            "libopus" => ff.caps.libopus,
            _ => false,
        };
        if !ok {
            eprintln!("skipped: no {n} encoder");
            return None;
        }
    }
    Some(ff)
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// Runs ffmpeg quietly and panics with its messages when it fails.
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

fn ffmpeg_text(ff: &Ffmpeg, args: &[&str]) -> (bool, String, String) {
    let out = Command::new(&ff.ffmpeg)
        .args(["-hide_banner", "-nostdin"])
        .args(args)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

const CHAPTERS: &str = ";FFMETADATA1\n\
[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=5000\ntitle=One\n\
[CHAPTER]\nTIMEBASE=1/1000\nSTART=5000\nEND=10000\ntitle=Two\n\
[CHAPTER]\nTIMEBASE=1/1000\nSTART=10000\nEND=15000\ntitle=Three\n\
[CHAPTER]\nTIMEBASE=1/1000\nSTART=15000\nEND=20000\ntitle=Four\n";

/// 640x360 30 fps, 2 s GOP with two B frames, AAC, four chapters, display rotation 90.
fn long_gop(ff: &Ffmpeg, dir: &Path, secs: u32) -> PathBuf {
    let chapters = dir.join("chapters.txt");
    fs::write(&chapters, CHAPTERS).unwrap();
    let base = dir.join("base.mp4");
    let out = dir.join("clip.mp4");
    let video = format!("testsrc2=s=640x360:r=30:d={secs}");
    let audio = format!("sine=f=440:r=48000:d={secs}");
    ffmpeg(
        ff,
        &[
            "-f",
            "lavfi",
            "-i",
            &video,
            "-f",
            "lavfi",
            "-i",
            &audio,
            "-i",
            s(&chapters),
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map_metadata",
            "2",
            "-map_chapters",
            "2",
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
            "128k",
            s(&base),
        ],
    );
    ffmpeg(
        ff,
        &[
            "-display_rotation",
            "90",
            "-i",
            s(&base),
            "-c",
            "copy",
            s(&out),
        ],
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

fn export_with(
    ff: &Ffmpeg,
    src: &Path,
    dest: Option<&Path>,
    keep: &[(f64, f64)],
    precision: Precision,
    tweak: impl FnOnce(&mut PlanOptions),
) -> Result<Case, ExportError> {
    let index = Arc::new(index_of(ff, src));
    let mut options = PlanOptions {
        precision,
        ..PlanOptions::default()
    };
    tweak(&mut options);
    let plan = plan(&index, keep, &options).unwrap();
    let request = ExportRequest {
        source: src.to_path_buf(),
        index,
        plan: plan.clone(),
        dest_dir: dest.map(Path::to_path_buf),
        temps: Default::default(),
    };
    let mut fractions: Vec<f64> = Vec::new();
    let result = ff.export(
        &request,
        &mut |p| fractions.push(p.fraction),
        &CancelFlag::new(),
    )?;
    assert!(
        fractions.windows(2).all(|w| w[0] <= w[1]),
        "progress went backwards: {fractions:?}"
    );
    assert_eq!(fractions.last(), Some(&1.0));
    let index = index_of(ff, &result.path);
    Ok(Case {
        plan,
        result,
        index,
    })
}

fn export(ff: &Ffmpeg, src: &Path, dest: &Path, keep: &[(f64, f64)], precision: Precision) -> Case {
    export_with(ff, src, Some(dest), keep, precision, |_| {}).unwrap()
}

/// What ffmpeg says when it decodes the whole file (nothing, for a clean file).
fn decode_errors(ff: &Ffmpeg, path: &Path) -> String {
    let (_, _, err) = ffmpeg_text(ff, &["-v", "error", "-i", s(path), "-f", "null", "-"]);
    // Newer ffmpeg versions make the null muxer complain about dts that step back by a frame in
    // a file with B-frames; that is about the muxer it is given, not about the file's pictures.
    err.lines()
        .filter(|l| !l.contains("non monotonically increasing dts to muxer"))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// The display rotation of the main video of `path`, as ffprobe reports it (signed).
fn rotation_of(ff: &Ffmpeg, path: &Path) -> Option<f64> {
    let index = index_of(ff, path);
    index.streams[video_of(&index)].rotation
}

fn video_of(index: &MediaIndex) -> usize {
    index.main_video().expect("a video stream")
}

fn kind_streams(index: &MediaIndex, kind: StreamKind) -> Vec<usize> {
    (0..index.streams.len())
        .filter(|&i| index.streams[i].kind == Some(kind))
        .collect()
}

/// Presentation span of a stream in seconds.
fn span(index: &MediaIndex, stream: usize) -> f64 {
    let tb = index.streams[stream].time_base.unwrap();
    let pk = &index.packets[stream];
    // Encoder priming before time 0 is not part of the programme.
    let first = pk.iter().map(|p| p.pts).min().unwrap().max(0);
    let end = pk.iter().map(|p| p.pts + p.duration).max().unwrap();
    tb.secs(end - first)
}

fn assert_clean_output(ff: &Ffmpeg, case: &Case) {
    let r = &case.result.report;
    assert!(r.ok(), "verify: {:?}", r.problems);
    let v = video_of(&case.index);
    let tb = case.index.streams[v].time_base.unwrap();
    let pk = &case.index.packets[v];
    // Decode times strictly increase (Matroska has none to speak of).
    let dts: Vec<i64> = pk.iter().map(|p| p.dts).filter(|&d| d != NO_TS).collect();
    if !case.index.format_name.contains("matroska") {
        assert!(dts.windows(2).all(|w| w[0] < w[1]), "dts not increasing");
    }
    // No presentation gaps.
    let mut pts: Vec<i64> = pk.iter().map(|p| p.pts).collect();
    pts.sort_unstable();
    let mut gaps: Vec<i64> = pts.windows(2).map(|w| w[1] - w[0]).collect();
    gaps.sort_unstable();
    let frame = gaps[gaps.len() / 2];
    assert!(
        gaps.last().copied().unwrap_or(0) * 2 <= frame * 5,
        "a gap of {} ticks, a frame is {frame} ({tb:?})",
        gaps.last().unwrap()
    );
    assert_eq!(decode_errors(ff, &case.result.path), "");
}

fn assert_av_in_step(case: &Case) {
    let v = video_of(&case.index);
    for a in kind_streams(&case.index, StreamKind::Audio) {
        let d = (span(&case.index, a) - span(&case.index, v)).abs();
        let packet = case.index.streams[a]
            .time_base
            .map_or(0.0, |tb| tb.secs(case.index.packets[a][0].duration));
        assert!(
            d <= packet * 1.01 + 0.002,
            "audio {} s against video {} s",
            span(&case.index, a),
            span(&case.index, v)
        );
    }
}

fn source_unchanged(src: &Path, before: &[u8]) {
    assert_eq!(fs::read(src).unwrap(), before, "the source was modified");
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn fast_cut_of_the_middle() {
    let Some(ff) = tools_with(&["libx264", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = long_gop(&ff, dir.path(), 20);
    let before = fs::read(&src).unwrap();
    let out = tempfile::tempdir().unwrap();
    // Remove 7 s to 13 s. The second part starts on the keyframe at 12 s.
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 7.0), (13.0, 20.0)],
        Precision::Fast,
    );
    assert_eq!(case.result.path, out.path().join("clip edit.mp4"));
    assert_eq!(names(out.path()), ["clip edit.mp4"]);
    let v = video_of(&case.index);
    let got = span(&case.index, v);
    assert!((got - 14.0).abs() <= 2.0, "duration {got}");
    assert!(
        (got - case.plan.duration).abs() < 0.05,
        "plan said {}",
        case.plan.duration
    );
    assert_clean_output(&ff, &case);
    assert_av_in_step(&case);

    // Chapters follow the cut, and the rotation stays.
    assert_eq!(case.index.chapters.len(), case.plan.chapters.len());
    assert!(case.index.chapters.len() >= 3);
    for (a, b) in case.index.chapters.iter().zip(&case.plan.chapters) {
        assert_eq!(a.title, b.title);
        assert!((a.start - b.start).abs() < 0.005, "{a:?} against {b:?}");
    }
    assert_eq!(case.index.chapters[0].title, "One");
    assert!((case.index.chapters[1].start - 5.0).abs() < 0.005);
    // "Three" (10 to 15 s) is kept from the keyframe at 12 s, so it follows the first part
    // (7 s, up to a clean end a few frames away) and "Four" follows its remaining 3 s.
    let three = &case.index.chapters[2];
    assert_eq!(three.title, "Three");
    assert!((three.start - 7.0).abs() < 0.15, "{three:?}");
    assert!((three.end - three.start - 3.0).abs() < 0.01, "{three:?}");
    assert!((case.index.chapters[1].end - three.start).abs() < 0.005);
    assert!((case.index.chapters[3].start - three.end).abs() < 0.005);
    let want = rotation_of(&ff, &src);
    assert!(want.is_some_and(|r| r.abs() == 90.0), "{want:?}");
    assert_eq!(case.index.streams[v].rotation, want);
    source_unchanged(&src, &before);
}

/// What the editor hands over after keeping two separate middle parts: the head, the gap
/// between them and the tail are all removed. Every mode must give one clean file whose length,
/// sound and chapters follow the two parts.
fn two_separate_parts(precision: Precision, tolerance: f64) {
    let Some(ff) = tools_with(&["libx264", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = long_gop(&ff, dir.path(), 20);
    let before = fs::read(&src).unwrap();
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(3.0, 8.0), (13.0, 18.0)],
        precision,
    );
    assert_eq!(names(out.path()), ["clip edit.mp4"]);
    let v = video_of(&case.index);
    let got = span(&case.index, v);
    assert!(
        (got - 10.0).abs() <= tolerance,
        "{precision:?}: {got} s instead of about 10"
    );
    // Each part lands within one GOP (2 s) before where it was put, and ends close to it.
    for k in &case.plan.kept {
        let early = k.requested.0 - k.effective.0;
        let late = k.effective.1 - k.requested.1;
        match precision {
            Precision::Fast => {
                assert!((-0.001..=2.0).contains(&early), "starts {early} s early");
                assert!(late.abs() <= 0.2, "ends {late} s late");
            }
            _ => {
                assert!(early.abs() <= 2.0 / 30.0, "starts {early} s early");
                assert!(late.abs() <= 2.0 / 30.0, "ends {late} s late");
            }
        }
    }
    assert!(
        (got - case.plan.duration).abs() < 0.05,
        "the plan said {}",
        case.plan.duration
    );
    // No break in the time stamps, nothing the decoder complains about, sound in step.
    assert_clean_output(&ff, &case);
    assert_av_in_step(&case);
    // The output starts at zero, with no leftover of the removed head.
    let first = case.index.packets[v].iter().map(|p| p.pts).min().unwrap();
    let tb = case.index.streams[v].time_base.unwrap();
    assert!(tb.secs(first).abs() < 0.1, "starts at {}", tb.secs(first));
    // The chapters were made again for the two parts: the same as the plan, in order, without
    // a gap or an overlap, and inside the output.
    assert_eq!(case.index.chapters.len(), case.plan.chapters.len());
    let titles: Vec<&str> = case
        .index
        .chapters
        .iter()
        .map(|c| c.title.as_str())
        .collect();
    assert_eq!(
        titles,
        ["One", "Two", "Three", "Four"],
        "{:?}",
        case.index.chapters
    );
    for (a, b) in case.index.chapters.iter().zip(&case.plan.chapters) {
        assert!((a.start - b.start).abs() < 0.005, "{a:?} against {b:?}");
    }
    for w in case.index.chapters.windows(2) {
        assert!((w[0].end - w[1].start).abs() < 0.005, "{w:?}");
    }
    assert!(case.index.chapters.last().unwrap().end <= got + 0.1);
    assert_same_orientation(&ff, &src, &case);
    source_unchanged(&src, &before);
}

#[test]
fn fast_keeps_two_separate_parts() {
    // Each part starts on a keyframe up to one GOP (2 s) early.
    two_separate_parts(Precision::Fast, 4.1);
}

#[test]
fn exact_keeps_two_separate_parts() {
    two_separate_parts(Precision::Exact, 2.0 / 30.0 + 0.002);
}

#[test]
fn smart_keeps_two_separate_parts() {
    two_separate_parts(Precision::Smart, 2.0 / 30.0 + 0.002);
}

#[test]
fn exact_cut_of_the_middle() {
    let Some(ff) = tools_with(&["libx264", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = long_gop(&ff, dir.path(), 20);
    let before = fs::read(&src).unwrap();
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 7.05), (13.05, 20.0)],
        Precision::Exact,
    );
    let v = video_of(&case.index);
    let got = span(&case.index, v);
    assert!((got - 14.0).abs() <= 1.0 / 30.0 + 0.002, "duration {got}");
    assert_clean_output(&ff, &case);
    assert_av_in_step(&case);
    assert_eq!(case.index.streams[v].codec, "h264");
    assert_eq!(case.index.chapters.len(), case.plan.chapters.len());
    source_unchanged(&src, &before);
}

#[test]
fn smart_cut_of_the_middle() {
    let Some(ff) = tools_with(&["libx264", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = long_gop(&ff, dir.path(), 20);
    let before = fs::read(&src).unwrap();
    let index = index_of(&ff, &src);
    if let Err(why) = ff.supports(Precision::Smart, &index) {
        eprintln!("skipped: {why}");
        return;
    }
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 7.05), (13.05, 20.0)],
        Precision::Smart,
    );
    let v = video_of(&case.index);
    let got = span(&case.index, v);
    assert!((got - 14.0).abs() <= 1.0 / 30.0 + 0.002, "duration {got}");
    assert_clean_output(&ff, &case);
    assert_av_in_step(&case);
    assert_eq!(case.index.streams[v].codec, "h264");
    // Only the pieces between the cuts and the next keyframe were encoded.
    assert_eq!(
        names(out.path()),
        [case.result.path.file_name().unwrap().to_string_lossy()]
    );
    let want = rotation_of(&ff, &src);
    assert!(want.is_some_and(|r| r.abs() == 90.0), "{want:?}");
    assert_eq!(case.index.streams[v].rotation, want);
    source_unchanged(&src, &before);
}

/// Frames ffmpeg decodes from the main video of `path`.
fn decoded_frames(ff: &Ffmpeg, path: &Path) -> usize {
    let out = Command::new(&ff.ffprobe)
        .args(["-v", "error", "-count_frames", "-select_streams", "v:0"])
        .args([
            "-show_entries",
            "stream=nb_read_frames",
            "-of",
            "csv=p=0",
            s(path),
        ])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.lines()
        .find_map(|l| l.split(',').next().and_then(|f| f.trim().parse().ok()))
        .unwrap_or_else(|| panic!("no frame count in {text:?}"))
}

fn smart_case(ff: &Ffmpeg, src: &Path, keep: &[(f64, f64)], expect_encodes: usize) {
    let out = tempfile::tempdir().unwrap();
    let case = export(ff, src, out.path(), keep, Precision::Smart);
    let encodes = case
        .plan
        .video_pieces
        .iter()
        .filter(|p| matches!(p, VideoPiece::Encode { .. }))
        .count();
    assert_eq!(encodes, expect_encodes, "{:?}", case.plan.video_pieces);
    assert_clean_output(ff, &case);
    assert_av_in_step(&case);
    let frames = decoded_frames(ff, &case.result.path);
    let want = (case.plan.duration * 30.0).round() as usize;
    assert!(frames.abs_diff(want) <= 1, "{frames} frames, wanted {want}");
    assert_eq!(names(out.path()).len(), 1);
}

#[test]
fn smart_cut_variants() {
    let Some(ff) = tools_with(&["libx264", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = long_gop(&ff, dir.path(), 20);
    let before = fs::read(&src).unwrap();
    let index = index_of(&ff, &src);
    if let Err(why) = ff.supports(Precision::Smart, &index) {
        eprintln!("skipped: {why}");
        return;
    }
    // Three re-encoded pieces: the head of each range and the tail of the first.
    smart_case(&ff, &src, &[(2.5, 9.3), (13.7, 17.2)], 3);
    // Inside one GOP: a single re-encoded piece.
    smart_case(&ff, &src, &[(3.0, 3.5)], 1);
    // Start on a keyframe, end between two.
    smart_case(&ff, &src, &[(4.0, 11.4)], 1);
    // Three parts.
    smart_case(&ff, &src, &[(0.0, 3.3), (5.1, 8.8), (10.0, 20.0)], 2);
    source_unchanged(&src, &before);
}

/// The coded size of every decoded frame of the main video.
fn frame_sizes(ff: &Ffmpeg, path: &Path) -> Vec<(u32, u32)> {
    let out = Command::new(&ff.ffprobe)
        .args(["-v", "error", "-select_streams", "v:0"])
        .args([
            "-show_entries",
            "frame=width,height",
            "-of",
            "csv=p=0",
            s(path),
        ])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            // Frames with side data end in a comma.
            let mut f = l.split(',');
            let w = f.next()?.trim().parse().ok()?;
            let h = f.next()?.trim().parse().ok()?;
            Some((w, h))
        })
        .collect()
}

/// The size a viewer shows: the coded size turned by the display rotation.
fn displayed(size: (u32, u32), rotation: Option<f64>) -> (u32, u32) {
    if rotation.is_some_and(|r| (r.abs() % 180.0 - 90.0).abs() < 1.0) {
        (size.1, size.0)
    } else {
        size
    }
}

/// Every frame has the same size, and the picture is shown as the source is.
fn assert_same_orientation(ff: &Ffmpeg, src: &Path, case: &Case) {
    let want = displayed(frame_sizes(ff, src)[0], rotation_of(ff, src));
    let sizes = frame_sizes(ff, &case.result.path);
    assert!(!sizes.is_empty());
    assert!(
        sizes.iter().all(|&z| z == sizes[0]),
        "frames of different sizes: {:?}",
        sizes.iter().collect::<std::collections::BTreeSet<_>>()
    );
    let rotation = rotation_of(ff, &case.result.path);
    assert_eq!(displayed(sizes[0], rotation), want, "rotation {rotation:?}");
}

#[test]
fn rotated_video_keeps_one_orientation_in_every_mode() {
    let Some(ff) = tools_with(&["libx264", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = long_gop(&ff, dir.path(), 20);
    let index = index_of(&ff, &src);
    assert!(rotation_of(&ff, &src).is_some_and(|r| r.abs() == 90.0));
    let out = tempfile::tempdir().unwrap();
    // The start at 5.5 s is between keyframes: smart mode re-encodes the head.
    let keep = [(5.5, 11.0), (13.3, 18.0)];
    for precision in [Precision::Fast, Precision::Smart, Precision::Exact] {
        if ff.supports(precision, &index).is_err() {
            continue;
        }
        let case = export(&ff, &src, out.path(), &keep, precision);
        if precision == Precision::Smart {
            assert!(
                case.plan
                    .video_pieces
                    .iter()
                    .any(|p| matches!(p, VideoPiece::Encode { .. }))
            );
            // Copied and re-encoded pieces keep the coded size and the display matrix.
            assert_eq!(frame_sizes(&ff, &case.result.path)[0], (640, 360));
            assert_eq!(rotation_of(&ff, &case.result.path), rotation_of(&ff, &src));
        }
        assert_same_orientation(&ff, &src, &case);
    }
}

/// Packet lines (`dts pts duration size hash`) of one stream in copy mode.
fn packet_lines(ff: &Ffmpeg, path: &Path, map: &str) -> Vec<String> {
    let (ok, text, err) = ffmpeg_text(
        ff,
        &[
            "-v",
            "error",
            "-i",
            s(path),
            "-map",
            map,
            "-c",
            "copy",
            "-f",
            "framemd5",
            "-",
        ],
    );
    assert!(ok, "{err}");
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| {
            let f: Vec<&str> = l.split(',').map(str::trim).collect();
            format!("{} {} {} {} {}", f[1], f[2], f[3], f[4], f[5])
        })
        .collect()
}

#[test]
fn identity_equals_a_plain_copy() {
    let Some(ff) = tools_with(&["libx264", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = long_gop(&ff, dir.path(), 10);
    let before = fs::read(&src).unwrap();
    let out = tempfile::tempdir().unwrap();
    let case = export(&ff, &src, out.path(), &[(0.0, 100.0)], Precision::Fast);
    assert!(case.plan.identity);
    let plain = out.path().join("plain.mp4");
    ffmpeg(
        &ff,
        &[
            "-i",
            s(&src),
            "-map",
            "0:v",
            "-map",
            "0:a",
            "-c",
            "copy",
            s(&plain),
        ],
    );
    for map in ["0:v:0", "0:a:0"] {
        assert_eq!(
            packet_lines(&ff, &case.result.path, map),
            packet_lines(&ff, &plain, map),
            "{map}"
        );
    }
    source_unchanged(&src, &before);
}

#[test]
fn trimming_only_the_end_keeps_the_start_bit_for_bit() {
    let Some(ff) = tools_with(&["libx264", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = long_gop(&ff, dir.path(), 20);
    let before = fs::read(&src).unwrap();
    let out = tempfile::tempdir().unwrap();
    let case = export(&ff, &src, out.path(), &[(0.0, 9.0)], Precision::Fast);
    assert_clean_output(&ff, &case);
    source_unchanged(&src, &before);
    let plain = packet_lines(&ff, &src, "0:v:0");
    let got = packet_lines(&ff, &case.result.path, "0:v:0");
    assert!(got.len() > 200 && got.len() < plain.len());
    assert_eq!(got[..], plain[..got.len()]);
}

#[test]
fn mkv_with_two_audio_tracks_and_subtitles() {
    let Some(ff) = tools_with(&["libx264", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let srt = dir.path().join("subs.srt");
    let mut text = String::new();
    for i in 0..10 {
        text.push_str(&format!(
            "{}\n00:00:{:02},000 --> 00:00:{:02},500\nline {i}\n\n",
            i + 1,
            i * 2,
            i * 2 + 1
        ));
    }
    fs::write(&srt, text).unwrap();
    let src = dir.path().join("multi.mkv");
    let second = if ff.caps.libopus { "libopus" } else { "ac3" };
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=640x360:r=30:d=20",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=20",
            "-f",
            "lavfi",
            "-i",
            "sine=f=880:r=48000:d=20",
            "-i",
            s(&srt),
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map",
            "2:a",
            "-map",
            "3:s",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-g",
            "60",
            "-sc_threshold",
            "0",
            "-bf",
            "2",
            "-pix_fmt",
            "yuv420p",
            "-c:a:0",
            "aac",
            "-c:a:1",
            second,
            "-c:s",
            "srt",
            s(&src),
        ],
    );
    let before = fs::read(&src).unwrap();
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 5.0), (11.0, 20.0)],
        Precision::Fast,
    );
    assert_eq!(case.result.path.extension().unwrap(), "mkv");
    assert_eq!(kind_streams(&case.index, StreamKind::Audio).len(), 2);
    let subs = kind_streams(&case.index, StreamKind::Subtitle);
    assert_eq!(subs.len(), 1);
    // Events starting inside the kept parts survive, the others do not.
    let n = case.index.packets[subs[0]].len();
    assert!((6..=8).contains(&n), "{n} subtitle events");
    assert_clean_output(&ff, &case);
    for a in kind_streams(&case.index, StreamKind::Audio) {
        let v = video_of(&case.index);
        assert!((span(&case.index, a) - span(&case.index, v)).abs() < 0.07);
    }
    source_unchanged(&src, &before);

    // Exact mode keeps both audio tracks and the subtitles too.
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 5.0), (11.0, 20.0)],
        Precision::Exact,
    );
    assert_eq!(kind_streams(&case.index, StreamKind::Audio).len(), 2);
    assert_eq!(kind_streams(&case.index, StreamKind::Subtitle).len(), 1);
    assert_clean_output(&ff, &case);
}

#[test]
fn mpeg_ts_with_ac3() {
    let Some(ff) = tools_with(&["libx264"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("clip.ts");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=640x360:r=30:d=20",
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
            "-sc_threshold",
            "0",
            "-bf",
            "2",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "ac3",
            "-f",
            "mpegts",
            s(&src),
        ],
    );
    let before = fs::read(&src).unwrap();
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 6.0), (13.0, 20.0)],
        Precision::Fast,
    );
    assert_eq!(case.result.path.extension().unwrap(), "ts");
    assert_clean_output(&ff, &case);
    let v = video_of(&case.index);
    assert!((span(&case.index, v) - 13.0).abs() <= 2.0);
    let a = kind_streams(&case.index, StreamKind::Audio)[0];
    assert!((span(&case.index, a) - span(&case.index, v)).abs() < 0.07);

    // Exact mode on a source whose time starts at 1.4 s: the cut is still where it was asked.
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 6.0), (13.0, 20.0)],
        Precision::Exact,
    );
    assert_eq!(case.result.path.extension().unwrap(), "ts");
    assert_clean_output(&ff, &case);
    // The new AAC track carries its priming and padding (a frame each) inside the file.
    let v = video_of(&case.index);
    let a = kind_streams(&case.index, StreamKind::Audio)[0];
    assert!((span(&case.index, a) - span(&case.index, v)).abs() < 0.05);
    let frames = decoded_frames(&ff, &case.result.path);
    assert!(frames.abs_diff(13 * 30) <= 1, "{frames} frames");

    // Smart mode on the same file: a re-encoded head and tail, the rest copied.
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(2.5, 9.3), (13.7, 17.2)],
        Precision::Smart,
    );
    assert_eq!(case.result.path.extension().unwrap(), "ts");
    assert_clean_output(&ff, &case);
    assert_av_in_step(&case);
    let frames = decoded_frames(&ff, &case.result.path);
    assert!(frames.abs_diff((case.plan.duration * 30.0).round() as usize) <= 1);
    source_unchanged(&src, &before);
}

#[test]
fn m2ts_keeps_its_packet_size_and_extension() {
    let Some(ff) = tools_with(&["libx264"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("CLIP.MTS");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=640x360:r=30:d=12",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=12",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-g",
            "30",
            "-sc_threshold",
            "0",
            "-bf",
            "2",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "ac3",
            "-f",
            "mpegts",
            "-mpegts_m2ts_mode",
            "1",
            s(&src),
        ],
    );
    assert_eq!(fs::metadata(&src).unwrap().len() % 192, 0);
    let before = fs::read(&src).unwrap();
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 4.0), (8.0, 12.0)],
        Precision::Fast,
    );
    assert_eq!(case.result.path.file_name().unwrap(), "CLIP edit.MTS");
    assert_eq!(case.result.bytes % 192, 0, "not 192 byte packets");
    assert_clean_output(&ff, &case);
    source_unchanged(&src, &before);
}

#[test]
fn program_streams_are_written_as_mkv() {
    let Some(ff) = tools() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("clip.mpg");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=352x288:r=25:d=12",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=12",
            "-c:v",
            "mpeg2video",
            "-g",
            "12",
            "-bf",
            "2",
            "-b:v",
            "2M",
            "-c:a",
            "mp2",
            "-f",
            "mpeg",
            s(&src),
        ],
    );
    let before = fs::read(&src).unwrap();
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 4.0), (8.0, 12.0)],
        Precision::Fast,
    );
    assert_eq!(case.result.path.file_name().unwrap(), "clip edit.mkv");
    assert_clean_output(&ff, &case);
    source_unchanged(&src, &before);
}

#[test]
fn webm_stays_webm_when_it_can() {
    let Some(ff) = tools() else {
        return;
    };
    if !(ff.caps.libvpx_vp9 && ff.caps.libopus) {
        eprintln!("skipped: no libvpx-vp9 or libopus encoder");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("clip.webm");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=30:d=6",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=6",
            "-c:v",
            "libvpx-vp9",
            "-b:v",
            "0",
            "-crf",
            "40",
            "-deadline",
            "realtime",
            "-cpu-used",
            "8",
            "-g",
            "30",
            "-c:a",
            "libopus",
            "-f",
            "webm",
            s(&src),
        ],
    );
    let before = fs::read(&src).unwrap();
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 2.0), (4.0, 6.0)],
        Precision::Fast,
    );
    assert_eq!(case.result.path.extension().unwrap(), "webm");
    assert_clean_output(&ff, &case);
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 2.0), (4.0, 6.0)],
        Precision::Exact,
    );
    assert_eq!(case.result.path.extension().unwrap(), "webm");
    let v = video_of(&case.index);
    assert_eq!(case.index.streams[v].codec, "vp9");
    assert_clean_output(&ff, &case);
    source_unchanged(&src, &before);
}

#[test]
fn smart_is_refused_for_hevc() {
    let Some(ff) = tools_with(&["libx265", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("hevc.mp4");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=30:d=3",
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-x265-params",
            "log-level=error",
            "-pix_fmt",
            "yuv420p",
            "-tag:v",
            "hvc1",
            s(&src),
        ],
    );
    let index = index_of(&ff, &src);
    assert!(ff.supports(Precision::Smart, &index).is_err());
    assert!(ff.supports(Precision::Fast, &index).is_ok());
    assert!(ff.supports(Precision::Exact, &index).is_ok());
}

#[test]
fn hevc_open_gop_inner_cut_decodes_cleanly() {
    let Some(ff) = tools_with(&["libx265", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("hevc.mp4");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=640x360:r=30:d=12",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=12",
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-x265-params",
            "keyint=60:min-keyint=30:open-gop=1:bframes=3:log-level=error",
            "-pix_fmt",
            "yuv420p10le",
            "-tag:v",
            "hvc1",
            "-c:a",
            "aac",
            s(&src),
        ],
    );
    let before = fs::read(&src).unwrap();
    let out = tempfile::tempdir().unwrap();
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 3.0), (7.2, 12.0)],
        Precision::Fast,
    );
    assert_clean_output(&ff, &case);
    assert_av_in_step(&case);
    let v = video_of(&case.index);
    assert_eq!(case.index.streams[v].codec, "hevc");

    // Exact mode encodes 10 bit HEVC again, with the hvc1 tag.
    let case = export(
        &ff,
        &src,
        out.path(),
        &[(0.0, 3.0), (7.2, 12.0)],
        Precision::Exact,
    );
    assert_clean_output(&ff, &case);
    let v = video_of(&case.index);
    assert_eq!(case.index.streams[v].codec, "hevc");
    assert_eq!(
        case.index.streams[v].pix_fmt.as_deref(),
        Some("yuv420p10le")
    );
    assert!((span(&case.index, v) - 7.8).abs() <= 1.0 / 30.0 + 0.002);
    source_unchanged(&src, &before);
}

#[test]
fn an_existing_name_is_never_replaced() {
    let Some(ff) = tools_with(&["libx264", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let made = long_gop(&ff, dir.path(), 10);
    let src = dir.path().join("trip.mp4");
    fs::rename(&made, &src).unwrap();
    let existing = dir.path().join("trip edit.mp4");
    fs::write(&existing, b"precious bytes").unwrap();
    let before = fs::read(&src).unwrap();
    let case = export_with(&ff, &src, None, &[(0.0, 4.0)], Precision::Fast, |_| {}).unwrap();
    assert_eq!(case.result.path, dir.path().join("trip edit (2).mp4"));
    assert_eq!(fs::read(&existing).unwrap(), b"precious bytes");
    // And again: the next free name.
    let case = export_with(&ff, &src, None, &[(0.0, 4.0)], Precision::Fast, |_| {}).unwrap();
    assert_eq!(case.result.path, dir.path().join("trip edit (3).mp4"));
    source_unchanged(&src, &before);
    // No temporary file is left.
    assert!(
        names(dir.path()).iter().all(|n| !n.starts_with('.')),
        "{:?}",
        names(dir.path())
    );
}

fn cancel_case(precision: Precision, inline: bool) {
    let Some(ff) = tools_with(&["libx264", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = long_gop(&ff, dir.path(), 60);
    let before = fs::read(&src).unwrap();
    let files_before = names(dir.path());
    let index = Arc::new(index_of(&ff, &src));
    if ff.supports(precision, &index).is_err() {
        return;
    }
    let options = PlanOptions {
        precision,
        ..PlanOptions::default()
    };
    let keep: &[(f64, f64)] = if precision == Precision::Smart {
        &[(2.5, 20.3), (30.2, 59.0)]
    } else {
        &[(0.0, 60.0)]
    };
    let p = plan(&index, keep, &options).unwrap();
    let request = ExportRequest {
        source: src.clone(),
        index,
        plan: p,
        dest_dir: None,
        temps: Default::default(),
    };
    let cancel = CancelFlag::new();
    let flag = cancel.clone();
    let armed = Mutex::new(false);
    let mut seen = 0;
    let err = ff
        .export(
            &request,
            &mut |p| {
                seen += 1;
                let mut armed = armed.lock().unwrap();
                if p.fraction > 0.0 && !*armed {
                    *armed = true;
                    if inline {
                        flag.cancel();
                    } else {
                        // From another thread, while ffmpeg is still running.
                        let flag = flag.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(5));
                            flag.cancel();
                        });
                    }
                }
            },
            &cancel,
        )
        .unwrap_err();
    assert!(matches!(err, ExportError::Cancelled), "{err:?}");
    assert!(seen > 1, "no progress arrived before the cancel");
    assert_eq!(names(dir.path()), files_before);
    source_unchanged(&src, &before);
}

#[test]
fn cancel_leaves_nothing_behind() {
    cancel_case(Precision::Exact, false);
}

#[test]
fn cancel_during_smart_leaves_nothing_behind() {
    cancel_case(Precision::Smart, true);
}

#[test]
fn variable_frame_rate_cuts_cleanly() {
    let Some(ff) = tools_with(&["libx264", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("vfr.mp4");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=30:d=20",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=20",
            "-vf",
            "settb=1/1000,setpts='(N+0.2*mod(N,2))/30/TB'",
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            "1/1000",
            "-video_track_timescale",
            "1000",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-g",
            "45",
            "-sc_threshold",
            "0",
            "-bf",
            "2",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-f",
            "mp4",
            s(&src),
        ],
    );
    let before = fs::read(&src).unwrap();
    let out = tempfile::tempdir().unwrap();
    for precision in [Precision::Fast, Precision::Smart, Precision::Exact] {
        let case = export(&ff, &src, out.path(), &[(0.0, 5.0), (9.3, 20.0)], precision);
        assert_clean_output(&ff, &case);
        // Uneven frame lengths: audio and video end within a packet and a frame of each other.
        let v = video_of(&case.index);
        for a in kind_streams(&case.index, StreamKind::Audio) {
            let d = span(&case.index, a) - span(&case.index, v);
            assert!(d.abs() < 0.06, "{precision:?}: audio is {d} s off");
        }
        let v = video_of(&case.index);
        assert!(
            (span(&case.index, v) - case.plan.duration).abs() < 0.1,
            "{precision:?}"
        );
    }
    source_unchanged(&src, &before);
}

#[test]
fn a_finished_export_leaves_only_the_new_file() {
    let Some(ff) = tools_with(&["libx264", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = long_gop(&ff, dir.path(), 10);
    let before = fs::read(&src).unwrap();
    let mut files = names(dir.path());
    let case = export_with(&ff, &src, None, &[(0.0, 4.0)], Precision::Fast, |_| {}).unwrap();
    files.push("clip edit.mp4".into());
    files.sort();
    assert_eq!(names(dir.path()), files);
    source_unchanged(&src, &before);
    assert!(case.result.bytes > 0);
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_written_is_reported() {
    use std::os::unix::fs::PermissionsExt;
    let Some(ff) = tools_with(&["libx264", "aac"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = long_gop(&ff, dir.path(), 5);
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    let writable = fs::File::create(locked.join("probe")).is_ok();
    if writable {
        eprintln!("skipped: permissions are not enforced (running as root?)");
        let _ = fs::remove_file(locked.join("probe"));
    } else {
        let r = export_with(
            &ff,
            &src,
            Some(&locked),
            &[(0.0, 2.0)],
            Precision::Fast,
            |_| {},
        );
        assert!(matches!(r, Err(ExportError::ReadOnly(_))), "{:?}", r.err());
    }
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn missing_tools_are_reported() {
    let empty = tempfile::tempdir().unwrap();
    // A configured folder without ffmpeg, no executable folder, an empty PATH.
    let r = Ffmpeg::locate_with(Some(empty.path()), None, Some(OsStr::new("")));
    assert!(matches!(r, Err(ExportError::ToolMissing)), "{:?}", r.err());
    // A configured file that does not exist, and a PATH that holds only the empty folder.
    let r = Ffmpeg::locate_with(
        Some(&empty.path().join("no-ffmpeg")),
        Some(empty.path()),
        Some(empty.path().as_os_str()),
    );
    assert!(matches!(r, Err(ExportError::ToolMissing)), "{:?}", r.err());
}

#[test]
fn a_configured_folder_is_used_first() {
    let Some(ff) = tools() else {
        return;
    };
    let dir = ff.ffmpeg.parent().unwrap().to_path_buf();
    let found = Ffmpeg::locate_with(Some(&dir), None, Some(OsStr::new(""))).unwrap();
    assert_eq!(found.ffmpeg, ff.ffmpeg);
    let by_file = Ffmpeg::locate_with(Some(&ff.ffmpeg), None, Some(OsStr::new(""))).unwrap();
    assert_eq!(by_file.ffprobe, found.ffprobe);
}

/// `cargo test -p vuna-videoedit --release -- --ignored --nocapture measure_long_clip`
#[test]
#[ignore]
fn measure_long_clip() {
    let Some(ff) = tools() else {
        return;
    };
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/edit/long1080.mp4");
    if !src.exists() {
        eprintln!(
            "skipped: {} does not exist (cargo xtask testdata-edit --long)",
            src.display()
        );
        return;
    }
    let out = tempfile::tempdir().unwrap();
    let keep = [(0.0, 200.4), (400.7, 600.0)];
    let t = std::time::Instant::now();
    let index = Arc::new(ff.probe(&src, &CancelFlag::new()).unwrap());
    println!(
        "probe: {:.2} s ({} packets)",
        t.elapsed().as_secs_f64(),
        index.packets.iter().map(Vec::len).sum::<usize>()
    );
    for precision in [Precision::Fast, Precision::Exact] {
        let options = PlanOptions {
            precision,
            ..PlanOptions::default()
        };
        let t = std::time::Instant::now();
        let p = plan(&index, &keep, &options).unwrap();
        let planned = t.elapsed();
        let request = ExportRequest {
            source: src.clone(),
            index: index.clone(),
            plan: p,
            dest_dir: Some(out.path().to_path_buf()),
            temps: Default::default(),
        };
        let result = ff
            .export(&request, &mut |_| {}, &CancelFlag::new())
            .unwrap();
        println!(
            "{precision:?}: plan {:.3} s, export {:.2} s, {} MB, verify ok {}",
            planned.as_secs_f64(),
            result.elapsed.as_secs_f64(),
            result.bytes / 1_000_000,
            result.report.ok()
        );
        let _ = fs::remove_file(&result.path);
    }
}
