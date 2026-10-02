//! `read_info`: size, orientation and EXIF from the start of a file, without decoding pixels.
//!
//! JPEG, PNG, WebP, GIF and BMP are walked here with seeks, so the cost is a few small reads
//! even when a big ICC profile or MPF block comes first. HEIF and AVIF go through
//! [`crate::isobmff`]. The EXIF block itself is parsed by `nom-exif`.

use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, SystemTime};

use crate::format::{PREFIX_LEN, detect};
use crate::{Error, Format, Orientation, Result, icc, isobmff};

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
/// write it to an index, an MCP answer or an exported copy. Its `Debug` says nothing of the
/// place, so a log line that prints an `ImageInfo` cannot carry it.
#[derive(Clone, Copy, PartialEq)]
pub struct Gps {
    /// Degrees, north positive.
    pub latitude: f64,
    /// Degrees, east positive.
    pub longitude: f64,
    /// Metres above sea level, when present.
    pub altitude: Option<f64>,
}

impl std::fmt::Debug for Gps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Gps { .. }")
    }
}

/// How many bits a sample of the stored picture has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BitDepth {
    /// Bits per channel, or per palette index when `palette` is set.
    pub bits: u8,
    /// The pixels are indices into a palette (GIF, indexed PNG).
    pub palette: bool,
}

/// The colour space a picture says it is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ColorProfile {
    Srgb,
    DisplayP3,
    AdobeRgb,
    Rec2020,
    /// An embedded ICC profile of another space, by its own name.
    Named(String),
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
    /// When the file was last written, as the file system says.
    pub modified: Option<SystemTime>,
    pub lens_make: Option<String>,
    /// The EXIF `Flash` value (bit 0 fired, bit 5 no flash function).
    pub flash: Option<u16>,
    /// The EXIF `ExposureProgram` value (1 manual, 2 program, 3 aperture priority ...).
    pub exposure_program: Option<u16>,
    /// The EXIF `WhiteBalance` value (0 auto, 1 manual).
    pub white_balance: Option<u16>,
    /// Exposure compensation in EV.
    pub exposure_bias: Option<f64>,
    pub bit_depth: Option<BitDepth>,
    /// The colour space, when the file names one. An ICC profile is only named by
    /// [`read_details`]; [`read_info`] does not read the profile.
    pub color: Option<ColorProfile>,
    /// How long one round of an animation lasts, frame delays counted the way playback counts
    /// them (a missing or tiny delay is [`crate::DEFAULT_DELAY`]). APNG gives it only through
    /// [`read_details`].
    pub animation_duration: Option<Duration>,
}

