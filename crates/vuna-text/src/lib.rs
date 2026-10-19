//! Words drawn to a picture with a transparent background, for the video editor's titles and
//! subtitles ([`vuna_videoedit::overlay::TextSpec`]). The picture lies over the video like any
//! other still picture, in the export and in the player alike, so what is drawn here is what
//! the viewer sees.
//!
//! **Layout** is parley's (the library Slint's own text uses): the system's fonts, a font that
//! has the glyphs a text needs when its own has not (Japanese included), line breaking of
//! Japanese and of words, alignment. **Glyphs** are drawn by swash into coverage planes; the
//! plate, the shadow, the outline and the letters are then put over each other in that order
//! and written as straight (not premultiplied) RGBA.
//!
//! **Sizes.** The text's own numbers are fractions of the picture ([`TextSpec::size`] of its
//! height, [`TextSpec::max_width`] of its width), so a picture of any size gets the same look.
//! A drawn picture is as big as the text needs, plus the room its outline, shadow and plate take.
//!
//! **Files.** [`draw_to`] keeps pictures in a folder under a name made from what they were
//! drawn from, so the same text is drawn once and an edit leaves the old file for the cleanup.

mod planes;

use parley::{
    Alignment, AlignmentOptions, FontContext, FontFamily, FontStyle, FontWeight, Layout,
    LayoutContext, LineHeight, PositionedLayoutItem, StyleProperty,
};
use planes::Plane;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use swash::FontRef;
use swash::scale::image::Content;
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::zeno::{Angle, Format, Transform, Vector};
use vuna_videoedit::overlay::{Align, TextSpec};

/// Changes when the way text is drawn does, so pictures drawn by an older build are not reused.
const LOOK: u32 = 1;

