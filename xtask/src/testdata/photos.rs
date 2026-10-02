//! `cargo xtask testdata-photos`: small synthetic pictures for `vuna-image` and the photo viewer,
//! under `testdata/photos/` (git-ignored). Pictures are made with ffmpeg; the EXIF blocks, the
//! ICC profile chunk and the Live Photo movie metadata are written here in plain Rust or through
//! ffmpeg's metadata options, so nothing else has to be installed. A format ffmpeg cannot make
//! is skipped with a printed note, never an error.
//!
//! The upright test picture has four flat quadrants: red top left, green top right, blue bottom
//! left, yellow bottom right. The orientation files hold that picture transformed the way an
//! EXIF orientation tag undoes, so decoding any of them must give the upright picture back.
//!
//! HEIC is made from HEVC streams that ffmpeg encodes with libx265, wrapped by a small HEIF
//! writer (`heif_builder`) in the layout of an iPhone photo: a grid of 512 pixel tiles, Display
//! P3, a hidden thumbnail and depth image, an Exif item. Without libx265 the HEIC files are
//! skipped. To try real iPhone files, copy some `.heic` files into `testdata/photos/` (the
//! `vuna-image` tests pick up `*.heic` there and skip when there are none). They stay
//! untracked.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::util;

#[path = "../../../crates/vuna-image/tests/support/exif_builder.rs"]
pub(crate) mod exif_builder;

#[path = "../../../crates/vuna-image/tests/support/heif_builder.rs"]
pub(crate) mod heif_builder;

use exif_builder::{ExifSpec, GpsSpec, apple_maker_note, build_tiff, insert_exif};

const P3_PROFILE: &[u8] = include_bytes!("../../assets/display-p3.icc");

/// What the tests expect of the EXIF written here; keep in step with
/// `crates/vuna-image/tests/photos.rs`.
const DATE_TIME: &str = "2024:05:06 07:08:09";
const OFFSET_TIME: &str = "+09:00";
pub const LIVE_ID: &str = "A1B2C3D4-0000-4000-8000-0123456789AB";

