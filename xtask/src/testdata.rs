//! `cargo xtask testdata`: generates synthetic test media into `testdata/`
//! with ffmpeg. Real videos never go into the repository.

use std::cell::Cell;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::util::{self, TargetOs};

mod fades;
mod rooms;
mod rotated;
mod soft;

const CLIP_4K: &str = "clip-4k.mkv";
const CLIP_4K_SRT: &str = "clip-4k.srt";
const CLIP_1080P: &str = "clip-1080p.mp4";
const DUP_DIR: &str = "dup";
const DUP_COPY: &str = "clip-1080p-copy.mp4";
const DUP_DOWNLOADED_TWICE: &str = "clip-1080p (1).mp4";
const DUP_REENCODED: &str = "clip-1080p-reencoded.mkv";
/// The folder tree for the duplicate finder (D-069), under `testdata/`.
const DUPES_DIR: &str = "dupes";
const HEVC_10BIT: &str = "hevc-10bit.mkv";
const AUDIO_ONLY: &str = "audio-only.flac";
const SCENES: &str = "scenes.mp4";
const SCENES_LONG_GOP: &str = "scenes-longgop.mp4";
const SCENES_TRUTH: &str = "scenes.txt";
/// Camcorder-style clips (D-080), under `testdata/`. The AVCHD clip sits in the folder layout a
/// Handycam card has, so folder scans can be tried on a deep tree.
const CAMCORDER_DIR: &str = "camcorder";
const AVCHD_CLIP: &str = "PRIVATE/AVCHD/BDMV/STREAM/00001.MTS";
const HDV_CLIP: &str = "hdv.m2t";
const DV_CLIP: &str = "dv.dv";
const XAVC_CLIP: &str = "xavc-s.mp4";
/// A JVC/Panasonic style `.mod` (an MPEG-2 program stream), and a file that only has the name of
/// one: not a video at all, like a tracker module.
const MOD_CLIP: &str = "MOD/MOV001.MOD";
const MOD_NOT_VIDEO: &str = "MOD/tracker.mod";

/// Frame rate of the scene-cut clips.
const SCENES_FPS: u32 = 30;

/// The shots of `scenes.mp4`, in order: a lavfi source (already sized and
/// coloured) and its length in frames. Neighbours differ clearly in layout and
/// colour; several shots move (testsrc2, mandelbrot zoom, cellauto, life, the
/// fast gradient) so encoders put extra keyframes inside them, and the last shot
/// is a long, slowly turning gradient with a sliding box that spans several
/// periodic keyframes. Neither of those may be reported as a cut.
const SCENE_SHOTS: [(&str, u32); 9] = [
    ("testsrc2=s=1920x1080:r=30", 180),
    ("smptehdbars=s=1920x1080:r=30", 150),
    ("mandelbrot=s=640x360:r=30", 210),
    (
        "cellauto=s=480x270:r=30:rule=110:random_fill_ratio=0.5:random_seed=11:scroll=1",
        120,
    ),
    (
        "life=s=480x270:r=30:mold=10:ratio=0.2:seed=5:life_color=#40ff40:death_color=#802020:mold_color=#202080",
        150,
    ),
    ("color=c=0xc04020:s=1920x1080:r=30", 90),
    ("rgbtestsrc=s=1920x1080:r=30", 150),
    (
        "gradients=s=1920x1080:r=30:c0=0xffd000:c1=0x00a0ff:speed=0.05:seed=7",
        150,
    ),
    (
        "gradients=s=1920x1080:r=30:c0=0x303030:c1=0xf0e0c0:c2=0x8040a0:n=3:speed=0.003:seed=3[bg];\
         color=c=white:s=240x240:r=30[box];\
         [bg][box]overlay=x='200+t*40':y=420",
        600,
    ),
];

const CHAPTERS: &str = "\
;FFMETADATA1
title=vuna test clip
[CHAPTER]
TIMEBASE=1/1000
START=0
END=20000
title=Opening
[CHAPTER]
TIMEBASE=1/1000
START=20000
END=45000
title=Middle part
[CHAPTER]
TIMEBASE=1/1000
START=45000
END=60000
title=Ending
";

const SUBTITLES: &str = "\
1
00:00:01,000 --> 00:00:05,000
字幕テスト：こんにちは

2
00:00:10,000 --> 00:00:15,000
Subtitle test: hello
";

/// Sets a file's modification time (seconds since the Unix epoch); a failure is not an error
/// (the copy just keeps its time).
fn set_modified_secs(path: &Path, secs: u64) {
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
    if let Ok(file) = fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(time);
    }
}

pub fn dir() -> PathBuf {
    util::repo_root().join("testdata")
}

