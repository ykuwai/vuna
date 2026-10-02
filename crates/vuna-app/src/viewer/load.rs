//! What a decoding thread does for the viewer: turn a file into the pixels of a texture. It
//! needs no window; the pixels leave as `SharedPixelBuffer`s that the window turns into images on
//! its own thread.

use super::geometry::fitted;
use crate::sync::MutexExt;
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vuna_image::{
    AnimationLimits, CancelToken, DecodeOptions, Error, ThumbSpec, decode, decode_animation,
    embedded_placeholder, read_info,
};

/// Pictures with more pixels than this are not opened (the decoder's own budget is
/// `DEFAULT_MAX_PIXELS`; this is tighter: a 150 megapixel picture is 600 MB as RGBA).
pub const MAX_PICTURE_PIXELS: u64 = 150_000_000;

/// A picture with more pixels than this is decoded one at a time, so two of them never fill
/// the memory together.
const HEAVY_PIXELS: u64 = 40_000_000;

/// The longest side of an animation's frames. All frames are held, so they are kept smaller than
/// a still's texture.
const ANIMATION_EDGE: u32 = 1600;
const ANIMATION_BYTES: u64 = 192 << 20;
const ANIMATION_FRAMES: u32 = 1500;

/// The file as it was when a job was made: a changed file is another picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stamp {
    pub size: u64,
    pub mtime_ns: i128,
}

impl Stamp {
    pub fn of(path: &Path) -> Option<Stamp> {
        let meta = std::fs::metadata(path).ok()?;
        let mtime_ns = meta
            .modified()
            .ok()
            .map(|t| match t.duration_since(std::time::UNIX_EPOCH) {
                Ok(d) => d.as_nanos() as i128,
                Err(e) => -(e.duration().as_nanos() as i128),
            })
            .unwrap_or(0);
        Some(Stamp {
            size: meta.len(),
            mtime_ns,
        })
    }
}

/// What a job makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Task {
    /// The picture's size, and the camera's small picture if the file has one.
    Hint,
    /// The picture, fitted inside this many pixels (an animation's frames, if it moves).
    View { w: u32, h: u32 },
    /// A piece of the picture at its own resolution: x, y, width, height in picture pixels.
    Detail { x: u32, y: u32, w: u32, h: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub task: Task,
}

/// Decoded pixels.
#[derive(Clone)]
pub struct Pic {
    pub buf: SharedPixelBuffer<Rgba8Pixel>,
    /// The picture's whole size in its own pixels, upright. The texture may be smaller.
    pub source: (u32, u32),
}

impl Pic {
    pub fn size(&self) -> (u32, u32) {
        (self.buf.width(), self.buf.height())
    }

    fn bytes(&self) -> usize {
        self.buf.width() as usize * self.buf.height() as usize * 4
    }
}

pub struct Anim {
    pub frames: Vec<SharedPixelBuffer<Rgba8Pixel>>,
    pub delays: Vec<Duration>,
    pub source: (u32, u32),
}

impl Anim {
    pub fn size(&self) -> (u32, u32) {
        self.frames
            .first()
            .map_or((0, 0), |f| (f.width(), f.height()))
    }
}

/// Why a picture could not be shown, in the terms the message to the user needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailKind {
    /// The format is known but vuna cannot decode it yet (AVIF, JPEG XL, SVG, RAW).
    Unsupported,
    /// The data is damaged, or it is not a picture.
    Damaged,
    /// The file could not be read: gone, no permission, the volume is out.
    Unreadable,
    /// Too many pixels or frames for the memory limits.
    TooLarge,
}

#[derive(Clone, Debug)]
pub struct Failure {
    pub kind: FailKind,
    pub detail: String,
}

pub enum Output {
    Hint {
        source: (u32, u32),
        pic: Option<Pic>,
    },
    Still(Pic),
    Anim(Anim),
    Detail {
        pic: Pic,
        /// The piece's place in the picture, in picture pixels.
        piece: (u32, u32, u32, u32),
    },
    Failed(Failure),
}

impl Output {
    /// Bytes of pixels held, for the cache's budget.
    pub fn bytes(&self) -> usize {
        match self {
            Output::Hint { pic, .. } => pic.as_ref().map_or(64, Pic::bytes),
            Output::Still(p) => p.bytes(),
            Output::Detail { pic, .. } => pic.bytes(),
            Output::Anim(a) => a
                .frames
                .iter()
                .map(|f| f.width() as usize * f.height() as usize * 4)
                .sum(),
            Output::Failed(_) => 64,
        }
    }
}

