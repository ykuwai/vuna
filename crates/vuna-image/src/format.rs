use std::io::Read;
use std::path::Path;

use crate::tiffread::Tiff;
use crate::{Error, Result};

/// How many bytes from the start of a file `detect` and `read_info` look at first.
pub const PREFIX_LEN: usize = 64 * 1024;

/// The camera RAW families.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RawKind {
    Cr2,
    Cr3,
    Nef,
    Arw,
    Orf,
    Rw2,
    Raf,
    Dng,
}

/// A picture file format, found from the first bytes of a file (never from its extension, apart
/// from the RAW fallback in [`detect_path`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Jpeg,
    Png,
    /// A PNG with an `acTL` chunk. Only found when the chunk lies in the prefix that was looked at
    /// (it must come before the first `IDAT`, so it nearly always does).
    Apng,
    Gif,
    /// Still or animated; `ImageInfo::animated` tells which.
    WebP,
    Bmp,
    Tiff,
    /// HEIC and HEIF stills. Decodable with the `heic` feature (on by default).
    Heic,
    /// Recognised, not decodable yet.
    Avif,
    /// Recognised, not decodable yet.
    Jxl,
    /// Decodable only as an embedded preview, with the `raw-preview` feature.
    Raw(RawKind),
    /// Recognised, not decodable yet.
    Svg,
}

impl Format {
    /// Whether `decode` can produce pixels for this format in this build.
    pub fn is_decodable(self) -> bool {
        match self {
            Format::Jpeg
            | Format::Png
            | Format::Apng
            | Format::Gif
            | Format::WebP
            | Format::Bmp
            | Format::Tiff => true,
            Format::Heic => cfg!(feature = "heic"),
            Format::Avif | Format::Jxl | Format::Svg | Format::Raw(_) => false,
        }
    }

    /// Whether the format can hold more than one frame of animation.
    pub fn can_animate(self) -> bool {
        matches!(self, Format::Apng | Format::Gif | Format::WebP)
    }

    pub fn mime(self) -> &'static str {
        match self {
            Format::Jpeg => "image/jpeg",
            Format::Png => "image/png",
            Format::Apng => "image/apng",
            Format::Gif => "image/gif",
            Format::WebP => "image/webp",
            Format::Bmp => "image/bmp",
            Format::Tiff => "image/tiff",
            Format::Heic => "image/heic",
            Format::Avif => "image/avif",
            Format::Jxl => "image/jxl",
            Format::Svg => "image/svg+xml",
            Format::Raw(_) => "image/x-dcraw",
        }
    }
}

/// Finds the format from the first bytes of a file (64 KiB are plenty, 32 bytes find most).
pub fn detect(prefix: &[u8]) -> Option<Format> {
    if prefix.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(Format::Jpeg);
    }
    if prefix.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(if png_has_actl(prefix) {
            Format::Apng
        } else {
            Format::Png
        });
    }
    if prefix.starts_with(b"GIF87a") || prefix.starts_with(b"GIF89a") {
        return Some(Format::Gif);
    }
    if prefix.len() >= 12 && &prefix[..4] == b"RIFF" && &prefix[8..12] == b"WEBP" {
        return Some(Format::WebP);
    }
    if prefix.starts_with(b"FUJIFILMCCD-RAW") {
        return Some(Format::Raw(RawKind::Raf));
    }
    if prefix.starts_with(b"IIRO") || prefix.starts_with(b"IIRS") || prefix.starts_with(b"MMOR") {
        return Some(Format::Raw(RawKind::Orf));
    }
    if prefix.starts_with(b"IIU\0") {
        return Some(Format::Raw(RawKind::Rw2));
    }
    if let Some(tiff) = Tiff::parse(prefix) {
        return Some(tiff_family(&tiff));
    }
    if prefix.starts_with(b"II+\0") || prefix.starts_with(b"MM\0+") {
        return Some(Format::Tiff);
    }
    if prefix.starts_with(&[0xFF, 0x0A])
        || prefix.starts_with(&[
            0, 0, 0, 0x0C, b'J', b'X', b'L', b' ', 0x0D, 0x0A, 0x87, 0x0A,
        ])
    {
        return Some(Format::Jxl);
    }
    if prefix.len() >= 12 && &prefix[4..8] == b"ftyp" {
        return ftyp_format(prefix);
    }
    if is_bmp(prefix) {
        return Some(Format::Bmp);
    }
    if is_svg(prefix) {
        return Some(Format::Svg);
    }
    None
}

