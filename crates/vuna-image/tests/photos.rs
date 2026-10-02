//! Tests on the files `cargo xtask testdata-photos` generates under `testdata/photos/`: full size
//! 4000x3000 JPEGs for the orientation tests, ffmpeg made animations and still formats, and real
//! HEIC files if the owner drops some in. Each test skips (passes with a note) when its file is
//! missing, like the other tests that use `testdata/`.
//!
//! HEIC samples: `cargo xtask testdata-photos` writes two synthetic 12 MP files in the iPhone
//! layout there (made from x265 streams, not photographs). To try real files, copy `.heic`
//! files (iPhone photos, Live Photo stills) into `testdata/photos/`. They are git-ignored. `real_heic_files_decode` decodes each one and, when
//! a `.mov` with the same stem sits next to it, checks that both carry the same Live Photo
//! content identifier.

use std::path::{Path, PathBuf};
use std::time::Instant;

use vuna_image::{
    DecodeOptions, Error, Fit, Format, Orientation, ThumbSpec, content_identifier, decode,
    decode_animation, detect_path, read_info, thumbnail,
};

const LIVE_ID: &str = "A1B2C3D4-0000-4000-8000-0123456789AB";

fn photos_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/photos")
}

fn fixture(name: &str) -> Option<PathBuf> {
    let path = photos_dir().join(name);
    if path.exists() {
        Some(path)
    } else {
        eprintln!(
            "skipping: {} missing (run `cargo xtask testdata-photos`)",
            path.display()
        );
        None
    }
}

const RED: [u8; 3] = [220, 30, 30];
const GREEN: [u8; 3] = [30, 200, 30];
const BLUE: [u8; 3] = [30, 30, 220];
const YELLOW: [u8; 3] = [230, 220, 30];

fn pixel(rgba: &[u8], w: u32, h: u32, fx: f64, fy: f64) -> [u8; 3] {
    let x = ((f64::from(w) * fx) as usize).min(w as usize - 1);
    let y = ((f64::from(h) * fy) as usize).min(h as usize - 1);
    let i = (y * w as usize + x) * 4;
    [rgba[i], rgba[i + 1], rgba[i + 2]]
}

fn assert_upright(rgba: &[u8], w: u32, h: u32, what: &str) {
    for (fx, fy, want, name) in [
        (0.25, 0.25, RED, "top left"),
        (0.75, 0.25, GREEN, "top right"),
        (0.25, 0.75, BLUE, "bottom left"),
        (0.75, 0.75, YELLOW, "bottom right"),
    ] {
        let got = pixel(rgba, w, h, fx, fy);
        assert!(
            got.iter().zip(&want).all(|(a, b)| a.abs_diff(*b) <= 45),
            "{what}: {name} is {got:?}, want {want:?}"
        );
    }
}

#[test]
fn the_eight_orientation_files_decode_upright() {
    for k in 1..=8u16 {
        let Some(path) = fixture(&format!("orient-{k}.jpg")) else {
            return;
        };
        let info = read_info(&path).unwrap();
        assert_eq!(info.format, Format::Jpeg);
        assert_eq!((info.width, info.height), (4000, 3000), "orient-{k}");
        assert_eq!(info.orientation, Orientation::from_exif(k), "orient-{k}");
        let upright = if k >= 5 { (3000, 4000) } else { (4000, 3000) };
        assert_eq!(info.display_size(), upright);
        assert_eq!(
            info.taken.unwrap().to_iso8601(),
            "2024-05-06T07:08:09+09:00"
        );
        assert_eq!(info.make.as_deref(), Some("VunaCam"));

        let start = Instant::now();
        let img = decode(&path, &DecodeOptions::default()).unwrap();
        eprintln!(
            "orient-{k}: full 12 MP decode and rotate took {:?}",
            start.elapsed()
        );
        assert_eq!((img.width, img.height), upright, "orient-{k}");
        assert_upright(&img.rgba, img.width, img.height, &format!("orient-{k}"));

        // The same through a shrinking decode.
        let small = decode(
            &path,
            &DecodeOptions {
                max_size: Some((400, 400)),
                ..DecodeOptions::default()
            },
        )
        .unwrap();
        let expect = if k >= 5 { (300, 400) } else { (400, 300) };
        assert_eq!((small.width, small.height), expect, "orient-{k}");
        assert_upright(
            &small.rgba,
            small.width,
            small.height,
            &format!("orient-{k} small"),
        );
    }
}

