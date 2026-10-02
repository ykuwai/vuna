//! `read_info`: size, orientation and EXIF from the start of a file, without decoding pixels.
//!
//! JPEG, PNG, WebP, GIF and BMP are walked here with seeks, so the cost is a few small reads
//! even when a big ICC profile or MPF block comes first. HEIF and AVIF go through
//! [`crate::isobmff`]. The EXIF block itself is parsed by `nom-exif`.

use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::format::{PREFIX_LEN, detect};
use crate::{Error, Format, Orientation, Result, isobmff};

/// When a picture was taken, as the camera wrote it. EXIF has no time zone unless the camera
/// wrote `OffsetTimeOriginal`, so the offset is optional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Taken {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// Minutes east of UTC, when the file says.
    pub offset_minutes: Option<i32>,
}

impl Taken {
    /// `2020-12-29T14:24:45-05:00`, or without the offset when the file has none.
    pub fn to_iso8601(&self) -> String {
        let mut s = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        );
        if let Some(off) = self.offset_minutes {
            let sign = if off < 0 { '-' } else { '+' };
            s.push_str(&format!(
                "{sign}{:02}:{:02}",
                off.abs() / 60,
                off.abs() % 60
            ));
        }
        s
    }

    /// Seconds since 1970-01-01 UTC. A date without an offset counts as UTC, which is good
    /// enough to sort by.
    pub fn unix_seconds(&self) -> i64 {
        let (y, m, d) = (
            i64::from(self.year),
            i64::from(self.month),
            i64::from(self.day),
        );
        // Days from civil (Howard Hinnant's algorithm).
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = (m + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        let local = days * 86_400
            + i64::from(self.hour) * 3600
            + i64::from(self.minute) * 60
            + i64::from(self.second);
        local - i64::from(self.offset_minutes.unwrap_or(0)) * 60
    }
}

/// Where a picture was taken. GPS is personal data: show it in the info panel on request, never
/// write it to an index, an MCP answer or an exported copy.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gps {
    /// Degrees, north positive.
    pub latitude: f64,
    /// Degrees, east positive.
    pub longitude: f64,
    /// Metres above sea level, when present.
    pub altitude: Option<f64>,
}

/// What the start of a file says about a picture.
#[derive(Clone, Debug, PartialEq)]
pub struct ImageInfo {
    pub format: Format,
    /// Stored size in pixels, before orientation. 0 when the format's header was not read
    /// (RAW, SVG, JPEG XL).
    pub width: u32,
    pub height: u32,
    /// How to turn the stored pixels upright. For HEIF and AVIF this comes from the `irot` and
    /// `imir` boxes and the EXIF tag is ignored.
    pub orientation: Orientation,
    pub taken: Option<Taken>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    /// Shutter time in seconds.
    pub exposure_seconds: Option<f64>,
    pub f_number: Option<f64>,
    pub iso: Option<u32>,
    pub focal_length_mm: Option<f64>,
    pub gps: Option<Gps>,
    /// The file embeds an ICC profile.
    pub has_icc: bool,
    pub animated: bool,
    /// Frames of an animation, when the header gives it cheaply (APNG, animated WebP, GIF).
    pub frame_count: Option<u32>,
    pub file_size: u64,
}

impl ImageInfo {
    fn new(format: Format, file_size: u64) -> Self {
        Self {
            format,
            width: 0,
            height: 0,
            orientation: Orientation::Normal,
            taken: None,
            make: None,
            model: None,
            lens: None,
            exposure_seconds: None,
            f_number: None,
            iso: None,
            focal_length_mm: None,
            gps: None,
            has_icc: false,
            animated: false,
            frame_count: None,
            file_size,
        }
    }

    /// The size once the orientation is applied.
    pub fn display_size(&self) -> (u32, u32) {
        self.orientation.display_size(self.width, self.height)
    }
}

/// Everything a scan finds, for the callers inside the crate.
pub(crate) struct Scan {
    pub info: ImageInfo,
    /// The EXIF block as TIFF bytes, when the file has one.
    pub exif_tiff: Option<Vec<u8>>,
}

/// Reads the header and EXIF of the file at `path` (the first 64 KiB for most formats). Never
/// panics on damaged files; a file that is not a picture is `Err(Unrecognized)`.
pub fn read_info(path: &Path) -> Result<ImageInfo> {
    Ok(scan_path(path)?.info)
}

