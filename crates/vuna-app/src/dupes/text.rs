//! Text for the duplicates page: sizes, the facts of a copy and shortened folders.

use std::path::{Path, PathBuf};
use vuna_library::FileCopy;

/// "1.2 GB", "340 MB", "12 KB", "10 B" (powers of 1000, as macOS and most Linux file managers
/// count).
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// "8.5 Mbps" from bits per second.
pub fn format_bitrate(bits: u64) -> String {
    let mbps = bits as f64 / 1_000_000.0;
    if mbps >= 10.0 {
        format!("{mbps:.0} Mbps")
    } else if mbps >= 1.0 {
        format!("{mbps:.1} Mbps")
    } else {
        format!("{:.0} kbps", bits as f64 / 1000.0)
    }
}

/// mpv's codec names as people write them.
pub fn codec_name(codec: &str) -> String {
    match codec {
        "h264" => "H.264".into(),
        "hevc" => "HEVC".into(),
        "av1" => "AV1".into(),
        "vp9" => "VP9".into(),
        "vp8" => "VP8".into(),
        "mpeg4" => "MPEG-4".into(),
        "mpeg2video" => "MPEG-2".into(),
        "wmv3" | "vc1" => "VC-1".into(),
        // Photo formats arrive as the labels of `format_label`.
        "WebP" => "WebP".into(),
        "JPEG XL" => "JPEG XL".into(),
        other => other.to_uppercase(),
    }
}

/// How a picture format is written on the page.
pub fn format_label(format: vuna_image::Format) -> &'static str {
    use vuna_image::Format;
    match format {
        Format::Jpeg => "JPEG",
        Format::Png | Format::Apng => "PNG",
        Format::Gif => "GIF",
        Format::WebP => "WebP",
        Format::Bmp => "BMP",
        Format::Tiff => "TIFF",
        Format::Heic => "HEIC",
        Format::Avif => "AVIF",
        Format::Jxl => "JPEG XL",
        Format::Raw(_) => "RAW",
        Format::Svg => "SVG",
    }
}

/// The facts of a copy on one line, joined by middle dots: size, picture, bitrate, codec, date.
/// What is unknown is left out.
pub fn describe(copy: &FileCopy) -> String {
    let mut parts = vec![format_size(copy.size)];
    if let (Some(w), Some(h)) = (copy.info.width, copy.info.height) {
        parts.push(format!("{w}×{h}"));
    }
    if let Some(b) = copy.bitrate() {
        parts.push(format_bitrate(b));
    }
    if let Some(c) = &copy.info.codec {
        parts.push(codec_name(c));
    }
    if let Some(day) = modified_day(copy.mtime_ns) {
        parts.push(day);
    }
    parts.join(" · ")
}

/// The facts of a photo as two short lines for its tile: the picture (size in pixels and
/// format), then the file (size and date). What is unknown is left out.
pub fn describe_photo(copy: &FileCopy) -> (String, String) {
    let mut picture = Vec::new();
    if let (Some(w), Some(h)) = (copy.info.width, copy.info.height) {
        picture.push(format!("{w}×{h}"));
    }
    if let Some(c) = &copy.info.codec {
        picture.push(codec_name(c));
    }
    let mut file = vec![format_size(copy.size)];
    if let Some(day) = modified_day(copy.mtime_ns) {
        file.push(day);
    }
    (picture.join(" · "), file.join(" · "))
}

/// The modification day in the local time zone, `2026-09-28`.
pub fn modified_day(mtime_ns: i64) -> Option<String> {
    let secs = mtime_ns.div_euclid(1_000_000_000);
    let t = chrono::DateTime::from_timestamp(secs, 0)?;
    Some(
        t.with_timezone(&chrono::Local)
            .format("%Y-%m-%d")
            .to_string(),
    )
}

/// The folder of `path` for a list, shortened to about `max` characters. Inside a folder of the
/// sidebar (`roots`) it starts at that folder's name, as the sidebar names it; the home folder is
/// `~`; a long path keeps its first folder and its last two with an ellipsis between.
pub fn short_folder(path: &Path, roots: &[PathBuf], home: Option<&Path>, max: usize) -> String {
    let dir = path.parent().unwrap_or(path);
    let in_root = roots
        .iter()
        .filter(|r| dir.starts_with(r))
        .max_by_key(|r| r.components().count())
        .and_then(|root| {
            let name = root.file_name()?.to_string_lossy().into_owned();
            let rest = dir.strip_prefix(root).ok()?;
            Some(if rest.as_os_str().is_empty() {
                name
            } else {
                format!("{name}{}{}", std::path::MAIN_SEPARATOR, rest.display())
            })
        });
    let shown = in_root.unwrap_or_else(|| match home.and_then(|h| dir.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => dir.display().to_string(),
    });
    if shown.chars().count() <= max {
        return shown;
    }
    let sep = std::path::MAIN_SEPARATOR;
    let lead = if shown.starts_with(['/', '\\']) {
        sep.to_string()
    } else {
        String::new()
    };
    let parts: Vec<&str> = shown.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if parts.len() <= 3 {
        return shown;
    }
    let tail = &parts[parts.len() - 2..];
    let mut out = format!(
        "{lead}{}{sep}…{sep}{}",
        parts[0],
        tail.join(&sep.to_string())
    );
    if out.chars().count() > max && parts.len() > 3 {
        out = format!("…{sep}{}", tail.join(&sep.to_string()));
    }
    out
}