/// Like [`detect`], reading the first 64 KiB of `path`. A TIFF that carries a RAW extension
/// (`.nef`, `.arw`, `.dng`, `.cr2`) is reported as that RAW family when the bytes alone could
/// not tell.
pub fn detect_path(path: &Path) -> Result<Format> {
    let mut prefix = Vec::with_capacity(PREFIX_LEN);
    std::fs::File::open(path)?
        .take(PREFIX_LEN as u64)
        .read_to_end(&mut prefix)?;
    let found = detect(&prefix).ok_or(Error::Unrecognized)?;
    if found == Format::Tiff
        && let Some(kind) = raw_kind_from_extension(path)
    {
        return Ok(Format::Raw(kind));
    }
    Ok(found)
}

pub(crate) fn raw_kind_from_extension(path: &Path) -> Option<RawKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "cr2" => RawKind::Cr2,
        "nef" | "nrw" => RawKind::Nef,
        "arw" | "sr2" | "srf" => RawKind::Arw,
        "dng" => RawKind::Dng,
        "orf" => RawKind::Orf,
        "rw2" => RawKind::Rw2,
        _ => return None,
    })
}

fn tiff_family(tiff: &Tiff<'_>) -> Format {
    // Canon CR2 has "CR" and a version right after the first IFD offset.
    if tiff.data.get(8..10) == Some(b"CR") {
        return Format::Raw(RawKind::Cr2);
    }
    let Some(ifd0) = tiff.ifd0() else {
        return Format::Tiff;
    };
    let mut make = String::new();
    for entry in tiff.entries(ifd0) {
        match entry.tag {
            // DNGVersion
            0xC612 => return Format::Raw(RawKind::Dng),
            0x010F => make = tiff.ascii(&entry).unwrap_or_default().to_ascii_uppercase(),
            _ => {}
        }
    }
    if make.starts_with("NIKON") {
        Format::Raw(RawKind::Nef)
    } else if make.starts_with("SONY") {
        Format::Raw(RawKind::Arw)
    } else {
        Format::Tiff
    }
}

fn ftyp_format(prefix: &[u8]) -> Option<Format> {
    let size = u32::from_be_bytes(prefix[..4].try_into().ok()?) as usize;
    let end = size.min(prefix.len());
    let major = &prefix[8..12];
    let mut brands = vec![major];
    if end > 16 {
        brands.extend(prefix[16..end].as_chunks::<4>().0.iter().map(|b| &b[..]));
    }
    let has = |wanted: &[&[u8; 4]]| brands.iter().any(|b| wanted.iter().any(|w| &w[..] == *b));
    if has(&[b"crx "]) {
        Some(Format::Raw(RawKind::Cr3))
    } else if has(&[b"avif", b"avis"]) {
        Some(Format::Avif)
    } else if has(&[
        b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"hevm", b"hevs", b"mif1", b"msf1",
    ]) {
        Some(Format::Heic)
    } else {
        None
    }
}

fn is_bmp(prefix: &[u8]) -> bool {
    if prefix.len() < 18 || &prefix[..2] != b"BM" {
        return false;
    }
    // The DIB header size says which of the known header versions follows the file header.
    let dib = u32::from_le_bytes([prefix[14], prefix[15], prefix[16], prefix[17]]);
    matches!(dib, 12 | 40 | 52 | 56 | 64 | 108 | 124)
}

fn is_svg(prefix: &[u8]) -> bool {
    let text = prefix.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(prefix);
    let text = &text[..text.len().min(4096)];
    let start = text.iter().position(|b| !b.is_ascii_whitespace());
    let Some(start) = start else { return false };
    let text = &text[start..];
    if text.first() != Some(&b'<') {
        return false;
    }
    let contains = |needle: &[u8]| text.windows(needle.len()).any(|w| w == needle);
    if text.starts_with(b"<svg") {
        return true;
    }
    (text.starts_with(b"<?xml") || text.starts_with(b"<!"))
        && contains(b"<svg")
        && !contains(b"<html")
}

