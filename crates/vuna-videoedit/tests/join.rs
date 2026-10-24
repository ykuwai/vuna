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
