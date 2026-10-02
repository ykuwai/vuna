//! What the two thumbnail caches (`thumbs`, `chapter_thumbs`) share: one PNG per (video, moment)
//! in a folder of the OS cache directory, written atomically and read back as RGBA.

use std::path::{Path, PathBuf};
use vuna_core::MediaId;

/// The cache folder called `name` (it may not exist yet).
pub fn dir(name: &str) -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "vuna").map(|d| d.cache_dir().join(name))
}

/// A cache is keyed by the video and the moment in milliseconds.
pub fn time_key(time: f64) -> i64 {
    (time * 1000.0).round() as i64
}

/// The file name of the picture of `media` at `ms` milliseconds.
pub fn file_name(media: &MediaId, ms: i64) -> String {
    format!("{}-{ms}.png", media.as_str().replace(':', "_"))
}

/// A picture as tightly packed RGBA8.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Writes `rgba` to `path` (making its folder if needed). The file appears whole or not at all:
/// it is written beside the target first and renamed.
pub fn write(path: &Path, width: u32, height: u32, rgba: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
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

/// The size of the PNG at `path`, from its header alone (no pixel is decoded).
pub fn size(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut head = [0u8; 24];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if head[..8] != [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] || &head[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(head[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(head[20..24].try_into().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

/// The picture at `path`, if it is a readable 8 bit RGBA PNG.
pub fn read(path: &Path) -> Option<Frame> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut rgba).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    rgba.truncate(info.buffer_size());
    Some(Frame {
        width: info.width,
        height: info.height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_comes_from_the_header_and_a_stranger_has_none() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("x.png");
        write(&path, 3, 5, &[0; 3 * 5 * 4]).unwrap();
        assert_eq!(size(&path), Some((3, 5)));
        let other = tmp.path().join("y.png");
        std::fs::write(&other, b"not a png at all, not even close").unwrap();
        assert_eq!(size(&other), None);
        assert_eq!(size(&tmp.path().join("gone.png")), None);
    }

    #[test]
    fn a_written_picture_reads_back_and_leaves_no_part_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("cache").join("x.png");
        let rgba: Vec<u8> = (0..2 * 2 * 4).collect();
        write(&path, 2, 2, &rgba).unwrap();
        let frame = read(&path).unwrap();
        assert_eq!((frame.width, frame.height), (2, 2));
        assert_eq!(frame.rgba, rgba);
        assert!(!path.with_extension("png.part").exists());
        assert!(read(&tmp.path().join("missing.png")).is_none());
    }

    #[test]
    fn names_are_stable() {
        let media = MediaId::v1(1, 2);
        assert_eq!(time_key(1.2345), 1235);
        assert_eq!(
            file_name(&media, 1235),
            format!("{}-1235.png", media.as_str().replace(':', "_"))
        );
    }
}