#[test]
fn exif_fields_of_the_full_file() {
    let Some(path) = fixture("exif-full.jpg") else {
        return;
    };
    let info = read_info(&path).unwrap();
    assert_eq!((info.width, info.height), (1200, 800));
    assert_eq!(
        info.taken.unwrap().to_iso8601(),
        "2024-05-06T07:08:09+09:00"
    );
    assert_eq!(info.model.as_deref(), Some("Synthetic One"));
    assert_eq!(info.lens.as_deref(), Some("VUNA 24-70mm F2.8"));
    assert_eq!(info.exposure_seconds, Some(1.0 / 250.0));
    assert_eq!(info.f_number, Some(2.8));
    assert_eq!(info.iso, Some(400));
    assert_eq!(info.focal_length_mm, Some(50.0));
    let gps = info.gps.unwrap();
    assert!((gps.latitude - 35.658_58).abs() < 1e-4);
    assert!((gps.longitude - 139.745_43).abs() < 1e-4);
    assert!((gps.altitude.unwrap() - 333.0).abs() < 0.01);
}

#[test]
fn the_embedded_thumbnail_is_used_only_when_big_enough() {
    let spec = ThumbSpec::default();
    if let Some(path) = fixture("exif-thumb.jpg") {
        let t = thumbnail(&path, &spec).unwrap();
        assert!(t.from_embedded);
        assert_eq!((t.width, t.height), (360, 480));
        assert_upright(&t.rgba, t.width, t.height, "embedded thumbnail");
    }
    if let Some(path) = fixture("exif-thumb-small.jpg") {
        let t = thumbnail(&path, &spec).unwrap();
        assert!(!t.from_embedded);
        assert_eq!((t.width, t.height), (360, 480));
        assert_upright(&t.rgba, t.width, t.height, "decoded thumbnail");
    }
}

#[test]
fn thumbnails_of_the_big_files_have_the_requested_size() {
    let Some(path) = fixture("orient-6.jpg") else {
        return;
    };
    let start = Instant::now();
    let t = thumbnail(&path, &ThumbSpec::default()).unwrap();
    eprintln!("12 MP thumbnail took {:?}", start.elapsed());
    assert_eq!((t.width, t.height), (360, 480));
    assert_upright(&t.rgba, t.width, t.height, "orient-6 thumbnail");
    let cover = thumbnail(
        &path,
        &ThumbSpec {
            width: 480,
            height_max: 270,
            fit: Fit::Cover,
            ..ThumbSpec::default()
        },
    )
    .unwrap();
    assert_eq!((cover.width, cover.height), (480, 270));
}

#[test]
fn the_display_p3_png_changes_colour() {
    let Some(path) = fixture("p3.png") else {
        return;
    };
    let info = read_info(&path).unwrap();
    assert!(info.has_icc);
    assert_eq!((info.width, info.height), (64, 32));

    let img = decode(&path, &DecodeOptions::default()).unwrap();
    assert!(img.color_converted);
    // Left half: P3 green is outside sRGB and clips to full green.
    let [r, g, b] = pixel(&img.rgba, 64, 32, 0.25, 0.5);
    assert!(r <= 3 && g >= 252 && b <= 3, "{r},{g},{b}");
    // Right half: P3 (200,100,50) is more saturated in sRGB.
    let [r, _, b] = pixel(&img.rgba, 64, 32, 0.75, 0.5);
    assert!(r > 205 && b < 45, "{r},{b}");

    let raw = decode(
        &path,
        &DecodeOptions {
            to_srgb: false,
            ..DecodeOptions::default()
        },
    )
    .unwrap();
    // ffmpeg's own colour conversion is off by one here and there.
    let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= 3);
    assert!(near(pixel(&raw.rgba, 64, 32, 0.25, 0.5), [0, 255, 0]));
    assert!(near(pixel(&raw.rgba, 64, 32, 0.75, 0.5), [200, 100, 50]));
}

