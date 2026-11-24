//! Text styles kept apart from any text: the look of a [`TextSpec`] (font, size, colours, the
//! line around the letters, the shadow, the plate behind them, alignment and spacing) under a
//! name, so it can be put on another text, saved, and passed between computers and programs.
//!
//! **The file is CSS.** One rule per style, with the properties a web page would use for the
//! same look, so a style can be read and written by hand and pasted from or into a web page:
//!
//! ```css
//! .subtitle-box {
//!   --vuna-name: "Subtitle on a box";
//!   font-family: "Hiragino Sans";
//!   font-weight: bold;
//!   font-size: 5.5vh;
//!   color: #ffffff;
//!   background-color: rgba(0, 0, 0, 0.6);
//!   padding: 0.3em;
//!   border-radius: 0.2em;
//!   text-align: center;
//! }
//! ```
//!
//! Sizes follow the picture as the editor's own numbers do: `vh` is a hundredth of the
//! picture's height (the letters), `vw` of its width (where lines wrap), and `em` is the
//! letters' size (the line, the shadow, the plate). `px` and `pt` are read as on a picture
//! 1080 pixels high, which is what a style made for an HD video means by them. What the file
//! does not say keeps the editor's default; a property it does not know is left out, and
//! said so in the import's notes.
//!
//! ASS subtitles (`[V4+ Styles]`, what Aegisub, ffmpeg and many subtitle tools write) are read
//! too: their font, size, colours, outline, shadow and the opaque box of `BorderStyle=3`.

use super::text::{Align, Outline, Plate, Shadow, TextSpec};

/// The height of the picture `px` and `pt` mean.
const REFERENCE_HEIGHT: f64 = 1080.0;

/// A look under a name. `look.text` is empty: a style carries no words.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub name: String,
    pub look: TextSpec,
}

impl TextStyle {
    /// The look of `spec` under `name`, without its words.
    pub fn from_spec(name: impl Into<String>, spec: &TextSpec) -> TextStyle {
        let mut look = spec.clone();
        look.text.clear();
        look.normalise();
        TextStyle {
            name: name.into(),
            look,
        }
    }

    /// `spec` with this look: its words are kept.
    pub fn applied_to(&self, spec: &TextSpec) -> TextSpec {
        let mut out = self.look.clone();
        out.text = spec.text.clone();
        out.normalise();
        out
    }
}

/// What an import found: the styles, and what it could not take in (one line each).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Imported {
    pub styles: Vec<TextStyle>,
    pub notes: Vec<String>,
}

/// Reads a style file by what it holds: ASS subtitles when it has a `[V4+ Styles]` (or
/// `[V4 Styles]`) section, CSS otherwise.
pub fn import(src: &str) -> Imported {
    let lower = src.to_ascii_lowercase();
    if lower.contains("[v4+ styles]") || lower.contains("[v4 styles]") {
        from_ass(src)
    } else {
        from_css(src)
    }
}

// ---- CSS out ----

/// The styles as a CSS file (see the module's notes).
pub fn to_css(styles: &[TextStyle]) -> String {
    let mut out = String::from(
        "/* Text styles from vuna. Sizes: vh = % of the picture's height, vw = % of its width,\n   em = the letters' size. */\n",
    );
    let mut used = Vec::new();
    for s in styles {
        let class = unique_class(&s.name, &mut used);
        out.push('\n');
        out.push_str(&format!(".{class} {{\n"));
        out.push_str(&format!("  --vuna-name: {};\n", quote(&s.name)));
        let l = &s.look;
        let family = if l.family.is_empty() {
            "system-ui".to_owned()
        } else {
            quote(&l.family)
        };
        out.push_str(&format!("  font-family: {family};\n"));
        out.push_str(&format!(
            "  font-weight: {};\n",
            if l.bold { "bold" } else { "normal" }
        ));
        out.push_str(&format!(
            "  font-style: {};\n",
            if l.italic { "italic" } else { "normal" }
        ));
        out.push_str(&format!("  font-size: {}vh;\n", num(l.size * 100.0)));
        out.push_str(&format!("  color: {};\n", css_color(l.color)));
        out.push_str(&format!(
            "  text-align: {};\n",
            match l.align {
                Align::Left => "left",
                Align::Right => "right",
                Align::Center => "center",
            }
        ));
        out.push_str(&format!("  line-height: {};\n", num(l.line_height)));
        if l.max_width > 0.0 {
            out.push_str(&format!("  max-width: {}vw;\n", num(l.max_width * 100.0)));
        } else {
            out.push_str("  max-width: none;\n");
        }
        match l.outline {
            Some(o) => out.push_str(&format!(
                "  -webkit-text-stroke: {}em {};\n",
                num(o.width),
                css_color(o.rgba)
            )),
            None => out.push_str("  -webkit-text-stroke: 0;\n"),
        }
        match l.shadow {
            Some(sh) => out.push_str(&format!(
                "  text-shadow: {}em {}em {}em {};\n",
                num(sh.dx),
                num(sh.dy),
                num(sh.blur),
                css_color(sh.rgba)
            )),
            None => out.push_str("  text-shadow: none;\n"),
        }
        match l.plate {
            Some(p) => {
                out.push_str(&format!("  background-color: {};\n", css_color(p.rgba)));
                out.push_str(&format!("  padding: {}em;\n", num(p.pad)));
                out.push_str(&format!("  border-radius: {}em;\n", num(p.radius)));
            }
            None => out.push_str("  background-color: transparent;\n"),
        }
        out.push_str("}\n");
    }
    out
}

