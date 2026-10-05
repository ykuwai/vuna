//! Cached video thumbnails for Home: one PNG per (video, moment) in the OS cache directory.
//! Generated on a worker thread with the same silent mpv the seek-bar previews use.

use crate::png_cache;
use crate::sync::MutexExt;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, mpsc};
use std::time::Duration;
use vuna_core::MediaId;
use vuna_player::Thumbnailer;

/// Width of cached thumbnails (Home cards are ~260 px wide; 2× for HiDPI).
const WIDTH: u32 = 480;
/// The tallest a cached thumbnail may be: a portrait video is as wide as any other at first
/// (the frame keeps its aspect ratio), so it is brought down to this, keeping what a card holds
/// in memory about the same for every shape.
const MAX_HEIGHT: u32 = 480;

/// Where the thumbnail of `media` at `time` lives (the file may not exist yet).
pub fn path_for(media: &MediaId, time: f64) -> Option<PathBuf> {
    let name = png_cache::file_name(media, png_cache::time_key(time));
    png_cache::dir("thumbs").map(|d| d.join(name))
}

/// How long the thumbnail of a video may take, by attempt: a file on a slow or busy disk is
/// given more time each time it is tried again, because what a first try lost to a busy disk
/// the next one may find free.
const PATIENCE: [Duration; 3] = [
    Duration::from_secs(12),
    Duration::from_secs(30),
    Duration::from_secs(60),
];
/// How long the first picture of an opened file, the stand-in for a moment that could not be
/// reached, may take (it is already decoded when the file opened, so this is a generous bound).
const STAND_IN_WAIT: Duration = Duration::from_secs(2);

/// What [`ensure_attempt`] made.
#[derive(Debug, PartialEq, Eq)]
pub struct Made {
    pub path: PathBuf,
    /// The picture is of the moment asked for; if not, it is the first picture of the file,
    /// kept under its own name so that a later try for the real moment is not held off by it.
    pub exact: bool,
}

/// Returns the cached thumbnail, creating it if needed. Blocking: call on a worker thread.
pub fn ensure(media: &MediaId, video: &Path, time: f64) -> Option<PathBuf> {
    ensure_attempt(media, video, time, 0).map(|m| m.path)
}

/// [`ensure`] for the `attempt`th try (0 is the first), which waits longer the later it is.
/// When the moment cannot be reached but the file opens, the first picture of the file stands
/// in for it (`exact` is then false).
pub fn ensure_attempt(media: &MediaId, video: &Path, time: f64, attempt: usize) -> Option<Made> {
    let out = path_for(media, time)?;
    if out.is_file() {
        return Some(Made {
            path: out,
            exact: true,
        });
    }
    // Two of the page's workers (or the run of a page that was just refreshed) may ask for the
    // same file at once: the second waits for the first and finds its picture.
    let _claim = Claim::take(&out);
    if out.is_file() {
        return Some(Made {
            path: out,
            exact: true,
        });
    }
    // An eject waits for this read to end (see `volumes::pending_work`).
    let _reading = crate::volumes::read_guard(video);
    let (tx, rx) = mpsc::channel();
    let thumbnailer = Thumbnailer::new(video, WIDTH, move |t| {
        let _ = tx.send(t);
    })
    .ok()?;
    thumbnailer.request(time);
    let patience = PATIENCE[attempt.min(PATIENCE.len() - 1)];
    if let Ok(frame) = rx.recv_timeout(patience) {
        drop(thumbnailer);
        return store(&out, frame).map(|path| Made { path, exact: true });
    }
    // Not reached. If the file did open, its first picture is already decoded.
    let opened = thumbnailer.duration().is_some();
    if opened && time > 0.0 {
        thumbnailer.request(0.0);
        if let Ok(frame) = rx.recv_timeout(STAND_IN_WAIT) {
            drop(thumbnailer);
            let first = path_for(media, 0.0)?;
            return store(&first, frame).map(|path| Made { path, exact: false });
        }
    }
    None
}

fn store(out: &Path, frame: vuna_player::Thumbnail) -> Option<PathBuf> {
    let (width, height, rgba) = fit_height(frame.width, frame.height, frame.rgba);
    png_cache::write(out, width, height, &rgba).ok()?;
    Some(out.to_path_buf())
}

/// The pictures being made right now, by the file they will be written to.
static MAKING: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);
static MADE: Condvar = Condvar::new();

/// Holds the right to make one picture; others who want the same one wait for it.
struct Claim(PathBuf);