/// A drawn text: straight RGBA, row by row.
#[derive(Clone, Debug, PartialEq)]
pub struct Rendered {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// A picture kept in a file.
#[derive(Clone, Debug, PartialEq)]
pub struct Drawn {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

/// The fonts, and the scratch space layout and drawing reuse.
struct Engine {
    fonts: FontContext,
    layouts: LayoutContext<()>,
    scale: ScaleContext,
}

fn engine() -> &'static Mutex<Engine> {
    static ENGINE: OnceLock<Mutex<Engine>> = OnceLock::new();
    ENGINE.get_or_init(|| {
        Mutex::new(Engine {
            fonts: FontContext::new(),
            layouts: LayoutContext::new(),
            scale: ScaleContext::new(),
        })
    })
}

/// Finds the system's fonts now (a moment, the first time), so the first text drawn does not
/// wait for them. Call it from a worker.
pub fn warm_up() {
    let _ = families();
}

/// The names of the font families the system has, sorted, each once.
pub fn families() -> Vec<String> {
    let Ok(mut e) = engine().lock() else {
        return Vec::new();
    };
    let mut names: Vec<String> = e
        .fonts
        .collection
        .family_names()
        .map(str::to_string)
        // Hidden system families start with a dot or a percent sign.
        .filter(|n| !n.starts_with(['.', '%']) && !n.is_empty())
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

/// The locale a text is best drawn for: Japanese when it has kana, Korean with hangul, else the
/// `ui` locale (a Han-only text has no language of its own).
fn locale_of(text: &str, ui: Option<&str>) -> Option<&'static str> {
    let has = |lo: u32, hi: u32| text.chars().any(|c| (lo..=hi).contains(&(c as u32)));
    if has(0x3040, 0x30FF) {
        return Some("ja");
    }
    if has(0xAC00, 0xD7AF) || has(0x1100, 0x11FF) {
        return Some("ko");
    }
    match ui.map(|l| l.split(['-', '_']).next().unwrap_or(l)) {
        Some("ja") => Some("ja"),
        Some("ko") => Some("ko"),
        Some("zh") => Some("zh"),
        _ => None,
    }
}

/// The text of `spec` drawn for pictures of `frame` (width, height) pixels. `ui` is the
/// language of the app (it decides which font a text of Han characters alone gets). `None`
/// when there is nothing to draw (no words, nothing visible) or no font can be had.
pub fn render(spec: &TextSpec, frame: (u32, u32), ui: Option<&str>) -> Option<Rendered> {
    if !spec.is_drawable() || frame.0 == 0 || frame.1 == 0 {
        return None;
    }
    let mut spec = spec.clone();
    spec.normalise();
    let fs = (spec.size * f64::from(frame.1)).clamp(4.0, 4000.0) as f32;
    let mut guard = engine().lock().ok()?;
    let e = &mut *guard;

    // ---- the layout ----
    let family = if spec.family.trim().is_empty() || spec.family.contains('"') {
        "system-ui".to_string()
    } else {
        // The family asked for, then any: a font another computer does not have is replaced.
        format!("\"{}\", system-ui", spec.family.trim())
    };
    let mut builder = e
        .layouts
        .ranged_builder(&mut e.fonts, &spec.text, 1.0, true);
    builder.push_default(StyleProperty::FontSize(fs));
    builder.push_default(StyleProperty::FontFamily(FontFamily::from(family.as_str())));
    builder.push_default(StyleProperty::FontWeight(if spec.bold {
        FontWeight::BOLD
    } else {
        FontWeight::NORMAL
    }));
    builder.push_default(StyleProperty::FontStyle(if spec.italic {
        FontStyle::Italic
    } else {
        FontStyle::Normal
    }));
    builder.push_default(StyleProperty::LineHeight(LineHeight::FontSizeRelative(
        spec.line_height as f32,
    )));
    if let Some(l) = locale_of(&spec.text, ui).and_then(|l| parley::Language::parse(l).ok()) {
        builder.push_default(StyleProperty::Locale(Some(l)));
    }
    let mut layout: Layout<()> = builder.build(&spec.text);
    let wrap = (spec.max_width > 0.0).then(|| (spec.max_width * f64::from(frame.0)) as f32);
    layout.break_all_lines(wrap);
    if wrap.is_some() {
        // The lines are aligned within the width they were broken at: broken again at the width
        // of the widest line (the same lines), the picture is as wide as the text.
        layout.break_all_lines(Some(layout.width().ceil() + 1.0));
    }
    layout.align(
        match spec.align {
            Align::Left => Alignment::Left,
            Align::Right => Alignment::Right,
            Align::Center => Alignment::Center,
        },
        AlignmentOptions {
            align_when_overflowing: true,
        },
    );
    let (lw, lh) = (
        layout.width().ceil().max(1.0),
        layout.height().ceil().max(1.0),
    );

    // ---- the room around the letters ----
    let outline = spec
        .outline
        .filter(|o| o.rgba[3] > 0 && o.width > 0.0)
        .map(|o| (o.width as f32 * fs, o.rgba));
    let shadow = spec.shadow.filter(|s| s.rgba[3] > 0).map(|s| {
        (
            s.dx as f32 * fs,
            s.dy as f32 * fs,
            s.blur as f32 * fs,
            s.rgba,
        )
    });
    let plate = spec.plate.filter(|p| p.rgba[3] > 0);
    let reach = outline.map_or(0.0, |o| o.0)
        + shadow.map_or(0.0, |s| s.0.abs().max(s.1.abs()) + 2.0 * s.2)
        + 2.0;
    let pad = plate.map_or(0.0, |p| p.pad as f32 * fs);
    let margin = (reach + pad).ceil();
    let (w, h) = (lw + 2.0 * margin, lh + 2.0 * margin);
    // A picture no ffmpeg or screen could use is not made: shrink to what fits.
    if w > 16000.0 || h > 16000.0 || w * h > 16_000_000.0 {
        return None;
    }
    let (w, h) = (w as usize, h as usize);
    let (ox, oy) = (margin, margin);

    // ---- the letters' coverage, and the colour glyphs ----
    let mut cover = Plane::new(w, h);
    let mut colour: Vec<f32> = Vec::new();
    let mut any_colour = false;
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(run) = item else {
                continue;
            };
            let r = run.run();
            let font = r.font();
            let Some(font_ref) = FontRef::from_index(font.data.data(), font.index as usize) else {
                continue;
            };
            let mut scaler = e
                .scale
                .builder(font_ref)
                .size(r.font_size())
                .hint(false)
                .normalized_coords(r.normalized_coords())
                .build();
            let synth = r.synthesis();
            for g in run.positioned_glyphs() {
                let (gx, gy) = (ox + g.x, oy + g.y);
                let (ix, iy) = (gx.floor(), gy.floor());
                let mut render = Render::new(&[
                    Source::ColorOutline(0),
                    Source::ColorBitmap(StrikeWith::BestFit),
                    Source::Outline,
                ]);
                render
                    .format(Format::Alpha)
                    .offset(Vector::new(gx - ix, gy - iy));
                if synth.embolden() {
                    render.embolden(fs / 28.0);
                }
                if let Some(skew) = synth.skew() {
                    render.transform(Some(Transform::skew(
                        Angle::from_degrees(skew),
                        Angle::from_degrees(0.0),
                    )));
                }
                let Some(img) = render.render(&mut scaler, g.id as u16) else {
                    continue;
                };
                let p = img.placement;
                let (left, top) = (ix as i64 + i64::from(p.left), iy as i64 - i64::from(p.top));
                match img.content {
                    Content::Mask => {
                        cover.blit(left, top, p.width as usize, p.height as usize, &img.data)
                    }
                    Content::Color => {
                        any_colour = true;
                        if colour.is_empty() {
                            colour = vec![0f32; w * h * 4];
                        }
                        blit_colour(
                            &mut colour,
                            (w, h),
                            (left, top),
                            (p.width as usize, p.height as usize),
                            &img.data,
                        );
                    }
                    Content::SubpixelMask => {}
                }
            }
        }
    }

    // ---- the layers, from the back ----
    let mut out = vec![0f32; w * h * 4];
    if let Some(p) = plate {
        let r = (p.radius as f32 * fs).max(0.0);
        let (x0, y0) = (reach.ceil(), reach.ceil());
        let (x1, y1) = (w as f32 - reach.ceil(), h as f32 - reach.ceil());
        planes::rounded_plate(&mut out, (w, h), (x0, y0, x1, y1), r, p.rgba);
    }
    let silhouette = {
        // The letters with the line around them: what a shadow is cast by.
        match outline {
            Some((width, _)) => cover.dilated(width),
            None => cover.clone(),
        }
    };
    if let Some((dx, dy, blur, rgba)) = shadow {
        let mut s = silhouette.shifted(dx.round() as i64, dy.round() as i64);
        s.blur(blur);
        s.paint(&mut out, rgba);
    }
    if let Some((_, rgba)) = outline {
        silhouette.paint(&mut out, rgba);
    }
    cover.paint(&mut out, spec.color);
    if any_colour {
        planes::over_premultiplied(&mut out, &colour);
    }
    Some(Rendered {
        width: w as u32,
        height: h as u32,
        rgba: planes::to_straight(&out),
    })
}

