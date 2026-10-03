//! vuna's photo toolkit: everything between a picture file and RGBA pixels, in safe, pure Rust.
//!
//! No GUI, no mpv, no C build scripts, and no threads of this crate's own: every function is
//! synchronous and every type is `Send`, the app decides where they run. (The one exception is
//! inside a dependency: `heif-oxide` decodes HEIC grid tiles on scoped threads of its own.)
//!
//! | Need | Function |
//! |---|---|
//! | What is this file? | [`detect`], [`detect_path`] |
//! | Size, orientation, date, camera, GPS | [`read_info`] |
//! | The EXIF block of a HEIC, to carry into a copy | [`heif_exif_tiff`] |
//! | The same, with the ICC profile's name, for one photo | [`read_details`] |
//! | The picture as RGBA | [`decode`], [`decode_bytes`] |
//! | A GIF, WebP or APNG animation | [`decode_animation`] |
//! | A small picture for a grid | [`thumbnail`], [`thumbnail_jpeg`], [`encode_jpeg`], [`thumb_key`] |
//! | The same picture saved another way | [`perceptual_hash`] |
//! | A picture at another size (Lanczos3) | [`resize_rgba`] |
//! | RAW preview (feature `raw-preview`) | [`embedded_preview`] |
//! | Pair a HEIC with its movie | [`content_identifier`] |
//!
//! Supported to decode: JPEG, PNG, APNG, GIF, WebP (still and animated), BMP, TIFF, and HEIC with
//! the `heic` feature (on by default). Recognised by [`detect`] but not decodable yet: AVIF,
//! JPEG XL, SVG and the RAW families (those give [`Error::Unsupported`]; RAW previews have their
//! own function).

mod anim;
mod color;
mod decode;
mod error;
mod format;
#[cfg(feature = "heic")]
mod heic;
mod icc;
mod info;
mod isobmff;
mod livephoto;
mod orient;
mod phash;
mod raw;
mod resize;
mod thumb;
mod tiffread;

pub use anim::{
    Animation, AnimationLimits, DEFAULT_DELAY, Frame, decode_animation, decode_animation_bytes,
};
pub use decode::{DEFAULT_MAX_PIXELS, DecodeOptions, DecodedImage, decode, decode_bytes};
pub use error::{CancelToken, Error, Result};
pub use format::{Format, PREFIX_LEN, RawKind, detect, detect_path};
pub use info::{BitDepth, ColorProfile, Gps, ImageInfo, Taken, read_details, read_info};
pub use isobmff::heif_exif_tiff;
pub use livephoto::content_identifier;
pub use orient::{Orientation, apply_orientation};
pub use phash::{PERCEPTUAL_ALGO, PerceptualHash, distance, perceptual_hash, perceptual_hash_rgba};
pub use raw::embedded_preview;
pub use resize::resize_rgba;
pub use thumb::{
    EncodedThumbnail, Fit, ThumbSpec, Thumbnail, embedded_placeholder, encode_jpeg, thumb_key,
    thumb_key_for_file, thumbnail, thumbnail_jpeg,
};

#[cfg(test)]
mod send_tests {
    fn assert_send<T: Send>() {}

    #[test]
    fn every_public_type_is_send() {
        assert_send::<super::Format>();
        assert_send::<super::RawKind>();
        assert_send::<super::Error>();
        assert_send::<super::CancelToken>();
        assert_send::<super::ImageInfo>();
        assert_send::<super::Taken>();
        assert_send::<super::Gps>();
        assert_send::<super::BitDepth>();
        assert_send::<super::ColorProfile>();
        assert_send::<super::Orientation>();
        assert_send::<super::DecodeOptions>();
        assert_send::<super::DecodedImage>();
        assert_send::<super::Animation>();
        assert_send::<super::AnimationLimits>();
        assert_send::<super::Frame>();
        assert_send::<super::ThumbSpec>();
        assert_send::<super::Thumbnail>();
        assert_send::<super::EncodedThumbnail>();
        assert_send::<super::Fit>();
    }
}
