//! "Save frame as image": where the picture goes and what it is called. The frame is written
//! as a PNG into the Pictures folder of the person, in a folder of its own named `vuna`, and
//! never over a file that is there already.

use std::io::Write;
use std::path::{Path, PathBuf};

/// The folder inside Pictures that holds the saved frames.
pub const FOLDER: &str = "vuna";

/// The longest a file name's own part is kept (the video's name), in characters. The system's
/// limit is 255 bytes for the whole name, and a Japanese name takes three bytes a character.
const NAME_CHARS: usize = 60;

/// How many names are tried before giving up (a folder full of the same moment).
const TRIES: u32 = 1000;

/// The person's Pictures folder: the system's own answer (Windows' known folder, macOS'
/// `~/Pictures`, the XDG one), else `Pictures` in the home folder.
pub fn pictures_dir() -> Option<PathBuf> {
    let dirs = directories::UserDirs::new()?;
    let dir = dirs
        .picture_dir()
        .map_or_else(|| dirs.home_dir().join("Pictures"), Path::to_path_buf);
    // In the App Sandbox: ~/Pictures itself, not the container's link to it.
    Some(vuna_core::sandbox::real_path(&dir))
}

/// Where the frames go inside `pictures`.
pub fn target_dir(pictures: &Path) -> PathBuf {
    pictures.join(FOLDER)
}

/// A name every system takes: no character a file name may not hold on Windows (`< > : " / \ | ?
/// *`, controls), no dots or spaces at the end, not too long, never empty.
pub fn clean(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .take(NAME_CHARS)
        .collect();
    while out.ends_with(['.', ' ']) {
        out.pop();
    }
    let out = out.trim_start().to_owned();
    if out.is_empty() {
        "frame".to_owned()
    } else {
        out
    }
}

/// The name (without the extension) of the frame at `seconds` of the video called `video`:
/// `name 0-01-23` (hours, minutes, seconds).
pub fn stem(video: &str, seconds: f64) -> String {
    let total = if seconds.is_finite() && seconds > 0.0 {
        seconds as u64
    } else {
        0
    };
    format!(
        "{} {}-{:02}-{:02}",
        clean(video),
        total / 3600,
        total / 60 % 60,
        total % 60
    )
}

/// The path for a line of at most `max` characters: whole when it fits, else its end behind an
/// ellipsis, starting at a folder name when there is one in reach (the file's name is the part
/// that matters, and it is always kept).
pub fn short(path: &Path, max: usize) -> String {
    let full = path.to_string_lossy();
    let chars: Vec<char> = full.chars().collect();
    if chars.len() <= max || max < 2 {
        return full.into_owned();
    }
    let tail: String = chars[chars.len() - (max - 1)..].iter().collect();
    // Starts at the next separator, so no folder name is cut in half, unless that would leave
    // little of the path.
    let cut = tail
        .find(['/', '\\'])
        .filter(|&i| tail[i..].chars().count() > max / 2)
        .unwrap_or(0);
    format!("…{}", &tail[cut..])
}

/// `name.png`, then `name (2).png`, `name (3).png` ...
fn candidate(stem: &str, n: u32) -> String {
    if n <= 1 {
        format!("{stem}.png")
    } else {
        format!("{stem} ({n}).png")
    }
}

/// Writes the RGBA8 picture as a PNG in `dir` (made when it is not there), under a name that was
/// free. A name is claimed by creating the file for the first time, so a file that appears
/// meanwhile is never overwritten. Returns where it went.
pub fn save_png(
    dir: &Path,
    stem: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    for n in 1..=TRIES {
        let path = dir.join(candidate(stem, n));
        let file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        return match write_png(file, width, height, rgba) {
            Ok(()) => Ok(path),
            Err(e) => {
                // A half written file is not left behind.
                let _ = std::fs::remove_file(&path);
                Err(e)
            }
        };
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "no free name",
    ))
}

