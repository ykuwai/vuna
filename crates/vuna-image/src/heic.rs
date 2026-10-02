//! HEIC and HEIF stills through `heif-oxide` (pure Rust, MIT or Apache-2.0).
//!
//! `heif-oxide` assembles the grid tiles, applies `irot`, `imir` and `clap`, and converts an
//! nclx colour description (Display P3 on an iPhone) to sRGB, so the pixels come back upright
//! and in sRGB and the EXIF orientation tag must be ignored. Limits to know about:
//!
//! * it spawns its own scoped threads to decode grid tiles (one per core), which the rest of
//!   this crate never does, so the app's thread budget does not cover a HEIC decode;
//! * a file that carries an ICC profile and no nclx box for P3 or BT.2020 comes back unconverted
//!   from `heif-oxide`; this module then converts with `moxcms` itself. Such a file has no range or
//!   matrix either, and the decoder reads it as BT.709 limited range;
//! * it allocates from the sizes in the HEVC parameter sets, and it needs about 17 bytes per
//!   pixel at peak (12 MP: 200 MB), so the budget is checked here from those sizes, before the
//!   decoder runs, and is capped lower than the default for other formats.

use std::fs::File;
use std::io::{BufReader, Cursor};
use std::path::Path;

use crate::decode::{DecodeOptions, DecodedImage, Raster, check_budget, finish};
use crate::{CancelToken, Error, Orientation, Result, isobmff};

/// The most pixels a HEIC may decode to (100 MP: about 1.7 GB at peak). A 48 MP phone photo is
/// well inside it.
pub(crate) const MAX_PIXELS: u64 = 100_000_000;

/// The largest HEIF thumbnail item that is decoded (it is a few hundred pixels across).
const THUMB_MAX_PIXELS: u64 = 4_000_000;

pub(crate) fn decode(bytes: &[u8], options: &DecodeOptions) -> Result<DecodedImage> {
    let scan = isobmff::scan(&mut Cursor::new(bytes))
        .ok_or_else(|| Error::Malformed("no HEIF meta box".into()))?;
    let limit = options.max_pixels.min(MAX_PIXELS);
    check_budget(scan.width, scan.height, limit)?;
    let Some(coded) = scan.coded_pixels else {
        return Err(Error::Malformed(
            "the coded size of the HEIC picture is unknown".into(),
        ));
    };
    check_budget_pixels(coded, limit)?;
    CancelToken::check(options.cancel.as_ref())?;

    // The decoder is young and reads untrusted files: a panic inside it is a failed decode.
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        heif_oxide::decode_bytes(bytes)
    }))
    .map_err(|_| Error::Malformed("the HEIC decoder panicked".into()))?
    .map_err(|e| Error::Malformed(e.to_string()))?;
    CancelToken::check(options.cancel.as_ref())?;

    check_budget(decoded.width, decoded.height, limit)?;
    let (width, height) = (decoded.width, decoded.height);
    let raster = match decoded.pixels {
        heif_oxide::Pixels::Rgb8(v) => Raster::rgb(v),
        heif_oxide::Pixels::Rgba8(v) => Raster::rgba(v),
        heif_oxide::Pixels::Rgb16(v) => Raster::rgb(v.iter().map(|s| (s >> 8) as u8).collect()),
        heif_oxide::Pixels::Rgba16(v) => Raster::rgba(v.iter().map(|s| (s >> 8) as u8).collect()),
    };

    // The HEIF decoder converts Display P3 and BT.2020 from the nclx description (the primary
    // item's, or the first tile's); an ICC profile that nclx did not already handle still needs
    // converting here, and doing both would convert twice.
    let converted = matches!(scan.nclx_primaries, Some(9 | 12));
    let icc = scan
        .icc
        .as_deref()
        .filter(|_| !converted && options.to_srgb);
    let mut image = finish(
        raster,
        (width, height),
        Orientation::Normal,
        false,
        icc,
        options,
    )?;
    // Report the orientation the container asked for, even though it is already applied.
    image.orientation = scan.orientation;
    image.orientation_applied = true;
    Ok(image)
}

fn check_budget_pixels(pixels: u64, limit: u64) -> Result<()> {
    if pixels > limit {
        return Err(Error::TooLarge { pixels, limit });
    }
    Ok(())
}

/// The thumbnail item of the file at `path`, upright and in sRGB at its own small size (an
/// iPhone writes 320x240), with the displayed size of the primary picture. `Ok(None)` when the
/// file has no usable thumbnail. Reads the box headers and the thumbnail's bytes only.
pub(crate) fn embedded_thumbnail(
    path: &Path,
    cancel: Option<&CancelToken>,
) -> Result<Option<(DecodedImage, (u32, u32))>> {
    let mut reader = BufReader::new(File::open(path)?);
    let Some(scan) = isobmff::scan(&mut reader) else {
        return Ok(None);
    };
    let Some(file) = isobmff::thumbnail_file(&mut reader, &scan) else {
        return Ok(None);
    };
    CancelToken::check(cancel)?;
    let options = DecodeOptions {
        max_pixels: THUMB_MAX_PIXELS,
        cancel: cancel.cloned(),
        ..DecodeOptions::default()
    };
    let Ok(thumb) = decode(&file, &options) else {
        return Ok(None);
    };
    let display = scan.orientation.display_size(scan.width, scan.height);
    Ok(Some((thumb, display)))
}