/// A colour glyph (straight RGBA) put into the premultiplied layer, over what is there.
fn blit_colour(
    layer: &mut [f32],
    (w, h): (usize, usize),
    (left, top): (i64, i64),
    (gw, gh): (usize, usize),
    data: &[u8],
) {
    for gy in 0..gh {
        for gx in 0..gw {
            let (x, y) = (left + gx as i64, top + gy as i64);
            if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
                continue;
            }
            let s = &data[(gy * gw + gx) * 4..][..4];
            let a = f32::from(s[3]) / 255.0;
            if a <= 0.0 {
                continue;
            }
            let d = &mut layer[(y as usize * w + x as usize) * 4..][..4];
            for k in 0..3 {
                d[k] = f32::from(s[k]) / 255.0 * a + d[k] * (1.0 - a);
            }
            d[3] = a + d[3] * (1.0 - a);
        }
    }
}

/// A name for what a picture was drawn from (the text, its look, the picture it is drawn for).
fn key(spec: &TextSpec, frame: (u32, u32), ui: Option<&str>) -> String {
    let json = serde_json_like(spec);
    // FNV-1a, 64 bit: stable between runs and builds, which is all a file name needs.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in json
        .bytes()
        .chain(format!("|{}x{}|{}|{LOOK}", frame.0, frame.1, ui.unwrap_or("")).bytes())
    {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("text-{h:016x}.png")
}

/// The spec as the edit file has it.
fn serde_json_like(spec: &TextSpec) -> String {
    serde_json::to_string(spec).unwrap_or_default()
}

/// Draws `spec` for pictures of `frame` pixels into a file in `dir` (made when missing), unless
/// the same text was drawn there already. `None` when there is nothing to draw.
pub fn draw_to(
    dir: &Path,
    spec: &TextSpec,
    frame: (u32, u32),
    ui: Option<&str>,
) -> io::Result<Option<Drawn>> {
    let path = dir.join(key(spec, frame, ui));
    if let Ok(size) = png_size(&path) {
        return Ok(Some(Drawn {
            path,
            width: size.0,
            height: size.1,
        }));
    }
    let Some(r) = render(spec, frame, ui) else {
        return Ok(None);
    };
    std::fs::create_dir_all(dir)?;
    write_png(&path, &r)?;
    Ok(Some(Drawn {
        path,
        width: r.width,
        height: r.height,
    }))
}

/// The size of a PNG file, read from its header.
fn png_size(path: &Path) -> io::Result<(u32, u32)> {
    let decoder = png::Decoder::new(io::BufReader::new(std::fs::File::open(path)?));
    let reader = decoder.read_info().map_err(io::Error::other)?;
    let info = reader.info();
    Ok((info.width, info.height))
}

/// Writes `r` as a PNG: to a temporary name in the folder and renamed, so a file under its
/// name is always whole.
pub fn write_png(path: &Path, r: &Rendered) -> io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    {
        let file = std::fs::File::create(&tmp)?;
        let mut enc = png::Encoder::new(io::BufWriter::new(file), r.width, r.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut w = enc.write_header().map_err(io::Error::other)?;
        w.write_image_data(&r.rgba).map_err(io::Error::other)?;
        w.finish().map_err(io::Error::other)?;
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Removes the pictures in `dir` that were last used before `keep_after` (a time) and are not
/// in `keep`; errors are left alone: it is a cleanup.
pub fn remove_old(dir: &Path, keep: &[PathBuf], older_than: std::time::Duration) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for e in read.flatten() {
        let p = e.path();
        let ours = p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("text-") && (n.ends_with(".png") || n.contains(".tmp")));
        if !ours || keep.contains(&p) {
            continue;
        }
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > older_than);
        if old {
            let _ = std::fs::remove_file(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_videoedit::overlay::{Outline, Plate, Shadow};

    fn alpha_at(r: &Rendered, x: usize, y: usize) -> u8 {
        r.rgba[(y * r.width as usize + x) * 4 + 3]
    }

    fn opaque_pixels(r: &Rendered) -> usize {
        r.rgba.chunks(4).filter(|p| p[3] > 128).count()
    }

    #[test]
    fn words_are_drawn_on_a_transparent_background() {
        let r = render(&TextSpec::title("Hello"), (1280, 720), None).expect("drawn");
        assert_eq!(r.rgba.len(), (r.width * r.height * 4) as usize);
        // 11 % of 720 px tall letters, five of them: wider than tall, not tiny.
        assert!(
            r.width > 150 && r.height > 60 && r.width < 1280,
            "{}x{}",
            r.width,
            r.height
        );
        assert_eq!(alpha_at(&r, 0, 0), 0, "the corner is clear");
        assert!(opaque_pixels(&r) > 1500, "white letters");
        // White letters (the shadow around them is dark).
        let whites = r
            .rgba
            .chunks(4)
            .filter(|p| p[3] > 250 && p[0] > 240)
            .count();
        assert!(whites > 1000, "{whites}");
    }

    #[test]
    fn the_size_follows_the_picture_and_lines_wrap() {
        let small = render(&TextSpec::title("Hello"), (640, 360), None).unwrap();
        let big = render(&TextSpec::title("Hello"), (1280, 720), None).unwrap();
        let k = f64::from(big.height) / f64::from(small.height);
        assert!(
            (1.8..2.2).contains(&k),
            "twice the picture, twice the text: {k}"
        );
        // A long text wraps at the width asked for.
        let long = TextSpec {
            text: "the quick brown fox jumps over the lazy dog ".repeat(4),
            max_width: 0.5,
            ..TextSpec::default()
        };
        let r = render(&long, (1000, 500), None).unwrap();
        assert!(r.width <= 520, "wrapped at half of 1000: {}", r.width);
        assert!(r.height > 3 * 30, "several lines: {}", r.height);
        let one = render(
            &TextSpec {
                max_width: 0.0,
                ..long
            },
            (1000, 500),
            None,
        )
        .unwrap();
        assert!(one.width > 1000, "not wrapped: {}", one.width);
    }

    #[test]
    fn outline_shadow_and_plate_add_to_the_picture() {
        let plain = TextSpec {
            text: "Mm".into(),
            ..TextSpec::default()
        };
        let a = render(&plain, (1280, 720), None).unwrap();
        let outlined = TextSpec {
            outline: Some(Outline {
                width: 0.1,
                rgba: [0, 0, 0, 255],
            }),
            ..plain.clone()
        };
        let b = render(&outlined, (1280, 720), None).unwrap();
        assert!(b.width > a.width && opaque_pixels(&b) > opaque_pixels(&a) * 3 / 2);
        // The line is dark, the letters keep their colour.
        let dark = b.rgba.chunks(4).filter(|p| p[3] > 250 && p[0] < 20).count();
        assert!(dark > 200, "{dark}");
        let shadowed = TextSpec {
            shadow: Some(Shadow {
                dx: 0.1,
                dy: 0.1,
                blur: 0.1,
                rgba: [0, 0, 0, 200],
            }),
            ..plain.clone()
        };
        let c = render(&shadowed, (1280, 720), None).unwrap();
        assert!(c.height > a.height, "room for the shadow");
        let soft = c
            .rgba
            .chunks(4)
            .filter(|p| p[3] > 10 && p[3] < 200 && p[0] < 30)
            .count();
        assert!(soft > 100, "a soft shadow: {soft}");
        let plated = TextSpec {
            plate: Some(Plate {
                rgba: [200, 0, 0, 255],
                pad: 0.5,
                radius: 0.3,
            }),
            ..plain
        };
        let d = render(&plated, (1280, 720), None).unwrap();
        let reds = d
            .rgba
            .chunks(4)
            .filter(|p| p[3] == 255 && p[0] > 190 && p[1] < 10)
            .count();
        assert!(reds > 5000, "a red plate: {reds}");
        // Its corners are rounded: the very corner of the plate is clear.
        assert!(alpha_at(&d, 4, 4) < 255);
    }

    #[test]
    fn nothing_to_draw_is_none() {
        assert!(render(&TextSpec::default(), (1280, 720), None).is_none());
        assert!(render(&TextSpec::title("  "), (1280, 720), None).is_none());
        assert!(render(&TextSpec::title("x"), (0, 720), None).is_none());
    }

    #[test]
    fn japanese_has_a_font_to_be_drawn_in() {
        // Only where the system has a font for it; the machines this is built on do.
        let names = families();
        let has_cjk = names.iter().any(|n| {
            [
                "Hiragino",
                "Noto Sans CJK",
                "Noto Sans JP",
                "Yu Gothic",
                "Meiryo",
                "PingFang",
            ]
            .iter()
            .any(|c| n.contains(c))
        });
        if !has_cjk {
            eprintln!("SKIPPED: no Japanese font");
            return;
        }
        let ja = render(
            &TextSpec::subtitle("日本語の字幕です"),
            (1280, 720),
            Some("ja"),
        )
        .unwrap();
        // Eight characters of about 40 px: not eight empty boxes (which would be hollow and
        // thin) but ink.
        assert!(ja.width > 8 * 30, "{}", ja.width);
        assert!(opaque_pixels(&ja) > 3000, "{}", opaque_pixels(&ja));
    }

    #[test]
    fn a_family_that_is_not_there_falls_back() {
        let spec = TextSpec {
            family: "No Such Family Anywhere".into(),
            ..TextSpec::title("Hello")
        };
        let r = render(&spec, (1280, 720), None).unwrap();
        assert!(opaque_pixels(&r) > 1500);
    }

    #[test]
    fn a_picture_is_drawn_once_to_a_file_named_by_what_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let spec = TextSpec::title("Cached");
        let a = draw_to(dir.path(), &spec, (1280, 720), None)
            .unwrap()
            .unwrap();
        assert!(a.path.is_file());
        let made = std::fs::metadata(&a.path).unwrap().modified().unwrap();
        let b = draw_to(dir.path(), &spec, (1280, 720), None)
            .unwrap()
            .unwrap();
        assert_eq!((&a.path, a.width, a.height), (&b.path, b.width, b.height));
        assert_eq!(
            std::fs::metadata(&b.path).unwrap().modified().unwrap(),
            made
        );
        // Another text, another picture; another picture size too.
        let c = draw_to(dir.path(), &TextSpec::title("Other"), (1280, 720), None)
            .unwrap()
            .unwrap();
        assert_ne!(a.path, c.path);
        let d = draw_to(dir.path(), &spec, (640, 360), None)
            .unwrap()
            .unwrap();
        assert_ne!(a.path, d.path);
        assert!(
            draw_to(dir.path(), &TextSpec::default(), (1280, 720), None)
                .unwrap()
                .is_none()
        );
        // Whole PNG with an alpha channel.
        let decoder = png::Decoder::new(io::BufReader::new(std::fs::File::open(&a.path).unwrap()));
        let reader = decoder.read_info().unwrap();
        assert_eq!(reader.info().color_type, png::ColorType::Rgba);
        // The cleanup takes what is old and not asked to be kept.
        remove_old(
            dir.path(),
            std::slice::from_ref(&a.path),
            std::time::Duration::ZERO,
        );
        assert!(a.path.is_file() && !c.path.is_file() && !d.path.is_file());
    }

    #[test]
    fn the_language_picks_a_locale() {
        assert_eq!(locale_of("ひらがな", None), Some("ja"));
        assert_eq!(locale_of("한국어", None), Some("ko"));
        assert_eq!(locale_of("日本", Some("ja-JP")), Some("ja"));
        assert_eq!(locale_of("日本", Some("en")), None);
        assert_eq!(locale_of("abc", Some("en")), None);
    }

    /// Writes samples to the folder in `VUNA_TEXT_DUMP`, to be looked at (does nothing without).
    #[test]
    fn samples_for_the_eye() {
        let Ok(dir) = std::env::var("VUNA_TEXT_DUMP") else {
            return;
        };
        let dir = Path::new(&dir);
        std::fs::create_dir_all(dir).unwrap();
        let specs = [
            ("title", TextSpec::title("Rust で作る動画編集")),
            (
                "subtitle",
                TextSpec::subtitle(
                    "これは字幕のテストです。長い文章は自動的に折り返されます。This is a subtitle test.",
                ),
            ),
            ("label", TextSpec::label("講師: 山田 太郎\nUdemy 講座")),
            (
                "italic",
                TextSpec {
                    italic: true,
                    bold: true,
                    ..TextSpec::title("Italic Bold")
                },
            ),
        ];
        for (name, spec) in specs {
            let r = render(&spec, (1280, 720), Some("ja")).unwrap();
            write_png(&dir.join(format!("{name}.png")), &r).unwrap();
        }
    }
}
