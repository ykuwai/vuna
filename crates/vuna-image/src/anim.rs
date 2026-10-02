//! Animated GIF, animated WebP and APNG as a list of composited frames.
//!
//! The frames come from the `image` crate's animation decoders (`gif`, `image-webp` and `png`
//! underneath), which draw every frame onto the canvas with the file's disposal and blend
//! rules, so each returned frame is the whole picture as it should look at that moment. All
//! frames are decoded up front, bounded by [`AnimationLimits`], because the decoders'
//! iterators are not `Send`.

use std::io::Cursor;
use std::path::Path;
use std::time::Duration;

use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder, ImageDecoder};

use crate::format::{PREFIX_LEN, detect};
use crate::info;
use crate::resize::{Channels, fit_within, resize};
use crate::{CancelToken, Error, Format, Result};

/// Frames shown for no longer than this are treated as "no delay given" and get
/// [`DEFAULT_DELAY`], the way browsers do.
pub(crate) const MIN_DELAY: Duration = Duration::from_millis(10);
/// What a frame with a missing or zero delay lasts.
pub const DEFAULT_DELAY: Duration = Duration::from_millis(100);

/// Bounds for [`decode_animation`].
#[derive(Clone, Debug)]
pub struct AnimationLimits {
    pub max_frames: u32,
    /// Total size of all frames as RGBA8.
    pub max_bytes: u64,
    /// Shrink every frame to fit this box (never enlarges).
    pub max_size: Option<(u32, u32)>,
    pub cancel: Option<CancelToken>,
}

impl Default for AnimationLimits {
    fn default() -> Self {
        Self {
            max_frames: 2000,
            max_bytes: 512 << 20,
            max_size: None,
            cancel: None,
        }
    }
}

/// One composited frame.
#[derive(Clone, Debug)]
pub struct Frame {
    /// The whole canvas, RGBA8.
    pub rgba: Vec<u8>,
    /// How long it is shown. Never zero.
    pub delay: Duration,
}

/// A decoded animation. Every frame has the size `width` x `height`.
#[derive(Clone, Debug)]
pub struct Animation {
    pub width: u32,
    pub height: u32,
    pub frames: Vec<Frame>,
    /// A later frame was damaged and decoding stopped there; the earlier frames are kept.
    pub truncated: bool,
}

impl Animation {
    pub fn total_duration(&self) -> Duration {
        self.frames.iter().map(|f| f.delay).sum()
    }
}

/// Decodes all frames of the GIF, animated WebP or APNG at `path`. A still picture of those
/// formats comes back as one frame. Errors on other formats.
pub fn decode_animation(path: &Path, limits: &AnimationLimits) -> Result<Animation> {
    let bytes = std::fs::read(path)?;
    CancelToken::check(limits.cancel.as_ref())?;
    decode_animation_bytes(&bytes, limits)
}

/// Like [`decode_animation`] for a file already in memory.
pub fn decode_animation_bytes(bytes: &[u8], limits: &AnimationLimits) -> Result<Animation> {
    let format = detect(&bytes[..bytes.len().min(PREFIX_LEN)]).ok_or(Error::Unrecognized)?;
    let scan = info::scan(&mut Cursor::new(bytes), format, bytes.len() as u64, None)?;
    let (width, height) = (scan.info.width, scan.info.height);
    let (out_w, out_h) = match limits.max_size {
        Some(max) => fit_within(width, height, max),
        None => (width, height),
    };
    // The decoders allocate one full canvas whatever `max_size` says, so the canvas itself has to
    // fit the byte limit, and the decoders get an allocation limit to match.
    let canvas_bytes = u64::from(width) * u64::from(height) * 4;
    check_limits(1, canvas_bytes, limits)?;
    // The header often says how many frames there are: refuse before decoding any of them.
    let frame_bytes = u64::from(out_w) * u64::from(out_h) * 4;
    if let Some(count) = scan.info.frame_count {
        check_limits(count, frame_bytes.saturating_mul(u64::from(count)), limits)?;
    }
    let mut decoder_limits = image::Limits::default();
    decoder_limits.max_alloc = Some(limits.max_bytes.saturating_mul(2).max(64 << 20));

    let frames = match format {
        Format::Gif => {
            let mut decoder = GifDecoder::new(Cursor::new(bytes))?;
            decoder.set_limits(decoder_limits)?;
            collect(decoder.into_frames(), limits, (out_w, out_h))
        }
        Format::WebP => {
            let mut decoder = WebPDecoder::new(Cursor::new(bytes))?;
            decoder.set_limits(decoder_limits)?;
            collect(decoder.into_frames(), limits, (out_w, out_h))
        }
        Format::Png | Format::Apng => {
            let mut decoder = PngDecoder::new(Cursor::new(bytes))?;
            decoder.set_limits(decoder_limits)?;
            collect(decoder.apng()?.into_frames(), limits, (out_w, out_h))
        }
        other => return Err(Error::Unsupported(other)),
    }?;
    let (frames, truncated) = frames;
    let Some(first) = frames.first() else {
        return Err(Error::Malformed("the animation has no frames".into()));
    };
    let (width, height) = first.size;
    Ok(Animation {
        width,
        height,
        frames: frames.into_iter().map(|f| f.frame).collect(),
        truncated,
    })
}

fn check_limits(frames: u32, bytes: u64, limits: &AnimationLimits) -> Result<()> {
    if frames > limits.max_frames || bytes > limits.max_bytes {
        return Err(Error::AnimationTooLarge { frames, bytes });
    }
    Ok(())
}

struct Sized {
    frame: Frame,
    size: (u32, u32),
}

fn collect(
    frames: image::Frames<'_>,
    limits: &AnimationLimits,
    (out_w, out_h): (u32, u32),
) -> Result<(Vec<Sized>, bool)> {
    let mut out: Vec<Sized> = Vec::new();
    let mut total = 0u64;
    for item in frames {
        CancelToken::check(limits.cancel.as_ref())?;
        let frame = match item {
            Ok(frame) => frame,
            Err(e) if out.is_empty() => return Err(e.into()),
            Err(_) => return Ok((out, true)),
        };
        let (num, den) = frame.delay().numer_denom_ms();
        let mut delay = Duration::from_micros(u64::from(num) * 1000 / u64::from(den.max(1)));
        if delay <= MIN_DELAY {
            delay = DEFAULT_DELAY;
        }
        let buffer = frame.into_buffer();
        let (w, h) = buffer.dimensions();
        let (rgba, size) = if limits.max_size.is_some() && (w, h) != (out_w, out_h) {
            let (tw, th) = fit_within(w, h, limits.max_size.unwrap_or((w, h)));
            (
                resize(
                    buffer.as_raw(),
                    w,
                    h,
                    tw,
                    th,
                    Channels::Rgba { transparent: true },
                    false,
                )?,
                (tw, th),
            )
        } else {
            (buffer.into_raw(), (w, h))
        };
        total = total.saturating_add(rgba.len() as u64);
        check_limits(out.len() as u32 + 1, total, limits)?;
        out.push(Sized {
            frame: Frame { rgba, delay },
            size,
        });
    }
    Ok((out, false))
}
