//! `cargo xtask testdata-photo-folders`: folders of pictures and videos for trying the photo
//! side of the folder pages, under `testdata/photo-folders/` (git-ignored):
//!
//! - `mixed/`: 10 photos (dates taken that disagree with the file times, one animated GIF, one
//!   PNG) and 3 videos, to try each scope and the date-taken order
//! - `only-photos/`: 3 photos and no video (a folder the videos scope hides)
//! - `only-videos/`: one video
//! - `DCIM/100CANON/`: one photo in a chain of single folders, the way a camera card is laid out
//! - `many/`: `VUNA_MANY` pictures (default 3000), small and each different, for scrolling
//!
//! Pictures come from one ffmpeg run per folder (an image sequence), the EXIF blocks from the
//! same plain writer `testdata-photos` uses. Files that exist are left alone unless `--force`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::util;

use crate::photos::exif_builder::{ExifSpec, insert_exif};

fn root() -> PathBuf {
    util::repo_root().join("testdata").join("photo-folders")
}

fn many_count() -> usize {
    std::env::var("VUNA_MANY")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3000)
}

pub fn run(force: bool) -> Result<()> {
    let Some(ffmpeg) = util::which("ffmpeg") else {
        bail!(
            "ffmpeg was not found on PATH; {}",
            crate::testdata::ffmpeg_install_hint()
        );
    };
    let g = Maker { ffmpeg, force };
    let root = root();
    g.mixed(&root.join("mixed"))?;
    g.only_photos(&root.join("only-photos"))?;
    g.only_video(&root.join("only-videos"))?;
    g.camera_card(&root.join("DCIM").join("100CANON"))?;
    g.many(&root.join("many"), many_count())?;
    println!("photo folders are in {}", util::display_rel(&root));
    Ok(())
}

struct Maker {
    ffmpeg: PathBuf,
    force: bool,
}

impl Maker {
    fn ffmpeg(&self) -> Command {
        let mut cmd = Command::new(&self.ffmpeg);
        cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
        cmd
    }

    fn done(&self, dir: &Path, marker: &str) -> bool {
        !self.force && dir.join(marker).exists()
    }

    /// `count` JPEGs `<prefix>_0001.jpg` and on, each a different frame of ffmpeg's test card.
    fn sequence(&self, dir: &Path, prefix: &str, count: usize, size: &str) -> Result<()> {
        fs::create_dir_all(dir)?;
        let mut cmd = self.ffmpeg();
        cmd.args(["-f", "lavfi", "-i"]);
        cmd.arg(format!("testsrc2=size={size}:rate=1:duration={count}"));
        cmd.args([
            "-frames:v",
            &count.to_string(),
            "-q:v",
            "5",
            "-pix_fmt",
            "yuvj420p",
        ]);
        cmd.args(["-start_number", "1"]);
        cmd.arg(dir.join(format!("{prefix}_%04d.jpg")));
        util::run(&mut cmd)
    }

    fn video(&self, target: &Path, seconds: u32, source: &str) -> Result<()> {
        let mut cmd = self.ffmpeg();
        cmd.args(["-f", "lavfi", "-i"]);
        cmd.arg(format!("{source}=size=640x360:rate=24:duration={seconds}"));
        cmd.args([
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ]);
        cmd.arg(target);
        util::run(&mut cmd)
    }

    fn set_time(&self, path: &Path, secs: u64) -> Result<()> {
        let file = fs::File::options().append(true).open(path)?;
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .with_context(|| format!("failed to set the time of {}", path.display()))
    }

    fn with_exif(&self, path: &Path, taken: &str, model: &str) -> Result<()> {
        let jpeg = fs::read(path)?;
        let spec = ExifSpec {
            orientation: Some(1),
            make: Some("VunaCam".into()),
            model: Some(model.into()),
            date_time_original: Some(taken.into()),
            offset_time_original: Some("+09:00".into()),
            ..ExifSpec::default()
        };
        fs::write(path, insert_exif(&jpeg, &spec))?;
        Ok(())
    }

