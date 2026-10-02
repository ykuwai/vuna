//! The perceptual hash against the changes a copy of a picture goes through (D-132), and the
//! gap to pictures that are only alike in being photographs. The numbers printed by
//! `distances_by_change` (run with `--nocapture`) are what the thresholds of the duplicate page
//! were chosen from.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use vuna_image::{PerceptualHash, perceptual_hash};

#[path = "support/exif_builder.rs"]
mod exif_builder;
#[path = "support/scenes.rs"]
mod scenes;

use exif_builder::{ExifSpec, insert_exif};
use image::RgbaImage;
use image::imageops;
use scenes::*;

const SCENES: u64 = 24;

fn hash_of(path: &Path) -> PerceptualHash {
    perceptual_hash(path, None).unwrap()
}

type Make = fn(&RgbaImage, &Path) -> PathBuf;

fn png(i: &RgbaImage, d: &Path) -> PathBuf {
    let p = d.join("a.png");
    save_as(i, &p);
    p
}

fn jpeg(i: &RgbaImage, d: &Path, q: u8) -> PathBuf {
    let p = d.join("a.jpg");
    save_jpeg(i, &p, q);
    p
}

fn tagged(stored: &RgbaImage, d: &Path, orientation: u16) -> PathBuf {
    let spec = ExifSpec {
        orientation: Some(orientation),
        ..ExifSpec::default()
    };
    let p = d.join("a.jpg");
    std::fs::write(&p, insert_exif(&jpeg_bytes(stored, 90), &spec)).unwrap();
    p
}

fn changes() -> Vec<(&'static str, Make)> {
    vec![
        ("same file", |i, d| png(i, d)),
        ("resize 50%", |i, d| png(&resized(i, 0.5), d)),
        ("resize 25%", |i, d| png(&resized(i, 0.25), d)),
        ("resize 150%", |i, d| png(&resized(i, 1.5), d)),
        ("jpeg q85", |i, d| jpeg(i, d, 85)),
        ("jpeg q40", |i, d| jpeg(i, d, 40)),
        ("jpeg q15 at 50%", |i, d| jpeg(&resized(i, 0.5), d, 15)),
        ("webp lossless", |i, d| {
            let p = d.join("a.webp");
            save_as(i, &p);
            p
        }),
        ("bmp", |i, d| {
            let p = d.join("a.bmp");
            save_as(i, &p);
            p
        }),
        ("tiff", |i, d| {
            let p = d.join("a.tiff");
            save_as(i, &p);
            p
        }),
        // Orientation 6 shows the stored pixels turned 90 degrees clockwise, so the stored ones
        // are the upright picture turned 90 degrees counter clockwise.
        ("exif rotate 90 (pixels turned)", |i, d| {
            tagged(&imageops::rotate270(i), d, 6)
        }),
        ("exif rotate 180", |i, d| {
            tagged(&imageops::rotate180(i), d, 3)
        }),
        ("brightness +20", |i, d| png(&adjusted(i, 20.0, 1.0), d)),
        ("contrast x0.8, -15", |i, d| {
            png(&adjusted(i, -15.0, 0.8), d)
        }),
        ("blur sigma 1.5", |i, d| png(&blurred(i, 1.5), d)),
        ("crop 2% per side", |i, d| png(&crop_percent(i, 2.0), d)),
        ("crop 4% per side", |i, d| png(&crop_percent(i, 4.0), d)),
        ("crop 8% per side", |i, d| png(&crop_percent(i, 8.0), d)),
        ("crop 15% per side", |i, d| png(&crop_percent(i, 15.0), d)),
    ]
}

