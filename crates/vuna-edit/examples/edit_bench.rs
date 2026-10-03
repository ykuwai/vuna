//! Times the edit pipeline on synthetic pictures and reports the peak memory of a full save.
//!
//! `cargo run --release -p vuna-edit --example edit_bench -- [preview|save <out-dir>]`
//!
//! `preview` renders a 2 MP working copy with a straighten, a crop and every adjustment, the
//! way the edit screen does on each slider move. `save` decodes nothing: it makes a 24 MP
//! picture in memory, applies the same edit at full resolution and saves a JPEG copy, then
//! prints the process's peak resident memory (Linux, from /proc/self/status).

use std::time::Instant;
use vuna_edit::adjust::sharpen_rows;
use vuna_edit::{
    Adjustments, AspectLock, EditOp, OutputFormat, PreviewArea, Recipe, Rect, RgbaImage,
    SaveOptions, Slider, apply_ops, preview_band, preview_plan, render_preview, save_copy,
};

fn picture(w: u32, h: u32) -> RgbaImage {
    let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
    for y in 0..h {
        for x in 0..w {
            let r = (x * 255 / w) as u8;
            let g = (y * 255 / h) as u8;
            let b = ((x ^ y) & 0xFF) as u8;
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    RgbaImage::new(w, h, rgba).expect("size")
}

fn ops(w: u32, h: u32) -> Vec<EditOp> {
    let mut a = Adjustments::default();
    for (i, s) in Slider::ALL.iter().enumerate() {
        a = a.with(*s, if i % 2 == 0 { 35.0 } else { -25.0 });
    }
    vec![
        EditOp::Straighten { degrees: 4.5 },
        EditOp::Crop {
            rect: Rect::new(w / 8, h / 8, w * 3 / 4, h * 3 / 4),
            aspect_lock: AspectLock::Free,
        },
        EditOp::Adjust(a),
    ]
}

/// The canvas preview split into bands on scoped threads, as the app's worker does it.
fn banded(work: &RgbaImage, source: (u32, u32), recipe: &Recipe, threads: usize) -> RgbaImage {
    let plan = preview_plan(recipe, source, work.size(), PreviewArea::Canvas);
    let (w, h) = plan.size;
    let row = w as usize * 4;
    let per = (h as usize).div_ceil(threads);
    let mut rgba = vec![0u8; row * h as usize];
    std::thread::scope(|s| {
        for (i, chunk) in rgba.chunks_mut(per * row).enumerate() {
            let first = (i * per) as u32;
            let rows = first..first + (chunk.len() / row) as u32;
            let plan = &plan;
            s.spawn(move || preview_band(work, source, recipe, plan, rows, chunk));
        }
    });
    let out = RgbaImage::new(w, h, rgba).expect("size");
    if recipe.adjust.sharpness == 0.0 {
        return out;
    }
    let mut sharp = vec![0u8; out.rgba.len()];
    std::thread::scope(|s| {
        for (i, chunk) in sharp.chunks_mut(per * row).enumerate() {
            let first = (i * per) as u32;
            let rows = first..first + (chunk.len() / row) as u32;
            let out = &out;
            s.spawn(move || sharpen_rows(out, recipe.adjust.sharpness, rows, chunk));
        }
    });
    RgbaImage::new(w, h, sharp).expect("size")
}

fn peak_rss_mb() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmHWM:"))?;
    let kb: f64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024.0)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("save") => {
            let dir = std::path::PathBuf::from(args.get(1).expect("an output folder"));
            let (w, h) = (6000, 4000);
            let img = picture(w, h);
            println!("made 24 MP, peak {:.0} MB", peak_rss_mb().unwrap_or(0.0));
            let t = Instant::now();
            let out = apply_ops(img, &ops(w, h));
            println!(
                "full edit {}x{} in {:?}, peak {:.0} MB",
                out.width,
                out.height,
                t.elapsed(),
                peak_rss_mb().unwrap_or(0.0)
            );
            let original = dir.join("bench.jpg");
            let t = Instant::now();
            let saved =
                save_copy(&original, &out, &SaveOptions::new(OutputFormat::Jpeg)).expect("save");
            println!(
                "saved {} in {:?}, peak {:.0} MB",
                saved.display(),
                t.elapsed(),
                peak_rss_mb().unwrap_or(0.0)
            );
        }
        _ => {
            let (w, h) = (1920, 1080);
            let work = picture(w, h);
            let source = (6000, 3375);
            let recipe = Recipe::from_ops(&ops(source.0, source.1), source);
            let geometry_only = Recipe {
                adjust: Adjustments::default(),
                ..recipe
            };
            let sharp_only = Recipe {
                adjust: Adjustments::default().with(Slider::Sharpness, 40.0),
                ..geometry_only
            };
            for (name, r) in [
                ("geometry", geometry_only),
                ("geometry+sharpness", sharp_only),
            ] {
                let t = Instant::now();
                std::hint::black_box(render_preview(&work, source, &r, PreviewArea::Canvas));
                println!("{name}: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
            }
            for threads in [2usize, 4] {
                let mut best = f64::MAX;
                for _ in 0..10 {
                    let t = Instant::now();
                    std::hint::black_box(banded(&work, source, &recipe, threads));
                    best = best.min(t.elapsed().as_secs_f64() * 1000.0);
                }
                println!("preview Canvas on {threads} threads: best {best:.1} ms");
            }
            for area in [PreviewArea::Canvas, PreviewArea::Output] {
                let mut best = f64::MAX;
                for _ in 0..10 {
                    let t = Instant::now();
                    let out = render_preview(&work, source, &recipe, area);
                    std::hint::black_box(&out);
                    best = best.min(t.elapsed().as_secs_f64() * 1000.0);
                }
                println!("preview {area:?} of a {w}x{h} working copy: best {best:.1} ms");
            }
        }
    }
}