impl ImageInfo {
    /// Nothing known but the format and the size of the file.
    pub fn new(format: Format, file_size: u64) -> Self {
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
            modified: None,
            lens_make: None,
            flash: None,
            exposure_program: None,
            white_balance: None,
            exposure_bias: None,
            bit_depth: None,
            color: None,
            animation_duration: None,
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

/// [`read_info`] and what costs a little more to find, for one photo someone is looking at: the
/// name of an embedded ICC profile (a few more kilobytes read) and the length of an APNG (its
/// frame headers, after the image data). Still bounded, still no pixels.
pub fn read_details(path: &Path) -> Result<ImageInfo> {
    Ok(scan_path_with(path, Depth::Details)?.info)
}

/// How much a scan looks at.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Depth {
    /// What the headers give for the cost of finding the size (every scan of a folder).
    Headers,
    /// Also the ICC profile's name and an APNG's frame delays (one photo, on request).
    Details,
}

pub(crate) fn scan_path(path: &Path) -> Result<Scan> {
    scan_path_with(path, Depth::Headers)
}

fn scan_path_with(path: &Path, depth: Depth) -> Result<Scan> {
    let mut file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    let size = meta.len();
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
    let mut scan = scan_with(&mut reader, format, size, Some(path), depth)?;
    scan.info.modified = meta.modified().ok();
    Ok(scan)
}

/// Scans a reader whose format is known. `path` lets a TIFF family file be handed to
/// `nom-exif` by name, which reads only what it needs.
pub(crate) fn scan<R: Read + Seek>(
    reader: &mut R,
    format: Format,
    size: u64,
    path: Option<&Path>,
) -> Result<Scan> {
    scan_with(reader, format, size, path, Depth::Headers)
}

/// What a file's own colour description says, before the EXIF tag is looked at.
#[derive(Default)]
struct ColorHints {
    /// The ICC profile's bytes, when the scan read them.
    icc: Option<Vec<u8>>,
    /// PNG's `sRGB` chunk.
    srgb: bool,
    /// The colour primaries of PNG's `cICP` or HEIF's `nclx`.
    primaries: Option<u16>,
}

fn scan_with<R: Read + Seek>(
    reader: &mut R,
    format: Format,
    size: u64,
    path: Option<&Path>,
    depth: Depth,
) -> Result<Scan> {
    reader.seek(SeekFrom::Start(0))?;
    let full = depth == Depth::Details;
    let mut info = ImageInfo::new(format, size);
    let mut exif_tiff = None;
    let mut container_orientation = None;
    let mut color = ColorHints::default();

    match format {
        Format::Jpeg => {
            if let Some(j) = jpeg_walk(reader, full) {
                (info.width, info.height) = (j.width, j.height);
                info.has_icc = j.icc;
                exif_tiff = j.exif;
                color.icc = j.icc_bytes;
                info.bit_depth = (j.precision > 0).then_some(BitDepth {
                    bits: j.precision,
                    palette: false,
                });
            }
        }
        Format::Png | Format::Apng => {
            if let Some(p) = png_walk(reader, full) {
                (info.width, info.height) = (p.width, p.height);
                info.has_icc = p.icc;
                exif_tiff = p.exif;
                if let Some(frames) = p.frames {
                    info.animated = frames > 1;
                    info.frame_count = Some(frames);
                }
                info.animation_duration = p.duration.filter(|_| info.animated);
                info.bit_depth = (p.bits > 0).then_some(BitDepth {
                    bits: p.bits,
                    palette: p.palette,
                });
                color.srgb = p.srgb;
                color.primaries = p.cicp_primaries;
                if full
                    && p.icc
                    && let Some(path) = path
                {
                    color.icc = png_icc(path);
                }
            }
        }
        Format::WebP => {
            if let Some(w) = webp_walk(reader, full) {
                (info.width, info.height) = (w.width, w.height);
                info.has_icc = w.icc;
                exif_tiff = w.exif;
                info.animated = w.animated;
                info.frame_count = w.frames;
                info.animation_duration = w.duration;
                info.bit_depth = Some(BitDepth {
                    bits: 8,
                    palette: false,
                });
                color.icc = w.icc_bytes;
            }
        }
        Format::Gif => {
            if let Some(g) = gif_walk(reader) {
                (info.width, info.height) = (g.width, g.height);
                info.animated = g.frames > 1;
                info.frame_count = Some(g.frames);
                info.animation_duration = info.animated.then_some(g.duration);
                info.bit_depth = (g.palette_bits > 0).then_some(BitDepth {
                    bits: g.palette_bits,
                    palette: true,
                });
            }
        }
        Format::Bmp => {
            if let Some((w, h, bits)) = bmp_size(reader) {
                (info.width, info.height) = (w, h);
                info.bit_depth = bmp_depth(bits);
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
                info.bit_depth = h.bits.map(|bits| BitDepth {
                    bits,
                    palette: false,
                });
                color.icc = h.icc;
                color.primaries = h.nclx_primaries;
            }
        }
        Format::Raw(_) | Format::Jxl | Format::Svg => {}
    }

    // TIFF and the RAW families keep their EXIF in the file's own IFDs.
    let mut exif_space = None;
    if matches!(format, Format::Tiff | Format::Raw(_))
        && exif_tiff.is_none()
        && let Some(path) = path
    {
        exif_space = apply_exif_from_path(path, &mut info);
    }

    if let Some(tiff) = &exif_tiff {
        exif_space = apply_exif(tiff, &mut info);
    }
    if let Some(o) = container_orientation {
        // The container wins over the Exif tag for HEIF and AVIF.
        info.orientation = o;
    }
    info.color = color_profile(&color, exif_space, info.has_icc);
    Ok(Scan { info, exif_tiff })
}

/// The colour space, from the most specific description the file has: the ICC profile's name,
/// then PNG's `sRGB` and the CICP or `nclx` primaries, then EXIF's `ColorSpace` (1 is sRGB; the
/// other value, "uncalibrated", names nothing) when there is no profile.
fn color_profile(
    hints: &ColorHints,
    exif_space: Option<u16>,
    has_icc: bool,
) -> Option<ColorProfile> {
    if let Some(name) = hints.icc.as_deref().and_then(icc::description) {
        return Some(icc::classify(&name));
    }
    if hints.srgb {
        return Some(ColorProfile::Srgb);
    }
    if let Some(p) = hints.primaries.and_then(icc::from_primaries) {
        return Some(p);
    }
    // A profile that was not read (or has no name) may say otherwise than the tag.
    (exif_space == Some(1) && !has_icc).then_some(ColorProfile::Srgb)
}

/// The ICC profile of a PNG (`iCCP` is compressed; the `png` decoder inflates it while it reads
/// the chunks before the image data).
fn png_icc(path: &Path) -> Option<Vec<u8>> {
    use image::ImageDecoder;
    let file = std::fs::File::open(path).ok()?;
    let mut decoder = image::codecs::png::PngDecoder::new(BufReader::new(file)).ok()?;
    decoder.icc_profile().ok().flatten()
}

fn bmp_depth(bits: u16) -> Option<BitDepth> {
    match bits {
        1 | 4 | 8 => Some(BitDepth {
            bits: bits as u8,
            palette: true,
        }),
        24 | 32 => Some(BitDepth {
            bits: 8,
            palette: false,
        }),
        _ => None,
    }
}

/// A frame delay the way playback counts it (see `anim.rs`): a missing or tiny one is
/// [`crate::DEFAULT_DELAY`].
fn played_delay(delay: Duration) -> Duration {
    if delay <= crate::anim::MIN_DELAY {
        crate::DEFAULT_DELAY
    } else {
        delay
    }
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

/// EXIF of a TIFF or RAW file, handed to `nom-exif` by path (it reads what it needs). Returns
/// the `ColorSpace` tag.
fn apply_exif_from_path(path: &Path, info: &mut ImageInfo) -> Option<u16> {
    let exif = nom_exif::read_exif(path).ok()?;
    apply_nom_exif(&exif, info)
}

/// Fills `info` from an EXIF block. Returns the `ColorSpace` tag.
fn apply_exif(tiff: &[u8], info: &mut ImageInfo) -> Option<u16> {
    let source = nom_exif::MediaSource::from_memory(tiff.to_vec()).ok()?;
    let iter = nom_exif::MediaParser::new().parse_exif(source).ok()?;
    apply_nom_exif(&nom_exif::Exif::from(iter), info)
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

fn apply_nom_exif(exif: &nom_exif::Exif, info: &mut ImageInfo) -> Option<u16> {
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
    let small = |tag: ExifTag| {
        exif.get(tag)
            .and_then(as_uint)
            .and_then(|v| u16::try_from(v).ok())
    };
    info.lens_make = text(ExifTag::LensMake);
    info.flash = small(ExifTag::Flash);
    info.exposure_program = small(ExifTag::ExposureProgram).filter(|&v| v != 0);
    info.white_balance = small(ExifTag::WhiteBalanceMode);
    info.exposure_bias = exif
        .get(ExifTag::ExposureBiasValue)
        .and_then(|v| v.try_as_float())
        .filter(|v| v.is_finite() && v.abs() < 100.0);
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
    small(ExifTag::ColorSpace)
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

/// The most of an ICC profile a details scan reads (four APP2 segments; real profiles are a few
/// kilobytes).
const MAX_ICC: usize = 256 * 1024;

struct JpegScan {
    width: u32,
    height: u32,
    /// Bits per sample of the frame (8, or 12 for some medical and raw-ish files).
    precision: u8,
    icc: bool,
    exif: Option<Vec<u8>>,
    /// The ICC profile, its segments joined in the order they come, when `full`.
    icc_bytes: Option<Vec<u8>>,
}

fn jpeg_walk<R: Read + Seek>(r: &mut R, full: bool) -> Option<JpegScan> {
    if read_array::<2, _>(r)? != [0xFF, 0xD8] {
        return None;
    }
    let mut out = JpegScan {
        width: 0,
        height: 0,
        precision: 0,
        icc: false,
        exif: None,
        icc_bytes: None,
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
                out.precision = sof[0];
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
                let is_icc = &tag == b"ICC_PROFILE\0";
                out.icc |= is_icc;
                let held = out.icc_bytes.as_ref().map_or(0, Vec::len) as u64;
                if full && is_icc && body >= 14 && held + body <= MAX_ICC as u64 {
                    // Two bytes of chunk number and count, then the profile's bytes.
                    let chunk = read_bounded(r, body - 12, 65_533)?;
                    out.icc_bytes
                        .get_or_insert_with(Vec::new)
                        .extend_from_slice(&chunk[2..]);
                } else {
                    skip(r, body - 12)?;
                }
            }
            _ => skip(r, body)?,
        }
    }
    (out.width > 0 && out.height > 0).then_some(out)
}

struct PngScan {
    width: u32,
    height: u32,
    /// Bits per channel, or per palette index.
    bits: u8,
    palette: bool,
    icc: bool,
    srgb: bool,
    cicp_primaries: Option<u16>,
    exif: Option<Vec<u8>>,
    frames: Option<u32>,
    /// The frame delays of an APNG added up, when `full` (they sit after the image data).
    duration: Option<Duration>,
}

/// Chunks an APNG may have before its last frame header; more is not a picture anyone made.
const MAX_APNG_CHUNKS: usize = 200_000;

fn png_walk<R: Read + Seek>(r: &mut R, full: bool) -> Option<PngScan> {
    if &read_array::<8, _>(r)? != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut out = PngScan {
        width: 0,
        height: 0,
        bits: 0,
        palette: false,
        icc: false,
        srgb: false,
        cicp_primaries: None,
        exif: None,
        frames: None,
        duration: None,
    };
    let mut delays = Duration::ZERO;
    let mut delay_count = 0u32;
    let mut past_header = false;
    // The frame headers of an APNG are only looked for after the image data in a details scan,
    // and only as long as some are missing.
    let more_delays =
        |frames: Option<u32>, count: u32| full && frames.is_some_and(|f| f > 1 && count < f);
    for i in 0..MAX_APNG_CHUNKS {
        if (past_header && !more_delays(out.frames, delay_count)) || (!past_header && i >= 256) {
            break;
        }
        let Some(head) = read_array::<8, _>(r) else {
            break;
        };
        let len = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
        match &head[4..8] {
            b"IHDR" if len >= 10 => {
                let d = read_array::<10, _>(r)?;
                out.width = u32::from_be_bytes([d[0], d[1], d[2], d[3]]);
                out.height = u32::from_be_bytes([d[4], d[5], d[6], d[7]]);
                out.bits = d[8];
                out.palette = d[9] == 3;
                skip(r, len - 10 + 4)?;
            }
            b"acTL" if len >= 4 => {
                let d = read_array::<4, _>(r)?;
                out.frames = Some(u32::from_be_bytes(d));
                skip(r, len - 4 + 4)?;
            }
            b"fcTL" if len >= 26 => {
                let d = read_array::<26, _>(r)?;
                let num = u64::from(u16::from_be_bytes([d[20], d[21]]));
                let den = match u16::from_be_bytes([d[22], d[23]]) {
                    0 => 100,
                    den => u64::from(den),
                };
                delays += played_delay(Duration::from_micros(num * 1_000_000 / den));
                delay_count += 1;
                skip(r, len - 26 + 4)?;
            }
            b"iCCP" | b"sRGB" => {
                out.icc |= &head[4..8] == b"iCCP";
                out.srgb |= &head[4..8] == b"sRGB";
                skip(r, len + 4)?;
            }
            b"cICP" if len >= 4 => {
                let d = read_array::<4, _>(r)?;
                out.cicp_primaries = Some(u16::from(d[0]));
                skip(r, len - 4 + 4)?;
            }
            b"eXIf" => {
                let data = read_bounded(r, len, 4 << 20)?;
                let tiff = data.strip_prefix(b"Exif\0\0").unwrap_or(&data);
                out.exif = Some(tiff.to_vec());
                skip(r, 4)?;
            }
            b"IEND" => break,
            b"IDAT" => {
                past_header = true;
                if !more_delays(out.frames, delay_count) {
                    break;
                }
                skip(r, len + 4)?;
            }
            _ => skip(r, len + 4)?,
        }
    }
    if full && out.frames.is_some_and(|f| f > 1 && delay_count == f) {
        out.duration = Some(delays);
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
    duration: Option<Duration>,
    /// The ICC profile, when `full`.
    icc_bytes: Option<Vec<u8>>,
}

fn webp_walk<R: Read + Seek>(r: &mut R, full: bool) -> Option<WebpScan> {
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
        duration: None,
        icc_bytes: None,
    };
    let mut frames = 0u32;
    let mut duration = Duration::ZERO;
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
                if full && out.icc_bytes.is_none() && len <= MAX_ICC as u64 {
                    out.icc_bytes = Some(read_bounded(r, len, MAX_ICC as u64)?);
                    skip(r, padded - len)?;
                } else {
                    skip(r, padded)?;
                }
            }
            b"ANMF" if len >= 16 => {
                frames += 1;
                // Position and size, then the frame's duration in milliseconds (24 bits).
                let d = read_array::<16, _>(r)?;
                let ms = u32::from_le_bytes([d[12], d[13], d[14], 0]);
                duration += played_delay(Duration::from_millis(u64::from(ms)));
                skip(r, padded - 16)?;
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
        out.duration = (frames > 1).then_some(duration);
    }
    (out.width > 0 && out.height > 0).then_some(out)
}

struct GifScan {
    width: u32,
    height: u32,
    frames: u32,
    /// Bits per index of the global colour table (0 when there is none).
    palette_bits: u8,
    /// The frame delays added up.
    duration: Duration,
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
        palette_bits: 0,
        duration: Duration::ZERO,
    };
    if head[10] & 0x80 != 0 {
        out.palette_bits = (head[10] & 7) + 1;
        skip(r, 3 << ((head[10] & 7) + 1))?;
    }
    // The delay of the next frame, from its Graphic Control Extension.
    let mut delay = Duration::ZERO;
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
                let label = read_array::<1, _>(r)?[0];
                if label == 0xF9 {
                    // Block size 4: flags, the delay in hundredths of a second, transparency.
                    let n = read_array::<1, _>(r)?[0];
                    if n >= 3 {
                        let d = read_array::<3, _>(r)?;
                        delay =
                            Duration::from_millis(u64::from(u16::from_le_bytes([d[1], d[2]])) * 10);
                        skip(r, u64::from(n) - 3)?;
                    } else {
                        skip(r, u64::from(n))?;
                    }
                }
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
                out.duration += played_delay(delay);
                delay = Duration::ZERO;
            }
            _ => break,
        }
    }
    (out.width > 0 && out.height > 0).then_some(out)
}

/// Width, height and bits per pixel (0 when the header ends before it).
fn bmp_size<R: Read>(r: &mut R) -> Option<(u32, u32, u16)> {
    let head = read_array::<26, _>(r)?;
    if &head[..2] != b"BM" {
        return None;
    }
    let dib = u32::from_le_bytes([head[14], head[15], head[16], head[17]]);
    if dib == 12 {
        let w = u32::from(u16::from_le_bytes([head[18], head[19]]));
        let h = u32::from(u16::from_le_bytes([head[20], head[21]]));
        return Some((w, h, u16::from_le_bytes([head[24], head[25]])));
    }
    // Planes, then bits per pixel.
    let bits = read_array::<4, _>(r).map_or(0, |b| u16::from_le_bytes([b[2], b[3]]));
    let w = i32::from_le_bytes([head[18], head[19], head[20], head[21]]);
    let h = i32::from_le_bytes([head[22], head[23], head[24], head[25]]);
    Some((w.unsigned_abs(), h.unsigned_abs(), bits))
}