    fn mixed(&self, dir: &Path) -> Result<()> {
        if self.done(dir, "clip-c.mp4") {
            return Ok(());
        }
        self.sequence(dir, "IMG", 8, "640x480")?;
        // Dates taken, newest last in the name order; the file times run the other way round, so
        // the two orders differ. Two of the eight have no date at all.
        let taken = [
            "2024:03:01 10:00:00",
            "2024:03:02 10:00:00",
            "2024:03:03 10:00:00",
            "2024:03:04 10:00:00",
            "2024:03:05 10:00:00",
            "2024:03:06 10:00:00",
        ];
        for (i, when) in taken.iter().enumerate() {
            let path = dir.join(format!("IMG_{:04}.jpg", i + 1));
            self.with_exif(&path, when, "Synthetic One")?;
        }
        for i in 1..=8usize {
            // 2023-11-14 and a day apart, descending with the number.
            let secs = 1_700_000_000 + (9 - i as u64) * 86_400;
            self.set_time(&dir.join(format!("IMG_{i:04}.jpg")), secs)?;
        }
        // An animated GIF and a PNG, made from the test card.
        let mut cmd = self.ffmpeg();
        cmd.args([
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=5:duration=1",
        ]);
        cmd.arg(dir.join("animated.gif"));
        util::run(&mut cmd)?;
        let mut cmd = self.ffmpeg();
        cmd.args([
            "-f",
            "lavfi",
            "-i",
            "smptebars=size=640x480:rate=1:duration=1",
        ]);
        cmd.args(["-frames:v", "1"]);
        cmd.arg(dir.join("screenshot.png"));
        util::run(&mut cmd)?;
        self.set_time(&dir.join("animated.gif"), 1_700_100_000)?;
        self.set_time(&dir.join("screenshot.png"), 1_700_200_000)?;
        // Three videos with file times in between the photos'.
        for (name, secs, source) in [
            ("clip-a.mp4", 1_700_050_000u64, "testsrc2"),
            ("clip-b.mp4", 1_700_150_000, "smptebars"),
            ("clip-c.mp4", 1_700_300_000, "testsrc"),
        ] {
            self.video(&dir.join(name), 3, source)?;
            self.set_time(&dir.join(name), secs)?;
        }
        Ok(())
    }

    fn only_photos(&self, dir: &Path) -> Result<()> {
        if self.done(dir, "SHOT_0003.jpg") {
            return Ok(());
        }
        self.sequence(dir, "SHOT", 3, "800x450")
    }

    fn only_video(&self, dir: &Path) -> Result<()> {
        if self.done(dir, "only.mp4") {
            return Ok(());
        }
        fs::create_dir_all(dir)?;
        self.video(&dir.join("only.mp4"), 3, "testsrc2")
    }

    fn camera_card(&self, dir: &Path) -> Result<()> {
        if self.done(dir, "IMG_0001.JPG") {
            return Ok(());
        }
        self.sequence(dir, "IMG", 1, "640x480")?;
        fs::rename(dir.join("IMG_0001.jpg"), dir.join("IMG_0001.JPG"))?;
        Ok(())
    }

    fn many(&self, dir: &Path, count: usize) -> Result<()> {
        let last = format!("P_{count:04}.jpg");
        if self.done(dir, &last) {
            return Ok(());
        }
        self.sequence(dir, "P", count, "320x240")?;
        // A date taken for every tenth one, so the order by date has something to show; the
        // rest go by the file time, which is the order of the names.
        for i in (1..=count).step_by(10) {
            let path = dir.join(format!("P_{i:04}.jpg"));
            self.with_exif(&path, "2023:06:15 12:00:00", "Synthetic Many")?;
        }
        for i in 1..=count {
            self.set_time(
                &dir.join(format!("P_{i:04}.jpg")),
                1_690_000_000 + i as u64 * 60,
            )?;
        }
        Ok(())
    }
}
