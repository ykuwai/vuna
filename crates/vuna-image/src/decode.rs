use std::io::Cursor;
use std::path::Path;

use image::{ImageDecoder, ImageFormat, Limits};

use crate::color;
use crate::format::{PREFIX_LEN, detect, raw_kind_from_extension};
use crate::info;
use crate::orient::apply_orientation;
use crate::resize::{Channels, fit_within, is_opaque, resize};
use crate::{CancelToken, Error, Format, Orientation, Result};

/// The default pixel budget: 200 megapixels (800 MB as RGBA).
pub const DEFAULT_MAX_PIXELS: u64 = 200_000_000;

/// What `decode` should do. `Default` is the full, upright, sRGB picture.
#[derive(Clone, Debug)]
pub struct DecodeOptions {
    /// Shrink to fit inside this box (width, height), keeping the aspect ratio. A picture that
    /// already fits is not enlarged. The box is measured on the picture as it will be returned,
    /// so with `apply_orientation` a portrait photo is fitted as a portrait.
    pub max_size: Option<(u32, u32)>,
    /// Turn the pixels upright according to the EXIF orientation (all eight values). HEIC
    /// pixels always come upright from the HEIF decoder, whatever this says.
    pub apply_orientation: bool,
    /// Convert from the embedded ICC profile to sRGB when there is one and it is not sRGB.
    pub to_srgb: bool,
    /// Trade a little sharpness for speed when shrinking: bilinear instead of Lanczos3.
    ///
    /// JPEG decoding is always at full size. The locked `zune-jpeg` (0.5.15, the decoder inside
    /// the `image` crate) has no DCT-domain scaling in its public API, so a scaled decode would
    /// need a second JPEG decoder; full decode plus `fast_image_resize` was measured at 35 to
    /// 38 ms per 12 MP photo in the research note.
    pub prefer_scaled: bool,
    /// Refuse pictures with more pixels than this (checked from the header, before any
    /// allocation).
    pub max_pixels: u64,
    /// Checked between the stages.
    pub cancel: Option<CancelToken>,
}

impl Default for DecodeOptions {
    fn default() -> Self {
        Self {
            max_size: None,
            apply_orientation: true,
            to_srgb: true,
            prefer_scaled: false,
            max_pixels: DEFAULT_MAX_PIXELS,
            cancel: None,
        }
    }
}

/// A decoded picture: tightly packed, non premultiplied RGBA8.
#[derive(Clone, Debug)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// The size in the file, before any shrinking and orientation.
    pub source_width: u32,
    pub source_height: u32,
    /// The orientation the file asked for.
    pub orientation: Orientation,
    /// The pixels are upright (the orientation was applied, or the format applies it itself).
    pub orientation_applied: bool,
    /// The pixels were converted from an embedded profile to sRGB.
    pub color_converted: bool,
}

/// Decodes the picture at `path`. Reads the whole file, so call it from a worker thread.
pub fn decode(path: &Path, options: &DecodeOptions) -> Result<DecodedImage> {
    let bytes = std::fs::read(path)?;
    CancelToken::check(options.cancel.as_ref())?;
    decode_inner(&bytes, Some(path), options)
}

/// Like [`decode`] for a file already in memory. Without a path a TIFF's EXIF orientation is not
/// read.
pub fn decode_bytes(bytes: &[u8], options: &DecodeOptions) -> Result<DecodedImage> {
    decode_inner(bytes, None, options)
}

fn decode_inner(
    bytes: &[u8],
    path: Option<&Path>,
    options: &DecodeOptions,
) -> Result<DecodedImage> {
    let prefix = &bytes[..bytes.len().min(PREFIX_LEN)];
    let mut format = detect(prefix).ok_or(Error::Unrecognized)?;
    if format == Format::Tiff
        && let Some(kind) = path.and_then(raw_kind_from_extension)
    {
        format = Format::Raw(kind);
    }
    if !format.is_decodable() {
        return Err(Error::Unsupported(format));
    }
    #[cfg(feature = "heic")]
    if format == Format::Heic {
        return crate::heic::decode(bytes, options);
    }
    let image_format = match format {
        Format::Jpeg => ImageFormat::Jpeg,
        Format::Png | Format::Apng => ImageFormat::Png,
        Format::Gif => ImageFormat::Gif,
        Format::WebP => ImageFormat::WebP,
        Format::Bmp => ImageFormat::Bmp,
        Format::Tiff => ImageFormat::Tiff,
        other => return Err(Error::Unsupported(other)),
    };

    let mut decoder =
        image::ImageReader::with_format(Cursor::new(bytes), image_format).into_decoder()?;
    let (width, height) = decoder.dimensions();
    check_budget(width, height, options.max_pixels)?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(options.max_pixels.saturating_mul(16).max(64 << 20));
    decoder.set_limits(limits)?;
    let icc = if options.to_srgb {
        decoder.icc_profile().ok().flatten()
    } else {
        None
    };
    let orientation = info::scan(&mut Cursor::new(bytes), format, bytes.len() as u64, path)
        .map(|s| s.info.orientation)
        .unwrap_or_default();
    CancelToken::check(options.cancel.as_ref())?;

    // Keep opaque pictures at three bytes per pixel until they have been shrunk.
    let raster = match image::DynamicImage::from_decoder(decoder)? {
        image::DynamicImage::ImageRgb8(b) => Raster::rgb(b.into_raw()),
        image::DynamicImage::ImageRgba8(b) => Raster::rgba(b.into_raw()),
        other if other.color().has_alpha() => Raster::rgba(other.into_rgba8().into_raw()),
        other => Raster::rgb(other.into_rgb8().into_raw()),
    };
    CancelToken::check(options.cancel.as_ref())?;

    finish(
        raster,
        (width, height),
        orientation,
        true,
        icc.as_deref(),
        options,
    )
}