/// A class name from a style's name: letters, digits and `-` (others become `-`), not empty,
/// not starting with a digit, and not one used before in the file.
fn unique_class(name: &str, used: &mut Vec<String>) -> String {
    let mut base: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while base.contains("--") {
        base = base.replace("--", "-");
    }
    let mut base = base.trim_matches('-').to_owned();
    if base.is_empty() || base.starts_with(|c: char| c.is_ascii_digit()) {
        base = format!("style-{base}").trim_end_matches('-').to_owned();
    }
    let mut class = base.clone();
    let mut n = 2;
    while used.contains(&class) {
        class = format!("{base}-{n}");
        n += 1;
    }
    used.push(class.clone());
    class
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// A number without trailing zeros, at most four decimals.
fn num(v: f64) -> String {
    let s = format!("{:.4}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".to_owned()
    } else {
        s.to_owned()
    }
}

fn css_color(c: [u8; 4]) -> String {
    if c[3] == 255 {
        format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
    } else {
        format!(
            "rgba({}, {}, {}, {})",
            c[0],
            c[1],
            c[2],
            num(f64::from(c[3]) / 255.0)
        )
    }
}

// ---- CSS in ----

/// Reads styles from CSS: every rule is one, named by its `--vuna-name` or else its selector.
pub fn from_css(src: &str) -> Imported {
    let src = strip_comments(src);
    let mut out = Imported::default();
    let mut rest = src.as_str();
    while let Some(open) = rest.find('{') {
        let selector = rest[..open].trim();
        let Some(close) = rest[open..].find('}') else {
            out.notes
                .push(format!("{selector}: the rule has no closing brace"));
            break;
        };
        let body = &rest[open + 1..open + close];
        rest = &rest[open + close + 1..];
        // An at-rule (@media, @font-face) holds no text style of its own.
        if selector.starts_with('@') {
            continue;
        }
        let first = selector.split(',').next().unwrap_or("").trim();
        let fallback = first
            .rsplit(|c: char| c.is_whitespace() || c == '>')
            .next()
            .unwrap_or(first)
            .trim_start_matches(['.', '#'])
            .to_owned();
        let (style, notes) = css_rule(body, fallback);
        out.notes.extend(notes);
        if let Some(style) = style {
            out.styles.push(style);
        }
    }
    if out.styles.is_empty() && out.notes.is_empty() {
        out.notes.push("no style was found in the file".to_owned());
    }
    out
}

fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        match rest[start + 2..].find("*/") {
            Some(end) => rest = &rest[start + 2 + end + 2..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Splits `s` at `sep` where it is not inside quotes or brackets.
fn split_top(s: &str, sep: impl Fn(char) -> bool) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let (mut depth, mut quote) = (0i32, None::<char>);
    for c in s.chars() {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == q {
                    quote = None;
                }
                continue;
            }
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                cur.push(c);
                continue;
            }
            None => {}
        }
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth == 0 && sep(c) {
            if !cur.trim().is_empty() {
                parts.push(cur.trim().to_owned());
            }
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    if !cur.trim().is_empty() {
        parts.push(cur.trim().to_owned());
    }
    parts
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    let inner = if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    };
    inner.replace("\\\"", "\"").replace("\\\\", "\\")
}

