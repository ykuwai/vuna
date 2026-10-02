use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use image::ExtendedColorType;
use image::codecs::jpeg::JpegEncoder;

use crate::decode::{DEFAULT_MAX_PIXELS, DecodeOptions, decode, decode_bytes};
use crate::info::scan_path;
use crate::orient::apply_orientation;
use crate::resize::{Channels, fit_within, resize};
use crate::tiffread::exif_thumbnail;
use crate::{CancelToken, Error, Format, Result};

/// How the picture is fitted to the thumbnail size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// The whole picture, as large as fits in `width` x `height_max`.
    Contain,
    /// Exactly `width` wide, and cut off top and bottom (around the centre) when that is taller
    /// than `height_max`. A picture narrower than `width` is not enlarged.
    Cover,
}

/// What a thumbnail should look like. Thumbnails are never larger than their source.
#[derive(Clone, Debug)]
pub struct ThumbSpec {
    /// The width of a card; 480 px covers a 260 px card at 2x.
    pub width: u32,
    /// The tallest a thumbnail may be.
    pub height_max: u32,
    /// JPEG quality 1 to 100 for [`thumbnail_jpeg`].
    pub quality: u8,
    pub fit: Fit,
    /// What transparent pixels are laid over when the thumbnail is encoded as JPEG (the colour
    /// of the card).
    pub background: [u8; 3],
    /// Use the small JPEG inside a camera file's EXIF when it is big enough.
    pub use_embedded: bool,
    /// Refuse pictures with more pixels than this.
    pub max_pixels: u64,
    pub cancel: Option<CancelToken>,
}

impl Default for ThumbSpec {
    fn default() -> Self {
        Self {
            width: 480,
            height_max: 480,
            quality: 85,
            fit: Fit::Contain,
            background: [255, 255, 255],
            use_embedded: true,
            max_pixels: DEFAULT_MAX_PIXELS,
            cancel: None,
        }
    }
}

/// An upright, sRGB thumbnail as RGBA8.
#[derive(Clone, Debug)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// It was made from the EXIF thumbnail instead of the full picture.
    pub from_embedded: bool,
}

/// A thumbnail already encoded as JPEG, ready for the on-disk cache.
#[derive(Clone, Debug)]
pub struct EncodedThumbnail {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
    pub from_embedded: bool,
}

/// The size the decoder is asked to produce for `spec`.
fn decode_box(spec: &ThumbSpec) -> (u32, u32) {
    match spec.fit {
        Fit::Contain => (spec.width, spec.height_max),
        Fit::Cover => (spec.width, u32::MAX),
    }
}

/// The finished size for an upright picture of `w` x `h`.
fn target_size(w: u32, h: u32, spec: &ThumbSpec) -> (u32, u32) {
    let (tw, th) = fit_within(w, h, decode_box(spec));
    match spec.fit {
        Fit::Contain => (tw, th),
        Fit::Cover => (tw, th.min(spec.height_max.max(1))),
    }
}

/// Makes a thumbnail of the picture at `path`.
///
/// A JPEG whose EXIF carries a thumbnail at least as large as the result (same aspect ratio, no
/// ICC profile on the main picture) is thumbnailed from that, which costs about a tenth of a
/// millisecond. Everything else is decoded and shrunk with Lanczos3.
pub fn thumbnail(path: &Path, spec: &ThumbSpec) -> Result<Thumbnail> {
    if spec.width == 0 || spec.height_max == 0 {
        return Err(Error::Malformed("the thumbnail size is zero".into()));
    }
    if spec.use_embedded
        && let Some(thumb) = embedded(path, spec)?
    {
        return Ok(thumb);
    }
    let options = DecodeOptions {
        max_size: Some(decode_box(spec)),
        max_pixels: spec.max_pixels,
        cancel: spec.cancel.clone(),
        ..DecodeOptions::default()
    };
    let image = decode(path, &options)?;
    Ok(shape(image.rgba, image.width, image.height, spec, false))
}

