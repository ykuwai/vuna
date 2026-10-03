//! A bounds-checked reader for the few TIFF structures this crate needs to look at itself: the
//! second IFD of an EXIF block (the embedded thumbnail), Apple's MakerNote, and the first IFD of
//! TIFF based RAW files. Everything returns `None` on any inconsistency; nothing indexes a slice
//! without checking.

pub(crate) struct Tiff<'a> {
    pub data: &'a [u8],
    pub le: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry {
    pub tag: u16,
    pub typ: u16,
    pub count: u32,
    /// Where the four value or offset bytes of the entry sit in the data.
    pub value_pos: usize,
}

/// More entries than this in one IFD is treated as garbage.
const MAX_ENTRIES: usize = 1024;

impl<'a> Tiff<'a> {
    /// A classic TIFF header (`II*\0` or `MM\0*`). BigTIFF is not handled.
    pub(crate) fn parse(data: &'a [u8]) -> Option<Self> {
        let le = match data.get(..4)? {
            [b'I', b'I', 42, 0] => true,
            [b'M', b'M', 0, 42] => false,
            _ => return None,
        };
        Some(Self { data, le })
    }

    /// A reader over data that has no TIFF header of its own (a MakerNote).
    pub(crate) fn headerless(data: &'a [u8], le: bool) -> Self {
        Self { data, le }
    }

