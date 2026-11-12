//! `cargo xtask testdata-audio`: short tagged audio files for `vuna-audio` and the music side
//! (D-083), under `testdata/audio/` (git-ignored). Everything is made with ffmpeg, the tags too:
//! ffmpeg writes ID3v2 `USLT` for `lyrics` in an MP3, `©lyr` in an MP4 and a `LYRICS` Vorbis
//! comment in a FLAC, and stores a picture stream marked `attached_pic` as the cover. A file
//! ffmpeg cannot make is skipped with a printed note, never an error.
//!
//! What the tags say is checked by `crates/vuna-audio/tests/tags.rs`: keep the two in step.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::util;

fn dir() -> PathBuf {
    util::repo_root().join("testdata").join("audio")
}

/// The synced lyrics of `tagged.mp3`.
const MP3_LYRICS: &str = "[00:00.50]first line\n[00:01.50]second line";
/// The lyrics beside `sidecar.opus`, in `sidecar.lrc`.
const SIDECAR_LRC: &str =
    "[ti:Sidecar]\n[00:00.20]from the side\n[00:01.00]<00:01.00>word <00:01.30>by word\n";

enum Outcome {
    Created,
    Exists,
    Skipped(String),
}

struct Generator {
    ffmpeg: PathBuf,
    force: bool,
    report: Vec<(String, Outcome)>,
}

pub fn run(force: bool) -> Result<()> {
    let Some(ffmpeg) = util::which("ffmpeg") else {
        bail!(
            "ffmpeg was not found on PATH; {}",
            crate::testdata::ffmpeg_install_hint()
        );
    };
    let out = dir();
    fs::create_dir_all(&out).with_context(|| format!("failed to create {}", out.display()))?;
    let mut g = Generator {
        ffmpeg,
        force,
        report: Vec::new(),
    };
    g.make_all();
    for (name, outcome) in &g.report {
        match outcome {
            Outcome::Created => println!("  created  audio/{name}"),
            Outcome::Exists => println!("  exists   audio/{name}"),
            Outcome::Skipped(why) => println!("  skipped  audio/{name}: {why}"),
        }
    }
    Ok(())
}