/// Every file this task produces.
pub fn expected_files() -> Vec<PathBuf> {
    let dir = dir();
    let dup = dir.join(DUP_DIR);
    vec![
        dir.join(CLIP_4K),
        dir.join(CLIP_4K_SRT),
        dir.join(CLIP_1080P),
        dup.join(DUP_COPY),
        dup.join(DUP_DOWNLOADED_TWICE),
        dup.join(DUP_REENCODED),
        dir.join(HEVC_10BIT),
        dir.join(AUDIO_ONLY),
        dir.join(SCENES),
        dir.join(SCENES_LONG_GOP),
        dir.join(SCENES_TRUTH),
        dir.join(fades::FADES),
        dir.join(fades::FADES_LONG_GOP),
        dir.join(fades::FADES_TRUTH),
        dir.join(fades::FADES_LONG),
        dir.join(fades::FADES_LONG_TRUTH),
        dir.join(rooms::ROOMS),
        dir.join(rooms::ROOMS_TRUTH),
        dir.join(soft::SOFT),
        dir.join(soft::SOFT_TRUTH),
    ]
    .into_iter()
    .chain(camcorder_files())
    .chain(rotated::files())
    .collect()
}

/// The camcorder clips of [`CAMCORDER_DIR`].
pub fn camcorder_files() -> Vec<PathBuf> {
    let dir = dir().join(CAMCORDER_DIR);
    [
        AVCHD_CLIP,
        HDV_CLIP,
        DV_CLIP,
        XAVC_CLIP,
        MOD_CLIP,
        MOD_NOT_VIDEO,
    ]
    .iter()
    .map(|name| dir.join(name))
    .collect()
}

pub fn ffmpeg_install_hint() -> &'static str {
    match TargetOs::host() {
        TargetOs::Windows => "install it with `winget install Gyan.FFmpeg` and reopen the terminal",
        TargetOs::MacOs => "install it with `brew install ffmpeg`",
        TargetOs::Linux | TargetOs::Other => {
            "install it with `sudo apt install ffmpeg`, `sudo dnf install ffmpeg` or `sudo pacman -S ffmpeg`"
        }
    }
}

fn generator(force: bool) -> Result<Generator> {
    let Some(ffmpeg) = util::which("ffmpeg") else {
        bail!("ffmpeg was not found on PATH; {}", ffmpeg_install_hint());
    };
    let caps = Capabilities::probe(&ffmpeg);
    if !caps.libx264 {
        bail!("this ffmpeg build has no libx264 encoder; install a full ffmpeg build");
    }
    if !caps.drawtext.get() {
        println!("warning: ffmpeg has no drawtext filter; videos will have no burned-in timecode");
    }
    Ok(Generator {
        ffmpeg,
        caps,
        force,
        report: Vec::new(),
    })
}

/// `cargo xtask testdata-dupes`: only the folder tree for the duplicate finder.
pub fn run_dupes(force: bool) -> Result<()> {
    let mut generator = generator(force)?;
    generator.dupes_tree(&dir().join(DUPES_DIR))?;
    generator.print_summary();
    Ok(())
}

pub fn run(force: bool) -> Result<()> {
    let mut generator = generator(force)?;
    let dir = dir();
    fs::create_dir_all(dir.join(DUP_DIR))
        .with_context(|| format!("failed to create {}", dir.display()))?;

    generator.step(&dir.join(CLIP_4K), |g, out| g.clip_4k(out))?;
    generator.step(&dir.join(CLIP_4K_SRT), |_, out| {
        fs::write(out, SUBTITLES).context("failed to write subtitles")?;
        Ok(Outcome::Created)
    })?;
    let source = dir.join(CLIP_1080P);
    let source_fresh = generator.step(&source, |g, out| g.clip_1080p(out))?;
    for name in [DUP_COPY, DUP_DOWNLOADED_TWICE] {
        generator.copy_step(&source, &dir.join(DUP_DIR).join(name))?;
    }
    let reencoded = dir.join(DUP_DIR).join(DUP_REENCODED);
    if source_fresh && reencoded.exists() {
        // Keep the near-duplicate in sync with the freshly made source.
        fs::remove_file(&reencoded)?;
    }
    generator.step(&reencoded, |g, out| g.reencoded(&source, out))?;
    generator.step(&dir.join(HEVC_10BIT), |g, out| g.hevc_10bit(out))?;
    generator.step(&dir.join(AUDIO_ONLY), |g, out| g.audio_only(out))?;
    // Default x264 settings: keyframes land on scene cuts (and every 250 frames).
    generator.step(&dir.join(SCENES), |g, out| g.scenes(&[], out))?;
    // One keyframe every 20 s and none at cuts, as some hardware encoders do.
    generator.step(&dir.join(SCENES_LONG_GOP), |g, out| {
        g.scenes(&["-g", "600", "-sc_threshold", "0"], out)
    })?;
    generator.step(&dir.join(SCENES_TRUTH), |_, out| {
        fs::write(out, scene_truth()).context("failed to write scene cut times")?;
        Ok(Outcome::Created)
    })?;

    generator.rooms_files(&dir)?;
    generator.fades_files(&dir)?;
    generator.soft_files(&dir)?;

    generator.dupes_tree(&dir.join(DUPES_DIR))?;
    generator.camcorder_tree(&dir.join(CAMCORDER_DIR))?;
    generator.rotated_files(&dir.join(rotated::DIR))?;

    generator.print_summary();
    crate::audio_data::run(force)
}

