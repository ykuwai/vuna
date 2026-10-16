//! File paths in the edit file, readable on every system.
//!
//! A relative path (a take in the video's own folder, `.clip.mp4.vuna-edit/takes/take-1.wav`) is
//! written with `/` between its parts whatever the system, and read with `\` accepted as well:
//! a sidecar written on Windows names the same file on macOS and Linux. An absolute path is
//! written as the system has it. A path that is not Unicode (possible on Linux) is written as
//! `vuna-bytes:` and the hex of its bytes, instead of making the whole file unwritable.

use serde::{Deserialize, Deserializer, Serializer};
use std::path::{Component, Path, PathBuf};

const BYTES: &str = "vuna-bytes:";

/// The text a path is kept as.
pub fn to_text(path: &Path) -> String {
    if path.is_relative() {
        let parts: Option<Vec<&str>> = path
            .components()
            .map(|c| match c {
                Component::Normal(s) => s.to_str(),
                Component::CurDir => Some("."),
                Component::ParentDir => Some(".."),
                _ => None,
            })
            .collect();
        if let Some(parts) = parts {
            return parts.join("/");
        }
    }
    match path.to_str() {
        Some(s) => s.to_string(),
        None => bytes_text(path),
    }
}

#[cfg(unix)]
fn bytes_text(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let hex: String = path
        .as_os_str()
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{BYTES}{hex}")
}

#[cfg(not(unix))]
fn bytes_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The path kept as `text`.
pub fn from_text(text: &str) -> PathBuf {
    if let Some(hex) = text.strip_prefix(BYTES)
        && let Some(p) = from_hex(hex)
    {
        return p;
    }
    // Written on Windows: `\` between the parts of a relative path.
    if !cfg!(windows) && text.contains('\\') && !text.starts_with('/') {
        let looks_absolute = text.as_bytes().get(1) == Some(&b':') || text.starts_with("\\\\");
        if !looks_absolute {
            return PathBuf::from(text.replace('\\', "/"));
        }
    }
    PathBuf::from(text)
}

#[cfg(unix)]
fn from_hex(hex: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect();
    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes?)))
}

#[cfg(not(unix))]
fn from_hex(_hex: &str) -> Option<PathBuf> {
    None
}

/// `path`, a relative one taken against `dir` (a clip's file next to its video).
pub fn resolve(path: &Path, dir: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        dir.join(path)
    }
}

pub fn serialize<S: Serializer>(path: &Path, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&to_text(path))
}

pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> {
    let text = String::deserialize(d)?;
    Ok(from_text(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_use_slashes_and_read_backslashes() {
        let p: PathBuf = [".clip.mp4.vuna-edit", "takes", "take-1.wav"]
            .iter()
            .collect();
        assert_eq!(to_text(&p), ".clip.mp4.vuna-edit/takes/take-1.wav");
        let back = from_text(".clip.mp4.vuna-edit\\takes\\take-1.wav");
        assert_eq!(back.components().count(), 3);
        assert_eq!(back.file_name().unwrap(), "take-1.wav");
        // A Windows absolute path is left as it is.
        assert_eq!(
            from_text("C:\\music\\a.wav"),
            PathBuf::from("C:\\music\\a.wav")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_unicode_survives() {
        use std::os::unix::ffi::OsStringExt;
        let p = PathBuf::from(std::ffi::OsString::from_vec(b"/v/caf\xe9.wav".to_vec()));
        let text = to_text(&p);
        assert!(text.starts_with(BYTES));
        assert_eq!(from_text(&text), p);
        let rel = PathBuf::from(std::ffi::OsString::from_vec(b"t/\xff.wav".to_vec()));
        assert_eq!(from_text(&to_text(&rel)), rel);
    }
}
