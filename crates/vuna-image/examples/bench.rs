//! Rough timings, no benchmark framework: `cargo run --release -p vuna-image --example bench`.
//!
//! It makes a 12 MP and a 50 MP JPEG of smooth colour plus noise (so the entropy decoder has
//! real work), in the system temp folder, then prints the median of a few runs of the main
//! operations. Synthetic pictures are lighter than camera files: expect 2 to 3 times more
//! on real photos.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use vuna_image::{DecodeOptions, Fit, ThumbSpec, decode, encode_jpeg, read_info, thumbnail};

fn make_jpeg(dir: &Path, name: &str, w: u32, h: u32) -> PathBuf {
    let mut x = 0x1234_5678u32;
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for px in 0..w {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let noise = (x >> 28) as i32 - 8;
            let r = (px * 255 / w) as i32 + noise;
            let g = (y * 255 / h) as i32 + noise;
            let b = (((px + y) / 8) % 256) as i32 + noise;
            rgba.extend_from_slice(&[
                r.clamp(0, 255) as u8,
                g.clamp(0, 255) as u8,
                b.clamp(0, 255) as u8,
                255,
            ]);
        }
    }
    let jpeg = encode_jpeg(&rgba, w, h, 90, [0; 3]).expect("encode");
    let path = dir.join(name);
    std::fs::write(&path, jpeg).expect("write");
    path
}

fn median(runs: usize, mut f: impl FnMut()) -> Duration {
    f(); // warm up
    let mut times: Vec<Duration> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed()
        })
        .collect();
    times.sort();
    times[times.len() / 2]
}

fn main() {
    let dir = std::env::temp_dir().join(format!("vuna-image-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp folder");
    for (label, w, h, runs) in [("12 MP", 4000, 3000, 9), ("50 MP", 8688, 5792, 5)] {
        let path = make_jpeg(&dir, "bench.jpg", w, h);
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        println!("{label} JPEG {w}x{h}, {} KiB", size / 1024);
        let ms = |d: Duration| format!("{:7.1} ms", d.as_secs_f64() * 1000.0);

        let t = median(runs, || {
            read_info(&path).expect("info");
        });
        println!("  read_info                       {}", ms(t));
        let t = median(runs, || {
            decode(&path, &DecodeOptions::default()).expect("decode");
        });
        println!("  decode, full size, upright      {}", ms(t));
        let fit = DecodeOptions {
            max_size: Some((1920, 1920)),
            ..DecodeOptions::default()
        };
        let t = median(runs, || {
            decode(&path, &fit).expect("decode");
        });
        println!("  decode, fit 1920 (Lanczos3)     {}", ms(t));
        let fast = DecodeOptions {
            prefer_scaled: true,
            ..fit.clone()
        };
        let t = median(runs, || {
            decode(&path, &fast).expect("decode");
        });
        println!("  decode, fit 1920 (bilinear)     {}", ms(t));
        let spec = ThumbSpec {
            use_embedded: false,
            ..ThumbSpec::default()
        };
        let t = median(runs, || {
            thumbnail(&path, &spec).expect("thumbnail");
        });
        println!("  thumbnail 480 (contain)         {}", ms(t));
        let cover = ThumbSpec {
            fit: Fit::Cover,
            height_max: 270,
            ..spec.clone()
        };
        let t = median(runs, || {
            thumbnail(&path, &cover).expect("thumbnail");
        });
        println!("  thumbnail 480x270 (cover)       {}", ms(t));
        let jpeg = vuna_image::thumbnail_jpeg(&path, &spec).expect("thumbnail");
        let t = median(runs, || {
            vuna_image::thumbnail_jpeg(&path, &spec).expect("thumbnail");
        });
        println!(
            "  thumbnail 480 + JPEG q85        {}  ({} KiB)",
            ms(t),
            jpeg.jpeg.len() / 1024
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