pub(crate) fn scan_path(path: &Path) -> Result<Scan> {
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut prefix = Vec::with_capacity(PREFIX_LEN);
    (&mut file)
        .take(PREFIX_LEN as u64)
        .read_to_end(&mut prefix)?;
    let mut format = detect(&prefix).ok_or(Error::Unrecognized)?;
    if format == Format::Tiff
        && let Ok(Format::Raw(kind)) = crate::format::detect_path(path)
    {
        format = Format::Raw(kind);
    }
    let mut reader = BufReader::with_capacity(8 * 1024, file);
    scan(&mut reader, format, size, Some(path))
}

/// Scans a reader whose format is known. `path` lets a TIFF family file be handed to
/// `nom-exif` by name, which reads only what it needs.
pub(crate) fn scan<R: Read + Seek>(
    reader: &mut R,
    format: Format,
    size: u64,
    path: Option<&Path>,
) -> Result<Scan> {
    reader.seek(SeekFrom::Start(0))?;
    let mut info = ImageInfo::new(format, size);
    let mut exif_tiff = None;
    let mut container_orientation = None;

    match format {
        Format::Jpeg => {
            if let Some(j) = jpeg_walk(reader) {
                (info.width, info.height) = (j.width, j.height);
                info.has_icc = j.icc;
                exif_tiff = j.exif;
            }
        }
        Format::Png | Format::Apng => {
            if let Some(p) = png_walk(reader) {
                (info.width, info.height) = (p.width, p.height);
                info.has_icc = p.icc;
                exif_tiff = p.exif;
                if let Some(frames) = p.frames {
                    info.animated = frames > 1;
                    info.frame_count = Some(frames);
                }
            }
        }
        Format::WebP => {
            if let Some(w) = webp_walk(reader) {
                (info.width, info.height) = (w.width, w.height);
                info.has_icc = w.icc;
                exif_tiff = w.exif;
                info.animated = w.animated;
                info.frame_count = w.frames;
            }
        }
        Format::Gif => {
            if let Some(g) = gif_walk(reader) {
                (info.width, info.height) = (g.width, g.height);
                info.animated = g.frames > 1;
                info.frame_count = Some(g.frames);
            }
        }
        Format::Bmp => {
            if let Some((w, h)) = bmp_size(reader) {
                (info.width, info.height) = (w, h);
            }
        }
        Format::Tiff => {
            if let Some(path) = path {
                tiff_header(path, &mut info);
            }
        }
        Format::Heic | Format::Avif => {
            if let Some(h) = isobmff::scan(reader) {
                (info.width, info.height) = (h.width, h.height);
                info.has_icc = h.icc.is_some();
                container_orientation = Some(h.orientation);
                exif_tiff = h.exif_tiff;
            }
        }
        Format::Raw(_) | Format::Jxl | Format::Svg => {}
    }

    // TIFF and the RAW families keep their EXIF in the file's own IFDs.
    if matches!(format, Format::Tiff | Format::Raw(_))
        && exif_tiff.is_none()
        && let Some(path) = path
    {
        apply_exif_from_path(path, &mut info);
    }

    if let Some(tiff) = &exif_tiff {
        apply_exif(tiff, &mut info);
    }
    if let Some(o) = container_orientation {
        // The container wins over the Exif tag for HEIF and AVIF.
        info.orientation = o;
    }
    Ok(Scan { info, exif_tiff })
}

fn tiff_header(path: &Path, info: &mut ImageInfo) {
    let Ok(file) = std::fs::File::open(path) else {
        return;
    };
    let reader = image::ImageReader::with_format(BufReader::new(file), image::ImageFormat::Tiff);
    if let Ok(decoder) = reader.into_decoder() {
        use image::ImageDecoder;
        let mut decoder = decoder;
        (info.width, info.height) = decoder.dimensions();
        info.has_icc = decoder.icc_profile().ok().flatten().is_some();
    }
}

/// EXIF of a TIFF or RAW file, handed to `nom-exif` by path (it reads what it needs).
fn apply_exif_from_path(path: &Path, info: &mut ImageInfo) {
    let Ok(exif) = nom_exif::read_exif(path) else {
        return;
    };
    apply_nom_exif(&exif, info);
}

fn apply_exif(tiff: &[u8], info: &mut ImageInfo) {
    let Ok(source) = nom_exif::MediaSource::from_memory(tiff.to_vec()) else {
        return;
    };
    let Ok(iter) = nom_exif::MediaParser::new().parse_exif(source) else {
        return;
    };
    apply_nom_exif(&nom_exif::Exif::from(iter), info);
}