/// [`thumbnail`], encoded as a JPEG of quality `spec.quality`.
pub fn thumbnail_jpeg(path: &Path, spec: &ThumbSpec) -> Result<EncodedThumbnail> {
    let t = thumbnail(path, spec)?;
    let jpeg = encode_jpeg(&t.rgba, t.width, t.height, spec.quality, spec.background)?;
    Ok(EncodedThumbnail {
        width: t.width,
        height: t.height,
        jpeg,
        from_embedded: t.from_embedded,
    })
}

fn shape(rgba: Vec<u8>, w: u32, h: u32, spec: &ThumbSpec, from_embedded: bool) -> Thumbnail {
    if spec.fit == Fit::Cover && h > spec.height_max {
        // Keep the middle rows.
        let keep = spec.height_max as usize;
        let skip = (h as usize - keep) / 2;
        let row = w as usize * 4;
        return Thumbnail {
            width: w,
            height: spec.height_max,
            rgba: rgba[skip * row..(skip + keep) * row].to_vec(),
            from_embedded,
        };
    }
    Thumbnail {
        width: w,
        height: h,
        rgba,
        from_embedded,
    }
}

/// An EXIF thumbnail made upright, and the displayed size of the main picture it belongs to.
struct ExifThumbnail {
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    display: (u32, u32),
}

/// The small picture a camera embedded, as an upright picture of its own size, with the
/// displayed size of the main picture: the EXIF thumbnail of a JPEG, or the thumbnail item of a
/// HEIC. `Ok(None)` when the file has none that can be used.
fn upright_exif_thumbnail(path: &Path, spec: &ThumbSpec) -> Result<Option<ExifThumbnail>> {
    // The decoder gives the better error for a file that is not a picture.
    let Ok(scan) = scan_path(path) else {
        return Ok(None);
    };
    let (rgba, w, h, (dw, dh)) = match scan.info.format {
        Format::Jpeg if !scan.info.has_icc && scan.info.width != 0 => {
            let Some(jpeg) = scan.exif_tiff.as_deref().and_then(exif_thumbnail) else {
                return Ok(None);
            };
            CancelToken::check(spec.cancel.as_ref())?;
            // The thumbnail is stored in the sensor's orientation like the main picture, so
            // the main picture's orientation turns it upright.
            let options = DecodeOptions {
                apply_orientation: false,
                to_srgb: false,
                max_pixels: spec.max_pixels,
                cancel: spec.cancel.clone(),
                ..DecodeOptions::default()
            };
            let Ok(thumb) = decode_bytes(jpeg, &options) else {
                return Ok(None);
            };
            let (rgba, w, h) =
                apply_orientation(thumb.rgba, thumb.width, thumb.height, scan.info.orientation);
            (rgba, w, h, scan.info.display_size())
        }
        #[cfg(feature = "heic")]
        Format::Heic => {
            let Some((thumb, display)) =
                crate::heic::embedded_thumbnail(path, spec.cancel.as_ref())?
            else {
                return Ok(None);
            };
            (thumb.rgba, thumb.width, thumb.height, display)
        }
        _ => return Ok(None),
    };
    let ratio = |w: u32, h: u32| f64::from(w) / f64::from(h.max(1));
    if dw == 0 || (ratio(dw, dh) / ratio(w, h) - 1.0).abs() > 0.015 {
        return Ok(None);
    }
    Ok(Some(ExifThumbnail {
        rgba,
        width: w,
        height: h,
        display: (dw, dh),
    }))
}

/// What a camera embedded in a JPEG's EXIF block or in a HEIC, upright and at its own small size
/// (often 160x120, 320x240 on an iPhone): something to show at once while the real thumbnail is made. `Ok(None)` when the
/// file has none, or it does not have the shape of the picture. Reads only the head of the file.
pub fn embedded_placeholder(path: &Path, spec: &ThumbSpec) -> Result<Option<Thumbnail>> {
    Ok(upright_exif_thumbnail(path, spec)?.map(|t| Thumbnail {
        width: t.width,
        height: t.height,
        rgba: t.rgba,
        from_embedded: true,
    }))
}