struct Capabilities {
    /// Cleared after the first drawtext failure so later files skip it.
    drawtext: Cell<bool>,
    libx264: bool,
    libx265: bool,
    /// libx264 can encode High 4:2:2 10-bit (XAVC S style).
    x264_high422: bool,
}

impl Capabilities {
    fn probe(ffmpeg: &Path) -> Self {
        let filters = util::output(ffmpeg, &["-hide_banner", "-filters"]).unwrap_or_default();
        let encoders = util::output(ffmpeg, &["-hide_banner", "-encoders"]).unwrap_or_default();
        let has = |list: &str, name: &str| {
            list.lines()
                .any(|line| line.split_whitespace().nth(1) == Some(name))
        };
        Self {
            drawtext: Cell::new(has(&filters, "drawtext")),
            libx264: has(&encoders, "libx264"),
            libx265: has(&encoders, "libx265"),
            x264_high422: util::output(ffmpeg, &["-hide_banner", "-h", "encoder=libx264"])
                .is_some_and(|help| help.contains("yuv422p10le")),
        }
    }
}

enum Outcome {
    Created,
    CreatedWithoutTimecode,
    Skipped,
    NotCreated(&'static str),
}

struct Generator {
    ffmpeg: PathBuf,
    caps: Capabilities,
    force: bool,
    report: Vec<(PathBuf, Outcome)>,
}

impl Generator {
    /// Produces `target` unless it already exists (or `--force`). Returns
    /// whether the file was (re)created.
    fn step(
        &mut self,
        target: &Path,
        make: impl FnOnce(&Self, &Path) -> Result<Outcome>,
    ) -> Result<bool> {
        if target.exists() && !self.force {
            self.report.push((target.to_path_buf(), Outcome::Skipped));
            return Ok(false);
        }
        self.produce(target, make)
    }

    /// Byte-identical copy of `source`. Recopied whenever it differs.
    fn copy_step(&mut self, source: &Path, target: &Path) -> Result<()> {
        if !self.force && files_identical(source, target)? {
            self.report.push((target.to_path_buf(), Outcome::Skipped));
            return Ok(());
        }
        self.produce(target, |_, out| {
            fs::copy(source, out)
                .with_context(|| format!("failed to copy {}", source.display()))?;
            Ok(Outcome::Created)
        })?;
        Ok(())
    }

    /// Writes through a temporary file so an interrupted run never leaves a
    /// truncated file that later runs would skip.
    fn produce(
        &mut self,
        target: &Path,
        make: impl FnOnce(&Self, &Path) -> Result<Outcome>,
    ) -> Result<bool> {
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
        let created = !matches!(outcome, Outcome::NotCreated(_));
        if created {
            fs::rename(&part, target)
                .with_context(|| format!("failed to move {} into place", target.display()))?;
        }
        self.report.push((target.to_path_buf(), outcome));
        Ok(created)
    }

    fn ffmpeg(&self) -> Command {
        let mut cmd = Command::new(&self.ffmpeg);
        cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
        cmd
    }

    /// Runs an ffmpeg command built with a burned-in timecode filter, and
    /// retries without it if drawtext fails (usually a missing font).
    fn with_timecode(
        &self,
        height: u32,
        build: impl Fn(Option<&str>) -> Command,
    ) -> Result<Outcome> {
        if self.caps.drawtext.get() {
            let filter = timecode_filter(height);
            if util::run(&mut build(Some(&filter))).is_ok() {
                return Ok(Outcome::Created);
            }
            println!("warning: drawtext failed (no usable font?); continuing without timecode");
            self.caps.drawtext.set(false);
        }
        util::run(&mut build(None))?;
        Ok(Outcome::CreatedWithoutTimecode)
    }

