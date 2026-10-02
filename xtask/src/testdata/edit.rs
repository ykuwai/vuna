//! `cargo xtask testdata-edit [--force] [--long]`: clips for trying the video cutter
//! (`vuna-videoedit`), under `testdata/edit/` (git-ignored). Every clip is made by ffmpeg from
//! lavfi sources, never from a real recording. Files that exist are left alone unless `--force`;
//! other files in the folder (scratch scripts, earlier output) are never touched.
//!
//! | File | What it is |
//! |---|---|
//! | `longgop.mp4` | 640x360 30 fps, 30 s, 2 s GOP with two B frames, AAC, four chapters, display rotation 90 |
//! | `intra.mp4` | the same picture with every frame a keyframe |
//! | `clip.ts` | MPEG-TS with H.264 and AC-3 |
//! | `multi.mkv` | H.264, AAC, a second audio track and SRT subtitles |
//! | `hevc-hdr.mp4` | 12 s of 10 bit HEVC with open GOPs and HDR10 tags, `hvc1` |
//! | `vfr.mp4` | H.264 with a frame time that alternates between 40 ms and 27 ms |
//! | `long1080.mp4` | with `--long`: 10 minutes of 1080p30 at 16 Mb/s for timing |

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::util;

const CHAPTERS: &str = "\
;FFMETADATA1
title=vuna edit test clip
[CHAPTER]
TIMEBASE=1/1000
START=0
END=8000
title=One
[CHAPTER]
TIMEBASE=1/1000
START=8000
END=16000
title=Two
[CHAPTER]
TIMEBASE=1/1000
START=16000
END=24000
title=Three
[CHAPTER]
TIMEBASE=1/1000
START=24000
END=30000
title=Four
";

const SUBTITLES: &str = "\
1
00:00:01,000 --> 00:00:04,000
first line

2
00:00:08,000 --> 00:00:12,000
second line

3
00:00:15,000 --> 00:00:18,500
third line

4
00:00:22,000 --> 00:00:27,000
fourth line
";

const PICTURE_30S: &str = "testsrc2=s=640x360:r=30:d=30";
const TONE_30S: &str = "sine=f=440:r=48000:d=30";

/// The `--force` and `--long` flags of this task.
struct Flags {
    force: bool,
    long: bool,
}

pub fn run(args: Vec<String>) -> Result<()> {
    let mut flags = Flags {
        force: false,
        long: false,
    };
    for arg in &args {
        match arg.as_str() {
            "--force" | "-f" => flags.force = true,
            "--long" => flags.long = true,
            other => bail!("unknown option `{other}` (testdata-edit takes --force and --long)"),
        }
    }
    let Some(ffmpeg) = util::which("ffmpeg") else {
        bail!(
            "ffmpeg was not found on PATH; {}",
            crate::testdata::ffmpeg_install_hint()
        );
    };
    let encoders = util::output(&ffmpeg, &["-hide_banner", "-encoders"]).unwrap_or_default();
    let has = |name: &str| {
        encoders
            .lines()
            .any(|line| line.split_whitespace().nth(1) == Some(name))
    };
    if !has("libx264") {
        bail!("this ffmpeg build has no libx264 encoder; install a full ffmpeg build");
    }
    let mut maker = Maker {
        ffmpeg,
        force: flags.force,
        libx265: has("libx265"),
        libopus: has("libopus"),
        report: Vec::new(),
    };
    let dir = util::repo_root().join("testdata").join("edit");
    fs::create_dir_all(&dir).with_context(|| format!("failed to create {}", dir.display()))?;

    maker.step(&dir.join("longgop.mp4"), Maker::longgop)?;
    maker.step(&dir.join("intra.mp4"), Maker::intra)?;
    maker.step(&dir.join("clip.ts"), Maker::transport_stream)?;
    maker.step(&dir.join("multi.mkv"), Maker::multi)?;
    maker.step(&dir.join("hevc-hdr.mp4"), Maker::hevc_hdr)?;
    maker.step(&dir.join("vfr.mp4"), Maker::vfr)?;
    if flags.long {
        maker.step(&dir.join("long1080.mp4"), Maker::long1080)?;
    }
    maker.summary();
    Ok(())
}