fn dir() -> PathBuf {
    util::repo_root().join("testdata").join("photos")
}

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
    g.make_all()?;
    g.print_summary(&out);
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
        let tmp = target.with_extension(format!(
            "{}.part",
            target.extension().and_then(|e| e.to_str()).unwrap_or("tmp")
        ));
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

    /// Runs ffmpeg on a lavfi source and writes `target`; `format` is the muxer name because
    /// the temporary name has a `.part` extension.
    fn lavfi(&self, source: &str, post: &[&str], format: &str, target: &Path) -> Result<()> {
        let mut cmd = self.ffmpeg();
        cmd.args(["-f", "lavfi", "-i", source]);
        cmd.args(post);
        cmd.args(["-f", format]);
        cmd.arg(target);
        util::run(&mut cmd)
    }

    /// A JPEG of the quadrant picture with `transform` (an ffmpeg filter suffix) applied.
    fn quadrant_jpeg(&self, w: u32, h: u32, transform: &str) -> Result<Vec<u8>> {
        let tmp = dir().join("scratch.jpg.part");
        let source = format!("{}{transform}", quadrants(w, h));
        let result = self
            .lavfi(
                &source,
                &[
                    "-frames:v",
                    "1",
                    "-c:v",
                    "mjpeg",
                    "-q:v",
                    "3",
                    "-pix_fmt",
                    "yuvj420p",
                ],
                "mjpeg",
                &tmp,
            )
            .and_then(|()| fs::read(&tmp).context("failed to read the scratch JPEG"));
        let _ = fs::remove_file(&tmp);
        result
    }

    fn make_all(&mut self) -> Result<()> {
        // Orientation 1 to 8: stored 4000x3000, upright 4000x3000 (1 to 4) or 3000x4000 (5 to 8).
        for orientation in 1..=8u16 {
            let (w, h, transform) = match orientation {
                1 => (4000, 3000, ""),
                2 => (4000, 3000, ",hflip"),
                3 => (4000, 3000, ",hflip,vflip"),
                4 => (4000, 3000, ",vflip"),
                5 => (3000, 4000, ",transpose=0"),
                6 => (3000, 4000, ",transpose=2"),
                7 => (3000, 4000, ",transpose=0,hflip,vflip"),
                _ => (3000, 4000, ",transpose=1"),
            };
            self.step(&format!("orient-{orientation}.jpg"), |g, target| {
                let jpeg = g.quadrant_jpeg(w, h, transform)?;
                let spec = ExifSpec {
                    orientation: Some(orientation),
                    make: Some("VunaCam".into()),
                    model: Some("Synthetic One".into()),
                    date_time_original: Some(DATE_TIME.into()),
                    offset_time_original: Some(OFFSET_TIME.into()),
                    ..ExifSpec::default()
                };
                fs::write(target, insert_exif(&jpeg, &spec))?;
                Ok(())
            });
        }

        self.step("exif-full.jpg", |g, target| {
            let jpeg = g.quadrant_jpeg(1200, 800, "")?;
            let spec = ExifSpec {
                orientation: Some(1),
                make: Some("VunaCam".into()),
                model: Some("Synthetic One".into()),
                lens: Some("VUNA 24-70mm F2.8".into()),
                date_time_original: Some(DATE_TIME.into()),
                offset_time_original: Some(OFFSET_TIME.into()),
                exposure_time: Some((1, 250)),
                f_number: Some((28, 10)),
                iso: Some(400),
                focal_length: Some((50, 1)),
                gps: Some(GpsSpec {
                    latitude: 35.658_58,
                    longitude: 139.745_43,
                    altitude: 333.0,
                }),
                lens_make: Some("VUNA".into()),
                flash: Some(0x10),
                exposure_program: Some(3),
                white_balance: Some(0),
                color_space: Some(1),
                exposure_bias: Some((-1, 3)),
                ..ExifSpec::default()
            };
            fs::write(target, insert_exif(&jpeg, &spec))?;
            Ok(())
        });

        // Orientation 6 pictures with an EXIF thumbnail: one big enough for a 480 px card, one
        // that is not.
        for (name, thumb_upright) in [
            ("exif-thumb.jpg", (480, 640)),
            ("exif-thumb-small.jpg", (120, 160)),
        ] {
            self.step(name, |g, target| {
                let main = g.quadrant_jpeg(1500, 2000, ",transpose=2")?;
                let thumb = g.quadrant_jpeg(thumb_upright.0, thumb_upright.1, ",transpose=2")?;
                let spec = ExifSpec {
                    orientation: Some(6),
                    make: Some("VunaCam".into()),
                    date_time_original: Some(DATE_TIME.into()),
                    thumbnail: Some(thumb),
                    ..ExifSpec::default()
                };
                fs::write(target, insert_exif(&main, &spec))?;
                Ok(())
            });
        }

        // A JPEG and a movie that carry the same Live Photo identifier.
        self.step("live-style.jpg", |g, target| {
            let jpeg = g.quadrant_jpeg(320, 240, "")?;
            let spec = ExifSpec {
                orientation: Some(1),
                make: Some("Apple".into()),
                maker_note: Some(apple_maker_note(LIVE_ID)),
                ..ExifSpec::default()
            };
            fs::write(target, insert_exif(&jpeg, &spec))?;
            Ok(())
        });
        self.step("live-style.mov", |g, target| {
            let mut cmd = g.ffmpeg();
            cmd.args(["-f", "lavfi", "-i", "testsrc2=s=160x120:r=10:d=1"]);
            cmd.args(["-c:v", "libx264", "-pix_fmt", "yuv420p"]);
            cmd.args([
                "-metadata",
                &format!("com.apple.quicktime.content.identifier={LIVE_ID}"),
            ]);
            cmd.args(["-movflags", "use_metadata_tags", "-f", "mov"]);
            cmd.arg(target);
            util::run(&mut cmd)
        });

        // PNG: plain, with alpha, 16 bit, and tagged Display P3.
        self.step("alpha.png", |g, target| {
            g.lavfi(
                "color=c=red@0.5:s=64x64:d=1,format=rgba",
                &[
                    "-frames:v",
                    "1",
                    "-c:v",
                    "png",
                    "-pix_fmt",
                    "rgba",
                    "-update",
                    "1",
                ],
                "image2",
                target,
            )
        });
        self.step("rgb48.png", |g, target| {
            g.lavfi(
                "color=c=0x8040c0:s=64x64:d=1",
                &[
                    "-frames:v",
                    "1",
                    "-c:v",
                    "png",
                    "-pix_fmt",
                    "rgb48be",
                    "-update",
                    "1",
                ],
                "image2",
                target,
            )
        });
        self.step("p3.png", |g, target| {
            // Left half P3 (0, 255, 0), right half P3 (200, 100, 50), 64x32 in all.
            let tmp = dir().join("p3-base.png.part");
            let result = g
                .lavfi(
                    "color=c=0x00ff00:s=32x32:d=1[l];color=c=0xc86432:s=32x32:d=1[r];[l][r]hstack",
                    &[
                        "-frames:v",
                        "1",
                        "-c:v",
                        "png",
                        "-pix_fmt",
                        "rgb24",
                        "-update",
                        "1",
                    ],
                    "image2",
                    &tmp,
                )
                .and_then(|()| Ok(fs::read(&tmp)?));
            let _ = fs::remove_file(&tmp);
            fs::write(target, png_with_icc(&result?, P3_PROFILE)?)?;
            Ok(())
        });

        // Animations: 8 frames of 100 ms, 64x64.
        self.step("anim.gif", |g, target| {
            g.lavfi(
                "testsrc2=s=64x64:r=10:d=0.8",
                &["-frames:v", "8"],
                "gif",
                target,
            )
        });
        self.step("anim.apng", |g, target| {
            g.lavfi(
                "testsrc2=s=64x64:r=10:d=0.8",
                &["-frames:v", "8", "-plays", "0"],
                "apng",
                target,
            )
        });
        self.step("anim.webp", |g, target| {
            g.lavfi(
                "testsrc2=s=64x64:r=10:d=0.8",
                &[
                    "-frames:v",
                    "8",
                    "-c:v",
                    "libwebp_anim",
                    "-lossless",
                    "1",
                    "-loop",
                    "0",
                ],
                "webp",
                target,
            )
            .map_err(|e| anyhow::anyhow!("this ffmpeg cannot encode animated WebP: {e}"))
        });

        // Other still formats, all of the quadrant picture.
        self.step("still.webp", |g, target| {
            g.lavfi(
                &quadrants(400, 300),
                &["-frames:v", "1", "-c:v", "libwebp", "-q:v", "90"],
                "webp",
                target,
            )
            .map_err(|e| anyhow::anyhow!("this ffmpeg has no libwebp: {e}"))
        });
        self.step("plain.bmp", |g, target| {
            g.lavfi(
                &quadrants(400, 300),
                &["-frames:v", "1", "-c:v", "bmp", "-update", "1"],
                "image2",
                target,
            )
        });
        self.step("plain.tif", |g, target| {
            g.lavfi(
                &quadrants(400, 300),
                &[
                    "-frames:v",
                    "1",
                    "-c:v",
                    "tiff",
                    "-pix_fmt",
                    "rgb24",
                    "-update",
                    "1",
                ],
                "image2",
                target,
            )
        });

        self.heic_files();

        // Damaged files.
        self.step("truncated.jpg", |_, target| {
            let full = fs::read(dir().join("orient-1.jpg")).context("orient-1.jpg is needed")?;
            fs::write(target, &full[..full.len() * 2 / 5])?;
            Ok(())
        });
        self.step("zero.jpg", |_, target| {
            fs::write(target, b"")?;
            Ok(())
        });
        self.step("garbage.jpg", |_, target| {
            // A valid start followed by noise.
            let mut bytes = vec![
                0xFF, 0xD8, 0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0,
            ];
            let mut x = 0x9E37_79B9u32;
            for _ in 0..4096 {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                bytes.push((x >> 8) as u8);
            }
            fs::write(target, bytes)?;
            Ok(())
        });
        Ok(())
    }

    /// HEIC files like an iPhone writes them, at 12 megapixels: `iphone-12mp.heic` (8 bit) and
    /// `iphone-12mp-10bit.heic`, both a grid of 8 x 6 tiles of 512 pixels cropped to 4032 x
    /// 3024, Display P3, rotated by `irot` and carrying the matching Exif orientation. The
    /// picture is the four quadrants plus noise, so the tiles are not trivial to code.
    fn heic_files(&mut self) {
        for (name, bits) in [("iphone-12mp.heic", 8u32), ("iphone-12mp-10bit.heic", 10)] {
            self.step(name, |g, target| g.iphone_heic(bits, target));
        }
    }

    fn encode_hevc(&self, source: &Path, filter: &str, pix_fmt: &str) -> Result<Vec<u8>> {
        let tmp = dir().join("scratch.h265.part");
        let mut cmd = self.ffmpeg();
        cmd.arg("-i").arg(source);
        cmd.args([
            "-vf",
            &format!("{filter},scale=out_color_matrix=bt601:out_range=full,format={pix_fmt}"),
        ]);
        cmd.args(["-frames:v", "1", "-c:v", "libx265", "-color_range", "pc"]);
        cmd.args(["-x265-params", "keyint=1:log-level=error", "-f", "hevc"]);
        cmd.arg(&tmp);
        let result = util::run(&mut cmd)
            .map_err(|e| anyhow::anyhow!("this ffmpeg cannot encode HEVC with libx265: {e}"))
            .and_then(|()| fs::read(&tmp).context("failed to read the scratch stream"));
        let _ = fs::remove_file(&tmp);
        result
    }

    fn iphone_heic(&self, bits: u32, target: &Path) -> Result<()> {
        use heif_builder::{
            Item, auxc, build, exif_item_payload, grid_payload, hevc_picture, irot, ispe,
        };

        let (w, h, tile) = (4032u32, 3024u32, 512u32);
        let (cols, rows) = (w.div_ceil(tile), h.div_ceil(tile));
        let pix_fmt = if bits == 10 { "yuv420p10le" } else { "yuv420p" };
        let source = dir().join("scratch-source.png.part");
        let mut cmd = self.ffmpeg();
        cmd.args(["-f", "lavfi", "-i"]);
        cmd.arg(format!(
            "{},noise=alls=14:allf=t",
            quadrants(cols * tile, rows * tile)
        ));
        cmd.args(["-frames:v", "1", "-f", "image2", "-update", "1"]);
        cmd.arg(&source);
        util::run(&mut cmd)?;
        let result = (|| {
            let mut items = vec![
                Item::new(1, b"grid", grid_payload(rows as u8, cols as u8, w, h))
                    .prop(false, ispe(w, h))
                    .prop(true, heif_builder::colr_nclx(12, 13, 6, true))
                    .prop(true, irot(3)),
            ];
            let mut tiles = Vec::new();
            for r in 0..rows {
                for c in 0..cols {
                    let filter = format!("crop={tile}:{tile}:{}:{}", c * tile, r * tile);
                    let stream = self.encode_hevc(&source, &filter, pix_fmt)?;
                    let id = 10 + r * cols + c;
                    tiles.push(id);
                    items.push(hevc_picture(id, &stream, tile, tile).hidden());
                }
            }
            let thumb = self.encode_hevc(&source, "scale=320:240", pix_fmt)?;
            items.push(hevc_picture(2, &thumb, 320, 240).hidden());
            let depth = self.encode_hevc(&source, "scale=160:120", pix_fmt)?;
            items.push(
                hevc_picture(3, &depth, 160, 120)
                    .hidden()
                    .prop(false, auxc("urn:com:apple:photo:2018:aux:depthmap")),
            );
            let exif = ExifSpec {
                orientation: Some(6),
                make: Some("VunaCam".into()),
                model: Some("Synthetic Phone".into()),
                date_time_original: Some(DATE_TIME.into()),
                offset_time_original: Some(OFFSET_TIME.into()),
                ..ExifSpec::default()
            };
            items.push(Item::new(4, b"Exif", exif_item_payload(&build_tiff(&exif))).hidden());
            let refs = vec![
                (*b"dimg", 1, tiles),
                (*b"thmb", 2, vec![1]),
                (*b"auxl", 3, vec![1]),
                (*b"cdsc", 4, vec![1]),
            ];
            fs::write(target, build(&items, 1, &refs))?;
            Ok(())
        })();
        let _ = fs::remove_file(&source);
        result
    }

    fn print_summary(&self, out: &Path) {
        println!("Photos in {}:", util::display_rel(out));
        for (name, outcome) in &self.report {
            let size = fs::metadata(out.join(name))
                .map(|m| util::human_size(m.len()))
                .unwrap_or_else(|_| "-".into());
            match outcome {
                Outcome::Created => println!("  {name:<24} {size:>10}  created"),
                Outcome::Exists => println!("  {name:<24} {size:>10}  exists"),
                Outcome::Skipped(why) => println!("  {name:<24} {:>10}  SKIPPED: {why}", "-"),
            }
        }
        println!(
            "Copy real .heic files into {} to test them too (untracked).",
            util::display_rel(out)
        );
    }
}