fn as_uint(v: &nom_exif::EntryValue) -> Option<u32> {
    v.as_u32()
        .or_else(|| v.as_u16().map(u32::from))
        .or_else(|| v.as_u8().map(u32::from))
        .or_else(|| {
            v.as_u16_slice()
                .and_then(|s| s.first().copied().map(u32::from))
        })
}

fn apply_nom_exif(exif: &nom_exif::Exif, info: &mut ImageInfo) {
    use nom_exif::ExifTag;

    let text = |tag: ExifTag| {
        exif.get(tag)
            .and_then(|v| v.as_str())
            .map(|s| s.trim().trim_matches('\0').to_owned())
            .filter(|s| !s.is_empty())
    };
    let number = |tag: ExifTag| {
        let v = exif.get(tag)?;
        v.as_urational()
            .and_then(|r| r.to_f64())
            .or_else(|| v.as_f64())
    };

    if let Some(o) = exif.get(ExifTag::Orientation).and_then(as_uint) {
        info.orientation = Orientation::from_exif(o.min(u32::from(u16::MAX)) as u16);
    }
    info.make = text(ExifTag::Make);
    info.model = text(ExifTag::Model);
    info.lens = text(ExifTag::LensModel);
    info.exposure_seconds = number(ExifTag::ExposureTime).filter(|v| *v > 0.0);
    info.f_number = number(ExifTag::FNumber).filter(|v| *v > 0.0);
    info.focal_length_mm = number(ExifTag::FocalLength).filter(|v| *v > 0.0);
    info.iso = exif.get(ExifTag::ISOSpeedRatings).and_then(as_uint);
    info.taken = exif
        .get(ExifTag::DateTimeOriginal)
        .and_then(|v| v.as_datetime())
        .map(|dt| {
            // `chrono` is not a direct dependency, so the fields come out through `format`.
            const FIELDS: &str = "%Y %m %d %H %M %S";
            match dt.aware() {
                Some(aware) => taken_from(
                    &aware.naive_local().format(FIELDS).to_string(),
                    Some(aware.offset().local_minus_utc() / 60),
                ),
                None => taken_from(&dt.into_naive().format(FIELDS).to_string(), None),
            }
        });
    if let Some(gps) = exif.gps_info()
        && let (Some(latitude), Some(longitude)) = (gps.latitude_decimal(), gps.longitude_decimal())
        && latitude.abs() <= 90.0
        && longitude.abs() <= 180.0
    {
        info.gps = Some(Gps {
            latitude,
            longitude,
            altitude: gps.altitude_meters(),
        });
    }
}

fn taken_from(text: &str, offset_minutes: Option<i32>) -> Taken {
    let mut it = text.split(' ').map(|p| p.parse::<i32>().unwrap_or(0));
    let mut next = || it.next().unwrap_or(0);
    Taken {
        year: next(),
        month: next().clamp(0, 255) as u8,
        day: next().clamp(0, 255) as u8,
        hour: next().clamp(0, 255) as u8,
        minute: next().clamp(0, 255) as u8,
        second: next().clamp(0, 255) as u8,
        offset_minutes,
    }
}

// ---------------------------------------------------------------------------------------------
// Format walkers. Each takes the reader at offset 0, never reads more than it needs, and returns
// None as soon as the structure stops making sense.

fn read_array<const N: usize, R: Read>(r: &mut R) -> Option<[u8; N]> {
    let mut buf = [0u8; N];
    r.read_exact(&mut buf).ok()?;
    Some(buf)
}

/// Reads up to `len` bytes, but not more than `cap`; `None` when the file ends early.
fn read_bounded<R: Read>(r: &mut R, len: u64, cap: u64) -> Option<Vec<u8>> {
    if len > cap {
        return None;
    }
    let mut buf = vec![0u8; usize::try_from(len).ok()?];
    r.read_exact(&mut buf).ok()?;
    Some(buf)
}

/// Moves forward by `n` bytes. Short skips are read and thrown away, because a seek on a
/// `BufReader` drops its buffer and the next read would go to the file again; a GIF has one
/// skip per 255 bytes.
fn skip<R: Read + Seek>(r: &mut R, n: u64) -> Option<()> {
    if n <= 16 * 1024 {
        let copied = std::io::copy(&mut r.by_ref().take(n), &mut std::io::sink()).ok()?;
        return (copied == n).then_some(());
    }
    r.seek(SeekFrom::Current(i64::try_from(n).ok()?)).ok()?;
    Some(())
}

