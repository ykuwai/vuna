//! A tiny EXIF writer for test pictures. It builds a big endian TIFF block with IFD0, the Exif
//! IFD, an optional GPS IFD and an optional IFD1 with a JPEG thumbnail, and puts it into a JPEG
//! as an APP1 segment. It only uses `std`, so both the `vuna-image` tests and `cargo xtask
//! testdata-photos` include this one file (xtask with a `#[path]` module).
//!
//! Not a general EXIF library: it writes exactly the tags the crate reads.

#![allow(dead_code)]

#[derive(Clone, Debug, Default)]
pub struct GpsSpec {
    pub latitude: f64,
    pub longitude: f64,
    pub altitude: f64,
}

#[derive(Clone, Debug, Default)]
pub struct ExifSpec {
    pub orientation: Option<u16>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    /// `2024:05:06 07:08:09`
    pub date_time_original: Option<String>,
    /// `+09:00`
    pub offset_time_original: Option<String>,
    pub exposure_time: Option<(u32, u32)>,
    pub f_number: Option<(u32, u32)>,
    pub iso: Option<u16>,
    pub focal_length: Option<(u32, u32)>,
    pub gps: Option<GpsSpec>,
    /// A complete JPEG file to store as the IFD1 thumbnail.
    pub thumbnail: Option<Vec<u8>>,
    /// The raw MakerNote bytes (tag 0x927C).
    pub maker_note: Option<Vec<u8>>,
    pub lens_make: Option<String>,
    /// `Flash` (bit 0 fired).
    pub flash: Option<u16>,
    /// `ExposureProgram` (1 manual, 2 program, 3 aperture priority ...).
    pub exposure_program: Option<u16>,
    /// `WhiteBalance` (0 auto, 1 manual).
    pub white_balance: Option<u16>,
    /// `ColorSpace` (1 sRGB, 0xFFFF uncalibrated).
    pub color_space: Option<u16>,
    /// `ExposureBiasValue`, a signed rational.
    pub exposure_bias: Option<(i32, i32)>,
}

struct Entry {
    tag: u16,
    typ: u16,
    count: u32,
    data: Vec<u8>,
}

fn ascii(tag: u16, s: &str) -> Entry {
    let mut data = s.as_bytes().to_vec();
    data.push(0);
    Entry {
        tag,
        typ: 2,
        count: data.len() as u32,
        data,
    }
}

fn short(tag: u16, v: u16) -> Entry {
    Entry {
        tag,
        typ: 3,
        count: 1,
        data: v.to_be_bytes().to_vec(),
    }
}

fn long(tag: u16, v: u32) -> Entry {
    Entry {
        tag,
        typ: 4,
        count: 1,
        data: v.to_be_bytes().to_vec(),
    }
}

fn rational(tag: u16, values: &[(u32, u32)]) -> Entry {
    let mut data = Vec::new();
    for (n, d) in values {
        data.extend_from_slice(&n.to_be_bytes());
        data.extend_from_slice(&d.to_be_bytes());
    }
    Entry {
        tag,
        typ: 5,
        count: values.len() as u32,
        data,
    }
}

fn srational(tag: u16, (n, d): (i32, i32)) -> Entry {
    let mut data = n.to_be_bytes().to_vec();
    data.extend_from_slice(&d.to_be_bytes());
    Entry {
        tag,
        typ: 10,
        count: 1,
        data,
    }
}

fn undefined(tag: u16, data: Vec<u8>) -> Entry {
    Entry {
        tag,
        typ: 7,
        count: data.len() as u32,
        data,
    }
}

/// Bytes an IFD takes: the count, the entries, the next offset and the out of line values.
fn ifd_size(entries: &[Entry]) -> usize {
    2 + entries.len() * 12
        + 4
        + entries
            .iter()
            .map(|e| {
                if e.data.len() > 4 {
                    e.data.len() + (e.data.len() & 1)
                } else {
                    0
                }
            })
            .sum::<usize>()
}

