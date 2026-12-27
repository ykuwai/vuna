//! `cargo xtask icons`: render the app icons from their SVG masters in `assets/logo/app/`.
//!
//! - `icon.svg` / `icon-small.svg`: Windows and Linux, the mark alone on a transparent canvas.
//!   PNGs for the hicolor theme and the window, and `icon.ico` for the .exe.
//! - `macos/icon.svg` / `macos/icon-small.svg`: macOS, the mark on a white rounded square. PNGs
//!   for `vuna.icns` (`cargo xtask dist`) and the Dock icon set while the app runs.
//!
//! The `-small` drawings serve 32 px and below. `--sheet <file.png>` also writes a preview of the
//! written PNGs on light and dark Dock and taskbar backgrounds.

use crate::util::{display_rel, repo_root};
use anyhow::{Context, Result, bail};
use resvg::tiny_skia::{self, Color, FilterQuality, Pixmap, PixmapPaint, Rect, Transform};
use resvg::usvg;
use std::fs;
use std::path::{Path, PathBuf};

/// Sizes drawn from the `-small` master; everything larger uses the full one.
const SMALL_MAX: u32 = 32;
/// Windows and Linux PNGs (hicolor goes up to 512; the window takes 256).
const FLAT_PNGS: [u32; 8] = [16, 24, 32, 48, 64, 128, 256, 512];
/// The sizes inside `icon.ico`: 20 and 40 are the small icons at 125% scaling.
const ICO_SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 128, 256];
/// macOS PNGs, one per pixel size an .iconset needs.
const MAC_PNGS: [u32; 7] = [16, 32, 64, 128, 256, 512, 1024];

pub fn run(args: Vec<String>) -> Result<()> {
    let mut sheet = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--sheet" => sheet = Some(PathBuf::from(args.next().context("--sheet needs a file")?)),
            other => bail!("unknown option `{other}` (icons takes --sheet <file.png>)"),
        }
    }
    let app = repo_root().join("assets/logo/app");
    let mac = app.join("macos");

    let flat = Masters::load(&app)?;
    for size in FLAT_PNGS {
        save(&flat.render(size)?, &app.join(format!("icon-{size}.png")))?;
    }
    let mut ico = Vec::new();
    for size in ICO_SIZES {
        ico.push((size, flat.render(size)?.encode_png()?));
    }
    let ico_path = app.join("icon.ico");
    fs::write(&ico_path, ico_file(&ico))
        .with_context(|| format!("writing {}", ico_path.display()))?;
    println!("wrote {}", display_rel(&ico_path));

    let macos = Masters::load(&mac)?;
    for size in MAC_PNGS {
        save(&macos.render(size)?, &mac.join(format!("icon-{size}.png")))?;
    }

    if let Some(sheet) = sheet {
        preview(&app, &sheet)?;
    }
    Ok(())
}

pub struct Masters {
    full: usvg::Tree,
    small: usvg::Tree,
}

impl Masters {
    pub fn load(dir: &Path) -> Result<Self> {
        Ok(Masters {
            full: tree(&dir.join("icon.svg"))?,
            small: tree(&dir.join("icon-small.svg"))?,
        })
    }

