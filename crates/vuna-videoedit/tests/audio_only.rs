//! Trimming songs end to end: files of sound only (MP3, AAC in M4A, FLAC, WAV, Opus, Vorbis)
//! with tags and, where the format holds one, a cover, cut by their sound and copied as they
//! are. A format whose encoder this ffmpeg lacks is skipped.

mod common;

use common::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use vuna_videoedit::{PlanOptions, StreamKind};

/// The encoders `ffmpeg -encoders` lists.
fn encoders(ff: &vuna_videoedit::Ffmpeg) -> String {
    String::from_utf8_lossy(&ffmpeg_out(ff, &["-encoders"])).into_owned()
}

/// A 20 s tone tagged "Test Song" by "Test Artist" on "Test Album", with a cover when `cover`.
fn song(
    ff: &vuna_videoedit::Ffmpeg,
    dir: &Path,
    name: &str,
    codec: &[&str],
    cover: bool,
) -> PathBuf {
    let out = dir.join(name);
    let picture = dir.join("cover.jpg");
    if cover && !picture.exists() {
        ffmpeg(
            ff,
            &[
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=64x64",
                "-frames:v",
                "1",
                s(&picture),
            ],
        );
    }
    let mut args: Vec<&str> = vec!["-f", "lavfi", "-i", "sine=f=330:r=44100:d=20"];
    if cover {
        args.extend([
            "-i",
            s(&picture),
            "-map",
            "0:a",
            "-map",
            "1:v",
            "-c:v",
            "copy",
        ]);
        args.extend(["-disposition:v", "attached_pic"]);
    }
    args.extend(codec);
    args.extend([
        "-metadata",
        "title=Test Song",
        "-metadata",
        "artist=Test Artist",
        "-metadata",
        "album=Test Album",
        s(&out),
    ]);
    ffmpeg(ff, &args);
    out
}

/// The format tags of `path`, as ffprobe reads them (lower case keys).
fn tags_of(ff: &vuna_videoedit::Ffmpeg, path: &Path) -> String {
    let out = Command::new(&ff.ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format_tags:stream_tags",
            "-of",
            "flat",
        ])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).to_lowercase()
}

#[test]
fn songs_are_trimmed_by_copying() {
    let Some(ff) = tools_with(&[]) else {
        return;
    };
    let have = encoders(&ff);
    let cases: &[(&str, &[&str], bool, &str)] = &[
        (
            "song.mp3",
            &["-c:a", "libmp3lame", "-b:a", "128k"],
            true,
            "libmp3lame",
        ),
        ("song.m4a", &["-c:a", "aac", "-b:a", "128k"], true, " aac "),
        ("song.flac", &["-c:a", "flac"], true, " flac "),
        ("song.wav", &["-c:a", "pcm_s16le"], false, "pcm_s16le"),
        (
            "song.opus",
            &["-c:a", "libopus", "-b:a", "96k"],
            false,
            "libopus",
        ),
        ("song.ogg", &["-c:a", "libvorbis"], false, "libvorbis"),
    ];
    for &(name, codec, cover, encoder) in cases {
        if !have.contains(encoder) {
            eprintln!("{name}: no {encoder} encoder, skipped");
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let src = song(&ff, dir.path(), name, codec, cover);
        let before = fs::read(&src).unwrap();
        let case = export(
            &ff,
            &src,
            dir.path(),
            &[(5.0, 15.0)],
            &PlanOptions::default(),
            &[],
        );
        assert!(case.plan.audio_only, "{name}");
        // Next to the original, under the editor's naming, the original untouched.
        let ext = Path::new(name).extension().unwrap().to_string_lossy();
        assert_eq!(
            case.result.path,
            dir.path().join(format!("song_edit.{ext}")),
            "{name}"
        );
        assert_eq!(
            fs::read(&src).unwrap(),
            before,
            "{name}: the original changed"
        );
        assert!(
            case.result.report.ok(),
            "{name}: {:?}",
            case.result.report.problems
        );
        // 10 s, within a packet or two of the planned length.
        let got = span_of(&case.index, StreamKind::Audio);
        assert!((got - 10.0).abs() < 0.12, "{name}: {got} s");
        assert!(
            (got - case.plan.duration).abs() < 0.06,
            "{name}: {got} against {}",
            case.plan.duration
        );
        // The tags stay.
        let tags = tags_of(&ff, &case.result.path);
        for want in ["test song", "test artist", "test album"] {
            assert!(tags.contains(want), "{name}: {want} missing from {tags}");
        }
        if cover {
            assert!(
                case.index.streams.iter().any(|s| s.attached_pic),
                "{name}: the cover is gone"
            );
        }
    }
}
