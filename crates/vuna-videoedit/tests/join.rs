//! Joining videos with a real ffmpeg: clips made here with generated pictures and tones. A
//! test skips itself when ffmpeg is missing.

mod common;

use common::*;
use std::path::{Path, PathBuf};
use vuna_videoedit::{CancelFlag, Ffmpeg, JoinMode, JoinRequest};

fn clip(ff: &Ffmpeg, dir: &Path, name: &str, size: &str, rate: u32, sound: bool) -> PathBuf {
    let out = dir.join(name);
    let video = format!("testsrc2=size={size}:rate={rate}:duration=2");
    let mut args = vec!["-f", "lavfi", "-i", &video];
    if sound {
        args.extend([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2",
        ]);
    }
    args.extend(["-c:v", "libx264", "-pix_fmt", "yuv420p"]);
    if sound {
        args.extend(["-c:a", "aac", "-ac", "2", "-shortest"]);
    }
    args.push(s(&out));
    ffmpeg(ff, &args);
    out
}

fn seconds(ff: &Ffmpeg, path: &Path) -> f64 {
    let out = std::process::Command::new(&ff.ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

fn size_of(ff: &Ffmpeg, path: &Path) -> String {
    let out = std::process::Command::new(&ff.ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn join(ff: &Ffmpeg, inputs: Vec<PathBuf>, dest: &Path) -> vuna_videoedit::Joined {
    let request = JoinRequest {
        inputs,
        dest_dir: dest.to_path_buf(),
        name: None,
        ledger: Default::default(),
    };
    let mut last = 0.0;
    let done = ff
        .join(&request, &mut |f| last = f, &CancelFlag::new())
        .unwrap();
    assert!((last - 1.0).abs() < 1e-9);
    done
}

#[test]
fn videos_alike_are_copied() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let a = clip(&ff, dir.path(), "a.mp4", "320x240", 30, true);
    let b = clip(&ff, dir.path(), "b.mp4", "320x240", 30, true);
    let done = join(&ff, vec![a, b], dir.path());
    assert_eq!(done.mode, JoinMode::Copied);
    assert_eq!(done.path.file_name().unwrap(), "a_joined.mp4");
    let secs = seconds(&ff, &done.path);
    assert!((secs - 4.0).abs() < 0.3, "{secs}");
}

#[test]
fn videos_that_differ_are_made_again_to_the_first_size() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let a = clip(&ff, dir.path(), "a.mp4", "320x240", 30, true);
    let b = clip(&ff, dir.path(), "b.mp4", "160x120", 25, false);
    let done = join(&ff, vec![a, b], dir.path());
    assert_eq!(done.mode, JoinMode::Encoded);
    assert_eq!(size_of(&ff, &done.path), "320,240");
    let secs = seconds(&ff, &done.path);
    assert!((secs - 4.0).abs() < 0.3, "{secs}");
}

#[test]
fn a_taken_name_gets_a_number_and_nothing_is_replaced() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let a = clip(&ff, dir.path(), "a.mp4", "320x240", 30, true);
    let b = clip(&ff, dir.path(), "b.mp4", "320x240", 30, true);
    let one = join(&ff, vec![a.clone(), b.clone()], dir.path());
    let two = join(&ff, vec![a, b], dir.path());
    assert_ne!(one.path, two.path);
    assert!(one.path.is_file() && two.path.is_file());
    // No temporary file is left behind.
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 4, "{names:?}");
}

#[test]
fn a_stopped_join_leaves_nothing_and_fewer_than_two_videos_are_refused() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let a = clip(&ff, dir.path(), "a.mp4", "320x240", 30, true);
    let b = clip(&ff, dir.path(), "b.mp4", "320x240", 30, true);
    let cancel = CancelFlag::new();
    cancel.cancel();
    let request = JoinRequest {
        inputs: vec![a.clone(), b],
        dest_dir: dir.path().to_path_buf(),
        name: None,
        ledger: Default::default(),
    };
    let err = ff.join(&request, &mut |_| {}, &cancel).unwrap_err();
    assert!(
        matches!(err, vuna_videoedit::ExportError::Cancelled),
        "{err:?}"
    );
    let alone = JoinRequest {
        inputs: vec![a],
        dest_dir: dir.path().to_path_buf(),
        name: None,
        ledger: Default::default(),
    };
    assert!(ff.join(&alone, &mut |_| {}, &CancelFlag::new()).is_err());
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
}