    fn clip_4k(&self, out: &Path) -> Result<Outcome> {
        println!("  (60 s of 4K video; this can take a minute)");
        let chapters =
            std::env::temp_dir().join(format!("vuna-chapters-{}.txt", std::process::id()));
        fs::write(&chapters, CHAPTERS).context("failed to write chapter metadata")?;
        let result = self.with_timecode(2160, |filter| {
            let mut cmd = self.ffmpeg();
            cmd.args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=3840x2160:rate=30:duration=60",
            ])
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=60",
            ])
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=660:sample_rate=48000:duration=60",
            ])
            .arg("-i")
            .arg(&chapters)
            .args(["-map", "0:v", "-map", "1:a", "-map", "2:a"])
            .args(["-map_metadata", "3", "-map_chapters", "3"]);
            if let Some(filter) = filter {
                cmd.args(["-vf", filter]);
            }
            cmd.args(H264)
                .args(["-c:a", "aac", "-b:a", "128k"])
                .args(["-metadata:s:a:0", "language=jpn"])
                .args(["-metadata:s:a:0", "title=Japanese 440Hz"])
                .args(["-metadata:s:a:1", "language=eng"])
                .args(["-metadata:s:a:1", "title=English 660Hz"])
                .args(["-t", "60"])
                .arg(out);
            cmd
        });
        let _ = fs::remove_file(&chapters);
        result
    }

    fn clip_1080p(&self, out: &Path) -> Result<Outcome> {
        self.with_timecode(1080, |filter| {
            let mut cmd = self.ffmpeg();
            cmd.args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1920x1080:rate=30:duration=30",
            ])
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=1000:sample_rate=48000:duration=30",
            ])
            .args(["-map", "0:v", "-map", "1:a"]);
            if let Some(filter) = filter {
                cmd.args(["-vf", filter]);
            }
            cmd.args(H264)
                .args(["-c:a", "aac", "-b:a", "128k"])
                .args(["-movflags", "+faststart", "-t", "30"])
                .arg(out);
            cmd
        })
    }

    fn reencoded(&self, source: &Path, out: &Path) -> Result<Outcome> {
        let mut cmd = self.ffmpeg();
        cmd.arg("-i")
            .arg(source)
            .args(["-vf", "scale=1280:720"])
            .args(H264)
            .args(["-c:a", "aac", "-b:a", "96k"])
            .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }

    fn hevc_10bit(&self, out: &Path) -> Result<Outcome> {
        if !self.caps.libx265 {
            println!("warning: ffmpeg has no libx265 encoder; skipping {HEVC_10BIT}");
            return Ok(Outcome::NotCreated("no libx265"));
        }
        self.with_timecode(1080, |filter| {
            let mut cmd = self.ffmpeg();
            cmd.args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1920x1080:rate=30:duration=10",
            ]);
            if let Some(filter) = filter {
                cmd.args(["-vf", filter]);
            }
            cmd.args(["-c:v", "libx265", "-preset", "fast", "-crf", "28"])
                .args(["-pix_fmt", "yuv420p10le", "-profile:v", "main10"])
                .args(["-x265-params", "log-level=error"])
                .args(["-t", "10"])
                .arg(out);
            cmd
        })
    }

    fn audio_only(&self, out: &Path) -> Result<Outcome> {
        let mut cmd = self.ffmpeg();
        cmd.args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=10",
        ])
        .args(["-c:a", "flac"])
        .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }

    /// The shots of [`SCENE_SHOTS`] joined with hard cuts; `x264_args` are
    /// added to plain libx264 defaults.
    fn scenes(&self, x264_args: &[&str], out: &Path) -> Result<Outcome> {
        let mut graph = String::new();
        let mut labels = String::new();
        for (i, (source, frames)) in SCENE_SHOTS.iter().enumerate() {
            graph.push_str(&format!(
                "{source},trim=end_frame={frames},setpts=PTS-STARTPTS,\
                 scale=1920:1080:flags=neighbor,setsar=1,format=yuv420p[s{i}];"
            ));
            labels.push_str(&format!("[s{i}]"));
        }
        graph.push_str(&format!(
            "{labels}concat=n={}:v=1:a=0,fps={SCENES_FPS}[out]",
            SCENE_SHOTS.len()
        ));
        let mut cmd = self.ffmpeg();
        cmd.args(["-filter_complex", &graph, "-map", "[out]"])
            .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
            .args(x264_args)
            .args(["-movflags", "+faststart"])
            .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }

    /// A small library with every kind of pair the duplicate finder has to tell apart. It has no
    /// real content: only files made here.
    ///
    /// ```text
    /// library/Travel/travel.mp4            a 20 s clip, about 6 MB
    /// library/Travel/travel-final.mp4      byte for byte the same, in the same folder
    /// library/Backup/travel copy.mp4       the same, older, and with a hard link next to it
    ///                                      (travel copy (link).mp4): the same file, not a copy
    /// library/Downloads/travel (1).mp4     the same
    /// library/Backup/travel-sneaky.mp4     same size and same 3 MiB sample, one byte different
    /// library/Backup/travel-small.mp4      a re-encode of it: NOT a duplicate
    /// library/Lectures/lecture.mkv         and library/Backup/lecture.mkv (a newer copy)
    /// library/Music/clip-a.mp4             with a hard link and, on Unix, a symlink to it:
    ///                                      one file, not duplicates
    /// library/Tiny/tiny.mp4                and library/Backup/tiny copy.mp4 (a few KB)
    /// ```
    fn dupes_tree(&mut self, root: &Path) -> Result<()> {
        let library = root.join("library");
        for folder in ["Travel", "Backup", "Downloads", "Lectures", "Music", "Tiny"] {
            fs::create_dir_all(library.join(folder))
                .with_context(|| format!("failed to create {}", library.join(folder).display()))?;
        }
        let travel = library.join("Travel/travel.mp4");
        self.step(&travel, |g, out| {
            g.lavfi_clip("testsrc2=s=1280x720:r=30:d=20", &["-b:v", "2500k"], out)
        })?;
        for name in [
            "Travel/travel-final.mp4",
            "Backup/travel copy.mp4",
            "Downloads/travel (1).mp4",
        ] {
            self.copy_step(&travel, &library.join(name))?;
        }
        // Copies from other times: the copy in Backup is the oldest.
        set_modified_secs(&library.join("Backup/travel copy.mp4"), 1_600_000_000);
        set_modified_secs(&library.join("Downloads/travel (1).mp4"), 1_700_000_000);
        // One of the copies has a second name (a hard link): it counts as one file.
        let backup = library.join("Backup/travel copy.mp4");
        let backup_link = library.join("Backup/travel copy (link).mp4");
        if !backup_link.exists() {
            fs::hard_link(&backup, &backup_link).context("failed to make a hard link")?;
        }
        let sneaky = library.join("Backup/travel-sneaky.mp4");
        self.step(&sneaky, |_, out| {
            let mut bytes = fs::read(&travel).context("failed to read the travel clip")?;
            // 1.5 MiB in: outside the head, middle and tail that the v1 fingerprint samples.
            let at = 1024 * 1024 + 512 * 1024;
            if bytes.len() <= at {
                bail!("the travel clip is too small for the sneaky copy");
            }
            bytes[at] ^= 0xff;
            fs::write(out, bytes).context("failed to write the sneaky copy")?;
            Ok(Outcome::Created)
        })?;
        self.step(&library.join("Backup/travel-small.mp4"), |g, out| {
            g.reencoded_from(&travel, out)
        })?;

        let lecture = library.join("Lectures/lecture.mkv");
        self.step(&lecture, |g, out| {
            g.lavfi_clip("testsrc2=s=640x360:r=25:d=12", &["-b:v", "600k"], out)
        })?;
        self.copy_step(&lecture, &library.join("Backup/lecture.mkv"))?;
        set_modified_secs(&library.join("Backup/lecture.mkv"), 1_800_000_000);

        let clip_a = library.join("Music/clip-a.mp4");
        self.step(&clip_a, |g, out| {
            g.lavfi_clip("smptehdbars=s=640x360:r=25:d=8", &["-b:v", "400k"], out)
        })?;
        let hard = library.join("Music/clip-a-hardlink.mp4");
        if !hard.exists() {
            fs::hard_link(&clip_a, &hard).context("failed to make a hard link")?;
        }
        #[cfg(unix)]
        {
            let soft = library.join("Music/clip-a-symlink.mp4");
            if !soft.exists() {
                std::os::unix::fs::symlink(&clip_a, &soft).context("failed to make a symlink")?;
            }
        }

        let tiny = library.join("Tiny/tiny.mp4");
        self.step(&tiny, |g, out| {
            g.lavfi_clip("color=c=blue:s=160x90:r=10:d=2", &["-crf", "40"], out)
        })?;
        self.copy_step(&tiny, &library.join("Backup/tiny copy.mp4"))?;
        Ok(())
    }

    /// A short H.264 clip from a lavfi source, with `rate` arguments (bit rate or quality).
    fn lavfi_clip(&self, source: &str, rate: &[&str], out: &Path) -> Result<Outcome> {
        let mut cmd = self.ffmpeg();
        cmd.args(["-f", "lavfi", "-i", source])
            .args([
                "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p",
            ])
            .args(rate)
            .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }

    fn reencoded_from(&self, source: &Path, out: &Path) -> Result<Outcome> {
        let mut cmd = self.ffmpeg();
        cmd.arg("-i")
            .arg(source)
            .args(["-vf", "scale=854:480"])
            .args(["-c:v", "libx264", "-preset", "veryfast", "-b:v", "500k"])
            .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }

    /// Small camcorder-like clips (D-080). Interlaced ones are woven from 59.94 moving pictures per
    /// second (two moments in every frame) and flagged interlaced in the stream, as a camcorder
    /// does, so a frame shown without deinterlacing has combing at the edges of the sweeping box.
    /// Bit rates are well under a camcorder's to keep the files small.
    fn camcorder_tree(&mut self, root: &Path) -> Result<()> {
        for folder in ["PRIVATE/AVCHD/BDMV/STREAM", "MOD"] {
            fs::create_dir_all(root.join(folder))
                .with_context(|| format!("failed to create {}", root.join(folder).display()))?;
        }
        // AVCHD: 1440x1080 interlaced (top field first) H.264, AC-3, in MPEG-TS.
        self.step(&root.join(AVCHD_CLIP), |g, out| {
            g.camcorder_clip(
                5.0,
                &camcorder_picture(1440, 1080, 5.0, 500, "4/3", "yuv420p"),
                Some("interlace=scan=tff"),
                &[
                    "-c:v",
                    "libx264",
                    "-preset",
                    "veryfast",
                    "-b:v",
                    "3M",
                    "-flags",
                    "+ildct+ilme",
                    "-x264-params",
                    "tff=1",
                    "-c:a",
                    "ac3",
                    "-b:a",
                    "192k",
                    "-f",
                    "mpegts",
                ],
                out,
            )
        })?;
        // HDV: 1440x1080 interlaced (top field first) MPEG-2, MP2, in MPEG-TS.
        self.step(&root.join(HDV_CLIP), |g, out| {
            g.camcorder_clip(
                5.0,
                &camcorder_picture(1440, 1080, 5.0, 500, "4/3", "yuv420p"),
                Some("interlace=scan=tff"),
                &[
                    "-c:v",
                    "mpeg2video",
                    "-b:v",
                    "6M",
                    "-maxrate",
                    "6M",
                    "-bufsize",
                    "2M",
                    "-flags",
                    "+ildct+ilme",
                    "-top",
                    "1",
                    "-c:a",
                    "mp2",
                    "-b:a",
                    "192k",
                    "-f",
                    "mpegts",
                ],
                out,
            )
        })?;
        // DV: 720x480 NTSC, bottom field first, 16-bit PCM. A fixed 25 Mbit/s, so only 1 s.
        self.step(&root.join(DV_CLIP), |g, out| {
            g.camcorder_clip(
                1.0,
                &camcorder_picture(720, 480, 1.0, 250, "8/9", "yuv411p"),
                Some("interlace=scan=bff"),
                &["-c:v", "dvvideo", "-c:a", "pcm_s16le", "-f", "dv"],
                out,
            )
        })?;
        // XAVC S: progressive 1080p, H.264 High 4:2:2 10-bit (High 10 when this libx264 was built
        // without 4:2:2), AAC, in MP4. The progressive control for the interlaced clips.
        self.step(&root.join(XAVC_CLIP), |g, out| {
            let (format, profile) = if g.caps.x264_high422 {
                ("yuv422p10le", "high422")
            } else {
                ("yuv420p10le", "high10")
            };
            g.camcorder_clip(
                5.0,
                &camcorder_picture(1920, 1080, 5.0, 500, "1/1", format),
                None,
                &[
                    "-c:v",
                    "libx264",
                    "-preset",
                    "veryfast",
                    "-b:v",
                    "6M",
                    "-profile:v",
                    profile,
                    "-c:a",
                    "aac",
                    "-b:a",
                    "128k",
                    "-f",
                    "mp4",
                ],
                out,
            )
        })?;
        // JVC and Panasonic `.mod`: 720x480 interlaced MPEG-2 in an MPEG-2 program stream.
        self.step(&root.join(MOD_CLIP), |g, out| {
            g.camcorder_clip(
                3.0,
                &camcorder_picture(720, 480, 3.0, 250, "8/9", "yuv420p"),
                Some("interlace=scan=bff"),
                &[
                    "-c:v",
                    "mpeg2video",
                    "-b:v",
                    "3M",
                    "-flags",
                    "+ildct+ilme",
                    "-c:a",
                    "mp2",
                    "-b:a",
                    "192k",
                    "-f",
                    "vob",
                ],
                out,
            )
        })?;
        self.step(&root.join(MOD_NOT_VIDEO), |_, out| {
            let mut bytes = b"vuna test tune".to_vec();
            bytes.resize(1084, 0);
            bytes[1080..1084].copy_from_slice(b"M.K.");
            fs::write(out, bytes).context("failed to write the tracker-like file")?;
            Ok(Outcome::Created)
        })?;
        Ok(())
    }

    /// One clip from `picture` (59.94 fps), optionally through `interlace` (which halves the rate
    /// to 29.97 fps and weaves two moments into each frame), with a stereo sine sound.
    fn camcorder_clip(
        &self,
        seconds: f64,
        picture: &str,
        interlace: Option<&str>,
        codec: &[&str],
        out: &Path,
    ) -> Result<Outcome> {
        let graph = match interlace {
            Some(filter) => format!("{picture},{filter}[v]"),
            None => format!("{picture}[v]"),
        };
        let mut cmd = self.ffmpeg();
        cmd.args(["-f", "lavfi", "-i"])
            .arg(format!(
                "sine=frequency=440:sample_rate=48000:duration={seconds}"
            ))
            .args(["-filter_complex", &graph, "-map", "[v]", "-map", "0:a"])
            .args(["-ac", "2"])
            .args(codec)
            .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }

    fn print_summary(&self) {
        let rows: Vec<(String, String, &str)> = self
            .report
            .iter()
            .map(|(path, outcome)| {
                let size = fs::metadata(path)
                    .map(|m| util::human_size(m.len()))
                    .unwrap_or_else(|_| "-".to_owned());
                let status = match outcome {
                    Outcome::Created => "created",
                    Outcome::CreatedWithoutTimecode => "created (no timecode)",
                    Outcome::Skipped => "exists",
                    Outcome::NotCreated(reason) => reason,
                };
                (util::display_rel(path), size, status)
            })
            .collect();
        let name_width = rows.iter().map(|r| r.0.len()).max().unwrap_or(0).max(4);
        let size_width = rows.iter().map(|r| r.1.len()).max().unwrap_or(0).max(4);
        println!();
        println!("{:<name_width$}  {:>size_width$}  Status", "File", "Size");
        for (name, size, status) in rows {
            println!("{name:<name_width$}  {size:>size_width$}  {status}");
        }
    }
}