impl Generator {
    /// Makes `name` unless it exists (or `--force`). A failing recipe is a skip with its reason.
    fn step(&mut self, name: &str, make: impl FnOnce(&Self, &Path) -> Result<()>) {
        let target = dir().join(name);
        if target.exists() && !self.force {
            self.report.push((name.to_owned(), Outcome::Exists));
            return;
        }
        let tmp = dir().join(format!("{name}.part"));
        let result = make(self, &tmp).and_then(|()| {
            fs::rename(&tmp, &target).with_context(|| format!("failed to write {name}"))
        });
        match result {
            Ok(()) => self.report.push((name.to_owned(), Outcome::Created)),
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                self.report
                    .push((name.to_owned(), Outcome::Skipped(format!("{e:#}"))));
            }
        }
    }

    fn ffmpeg(&self) -> Command {
        let mut cmd = Command::new(&self.ffmpeg);
        cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
        cmd
    }

    /// A tone of `seconds` as the first input.
    fn tone(cmd: &mut Command, hz: u32, seconds: u32) {
        cmd.args([
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency={hz}:sample_rate=44100:duration={seconds}"),
        ]);
    }

    /// A flat picture as the second input, for the cover.
    fn picture(cmd: &mut Command, colour: &str) {
        cmd.args([
            "-f",
            "lavfi",
            "-i",
            // One frame at the default 25 per second: a longer picture input ends the
            // output with it.
            &format!("color=c={colour}:s=64x64:d=0.04"),
        ]);
    }

    fn meta(cmd: &mut Command, pairs: &[(&str, &str)]) {
        for (k, v) in pairs {
            cmd.arg("-metadata").arg(format!("{k}={v}"));
        }
    }

    fn make_all(&mut self) {
        // An MP3 with every field, a JPEG front cover and synced lyrics in USLT. The title and
        // artist are not Latin, so ID3v2.3 stores them as UTF-16.
        self.step("tagged.mp3", |g, out| {
            let mut cmd = g.ffmpeg();
            Self::tone(&mut cmd, 440, 3);
            Self::picture(&mut cmd, "red");
            cmd.args([
                "-map",
                "0:a",
                "-map",
                "1:v",
                "-c:a",
                "libmp3lame",
                "-b:a",
                "64k",
            ])
            .args(["-c:v", "mjpeg", "-disposition:v", "attached_pic"])
            .args(["-id3v2_version", "3"]);
            Self::meta(
                &mut cmd,
                &[
                    ("title", "Ichi 一"),
                    ("artist", "テスト Artist"),
                    ("album", "Test Album"),
                    ("album_artist", "Test Album Artist"),
                    ("track", "3/12"),
                    ("disc", "1/2"),
                    ("date", "2021"),
                    ("genre", "Rock"),
                    ("lyrics", MP3_LYRICS),
                ],
            );
            cmd.args(["-f", "mp3"]).arg(out);
            util::run(&mut cmd)
        });
        // An M4A with a PNG cover and plain lyrics in ©lyr.
        self.step("tagged.m4a", |g, out| {
            let mut cmd = g.ffmpeg();
            Self::tone(&mut cmd, 330, 2);
            Self::picture(&mut cmd, "blue");
            cmd.args(["-map", "0:a", "-map", "1:v", "-c:a", "aac", "-b:a", "64k"])
                .args(["-c:v", "png", "-disposition:v", "attached_pic"]);
            Self::meta(
                &mut cmd,
                &[
                    ("title", "M4A Song"),
                    ("artist", "M4A Artist"),
                    ("album", "M4A Album"),
                    ("album_artist", "M4A Album Artist"),
                    ("track", "5/9"),
                    ("disc", "2/2"),
                    ("date", "2019"),
                    ("genre", "Pop"),
                    ("lyrics", "plain words\nsecond plain line"),
                ],
            );
            cmd.args(["-f", "ipod"]).arg(out);
            util::run(&mut cmd)
        });
        // A FLAC with Vorbis comments, LYRICS among them, and no picture.
        self.step("tagged.flac", |g, out| {
            let mut cmd = g.ffmpeg();
            Self::tone(&mut cmd, 550, 2);
            cmd.args(["-c:a", "flac"]);
            Self::meta(
                &mut cmd,
                &[
                    ("title", "FLAC Song"),
                    ("artist", "FLAC Artist"),
                    ("album", "FLAC Album"),
                    ("track", "1"),
                    ("genre", "Jazz"),
                    ("LYRICS", "[00:00.50]flac line"),
                ],
            );
            cmd.args(["-f", "flac"]).arg(out);
            util::run(&mut cmd)
        });
        // An Opus file without tags and its lyrics beside it.
        self.step("sidecar.opus", |g, out| {
            let mut cmd = g.ffmpeg();
            Self::tone(&mut cmd, 660, 2);
            cmd.args(["-c:a", "libopus", "-b:a", "32k", "-map_metadata", "-1"])
                .args(["-f", "ogg"])
                .arg(out);
            util::run(&mut cmd)
        });
        self.step("sidecar.lrc", |_, out| {
            fs::write(out, SIDECAR_LRC).context("failed to write sidecar.lrc")
        });
        // A podcast episode: short, but its genre says it is spoken.
        self.step("podcast.mp3", |g, out| {
            let mut cmd = g.ffmpeg();
            Self::tone(&mut cmd, 220, 2);
            cmd.args(["-c:a", "libmp3lame", "-b:a", "32k"]);
            Self::meta(
                &mut cmd,
                &[
                    ("title", "Episode 1"),
                    ("artist", "The Host"),
                    ("album", "The Show"),
                    ("genre", "Podcast"),
                ],
            );
            cmd.args(["-f", "mp3"]).arg(out);
            util::run(&mut cmd)
        });
        // An audiobook: spoken by its extension.
        self.step("book.m4b", |g, out| {
            let mut cmd = g.ffmpeg();
            Self::tone(&mut cmd, 250, 2);
            cmd.args(["-c:a", "aac", "-b:a", "32k"]);
            Self::meta(&mut cmd, &[("title", "Chapter One")]);
            cmd.args(["-f", "ipod"]).arg(out);
            util::run(&mut cmd)
        });
    }
}
