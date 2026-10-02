//! The JPEG preview inside a camera RAW file.
//!
//! RAW files are never demosaiced here (a full decode of one file takes 0.3 to 1.1 s and the
//! research run peaked at 1.6 GB over eight of them). Camera RAW files carry a full or half size
//! JPEG the camera made; this module takes that out with `rawler` and decodes it like any other
//! JPEG.
//!
//! `rawler` is licensed LGPL-2.1. Linking it into this GPL-3.0-or-later program is allowed (the
//! LGPL lets the combined work be distributed under the GPL), and it is only a dependency when
//! the `raw-preview` cargo feature is on. It is off by default because it brings about 107
//! crates. Without the feature [`embedded_preview`] returns `Error::FeatureDisabled`.
//!
//! Not verified here: no RAW sample is available to the tests (the research note used eight
//! files from raw.pixls.us that are not in the repository). The code only calls the embedded
//! image functions of `rawler`'s decoders, never `raw_image` or `full_image`, so it cannot fall
//! into a demosaic when a file has no preview; it reports an error instead (Olympus ORF is such
//! a file in `rawler` 0.8.0).

use std::path::Path;

use crate::{DecodeOptions, DecodedImage, Result};

/// Decodes the embedded preview of the RAW file at `path`, with the file's EXIF orientation
/// applied when `options.apply_orientation` is set (the preview JPEG itself usually carries none).
#[cfg(not(feature = "raw-preview"))]
pub fn embedded_preview(_path: &Path, _options: &DecodeOptions) -> Result<DecodedImage> {
    Err(crate::Error::FeatureDisabled("raw-preview"))
}

/// Decodes the embedded preview of the RAW file at `path`, with the file's EXIF orientation
/// applied when `options.apply_orientation` is set (the preview JPEG itself usually carries none).
#[cfg(feature = "raw-preview")]
pub fn embedded_preview(path: &Path, options: &DecodeOptions) -> Result<DecodedImage> {
    use rawler::decoders::{Decoder, RawDecodeParams};

    use crate::decode::{Raster, check_budget, finish};
    use crate::{CancelToken, Error, Orientation};

    let malformed =
        |what: &str, e: &dyn std::fmt::Display| Error::Malformed(format!("{what}: {e}"));

    let source = rawler::rawsource::RawSource::new(path)?;
    let decoder: Box<dyn Decoder> =
        rawler::get_decoder(&source).map_err(|e| malformed("not a RAW file rawler knows", &e))?;
    let params = RawDecodeParams::default();
    CancelToken::check(options.cancel.as_ref())?;

    // The thumbnail call finds the big embedded JPEG on most cameras; ask for the preview as
    // well when what came back is small.
    let mut best = decoder.thumbnail_image(&source, &params).ok().flatten();
    if best
        .as_ref()
        .is_none_or(|i| i.width().max(i.height()) < 1000)
        && let Some(preview) = decoder.preview_image(&source, &params).ok().flatten()
        && best.as_ref().is_none_or(|b| {
            u64::from(preview.width()) * u64::from(preview.height())
                > u64::from(b.width()) * u64::from(b.height())
        })
    {
        best = Some(preview);
    }
    let image = best.ok_or_else(|| Error::Malformed("the file has no embedded preview".into()))?;
    CancelToken::check(options.cancel.as_ref())?;

    let (width, height) = (image.width(), image.height());
    check_budget(width, height, options.max_pixels)?;
    let orientation = decoder
        .raw_metadata(&source, &params)
        .ok()
        .and_then(|m| m.exif.orientation)
        .map(Orientation::from_exif)
        .unwrap_or_default();
    let raster = if image.color().has_alpha() {
        Raster::rgba(image.into_rgba8().into_raw())
    } else {
        Raster::rgb(image.into_rgb8().into_raw())
    };
    // Preview JPEGs are sRGB (cameras tag Adobe RGB ones; the profile is not read here).
    finish(raster, (width, height), orientation, true, None, options)
}