    fn render(&self, size: u32) -> Result<Pixmap> {
        let tree = if size <= SMALL_MAX {
            &self.small
        } else {
            &self.full
        };
        let mut pixmap = Pixmap::new(size, size).context("empty icon size")?;
        let scale = size as f32 / tree.size().width();
        resvg::render(
            tree,
            Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
        Ok(pixmap)
    }

    /// The icon at `size` in the middle of a transparent square of `canvas`.
    pub fn render_centred(&self, size: u32, canvas: u32) -> Result<Pixmap> {
        let icon = self.render(size)?;
        let mut pixmap = Pixmap::new(canvas, canvas).context("empty icon size")?;
        let at = (canvas.saturating_sub(size) / 2) as i32;
        pixmap.draw_pixmap(
            at,
            at,
            icon.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
        Ok(pixmap)
    }
}

fn tree(path: &Path) -> Result<usvg::Tree> {
    let data = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    usvg::Tree::from_data(&data, &usvg::Options::default())
        .with_context(|| format!("parsing {}", path.display()))
}

fn save(pixmap: &Pixmap, path: &Path) -> Result<()> {
    pixmap
        .save_png(path)
        .with_context(|| format!("writing {}", path.display()))?;
    println!("wrote {}", display_rel(path));
    Ok(())
}

/// An .ico whose images are PNGs (read by Windows since Vista, at every size).
fn ico_file(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let count = images.len() as u16;
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&count.to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, png) in images {
        // 256 is written as 0.
        let side = if *size >= 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[side, side, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes()); // colour planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(png.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in images {
        out.extend_from_slice(png);
    }
    out
}

/// The written PNGs, read back from disk, at 1:1 on light and dark backgrounds: macOS on two
/// Dock-like strips, Windows and Linux on taskbar strips, and the small sizes again at 4×.
fn preview(app: &Path, out: &Path) -> Result<()> {
    let load = |path: PathBuf| {
        Pixmap::load_png(&path).with_context(|| format!("reading {}", path.display()))
    };
    let (width, height) = (1400, 1350);
    let mut sheet = Pixmap::new(width, height).context("sheet")?;
    sheet.fill(Color::from_rgba8(128, 128, 128, 255));
    let fill = |sheet: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, rgb: (u8, u8, u8)| {
        let mut paint = tiny_skia::Paint::default();
        paint.set_color_rgba8(rgb.0, rgb.1, rgb.2, 255);
        if let Some(rect) = Rect::from_xywh(x, y, w, h) {
            sheet.fill_rect(rect, &paint, Transform::identity(), None);
        }
    };
    let draw = |sheet: &mut Pixmap, icon: &Pixmap, x: f32, y: f32, zoom: f32| {
        let paint = PixmapPaint {
            quality: FilterQuality::Nearest,
            ..PixmapPaint::default()
        };
        let t = Transform::from_row(zoom, 0.0, 0.0, zoom, x, y);
        sheet.draw_pixmap(0, 0, icon.as_ref(), &paint, t, None);
    };

    // macOS: 256, 128 and 64 on a light and a dark Dock.
    let mac = app.join("macos");
    let mac_icons = [
        load(mac.join("icon-256.png"))?,
        load(mac.join("icon-128.png"))?,
        load(mac.join("icon-64.png"))?,
        load(mac.join("icon-32.png"))?,
        load(mac.join("icon-16.png"))?,
    ];
    for (row, bg) in [(0, (236, 236, 238)), (1, (44, 44, 46))] {
        let y = 20.0 + row as f32 * 300.0;
        fill(&mut sheet, 20.0, y, 1360.0, 280.0, bg);
        let mut x = 40.0;
        for icon in &mac_icons {
            let side = icon.width() as f32;
            draw(&mut sheet, icon, x, y + 140.0 - side / 2.0, 1.0);
            x += side + 30.0;
        }
    }

    // Windows and Linux: 16, 24, 32, 48 and 256 on black, dark grey, light grey and white strips.
    let sizes = [16, 24, 32, 48, 256];
    let flat: Vec<Pixmap> = sizes
        .iter()
        .map(|s| load(app.join(format!("icon-{s}.png"))))
        .collect::<Result<_>>()?;
    let strips = [(0, 0, 0), (32, 32, 32), (238, 238, 238), (255, 255, 255)];
    for (i, bg) in strips.iter().enumerate() {
        let x = 20.0 + i as f32 * 340.0;
        let y = 620.0;
        fill(&mut sheet, x, y, 330.0, 350.0, *bg);
        let mut cx = x + 16.0;
        for icon in &flat[..4] {
            let side = icon.width() as f32;
            draw(&mut sheet, icon, cx, y + 40.0 - side / 2.0, 1.0);
            cx += side + 20.0;
        }
        draw(&mut sheet, &flat[4], x + 37.0, y + 80.0, 1.0);
    }

    // The 16, 24 and 32 px files at 4× (nearest neighbour) on a dark and a light taskbar.
    for (i, bg) in [(32, 32, 32), (238, 238, 238)].iter().enumerate() {
        let x = 20.0 + i as f32 * 680.0;
        let y = 990.0;
        fill(&mut sheet, x, y, 670.0, 340.0, *bg);
        let mut cx = x + 20.0;
        for icon in &flat[..3] {
            draw(&mut sheet, icon, cx, y + 20.0, 4.0);
            cx += icon.width() as f32 * 4.0 + 30.0;
        }
    }

    sheet
        .save_png(out)
        .with_context(|| format!("writing {}", out.display()))?;
    println!("wrote {}", out.display());
    Ok(())
}
