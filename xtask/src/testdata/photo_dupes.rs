//! `cargo xtask testdata-photo-dupes`: a tree of pictures for trying the photo side of the
//! duplicates page, under `testdata/photo-dupes/` (git-ignored). Needs ffmpeg.
//!
//! Five textured scenes (smooth fields with a few hard-edged shapes, like a photograph and unlike
//! the flat quadrants of `testdata-photos`) are saved the ways a copy of a picture gets changed:
//!
//! - `scene 1` has every kind of copy: a byte-identical one, a PNG, a small JPEG, an HEIC (when
//!   this ffmpeg has libx265), a JPEG that is turned by its EXIF tag, and one trimmed by 3 percent
//! - `scene 2` has a second shot of the same view, moved and zoomed (a burst frame): it is a
//!   different picture and must stay apart, unless the page is set to loose
//! - `scene 3` has a WebP copy (when this ffmpeg has libwebp), `scene 4` a brightened and
//!   contrasted edit, `scene 5` nothing
//! - `flat/` has pictures of one colour, which have no structure to compare and must never be
//!   joined to each other
//!
//! The folders are `camera/`, `phone/`, `downloads/`, `backup/` and `flat/`; point the app at
//! `testdata/photo-dupes/` (add it to the sidebar) and open the duplicates page.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::photos::exif_builder::{ExifSpec, insert_exif};
use crate::photos::heif_builder::{build, hevc_picture};
use crate::util;

const W: u32 = 1200;
const H: u32 = 800;

fn root() -> PathBuf {
    util::repo_root().join("testdata").join("photo-dupes")
}

pub fn run(force: bool) -> Result<()> {
    let Some(ffmpeg) = util::which("ffmpeg") else {
        bail!(
            "ffmpeg was not found on PATH; {}",
            crate::testdata::ffmpeg_install_hint()
        );
    };
    let root = root();
    if root.join("camera").join("IMG_0001.jpg").exists() && !force {
        println!(
            "photo duplicates already in {} (use --force to make them again)",
            util::display_rel(&root)
        );
        return Ok(());
    }
    if root.exists() {
        fs::remove_dir_all(&root).with_context(|| format!("failed to clear {}", root.display()))?;
    }
    for sub in ["camera", "phone", "downloads", "backup", "flat", ".scratch"] {
        fs::create_dir_all(root.join(sub))?;
    }
    let m = Maker {
        ffmpeg,
        scratch: root.join(".scratch"),
    };
    let mut notes: Vec<String> = Vec::new();

    // Scene 1: every kind of copy.
    let s1 = m.scene(1)?;
    m.jpeg(&s1, "", &root.join("camera/IMG_0001.jpg"), 3)?;
    fs::copy(
        root.join("camera/IMG_0001.jpg"),
        root.join("backup/IMG_0001.jpg"),
    )?;
    m.png(&s1, "", &root.join("downloads/IMG_0001.png"))?;
    m.jpeg(
        &s1,
        "scale=480:320",
        &root.join("downloads/IMG_0001_small.jpg"),
        5,
    )?;
    m.jpeg(
        &s1,
        "crop=iw*0.94:ih*0.94,scale=1128:752",
        &root.join("downloads/IMG_0001_trim.jpg"),
        4,
    )?;
    m.turned_jpeg(&s1, &root.join("phone/IMG_0001_turned.jpg"))?;
    match m.heic(&s1, &root.join("phone/IMG_0001.heic")) {
        Ok(()) => {}
        Err(e) => notes.push(format!("no HEIC copy ({e})")),
    }

    // Scene 2: a different shot of the same view.
    let s2 = m.scene(2)?;
    m.jpeg(&s2, "", &root.join("camera/IMG_0002.jpg"), 3)?;
    m.jpeg(
        &s2,
        "crop=iw*0.82:ih*0.82:iw*0.14:ih*0.06,scale=1200:800",
        &root.join("camera/IMG_0002_next.jpg"),
        3,
    )?;

    // Scene 3: a WebP copy.
    let s3 = m.scene(3)?;
    m.jpeg(&s3, "", &root.join("camera/IMG_0003.jpg"), 3)?;
    if let Err(e) = m.webp(&s3, &root.join("phone/IMG_0003.webp")) {
        notes.push(format!("no WebP copy ({e})"));
    }

    // Scene 4: an edit of the same picture.
    let s4 = m.scene(4)?;
    m.jpeg(&s4, "", &root.join("camera/IMG_0004.jpg"), 3)?;
    m.jpeg(
        &s4,
        "eq=brightness=0.06:contrast=1.12:saturation=1.15",
        &root.join("downloads/IMG_0004_edit.jpg"),
        4,
    )?;

    // Scene 5: alone.
    let s5 = m.scene(5)?;
    m.jpeg(&s5, "", &root.join("camera/IMG_0005.jpg"), 3)?;

    // Pictures of one colour: nothing to compare, never grouped by look.
    m.flat("white", W, H, &root.join("flat/white_a.png"))?;
    m.flat("white", W - 200, H - 200, &root.join("flat/white_b.png"))?;
    m.flat("0x303030", W, H, &root.join("flat/dark.png"))?;

    // Older originals, newer copies: the keeper is the oldest of equals.
    let day = 86_400;
    for (rel, age) in [
        ("camera/IMG_0001.jpg", 400),
        ("backup/IMG_0001.jpg", 100),
        ("downloads/IMG_0001.png", 90),
        ("phone/IMG_0001.heic", 80),
    ] {
        let p = root.join(rel);
        if p.exists() {
            set_time(&p, 1_780_000_000 - age * day)?;
        }
    }
    let _ = fs::remove_dir_all(root.join(".scratch"));
    println!("photo duplicates are in {}", util::display_rel(&root));
    for n in notes {
        println!("note: {n}");
    }
    Ok(())
}