/// The moving picture behind the camcorder clips, a filter graph that ends in a video of the
/// given pixel `format`: test pattern detail plus a tall white box sweeping sideways at `speed`
/// pixels per second, which shows combing when two moments are woven into one frame.
fn camcorder_picture(
    width: u32,
    height: u32,
    seconds: f64,
    speed: u32,
    sar: &str,
    format: &str,
) -> String {
    let (box_w, box_h) = (width / 9, height * 2 / 5);
    format!(
        "testsrc2=s={width}x{height}:r=60000/1001:d={seconds}[bg];\
         color=c=white:s={box_w}x{box_h}:r=60000/1001:d={seconds}[bx];\
         [bg][bx]overlay=x='mod(t*{speed},{})':y={},setsar={sar},format={format}",
        width - box_w,
        height * 3 / 10
    )
}

const H264: [&str; 10] = [
    "-c:v", "libx264", "-preset", "veryfast", "-crf", "23", "-pix_fmt", "yuv420p", "-g", "60",
];

/// The true cut times of `scenes.mp4`: one line per cut, in seconds.
fn scene_truth() -> String {
    let mut text =
        String::from("# Scene cut times of scenes.mp4 and scenes-longgop.mp4 (seconds)\n");
    let mut frame = 0;
    for (_, frames) in &SCENE_SHOTS[..SCENE_SHOTS.len() - 1] {
        frame += frames;
        text.push_str(&format!(
            "{:.3}\n",
            f64::from(frame) / f64::from(SCENES_FPS)
        ));
    }
    text
}