#[test]
fn a_name_with_a_line_break_is_refused() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let a = clip(&ff, dir.path(), "a.mp4", "320x240", 30, true);
    let odd = dir.path().join("b\nfile 'x'.mp4");
    std::fs::copy(&a, &odd).unwrap();
    let request = JoinRequest {
        inputs: vec![a, odd],
        dest_dir: dir.path().to_path_buf(),
        name: None,
        ledger: Default::default(),
    };
    assert!(ff.join(&request, &mut |_| {}, &CancelFlag::new()).is_err());
}

#[test]
fn a_video_with_a_second_sound_is_reported_as_losing_it() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let plain = clip(&ff, dir.path(), "a.mp4", "320x240", 30, true);
    let two = dir.path().join("two.mp4");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=30:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:sample_rate=48000:duration=2",
            "-map",
            "0",
            "-map",
            "1",
            "-map",
            "2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            s(&two),
        ],
    );
    let look = ff.inspect_join(&[plain.clone(), plain.clone()], &CancelFlag::new());
    assert!(look.copy && !look.drops);
    let look = ff.inspect_join(&[plain, two], &CancelFlag::new());
    assert!(look.drops);
}

/// How many error lines decoding the whole file gives: 0 for a video that plays right.
fn decode_errors(ff: &Ffmpeg, path: &Path) -> usize {
    let out = std::process::Command::new(&ff.ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-f", "null", "-"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stderr).lines().count()
}

fn stream(ff: &Ffmpeg, path: &Path, kind: &str, entry: &str) -> String {
    let out = std::process::Command::new(&ff.ffprobe)
        .args(["-v", "error", "-select_streams", kind, "-count_frames"])
        .args(["-show_entries", entry, "-of", "csv=p=0"])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .trim_end_matches(',')
        .to_string()
}

fn names(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

/// A clip of 2 s with these encoder settings.
fn encoded(ff: &Ffmpeg, dir: &Path, name: &str, tone: u32, codec: &[&str]) -> PathBuf {
    let out = dir.join(name);
    let sine = format!("sine=frequency={tone}:sample_rate=48000:duration=2");
    let mut args = vec![
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x240:rate=30:duration=2",
        "-f",
        "lavfi",
        "-i",
        &sine,
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-ac",
        "2",
        "-shortest",
    ];
    args.extend(codec);
    args.push(s(&out));
    ffmpeg(ff, &args);
    out
}

/// Copied next to each other these would decode to rubbish: an MP4 track keeps the parameter
/// sets of its first video only.
#[test]
fn other_encoder_settings_are_made_again_and_play_right() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let a = encoded(
        &ff,
        dir.path(),
        "a.mp4",
        440,
        &[
            "-c:v",
            "libx264",
            "-crf",
            "18",
            "-x264-params",
            "ref=1:bframes=0",
        ],
    );
    let b = encoded(
        &ff,
        dir.path(),
        "b.mp4",
        880,
        &[
            "-c:v",
            "libx264",
            "-qp",
            "30",
            "-x264-params",
            "ref=4:bframes=3:cabac=0",
        ],
    );
    let done = join(&ff, vec![a, b], dir.path());
    assert_eq!(done.mode, JoinMode::Encoded);
    assert_eq!(decode_errors(&ff, &done.path), 0);
    assert_eq!(
        stream(&ff, &done.path, "v:0", "stream=nb_read_frames"),
        "120"
    );
    // The pieces are gone.
    assert_eq!(names(dir.path()).len(), 3, "{:?}", names(dir.path()));
}

#[test]
fn hevc_with_other_settings_is_made_again_and_plays_right() {
    let Some(ff) = tools_with(&["libx264", "aac", "libx265"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let a = encoded(
        &ff,
        dir.path(),
        "a.mp4",
        440,
        &[
            "-c:v",
            "libx265",
            "-x265-params",
            "log-level=none:ref=1:bframes=0",
            "-tag:v",
            "hvc1",
        ],
    );
    let b = encoded(
        &ff,
        dir.path(),
        "b.mp4",
        880,
        &[
            "-c:v",
            "libx265",
            "-x265-params",
            "log-level=none:ref=3:bframes=4:sao=0:qp=20:cbqpoffs=3",
            "-tag:v",
            "hvc1",
        ],
    );
    let done = join(&ff, vec![a, b], dir.path());
    assert_eq!(done.mode, JoinMode::Encoded);
    assert_eq!(decode_errors(&ff, &done.path), 0);
}

#[test]
fn a_mixed_join_has_the_shape_of_most_of_the_videos_and_every_frame() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let portrait = clip(&ff, dir.path(), "p.mp4", "180x320", 30, true);
    let wide = clip(&ff, dir.path(), "w.mp4", "320x180", 30, false);
    let wider = clip(&ff, dir.path(), "x.mp4", "640x360", 25, true);
    let done = join(&ff, vec![portrait, wide, wider], dir.path());
    assert_eq!(done.mode, JoinMode::Encoded);
    assert_eq!(size_of(&ff, &done.path), "640,360");
    assert_eq!(decode_errors(&ff, &done.path), 0);
    let secs = seconds(&ff, &done.path);
    assert!((secs - 6.0).abs() < 0.3, "{secs}");
    // The sound goes all the way, over the video that has none too.
    let audio: f64 = stream(&ff, &done.path, "a:0", "stream=duration")
        .parse()
        .unwrap();
    assert!((audio - 6.0).abs() < 0.3, "{audio}");
    assert_eq!(
        stream(&ff, &done.path, "v:0", "stream=color_space"),
        "bt709"
    );
}

#[test]
fn a_slow_motion_video_does_not_set_the_rate_of_the_join() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let fast = clip(&ff, dir.path(), "f.mp4", "160x120", 240, true);
    let plain = clip(&ff, dir.path(), "p.mp4", "160x120", 30, true);
    let done = join(&ff, vec![fast, plain], dir.path());
    assert_eq!(
        stream(&ff, &done.path, "v:0", "stream=nb_read_frames"),
        "240",
        "4 s at 60 frames a second"
    );
}

#[test]
fn sound_longer_than_the_picture_stops_with_it() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let long = dir.path().join("long.mp4");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=30:duration=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=3",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-ac",
            "2",
            s(&long),
        ],
    );
    let other = dir.path().join("other.mp4");
    std::fs::copy(&long, &other).unwrap();
    let done = join(&ff, vec![long, other], dir.path());
    assert_eq!(done.mode, JoinMode::Encoded);
    let secs = seconds(&ff, &done.path);
    assert!((secs - 2.0).abs() < 0.2, "{secs}");
}

