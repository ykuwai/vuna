//! The photo viewer's info panel (I5): what a photo's file and EXIF say, as the rows the panel
//! shows. Pure; the window half is `app/photo_info.rs` and `ui/photoinfo.slint`.
//!
//! Numbers are written here ("1/250 s", "f/1.8", "26 mm"). Words are not: a row whose value is a
//! word (the flash, the exposure program, the white balance) carries a code, and the panel says
//! it in the user's language. The codes are fixed below and in `ui/photoinfo.slint`.
//!
//! Where the photo was taken is kept apart from the rows, in a [`Location`] that prints nothing
//! of the place when logged and is never part of any text but the panel's own location row.

use std::path::Path;
use std::time::{Duration, SystemTime};

use vuna_image::{BitDepth, ColorProfile, Format, ImageInfo, Taken};

/// What a row is about. The panel names it by this number (`ui/photoinfo.slint`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Field {
    Format = 1,
    FileSize = 2,
    Pixels = 3,
    Color = 4,
    Depth = 5,
    Frames = 6,
    Length = 7,
    Taken = 8,
    Modified = 9,
    Camera = 10,
    Lens = 11,
    Focal = 12,
    Aperture = 13,
    Shutter = 14,
    Iso = 15,
    Bias = 16,
    Flash = 17,
    Program = 18,
    WhiteBalance = 19,
}

/// The group a row is shown in, under a small title.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(i32)]
pub enum Group {
    Picture = 0,
    Dates = 1,
    Camera = 2,
}

impl Field {
    pub fn group(self) -> Group {
        use Field::*;
        match self {
            Format | FileSize | Pixels | Color | Depth | Frames | Length => Group::Picture,
            Taken | Modified => Group::Dates,
            Camera | Lens | Focal | Aperture | Shutter | Iso | Bias | Flash | Program
            | WhiteBalance => Group::Camera,
        }
    }
}

/// The codes of the rows whose value is a word.
pub mod code {
    /// `Field::Flash`.
    pub const FLASH_FIRED: i32 = 1;
    pub const FLASH_NOT_FIRED: i32 = 2;
    pub const FLASH_NONE: i32 = 3;
    /// `Field::WhiteBalance`.
    pub const WHITE_BALANCE_AUTO: i32 = 1;
    pub const WHITE_BALANCE_MANUAL: i32 = 2;
    /// `Field::Depth`: the bits are of a palette index.
    pub const DEPTH_PALETTE: i32 = 1;
    // `Field::Program` uses the EXIF value itself, 1 (manual) to 8 (landscape).
}

/// One line of the panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub field: Field,
    /// The value, when it is a number or a name. Empty when `code` says it.
    pub text: String,
    pub code: i32,
}

impl Row {
    fn text(field: Field, text: String) -> Self {
        Row {
            field,
            text,
            code: 0,
        }
    }

    fn code(field: Field, code: i32) -> Self {
        Row {
            field,
            text: String::new(),
            code,
        }
    }
}

/// Where a photo was taken. Only the panel's location row shows it, and only the map button
/// sends it anywhere (to the system's browser, when clicked). Its `Debug` says nothing of the
/// place, so it cannot reach a log by accident.
#[derive(Clone, Copy, PartialEq)]
pub struct Location {
    latitude: f64,
    longitude: f64,
}

impl std::fmt::Debug for Location {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Location { .. }")
    }
}

impl Location {
    pub fn new(latitude: f64, longitude: f64) -> Option<Self> {
        let valid = latitude.is_finite()
            && longitude.is_finite()
            && latitude.abs() <= 90.0
            && longitude.abs() <= 180.0;
        valid.then_some(Location {
            latitude,
            longitude,
        })
    }

    /// `35.65858° N, 139.74543° E` (no break inside a coordinate): five decimals, about a
    /// metre.
    pub fn text(&self) -> String {
        let ns = if self.latitude < 0.0 { 'S' } else { 'N' };
        let ew = if self.longitude < 0.0 { 'W' } else { 'E' };
        format!(
            "{:.5}°\u{a0}{ns}, {:.5}°\u{a0}{ew}",
            self.latitude.abs(),
            self.longitude.abs()
        )
    }

    /// The place on OpenStreetMap, for the system's browser.
    pub fn map_url(&self) -> String {
        let (lat, lon) = (self.latitude, self.longitude);
        format!(
            "https://www.openstreetmap.org/?mlat={lat:.5}&mlon={lon:.5}#map=16/{lat:.5}/{lon:.5}"
        )
    }
}

