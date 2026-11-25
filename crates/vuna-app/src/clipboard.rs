//! The system clipboard for images. On X11 and Wayland the program that copied stays the
//! clipboard's owner and serves the data to whoever pastes, so the `Clipboard` is kept for the
//! life of the app instead of being dropped after each copy (which would empty the clipboard).

use crate::sync::MutexExt;
use std::borrow::Cow;
use std::sync::Mutex;

static HOLDER: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

/// Puts an RGBA8 picture (`width * height * 4` bytes) on the clipboard. Safe to call from any
/// thread.
pub fn set_image(width: u32, height: u32, rgba: Vec<u8>) -> Result<(), String> {
    let mut holder = HOLDER.locked();
    if holder.is_none() {
        *holder = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
    }
    let clipboard = holder.as_mut().expect("just filled");
    clipboard
        .set_image(arboard::ImageData {
            width: width as usize,
            height: height as usize,
            bytes: Cow::Owned(rgba),
        })
        .map_err(|e| e.to_string())
}

/// What is on the clipboard for a paste into the viewer.
#[derive(Debug)]
pub enum Pasted {
    /// A text that names a file that is there (a path, a quoted path, a `file://` link).
    File(std::path::PathBuf),
    /// A picture (RGBA8, `width * height * 4` bytes).
    Image {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    /// Neither.
    Nothing,
}

/// The first line of `text` as a path: quotes taken off, a `file://` link decoded, `~` at the
/// start taken for the home folder. `None` when it is empty.
pub fn path_in_text(text: &str) -> Option<std::path::PathBuf> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line
        .trim_matches(|c| c == '"' || c == '\'' || c == '`' || c == '<' || c == '>')
        .trim();
    if line.is_empty() {
        return None;
    }
    if let Some(rest) = line.strip_prefix("file://") {
        // file:///C:/x on Windows, file:///home/x elsewhere; %20 and its kind decoded.
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        let decoded = percent_decode(rest);
        let decoded = if cfg!(windows) {
            decoded.trim_start_matches('/').to_string()
        } else {
            decoded
        };
        return Some(std::path::PathBuf::from(decoded));
    }
    if let Some(rest) = line.strip_prefix("~/")
        && let Some(home) = vuna_core::sandbox::real_home()
            .map(std::path::PathBuf::into_os_string)
            .or_else(|| std::env::var_os("USERPROFILE"))
    {
        // (In the App Sandbox `$HOME` is vuna's container: the user means their own.)
        return Some(std::path::PathBuf::from(home).join(rest));
    }
    Some(std::path::PathBuf::from(line))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Whether the clipboard holds some text (what a text field can paste). Safe to call from any
/// thread.
pub fn has_text() -> bool {
    let mut holder = HOLDER.locked();
    if holder.is_none() {
        match arboard::Clipboard::new() {
            Ok(c) => *holder = Some(c),
            Err(_) => return false,
        }
    }
    holder
        .as_mut()
        .expect("just filled")
        .get_text()
        .is_ok_and(|t| !t.is_empty())
}

/// What the clipboard holds: a file's path first (a text), else a picture. Safe to call from any
/// thread.
pub fn get() -> Pasted {
    let mut holder = HOLDER.locked();
    if holder.is_none() {
        match arboard::Clipboard::new() {
            Ok(c) => *holder = Some(c),
            Err(_) => return Pasted::Nothing,
        }
    }
    let clipboard = holder.as_mut().expect("just filled");
    if let Ok(text) = clipboard.get_text()
        && let Some(path) = path_in_text(&text)
        && path.is_file()
    {
        return Pasted::File(path);
    }
    match clipboard.get_image() {
        Ok(img) if img.width > 0 && img.height > 0 => Pasted::Image {
            width: img.width as u32,
            height: img.height as u32,
            rgba: img.bytes.into_owned(),
        },
        _ => Pasted::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn a_path_is_read_from_what_was_copied() {
        assert_eq!(
            path_in_text("  /a/b c.png \n"),
            Some(PathBuf::from("/a/b c.png"))
        );
        assert_eq!(
            path_in_text("\"/a/b.png\""),
            Some(PathBuf::from("/a/b.png"))
        );
        assert_eq!(path_in_text("'/a/b.png'"), Some(PathBuf::from("/a/b.png")));
        assert_eq!(
            path_in_text("\n\n/first\n/second"),
            Some(PathBuf::from("/first"))
        );
        assert_eq!(path_in_text("   "), None);
        assert_eq!(path_in_text(""), None);
    }

    #[test]
    fn a_file_link_is_decoded() {
        if cfg!(windows) {
            assert_eq!(
                path_in_text("file:///C:/My%20Pictures/a.png"),
                Some(PathBuf::from("C:/My Pictures/a.png"))
            );
        } else {
            assert_eq!(
                path_in_text("file:///home/me/My%20Pictures/%E5%86%99%E7%9C%9F.png"),
                Some(PathBuf::from("/home/me/My Pictures/写真.png"))
            );
        }
    }

    #[test]
    fn a_broken_escape_is_left_as_it_is() {
        assert_eq!(percent_decode("a%2"), "a%2");
        assert_eq!(percent_decode("a%zzb"), "a%zzb");
    }
}