/// Writes an IFD that starts at `at` in the final block.
fn write_ifd(out: &mut Vec<u8>, mut entries: Vec<Entry>, at: usize, next: u32) {
    entries.sort_by_key(|e| e.tag);
    debug_assert_eq!(out.len(), at);
    let mut values: Vec<u8> = Vec::new();
    let values_at = at + 2 + entries.len() * 12 + 4;
    out.extend_from_slice(&(entries.len() as u16).to_be_bytes());
    for e in &entries {
        out.extend_from_slice(&e.tag.to_be_bytes());
        out.extend_from_slice(&e.typ.to_be_bytes());
        out.extend_from_slice(&e.count.to_be_bytes());
        if e.data.len() <= 4 {
            let mut inline = e.data.clone();
            inline.resize(4, 0);
            out.extend_from_slice(&inline);
        } else {
            out.extend_from_slice(&((values_at + values.len()) as u32).to_be_bytes());
            values.extend_from_slice(&e.data);
            if e.data.len() & 1 == 1 {
                values.push(0);
            }
        }
    }
    out.extend_from_slice(&next.to_be_bytes());
    out.extend_from_slice(&values);
}

fn dms(degrees: f64) -> [(u32, u32); 3] {
    let d = degrees.abs();
    let deg = d.floor();
    let min = ((d - deg) * 60.0).floor();
    let sec = ((d - deg) * 60.0 - min) * 60.0;
    [
        (deg as u32, 1),
        (min as u32, 1),
        ((sec * 10_000.0).round() as u32, 10_000),
    ]
}

/// The TIFF block (starting at the `MM` byte order mark).
pub fn build_tiff(spec: &ExifSpec) -> Vec<u8> {
    // Entry lists as a function of the offsets of the child IFDs, so sizes can be measured first.
    let ifd0 = |exif_at: u32, gps_at: u32| {
        let mut e = Vec::new();
        if let Some(o) = spec.orientation {
            e.push(short(0x0112, o));
        }
        if let Some(s) = &spec.make {
            e.push(ascii(0x010F, s));
        }
        if let Some(s) = &spec.model {
            e.push(ascii(0x0110, s));
        }
        e.push(long(0x8769, exif_at));
        if spec.gps.is_some() {
            e.push(long(0x8825, gps_at));
        }
        e
    };
    let exif = || {
        let mut e = Vec::new();
        if let Some(s) = &spec.date_time_original {
            e.push(ascii(0x9003, s));
        }
        if let Some(s) = &spec.offset_time_original {
            e.push(ascii(0x9011, s));
        }
        if let Some(r) = spec.exposure_time {
            e.push(rational(0x829A, &[r]));
        }
        if let Some(r) = spec.f_number {
            e.push(rational(0x829D, &[r]));
        }
        if let Some(v) = spec.iso {
            e.push(short(0x8827, v));
        }
        if let Some(r) = spec.focal_length {
            e.push(rational(0x920A, &[r]));
        }
        if let Some(s) = &spec.lens {
            e.push(ascii(0xA434, s));
        }
        if let Some(m) = &spec.maker_note {
            e.push(undefined(0x927C, m.clone()));
        }
        if let Some(s) = &spec.lens_make {
            e.push(ascii(0xA433, s));
        }
        if let Some(v) = spec.flash {
            e.push(short(0x9209, v));
        }
        if let Some(v) = spec.exposure_program {
            e.push(short(0x8822, v));
        }
        if let Some(v) = spec.white_balance {
            e.push(short(0xA403, v));
        }
        if let Some(v) = spec.color_space {
            e.push(short(0xA001, v));
        }
        if let Some(r) = spec.exposure_bias {
            e.push(srational(0x9204, r));
        }
        e
    };
    let gps = || {
        let mut e = Vec::new();
        if let Some(g) = &spec.gps {
            e.push(ascii(0x0001, if g.latitude < 0.0 { "S" } else { "N" }));
            e.push(rational(0x0002, &dms(g.latitude)));
            e.push(ascii(0x0003, if g.longitude < 0.0 { "W" } else { "E" }));
            e.push(rational(0x0004, &dms(g.longitude)));
            e.push(Entry {
                tag: 0x0005,
                typ: 1,
                count: 1,
                data: vec![u8::from(g.altitude < 0.0)],
            });
            e.push(rational(
                0x0006,
                &[((g.altitude.abs() * 100.0).round() as u32, 100)],
            ));
        }
        e
    };
    let ifd1 = |thumb_at: u32, thumb_len: u32| {
        vec![
            short(0x0103, 6),
            long(0x0201, thumb_at),
            long(0x0202, thumb_len),
        ]
    };

    let size0 = ifd_size(&ifd0(0, 0));
    let size_exif = ifd_size(&exif());
    let size_gps = if spec.gps.is_some() {
        ifd_size(&gps())
    } else {
        0
    };
    let size1 = if spec.thumbnail.is_some() {
        ifd_size(&ifd1(0, 0))
    } else {
        0
    };
    let at0 = 8;
    let at_exif = at0 + size0;
    let at_gps = at_exif + size_exif;
    let at1 = at_gps + size_gps;
    let at_thumb = at1 + size1;

    let mut out = b"MM\0*".to_vec();
    out.extend_from_slice(&(at0 as u32).to_be_bytes());
    write_ifd(
        &mut out,
        ifd0(at_exif as u32, at_gps as u32),
        at0,
        if spec.thumbnail.is_some() {
            at1 as u32
        } else {
            0
        },
    );
    write_ifd(&mut out, exif(), at_exif, 0);
    if spec.gps.is_some() {
        write_ifd(&mut out, gps(), at_gps, 0);
    }
    if let Some(t) = &spec.thumbnail {
        write_ifd(&mut out, ifd1(at_thumb as u32, t.len() as u32), at1, 0);
        out.extend_from_slice(t);
    }
    out
}