/// One decode at a time of the very large pictures.
static HEAVY: Mutex<()> = Mutex::new(());

/// Does what `key` asks. `None` when `cancel` was set (nothing is worth keeping then).
pub fn run(key: &Key, cancel: &CancelToken) -> Option<Output> {
    if cancel.is_cancelled() {
        return None;
    }
    let out = match key.task {
        Task::Hint => hint(&key.path, cancel),
        Task::View { w, h } => view(&key.path, (w, h), cancel),
        Task::Detail { x, y, w, h } => detail(&key.path, (x, y, w, h), cancel),
    };
    match out {
        Err(Error::Cancelled) => None,
        Err(e) => Some(Output::Failed(failure(&e))),
        Ok(o) if cancel.is_cancelled() => {
            drop(o);
            None
        }
        Ok(o) => Some(o),
    }
}

fn failure(e: &Error) -> Failure {
    let kind = match e {
        Error::Io(_) => FailKind::Unreadable,
        Error::Unsupported(_) | Error::FeatureDisabled(_) => FailKind::Unsupported,
        Error::TooLarge { .. } | Error::AnimationTooLarge { .. } => FailKind::TooLarge,
        Error::Unrecognized | Error::Malformed(_) | Error::Cancelled => FailKind::Damaged,
    };
    Failure {
        kind,
        detail: e.to_string(),
    }
}

fn hint(path: &Path, cancel: &CancelToken) -> Result<Output, Error> {
    let info = read_info(path)?;
    let source = info.display_size();
    let spec = ThumbSpec {
        cancel: Some(cancel.clone()),
        ..ThumbSpec::default()
    };
    let pic = embedded_placeholder(path, &spec)
        .ok()
        .flatten()
        .map(|t| Pic {
            buf: SharedPixelBuffer::clone_from_slice(&t.rgba, t.width, t.height),
            source,
        });
    Ok(Output::Hint { source, pic })
}

fn view(path: &Path, bounds: (u32, u32), cancel: &CancelToken) -> Result<Output, Error> {
    view_capped(path, bounds, cancel, MAX_PICTURE_PIXELS)
}

fn view_capped(
    path: &Path,
    bounds: (u32, u32),
    cancel: &CancelToken,
    cap: u64,
) -> Result<Output, Error> {
    let info = read_info(path)?;
    let pixels = u64::from(info.width) * u64::from(info.height);
    if pixels > cap {
        return Err(Error::TooLarge { pixels, limit: cap });
    }
    let _alone = (pixels > HEAVY_PIXELS).then(|| HEAVY.locked());
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    if info.animated && info.format.can_animate() {
        let (aw, ah) = fitted(bounds, (ANIMATION_EDGE, ANIMATION_EDGE));
        let limits = AnimationLimits {
            max_frames: ANIMATION_FRAMES,
            max_bytes: ANIMATION_BYTES,
            max_size: Some((aw.max(1), ah.max(1))),
            cancel: Some(cancel.clone()),
        };
        match decode_animation(path, &limits) {
            Ok(animation) if animation.frames.len() > 1 => {
                return Ok(Output::Anim(anim_pixels(animation, info.display_size())));
            }
            // One frame, or too many to hold: shown as a still picture.
            Ok(_) | Err(Error::AnimationTooLarge { .. }) => {}
            Err(e) => return Err(e),
        }
    }
    let options = DecodeOptions {
        max_size: Some(bounds),
        max_pixels: MAX_PICTURE_PIXELS,
        cancel: Some(cancel.clone()),
        ..DecodeOptions::default()
    };
    let image = decode(path, &options)?;
    let source = upright_source(&image);
    Ok(Output::Still(Pic {
        buf: SharedPixelBuffer::clone_from_slice(&image.rgba, image.width, image.height),
        source,
    }))
}