fn write_png(file: std::fs::File, width: u32, height: u32, rgba: &[u8]) -> std::io::Result<()> {
    let mut out = std::io::BufWriter::new(file);
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Balanced);
        let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
        writer
            .write_image_data(rgba)
            .map_err(std::io::Error::other)?;
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_carries_the_video_and_the_moment() {
        assert_eq!(stem("holiday", 83.9), "holiday 0-01-23");
        assert_eq!(stem("holiday", 3723.0), "holiday 1-02-03");
        assert_eq!(stem("holiday", 0.0), "holiday 0-00-00");
        assert_eq!(stem("holiday", f64::NAN), "holiday 0-00-00");
        assert_eq!(stem("holiday", -4.0), "holiday 0-00-00");
    }

    #[test]
    fn characters_windows_refuses_are_replaced() {
        assert_eq!(clean("a:b*c?d\"e<f>g|h/i\\j"), "a_b_c_d_e_f_g_h_i_j");
        assert_eq!(clean("tab\there"), "tab_here");
    }

    #[test]
    fn trailing_dots_and_spaces_go_and_an_empty_name_gets_one() {
        assert_eq!(clean("movie. . "), "movie");
        assert_eq!(clean("   "), "frame");
        assert_eq!(clean(""), "frame");
        assert_eq!(clean("..."), "frame");
    }

    #[test]
    fn a_long_name_is_cut_by_characters_not_bytes() {
        let long = "あ".repeat(200);
        let cleaned = clean(&long);
        assert_eq!(cleaned.chars().count(), NAME_CHARS);
        // 60 characters of 3 bytes, a moment and the extension stay under 255 bytes.
        assert!(format!("{} 99-59-59 (1000).png", cleaned).len() < 255);
    }

    #[test]
    fn a_long_path_is_cut_from_the_front_and_keeps_the_file_name() {
        let p = Path::new("/home/someone/Pictures/vuna/holiday 0-01-23.png");
        assert_eq!(short(p, 200), p.to_string_lossy());
        let s = short(p, 32);
        assert!(
            s.starts_with('…') && s.ends_with("vuna/holiday 0-01-23.png"),
            "{s}"
        );
        assert!(s.chars().count() <= 32, "{s}");
        // A name longer than the room is cut in it, keeping its end.
        let long = Path::new("/a/b/an extremely long name of a video 0-01-23.png");
        let s = short(long, 20);
        assert!(s.chars().count() <= 20 && s.ends_with("0-01-23.png"), "{s}");
        let jp = Path::new("/ホーム/ピクチャ/vuna/とても長い名前の動画 0-00-05.png");
        assert!(short(jp, 24).chars().count() <= 24);
    }

    #[test]
    fn the_folder_is_vuna_inside_pictures() {
        assert_eq!(
            target_dir(Path::new("/home/x/Pictures")),
            Path::new("/home/x/Pictures/vuna")
        );
    }

    fn picture() -> Vec<u8> {
        // 2 x 2: red, green, blue, white.
        vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ]
    }

    #[test]
    fn saved_pictures_read_back_and_the_folder_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let target = target_dir(dir.path());
        let path = save_png(&target, "clip 0-00-05", 2, 2, &picture()).unwrap();
        assert_eq!(path, target.join("clip 0-00-05.png"));
        let mut reader =
            png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&path).unwrap()))
                .read_info()
                .unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (2, 2));
        assert_eq!(&buf[..info.buffer_size()], picture().as_slice());
    }

    #[test]
    fn an_existing_file_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let first = save_png(dir.path(), "same", 2, 2, &picture()).unwrap();
        let before = std::fs::read(&first).unwrap();
        let second = save_png(dir.path(), "same", 2, 2, &picture()).unwrap();
        let third = save_png(dir.path(), "same", 2, 2, &picture()).unwrap();
        assert_eq!(first.file_name().unwrap(), "same.png");
        assert_eq!(second.file_name().unwrap(), "same (2).png");
        assert_eq!(third.file_name().unwrap(), "same (3).png");
        assert_eq!(std::fs::read(&first).unwrap(), before);
    }

    #[test]
    fn a_file_that_is_not_ours_keeps_its_content() {
        let dir = tempfile::tempdir().unwrap();
        let theirs = dir.path().join("mine.png");
        std::fs::write(&theirs, b"precious").unwrap();
        let saved = save_png(dir.path(), "mine", 2, 2, &picture()).unwrap();
        assert_eq!(std::fs::read(&theirs).unwrap(), b"precious");
        assert_eq!(saved.file_name().unwrap(), "mine (2).png");
    }

    #[test]
    fn a_picture_that_does_not_fit_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        // Too few bytes for 2 x 2.
        let result = save_png(dir.path(), "short", 2, 2, &[0, 0, 0, 255]);
        assert!(result.is_err());
        assert!(!dir.path().join("short.png").exists());
    }

    #[test]
    fn the_pictures_folder_is_found() {
        // Whatever the machine says, there is an answer and it is a path to a folder name.
        if let Some(p) = pictures_dir() {
            assert!(p.is_absolute());
        }
    }
}
