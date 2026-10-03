//! Carrying a JPEG's EXIF over to the edited copy: find the APP1 segment, patch what the edit
//! made untrue (Orientation, pixel dimensions, the embedded thumbnail link) in place, and put it
//! into the new file. Nothing is re-encoded, so every other tag (camera, date, GPS) is carried
//! byte for byte.
//!
//! Limits. PNG and WebP carry no EXIF in this phase (PNG has an `eXIf` chunk and WebP an `EXIF`
//! chunk; writing them is a later task). The embedded thumbnail of the original stays in the
//! file as unreferenced bytes (its link is cut, so readers do not show a stale one); a later
//! version can rebuild it. A JPEG with no APP1 Exif segment, or any other source format, gets no
//! EXIF.

const EXIF_HEADER: &[u8; 6] = b"Exif\0\0";

/// The TIFF block of the Exif APP1 segment of a JPEG, when it has one before the image data.
pub fn jpeg_exif_tiff(jpeg: &[u8]) -> Option<&[u8]> {
    if jpeg.get(..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut pos = 2;
    loop {
        // Markers are 0xFF, optionally padded with more 0xFF.
        if *jpeg.get(pos)? != 0xFF {
            return None;
        }
        while *jpeg.get(pos + 1)? == 0xFF {
            pos += 1;
        }
        let marker = *jpeg.get(pos + 1)?;
        match marker {
            0xD9 | 0xDA => return None,
            0x01 | 0xD0..=0xD7 => {
                pos += 2;
                continue;
            }
            _ => {}
        }
        let len = usize::from(u16::from_be_bytes([
            *jpeg.get(pos + 2)?,
            *jpeg.get(pos + 3)?,
        ]));
        if len < 2 {
            return None;
        }
        let data = jpeg.get(pos + 4..pos + 2 + len)?;
        if marker == 0xE1 && data.starts_with(EXIF_HEADER) {
            return Some(&data[EXIF_HEADER.len()..]);
        }
        pos += 2 + len;
    }
}

/// An APP1 segment (marker, length, `Exif\0\0`, TIFF block), or `None` if it would not fit the
/// 64 KiB segment limit.
pub fn app1_segment(tiff: &[u8]) -> Option<Vec<u8>> {
    let len = u16::try_from(2 + EXIF_HEADER.len() + tiff.len()).ok()?;
    let mut out = Vec::with_capacity(4 + EXIF_HEADER.len() + tiff.len());
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(EXIF_HEADER);
    out.extend_from_slice(tiff);
    Some(out)
}

/// Puts `segment` into a JPEG right after SOI (and after a JFIF APP0 if there is one, which is
/// the order the JFIF and Exif specifications both accept).
pub fn insert_segment(jpeg: &[u8], segment: &[u8]) -> Vec<u8> {
    let mut at = 2.min(jpeg.len());
    if jpeg.get(2..4) == Some(&[0xFF, 0xE0]) && jpeg.len() >= 6 {
        let len = usize::from(u16::from_be_bytes([jpeg[4], jpeg[5]]));
        at = (4 + len).min(jpeg.len());
    }
    let mut out = Vec::with_capacity(jpeg.len() + segment.len());
    out.extend_from_slice(&jpeg[..at]);
    out.extend_from_slice(segment);
    out.extend_from_slice(&jpeg[at..]);
    out
}

struct Tiff<'a> {
    bytes: &'a mut [u8],
    big: bool,
}