/// What the panel shows of one photo.
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub name: String,
    /// The full path of the file.
    pub path: String,
    pub rows: Vec<Row>,
    pub location: Option<Location>,
}

impl Info {
    /// The rows' texts, joined: what any output other than the panel's location row may carry.
    #[cfg(test)]
    fn plain_text(&self) -> String {
        let mut out = vec![self.name.clone(), self.path.clone()];
        out.extend(self.rows.iter().map(|r| r.text.clone()));
        out.join("\n")
    }
}

/// What the file system says when the header could not be read.
#[derive(Clone, Copy, Debug, Default)]
pub struct FileFacts {
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
}

/// The name of a format, as people write it.
pub fn format_name(format: Format) -> &'static str {
    match format {
        Format::Jpeg => "JPEG",
        Format::Png => "PNG",
        Format::Apng => "APNG",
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

/// "Make Model", without saying the make twice when the model already starts with it.
pub fn camera_name(make: Option<&str>, model: Option<&str>) -> Option<String> {
    let make = make.map(str::trim).filter(|s| !s.is_empty());
    let model = model.map(str::trim).filter(|s| !s.is_empty());
    match (make, model) {
        (Some(make), Some(model)) if model.to_lowercase().starts_with(&make.to_lowercase()) => {
            Some(model.to_owned())
        }
        (Some(make), Some(model)) => Some(format!("{make} {model}")),
        (None, Some(one)) | (Some(one), None) => Some(one.to_owned()),
        (None, None) => None,
    }
}

/// A number with at most `places` decimals and no trailing zeros: 2.80 is "2.8", 11.0 is "11".
fn trimmed(value: f64, places: usize) -> String {
    let s = format!("{value:.places$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    }
}

/// The shutter time: "1/250 s" for fractions of a second that are one over a whole number,
/// "0.8 s" for others, "2 s" and "1.5 s" from a second on.
pub fn shutter(seconds: f64) -> Option<String> {
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    if seconds >= 1.0 {
        return Some(format!("{} s", trimmed(seconds, 1)));
    }
    let denominator = (1.0 / seconds).round();
    if denominator >= 2.0 && ((1.0 / denominator) - seconds).abs() / seconds < 0.05 {
        Some(format!("1/{denominator:.0} s"))
    } else {
        Some(format!("{} s", trimmed(seconds, 1)))
    }
}

/// The aperture: "f/1.8", "f/11".
pub fn aperture(f_number: f64) -> Option<String> {
    (f_number.is_finite() && f_number > 0.0).then(|| format!("f/{}", trimmed(f_number, 1)))
}

/// The focal length: "26 mm", "4.3 mm".
pub fn focal_length(mm: f64) -> Option<String> {
    (mm.is_finite() && mm > 0.0).then(|| format!("{} mm", trimmed(mm, 1)))
}

/// The exposure compensation: "+0.7 EV", "−1 EV", "0 EV".
pub fn exposure_bias(ev: f64) -> Option<String> {
    if !ev.is_finite() {
        return None;
    }
    let text = trimmed(ev.abs(), 1);
    Some(if text == "0" {
        "0 EV".to_owned()
    } else if ev < 0.0 {
        format!("\u{2212}{text} EV")
    } else {
        format!("+{text} EV")
    })
}

/// Megapixels: "12 MP", "12.2 MP", "0.08 MP"; nothing for a picture under 0.01 MP (an icon).
pub fn megapixels(width: u32, height: u32) -> Option<String> {
    let mp = f64::from(width) * f64::from(height) / 1_000_000.0;
    let places = if mp < 0.1 { 2 } else { 1 };
    (mp >= 0.01).then(|| format!("{}\u{a0}MP", trimmed(mp, places)))
}

/// The size of the picture as it is seen (orientation applied) and its megapixels.
pub fn pixels(width: u32, height: u32) -> String {
    match megapixels(width, height) {
        Some(mp) => format!("{width} × {height} ({mp})"),
        None => format!("{width} × {height}"),
    }
}

/// An animation's length: "2.4 s" under a minute, "1:05" from a minute on.
pub fn length(d: Duration) -> String {
    let secs = d.as_secs_f64();
    if secs < 60.0 {
        format!("{} s", trimmed(secs, 1))
    } else {
        let whole = d.as_secs();
        format!("{}:{:02}", whole / 60, whole % 60)
    }
}

/// When it was taken, as the camera wrote it: "2024-05-06 07:08:09", with "+09:00" when the
/// camera wrote its offset from UTC.
pub fn taken(t: &Taken) -> String {
    let mut s = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    );
    if let Some(off) = t.offset_minutes {
        let sign = if off < 0 { '\u{2212}' } else { '+' };
        s.push_str(&format!(
            " {sign}{:02}:{:02}",
            off.abs() / 60,
            off.abs() % 60
        ));
    }
    s
}

/// A file time in the local time zone: "2026-09-28 14:03".
pub fn local_time(t: SystemTime) -> Option<String> {
    let t: chrono::DateTime<chrono::Local> = t.into();
    Some(t.format("%Y-%m-%d %H:%M").to_string())
}

fn color_name(color: &ColorProfile) -> String {
    match color {
        ColorProfile::Srgb => "sRGB".into(),
        ColorProfile::DisplayP3 => "Display P3".into(),
        ColorProfile::AdobeRgb => "Adobe RGB".into(),
        ColorProfile::Rec2020 => "Rec. 2020".into(),
        ColorProfile::Named(name) => name.chars().take(80).collect(),
    }
}

fn flash_code(flash: u16) -> i32 {
    if flash & 0x01 != 0 {
        code::FLASH_FIRED
    } else if flash & 0x20 != 0 {
        code::FLASH_NONE
    } else {
        code::FLASH_NOT_FIRED
    }
}

fn depth_row(depth: BitDepth) -> Row {
    Row {
        field: Field::Depth,
        text: depth.bits.to_string(),
        code: if depth.palette {
            code::DEPTH_PALETTE
        } else {
            0
        },
    }
}

/// The panel's rows for the photo at `path`. `info` is what its header said (`None` when it
/// could not be read: the file's own size and date are still shown); `file` is what the file
/// system says. A field the file does not have is simply left out.
pub fn info_of(path: &Path, info: Option<&ImageInfo>, file: FileFacts) -> Info {
    let mut rows = Vec::new();
    let mut push = |row: Option<Row>| rows.extend(row);
    let ext = || {
        path.extension()
            .map(|e| e.to_string_lossy().to_uppercase())
            .filter(|e| !e.is_empty())
    };

    push(
        info.map(|i| format_name(i.format).to_owned())
            .or_else(ext)
            .map(|t| Row::text(Field::Format, t)),
    );
    let size = info.map(|i| i.file_size).or(file.size);
    push(size.map(|s| Row::text(Field::FileSize, crate::dupes::format_size(s))));
    if let Some(i) = info {
        let (w, h) = i.display_size();
        push((w > 0 && h > 0).then(|| Row::text(Field::Pixels, pixels(w, h))));
        push(
            i.color
                .as_ref()
                .map(|c| Row::text(Field::Color, color_name(c))),
        );
        push(i.bit_depth.map(depth_row));
        if i.animated {
            push(
                i.frame_count
                    .map(|n| Row::text(Field::Frames, n.to_string())),
            );
            push(
                i.animation_duration
                    .filter(|d| !d.is_zero())
                    .map(|d| Row::text(Field::Length, length(d))),
            );
        }
        push(i.taken.as_ref().map(|t| Row::text(Field::Taken, taken(t))));
    }
    let modified = info.and_then(|i| i.modified).or(file.modified);
    push(
        modified
            .and_then(local_time)
            .map(|t| Row::text(Field::Modified, t)),
    );
    if let Some(i) = info {
        push(
            camera_name(i.make.as_deref(), i.model.as_deref()).map(|t| Row::text(Field::Camera, t)),
        );
        push(
            camera_name(i.lens_make.as_deref(), i.lens.as_deref())
                .map(|t| Row::text(Field::Lens, t)),
        );
        push(
            i.focal_length_mm
                .and_then(focal_length)
                .map(|t| Row::text(Field::Focal, t)),
        );
        push(
            i.f_number
                .and_then(aperture)
                .map(|t| Row::text(Field::Aperture, t)),
        );
        push(
            i.exposure_seconds
                .and_then(shutter)
                .map(|t| Row::text(Field::Shutter, t)),
        );
        push(
            i.iso
                .filter(|&n| n > 0)
                .map(|n| Row::text(Field::Iso, format!("ISO {n}"))),
        );
        push(
            i.exposure_bias
                .and_then(exposure_bias)
                .map(|t| Row::text(Field::Bias, t)),
        );
        push(i.flash.map(|f| Row::code(Field::Flash, flash_code(f))));
        push(
            i.exposure_program
                .filter(|p| (1..=8).contains(p))
                .map(|p| Row::code(Field::Program, i32::from(p))),
        );
        push(i.white_balance.and_then(|wb| match wb {
            0 => Some(Row::code(Field::WhiteBalance, code::WHITE_BALANCE_AUTO)),
            1 => Some(Row::code(Field::WhiteBalance, code::WHITE_BALANCE_MANUAL)),
            _ => None,
        }));
    }
    // Shown in groups, in the order above within each.
    rows.sort_by_key(|r| r.field.group());

    Info {
        name: crate::folder::file_name(path),
        path: path.display().to_string(),
        rows,
        location: info
            .and_then(|i| i.gps)
            .and_then(|g| Location::new(g.latitude, g.longitude)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn full() -> ImageInfo {
        let mut i = ImageInfo::new(Format::Jpeg, 2_400_000);
        i.width = 4000;
        i.height = 3000;
        i.orientation = vuna_image::Orientation::Rotate90;
        i.taken = Some(Taken {
            year: 2024,
            month: 5,
            day: 6,
            hour: 7,
            minute: 8,
            second: 9,
            offset_minutes: Some(540),
        });
        i.make = Some("Canon".into());
        i.model = Some("Canon EOS R6".into());
        i.lens_make = Some("Canon".into());
        i.lens = Some("RF24-70mm F2.8 L IS USM".into());
        i.exposure_seconds = Some(1.0 / 250.0);
        i.f_number = Some(1.8);
        i.focal_length_mm = Some(26.0);
        i.iso = Some(100);
        i.exposure_bias = Some(-2.0 / 3.0);
        i.flash = Some(0x10);
        i.exposure_program = Some(3);
        i.white_balance = Some(0);
        i.color = Some(ColorProfile::DisplayP3);
        i.bit_depth = Some(BitDepth {
            bits: 8,
            palette: false,
        });
        i.gps = Some(vuna_image::Gps {
            latitude: 35.658_58,
            longitude: 139.745_43,
            altitude: Some(333.0),
        });
        i
    }

    fn path() -> PathBuf {
        PathBuf::from("/pictures/trip/IMG_0001.JPG")
    }

    fn text_of(info: &Info, field: Field) -> Option<&str> {
        info.rows
            .iter()
            .find(|r| r.field == field)
            .map(|r| r.text.as_str())
    }

    #[test]
    fn exposure_is_written_the_way_cameras_write_it() {
        assert_eq!(shutter(1.0 / 250.0).unwrap(), "1/250 s");
        assert_eq!(shutter(1.0 / 8000.0).unwrap(), "1/8000 s");
        assert_eq!(shutter(0.5).unwrap(), "1/2 s");
        assert_eq!(shutter(1.0 / 3.0).unwrap(), "1/3 s");
        assert_eq!(shutter(0.8).unwrap(), "0.8 s");
        assert_eq!(shutter(1.0).unwrap(), "1 s");
        assert_eq!(shutter(2.0).unwrap(), "2 s");
        assert_eq!(shutter(1.5).unwrap(), "1.5 s");
        assert_eq!(shutter(30.0).unwrap(), "30 s");
        assert_eq!(shutter(0.0), None);
        assert_eq!(shutter(f64::NAN), None);

        assert_eq!(aperture(1.8).unwrap(), "f/1.8");
        assert_eq!(aperture(2.8).unwrap(), "f/2.8");
        assert_eq!(aperture(11.0).unwrap(), "f/11");
        assert_eq!(aperture(0.0), None);

        assert_eq!(focal_length(26.0).unwrap(), "26 mm");
        assert_eq!(focal_length(4.26).unwrap(), "4.3 mm");
        assert_eq!(focal_length(-1.0), None);

        assert_eq!(exposure_bias(-2.0 / 3.0).unwrap(), "\u{2212}0.7 EV");
        assert_eq!(exposure_bias(1.0).unwrap(), "+1 EV");
        assert_eq!(exposure_bias(0.0).unwrap(), "0 EV");
        assert_eq!(exposure_bias(-0.01).unwrap(), "0 EV");
    }

    #[test]
    fn sizes_dates_and_lengths() {
        assert_eq!(pixels(4000, 3000), "4000 × 3000 (12\u{a0}MP)");
        assert_eq!(megapixels(4032, 3024).unwrap(), "12.2\u{a0}MP");
        assert_eq!(megapixels(320, 240).unwrap(), "0.08\u{a0}MP");
        assert_eq!(megapixels(64, 64), None);
        assert_eq!(pixels(64, 64), "64 × 64");
        assert_eq!(length(Duration::from_millis(2400)), "2.4 s");
        assert_eq!(length(Duration::from_millis(800)), "0.8 s");
        assert_eq!(length(Duration::from_secs(65)), "1:05");
        let t = full().taken.unwrap();
        assert_eq!(taken(&t), "2024-05-06 07:08:09 +09:00");
        let west = Taken {
            offset_minutes: Some(-330),
            ..t
        };
        assert_eq!(taken(&west), "2024-05-06 07:08:09 \u{2212}05:30");
        let plain = Taken {
            offset_minutes: None,
            ..t
        };
        assert_eq!(taken(&plain), "2024-05-06 07:08:09");
        let modified = local_time(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        let modified = modified.unwrap();
        assert_eq!(modified.len(), "2023-11-14 22:13".len());
        assert!(modified.starts_with("2023-11-1"));
    }

    #[test]
    fn coordinates_are_written_with_their_hemispheres() {
        let tokyo = Location::new(35.658_58, 139.745_43).unwrap();
        assert_eq!(tokyo.text(), "35.65858°\u{a0}N, 139.74543°\u{a0}E");
        let lima = Location::new(-12.046_37, -77.042_79).unwrap();
        assert_eq!(lima.text(), "12.04637°\u{a0}S, 77.04279°\u{a0}W");
        assert!(lima.map_url().contains("mlat=-12.04637&mlon=-77.04279"));
        assert!(Location::new(91.0, 0.0).is_none());
        assert!(Location::new(0.0, f64::NAN).is_none());
    }

    #[test]
    fn every_field_of_a_full_photo_has_its_row_in_its_group() {
        let info = info_of(&path(), Some(&full()), FileFacts::default());
        assert_eq!(info.name, "IMG_0001.JPG");
        assert_eq!(text_of(&info, Field::Format), Some("JPEG"));
        assert_eq!(text_of(&info, Field::FileSize), Some("2.4 MB"));
        // Rotate90: the upright picture is portrait.
        assert_eq!(
            text_of(&info, Field::Pixels),
            Some("3000 × 4000 (12\u{a0}MP)")
        );
        assert_eq!(text_of(&info, Field::Color), Some("Display P3"));
        assert_eq!(text_of(&info, Field::Depth), Some("8"));
        assert_eq!(
            text_of(&info, Field::Taken),
            Some("2024-05-06 07:08:09 +09:00")
        );
        assert_eq!(text_of(&info, Field::Camera), Some("Canon EOS R6"));
        assert_eq!(
            text_of(&info, Field::Lens),
            Some("Canon RF24-70mm F2.8 L IS USM")
        );
        assert_eq!(text_of(&info, Field::Focal), Some("26 mm"));
        assert_eq!(text_of(&info, Field::Aperture), Some("f/1.8"));
        assert_eq!(text_of(&info, Field::Shutter), Some("1/250 s"));
        assert_eq!(text_of(&info, Field::Iso), Some("ISO 100"));
        let code_of = |f| info.rows.iter().find(|r| r.field == f).map(|r| r.code);
        assert_eq!(code_of(Field::Flash), Some(code::FLASH_NOT_FIRED));
        assert_eq!(code_of(Field::Program), Some(3));
        assert_eq!(code_of(Field::WhiteBalance), Some(code::WHITE_BALANCE_AUTO));
        // Grouped: the picture, then the dates, then the camera.
        let groups: Vec<Group> = info.rows.iter().map(|r| r.field.group()).collect();
        assert!(groups.windows(2).all(|w| w[0] <= w[1]), "{groups:?}");
        assert_eq!(groups.first(), Some(&Group::Picture));
        assert_eq!(groups.last(), Some(&Group::Camera));
        // No animation rows on a still.
        assert_eq!(text_of(&info, Field::Frames), None);
        assert!(info.location.is_some());
    }

    #[test]
    fn missing_fields_are_left_out() {
        let mut bare = ImageInfo::new(Format::Png, 1234);
        bare.width = 640;
        bare.height = 480;
        let info = info_of(Path::new("/p/a.png"), Some(&bare), FileFacts::default());
        let fields: Vec<Field> = info.rows.iter().map(|r| r.field).collect();
        assert_eq!(fields, [Field::Format, Field::FileSize, Field::Pixels]);
        assert!(info.location.is_none());
        // A header that could not be read: the file's own facts and the name's format.
        let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let info = info_of(
            Path::new("/p/broken.heic"),
            None,
            FileFacts {
                size: Some(10),
                modified: Some(when),
            },
        );
        let fields: Vec<Field> = info.rows.iter().map(|r| r.field).collect();
        assert_eq!(fields, [Field::Format, Field::FileSize, Field::Modified]);
        assert_eq!(text_of(&info, Field::Format), Some("HEIC"));
        // Words the file does not use are not invented.
        let mut odd = bare.clone();
        odd.white_balance = Some(7);
        odd.exposure_program = Some(0);
        let info = info_of(Path::new("/p/a.png"), Some(&odd), FileFacts::default());
        assert!(info.rows.iter().all(|r| r.field != Field::WhiteBalance));
        assert!(info.rows.iter().all(|r| r.field != Field::Program));
    }

    #[test]
    fn an_animation_says_its_frames_and_length() {
        let mut gif = ImageInfo::new(Format::Gif, 50_000);
        (gif.width, gif.height) = (64, 64);
        gif.animated = true;
        gif.frame_count = Some(8);
        gif.animation_duration = Some(Duration::from_millis(800));
        gif.bit_depth = Some(BitDepth {
            bits: 8,
            palette: true,
        });
        let info = info_of(Path::new("/p/a.gif"), Some(&gif), FileFacts::default());
        assert_eq!(text_of(&info, Field::Frames), Some("8"));
        assert_eq!(text_of(&info, Field::Length), Some("0.8 s"));
        let depth = info.rows.iter().find(|r| r.field == Field::Depth).unwrap();
        assert_eq!(depth.code, code::DEPTH_PALETTE);
    }

    #[test]
    fn flash_values_mean_what_exif_says() {
        assert_eq!(flash_code(0x01), code::FLASH_FIRED);
        assert_eq!(flash_code(0x19), code::FLASH_FIRED);
        assert_eq!(flash_code(0x10), code::FLASH_NOT_FIRED);
        assert_eq!(flash_code(0x00), code::FLASH_NOT_FIRED);
        assert_eq!(flash_code(0x20), code::FLASH_NONE);
    }

    #[test]
    fn the_codes_stay_what_the_panel_expects() {
        // `ui/photoinfo.slint` names the fields and the words by these numbers.
        assert_eq!(Field::Format as i32, 1);
        assert_eq!(Field::Depth as i32, 5);
        assert_eq!(Field::Frames as i32, 6);
        assert_eq!(Field::Flash as i32, 17);
        assert_eq!(Field::Program as i32, 18);
        assert_eq!(Field::WhiteBalance as i32, 19);
        assert_eq!(Group::Camera as i32, 2);
        assert_eq!(
            (code::FLASH_FIRED, code::FLASH_NOT_FIRED, code::FLASH_NONE),
            (1, 2, 3)
        );
        assert_eq!(
            (code::WHITE_BALANCE_AUTO, code::WHITE_BALANCE_MANUAL),
            (1, 2)
        );
        assert_eq!(code::DEPTH_PALETTE, 1);
    }

    #[test]
    fn where_it_was_taken_stays_out_of_every_other_text() {
        let info = info_of(&path(), Some(&full()), FileFacts::default());
        let location = info.location.expect("a location");
        // The rows, the name and the path: nothing of the place.
        let plain = info.plain_text();
        for needle in ["35.6", "139.7", "35°", "N,", "openstreetmap"] {
            assert!(!plain.contains(needle), "{needle} in {plain}");
        }
        // Printing the model for a log says there is a location, not where.
        let printed = format!("{info:?}");
        assert!(printed.contains("Location { .. }"), "{printed}");
        assert!(!printed.contains("35.6") && !printed.contains("139.7"));
        assert_eq!(format!("{location:?}"), "Location { .. }");
        // The image crate's own record is as quiet.
        let raw = format!("{:?}", full());
        assert!(!raw.contains("35.6") && !raw.contains("139.7"), "{raw}");
        // Only the location row itself says it.
        assert!(location.text().starts_with("35.65858"));
    }
}