#[test]
fn the_date_of_the_first_video_stays_whichever_way_it_is_joined() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let plain = clip(&ff, dir.path(), "plain.mp4", "320x240", 30, true);
    let dated = dir.path().join("dated.mp4");
    ffmpeg(
        &ff,
        &[
            "-i",
            s(&plain),
            "-c",
            "copy",
            "-metadata",
            "creation_time=2024-05-01T10:00:00Z",
            s(&dated),
        ],
    );
    let date = |path: &Path| {
        let out = std::process::Command::new(&ff.ffprobe)
            .args(["-v", "error", "-show_entries", "format_tags=creation_time"])
            .args(["-of", "csv=p=0"])
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let copied = join(&ff, vec![dated.clone(), plain.clone()], dir.path());
    assert_eq!(copied.mode, JoinMode::Copied);
    assert!(
        date(&copied.path).starts_with("2024-05-01"),
        "{}",
        date(&copied.path)
    );
    let other = clip(&ff, dir.path(), "o.mp4", "160x120", 30, true);
    let made = join(&ff, vec![dated, other], dir.path());
    assert_eq!(made.mode, JoinMode::Encoded);
    assert!(
        date(&made.path).starts_with("2024-05-01"),
        "{}",
        date(&made.path)
    );
}

#[test]
fn a_turned_video_copied_stays_turned() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let plain = clip(&ff, dir.path(), "plain.mp4", "320x240", 30, true);
    let a = dir.path().join("a.mp4");
    ffmpeg(
        &ff,
        &[
            "-display_rotation",
            "90",
            "-i",
            s(&plain),
            "-c",
            "copy",
            s(&a),
        ],
    );
    let b = dir.path().join("b.mp4");
    std::fs::copy(&a, &b).unwrap();
    let done = join(&ff, vec![a, b], dir.path());
    assert_eq!(done.mode, JoinMode::Copied);
    assert_ne!(
        stream(&ff, &done.path, "v:0", "stream_side_data=rotation"),
        ""
    );
}