enum Outcome {
    Created,
    Skipped,
    NotCreated(&'static str),
}

struct Maker {
    ffmpeg: PathBuf,
    force: bool,
    libx265: bool,
    libopus: bool,
    report: Vec<(PathBuf, Outcome)>,
}

/// A file next to `target` that ffmpeg writes first, so an interrupted run never leaves a
/// truncated clip that later runs would skip.
fn part_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    target.with_file_name(name)
}

impl Maker {
    fn ffmpeg(&self) -> Command {
        let mut cmd = Command::new(&self.ffmpeg);
        cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
        cmd
    }

    fn step(
        &mut self,
        target: &Path,
        make: impl FnOnce(&Self, &Path) -> Result<Outcome>,
    ) -> Result<()> {
        if target.exists() && !self.force {
            self.report.push((target.to_path_buf(), Outcome::Skipped));
            return Ok(());
        }
        println!("generating {} ...", util::display_rel(target));
        let part = part_path(target);
        let _ = fs::remove_file(&part);
        let outcome = match make(self, &part) {
            Ok(outcome) => outcome,
            Err(err) => {
                let _ = fs::remove_file(&part);
                return Err(err.context(format!("failed to generate {}", target.display())));
            }
        };
        if matches!(outcome, Outcome::Created) {
            fs::rename(&part, target)
                .with_context(|| format!("failed to move {} into place", target.display()))?;
        }
        self.report.push((target.to_path_buf(), outcome));
        Ok(())
    }

    fn summary(&self) {
        for (path, outcome) in &self.report {
            let rel = util::display_rel(path);
            match outcome {
                Outcome::Created => {
                    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                    println!("  created  {rel} ({})", util::human_size(size));
                }
                Outcome::Skipped => println!("  exists   {rel}"),
                Outcome::NotCreated(why) => println!("  skipped  {rel} ({why})"),
            }
        }
    }

    /// Writes `text` to a temporary file and returns its path (removed by the caller).
    fn temp_text(name: &str, text: &str) -> Result<PathBuf> {
        let path = std::env::temp_dir().join(format!("vuna-edit-{}-{name}", std::process::id()));
        fs::write(&path, text).with_context(|| format!("failed to write {}", path.display()))?;
        Ok(path)
    }

