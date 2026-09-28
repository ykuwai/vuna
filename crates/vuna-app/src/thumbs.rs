//! Cached video thumbnails for Home: one PNG per (video, moment) in the OS cache directory.
//! Generated on a worker thread with the same silent mpv the seek-bar previews use.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;
use vuna_core::MediaId;
use vuna_player::Thumbnailer;

/// Width of cached thumbnails (Home cards are ~260 px wide; 2× for HiDPI).
const WIDTH: u32 = 480;

fn cache_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "vuna").map(|d| d.cache_dir().join("thumbs"))
}

/// Where the thumbnail of `media` at `time` lives (the file may not exist yet).
pub fn path_for(media: &MediaId, time: f64) -> Option<PathBuf> {
    let name = format!(
        "{}-{}.png",
        media.as_str().replace(':', "_"),
        (time * 1000.0).round() as i64
    );
    cache_dir().map(|d| d.join(name))
}

/// Returns the cached thumbnail, creating it if needed. Blocking: call on a worker thread.
pub fn ensure(media: &MediaId, video: &Path, time: f64) -> Option<PathBuf> {
    let out = path_for(media, time)?;
    if out.is_file() {
        return Some(out);
    }
    let (tx, rx) = mpsc::channel();
    let thumbnailer = Thumbnailer::new(video, WIDTH, move |t| {
        let _ = tx.send(t);
    })
    .ok()?;
    thumbnailer.request(time);
    let frame = rx.recv_timeout(Duration::from_secs(8)).ok()?;
    drop(thumbnailer);
    std::fs::create_dir_all(out.parent()?).ok()?;
    write_png(&out, frame.width, frame.height, &frame.rgba).ok()?;
    Some(out)
}

fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("png.part");
    {
        let file = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
        writer
            .write_image_data(rgba)
            .map_err(std::io::Error::other)?;
    }
    std::fs::rename(tmp, path)
}

/// The moment to show for a video: the user's pick, else a bit into the video (openings are
/// often black), else a few seconds in.
pub fn pick_time(chosen: Option<f64>, duration: Option<f64>) -> f64 {
    chosen.unwrap_or_else(|| match duration {
        Some(d) if d > 0.0 => (d * 0.15).min(90.0),
        _ => 5.0,
    })
}