fn detail(
    path: &Path,
    (x, y, w, h): (u32, u32, u32, u32),
    cancel: &CancelToken,
) -> Result<Output, Error> {
    let info = read_info(path)?;
    let pixels = u64::from(info.width) * u64::from(info.height);
    if pixels > MAX_PICTURE_PIXELS {
        return Err(Error::TooLarge {
            pixels,
            limit: MAX_PICTURE_PIXELS,
        });
    }
    let _alone = HEAVY.locked();
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let options = DecodeOptions {
        max_size: None,
        max_pixels: MAX_PICTURE_PIXELS,
        cancel: Some(cancel.clone()),
        ..DecodeOptions::default()
    };
    let image = decode(path, &options)?;
    let source = upright_source(&image);
    let (x, y) = (
        x.min(image.width.saturating_sub(1)),
        y.min(image.height.saturating_sub(1)),
    );
    let (w, h) = (
        w.min(image.width - x).max(1),
        h.min(image.height - y).max(1),
    );
    let mut piece = Vec::with_capacity(w as usize * h as usize * 4);
    let stride = image.width as usize * 4;
    for row in y..y + h {
        let at = row as usize * stride + x as usize * 4;
        piece.extend_from_slice(&image.rgba[at..at + w as usize * 4]);
    }
    drop(image);
    Ok(Output::Detail {
        pic: Pic {
            buf: SharedPixelBuffer::clone_from_slice(&piece, w, h),
            source,
        },
        piece: (x, y, w, h),
    })
}

/// The whole picture's size, upright: the file's size turned by its orientation, unless the
/// decoder already did (HEIC), which the aspect ratio of what came back tells.
fn upright_source(image: &vuna_image::DecodedImage) -> (u32, u32) {
    let (sw, sh) = (image.source_width, image.source_height);
    let aspect = image.width as f64 / image.height.max(1) as f64;
    let straight = sw as f64 / sh.max(1) as f64;
    let turned = sh as f64 / sw.max(1) as f64;
    if (straight - aspect).abs() <= (turned - aspect).abs() {
        (sw, sh)
    } else {
        (sh, sw)
    }
}

fn anim_pixels(animation: vuna_image::Animation, source: (u32, u32)) -> Anim {
    let (w, h) = (animation.width, animation.height);
    if animation.truncated {
        // A damaged frame cut it short: what came before it plays.
        tracing::warn!("an animation was cut short by a damaged frame");
    }
    let mut frames = Vec::with_capacity(animation.frames.len());
    let mut delays = Vec::with_capacity(animation.frames.len());
    for frame in animation.frames {
        frames.push(SharedPixelBuffer::clone_from_slice(&frame.rgba, w, h));
        delays.push(frame.delay);
    }
    Anim {
        frames,
        delays,
        source,
    }
}

/// A shared handle for what a decode produced.
pub type Shared = Arc<Output>;

#[cfg(test)]
mod tests {
    use super::*;

    fn key(path: &Path, task: Task) -> Key {
        Key {
            path: path.to_path_buf(),
            stamp: Stamp::of(path).unwrap_or(Stamp {
                size: 0,
                mtime_ns: 0,
            }),
            task,
        }
    }

    fn write_png(dir: &Path, name: &str, w: u32, h: u32) -> PathBuf {
        let path = dir.join(name);
        let mut data = Vec::new();
        for y in 0..h {
            for x in 0..w {
                data.extend_from_slice(&[(x % 256) as u8, (y % 256) as u8, 128, 255]);
            }
        }
        let file = std::fs::File::create(&path).expect("create");
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().expect("header");
        writer.write_image_data(&data).expect("data");
        drop(writer);
        path
    }

    #[test]
    fn a_big_picture_is_fitted_inside_the_box() {
        let dir = tempfile::tempdir().expect("dir");
        let path = write_png(dir.path(), "big.png", 1200, 800);
        let out = run(
            &key(&path, Task::View { w: 600, h: 600 }),
            &CancelToken::new(),
        );
        let Some(Output::Still(pic)) = out else {
            panic!("a still picture");
        };
        assert_eq!(pic.size(), (600, 400));
        assert_eq!(pic.source, (1200, 800));
    }

    #[test]
    fn a_small_picture_is_not_enlarged() {
        let dir = tempfile::tempdir().expect("dir");
        let path = write_png(dir.path(), "small.png", 40, 30);
        let out = run(
            &key(&path, Task::View { w: 4000, h: 4000 }),
            &CancelToken::new(),
        );
        let Some(Output::Still(pic)) = out else {
            panic!("a still picture");
        };
        assert_eq!(pic.size(), (40, 30));
    }