struct Maker {
    ffmpeg: PathBuf,
    scratch: PathBuf,
}

impl Maker {
    fn cmd(&self) -> Command {
        let mut cmd = Command::new(&self.ffmpeg);
        cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
        cmd
    }

    /// Scene `n` as a lossless PNG in the scratch folder.
    fn scene(&self, n: u32) -> Result<PathBuf> {
        let mut seed = u64::from(n) * 7919 + 13;
        let mut rnd = |lo: u32, hi: u32| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            lo + ((seed >> 33) as u32) % (hi - lo)
        };
        let mut channel = |base: u32| {
            format!(
                "clip({base}+62*sin(X/{}+Y/{}+{})+48*sin(X/{}-Y/{}+{})+26*sin(X/{})*cos(Y/{}),0,255)",
                rnd(60, 260),
                rnd(60, 260),
                rnd(0, 6),
                rnd(25, 120),
                rnd(25, 120),
                rnd(0, 6),
                rnd(8, 40),
                rnd(8, 40)
            )
        };
        let (r, g, b) = (channel(120), channel(110), channel(100));
        let mut boxes = String::new();
        for _ in 0..5 {
            let (w, h) = (rnd(120, 360), rnd(100, 300));
            let (x, y) = (rnd(0, W - w), rnd(0, H - h));
            let colour = format!("0x{:06x}", rnd(0, 0xFF_FFFF));
            boxes.push_str(&format!(
                ",drawbox=x={x}:y={y}:w={w}:h={h}:color={colour}@1:t=fill"
            ));
        }
        let out = self.scratch.join(format!("scene{n}.png"));
        let mut cmd = self.cmd();
        cmd.args(["-f", "lavfi", "-i"]);
        cmd.arg(format!(
            "color=c=black:s={W}x{H},format=rgb24,geq=r='{r}':g='{g}':b='{b}'{boxes},format=rgb24"
        ));
        cmd.args(["-frames:v", "1"]);
        cmd.arg(&out);
        util::run(&mut cmd)?;
        Ok(out)
    }

    fn convert(&self, source: &Path, filter: &str, extra: &[&str], target: &Path) -> Result<()> {
        let mut cmd = self.cmd();
        cmd.arg("-i").arg(source);
        if !filter.is_empty() {
            cmd.args(["-vf", filter]);
        }
        cmd.args(["-frames:v", "1"]);
        cmd.args(extra);
        cmd.arg(target);
        util::run(&mut cmd)
    }

    fn jpeg(&self, source: &Path, filter: &str, target: &Path, quality: u8) -> Result<()> {
        self.convert(
            source,
            filter,
            &["-q:v", &quality.to_string(), "-pix_fmt", "yuvj420p"],
            target,
        )
    }

    fn png(&self, source: &Path, filter: &str, target: &Path) -> Result<()> {
        self.convert(source, filter, &[], target)
    }

    fn webp(&self, source: &Path, target: &Path) -> Result<()> {
        self.convert(source, "", &["-c:v", "libwebp", "-quality", "88"], target)
    }

    /// The picture turned a quarter the wrong way and tagged with the EXIF orientation that turns
    /// it back, the way a phone held sideways saves it.
    fn turned_jpeg(&self, source: &Path, target: &Path) -> Result<()> {
        self.jpeg(source, "transpose=2", target, 3)?;
        let jpeg = fs::read(target)?;
        let spec = ExifSpec {
            orientation: Some(6),
            make: Some("VunaCam".into()),
            model: Some("Synthetic Phone".into()),
            date_time_original: Some("2025:08:03 10:20:30".into()),
            ..ExifSpec::default()
        };
        fs::write(target, insert_exif(&jpeg, &spec))?;
        Ok(())
    }

    /// A single-picture HEIC (one HEVC item, no grid), which is all the viewer and the hash need.
    fn heic(&self, source: &Path, target: &Path) -> Result<()> {
        let stream = self.scratch.join("scratch.h265");
        let mut cmd = self.cmd();
        cmd.arg("-i").arg(source);
        cmd.args([
            "-vf",
            "scale=out_color_matrix=bt601:out_range=full,format=yuv420p",
            "-frames:v",
            "1",
            "-c:v",
            "libx265",
            "-color_range",
            "pc",
            "-x265-params",
            "keyint=1:log-level=error",
            "-f",
            "hevc",
        ]);
        cmd.arg(&stream);
        util::run(&mut cmd)
            .map_err(|e| anyhow::anyhow!("this ffmpeg cannot encode HEVC with libx265: {e}"))?;
        let data = fs::read(&stream)?;
        let _ = fs::remove_file(&stream);
        let items = vec![hevc_picture(1, &data, W, H)];
        fs::write(target, build(&items, 1, &[]))?;
        Ok(())
    }

    fn flat(&self, colour: &str, w: u32, h: u32, target: &Path) -> Result<()> {
        let mut cmd = self.cmd();
        cmd.args(["-f", "lavfi", "-i"]);
        cmd.arg(format!("color=c={colour}:s={w}x{h},format=rgb24"));
        cmd.args(["-frames:v", "1"]);
        cmd.arg(target);
        util::run(&mut cmd)
    }
}

fn set_time(path: &Path, secs: u64) -> Result<()> {
    let file = fs::File::options().append(true).open(path)?;
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
        .with_context(|| format!("failed to set the time of {}", path.display()))
}
