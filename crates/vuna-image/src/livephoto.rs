//! Live Photo pairing. An iPhone Live Photo is a HEIC (or JPEG) plus a separate `.mov`, and the
//! two carry the same UUID: in the still it is the `ContentIdentifier` of Apple's MakerNote
//! (EXIF tag 0x927C, inner tag 0x0011), in the movie it is the QuickTime metadata item
//! `com.apple.quicktime.content.identifier`. [`content_identifier`] reads either one, so the app
//! can pair files by comparing the two strings.
//!
//! The MakerNote layout is documented by ExifTool and matches what is checked in the unit tests
//! against hand built data. It has not been tried against a real iPhone file in this repository
//! (no samples), so treat a `None` as "no identifier found", not as proof there is none.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::Format;
use crate::detect;
use crate::info::scan_path;
use crate::tiffread::{apple_content_identifier, maker_note};

/// The largest `moov` box that is read when looking for the identifier of a movie.
const MAX_MOOV: u64 = 32 << 20;
const KEY: &[u8] = b"com.apple.quicktime.content.identifier";

/// The Live Photo content identifier of a HEIC or JPEG still, or of a QuickTime or MP4 movie.
pub fn content_identifier(path: &Path) -> Option<String> {
    let mut head = [0u8; 64];
    let n = std::fs::File::open(path).ok()?.read(&mut head).ok()?;
    let head = &head[..n];
    if head.get(4..8) == Some(b"ftyp") && detect(head).is_none() {
        return mov_content_identifier(path);
    }
    let scan = scan_path(path).ok()?;
    if !matches!(scan.info.format, Format::Heic | Format::Jpeg) {
        return None;
    }
    let tiff = scan.exif_tiff?;
    apple_content_identifier(maker_note(&tiff)?)
}

fn children(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(head) = data.get(pos..pos + 8) {
        let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let kind = [head[4], head[5], head[6], head[7]];
        let end = if size == 0 {
            data.len()
        } else {
            pos.saturating_add(size)
        };
        let Some(payload) = data.get(pos + 8..end) else {
            break;
        };
        out.push((kind, payload));
        if end <= pos {
            break;
        }
        pos = end;
    }
    out
}

fn mov_content_identifier(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let moov = find_moov(&mut file)?;
    identifier_in_moov(&moov)
}

fn find_moov<R: Read + Seek>(r: &mut R) -> Option<Vec<u8>> {
    let mut pos = 0u64;
    for _ in 0..64 {
        r.seek(SeekFrom::Start(pos)).ok()?;
        let mut head = [0u8; 8];
        r.read_exact(&mut head).ok()?;
        let mut size = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
        let mut header = 8;
        if size == 1 {
            let mut big = [0u8; 8];
            r.read_exact(&mut big).ok()?;
            size = u64::from_be_bytes(big);
            header = 16;
        } else if size == 0 {
            size = r.seek(SeekFrom::End(0)).ok()?.checked_sub(pos)?;
        }
        if size < header {
            return None;
        }
        if &head[4..8] == b"moov" {
            let len = size - header;
            if len > MAX_MOOV {
                return None;
            }
            r.seek(SeekFrom::Start(pos + header)).ok()?;
            let mut buf = vec![0u8; usize::try_from(len).ok()?];
            r.read_exact(&mut buf).ok()?;
            return Some(buf);
        }
        pos = pos.checked_add(size)?;
    }
    None
}

fn identifier_in_moov(moov: &[u8]) -> Option<String> {
    // Apple writes the metadata box straight under `moov`, ffmpeg under `moov/udta`.
    let mut metas: Vec<&[u8]> = Vec::new();
    for (kind, payload) in children(moov) {
        match &kind {
            b"meta" => metas.push(payload),
            b"udta" => metas.extend(
                children(payload)
                    .into_iter()
                    .filter(|(k, _)| k == b"meta")
                    .map(|(_, p)| p),
            ),
            _ => {}
        }
    }
    metas.into_iter().find_map(identifier_in_meta)
}