impl Claim {
    fn take(out: &Path) -> Claim {
        let mut making = MAKING.locked();
        while !making
            .get_or_insert_with(HashSet::new)
            .insert(out.to_path_buf())
        {
            making = MADE.wait(making).unwrap_or_else(|e| e.into_inner());
        }
        Claim(out.to_path_buf())
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if let Some(making) = MAKING.locked().as_mut() {
            making.remove(&self.0);
        }
        MADE.notify_all();
    }
}

/// `rgba` (width by height, 8 bit RGBA) made no taller than [`MAX_HEIGHT`], by averaging the
/// pixels each new pixel covers. A frame that is low enough is returned as it is.
fn fit_height(width: u32, height: u32, rgba: Vec<u8>) -> (u32, u32, Vec<u8>) {
    if height <= MAX_HEIGHT || width == 0 {
        return (width, height, rgba);
    }
    let new_h = MAX_HEIGHT;
    let new_w = ((u64::from(width) * u64::from(new_h) + u64::from(height) / 2) / u64::from(height))
        .max(1) as u32;
    let mut out = vec![0u8; new_w as usize * new_h as usize * 4];
    for y in 0..new_h {
        let y0 = (u64::from(y) * u64::from(height) / u64::from(new_h)) as u32;
        let y1 = ((u64::from(y + 1) * u64::from(height)).div_ceil(u64::from(new_h)) as u32)
            .clamp(y0 + 1, height);
        for x in 0..new_w {
            let x0 = (u64::from(x) * u64::from(width) / u64::from(new_w)) as u32;
            let x1 = ((u64::from(x + 1) * u64::from(width)).div_ceil(u64::from(new_w)) as u32)
                .clamp(x0 + 1, width);
            let mut sum = [0u32; 4];
            for sy in y0..y1 {
                let row = sy as usize * width as usize;
                for sx in x0..x1 {
                    let at = (row + sx as usize) * 4;
                    for (c, s) in sum.iter_mut().enumerate() {
                        *s += u32::from(rgba[at + c]);
                    }
                }
            }
            let n = (y1 - y0) * (x1 - x0);
            let at = (y as usize * new_w as usize + x as usize) * 4;
            for (c, s) in sum.iter().enumerate() {
                out[at + c] = ((s + n / 2) / n) as u8;
            }
        }
    }
    (new_w, new_h, out)
}

/// The moment to show for a video: the user's pick, else a bit into the video (openings are
/// often black), else a few seconds in.
pub fn pick_time(chosen: Option<f64>, duration: Option<f64>) -> f64 {
    chosen.unwrap_or_else(|| match duration {
        Some(d) if d > 0.0 => (d * 0.15).min(90.0),
        _ => 5.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claim_makes_the_second_asker_wait_for_the_first() {
        let out = PathBuf::from("/claims/test/one.png");
        let first = Claim::take(&out);
        let (tx, rx) = mpsc::channel();
        let again = out.clone();
        let waiter = std::thread::spawn(move || {
            let _second = Claim::take(&again);
            tx.send(()).unwrap();
        });
        // Held: the second does not get through.
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        // Another picture is not held up by it.
        drop(Claim::take(Path::new("/claims/test/other.png")));
        drop(first);
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
        waiter.join().unwrap();
    }

    #[test]
    fn a_tall_frame_is_brought_down_and_keeps_its_shape() {
        // 540x960 (a portrait phone video at half size), all one colour.
        let rgba = [10u8, 20, 30, 255].repeat(540 * 960);
        let (w, h, out) = fit_height(540, 960, rgba);
        assert_eq!((w, h), (270, 480));
        assert_eq!(out.len(), 270 * 480 * 4);
        assert!(out.chunks(4).all(|p| p == [10, 20, 30, 255]));
    }

    #[test]
    fn a_frame_that_is_low_enough_is_left_alone() {
        let rgba = vec![7u8; 480 * 270 * 4];
        let (w, h, out) = fit_height(480, 270, rgba.clone());
        assert_eq!((w, h), (480, 270));
        assert_eq!(out, rgba);
    }

    #[test]
    fn the_average_of_a_checker_is_grey() {
        // 2x960 columns of black and white pixels, folded to half the height.
        let mut rgba = Vec::new();
        for y in 0..960 {
            for _ in 0..2 {
                let v = if y % 2 == 0 { 0 } else { 255 };
                rgba.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let (_, h, out) = fit_height(2, 960, rgba);
        assert_eq!(h, 480);
        assert!(out.chunks(4).all(|p| (126..=129).contains(&p[0])));
    }
}