impl Tiff<'_> {
    fn u16_at(&self, at: usize) -> Option<u16> {
        let b = [*self.bytes.get(at)?, *self.bytes.get(at + 1)?];
        Some(if self.big {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    }

    fn u32_at(&self, at: usize) -> Option<u32> {
        let b: [u8; 4] = self.bytes.get(at..at + 4)?.try_into().ok()?;
        Some(if self.big {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    }

    fn put(&mut self, at: usize, data: &[u8]) -> Option<()> {
        self.bytes
            .get_mut(at..at + data.len())?
            .copy_from_slice(data);
        Some(())
    }

    fn put_u16(&mut self, at: usize, v: u16) -> Option<()> {
        let b = if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        };
        self.put(at, &b)
    }

    fn put_u32(&mut self, at: usize, v: u32) -> Option<()> {
        let b = if self.big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        };
        self.put(at, &b)
    }

    /// The entry offsets of the IFD at `ifd` and the offset of its next link.
    fn entries(&self, ifd: usize) -> Option<(Vec<usize>, usize)> {
        let count = usize::from(self.u16_at(ifd)?);
        let list: Vec<usize> = (0..count).map(|i| ifd + 2 + i * 12).collect();
        let next = ifd + 2 + count * 12;
        // The entries and the link must lie inside the block.
        self.bytes.get(next..next + 4)?;
        Some((list, next))
    }

    /// Sets a SHORT or LONG entry with a count of 1 to `v` (a SHORT only when it fits).
    fn set_number(&mut self, entry: usize, v: u32) {
        if self.u32_at(entry + 4) != Some(1) {
            return;
        }
        match self.u16_at(entry + 2) {
            Some(3) => {
                if let Ok(v) = u16::try_from(v) {
                    let _ = self.put_u16(entry + 8, v);
                    // The two spare bytes of the value field stay zero.
                    let _ = self.put(entry + 10, &[0, 0]);
                }
            }
            Some(4) => {
                let _ = self.put_u32(entry + 8, v);
            }
            _ => {}
        }
    }
}

/// Makes an EXIF TIFF block fit pixels that were already turned and cut: Orientation becomes 1,
/// the pixel dimension tags (when present) get `width` and `height`, and the link to the
/// embedded thumbnail (IFD1) is cut. Returns `false`, leaving the block possibly half patched,
/// when it is not a well formed TIFF block; callers then drop the EXIF rather than write it.
pub fn patch_for_edited_pixels(tiff: &mut [u8], width: u32, height: u32) -> bool {
    patch(tiff, width, height).is_some()
}

fn patch(bytes: &mut [u8], width: u32, height: u32) -> Option<()> {
    let big = match bytes.get(..2)? {
        b"MM" => true,
        b"II" => false,
        _ => return None,
    };
    let mut t = Tiff { bytes, big };
    if t.u16_at(2)? != 42 {
        return None;
    }
    let ifd0 = t.u32_at(4)? as usize;
    let (entries, next) = t.entries(ifd0)?;
    for e in entries {
        match t.u16_at(e)? {
            0x0112 => t.set_number(e, 1),
            0x8769 => {
                let exif_ifd = t.u32_at(e + 8)? as usize;
                let (sub, _) = t.entries(exif_ifd)?;
                for s in sub {
                    match t.u16_at(s)? {
                        0xA002 => t.set_number(s, width),
                        0xA003 => t.set_number(s, height),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if t.u32_at(next)? != 0 {
        t.put_u32(next, 0)?;
    }
    Some(())
}

/// The size in bytes of one value of a TIFF field type, 0 for a type this does not know.
fn type_size(ty: u16) -> usize {
    match ty {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => 0,
    }
}

/// Takes out where the picture was taken: the GPS IFD's entry leaves IFD0 (the entries after it
/// move up a place), and the GPS IFD and every value it points at are overwritten with zeros, so
/// no coordinate is left anywhere in the block. A block without GPS is left as it is. Returns
/// `false` when the block is not well formed; callers then drop the EXIF rather than write it.
pub fn strip_gps(tiff: &mut [u8]) -> bool {
    strip(tiff).is_some()
}

fn strip(bytes: &mut [u8]) -> Option<()> {
    let big = match bytes.get(..2)? {
        b"MM" => true,
        b"II" => false,
        _ => return None,
    };
    let mut t = Tiff { bytes, big };
    if t.u16_at(2)? != 42 {
        return None;
    }
    let ifd0 = t.u32_at(4)? as usize;
    let (entries, next) = t.entries(ifd0)?;
    let Some(at) = entries
        .iter()
        .copied()
        .find(|&e| t.u16_at(e) == Some(0x8825))
    else {
        return Some(());
    };
    let gps = t.u32_at(at + 8)? as usize;
    if let Some((gps_entries, gps_next)) = t.entries(gps) {
        for e in gps_entries {
            let size = type_size(t.u16_at(e + 2)?).saturating_mul(t.u32_at(e + 4)? as usize);
            if size > 4 {
                let off = t.u32_at(e + 8)? as usize;
                let end = off.saturating_add(size).min(t.bytes.len());
                if off < end {
                    t.bytes[off..end].fill(0);
                }
            }
        }
        t.bytes[gps..gps_next + 4].fill(0);
    }
    // Out of IFD0: the later entries and the link move up, the freed 12 bytes become zeros.
    let end = next + 4;
    t.bytes.copy_within(at + 12..end, at);
    t.bytes[end - 12..end].fill(0);
    let count = t.u16_at(ifd0)?;
    t.put_u16(ifd0, count - 1)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A block like [`sample_tiff`] with a GPS IFD (35° 41' 22.5" N, 139° 41' 30.25" E) linked
    /// from IFD0 before the Exif IFD's entry.
    pub fn sample_tiff_with_gps(big: bool) -> Vec<u8> {
        let p16 = |v: u16| {
            if big {
                v.to_be_bytes().to_vec()
            } else {
                v.to_le_bytes().to_vec()
            }
        };
        let p32 = |v: u32| {
            if big {
                v.to_be_bytes().to_vec()
            } else {
                v.to_le_bytes().to_vec()
            }
        };
        let entry = |tag: u16, ty: u16, count: u32, value: Vec<u8>| {
            let mut e = p16(tag);
            e.extend(p16(ty));
            e.extend(p32(count));
            let mut v = value;
            v.resize(4, 0);
            e.extend(v);
            e
        };
        let mut t = Vec::new();
        t.extend(if big { b"MM" } else { b"II" });
        t.extend(p16(42));
        t.extend(p32(8));
        // IFD0 at 8: four entries -> 2 + 48 + 4 = 54 bytes, ends at 62.
        t.extend(p16(4));
        t.extend(entry(0x010F, 2, 4, b"Cam\0".to_vec()));
        t.extend(entry(0x0112, 3, 1, p16(1)));
        t.extend(entry(0x8825, 4, 1, p32(62)));
        t.extend(entry(0x8769, 4, 1, p32(164)));
        t.extend(p32(0));
        assert_eq!(t.len(), 62);
        // GPS IFD at 62: four entries -> 2 + 48 + 4 = 54 bytes, ends at 116; the two rationals
        // of three values each follow at 116 and 140.
        t.extend(p16(4));
        t.extend(entry(1, 2, 2, b"N\0".to_vec()));
        t.extend(entry(2, 5, 3, p32(116)));
        t.extend(entry(3, 2, 2, b"E\0".to_vec()));
        t.extend(entry(4, 5, 3, p32(140)));
        t.extend(p32(0));
        assert_eq!(t.len(), 116);
        for (n, d) in [(35, 1), (41, 1), (225, 10), (139, 1), (41, 1), (3025, 100)] {
            t.extend(p32(n));
            t.extend(p32(d));
        }
        assert_eq!(t.len(), 164);
        // Exif IFD at 164: one entry.
        t.extend(p16(1));
        t.extend(entry(0xA002, 4, 1, p32(200)));
        t.extend(p32(0));
        t
    }

    #[test]
    fn gps_goes_and_leaves_no_coordinate_behind() {
        for big in [false, true] {
            let mut tiff = sample_tiff_with_gps(big);
            let seconds = if big {
                3025u32.to_be_bytes()
            } else {
                3025u32.to_le_bytes()
            };
            assert!(tiff.windows(4).any(|w| w == seconds));
            assert!(strip_gps(&mut tiff));
            assert!(find(&mut tiff, 0x8825).is_none(), "the GPS entry is gone");
            assert!(!tiff.windows(4).any(|w| w == seconds), "no coordinate left");
            assert!(!tiff.windows(2).any(|w| w == b"N\0"));
            // The other entries are still read, in order, and the Exif IFD still patches.
            assert!(find(&mut tiff, 0x010F).is_some() && find(&mut tiff, 0x8769).is_some());
            assert!(patch_for_edited_pixels(&mut tiff, 10, 20));
            // A block without GPS stays as it is.
            let mut plain = sample_tiff(big, 6);
            let before = plain.clone();
            assert!(strip_gps(&mut plain));
            assert_eq!(plain, before);
        }
        assert!(!strip_gps(&mut b"junk".to_vec()));
    }

    /// A little or big endian TIFF block with Orientation (6), Make, an Exif IFD with the pixel
    /// dimensions (200 x 100) and a second IFD (a "thumbnail") linked from IFD0.
    pub fn sample_tiff(big: bool, orientation: u16) -> Vec<u8> {
        let p16 = |v: u16| {
            if big {
                v.to_be_bytes().to_vec()
            } else {
                v.to_le_bytes().to_vec()
            }
        };
        let p32 = |v: u32| {
            if big {
                v.to_be_bytes().to_vec()
            } else {
                v.to_le_bytes().to_vec()
            }
        };
        let entry = |tag: u16, ty: u16, count: u32, value: Vec<u8>| {
            let mut e = p16(tag);
            e.extend(p16(ty));
            e.extend(p32(count));
            let mut v = value;
            v.resize(4, 0);
            e.extend(v);
            e
        };
        let mut t = Vec::new();
        t.extend(if big { b"MM" } else { b"II" });
        t.extend(p16(42));
        t.extend(p32(8));
        // IFD0 at 8: three entries -> 2 + 36 + 4 = 42 bytes, ends at 50.
        t.extend(p16(3));
        t.extend(entry(0x010F, 2, 4, b"Cam\0".to_vec()));
        t.extend(entry(0x0112, 3, 1, p16(orientation)));
        t.extend(entry(0x8769, 4, 1, p32(50)));
        t.extend(p32(80)); // IFD1
        assert_eq!(t.len(), 50);
        // Exif IFD at 50: two entries -> 2 + 24 + 4 = 30 bytes, ends at 80.
        t.extend(p16(2));
        t.extend(entry(0xA002, 4, 1, p32(200)));
        t.extend(entry(0xA003, 3, 1, p16(100)));
        t.extend(p32(0));
        assert_eq!(t.len(), 80);
        // IFD1 at 80: no entries.
        t.extend(p16(0));
        t.extend(p32(0));
        t
    }

    fn find(tiff: &mut [u8], tag: u16) -> Option<usize> {
        let big = &tiff[..2] == b"MM";
        let t = Tiff { bytes: tiff, big };
        let ifd0 = t.u32_at(4)? as usize;
        let (entries, _) = t.entries(ifd0)?;
        entries.into_iter().find(|&e| t.u16_at(e) == Some(tag))
    }

    #[test]
    fn patches_orientation_dimensions_and_thumbnail_link_in_both_byte_orders() {
        for big in [false, true] {
            let mut tiff = sample_tiff(big, 6);
            assert!(patch_for_edited_pixels(&mut tiff, 1234, 567));
            let orientation = find(&mut tiff, 0x0112).unwrap();
            let t = Tiff {
                bytes: &mut tiff,
                big,
            };
            assert_eq!(t.u16_at(orientation + 8), Some(1));
            // The camera make is untouched.
            assert_eq!(&t.bytes[8 + 2 + 8..8 + 2 + 12], b"Cam\0");
            // Dimensions: LONG 1234, SHORT 567 (a SHORT that fits).
            assert_eq!(t.u32_at(50 + 2 + 8), Some(1234));
            assert_eq!(t.u16_at(50 + 2 + 12 + 8), Some(567));
            // IFD1 link cut.
            assert_eq!(t.u32_at(8 + 2 + 36), Some(0));
        }
    }

    #[test]
    fn a_dimension_too_big_for_a_short_is_left_alone() {
        let mut tiff = sample_tiff(false, 3);
        assert!(patch_for_edited_pixels(&mut tiff, 70_000, 70_000));
        let t = Tiff {
            bytes: &mut tiff,
            big: false,
        };
        assert_eq!(t.u16_at(50 + 2 + 12 + 8), Some(100));
        assert_eq!(t.u32_at(50 + 2 + 8), Some(70_000));
    }

    #[test]
    fn garbage_is_rejected_without_panicking() {
        for case in [
            vec![],
            b"II".to_vec(),
            b"XX\x2a\0\x08\0\0\0".to_vec(),
            b"II\x2a\0\xff\xff\xff\xff".to_vec(),
            b"II\x2a\0\x08\0\0\0\xff\xff".to_vec(),
        ] {
            let mut c = case.clone();
            assert!(!patch_for_edited_pixels(&mut c, 1, 1), "{case:?}");
        }
    }

    fn jpeg_with(segments: &[Vec<u8>]) -> Vec<u8> {
        let mut j = vec![0xFF, 0xD8];
        for s in segments {
            j.extend(s);
        }
        j.extend([0xFF, 0xDA, 0, 2, 0xFF, 0xD9]);
        j
    }

    fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
        let mut s = vec![0xFF, marker];
        s.extend((payload.len() as u16 + 2).to_be_bytes());
        s.extend(payload);
        s
    }

    #[test]
    fn finds_the_exif_segment_after_other_segments() {
        let tiff = sample_tiff(false, 6);
        let app1 = app1_segment(&tiff).unwrap();
        let jpeg = jpeg_with(&[
            segment(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0"),
            app1.clone(),
        ]);
        assert_eq!(jpeg_exif_tiff(&jpeg), Some(&tiff[..]));
        // Not Exif: another APP1 (XMP) first, then nothing.
        let xmp = jpeg_with(&[segment(0xE1, b"http://ns.adobe.com/xap/1.0/\0<x/>")]);
        assert_eq!(jpeg_exif_tiff(&xmp), None);
        // Not a JPEG, truncated and empty inputs.
        assert_eq!(jpeg_exif_tiff(b"\x89PNG"), None);
        assert_eq!(jpeg_exif_tiff(&jpeg[..10]), None);
        assert_eq!(jpeg_exif_tiff(&[]), None);
        assert_eq!(jpeg_exif_tiff(&[0xFF, 0xD8, 0xFF, 0xE1, 0, 1]), None);
    }

    #[test]
    fn insertion_goes_after_the_jfif_segment() {
        let jfif = segment(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        let jpeg = jpeg_with(&[jfif.clone(), segment(0xDB, &[0; 4])]);
        let tiff = sample_tiff(true, 8);
        let app1 = app1_segment(&tiff).unwrap();
        let out = insert_segment(&jpeg, &app1);
        assert_eq!(&out[..2], [0xFF, 0xD8]);
        assert_eq!(&out[2..2 + jfif.len()], &jfif[..]);
        assert_eq!(&out[2 + jfif.len()..2 + jfif.len() + app1.len()], &app1[..]);
        assert_eq!(jpeg_exif_tiff(&out), Some(&tiff[..]));
        // Without a JFIF segment it goes right after SOI.
        let bare = jpeg_with(&[segment(0xDB, &[0; 4])]);
        let out = insert_segment(&bare, &app1);
        assert_eq!(&out[2..2 + app1.len()], &app1[..]);
    }

    #[test]
    fn an_oversized_block_is_refused() {
        assert!(app1_segment(&vec![0; 70_000]).is_none());
    }
}
