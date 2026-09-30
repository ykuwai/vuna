//! Cached video thumbnails for Home: one PNG per (video, moment) in the OS cache directory.
//! Generated on a worker thread with the same silent mpv the seek-bar previews use.

use crate::png_cache;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;
use vuna_core::MediaId;
use vuna_player::Thumbnailer;

/// Width of cached thumbnails (Home cards are ~260 px wide; 2× for HiDPI).
const WIDTH: u32 = 480;

/// Where the thumbnail of `media` at `time` lives (the file may not exist yet).
pub fn path_for(media: &MediaId, time: f64) -> Option<PathBuf> {
    let name = png_cache::file_name(media, png_cache::time_key(time));
    png_cache::dir("thumbs").map(|d| d.join(name))
}

/// Returns the cached thumbnail, creating it if needed. Blocking: call on a worker thread.
pub fn ensure(media: &MediaId, video: &Path, time: f64) -> Option<PathBuf> {
    let out = path_for(media, time)?;
    if out.is_file() {
        return Some(out);
    }
    // An eject waits for this read to end (see `volumes::pending_work`).
    let _reading = crate::volumes::read_guard(video);
    let (tx, rx) = mpsc::channel();
    let thumbnailer = Thumbnailer::new(video, WIDTH, move |t| {
        let _ = tx.send(t);
    })
    .ok()?;
    thumbnailer.request(time);
    let frame = rx.recv_timeout(Duration::from_secs(8)).ok()?;
    drop(thumbnailer);
    png_cache::write(&out, frame.width, frame.height, &frame.rgba).ok()?;
    Some(out)
}

/// The moment to show for a video: the user's pick, else a bit into the video (openings are
/// often black), else a few seconds in.
pub fn pick_time(chosen: Option<f64>, duration: Option<f64>) -> f64 {
    chosen.unwrap_or_else(|| match duration {
        Some(d) if d > 0.0 => (d * 0.15).min(90.0),
        _ => 5.0,
    })
}