#[test]
fn alpha_and_sixteen_bit_files() {
    if let Some(path) = fixture("alpha.png") {
        let img = decode(&path, &DecodeOptions::default()).unwrap();
        assert!(img.rgba[0] >= 254 && img.rgba[1] <= 1);
        assert!(img.rgba[3].abs_diff(128) <= 1, "alpha {}", img.rgba[3]);
    }
    if let Some(path) = fixture("rgb48.png") {
        let img = decode(&path, &DecodeOptions::default()).unwrap();
        let [r, g, b] = pixel(&img.rgba, 64, 64, 0.5, 0.5);
        assert!(
            r.abs_diff(0x80) <= 2 && g.abs_diff(0x40) <= 2 && b.abs_diff(0xC0) <= 2,
            "{r},{g},{b}"
        );
    }
}

#[test]
fn still_formats_decode_upright() {
    for name in ["still.webp", "plain.bmp", "plain.tif"] {
        let Some(path) = fixture(name) else { continue };
        let info = read_info(&path).unwrap();
        assert_eq!((info.width, info.height), (400, 300), "{name}");
        assert!(!info.animated, "{name}");
        let img = decode(&path, &DecodeOptions::default()).unwrap();
        assert_eq!((img.width, img.height), (400, 300), "{name}");
        assert_upright(&img.rgba, 400, 300, name);
        let t = thumbnail(
            &path,
            &ThumbSpec {
                width: 100,
                height_max: 100,
                ..ThumbSpec::default()
            },
        )
        .unwrap();
        assert_eq!((t.width, t.height), (100, 75), "{name}");
    }
}

#[test]
fn animations_have_eight_frames_of_a_tenth_of_a_second() {
    for (name, format) in [
        ("anim.gif", Format::Gif),
        ("anim.apng", Format::Apng),
        ("anim.webp", Format::WebP),
    ] {
        let Some(path) = fixture(name) else { continue };
        assert_eq!(detect_path(&path).unwrap(), format, "{name}");
        let info = read_info(&path).unwrap();
        assert!(info.animated, "{name}");
        assert_eq!(info.frame_count, Some(8), "{name}");
        assert_eq!((info.width, info.height), (64, 64), "{name}");
        // The length of one round, from the headers (an APNG's need the details scan).
        let details = vuna_image::read_details(&path).unwrap();
        assert_eq!(
            details.animation_duration,
            Some(std::time::Duration::from_millis(800)),
            "{name}"
        );

        let anim = decode_animation(&path, &Default::default()).unwrap();
        assert_eq!(anim.frames.len(), 8, "{name}");
        assert!(!anim.truncated);
        assert_eq!((anim.width, anim.height), (64, 64));
        for frame in &anim.frames {
            assert_eq!(frame.rgba.len(), 64 * 64 * 4);
            assert_eq!(frame.delay.as_millis(), 100, "{name}");
        }
        // The test source moves, so the frames differ.
        assert_ne!(anim.frames[0].rgba, anim.frames[7].rgba, "{name}");

        // A still decode of an animation is its first frame at the same size.
        let still = decode(&path, &DecodeOptions::default()).unwrap();
        assert_eq!((still.width, still.height), (64, 64), "{name}");
    }
}

#[test]
fn damaged_files_are_errors_not_panics() {
    if let Some(path) = fixture("zero.jpg") {
        assert!(matches!(read_info(&path), Err(Error::Unrecognized)));
        assert!(decode(&path, &DecodeOptions::default()).is_err());
        assert!(thumbnail(&path, &ThumbSpec::default()).is_err());
    }
    if let Some(path) = fixture("truncated.jpg") {
        // The header and EXIF are intact, so the info works; the pixels may or may not decode.
        let info = read_info(&path).unwrap();
        assert_eq!((info.width, info.height), (4000, 3000));
        let _ = decode(&path, &DecodeOptions::default());
        let _ = thumbnail(&path, &ThumbSpec::default());
    }
    if let Some(path) = fixture("garbage.jpg") {
        let _ = read_info(&path);
        let _ = decode(&path, &DecodeOptions::default());
        let _ = thumbnail(&path, &ThumbSpec::default());
    }
}

/// Everything the crate does with a file, results ignored.
fn poke(dir: &Path, bytes: &[u8]) {
    let path = dir.join("poke.bin");
    std::fs::write(&path, bytes).unwrap();
    let _ = detect_path(&path);
    let _ = read_info(&path);
    let _ = content_identifier(&path);
    let options = DecodeOptions {
        max_size: Some((64, 64)),
        max_pixels: 20_000_000,
        ..DecodeOptions::default()
    };
    let _ = decode(&path, &options);
    let _ = thumbnail(
        &path,
        &ThumbSpec {
            width: 32,
            height_max: 32,
            max_pixels: 20_000_000,
            ..ThumbSpec::default()
        },
    );
    for max_size in [None, Some((16, 16))] {
        let _ = decode_animation(
            &path,
            &vuna_image::AnimationLimits {
                max_bytes: 32 << 20,
                max_size,
                ..Default::default()
            },
        );
    }
}

