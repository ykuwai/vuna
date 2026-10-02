//! HEIC and HEIF stills through `heif-oxide` (pure Rust, MIT or Apache-2.0).
//!
//! `heif-oxide` assembles the grid tiles, applies `irot`, `imir` and `clap`, and converts an
//! nclx colour description (Display P3 on an iPhone) to sRGB, so the pixels come back upright
//! and in sRGB and the EXIF orientation tag must be ignored. Two limits to know about:
//!
//! * it spawns its own scoped threads to decode grid tiles (one per core), which the rest of
//!   this crate never does, so the app's thread budget does not cover a HEIC decode;
//! * a file that carries only an ICC profile and no nclx box comes back unconverted from
//!   `heif-oxide`; this module then converts with `moxcms` itself.

use std::io::Cursor;

use crate::decode::{DecodeOptions, DecodedImage, Raster, check_budget, finish};
use crate::{CancelToken, Error, Orientation, Result, isobmff};

pub(crate) fn decode(bytes: &[u8], options: &DecodeOptions) -> Result<DecodedImage> {
    let scan = isobmff::scan(&mut Cursor::new(bytes));
    if let Some(scan) = &scan {
        check_budget(scan.width, scan.height, options.max_pixels)?;
    }
    CancelToken::check(options.cancel.as_ref())?;

    // The decoder is young and reads untrusted files: a panic inside it is a failed decode.
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        heif_oxide::decode_bytes(bytes)
    }))
    .map_err(|_| Error::Malformed("the HEIC decoder panicked".into()))?
    .map_err(|e| Error::Malformed(e.to_string()))?;
    CancelToken::check(options.cancel.as_ref())?;

    check_budget(decoded.width, decoded.height, options.max_pixels)?;
    let (width, height) = (decoded.width, decoded.height);
    let raster = match decoded.pixels {
        heif_oxide::Pixels::Rgb8(v) => Raster::rgb(v),
        heif_oxide::Pixels::Rgba8(v) => Raster::rgba(v),
        heif_oxide::Pixels::Rgb16(v) => Raster::rgb(v.iter().map(|s| (s >> 8) as u8).collect()),
        heif_oxide::Pixels::Rgba16(v) => Raster::rgba(v.iter().map(|s| (s >> 8) as u8).collect()),
    };

    // The HEIF decoder converted any nclx colour space; an ICC-only file still needs it.
    let icc = scan
        .as_ref()
        .filter(|s| !s.has_nclx && options.to_srgb)
        .and_then(|s| s.icc.as_deref());
    let mut image = finish(
        raster,
        (width, height),
        Orientation::Normal,
        false,
        icc,
        options,
    )?;
    // Report the orientation the container asked for, even though it is already applied.
    if let Some(scan) = scan {
        image.orientation = scan.orientation;
    }
    image.orientation_applied = true;
    Ok(image)
}