/// Large `hh:mm:ss.mmm` timecode near the bottom of the frame.
fn timecode_filter(height: u32) -> String {
    let font_size = height / 8;
    let margin = height / 20;
    let border = height / 100;
    format!(
        "drawtext=text='%{{pts\\:hms}}':fontsize={font_size}:fontcolor=white\
         :box=1:boxcolor=black@0.6:boxborderw={border}\
         :x=(w-text_w)/2:y=h-text_h-{margin}"
    )
}

/// `dir/name.ext` -> `dir/name.part.ext`, keeping the extension so ffmpeg
/// still picks the right container.
fn part_path(target: &Path) -> PathBuf {
    let stem = target.file_stem().unwrap_or_default().to_string_lossy();
    let name = match target.extension() {
        Some(ext) => format!("{stem}.part.{}", ext.to_string_lossy()),
        None => format!("{stem}.part"),
    };
    target.with_file_name(name)
}

fn files_identical(a: &Path, b: &Path) -> Result<bool> {
    let (Ok(meta_a), Ok(meta_b)) = (fs::metadata(a), fs::metadata(b)) else {
        return Ok(false);
    };
    if meta_a.len() != meta_b.len() {
        return Ok(false);
    }
    let mut reader_a = BufReader::new(File::open(a)?);
    let mut reader_b = BufReader::new(File::open(b)?);
    let mut buf_a = vec![0u8; 1 << 16];
    let mut buf_b = vec![0u8; 1 << 16];
    loop {
        let n = reader_a.read(&mut buf_a)?;
        if n == 0 {
            return Ok(true);
        }
        reader_b.read_exact(&mut buf_b[..n])?;
        if buf_a[..n] != buf_b[..n] {
            return Ok(false);
        }
    }
}