pub(crate) fn check_budget(width: u32, height: u32, limit: u64) -> Result<()> {
    let pixels = u64::from(width) * u64::from(height);
    if pixels > limit {
        return Err(Error::TooLarge { pixels, limit });
    }
    Ok(())
}

/// Decoded pixels before the last stages: opaque pictures stay at three bytes per pixel until
/// they are shrunk, which saves a third of the work of the resize.
pub(crate) struct Raster {
    pub data: Vec<u8>,
    pub channels: Channels,
}

impl Raster {
    pub(crate) fn rgb(data: Vec<u8>) -> Self {
        Self {
            data,
            channels: Channels::Rgb,
        }
    }

    pub(crate) fn rgba(data: Vec<u8>) -> Self {
        Self {
            data,
            channels: Channels::Rgba { transparent: true },
        }
    }

    fn into_rgba(self) -> Vec<u8> {
        match self.channels {
            Channels::Rgba { .. } => self.data,
            Channels::Rgb => {
                let mut out = Vec::with_capacity(self.data.len() / 3 * 4);
                for p in self.data.as_chunks::<3>().0 {
                    out.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
                out
            }
        }
    }
}

/// The stages after decoding: shrink, colour, orientation. `orientation_pending` says whether
/// the pixels still have to be turned (false for HEIC).
pub(crate) fn finish(
    raster: Raster,
    (width, height): (u32, u32),
    orientation: Orientation,
    orientation_pending: bool,
    icc: Option<&[u8]>,
    options: &DecodeOptions,
) -> Result<DecodedImage> {
    // A decoder that returned the wrong amount of data is damaged input, not a reason to panic.
    let expected = u64::from(width) * u64::from(height) * raster.channels.bytes() as u64;
    if raster.data.len() as u64 != expected {
        return Err(Error::Malformed(
            "pixel data does not match the size".into(),
        ));
    }
    let turn = orientation_pending && options.apply_orientation;
    let (source_width, source_height) = (width, height);
    let Raster {
        mut data,
        mut channels,
    } = raster;
    let (mut w, mut h) = (width, height);

    if let Some(max) = options.max_size {
        // Fit the upright picture, then shrink in stored space to the matching size.
        let shown = if turn {
            orientation.display_size(w, h)
        } else {
            (w, h)
        };
        let target = fit_within(shown.0, shown.1, max);
        let stored = if turn && orientation.swaps_axes() {
            (target.1, target.0)
        } else {
            target
        };
        if stored != (w, h) {
            if matches!(channels, Channels::Rgba { transparent: true }) && is_opaque(&data) {
                channels = Channels::Rgba { transparent: false };
            }
            data = resize(
                &data,
                w,
                h,
                stored.0,
                stored.1,
                channels,
                options.prefer_scaled,
            )?;
            (w, h) = stored;
            CancelToken::check(options.cancel.as_ref())?;
        }
    }

    let mut color_converted = false;
    if let Some(icc) = icc {
        color_converted = color::to_srgb(&mut data, icc, channels);
        CancelToken::check(options.cancel.as_ref())?;
    }

    let mut rgba = Raster { data, channels }.into_rgba();
    if turn {
        (rgba, w, h) = apply_orientation(rgba, w, h, orientation);
    }
    Ok(DecodedImage {
        width: w,
        height: h,
        rgba,
        source_width,
        source_height,
        orientation,
        orientation_applied: turn || !orientation_pending,
        color_converted,
    })
}