/// The EXIF thumbnail route. `Ok(None)` when it does not apply, which includes a thumbnail
/// smaller than the wanted size.
fn embedded(path: &Path, spec: &ThumbSpec) -> Result<Option<Thumbnail>> {
    let Some(ExifThumbnail {
        rgba,
        width: w,
        height: h,
        display: (dw, dh),
    }) = upright_exif_thumbnail(path, spec)?
    else {
        return Ok(None);
    };
    let wanted = target_size(dw, dh, spec);
    if w < wanted.0 || h < wanted.1 {
        return Ok(None);
    }
    let (tw, th) = fit_within(w, h, decode_box(spec));
    let rgba = if (tw, th) == (w, h) {
        rgba
    } else {
        resize(
            &rgba,
            w,
            h,
            tw,
            th,
            Channels::Rgba { transparent: false },
            false,
        )?
    };
    Ok(Some(shape(rgba, tw, th, spec, true)))
}

/// Encodes RGBA8 pixels as a JPEG. JPEG has no alpha, so pixels are laid over `background`
/// first.
pub fn encode_jpeg(
    rgba: &[u8],
    width: u32,
    height: u32,
    quality: u8,
    background: [u8; 3],
) -> Result<Vec<u8>> {
    if width == 0 || height == 0 || width > 65_535 || height > 65_535 {
        return Err(Error::Malformed("size out of range for JPEG".into()));
    }
    if rgba.len() as u64 != u64::from(width) * u64::from(height) * 4 {
        return Err(Error::Malformed(
            "pixel data does not match the size".into(),
        ));
    }
    let mut rgb = Vec::with_capacity(rgba.len() / 4 * 3);
    for px in rgba.as_chunks::<4>().0 {
        let a = u32::from(px[3]);
        for c in 0..3 {
            let v = (u32::from(px[c]) * a + u32::from(background[c]) * (255 - a) + 127) / 255;
            rgb.push(v as u8);
        }
    }
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100)).encode(
        &rgb,
        width,
        height,
        ExtendedColorType::Rgb8,
    )?;
    Ok(out)
}

/// The file name for a thumbnail in the on-disk cache: 16 hex numerals of the XXH3 hash of the
/// path, the file's length and its modification time, then the width. An edited or replaced
/// photo gets a new name, so a stale thumbnail is never read.
///
/// The path is only normalised textually (backslashes become slashes, and Windows paths are
/// lower cased); nothing touches the disk. The hash is XXH3 and not the BLAKE3 that
/// `vuna-library` uses for file contents: BLAKE3's build script compiles C code, this crate
/// builds without any, and a cache name needs no cryptographic strength (64 bits keep the
/// chance of two of 100 000 photos colliding near one in a million).
pub fn thumb_key(path: &Path, file_len: u64, mtime: SystemTime, width: u32) -> String {
    let mut text = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        text = text.to_lowercase();
    }
    let (secs, nanos) = match mtime.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => (
            -(e.duration().as_secs() as i64),
            e.duration().subsec_nanos(),
        ),
    };
    let mut hasher = xxhash_rust::xxh3::Xxh3::new();
    hasher.update(text.as_bytes());
    hasher.update(&[0]);
    hasher.update(&file_len.to_le_bytes());
    hasher.update(&secs.to_le_bytes());
    hasher.update(&nanos.to_le_bytes());
    format!("{:016x}-{width}.jpg", hasher.digest())
}

/// [`thumb_key`] for the file as it is on disk now.
pub fn thumb_key_for_file(path: &Path, width: u32) -> Result<String> {
    let meta = std::fs::metadata(path)?;
    Ok(thumb_key(path, meta.len(), meta.modified()?, width))
}