#[test]
fn a_video_cut_short_is_named_and_nothing_is_published() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let good = clip(&ff, dir.path(), "good.mp4", "320x240", 30, true);
    let whole = dir.path().join("whole.mp4");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x120:rate=30:duration=6",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=6",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-movflags",
            "+faststart",
            "-shortest",
            s(&whole),
        ],
    );
    // The index at the front stays and says 6 s; the pictures it points to are gone.
    let broken = dir.path().join("broken.mp4");
    let bytes = std::fs::read(&whole).unwrap();
    std::fs::write(&broken, &bytes[..bytes.len() / 3]).unwrap();
    let before = names(dir.path()).len();
    let request = JoinRequest {
        inputs: vec![good, broken.clone()],
        dest_dir: dir.path().to_path_buf(),
        name: None,
        ledger: Default::default(),
    };
    let err = ff
        .join(&request, &mut |_| {}, &CancelFlag::new())
        .unwrap_err();
    match err {
        vuna_videoedit::ExportError::Clip {
            index, total, path, ..
        } => {
            assert_eq!((index, total), (2, 2));
            assert_eq!(path, broken);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(names(dir.path()).len(), before, "{:?}", names(dir.path()));
}

#[test]
fn many_videos_that_differ_are_joined_one_at_a_time() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let a = clip(&ff, dir.path(), "a.mp4", "160x120", 30, true);
    let b = clip(&ff, dir.path(), "b.mp4", "320x240", 30, false);
    let inputs: Vec<PathBuf> = (0..16)
        .map(|i| {
            let p = dir.path().join(format!("v{i}.mp4"));
            std::fs::copy(if i % 2 == 0 { &a } else { &b }, &p).unwrap();
            p
        })
        .collect();
    let done = join(&ff, inputs, dir.path());
    assert_eq!(done.mode, JoinMode::Encoded);
    assert_eq!(decode_errors(&ff, &done.path), 0);
    assert_eq!(
        stream(&ff, &done.path, "v:0", "stream=nb_read_frames"),
        "960"
    );
}

/// The sound is encoded once over the whole join: a steady tone stays steady across the seams.
#[test]
fn the_sound_has_no_gap_at_the_seams() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let a = clip(&ff, dir.path(), "a.mp4", "320x240", 30, true);
    let b = clip(&ff, dir.path(), "b.mp4", "160x120", 25, true);
    let c = clip(&ff, dir.path(), "c.mp4", "320x240", 30, true);
    let done = join(&ff, vec![a, b, c], dir.path());
    assert_eq!(done.mode, JoinMode::Encoded);
    let out = std::process::Command::new(&ff.ffmpeg)
        .args(["-hide_banner", "-i"])
        .arg(&done.path)
        .args([
            "-af",
            "silencedetect=n=-40dB:d=0.005",
            "-vn",
            "-f",
            "null",
            "-",
        ])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&out.stderr);
    assert!(!log.contains("silence_start"), "{log}");
}

/// Every frame of a join that is made again lasts as long as the others.
#[test]
fn the_frames_of_a_join_made_again_are_even() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let a = clip(&ff, dir.path(), "a.mp4", "320x240", 30, true);
    let b = dir.path().join("b.mp4");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x120:rate=30000/1001:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-ac",
            "2",
            "-shortest",
            s(&b),
        ],
    );
    let done = join(&ff, vec![a, b], dir.path());
    assert_eq!(done.mode, JoinMode::Encoded);
    let out = std::process::Command::new(&ff.ffprobe)
        .args(["-v", "error", "-select_streams", "v:0"])
        .args(["-show_entries", "packet=duration", "-of", "csv=p=0"])
        .arg(&done.path)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let lengths: std::collections::BTreeSet<&str> =
        text.lines().map(|l| l.trim_end_matches(',')).collect();
    assert_eq!(lengths.len(), 1, "{lengths:?}");
}