struct JpegScan {
    width: u32,
    height: u32,
    icc: bool,
    exif: Option<Vec<u8>>,
}

fn jpeg_walk<R: Read + Seek>(r: &mut R) -> Option<JpegScan> {
    if read_array::<2, _>(r)? != [0xFF, 0xD8] {
        return None;
    }
    let mut out = JpegScan {
        width: 0,
        height: 0,
        icc: false,
        exif: None,
    };
    for _ in 0..256 {
        // Find the next marker: 0xFF, then a byte that is not 0 or 0xFF.
        let mut b = read_array::<1, _>(r)?[0];
        while b != 0xFF {
            b = read_array::<1, _>(r)?[0];
        }
        let mut marker = read_array::<1, _>(r)?[0];
        while marker == 0xFF {
            marker = read_array::<1, _>(r)?[0];
        }
        match marker {
            0x00 | 0x01 | 0xD0..=0xD8 => continue,
            0xD9 | 0xDA => break,
            _ => {}
        }
        let len = u64::from(u16::from_be_bytes(read_array::<2, _>(r)?));
        let body = len.checked_sub(2)?;
        match marker {
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                let sof = read_array::<5, _>(r)?;
                out.height = u32::from(u16::from_be_bytes([sof[1], sof[2]]));
                out.width = u32::from(u16::from_be_bytes([sof[3], sof[4]]));
                // The size is known; the EXIF block always comes before the frame header in
                // files that follow the spec.
                break;
            }
            0xE1 if out.exif.is_none() && body >= 14 => {
                let seg = read_bounded(r, body, 65_533)?;
                if let Some(tiff) = seg.strip_prefix(b"Exif\0\0") {
                    out.exif = Some(tiff.to_vec());
                }
            }
            0xE2 if body >= 12 => {
                let tag = read_array::<12, _>(r)?;
                out.icc |= &tag == b"ICC_PROFILE\0";
                skip(r, body - 12)?;
            }
            _ => skip(r, body)?,
        }
    }
    (out.width > 0 && out.height > 0).then_some(out)
}

struct PngScan {
    width: u32,
    height: u32,
    icc: bool,
    exif: Option<Vec<u8>>,
    frames: Option<u32>,
}

fn png_walk<R: Read + Seek>(r: &mut R) -> Option<PngScan> {
    if &read_array::<8, _>(r)? != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut out = PngScan {
        width: 0,
        height: 0,
        icc: false,
        exif: None,
        frames: None,
    };
    for _ in 0..256 {
        let head = read_array::<8, _>(r)?;
        let len = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
        match &head[4..8] {
            b"IHDR" if len >= 8 => {
                let d = read_array::<8, _>(r)?;
                out.width = u32::from_be_bytes([d[0], d[1], d[2], d[3]]);
                out.height = u32::from_be_bytes([d[4], d[5], d[6], d[7]]);
                skip(r, len - 8 + 4)?;
            }
            b"acTL" if len >= 4 => {
                let d = read_array::<4, _>(r)?;
                out.frames = Some(u32::from_be_bytes(d));
                skip(r, len - 4 + 4)?;
            }
            b"iCCP" | b"sRGB" | b"cICP" => {
                out.icc |= &head[4..8] == b"iCCP";
                skip(r, len + 4)?;
            }
            b"eXIf" => {
                let data = read_bounded(r, len, 4 << 20)?;
                let tiff = data.strip_prefix(b"Exif\0\0").unwrap_or(&data);
                out.exif = Some(tiff.to_vec());
                skip(r, 4)?;
            }
            b"IDAT" | b"IEND" => break,
            _ => skip(r, len + 4)?,
        }
    }
    (out.width > 0 && out.height > 0).then_some(out)
}

struct WebpScan {
    width: u32,
    height: u32,
    icc: bool,
    exif: Option<Vec<u8>>,
    animated: bool,
    frames: Option<u32>,
}