/// A length as the editor's number: `rel` is what `em` is a multiple of in the unit wanted
/// (the letters' size in pictures' heights for `px`), `per_vh` and `per_vw` what a `vh` and a
/// `vw` are in it. None when it is not a length of a unit known.
fn length(v: &str, em: f64, px: f64, vh: f64, vw: f64) -> Option<f64> {
    let v = v.trim().to_ascii_lowercase();
    let (n, unit) = split_unit(&v)?;
    match unit {
        "em" | "rem" => Some(n * em),
        "px" => Some(n * px),
        "pt" => Some(n * 4.0 / 3.0 * px),
        "vh" => Some(n * vh),
        "vw" => Some(n * vw),
        "" if n == 0.0 => Some(0.0),
        _ => None,
    }
}

fn split_unit(v: &str) -> Option<(f64, &str)> {
    let end = v
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_digit() || *c == '.' || *c == '-' || *c == '+'))
        .map(|(i, _)| i)
        .unwrap_or(v.len());
    let n: f64 = v[..end].parse().ok()?;
    n.is_finite().then_some((n, &v[end..]))
}

fn css_rule(body: &str, fallback: String) -> (Option<TextStyle>, Vec<String>) {
    let mut notes = Vec::new();
    let decls: Vec<(String, String)> = split_top(body, |c| c == ';')
        .into_iter()
        .filter_map(|d| {
            let (k, v) = d.split_once(':')?;
            Some((k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        })
        .collect();
    let mut look = TextSpec::default();
    let mut name = fallback;
    // The size comes first: the other lengths in px are fractions of it.
    if let Some((_, v)) = decls.iter().rev().find(|(k, _)| k == "font-size") {
        match length(v, look.size, 1.0 / REFERENCE_HEIGHT, 0.01, 0.01) {
            Some(n) if n > 0.0 => look.size = n,
            _ => notes.push(format!("{name}: font-size {v} is not a size it can use")),
        }
    }
    let px_em = 1.0 / (look.size * REFERENCE_HEIGHT);
    let (mut plate_color, mut pad, mut radius) = (None, None, None);
    for (k, v) in &decls {
        let lower = v.to_ascii_lowercase();
        let bad = |notes: &mut Vec<String>, name: &str| {
            notes.push(format!("{name}: {k}: {v} was not understood"));
        };
        match k.as_str() {
            "--vuna-name" => name = unquote(v),
            "font-size" => {}
            "font-family" => {
                let first = split_top(v, |c| c == ',')
                    .into_iter()
                    .next()
                    .map(|f| unquote(&f))
                    .unwrap_or_default();
                let generic = [
                    "system-ui",
                    "sans-serif",
                    "serif",
                    "monospace",
                    "cursive",
                    "fantasy",
                    "-apple-system",
                ];
                look.family = if generic.contains(&first.to_ascii_lowercase().as_str()) {
                    String::new()
                } else {
                    first
                };
            }
            "font-weight" => {
                look.bold = match lower.as_str() {
                    "bold" | "bolder" => true,
                    "normal" | "lighter" => false,
                    n => n.parse::<f64>().map(|w| w >= 600.0).unwrap_or(false),
                }
            }
            "font-style" => look.italic = lower == "italic" || lower.starts_with("oblique"),
            "color" => match parse_color(v) {
                Some(c) => look.color = c,
                None => bad(&mut notes, &name),
            },
            "text-align" => {
                look.align = match lower.as_str() {
                    "left" | "start" | "justify" => Align::Left,
                    "right" | "end" => Align::Right,
                    _ => Align::Center,
                }
            }
            "line-height" => {
                let n = if let Ok(n) = lower.parse::<f64>() {
                    Some(n)
                } else if let Some(p) = lower.strip_suffix('%') {
                    p.trim().parse::<f64>().ok().map(|p| p / 100.0)
                } else {
                    length(&lower, 1.0, px_em, f64::NAN, f64::NAN).filter(|n| n.is_finite())
                };
                match n {
                    Some(n) => look.line_height = n,
                    None => bad(&mut notes, &name),
                }
            }
            "max-width" | "width" => {
                if lower == "none" || lower == "auto" {
                    look.max_width = 0.0;
                } else if let Some(p) = lower.strip_suffix('%') {
                    match p.trim().parse::<f64>() {
                        Ok(p) => look.max_width = p / 100.0,
                        Err(_) => bad(&mut notes, &name),
                    }
                } else {
                    match length(&lower, f64::NAN, 1.0 / 1920.0, f64::NAN, 0.01) {
                        Some(n) if n.is_finite() => look.max_width = n,
                        _ => bad(&mut notes, &name),
                    }
                }
            }
            "-webkit-text-stroke" | "text-stroke" => {
                if lower == "0" || lower == "none" {
                    look.outline = None;
                } else {
                    let mut o = look.outline.unwrap_or(Outline {
                        width: 0.08,
                        rgba: [0, 0, 0, 255],
                    });
                    let mut ok = false;
                    for part in split_top(v, char::is_whitespace) {
                        if let Some(w) =
                            length(&part, 1.0, px_em, f64::NAN, f64::NAN).filter(|w| w.is_finite())
                        {
                            o.width = w;
                            ok = true;
                        } else if let Some(c) = parse_color(&part) {
                            o.rgba = c;
                            ok = true;
                        }
                    }
                    if ok {
                        look.outline = (o.width > 0.0).then_some(o);
                    } else {
                        bad(&mut notes, &name);
                    }
                }
            }
            "-webkit-text-stroke-width" => {
                match length(v, 1.0, px_em, f64::NAN, f64::NAN).filter(|w| w.is_finite()) {
                    Some(w) => {
                        let mut o = look.outline.unwrap_or(Outline {
                            width: w,
                            rgba: [0, 0, 0, 255],
                        });
                        o.width = w;
                        look.outline = (w > 0.0).then_some(o);
                    }
                    None => bad(&mut notes, &name),
                }
            }
            "-webkit-text-stroke-color" => match parse_color(v) {
                Some(c) => {
                    let mut o = look.outline.unwrap_or(Outline {
                        width: 0.08,
                        rgba: c,
                    });
                    o.rgba = c;
                    look.outline = Some(o);
                }
                None => bad(&mut notes, &name),
            },
            "text-shadow" => {
                if lower == "none" {
                    look.shadow = None;
                } else {
                    // Only the first shadow of a list.
                    let first = split_top(v, |c| c == ',')
                        .into_iter()
                        .next()
                        .unwrap_or_default();
                    let mut lens = Vec::new();
                    let mut color = None;
                    for part in split_top(&first, char::is_whitespace) {
                        if let Some(n) =
                            length(&part, 1.0, px_em, f64::NAN, f64::NAN).filter(|n| n.is_finite())
                        {
                            lens.push(n);
                        } else if let Some(c) = parse_color(&part) {
                            color = Some(c);
                        }
                    }
                    if lens.len() >= 2 {
                        look.shadow = Some(Shadow {
                            dx: lens[0],
                            dy: lens[1],
                            blur: lens.get(2).copied().unwrap_or(0.0),
                            rgba: color.unwrap_or([0, 0, 0, 255]),
                        });
                    } else {
                        bad(&mut notes, &name);
                    }
                }
            }
            "background-color" | "background" => {
                if lower == "none" || lower == "transparent" {
                    plate_color = Some(None);
                } else {
                    match split_top(v, char::is_whitespace)
                        .iter()
                        .find_map(|p| parse_color(p))
                    {
                        Some(c) => plate_color = Some(Some(c)),
                        None => bad(&mut notes, &name),
                    }
                }
            }
            "padding" => {
                let first = split_top(v, char::is_whitespace)
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                match length(&first, 1.0, px_em, f64::NAN, f64::NAN).filter(|n| n.is_finite()) {
                    Some(n) => pad = Some(n),
                    None => bad(&mut notes, &name),
                }
            }
            "border-radius" => {
                let first = split_top(v, char::is_whitespace)
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                match length(&first, 1.0, px_em, f64::NAN, f64::NAN).filter(|n| n.is_finite()) {
                    Some(n) => radius = Some(n),
                    None => bad(&mut notes, &name),
                }
            }
            other => notes.push(format!("{name}: {other} is not part of a text style here")),
        }
    }
    look.plate = match plate_color {
        Some(Some(c)) if c[3] > 0 => Some(Plate {
            rgba: c,
            pad: pad.unwrap_or(0.4),
            radius: radius.unwrap_or(0.0),
        }),
        _ => None,
    };
    look.normalise();
    let name = if name.trim().is_empty() {
        "Style".to_owned()
    } else {
        name.trim().to_owned()
    };
    (Some(TextStyle { name, look }), notes)
}

/// A CSS colour: `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb()`/`rgba()` (numbers or
/// percentages, the alpha 0 to 1 or a percentage), and a few names.
pub fn parse_color(v: &str) -> Option<[u8; 4]> {
    let v = v.trim().to_ascii_lowercase();
    if let Some(hex) = v.strip_prefix('#') {
        let digit = |i: usize| u8::from_str_radix(&hex[i..i + 1], 16).ok();
        let pair = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
        return match hex.len() {
            3 | 4 => {
                let mut c = [255u8; 4];
                for (i, slot) in c.iter_mut().enumerate().take(hex.len()) {
                    *slot = digit(i)? * 17;
                }
                Some(c)
            }
            6 => Some([pair(0)?, pair(2)?, pair(4)?, 255]),
            8 => Some([pair(0)?, pair(2)?, pair(4)?, pair(6)?]),
            _ => None,
        };
    }
    if let Some(args) = v
        .strip_prefix("rgba(")
        .or_else(|| v.strip_prefix("rgb("))
        .and_then(|r| r.strip_suffix(')'))
    {
        let parts: Vec<&str> = args
            .split([',', '/', ' '])
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() < 3 {
            return None;
        }
        let channel = |p: &str| -> Option<u8> {
            let n = match p.strip_suffix('%') {
                Some(p) => p.parse::<f64>().ok()? * 2.55,
                None => p.parse::<f64>().ok()?,
            };
            Some(n.round().clamp(0.0, 255.0) as u8)
        };
        let alpha = match parts.get(3) {
            None => 255,
            Some(p) => {
                let a = match p.strip_suffix('%') {
                    Some(p) => p.parse::<f64>().ok()? / 100.0,
                    None => p.parse::<f64>().ok()?,
                };
                (a.clamp(0.0, 1.0) * 255.0).round() as u8
            }
        };
        return Some([
            channel(parts[0])?,
            channel(parts[1])?,
            channel(parts[2])?,
            alpha,
        ]);
    }
    match v.as_str() {
        "white" => Some([255, 255, 255, 255]),
        "black" => Some([0, 0, 0, 255]),
        "red" => Some([255, 0, 0, 255]),
        "yellow" => Some([255, 255, 0, 255]),
        "transparent" => Some([0, 0, 0, 0]),
        _ => None,
    }
}

// ---- ASS in ----

/// Reads the styles of an ASS (or SSA v4) subtitle file. Sizes are in the script's pixels
/// (`PlayResY`, 288 when it is not given, as players take it).
pub fn from_ass(src: &str) -> Imported {
    let mut out = Imported::default();
    let mut play_res_y = 288.0;
    let mut in_styles = false;
    let mut format: Vec<String> = Vec::new();
    for raw in src.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            let section = line.to_ascii_lowercase();
            in_styles = section == "[v4+ styles]" || section == "[v4 styles]";
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if key == "playresy" {
            if let Ok(y) = value.trim().parse::<f64>()
                && y > 0.0
            {
                play_res_y = y;
            }
        } else if in_styles && key == "format" {
            format = value
                .split(',')
                .map(|f| f.trim().to_ascii_lowercase())
                .collect();
        } else if in_styles && key == "style" {
            let fields: Vec<(&str, &str)> = format
                .iter()
                .map(String::as_str)
                .zip(value.splitn(format.len().max(1), ',').map(str::trim))
                .collect();
            out.styles.push(ass_style(&fields, play_res_y));
        }
    }
    if out.styles.is_empty() {
        out.notes.push("no style was found in the file".to_owned());
    }
    out
}

fn ass_style(fields: &[(&str, &str)], play_res_y: f64) -> TextStyle {
    let get = |name: &str| fields.iter().find(|(k, _)| *k == name).map(|(_, v)| *v);
    let mut look = TextSpec::default();
    let name = get("name").unwrap_or("Default").to_owned();
    if let Some(f) = get("fontname") {
        look.family = f.trim_start_matches('@').to_owned();
    }
    let number = |k: &str| get(k).and_then(|v| v.parse::<f64>().ok());
    if let Some(size) = number("fontsize").filter(|s| *s > 0.0) {
        look.size = size / play_res_y;
    }
    look.bold = number("bold").is_some_and(|b| b != 0.0);
    look.italic = number("italic").is_some_and(|b| b != 0.0);
    if let Some(c) = get("primarycolour").and_then(ass_color) {
        look.color = c;
    }
    let px_em = 1.0 / (look.size * play_res_y);
    let outline_px = number("outline").unwrap_or(0.0);
    let shadow_px = number("shadow").unwrap_or(0.0);
    let outline_color = get("outlinecolour")
        .and_then(ass_color)
        .unwrap_or([0, 0, 0, 255]);
    let back_color = get("backcolour")
        .and_then(ass_color)
        .unwrap_or([0, 0, 0, 128]);
    let boxed = number("borderstyle") == Some(3.0);
    if boxed {
        // An opaque box: libass (mpv, ffmpeg) fills it with the back colour, and the outline's
        // width is its margin. Its corners are square.
        look.plate = Some(Plate {
            rgba: back_color,
            pad: (outline_px * px_em).max(0.1),
            radius: 0.0,
        });
    } else if outline_px > 0.0 {
        look.outline = Some(Outline {
            width: outline_px * px_em,
            rgba: outline_color,
        });
    }
    if shadow_px > 0.0 && !boxed {
        look.shadow = Some(Shadow {
            dx: shadow_px * px_em,
            dy: shadow_px * px_em,
            blur: 0.0,
            rgba: back_color,
        });
    }
    // Numpad positions: 1, 4, 7 left; 3, 6, 9 right (SSA's own numbers differ only above 3).
    look.align = match number("alignment").map(|a| a as i64) {
        Some(1 | 4 | 7) => Align::Left,
        Some(3 | 6 | 9) => Align::Right,
        _ => Align::Center,
    };
    look.normalise();
    TextStyle { name, look }
}

/// `&HAABBGGRR` (alpha 0 is opaque) or a decimal of the same, as ASS writes colours.
fn ass_color(v: &str) -> Option<[u8; 4]> {
    let v = v.trim();
    let n = if let Some(hex) = v
        .strip_prefix("&H")
        .or_else(|| v.strip_prefix("&h"))
        .map(|h| h.trim_end_matches('&'))
    {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        v.parse::<i64>().ok()? as u32
    };
    let [a, b, g, r] = n.to_be_bytes();
    Some([r, g, b, 255 - a])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn the_editors_three_looks_go_through_css_and_back() {
        let styles: Vec<TextStyle> = [
            ("Title", TextSpec::title("x")),
            ("Subtitle", TextSpec::subtitle("x")),
            ("Label on a plate", TextSpec::label("x")),
            ("字幕（箱）", TextSpec::label("x")),
        ]
        .into_iter()
        .map(|(n, s)| TextStyle::from_spec(n, &s))
        .collect();
        let css = to_css(&styles);
        let back = import(&css);
        assert!(back.notes.is_empty(), "{:?}", back.notes);
        assert_eq!(back.styles.len(), 4);
        for (a, b) in styles.iter().zip(&back.styles) {
            assert_eq!(a.name, b.name);
            let (x, y) = (&a.look, &b.look);
            assert!(close(x.size, y.size), "{} {} {}", a.name, x.size, y.size);
            assert_eq!(
                (x.bold, x.italic, x.align, x.color),
                (y.bold, y.italic, y.align, y.color)
            );
            assert!(close(x.line_height, y.line_height) && close(x.max_width, y.max_width));
            assert_eq!(x.outline.is_some(), y.outline.is_some());
            assert_eq!(x.shadow.is_some(), y.shadow.is_some());
            assert_eq!(x.plate.is_some(), y.plate.is_some());
            if let (Some(p), Some(q)) = (x.plate, y.plate) {
                assert!(close(p.pad, q.pad) && close(p.radius, q.radius));
                // The alpha goes through a two-decimal fraction.
                assert!(p.rgba[3].abs_diff(q.rgba[3]) <= 1 && p.rgba[..3] == q.rgba[..3]);
            }
            if let (Some(p), Some(q)) = (x.shadow, y.shadow) {
                assert!(close(p.dx, q.dx) && close(p.dy, q.dy) && close(p.blur, q.blur));
            }
        }
        // The class of a name with no ASCII letters is still a class.
        assert!(
            css.contains(".style {") || css.contains(".style-2 {"),
            "{css}"
        );
    }

    #[test]
    fn hand_written_css_is_read_as_a_web_page_would_mean_it() {
        let got = import(
            "/* a box for subtitles */\n\
             .sub-box, .other { font-family: 'Noto Sans JP', sans-serif; font-weight: 700;\n\
               font-size: 54px; color: #ff0; background: rgba(0,0,0,.6); padding: 10.8px 20px;\n\
               border-radius: 4px; text-shadow: 2px 2px 4px black; -webkit-text-stroke: 0.1em #000;\n\
               text-align: start; line-height: 140%; max-width: 80%; animation: spin 1s }",
        );
        assert_eq!(got.styles.len(), 1);
        let s = &got.styles[0];
        assert_eq!(s.name, "sub-box");
        let l = &s.look;
        assert_eq!(l.family, "Noto Sans JP");
        assert!(l.bold && !l.italic);
        assert!(close(l.size, 0.05), "{}", l.size);
        assert_eq!(l.color, [255, 255, 0, 255]);
        let p = l.plate.unwrap();
        assert_eq!(p.rgba, [0, 0, 0, 153]);
        // 10.8 px of a 54 px letter.
        assert!(close(p.pad, 0.2) && close(p.radius, 4.0 / 54.0));
        let sh = l.shadow.unwrap();
        assert!(close(sh.dx, 2.0 / 54.0) && close(sh.blur, 4.0 / 54.0));
        assert_eq!(sh.rgba, [0, 0, 0, 255]);
        assert!(close(l.outline.unwrap().width, 0.1));
        assert_eq!(l.align, Align::Left);
        assert!(close(l.line_height, 1.4) && close(l.max_width, 0.8));
        assert_eq!(got.notes.len(), 1, "{:?}", got.notes);
        assert!(got.notes[0].contains("animation"));
    }

    #[test]
    fn colours_in_every_css_form() {
        for (v, c) in [
            ("#fff", [255, 255, 255, 255]),
            ("#0008", [0, 0, 0, 136]),
            ("#102030", [16, 32, 48, 255]),
            ("#10203040", [16, 32, 48, 64]),
            ("rgb(1, 2, 3)", [1, 2, 3, 255]),
            ("rgba(1,2,3,0.5)", [1, 2, 3, 128]),
            ("rgb(100% 0% 0% / 50%)", [255, 0, 0, 128]),
            ("transparent", [0, 0, 0, 0]),
        ] {
            assert_eq!(parse_color(v), Some(c), "{v}");
        }
        assert_eq!(parse_color("#12"), None);
        assert_eq!(parse_color("hsl(0, 0%, 0%)"), None);
    }

    #[test]
    fn ass_styles_bring_their_font_colours_and_box() {
        let ass = "[Script Info]\nPlayResX: 1920\nPlayResY: 1080\n\n[V4+ Styles]\n\
            Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
            Style: Default,Arial,54,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,-1,0,0,0,100,100,0,0,1,2.7,0,2,10,10,40,1\n\
            Style: Box,Hiragino Sans,48,&H0000FFFF,&H000000FF,&H00000000,&H40202020,0,-1,0,0,100,100,0,0,3,9.6,0,7,10,10,40,1\n\n\
            [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n";
        let got = import(ass);
        assert!(got.notes.is_empty(), "{:?}", got.notes);
        let d = &got.styles[0].look;
        assert_eq!(got.styles[0].name, "Default");
        assert_eq!(d.family, "Arial");
        assert!(close(d.size, 0.05) && d.bold && !d.italic);
        assert_eq!(d.color, [255, 255, 255, 255]);
        assert!(close(d.outline.unwrap().width, 0.05));
        assert!(d.plate.is_none() && d.shadow.is_none());
        let b = &got.styles[1];
        assert_eq!(b.name, "Box");
        assert_eq!(b.look.color, [255, 255, 0, 255]);
        let p = b.look.plate.unwrap();
        assert_eq!(p.rgba, [32, 32, 32, 191]);
        assert!(close(p.pad, 0.2));
        assert!(b.look.italic && b.look.outline.is_none());
        assert_eq!(b.look.align, Align::Left);
    }

    #[test]
    fn a_style_keeps_the_words_it_is_put_on() {
        let style = TextStyle::from_spec("t", &TextSpec::title("not kept"));
        assert!(style.look.text.is_empty());
        let on = style.applied_to(&TextSpec::label("mine"));
        assert_eq!(on.text, "mine");
        assert!(on.bold && on.plate.is_none());
    }

    #[test]
    fn nothing_readable_says_so() {
        assert_eq!(import("hello").notes, ["no style was found in the file"]);
        assert!(import("").styles.is_empty());
    }
}