    pub(crate) fn u16(&self, pos: usize) -> Option<u16> {
        let b: [u8; 2] = self.data.get(pos..pos.checked_add(2)?)?.try_into().ok()?;
        Some(if self.le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    }

    pub(crate) fn u32(&self, pos: usize) -> Option<u32> {
        let b: [u8; 4] = self.data.get(pos..pos.checked_add(4)?)?.try_into().ok()?;
        Some(if self.le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    }

    pub(crate) fn ifd0(&self) -> Option<usize> {
        usize::try_from(self.u32(4)?).ok()
    }

    pub(crate) fn entries(&self, ifd: usize) -> Vec<Entry> {
        let Some(count) = self.u16(ifd) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for i in 0..usize::from(count).min(MAX_ENTRIES) {
            let at = ifd + 2 + i * 12;
            let (Some(tag), Some(typ), Some(count)) =
                (self.u16(at), self.u16(at + 2), self.u32(at + 4))
            else {
                break;
            };
            out.push(Entry {
                tag,
                typ,
                count,
                value_pos: at + 8,
            });
        }
        out
    }

    /// The offset of the IFD that follows `ifd`, if any.
    pub(crate) fn next_ifd(&self, ifd: usize) -> Option<usize> {
        let count = usize::from(self.u16(ifd)?).min(MAX_ENTRIES);
        let off = usize::try_from(self.u32(ifd + 2 + count * 12)?).ok()?;
        (off != 0).then_some(off)
    }

    pub(crate) fn find(&self, ifd: usize, tag: u16) -> Option<Entry> {
        self.entries(ifd).into_iter().find(|e| e.tag == tag)
    }

    fn type_size(typ: u16) -> Option<usize> {
        Some(match typ {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 | 13 => 4,
            5 | 10 | 12 => 8,
            _ => return None,
        })
    }

    /// The bytes of the entry's value, inline or at its offset.
    pub(crate) fn bytes(&self, e: &Entry) -> Option<&'a [u8]> {
        let len = Self::type_size(e.typ)?.checked_mul(usize::try_from(e.count).ok()?)?;
        if len <= 4 {
            self.data.get(e.value_pos..e.value_pos + len)
        } else {
            let off = usize::try_from(self.u32(e.value_pos)?).ok()?;
            self.data.get(off..off.checked_add(len)?)
        }
    }

    /// The first value of a SHORT or LONG entry.
    pub(crate) fn first_uint(&self, e: &Entry) -> Option<u32> {
        match e.typ {
            3 => self.u16(e.value_pos).map(u32::from),
            4 => self.u32(e.value_pos),
            _ => None,
        }
    }

    pub(crate) fn ascii(&self, e: &Entry) -> Option<String> {
        if e.typ != 2 {
            return None;
        }
        let bytes = self.bytes(e)?;
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        Some(String::from_utf8_lossy(&bytes[..end]).trim().to_owned())
    }
}

/// The JPEG that EXIF stores as the thumbnail in IFD1 (`JPEGInterchangeFormat`, tags 0x0201 and
/// 0x0202), as a slice of the TIFF data.
pub(crate) fn exif_thumbnail(tiff_bytes: &[u8]) -> Option<&[u8]> {
    let tiff = Tiff::parse(tiff_bytes)?;
    let ifd1 = tiff.next_ifd(tiff.ifd0()?)?;
    let offset = usize::try_from(tiff.first_uint(&tiff.find(ifd1, 0x0201)?)?).ok()?;
    let length = usize::try_from(tiff.first_uint(&tiff.find(ifd1, 0x0202)?)?).ok()?;
    let jpeg = tiff_bytes.get(offset..offset.checked_add(length)?)?;
    jpeg.starts_with(&[0xFF, 0xD8]).then_some(jpeg)
}

/// The Apple MakerNote tag that holds the Live Photo content identifier.
const APPLE_CONTENT_IDENTIFIER: u16 = 0x0011;

/// Reads the Live Photo `ContentIdentifier` out of an Apple MakerNote (EXIF tag 0x927C):
/// `"Apple iOS\0"`, a two byte version, `MM` or `II`, then an IFD at offset 14 whose value
/// offsets count from the start of the MakerNote.
pub(crate) fn apple_content_identifier(maker_note: &[u8]) -> Option<String> {
    if !maker_note.starts_with(b"Apple iOS\0") {
        return None;
    }
    let le = match maker_note.get(12..14)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let tiff = Tiff::headerless(maker_note, le);
    let entry = tiff.find(14, APPLE_CONTENT_IDENTIFIER)?;
    let id = tiff.ascii(&entry)?;
    (!id.is_empty()).then_some(id)
}

/// The MakerNote bytes of an EXIF block, found by walking IFD0 then the Exif IFD.
pub(crate) fn maker_note(tiff_bytes: &[u8]) -> Option<&[u8]> {
    let tiff = Tiff::parse(tiff_bytes)?;
    let exif_ifd = usize::try_from(tiff.first_uint(&tiff.find(tiff.ifd0()?, 0x8769)?)?).ok()?;
    let entry = tiff.find(exif_ifd, 0x927C)?;
    tiff.bytes(&entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A big endian EXIF block with an Exif IFD that holds an Apple MakerNote with a content
    /// identifier, built by hand.
    pub(crate) fn exif_with_apple_note(id: &str) -> Vec<u8> {
        // Maker note: header, then one entry (tag 0x11, ASCII, count, offset) and the string.
        let mut note = Vec::new();
        note.extend_from_slice(b"Apple iOS\0\x00\x01MM");
        note.extend_from_slice(&1u16.to_be_bytes());
        let string_at = 14 + 2 + 12 + 4;
        note.extend_from_slice(&0x0011u16.to_be_bytes());
        note.extend_from_slice(&2u16.to_be_bytes());
        note.extend_from_slice(&(id.len() as u32 + 1).to_be_bytes());
        note.extend_from_slice(&(string_at as u32).to_be_bytes());
        note.extend_from_slice(&0u32.to_be_bytes());
        note.extend_from_slice(id.as_bytes());
        note.push(0);

        let mut t = Vec::new();
        t.extend_from_slice(b"MM\0*");
        t.extend_from_slice(&8u32.to_be_bytes());
        // IFD0 at 8: one entry, the Exif IFD pointer to 26.
        t.extend_from_slice(&1u16.to_be_bytes());
        t.extend_from_slice(&0x8769u16.to_be_bytes());
        t.extend_from_slice(&4u16.to_be_bytes());
        t.extend_from_slice(&1u32.to_be_bytes());
        t.extend_from_slice(&26u32.to_be_bytes());
        t.extend_from_slice(&0u32.to_be_bytes());
        assert_eq!(t.len(), 26);
        // Exif IFD at 26: the MakerNote entry, its data at 44.
        t.extend_from_slice(&1u16.to_be_bytes());
        t.extend_from_slice(&0x927Cu16.to_be_bytes());
        t.extend_from_slice(&7u16.to_be_bytes());
        t.extend_from_slice(&(note.len() as u32).to_be_bytes());
        t.extend_from_slice(&44u32.to_be_bytes());
        t.extend_from_slice(&0u32.to_be_bytes());
        assert_eq!(t.len(), 44);
        t.extend_from_slice(&note);
        t
    }

    #[test]
    fn reads_the_content_identifier_from_a_hand_built_maker_note() {
        let id = "A1B2C3D4-0000-4000-8000-0123456789AB";
        let exif = exif_with_apple_note(id);
        let note = maker_note(&exif).expect("maker note");
        assert_eq!(apple_content_identifier(note).as_deref(), Some(id));
    }

    #[test]
    fn rejects_other_maker_notes_and_garbage() {
        assert_eq!(apple_content_identifier(b"Canon\0\0\0"), None);
        assert_eq!(apple_content_identifier(b"Apple iOS\0\x00\x01MM"), None);
        let exif = exif_with_apple_note("X");
        for n in 0..exif.len() {
            let _ = maker_note(&exif[..n]).and_then(apple_content_identifier);
        }
    }
}