fn webp_walk<R: Read + Seek>(r: &mut R) -> Option<WebpScan> {
    let head = read_array::<12, _>(r)?;
    if &head[..4] != b"RIFF" || &head[8..12] != b"WEBP" {
        return None;
    }
    let mut out = WebpScan {
        width: 0,
        height: 0,
        icc: false,
        exif: None,
        animated: false,
        frames: None,
    };
    let mut frames = 0u32;
    for _ in 0..100_000 {
        let Some(chunk) = read_array::<8, _>(r) else {
            break;
        };
        let len = u64::from(u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]));
        let padded = len + (len & 1);
        match &chunk[..4] {
            b"VP8X" if len >= 10 => {
                let d = read_array::<10, _>(r)?;
                out.animated = d[0] & 0x02 != 0;
                out.icc |= d[0] & 0x20 != 0;
                out.width = 1 + u32::from_le_bytes([d[4], d[5], d[6], 0]);
                out.height = 1 + u32::from_le_bytes([d[7], d[8], d[9], 0]);
                skip(r, padded - 10)?;
            }
            b"VP8 " if len >= 10 => {
                let d = read_array::<10, _>(r)?;
                if d[3..6] == [0x9D, 0x01, 0x2A] && out.width == 0 {
                    out.width = u32::from(u16::from_le_bytes([d[6], d[7]]) & 0x3FFF);
                    out.height = u32::from(u16::from_le_bytes([d[8], d[9]]) & 0x3FFF);
                }
                skip(r, padded - 10)?;
            }
            b"VP8L" if len >= 5 => {
                let d = read_array::<5, _>(r)?;
                if d[0] == 0x2F && out.width == 0 {
                    let bits = u32::from_le_bytes([d[1], d[2], d[3], d[4]]);
                    out.width = (bits & 0x3FFF) + 1;
                    out.height = ((bits >> 14) & 0x3FFF) + 1;
                }
                skip(r, padded - 5)?;
            }
            b"ICCP" => {
                out.icc = true;
                skip(r, padded)?;
            }
            b"ANMF" => {
                frames += 1;
                skip(r, padded)?;
            }
            b"EXIF" if out.exif.is_none() => {
                let data = read_bounded(r, len, 4 << 20)?;
                let tiff = data.strip_prefix(b"Exif\0\0").unwrap_or(&data);
                out.exif = Some(tiff.to_vec());
                skip(r, padded - len)?;
            }
            _ => skip(r, padded)?,
        }
    }
    if out.animated {
        out.frames = Some(frames);
    }
    (out.width > 0 && out.height > 0).then_some(out)
}

struct GifScan {
    width: u32,
    height: u32,
    frames: u32,
}

fn gif_walk<R: Read + Seek>(r: &mut R) -> Option<GifScan> {
    let head = read_array::<13, _>(r)?;
    if &head[..3] != b"GIF" {
        return None;
    }
    let mut out = GifScan {
        width: u32::from(u16::from_le_bytes([head[6], head[7]])),
        height: u32::from(u16::from_le_bytes([head[8], head[9]])),
        frames: 0,
    };
    if head[10] & 0x80 != 0 {
        skip(r, 3 << ((head[10] & 7) + 1))?;
    }
    let sub_blocks = |r: &mut R| -> Option<()> {
        for _ in 0..4_000_000u32 {
            let n = read_array::<1, _>(r)?[0];
            if n == 0 {
                return Some(());
            }
            skip(r, u64::from(n))?;
        }
        None
    };
    for _ in 0..100_000 {
        match read_array::<1, _>(r).map(|b| b[0]) {
            Some(0x21) => {
                read_array::<1, _>(r)?;
                sub_blocks(r)?;
            }
            Some(0x2C) => {
                let d = read_array::<9, _>(r)?;
                if d[8] & 0x80 != 0 {
                    skip(r, 3 << ((d[8] & 7) + 1))?;
                }
                read_array::<1, _>(r)?;
                sub_blocks(r)?;
                out.frames += 1;
            }
            _ => break,
        }
    }
    (out.width > 0 && out.height > 0).then_some(out)
}

fn bmp_size<R: Read>(r: &mut R) -> Option<(u32, u32)> {
    let head = read_array::<26, _>(r)?;
    if &head[..2] != b"BM" {
        return None;
    }
    let dib = u32::from_le_bytes([head[14], head[15], head[16], head[17]]);
    if dib == 12 {
        let w = u32::from(u16::from_le_bytes([head[18], head[19]]));
        let h = u32::from(u16::from_le_bytes([head[20], head[21]]));
        return Some((w, h));
    }
    let w = i32::from_le_bytes([head[18], head[19], head[20], head[21]]);
    let h = i32::from_le_bytes([head[22], head[23], head[24], head[25]]);
    Some((w.unsigned_abs(), h.unsigned_abs()))
}