/// An APP1 segment (marker, length, `Exif\0\0`, TIFF block).
pub fn app1_segment(tiff: &[u8]) -> Vec<u8> {
    let len = tiff.len() + 6 + 2;
    assert!(len <= 0xFFFF, "EXIF block too big for one APP1 segment");
    let mut seg = vec![0xFF, 0xE1];
    seg.extend_from_slice(&(len as u16).to_be_bytes());
    seg.extend_from_slice(b"Exif\0\0");
    seg.extend_from_slice(tiff);
    seg
}

/// `jpeg` with an EXIF block inserted after the SOI (and after a JFIF APP0 if there is one).
pub fn insert_exif(jpeg: &[u8], spec: &ExifSpec) -> Vec<u8> {
    assert!(jpeg.starts_with(&[0xFF, 0xD8]), "not a JPEG");
    let mut at = 2;
    if jpeg.get(2..4) == Some(&[0xFF, 0xE0]) {
        let len = u16::from_be_bytes([jpeg[4], jpeg[5]]) as usize;
        at = 4 + len;
    }
    let mut out = jpeg[..at].to_vec();
    out.extend_from_slice(&app1_segment(&build_tiff(spec)));
    out.extend_from_slice(&jpeg[at..]);
    out
}

/// Apple's MakerNote with a Live Photo content identifier, as an iPhone writes it.
pub fn apple_maker_note(content_identifier: &str) -> Vec<u8> {
    let mut note = b"Apple iOS\0\x00\x01MM".to_vec();
    note.extend_from_slice(&1u16.to_be_bytes());
    let string_at = 14 + 2 + 12 + 4;
    note.extend_from_slice(&0x0011u16.to_be_bytes());
    note.extend_from_slice(&2u16.to_be_bytes());
    note.extend_from_slice(&(content_identifier.len() as u32 + 1).to_be_bytes());
    note.extend_from_slice(&(string_at as u32).to_be_bytes());
    note.extend_from_slice(&0u32.to_be_bytes());
    note.extend_from_slice(content_identifier.as_bytes());
    note.push(0);
    note
}