/// The folder tree for hiding folders without videos and joining chains (D-081), under
/// `testdata/`.
const COMPACT_DIR: &str = "compact";

/// `cargo xtask testdata-compact`: only the folder tree for compact folders.
pub fn run_compact(force: bool) -> Result<()> {
    let mut generator = generator(force)?;
    generator.compact_tree(&dir().join(COMPACT_DIR))?;
    generator.print_summary();
    Ok(())
}

impl Generator {
    /// A camcorder card and other shapes, small clips only.
    ///
    /// ```text
    /// card/PRIVATE/AVCHD/BDMV/STREAM/00001.MTS, 00002.MTS   the only videos of the AVCHD part
    /// card/PRIVATE/AVCHD/BDMV/{CLIPINF,PLAYLIST,BACKUP,AVCHDTN}/  placeholder files, no video
    /// card/DCIM/100MSDCF/                two clips and a photo
    /// empty/                             nothing at all
    /// texts-only/notes/a.txt             no video anywhere
    /// chain/l1/l2/l3/l4/l5/l6/end.mp4    six single-child levels ending in one video
    /// mixed/{first,second}/              two branches with a clip each
    /// ```
    fn compact_tree(&mut self, root: &Path) -> Result<()> {
        let make_dir = |p: &Path| {
            fs::create_dir_all(p).with_context(|| format!("failed to create {}", p.display()))
        };
        let clip = root.join("card/DCIM/100MSDCF/clip-a.mp4");
        make_dir(clip.parent().unwrap())?;
        self.step(&clip, |g, out| {
            g.lavfi_clip("testsrc2=s=640x360:r=25:d=4", &["-b:v", "300k"], out)
        })?;
        let stream = root.join("card/PRIVATE/AVCHD/BDMV/STREAM");
        make_dir(&stream)?;
        // The camcorder's transport streams: real ones, since vuna reads the first bytes of a
        // `.MTS` (TypeScript has the name too).
        for name in ["00001.MTS", "00002.MTS"] {
            self.step(&stream.join(name), |g, out| {
                g.lavfi_clip(
                    "testsrc2=s=640x360:r=25:d=4",
                    &["-b:v", "300k", "-f", "mpegts"],
                    out,
                )
            })?;
        }
        self.copy_step(&clip, &root.join("card/DCIM/100MSDCF/clip-b.mp4"))?;
        for (folder, file) in [
            ("CLIPINF", "00001.CPI"),
            ("PLAYLIST", "00000.MPL"),
            ("BACKUP", "INDEX.BDM"),
            ("AVCHDTN", "THUMB.TDT"),
        ] {
            let d = root.join("card/PRIVATE/AVCHD/BDMV").join(folder);
            make_dir(&d)?;
            self.step(&d.join(file), |_, out| {
                fs::write(out, b"").context("failed to write a placeholder")?;
                Ok(Outcome::Created)
            })?;
        }
        self.step(&root.join("card/DCIM/100MSDCF/DSC00001.JPG"), |_, out| {
            fs::write(out, b"not a real photo").context("failed to write the photo")?;
            Ok(Outcome::Created)
        })?;
        make_dir(&root.join("empty"))?;
        let notes = root.join("texts-only/notes/a.txt");
        make_dir(notes.parent().unwrap())?;
        self.step(&notes, |_, out| {
            fs::write(out, b"text").context("failed to write the note")?;
            Ok(Outcome::Created)
        })?;
        let chain = root.join("chain/l1/l2/l3/l4/l5/l6");
        make_dir(&chain)?;
        self.copy_step(&clip, &chain.join("end.mp4"))?;
        for branch in ["first", "second"] {
            let d = root.join("mixed").join(branch);
            make_dir(&d)?;
            self.copy_step(&clip, &d.join("clip.mp4"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_path_keeps_extension() {
        let target = Path::new("testdata").join("dup").join("clip-1080p (1).mp4");
        assert_eq!(
            part_path(&target),
            Path::new("testdata")
                .join("dup")
                .join("clip-1080p (1).part.mp4")
        );
    }
}