fn identifier_in_meta(meta: &[u8]) -> Option<String> {
    // QuickTime writes `meta` as a plain container, ISO files (and ffmpeg) as a full box.
    let mut boxes = children(meta);
    if !boxes.iter().any(|(k, _)| k == b"keys") {
        boxes = children(meta.get(4..)?);
    }
    let (_, keys) = boxes.iter().find(|(k, _)| k == b"keys")?;
    let (_, ilst) = boxes.iter().find(|(k, _)| k == b"ilst")?;

    // keys: version and flags, entry count, then entries of (size, namespace, name).
    let count = u32::from_be_bytes(keys.get(4..8)?.try_into().ok()?) as usize;
    let mut pos = 8;
    let mut index = None;
    for i in 0..count.min(4096) {
        let size = u32::from_be_bytes(keys.get(pos..pos + 4)?.try_into().ok()?) as usize;
        let name = keys.get(pos + 8..pos.checked_add(size)?)?;
        if name == KEY {
            index = Some(i as u32 + 1);
            break;
        }
        pos = pos.checked_add(size.max(8))?;
    }
    let index = index?;
    for (kind, item) in children(ilst) {
        if u32::from_be_bytes(kind) != index {
            continue;
        }
        for (k, data) in children(item) {
            if &k == b"data" {
                // type indicator and locale come first.
                let text = data.get(8..)?;
                let text = String::from_utf8_lossy(text)
                    .trim_matches('\0')
                    .trim()
                    .to_owned();
                return (!text.is_empty()).then_some(text);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(kind: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut v = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(payload);
        v
    }

    /// A QuickTime movie with the content identifier as the second metadata key. With
    /// `ffmpeg_layout` the metadata box is a full box inside `udta`, as ffmpeg writes it.
    fn movie(id: &str, ffmpeg_layout: bool) -> Vec<u8> {
        let key = |name: &[u8]| bx(b"mdta", name);
        let mut keys = vec![0, 0, 0, 0];
        keys.extend_from_slice(&2u32.to_be_bytes());
        keys.extend(key(b"com.apple.quicktime.make"));
        keys.extend(key(KEY));
        let mut data = vec![0, 0, 0, 1, 0, 0, 0, 0];
        data.extend_from_slice(id.as_bytes());
        let item = |index: u32, payload: &[u8]| bx(&index.to_be_bytes(), &bx(b"data", payload));
        let mut ilst = item(1, b"\0\0\0\x01\0\0\0\0Apple");
        ilst.extend(item(2, &data));
        let meta = [
            bx(b"hdlr", &[0; 24]),
            bx(b"keys", &keys),
            bx(b"ilst", &ilst),
        ]
        .concat();
        let moov = if ffmpeg_layout {
            let full_meta = [&[0u8; 4][..], &meta].concat();
            bx(b"moov", &bx(b"udta", &bx(b"meta", &full_meta)))
        } else {
            bx(b"moov", &bx(b"meta", &meta))
        };
        [
            bx(b"ftyp", b"qt  \0\0\0\0qt  "),
            bx(b"mdat", &[0; 32]),
            moov,
        ]
        .concat()
    }

    #[test]
    fn reads_the_identifier_of_a_movie_whose_moov_comes_last() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("IMG_0001.MOV");
        let id = "A1B2C3D4-0000-4000-8000-0123456789AB";
        for ffmpeg_layout in [false, true] {
            std::fs::write(&path, movie(id, ffmpeg_layout)).unwrap();
            assert_eq!(
                content_identifier(&path).as_deref(),
                Some(id),
                "ffmpeg layout {ffmpeg_layout}"
            );
        }
    }

    #[test]
    fn no_identifier_in_files_without_one() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.mov");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(content_identifier(&empty), None);
        let text = dir.path().join("a.jpg");
        std::fs::write(&text, b"not a picture at all, really").unwrap();
        assert_eq!(content_identifier(&text), None);
        assert_eq!(content_identifier(&dir.path().join("missing")), None);
    }

    #[test]
    fn truncated_movies_never_panic() {
        let dir = tempfile::tempdir().unwrap();
        let full = movie("A1B2C3D4-0000-4000-8000-0123456789AB", true);
        for n in 0..full.len() {
            let path = dir.path().join("t.mov");
            std::fs::write(&path, &full[..n]).unwrap();
            let _ = content_identifier(&path);
        }
    }
}
