//! The cover of a song that has no picture of its own: the image file its folder keeps, by the
//! names music software and rippers write (`cover.jpg`, `folder.jpg`, `front.jpg`, Windows
//! Media Player's `AlbumArt_{...}_Large.jpg`), in any case.

use std::path::{Path, PathBuf};

/// The names looked for, best first. `*` stands for anything (one place, in the middle).
const NAMES: &[&str] = &[
    "cover.jpg",
    "cover.jpeg",
    "cover.png",
    "folder.jpg",
    "folder.jpeg",
    "folder.png",
    "front.jpg",
    "front.jpeg",
    "front.png",
    "albumart*large.jpg",
    "albumart*.jpg",
    "albumart*.png",
];

/// The folder cover in `dir`, if it has one. One directory read; no file is opened.
pub fn find_folder_cover(dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(usize, String, PathBuf)> = None;
    for entry in entries.filter_map(|e| e.ok()) {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let Some(rank) = NAMES.iter().position(|pattern| matches(pattern, &name)) else {
            continue;
        };
        // The best name wins; between two of the same rank, the first by name, so the answer
        // does not depend on the order the directory lists in.
        let better = best
            .as_ref()
            .is_none_or(|(r, n, _)| (rank, &name) < (*r, n));
        if better {
            best = Some((rank, name, entry.path()));
        }
    }
    best.map(|(_, _, path)| path)
}

fn matches(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((head, tail)) => {
            name.len() >= head.len() + tail.len() && name.starts_with(head) && name.ends_with(tail)
        }
    }
}

/// The type of an encoded picture by its first bytes, for the formats covers come in.
pub fn sniff_mime(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if data.starts_with(b"GIF8") {
        Some("image/gif")
    } else if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some("image/webp")
    } else if data.starts_with(b"BM") {
        Some("image/bmp")
    } else {
        None
    }
}

/// The file extension (without the dot) to save a picture of type `mime` under; `None` for a
/// type that is not a picture vuna can show.
pub fn extension_for_mime(mime: &str) -> Option<&'static str> {
    match mime.to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "image/bmp" => Some("bmp"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir_with(names: &[&str]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for n in names {
            std::fs::write(tmp.path().join(n), b"x").unwrap();
        }
        tmp
    }

    fn found(names: &[&str]) -> Option<String> {
        let tmp = dir_with(names);
        find_folder_cover(tmp.path()).map(|p| p.file_name().unwrap().to_string_lossy().into())
    }

    #[test]
    fn the_best_name_wins_in_any_case() {
        assert_eq!(found(&["01.mp3", "Cover.JPG"]), Some("Cover.JPG".into()));
        assert_eq!(
            found(&["folder.jpg", "front.png", "COVER.png"]),
            Some("COVER.png".into())
        );
        assert_eq!(
            found(&["front.jpeg", "Folder.jpg"]),
            Some("Folder.jpg".into())
        );
        assert_eq!(
            found(&[
                "AlbumArtSmall.jpg",
                "AlbumArt_{1234-5678}_Large.jpg",
                "AlbumArt_{1234-5678}_Small.jpg"
            ]),
            Some("AlbumArt_{1234-5678}_Large.jpg".into())
        );
        assert_eq!(
            found(&["AlbumArtSmall.jpg"]),
            Some("AlbumArtSmall.jpg".into())
        );
    }

    #[test]
    fn other_pictures_and_folders_are_not_covers() {
        assert_eq!(
            found(&["back.jpg", "scan 1.jpg", "cover.txt", "cover.jpg.part"]),
            None
        );
        let tmp = dir_with(&[]);
        std::fs::create_dir(tmp.path().join("cover.jpg")).unwrap();
        assert_eq!(find_folder_cover(tmp.path()), None);
        assert_eq!(find_folder_cover(&tmp.path().join("missing")), None);
    }

    #[test]
    fn pictures_are_told_by_their_first_bytes() {
        assert_eq!(sniff_mime(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(
            sniff_mime(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0]),
            Some("image/png")
        );
        assert_eq!(sniff_mime(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_mime(b"hello"), None);
        assert_eq!(sniff_mime(&[]), None);
        assert_eq!(extension_for_mime("image/JPEG"), Some("jpg"));
        assert_eq!(extension_for_mime("image/png"), Some("png"));
        assert_eq!(extension_for_mime("text/plain"), None);
    }
}
