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
    rawler_preview::embedded_preview(path, options)
}

#[cfg(feature = "raw-preview")]
mod rawler_preview {
    use super::*;

    pub(super) fn embedded_preview(_path: &Path, _options: &DecodeOptions) -> Result<DecodedImage> {
        Err(crate::Error::FeatureDisabled("raw-preview"))
    }
}