    /// 30 s, 2 s GOP with two B frames, AAC, chapters; then the display rotation is written in a
    /// second pass that copies the streams.
    fn longgop(&self, out: &Path) -> Result<Outcome> {
        let chapters = Self::temp_text("chapters.txt", CHAPTERS)?;
        let pass1 = out.with_extension("pass1");
        let result = (|| {
            let mut cmd = self.ffmpeg();
            cmd.args(["-f", "lavfi", "-i", PICTURE_30S])
                .args(["-f", "lavfi", "-i", TONE_30S])
                .arg("-i")
                .arg(&chapters)
                .args(["-map", "0:v", "-map", "1:a"])
                .args(["-map_metadata", "2", "-map_chapters", "2"])
                .args(["-c:v", "libx264", "-preset", "veryfast", "-g", "60"])
                .args(["-keyint_min", "60", "-sc_threshold", "0", "-bf", "2"])
                .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "128k"])
                .args(["-f", "mp4"])
                .arg(&pass1);
            util::run(&mut cmd)?;
            let mut cmd = self.ffmpeg();
            cmd.args(["-display_rotation", "90", "-i"])
                .arg(&pass1)
                .args(["-c", "copy", "-movflags", "+faststart", "-f", "mp4"])
                .arg(out);
            util::run(&mut cmd)
        })();
        let _ = fs::remove_file(&chapters);
        let _ = fs::remove_file(&pass1);
        result?;
        Ok(Outcome::Created)
    }

    fn intra(&self, out: &Path) -> Result<Outcome> {
        let mut cmd = self.ffmpeg();
        cmd.args(["-f", "lavfi", "-i", PICTURE_30S])
            .args(["-f", "lavfi", "-i", TONE_30S])
            .args(["-c:v", "libx264", "-preset", "veryfast", "-g", "1"])
            .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "128k"])
            .args(["-f", "mp4"])
            .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }

    fn transport_stream(&self, out: &Path) -> Result<Outcome> {
        let mut cmd = self.ffmpeg();
        cmd.args(["-f", "lavfi", "-i", PICTURE_30S])
            .args(["-f", "lavfi", "-i", TONE_30S])
            .args(["-c:v", "libx264", "-preset", "veryfast", "-g", "60"])
            .args(["-sc_threshold", "0", "-bf", "2", "-pix_fmt", "yuv420p"])
            .args(["-c:a", "ac3", "-b:a", "192k"])
            .args(["-f", "mpegts"])
            .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }

    fn multi(&self, out: &Path) -> Result<Outcome> {
        let subtitles = Self::temp_text("subs.srt", SUBTITLES)?;
        let second = if self.libopus { "libopus" } else { "ac3" };
        let mut cmd = self.ffmpeg();
        cmd.args(["-f", "lavfi", "-i", PICTURE_30S])
            .args(["-f", "lavfi", "-i", TONE_30S])
            .args(["-f", "lavfi", "-i", "sine=f=880:r=48000:d=30"])
            .arg("-i")
            .arg(&subtitles)
            .args(["-map", "0:v", "-map", "1:a", "-map", "2:a", "-map", "3:s"])
            .args(["-c:v", "libx264", "-preset", "veryfast", "-g", "60"])
            .args(["-sc_threshold", "0", "-bf", "2", "-pix_fmt", "yuv420p"])
            .args(["-c:a:0", "aac", "-b:a:0", "128k", "-c:a:1", second])
            .args([
                "-metadata:s:a:0",
                "language=jpn",
                "-metadata:s:a:1",
                "language=eng",
            ])
            .args(["-c:s", "srt", "-f", "matroska"])
            .arg(out);
        let result = util::run(&mut cmd);
        let _ = fs::remove_file(&subtitles);
        result?;
        Ok(Outcome::Created)
    }

    fn hevc_hdr(&self, out: &Path) -> Result<Outcome> {
        if !self.libx265 {
            println!("warning: ffmpeg has no libx265 encoder; skipping hevc-hdr.mp4");
            return Ok(Outcome::NotCreated("no libx265"));
        }
        let params = "keyint=60:min-keyint=30:open-gop=1:bframes=3:repeat-headers=1:\
            colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:range=limited:hdr10=1:\
            master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):\
            max-cll=1000,400:log-level=error";
        let mut cmd = self.ffmpeg();
        cmd.args(["-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=12"])
            .args(["-f", "lavfi", "-i", "sine=f=440:r=48000:d=12"])
            .args([
                "-c:v",
                "libx265",
                "-preset",
                "fast",
                "-pix_fmt",
                "yuv420p10le",
            ])
            .args(["-tag:v", "hvc1", "-x265-params", params])
            .args(["-color_primaries", "bt2020", "-color_trc", "smpte2084"])
            .args(["-colorspace", "bt2020nc", "-color_range", "tv"])
            .args(["-c:a", "aac", "-b:a", "128k"])
            .args(["-movflags", "+faststart", "-f", "mp4"])
            .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }

    /// The frame times alternate between 40 ms and 27 ms steps; every frame is kept.
    fn vfr(&self, out: &Path) -> Result<Outcome> {
        let mut cmd = self.ffmpeg();
        cmd.args(["-f", "lavfi", "-i", PICTURE_30S])
            .args(["-f", "lavfi", "-i", TONE_30S])
            .args(["-vf", "settb=1/1000,setpts='(N+0.2*mod(N,2))/30/TB'"])
            .args(["-fps_mode", "passthrough", "-enc_time_base", "1/1000"])
            .args(["-video_track_timescale", "1000"])
            .args(["-c:v", "libx264", "-preset", "veryfast", "-g", "60"])
            .args(["-sc_threshold", "0", "-pix_fmt", "yuv420p"])
            .args(["-c:a", "aac", "-b:a", "128k"])
            .args(["-f", "mp4"])
            .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }

    fn long1080(&self, out: &Path) -> Result<Outcome> {
        println!("  (10 minutes of 1080p; this takes a minute or two)");
        let mut cmd = self.ffmpeg();
        cmd.args(["-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=30:d=600"])
            .args(["-f", "lavfi", "-i", "sine=f=440:r=48000:d=600"])
            .args(["-c:v", "libx264", "-preset", "ultrafast", "-b:v", "16M"])
            .args(["-maxrate", "16M", "-bufsize", "32M", "-g", "60", "-bf", "2"])
            .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "192k"])
            .args(["-movflags", "+faststart", "-f", "mp4"])
            .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }
}