#[test]
fn truncating_any_generated_file_never_panics() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "orient-6.jpg",
        "exif-full.jpg",
        "exif-thumb.jpg",
        "live-style.jpg",
        "p3.png",
        "anim.gif",
        "anim.apng",
        "anim.webp",
        "still.webp",
        "plain.bmp",
        "plain.tif",
        "live-style.mov",
    ] {
        let Some(path) = fixture(name) else { continue };
        let bytes = std::fs::read(&path).unwrap();
        let stride = (bytes.len() / 60).max(1);
        for n in (0..=bytes.len()).step_by(stride) {
            poke(dir.path(), &bytes[..n]);
        }
        poke(dir.path(), &bytes[..bytes.len() - 1]);
    }
}

#[test]
fn live_photo_style_files_share_one_identifier() {
    if let Some(jpeg) = fixture("live-style.jpg") {
        assert_eq!(content_identifier(&jpeg).as_deref(), Some(LIVE_ID));
    }
    // This movie was written by ffmpeg with the QuickTime metadata key, so it checks the movie
    // reader against a real muxer and not only against hand built boxes.
    if let Some(mov) = fixture("live-style.mov") {
        assert_eq!(content_identifier(&mov).as_deref(), Some(LIVE_ID));
    }
}

#[test]
fn real_heic_files_decode() {
    let mut found = 0;
    let Ok(entries) = std::fs::read_dir(photos_dir()) else {
        eprintln!("skipping: no testdata/photos folder (run `cargo xtask testdata-photos`)");
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_heic = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "heic" | "heif" | "hif"));
        if !is_heic {
            continue;
        }
        found += 1;
        let info = read_info(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(info.format, Format::Heic);
        let start = Instant::now();
        let img = decode(&path, &DecodeOptions::default())
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        eprintln!(
            "{}: {}x{} in {:?}",
            path.display(),
            img.width,
            img.height,
            start.elapsed()
        );
        // A `clap` crop makes the decoded picture smaller than the `ispe` size, never larger.
        let shown = info.display_size();
        assert!(
            img.width <= shown.0 && img.height <= shown.1,
            "{}",
            path.display()
        );
        assert!(img.orientation_applied);
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("iphone-12mp"))
        {
            // Stored upright and tagged `irot` 3, with an Exif tag of 6 that must be ignored:
            // the picture is shown turned a quarter clockwise.
            assert_eq!(info.orientation, Orientation::Rotate90);
            assert_eq!((img.width, img.height), (3024, 4032));
            for (fx, fy, want) in [
                (0.25, 0.25, BLUE),
                (0.75, 0.25, RED),
                (0.25, 0.75, YELLOW),
                (0.75, 0.75, GREEN),
            ] {
                let got = pixel(&img.rgba, img.width, img.height, fx, fy);
                assert!(
                    got.iter().zip(&want).all(|(a, b)| a.abs_diff(*b) <= 60),
                    "{}: {got:?} at {fx},{fy}, want {want:?}",
                    path.display()
                );
            }
            let small = vuna_image::embedded_placeholder(&path, &ThumbSpec::default())
                .unwrap()
                .expect("the thumbnail item");
            assert_eq!((small.width, small.height), (240, 320));
        }
        let t = thumbnail(&path, &ThumbSpec::default()).unwrap();
        assert!(t.width <= 480 && t.height <= 480);
        if let Some(id) = content_identifier(&path) {
            let mov = path.with_extension("mov");
            let mov = if mov.exists() {
                mov
            } else {
                path.with_extension("MOV")
            };
            if mov.exists() {
                assert_eq!(
                    content_identifier(&mov),
                    Some(id),
                    "Live Photo pair of {}",
                    path.display()
                );
            }
        }
    }
    if found == 0 {
        eprintln!(
            "skipping: no *.heic in {} (copy real HEIC files there to test them)",
            photos_dir().display()
        );
    }
}