/// Whether a PNG's chunks up to the first `IDAT` include `acTL`.
fn png_has_actl(prefix: &[u8]) -> bool {
    let mut pos = 8;
    while let Some(header) = prefix.get(pos..pos + 8) {
        let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        match &header[4..8] {
            b"acTL" => return true,
            b"IDAT" | b"IEND" => return false,
            _ => {}
        }
        pos = match pos.checked_add(12).and_then(|p| p.checked_add(len)) {
            Some(next) => next,
            None => return false,
        };
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ftyp(major: &[u8; 4], compat: &[&[u8; 4]]) -> Vec<u8> {
        let size = 16 + 4 * compat.len();
        let mut v = (size as u32).to_be_bytes().to_vec();
        v.extend_from_slice(b"ftyp");
        v.extend_from_slice(major);
        v.extend_from_slice(&[0, 0, 0, 0]);
        for c in compat {
            v.extend_from_slice(*c);
        }
        v.extend_from_slice(&[0; 32]);
        v
    }

    fn tiff_with(make: &str, extra_tag: Option<u16>) -> Vec<u8> {
        let mut t = b"II*\0".to_vec();
        t.extend_from_slice(&8u32.to_le_bytes());
        let n = 1 + usize::from(extra_tag.is_some());
        t.extend_from_slice(&(n as u16).to_le_bytes());
        let make_at = 8 + 2 + n * 12 + 4;
        t.extend_from_slice(&0x010Fu16.to_le_bytes());
        t.extend_from_slice(&2u16.to_le_bytes());
        t.extend_from_slice(&(make.len() as u32 + 1).to_le_bytes());
        t.extend_from_slice(&(make_at as u32).to_le_bytes());
        if let Some(tag) = extra_tag {
            t.extend_from_slice(&tag.to_le_bytes());
            t.extend_from_slice(&1u16.to_le_bytes());
            t.extend_from_slice(&4u32.to_le_bytes());
            t.extend_from_slice(&[1, 4, 0, 0]);
        }
        t.extend_from_slice(&0u32.to_le_bytes());
        t.extend_from_slice(make.as_bytes());
        t.push(0);
        t
    }

    fn png_with(chunks: &[&[u8; 4]]) -> Vec<u8> {
        let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
        for name in chunks {
            v.extend_from_slice(&4u32.to_be_bytes());
            v.extend_from_slice(*name);
            v.extend_from_slice(&[0; 8]);
        }
        v
    }

    #[test]
    fn detects_by_magic_bytes() {
        let mut cr2 = b"II*\0\x10\0\0\0CR\x02\0".to_vec();
        cr2.resize(64, 0);
        let table: Vec<(&str, Vec<u8>, Option<Format>)> = vec![
            (
                "jpeg",
                vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16],
                Some(Format::Jpeg),
            ),
            ("png", png_with(&[b"IHDR", b"IDAT"]), Some(Format::Png)),
            (
                "apng",
                png_with(&[b"IHDR", b"acTL", b"IDAT"]),
                Some(Format::Apng),
            ),
            (
                "png, actl after idat",
                png_with(&[b"IHDR", b"IDAT", b"acTL"]),
                Some(Format::Png),
            ),
            ("gif87", b"GIF87a\x01\0\x01\0".to_vec(), Some(Format::Gif)),
            ("gif89", b"GIF89a\x01\0\x01\0".to_vec(), Some(Format::Gif)),
            (
                "webp",
                b"RIFF\x24\0\0\0WEBPVP8 ".to_vec(),
                Some(Format::WebP),
            ),
            ("wav is not webp", b"RIFF\x24\0\0\0WAVEfmt ".to_vec(), None),
            (
                "bmp",
                {
                    let mut v = b"BM".to_vec();
                    v.resize(14, 0);
                    v.extend_from_slice(&40u32.to_le_bytes());
                    v
                },
                Some(Format::Bmp),
            ),
            (
                "BM text is not bmp",
                b"BM is not a bitmap, really".to_vec(),
                None,
            ),
            (
                "tiff le",
                b"II*\0\x08\0\0\0\0\0".to_vec(),
                Some(Format::Tiff),
            ),
            (
                "tiff be",
                b"MM\0*\0\0\0\x08\0\0".to_vec(),
                Some(Format::Tiff),
            ),
            ("bigtiff", b"II+\0\x08\0\0\0".to_vec(), Some(Format::Tiff)),
            (
                "heic",
                ftyp(b"heic", &[b"mif1", b"heic"]),
                Some(Format::Heic),
            ),
            (
                "heic mif1 major",
                ftyp(b"mif1", &[b"heic"]),
                Some(Format::Heic),
            ),
            (
                "avif",
                ftyp(b"avif", &[b"mif1", b"miaf"]),
                Some(Format::Avif),
            ),
            (
                "avif under mif1",
                ftyp(b"mif1", &[b"avif", b"miaf"]),
                Some(Format::Avif),
            ),
            (
                "cr3",
                ftyp(b"crx ", &[b"crx ", b"isom"]),
                Some(Format::Raw(RawKind::Cr3)),
            ),
            ("mp4 is not an image", ftyp(b"isom", &[b"mp41"]), None),
            ("mov is not an image", ftyp(b"qt  ", &[b"qt  "]), None),
            (
                "jxl codestream",
                vec![0xFF, 0x0A, 1, 2, 3],
                Some(Format::Jxl),
            ),
            (
                "jxl container",
                vec![
                    0, 0, 0, 0x0C, b'J', b'X', b'L', b' ', 0x0D, 0x0A, 0x87, 0x0A,
                ],
                Some(Format::Jxl),
            ),
            (
                "raf",
                b"FUJIFILMCCD-RAW 0201".to_vec(),
                Some(Format::Raw(RawKind::Raf)),
            ),
            (
                "orf",
                b"IIRO\x08\0\0\0".to_vec(),
                Some(Format::Raw(RawKind::Orf)),
            ),
            (
                "rw2",
                b"IIU\0\x18\0\0\0".to_vec(),
                Some(Format::Raw(RawKind::Rw2)),
            ),
            ("cr2", cr2, Some(Format::Raw(RawKind::Cr2))),
            (
                "dng",
                tiff_with("Apple", Some(0xC612)),
                Some(Format::Raw(RawKind::Dng)),
            ),
            (
                "nef",
                tiff_with("NIKON CORPORATION", None),
                Some(Format::Raw(RawKind::Nef)),
            ),
            (
                "arw",
                tiff_with("SONY", None),
                Some(Format::Raw(RawKind::Arw)),
            ),
            (
                "plain tiff with a make",
                tiff_with("Canon", None),
                Some(Format::Tiff),
            ),
            (
                "svg",
                b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>".to_vec(),
                Some(Format::Svg),
            ),
            (
                "svg with xml prolog and bom",
                b"\xEF\xBB\xBF  <?xml version=\"1.0\"?>\n<!-- x --><svg width=\"1\"/>".to_vec(),
                Some(Format::Svg),
            ),
            (
                "html is not svg",
                b"<!DOCTYPE html><html><svg></svg></html>".to_vec(),
                None,
            ),
            ("text", b"hello world".to_vec(), None),
            ("empty", Vec::new(), None),
            ("one byte", vec![0xFF], None),
        ];
        for (name, bytes, want) in table {
            assert_eq!(detect(&bytes), want, "{name}");
        }
    }

    #[test]
    fn support_flags_match_the_documented_scope() {
        for f in [
            Format::Jpeg,
            Format::Png,
            Format::Apng,
            Format::Gif,
            Format::WebP,
        ] {
            assert!(f.is_decodable());
        }
        for f in [
            Format::Avif,
            Format::Jxl,
            Format::Svg,
            Format::Raw(RawKind::Cr2),
        ] {
            assert!(!f.is_decodable());
        }
        assert_eq!(Format::Heic.is_decodable(), cfg!(feature = "heic"));
        assert!(Format::Gif.can_animate() && !Format::Jpeg.can_animate());
    }
}