/// The lavfi source of the quadrant picture: red top left, green top right, blue bottom left,
/// yellow bottom right.
fn quadrants(w: u32, h: u32) -> String {
    let (hw, hh) = (w / 2, h / 2);
    format!(
        "color=c=0xdc1e1e:s={w}x{h}:d=1,\
         drawbox=x={hw}:y=0:w={hw}:h={hh}:color=0x1ec81e:t=fill,\
         drawbox=x=0:y={hh}:w={hw}:h={hh}:color=0x1e1edc:t=fill,\
         drawbox=x={hw}:y={hh}:w={hw}:h={hh}:color=0xe6dc1e:t=fill"
    )
}

/// `png` with an `iCCP` chunk right after `IHDR`. The profile goes in as a stored (uncompressed)
/// zlib stream, which every decoder accepts.
fn png_with_icc(png: &[u8], profile: &[u8]) -> Result<Vec<u8>> {
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") || png.len() < 33 {
        bail!("ffmpeg did not produce a PNG");
    }
    if profile.len() > 65_535 {
        bail!("the ICC profile does not fit in one stored block");
    }
    let mut zlib = vec![0x78, 0x01, 0x01];
    zlib.extend_from_slice(&(profile.len() as u16).to_le_bytes());
    zlib.extend_from_slice(&(!(profile.len() as u16)).to_le_bytes());
    zlib.extend_from_slice(profile);
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in profile {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut data = b"Display P3\0\0".to_vec();
    data.extend_from_slice(&zlib);
    let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
    chunk.extend_from_slice(b"iCCP");
    chunk.extend_from_slice(&data);
    let crc = crc32(&chunk[4..]);
    chunk.extend_from_slice(&crc.to_be_bytes());

    // 8 byte signature plus the 25 byte IHDR chunk.
    let mut out = png[..33].to_vec();
    out.extend_from_slice(&chunk);
    out.extend_from_slice(&png[33..]);
    Ok(out)
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}