    #[test]
    fn a_piece_is_cut_at_the_pictures_own_resolution() {
        let dir = tempfile::tempdir().expect("dir");
        let path = write_png(dir.path(), "p.png", 300, 200);
        let out = run(
            &key(
                &path,
                Task::Detail {
                    x: 100,
                    y: 50,
                    w: 64,
                    h: 32,
                },
            ),
            &CancelToken::new(),
        );
        let Some(Output::Detail { pic, piece }) = out else {
            panic!("a piece");
        };
        assert_eq!(piece, (100, 50, 64, 32));
        assert_eq!(pic.size(), (64, 32));
        // The first pixel of the piece is the picture's pixel (100, 50).
        let px = pic.buf.as_slice()[0];
        assert_eq!((px.r, px.g), (100, 50));
        // A piece past the edge is cut to what exists.
        let out = run(
            &key(
                &path,
                Task::Detail {
                    x: 290,
                    y: 190,
                    w: 64,
                    h: 64,
                },
            ),
            &CancelToken::new(),
        );
        let Some(Output::Detail { piece, .. }) = out else {
            panic!("a piece");
        };
        assert_eq!(piece, (290, 190, 10, 10));
    }

    #[test]
    fn a_damaged_file_is_a_failure_and_not_a_panic() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("bad.jpg");
        std::fs::write(&path, b"\xFF\xD8\xFF\xE0 this is not really a jpeg at all").expect("write");
        for task in [Task::Hint, Task::View { w: 100, h: 100 }] {
            match run(&key(&path, task), &CancelToken::new()) {
                Some(Output::Failed(f)) => assert_eq!(f.kind, FailKind::Damaged),
                Some(Output::Hint { pic: None, .. }) => {}
                _ => panic!("{task:?} should fail"),
            }
        }
        // Not a picture at all.
        let path = dir.path().join("note.png");
        std::fs::write(&path, b"hello").expect("write");
        assert!(matches!(
            run(
                &key(&path, Task::View { w: 10, h: 10 }),
                &CancelToken::new()
            ),
            Some(Output::Failed(_))
        ));
        // A file that is not there.
        let gone = dir.path().join("gone.png");
        assert!(matches!(
            run(
                &key(&gone, Task::View { w: 10, h: 10 }),
                &CancelToken::new()
            ),
            Some(Output::Failed(Failure {
                kind: FailKind::Unreadable,
                ..
            }))
        ));
    }

    #[test]
    fn a_cancelled_job_leaves_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let path = write_png(dir.path(), "c.png", 100, 100);
        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(run(&key(&path, Task::View { w: 50, h: 50 }), &cancel).is_none());
    }

    #[test]
    fn the_hint_knows_the_size_before_the_picture_is_decoded() {
        let dir = tempfile::tempdir().expect("dir");
        let path = write_png(dir.path(), "h.png", 321, 123);
        let Some(Output::Hint { source, .. }) = run(&key(&path, Task::Hint), &CancelToken::new())
        else {
            panic!("a hint");
        };
        assert_eq!(source, (321, 123));
    }

    #[test]
    fn the_pixel_cap_stops_a_picture_before_it_is_decoded() {
        let dir = tempfile::tempdir().expect("dir");
        let path = write_png(dir.path(), "wide.png", 100, 100);
        match view_capped(&path, (50, 50), &CancelToken::new(), 5_000) {
            Err(Error::TooLarge { pixels, limit }) => assert_eq!((pixels, limit), (10_000, 5_000)),
            _ => panic!("10000 pixels is above a cap of 5000"),
        }
        // The same file under the real cap is fine, and the failure reads as too large.
        assert!(matches!(
            view_capped(&path, (50, 50), &CancelToken::new(), 20_000),
            Ok(Output::Still(_))
        ));
        assert_eq!(
            failure(&Error::TooLarge {
                pixels: 2,
                limit: 1
            })
            .kind,
            FailKind::TooLarge
        );
    }

    #[test]
    fn upright_source_follows_the_returned_aspect() {
        let image = |sw, sh, w, h| vuna_image::DecodedImage {
            width: w,
            height: h,
            rgba: Vec::new(),
            source_width: sw,
            source_height: sh,
            orientation: vuna_image::Orientation::Normal,
            orientation_applied: true,
            color_converted: false,
        };
        // An EXIF-rotated photo: the file is 400x300, upright it is 300x400.
        assert_eq!(upright_source(&image(400, 300, 150, 200)), (300, 400));
        // A picture that came back as it is.
        assert_eq!(upright_source(&image(400, 300, 200, 150)), (400, 300));
    }
}