/// Picture and sound stay together however many seams there are.
#[test]
fn sound_and_picture_end_together_after_many_seams() {
    let Some(ff) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let a = clip(&ff, dir.path(), "a.mp4", "320x240", 25, true);
    let b = clip(&ff, dir.path(), "b.mp4", "160x120", 30, true);
    let inputs: Vec<PathBuf> = (0..12)
        .map(|i| {
            let p = dir.path().join(format!("v{i}.mp4"));
            std::fs::copy(if i % 2 == 0 { &a } else { &b }, &p).unwrap();
            p
        })
        .collect();
    let done = join(&ff, inputs, dir.path());
    assert_eq!(done.mode, JoinMode::Encoded);
    let picture: f64 = stream(&ff, &done.path, "v:0", "stream=duration")
        .parse()
        .unwrap();
    let sound: f64 = stream(&ff, &done.path, "a:0", "stream=duration")
        .parse()
        .unwrap();
    assert!((picture - sound).abs() < 0.1, "{picture} {sound}");
    assert!((picture - 24.0).abs() < 0.3, "{picture}");
}

/// The average Y and V (red) of the frame at `at` seconds, as 8-bit BT.709.
fn colour_at(ff: &Ffmpeg, path: &Path, at: &str) -> (f64, f64) {
    let out = std::process::Command::new(&ff.ffmpeg)
        .args(["-v", "error", "-ss", at, "-i"])
        .arg(path)
        .args([
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,\
             signalstats,metadata=print:file=-",
            "-frames:v",
            "1",
            "-f",
            "null",
            "-",
        ])
        .output()
        .unwrap();
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    let value = |key: &str| -> f64 {
        text.lines()
            .find_map(|l| l.split_once(&format!("lavfi.signalstats.{key}=")))
            .map(|(_, v)| v.trim().parse().unwrap())
            .unwrap_or_else(|| panic!("no {key} in {text}"))
    };
    (value("YAVG"), value("VAVG"))
}

/// `sdr` made again as an HDR clip of this transfer (BT.2020, 10 bits, HEVC as a phone makes it).
fn as_hdr(ff: &Ffmpeg, sdr: &Path, out: &Path, transfer: &str) {
    let graph = format!(
        "scale=in_primaries=bt709:in_transfer=bt709:in_color_matrix=bt709:\
         out_primaries=bt2020:out_transfer={transfer}:out_color_matrix=bt2020,\
         format=yuv420p10le"
    );
    ffmpeg(
        ff,
        &[
            "-i",
            s(sdr),
            "-vf",
            &graph,
            "-c:v",
            "libx265",
            "-x265-params",
            "log-level=none",
            "-tag:v",
            "hvc1",
            "-colorspace",
            "bt2020nc",
            "-color_primaries",
            "bt2020",
            "-color_trc",
            transfer,
            s(out),
        ],
    );
}

/// An iPhone films HLG in BT.2020, other cameras PQ. Read as SDR they would come out darker and
/// paler than the SDR video beside them (V 156 for 173 here); brought down to SDR they match.
#[test]
fn hdr_videos_joined_with_sdr_keep_their_colours() {
    let Some(ff) = tools_with(&["libx264", "aac", "libx265"]) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let sdr = dir.path().join("sdr.mp4");
    let hlg = dir.path().join("hlg.mp4");
    let pq = dir.path().join("pq.mp4");
    ffmpeg(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=0xC86432:size=320x240:rate=30:duration=1",
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            s(&sdr),
        ],
    );
    if !ff.caps.scale_transfer {
        return;
    }
    as_hdr(&ff, &sdr, &hlg, "arib-std-b67");
    as_hdr(&ff, &sdr, &pq, "smpte2084");
    let inputs = vec![sdr.clone(), hlg.clone(), pq.clone()];
    let done = join(&ff, inputs.clone(), dir.path());
    assert_eq!(done.mode, JoinMode::Encoded);
    assert_eq!(decode_errors(&ff, &done.path), 0);
    let (y, v) = colour_at(&ff, &done.path, "0.5");
    for at in ["1.5", "2.5"] {
        let (y2, v2) = colour_at(&ff, &done.path, at);
        assert!(
            (y - y2).abs() < 3.0 && (v - v2).abs() < 3.0,
            "{at}: {y} {v} / {y2} {v2}"
        );
    }
    assert_eq!(
        stream(&ff, &done.path, "v:0", "stream=color_transfer"),
        "bt709"
    );

    // An ffmpeg whose scale cannot convert still joins them, with the colours as they come.
    let mut older = ff.clone();
    older.caps.scale_transfer = false;
    let done = join(&older, inputs, dir.path());
    assert_eq!(done.mode, JoinMode::Encoded);
    assert_eq!(decode_errors(&ff, &done.path), 0);
}