/// The largest distance each change causes, over many scenes, and the smallest distance between
/// two different scenes. Printed as a table; the asserts are the promises the thresholds rest on.
#[test]
fn distances_by_change() {
    let dir = tempfile::tempdir().unwrap();
    let originals: Vec<_> = (0..SCENES).map(|s| scene(s + 1, 480, 320)).collect();
    let base_hashes: Vec<PerceptualHash> = originals
        .iter()
        .map(|i| hash_of(&png(i, dir.path())))
        .collect();

    println!("{:<34} {:>5} {:>5}", "change", "max", "mean");
    let mut worst_of = HashMap::new();
    for (name, make) in changes() {
        let (mut max, mut sum) = (0u32, 0u32);
        for (img, base) in originals.iter().zip(&base_hashes) {
            let d = hash_of(&make(img, dir.path())).distance(base);
            max = max.max(d);
            sum += d;
        }
        println!("{name:<34} {max:>5} {:>5.1}", sum as f32 / SCENES as f32);
        worst_of.insert(name, max);
    }

    let mut all = Vec::new();
    for a in 0..base_hashes.len() {
        for b in a + 1..base_hashes.len() {
            all.push(base_hashes[a].distance(&base_hashes[b]));
        }
    }
    all.sort();
    println!(
        "unrelated pairs: {} pairs, closest {}, 1st percentile {}, median {}",
        all.len(),
        all[0],
        all[all.len() / 100],
        all[all.len() / 2]
    );

    for name in [
        "same file",
        "resize 50%",
        "resize 25%",
        "jpeg q85",
        "jpeg q40",
        "webp lossless",
        "bmp",
        "tiff",
        "exif rotate 90 (pixels turned)",
        "exif rotate 180",
    ] {
        assert!(worst_of[name] <= 6, "{name}: {}", worst_of[name]);
    }
    assert!(
        all[0] > 30,
        "two different scenes are only {} bits apart",
        all[0]
    );
}

/// The distances inside the tree `cargo xtask testdata-photo-dupes` makes (skipped without it):
/// the copies of scene 1 to the original, and the other scenes and the flat pictures to it. The
/// HEIC and the WebP are decoded by the real decoders here, so this is the check that the
/// formats do not shift the hash.
#[test]
fn distances_in_the_generated_photo_tree() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/photo-dupes");
    if !root.is_dir() {
        return;
    }
    let h = |rel: &str| {
        let p = root.join(rel);
        p.exists().then(|| hash_of(&p))
    };
    let original = h("camera/IMG_0001.jpg").unwrap();
    println!(
        "{:<28} {:>4} {:>7} {:>8}",
        "file", "bits", "aspect", "contrast"
    );
    let mut copies = Vec::new();
    for rel in [
        "backup/IMG_0001.jpg",
        "downloads/IMG_0001.png",
        "downloads/IMG_0001_small.jpg",
        "downloads/IMG_0001_trim.jpg",
        "phone/IMG_0001_turned.jpg",
        "phone/IMG_0001.heic",
    ] {
        if let Some(x) = h(rel) {
            println!(
                "{rel:<28} {:>4} {:>7.3} {:>8}",
                x.distance(&original),
                x.aspect,
                x.contrast
            );
            copies.push((rel, x.distance(&original)));
        }
    }
    for (a, b) in [
        ("camera/IMG_0003.jpg", "phone/IMG_0003.webp"),
        ("camera/IMG_0004.jpg", "downloads/IMG_0004_edit.jpg"),
        ("camera/IMG_0002.jpg", "camera/IMG_0002_next.jpg"),
    ] {
        if let (Some(x), Some(y)) = (h(a), h(b)) {
            println!("{a} vs {b}: {} bits", x.distance(&y));
        }
    }
    for rel in [
        "camera/IMG_0002.jpg",
        "camera/IMG_0003.jpg",
        "camera/IMG_0004.jpg",
        "camera/IMG_0005.jpg",
        "flat/white_a.png",
        "flat/dark.png",
    ] {
        if let Some(x) = h(rel) {
            println!(
                "{rel:<28} {:>4} {:>7.3} {:>8}  (to scene 1)",
                x.distance(&original),
                x.aspect,
                x.contrast
            );
        }
    }
    for (rel, d) in copies {
        assert!(d <= 14, "{rel} is {d} bits from the original");
    }
}

/// How long one hash takes for a 12 megapixel JPEG (run with `--ignored --nocapture`): what a
/// scan of tens of thousands of photos costs.
#[test]
#[ignore = "timing only"]
fn hash_time_of_a_12_megapixel_jpeg() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.jpg");
    save_jpeg(&scene(77, 4000, 3000), &path, 90);
    let started = std::time::Instant::now();
    let runs = 10;
    for _ in 0..runs {
        hash_of(&path);
    }
    println!(
        "perceptual hash of a 4000x3000 jpeg: {:?} each",
        started.elapsed() / runs
    );
}
