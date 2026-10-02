//! A small reader for the HEIF container (ISO base media file format) that finds what the app
//! needs before any pixel is decoded: the size of the primary image, the rotation and mirror
//! properties that give its orientation, the ICC profile, and the Exif item (which holds the
//! date, camera and the Apple MakerNote). `heif-oxide` keeps its own box parser private, and it
//! reads whole files, so this one only looks at the `meta` box and seeks to the Exif item.
//!
//! Everything is bounds checked. A box that does not make sense ends the walk.

use std::io::{Read, Seek, SeekFrom};

use crate::Orientation;

/// The largest `meta` box that is read (an iPhone photo has about 20 KB of it).
const MAX_META: u64 = 16 << 20;
/// The largest Exif item that is read.
const MAX_EXIF: u64 = 4 << 20;

#[derive(Debug, Default)]
pub(crate) struct HeifScan {
    pub width: u32,
    pub height: u32,
    /// From `irot` and `imir` of the primary item, in the order the file associates them. The
    /// Exif orientation tag is deliberately not used for HEIF.
    pub orientation: Orientation,
    /// An embedded ICC profile (`colr` of type `prof` or `rICC`) of the primary item.
    pub icc: Option<Vec<u8>>,
    /// The colour primaries of the `nclx` description the HEIF decoder will use: the primary
    /// item's `colr`, or the first grid tile's when the primary has none (as `heif-oxide`
    /// reads it). The decoder converts primaries 12 (Display P3) and 9 (BT.2020) itself.
    pub nclx_primaries: Option<u16>,
    /// Bits per channel from the `pixi` property of the primary item (or of its first tile).
    pub bits: Option<u8>,
    /// The TIFF block of the Exif item, starting at the byte order mark.
    pub exif_tiff: Option<Vec<u8>>,
    /// Pixels the decoder will allocate for: the coded size from the SPS of the primary item,
    /// or, for a grid, of every tile it names (the `ispe` of a picture is only a claim).
    /// `None` when a coded size could not be read.
    pub coded_pixels: Option<u64>,
    /// How many coded pictures the primary item is made of (1, or the number of grid tiles).
    pub coded_pictures: u32,
    /// The hidden thumbnail item that points at the primary item, when there is one.
    pub thumbnail: Option<ThumbItem>,
    /// The primary item's `irot`, `imir` and `colr` boxes whole, for a thumbnail that has none.
    primary_boxes: Vec<([u8; 4], Vec<u8>)>,
}

/// Where a thumbnail item is and what describes it.
#[derive(Debug)]
pub(crate) struct ThumbItem {
    offset: u64,
    length: u64,
    /// Its own property boxes, whole, in association order.
    boxes: Vec<([u8; 4], Vec<u8>)>,
}

/// The largest thumbnail item that is read.
const MAX_THUMB: u64 = 8 << 20;
/// A grid of more tiles than this is not a photo.
const MAX_TILES: usize = 4096;

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let out = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(out)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// A big endian number of 0, 4 or 8 bytes (the `iloc` field widths).
    fn uint(&mut self, size: u8) -> Option<u64> {
        match size {
            0 => Some(0),
            4 => self.u32().map(u64::from),
            8 => self
                .take(8)
                .map(|b| u64::from_be_bytes(b.try_into().unwrap_or([0; 8]))),
            _ => None,
        }
    }
}

/// The child boxes of `data` as (type, payload).
fn children(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut c = Cursor::new(data);
    while let Some(size) = c.u32() {
        let Some(kind) = c.take(4) else { break };
        let kind: [u8; 4] = [kind[0], kind[1], kind[2], kind[3]];
        let (header, size) = match size {
            0 => (8, data.len() - c.pos + 8),
            1 => {
                let Some(big) = c.take(8) else { break };
                let big = u64::from_be_bytes(big.try_into().unwrap_or([0; 8]));
                (16, usize::try_from(big).unwrap_or(usize::MAX))
            }
            n => (8, n as usize),
        };
        let Some(payload_len) = size.checked_sub(header) else {
            break;
        };
        let Some(payload) = c.take(payload_len) else {
            break;
        };
        out.push((kind, payload));
    }
    out
}

fn find<'a>(boxes: &[([u8; 4], &'a [u8])], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes.iter().find(|(k, _)| k == kind).map(|(_, p)| *p)
}

/// The TIFF block of the Exif item of a HEIF file (HEIC, AVIF) at `path`, from its byte order
/// mark: what its date, camera and position are read from, for carrying it into a copy saved in
/// another format. `None` for other files and files without an Exif item.
pub fn heif_exif_tiff(path: &std::path::Path) -> Option<Vec<u8>> {
    let mut file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    scan(&mut file)?.exif_tiff
}

/// Reads what it can from a HEIF or AVIF file. Returns `None` when there is no `meta` box.
pub(crate) fn scan<R: Read + Seek>(reader: &mut R) -> Option<HeifScan> {
    let meta = read_meta(reader)?;
    // `meta` is a full box: four bytes of version and flags come first.
    let top = children(meta.get(4..)?);

    let primary = find(&top, b"pitm").and_then(parse_pitm);
    let mut scan = HeifScan::default();

    let iprp = find(&top, b"iprp").map(children).unwrap_or_default();
    let props: Vec<([u8; 4], &[u8])> = find(&iprp, b"ipco").map(children).unwrap_or_default();
    let associations = find(&iprp, b"ipma").map(parse_ipma).unwrap_or_default();
    let props_of = |id: u32| -> Vec<([u8; 4], &[u8])> {
        associations
            .iter()
            .filter(|(item, _)| *item == id)
            .flat_map(|(_, list)| list.iter().copied())
            .filter_map(|index| index.checked_sub(1).and_then(|i| props.get(i)).copied())
            .collect()
    };

    if !props.is_empty() {
        let wanted = primary.map(props_of).unwrap_or_default();
        let mut ops: Vec<Orientation> = Vec::new();
        for (kind, payload) in wanted {
            match &kind {
                b"ispe" => {
                    let mut c = Cursor::new(payload);
                    if let (Some(_), Some(w), Some(h)) = (c.u32(), c.u32(), c.u32()) {
                        scan.width = w;
                        scan.height = h;
                    }
                }
                b"irot" => {
                    // Anticlockwise quarter turns.
                    ops.push(match payload.first().map_or(0, |b| b & 3) {
                        1 => Orientation::Rotate270,
                        2 => Orientation::Rotate180,
                        3 => Orientation::Rotate90,
                        _ => Orientation::Normal,
                    });
                }
                b"imir" => {
                    // Axis 0 mirrors about the vertical axis (left and right swap), 1 about the
                    // horizontal axis.
                    ops.push(if payload.first().map_or(0, |b| b & 1) == 0 {
                        Orientation::MirrorHorizontal
                    } else {
                        Orientation::MirrorVertical
                    });
                }
                b"colr" => match payload.get(..4) {
                    Some(b"prof") | Some(b"rICC") => {
                        scan.icc = payload
                            .get(4..)
                            .filter(|p| !p.is_empty())
                            .map(<[u8]>::to_vec);
                    }
                    _ => {}
                },
                _ => {}
            }
            if matches!(&kind, b"irot" | b"imir" | b"colr") {
                scan.primary_boxes.push((kind, payload.to_vec()));
            }
        }
        scan.orientation = compose(&ops);
        if scan.width == 0 {
            // No size on the primary item: the biggest `ispe` is the picture.
            for (kind, payload) in &props {
                if kind == b"ispe" {
                    let mut c = Cursor::new(payload);
                    if let (Some(_), Some(w), Some(h)) = (c.u32(), c.u32(), c.u32())
                        && u64::from(w) * u64::from(h)
                            > u64::from(scan.width) * u64::from(scan.height)
                    {
                        scan.width = w;
                        scan.height = h;
                    }
                }
            }
        }
    }

    let items = find(&top, b"iinf").map(parse_iinf).unwrap_or_default();
    let refs = find(&top, b"iref").map(parse_iref).unwrap_or_default();
    let kind_of = |id: u32| items.iter().find(|(i, _)| *i == id).map(|(_, k)| *k);
    if let Some(primary) = primary {
        (scan.coded_pixels, scan.coded_pictures) = coded_size(primary, &items, &refs, &props_of);
        let nclx_of = |id: u32| {
            props_of(id)
                .into_iter()
                .find(|(kind, p)| kind == b"colr" && p.get(..4) == Some(b"nclx"))
                .map(|(_, p)| p.to_vec())
        };
        let first_tile = refs
            .iter()
            .find(|(kind, from, _)| kind == b"dimg" && *from == primary)
            .and_then(|(_, _, to)| to.first().copied());
        // `pixi`: version and flags, the channel count, then the bits of each channel.
        let bits_of = |id: u32| {
            props_of(id)
                .into_iter()
                .find(|(kind, _)| kind == b"pixi")
                .and_then(|(_, p)| p.get(5).copied())
                .filter(|&b| b > 0)
        };
        scan.bits = bits_of(primary).or_else(|| first_tile.and_then(bits_of));
        if let Some(nclx) = nclx_of(primary).or_else(|| first_tile.and_then(nclx_of)) {
            scan.nclx_primaries = nclx.get(4..6).map(|b| u16::from_be_bytes([b[0], b[1]]));
            let listed = scan
                .primary_boxes
                .iter()
                .any(|(kind, p)| kind == b"colr" && p.get(..4) == Some(b"nclx"));
            if !listed {
                scan.primary_boxes.push((*b"colr", nclx));
            }
        }
        if let Some(iloc) = find(&top, b"iloc") {
            let thumb = refs
                .iter()
                .find(|(kind, _, to)| kind == b"thmb" && to.contains(&primary))
                .map(|(_, from, _)| *from)
                .filter(|from| kind_of(*from) == Some(*b"hvc1"));
            if let Some(from) = thumb
                && let Some((offset, length)) = item_extent(iloc, from)
                && (1..=MAX_THUMB).contains(&length)
            {
                scan.thumbnail = Some(ThumbItem {
                    offset,
                    length,
                    boxes: props_of(from)
                        .into_iter()
                        .map(|(kind, payload)| (kind, payload.to_vec()))
                        .collect(),
                });
            }
        }
    }

    if let Some(iloc) = find(&top, b"iloc")
        && let Some((item, _)) = items.iter().find(|(_, kind)| kind == b"Exif")
        && let Some((offset, length)) = item_extent(iloc, *item)
    {
        scan.exif_tiff = read_exif_item(reader, offset, length);
    }
    Some(scan)
}

/// The payload of the top level `meta` box.
fn read_meta<R: Read + Seek>(reader: &mut R) -> Option<Vec<u8>> {
    reader.seek(SeekFrom::Start(0)).ok()?;
    let mut pos = 0u64;
    for _ in 0..64 {
        let mut head = [0u8; 8];
        reader.read_exact(&mut head).ok()?;
        let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
        let mut header_len = 8u64;
        let size = match size {
            0 => reader.seek(SeekFrom::End(0)).ok()?.checked_sub(pos)?,
            1 => {
                let mut big = [0u8; 8];
                reader.read_exact(&mut big).ok()?;
                header_len = 16;
                u64::from_be_bytes(big)
            }
            n => u64::from(n),
        };
        if size < header_len {
            return None;
        }
        if &head[4..8] == b"meta" {
            let len = size - header_len;
            if len > MAX_META {
                return None;
            }
            reader.seek(SeekFrom::Start(pos + header_len)).ok()?;
            let mut meta = vec![0u8; usize::try_from(len).ok()?];
            reader.read_exact(&mut meta).ok()?;
            return Some(meta);
        }
        pos = pos.checked_add(size)?;
        reader.seek(SeekFrom::Start(pos)).ok()?;
    }
    None
}

fn parse_pitm(payload: &[u8]) -> Option<u32> {
    let mut c = Cursor::new(payload);
    let version = c.u8()?;
    c.take(3)?;
    if version == 0 {
        c.u16().map(u32::from)
    } else {
        c.u32()
    }
}

/// (item id, property indices) pairs of an `ipma` box.
fn parse_ipma(payload: &[u8]) -> Vec<(u32, Vec<usize>)> {
    let mut out = Vec::new();
    let mut c = Cursor::new(payload);
    let (Some(version), Some(flags)) = (c.u8(), c.take(3)) else {
        return out;
    };
    let wide = flags[2] & 1 != 0;
    let Some(entries) = c.u32() else { return out };
    for _ in 0..entries.min(65_536) {
        let item = if version == 0 {
            c.u16().map(u32::from)
        } else {
            c.u32()
        };
        let (Some(item), Some(count)) = (item, c.u8()) else {
            break;
        };
        let mut props = Vec::new();
        for _ in 0..count {
            let index = if wide {
                c.u16().map(|v| usize::from(v & 0x7FFF))
            } else {
                c.u8().map(|v| usize::from(v & 0x7F))
            };
            let Some(index) = index else { break };
            props.push(index);
        }
        out.push((item, props));
    }
    out
}

/// (item id, item type) of every `infe` in an `iinf` box.
fn parse_iinf(payload: &[u8]) -> Vec<(u32, [u8; 4])> {
    let mut out = Vec::new();
    let mut c = Cursor::new(payload);
    let (Some(version), Some(_)) = (c.u8(), c.take(3)) else {
        return out;
    };
    let counted = if version == 0 {
        c.u16().map(u32::from)
    } else {
        c.u32()
    };
    if counted.is_none() {
        return out;
    }
    for (kind, infe) in children(payload.get(c.pos..).unwrap_or_default()) {
        if &kind != b"infe" {
            continue;
        }
        let mut i = Cursor::new(infe);
        let (Some(version), Some(_)) = (i.u8(), i.take(3)) else {
            continue;
        };
        if version < 2 {
            continue;
        }
        let id = if version == 2 {
            i.u16().map(u32::from)
        } else {
            i.u32()
        };
        let (Some(id), Some(_), Some(kind)) = (id, i.u16(), i.take(4)) else {
            continue;
        };
        out.push((id, [kind[0], kind[1], kind[2], kind[3]]));
    }
    out
}

/// (reference type, from item, to items) of an `iref` entry.
type ItemRef = ([u8; 4], u32, Vec<u32>);

fn parse_iref(payload: &[u8]) -> Vec<ItemRef> {
    let mut out = Vec::new();
    let mut c = Cursor::new(payload);
    let (Some(version), Some(_)) = (c.u8(), c.take(3)) else {
        return out;
    };
    for (kind, body) in children(payload.get(c.pos..).unwrap_or_default()) {
        let mut r = Cursor::new(body);
        let from = if version == 0 {
            r.u16().map(u32::from)
        } else {
            r.u32()
        };
        let (Some(from), Some(count)) = (from, r.u16()) else {
            continue;
        };
        let mut to = Vec::new();
        for _ in 0..count.min(MAX_TILES as u16 + 1) {
            let id = if version == 0 {
                r.u16().map(u32::from)
            } else {
                r.u32()
            };
            let Some(id) = id else { break };
            to.push(id);
        }
        out.push((kind, from, to));
    }
    out
}

/// The pixels the decoder will allocate for the primary item, and how many coded pictures that
/// takes. Sizes come from the SPS in `hvcC`, because the decoder allocates from those and a
/// hostile file can claim any `ispe`.
fn coded_size<'a>(
    primary: u32,
    items: &[(u32, [u8; 4])],
    refs: &[ItemRef],
    props_of: &dyn Fn(u32) -> Vec<([u8; 4], &'a [u8])>,
) -> (Option<u64>, u32) {
    let area = |id: u32| {
        props_of(id)
            .iter()
            .find(|(kind, _)| kind == b"hvcC")
            .and_then(|(_, payload)| hvcc_size(payload))
            .map(|(w, h)| u64::from(w) * u64::from(h))
    };
    let kind = items.iter().find(|(id, _)| *id == primary).map(|(_, k)| *k);
    if kind == Some(*b"grid") {
        let tiles: Vec<u32> = refs
            .iter()
            .filter(|(kind, from, _)| kind == b"dimg" && *from == primary)
            .flat_map(|(_, _, to)| to.iter().copied())
            .collect();
        let count = u32::try_from(tiles.len()).unwrap_or(u32::MAX);
        if tiles.is_empty() || tiles.len() > MAX_TILES {
            return (None, count);
        }
        let total = tiles
            .iter()
            .try_fold(0u64, |sum, id| area(*id).and_then(|a| sum.checked_add(a)));
        return (total, count);
    }
    (area(primary), 1)
}

/// The luma size from the first SPS of an `hvcC` box.
fn hvcc_size(hvcc: &[u8]) -> Option<(u32, u32)> {
    let mut c = Cursor::new(hvcc);
    c.take(22)?;
    let arrays = c.u8()?;
    for _ in 0..arrays {
        let kind = c.u8()? & 0x3F;
        let count = c.u16()?;
        for _ in 0..count {
            let len = usize::from(c.u16()?);
            let nal = c.take(len)?;
            if kind == 33 {
                return sps_size(nal);
            }
        }
    }
    None
}

/// Reads bits of an RBSP, most significant first.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> Option<u32> {
        let byte = self.data.get(self.pos / 8)?;
        let bit = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(u32::from(bit))
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        self.pos = self.pos.checked_add(n)?;
        (self.pos <= self.data.len() * 8).then_some(())
    }

    /// An unsigned Exp-Golomb number.
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let mut value = 0u64;
        for _ in 0..zeros {
            value = value << 1 | u64::from(self.bit()?);
        }
        u32::try_from((1u64 << zeros) - 1 + value).ok()
    }
}

/// `pic_width_in_luma_samples` and `pic_height_in_luma_samples` of an SPS NAL unit (H.265
/// section 7.3.2.2.1), with its emulation prevention bytes.
fn sps_size(nal: &[u8]) -> Option<(u32, u32)> {
    let mut rbsp = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in nal.get(2..)? {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        rbsp.push(b);
    }
    let mut r = Bits {
        data: &rbsp,
        pos: 0,
    };
    r.skip(4)?; // sps_video_parameter_set_id
    let mut max_sub_layers = 0usize;
    for _ in 0..3 {
        max_sub_layers = max_sub_layers << 1 | r.bit()? as usize;
    }
    r.skip(1)?; // sps_temporal_id_nesting_flag
    r.skip(96)?; // profile_tier_level: the general profile (88 bits) and level (8 bits)
    let mut present = Vec::new();
    for _ in 0..max_sub_layers {
        present.push((r.bit()? == 1, r.bit()? == 1));
    }
    if max_sub_layers > 0 {
        r.skip(2 * (8 - max_sub_layers))?;
    }
    for (profile, level) in present {
        if profile {
            r.skip(88)?;
        }
        if level {
            r.skip(8)?;
        }
    }
    r.ue()?; // sps_seq_parameter_set_id
    if r.ue()? == 3 {
        r.skip(1)?; // separate_colour_plane_flag
    }
    let (w, h) = (r.ue()?, r.ue()?);
    (w > 0 && h > 0).then_some((w, h))
}

fn write_box(kind: &[u8; 4], version: Option<u8>, body: &[u8]) -> Vec<u8> {
    let extra = if version.is_some() { 4 } else { 0 };
    let mut out = ((body.len() + extra + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    if let Some(v) = version {
        out.extend_from_slice(&[v, 0, 0, 0]);
    }
    out.extend_from_slice(body);
    out
}

/// A small standalone HEIF around the thumbnail item: its own `hvcC`, `ispe` and colour
/// description, and the rotation of the primary item when the thumbnail has none of its own.
/// The result goes to the HEIF decoder like any file. Reads only the thumbnail's bytes.
pub(crate) fn thumbnail_file<R: Read + Seek>(reader: &mut R, scan: &HeifScan) -> Option<Vec<u8>> {
    let thumb = scan.thumbnail.as_ref()?;
    let own = |kind: &[u8; 4]| thumb.boxes.iter().any(|(k, _)| k == kind);
    if !own(b"hvcC") {
        return None;
    }
    reader.seek(SeekFrom::Start(thumb.offset)).ok()?;
    let mut payload = vec![0u8; usize::try_from(thumb.length).ok()?];
    reader.read_exact(&mut payload).ok()?;

    let turned = own(b"irot") || own(b"imir");
    let mut boxes: Vec<(&[u8; 4], &[u8])> =
        thumb.boxes.iter().map(|(k, p)| (k, p.as_slice())).collect();
    for (kind, body) in &scan.primary_boxes {
        if !(if kind == b"colr" {
            own(b"colr")
        } else {
            turned
        }) {
            boxes.push((kind, body));
        }
    }
    boxes.truncate(127);

    let mut ipco = Vec::new();
    let mut ipma = 1u32.to_be_bytes().to_vec();
    ipma.extend_from_slice(&1u16.to_be_bytes());
    ipma.push(boxes.len() as u8);
    for (n, (kind, body)) in boxes.iter().enumerate() {
        ipco.extend_from_slice(&write_box(kind, None, body));
        ipma.push(0x80 | (n as u8 + 1));
    }
    let iprp = write_box(
        b"iprp",
        None,
        &[
            write_box(b"ipco", None, &ipco),
            write_box(b"ipma", Some(0), &ipma),
        ]
        .concat(),
    );
    let pitm = write_box(b"pitm", Some(0), &1u16.to_be_bytes());
    let mut infe = 1u16.to_be_bytes().to_vec();
    infe.extend_from_slice(&[0, 0]);
    infe.extend_from_slice(b"hvc1\0");
    let mut iinf = 1u16.to_be_bytes().to_vec();
    iinf.extend_from_slice(&write_box(b"infe", Some(2), &infe));
    let iinf = write_box(b"iinf", Some(0), &iinf);
    let iloc = |offset: u32| {
        let mut p = vec![0x44, 0x00];
        p.extend_from_slice(&1u16.to_be_bytes()); // item count
        p.extend_from_slice(&1u16.to_be_bytes()); // item id
        p.extend_from_slice(&0u16.to_be_bytes()); // data reference index
        p.extend_from_slice(&1u16.to_be_bytes()); // extent count
        p.extend_from_slice(&offset.to_be_bytes());
        p.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        write_box(b"iloc", Some(0), &p)
    };
    let meta = |offset: u32| {
        write_box(
            b"meta",
            Some(0),
            &[pitm.clone(), iinf.clone(), iloc(offset), iprp.clone()].concat(),
        )
    };
    let ftyp = write_box(b"ftyp", None, b"heic\0\0\0\0mif1heic");
    let offset = (ftyp.len() + meta(0).len() + 8) as u32;
    let mut file = ftyp;
    file.extend_from_slice(&meta(offset));
    file.extend_from_slice(&write_box(b"mdat", None, &payload));
    Some(file)
}

/// The file offset and length of an item stored directly in the file (construction method 0).
fn item_extent(payload: &[u8], wanted: u32) -> Option<(u64, u64)> {
    let mut c = Cursor::new(payload);
    let version = c.u8()?;
    c.take(3)?;
    let sizes = c.u8()?;
    let (offset_size, length_size) = (sizes >> 4, sizes & 15);
    let sizes = c.u8()?;
    let (base_size, index_size) = (sizes >> 4, if version >= 1 { sizes & 15 } else { 0 });
    let count = if version < 2 {
        u32::from(c.u16()?)
    } else {
        c.u32()?
    };
    for _ in 0..count.min(65_536) {
        let id = if version < 2 {
            u32::from(c.u16()?)
        } else {
            c.u32()?
        };
        let method = if version >= 1 { c.u16()? & 15 } else { 0 };
        c.u16()?;
        let base = c.uint(base_size)?;
        let extents = c.u16()?;
        let mut first = None;
        for _ in 0..extents {
            c.uint(index_size)?;
            let offset = c.uint(offset_size)?;
            let length = c.uint(length_size)?;
            first.get_or_insert((offset, length));
        }
        if id == wanted {
            if method != 0 {
                return None;
            }
            let (offset, length) = first?;
            return Some((base.checked_add(offset)?, length));
        }
    }
    None
}

/// The TIFF block of an Exif item: four bytes give the distance from there to the byte order
/// mark (`Exif\0\0` or nothing in between).
fn read_exif_item<R: Read + Seek>(reader: &mut R, offset: u64, length: u64) -> Option<Vec<u8>> {
    if !(8..=MAX_EXIF).contains(&length) {
        return None;
    }
    reader.seek(SeekFrom::Start(offset)).ok()?;
    let mut item = vec![0u8; usize::try_from(length).ok()?];
    reader.read_exact(&mut item).ok()?;
    let skip = u32::from_be_bytes([item[0], item[1], item[2], item[3]]) as usize;
    let tiff = item.get(4usize.checked_add(skip)?..)?;
    matches!(tiff.get(..2), Some(b"II") | Some(b"MM")).then(|| tiff.to_vec())
}

/// The single orientation that equals applying `ops` one after the other.
fn compose(ops: &[Orientation]) -> Orientation {
    if ops.iter().all(|o| *o == Orientation::Normal) {
        return Orientation::Normal;
    }
    // A 3x2 picture with distinct pixels shows every one of the eight transforms differently.
    let probe: Vec<u8> = (0u8..6).flat_map(|i| [i, 0, 0, 255]).collect();
    let (mut pixels, mut w, mut h) = (probe.clone(), 3, 2);
    for op in ops {
        (pixels, w, h) = crate::apply_orientation(pixels, w, h, *op);
    }
    for value in 1..=8 {
        let candidate = Orientation::from_exif(value);
        let (expected, ew, eh) = crate::apply_orientation(probe.clone(), 3, 2, candidate);
        if (ew, eh) == (w, h) && expected == pixels {
            return candidate;
        }
    }
    Orientation::Normal
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor as IoCursor;

    fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut v = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(payload);
        v
    }

    fn full(kind: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
        let mut p = vec![version];
        p.extend_from_slice(&flags.to_be_bytes()[1..]);
        p.extend_from_slice(payload);
        bx(kind, &p)
    }

    /// A HEIF with a 4032x3024 primary (item 1) that has irot, imir and an ICC profile, a
    /// smaller thumbnail item, and an Exif item stored after the meta box.
    pub(crate) fn sample(irot: u8, imir: Option<u8>, exif_tiff: &[u8]) -> Vec<u8> {
        let ftyp = bx(b"ftyp", b"heic\0\0\0\0mif1heic");
        let ispe = |w: u32, h: u32| {
            let mut p = w.to_be_bytes().to_vec();
            p.extend_from_slice(&h.to_be_bytes());
            full(b"ispe", 0, 0, &p)
        };
        let mut colr = b"prof".to_vec();
        colr.extend_from_slice(b"ICCDATA");
        let mut props = Vec::new();
        props.extend(ispe(4032, 3024)); // 1
        props.extend(ispe(320, 240)); // 2
        props.extend(bx(b"irot", &[irot])); // 3
        props.extend(bx(b"colr", &colr)); // 4
        props.extend(bx(b"imir", &[imir.unwrap_or(0)])); // 5
        let ipco = bx(b"ipco", &props);
        let mut assoc = Vec::new();
        assoc.extend_from_slice(&2u32.to_be_bytes());
        // item 1: ispe, irot, colr, and imir when asked
        assoc.extend_from_slice(&1u16.to_be_bytes());
        let mut list = vec![1u8, 3, 4];
        if imir.is_some() {
            list.push(5);
        }
        assoc.push(list.len() as u8);
        assoc.extend_from_slice(&list);
        // item 2: the small ispe only
        assoc.extend_from_slice(&2u16.to_be_bytes());
        assoc.extend_from_slice(&[1, 2]);
        let ipma = full(b"ipma", 0, 0, &assoc);
        let iprp = bx(b"iprp", &[ipco, ipma].concat());

        let pitm = full(b"pitm", 0, 0, &1u16.to_be_bytes());
        let infe = |id: u16, kind: &[u8; 4]| {
            let mut p = id.to_be_bytes().to_vec();
            p.extend_from_slice(&[0, 0]);
            p.extend_from_slice(kind);
            p.push(0);
            full(b"infe", 2, 0, &p)
        };
        let mut iinf_payload = 3u16.to_be_bytes().to_vec();
        iinf_payload.extend(infe(1, b"hvc1"));
        iinf_payload.extend(infe(2, b"hvc1"));
        iinf_payload.extend(infe(3, b"Exif"));
        let iinf = full(b"iinf", 0, 0, &iinf_payload);

        // iloc v0 with 4 byte offsets and lengths; only the Exif item (3) is listed, and its
        // offset is patched once the size of the meta box is known.
        let make_iloc = |offset: u32, length: u32| {
            let mut p = vec![0x44, 0x00];
            p.extend_from_slice(&1u16.to_be_bytes());
            p.extend_from_slice(&3u16.to_be_bytes());
            p.extend_from_slice(&0u16.to_be_bytes());
            p.extend_from_slice(&1u16.to_be_bytes());
            p.extend_from_slice(&offset.to_be_bytes());
            p.extend_from_slice(&length.to_be_bytes());
            full(b"iloc", 0, 0, &p)
        };
        let mut item = 0u32.to_be_bytes().to_vec();
        item.extend_from_slice(exif_tiff);
        let meta_len = full(
            b"meta",
            0,
            0,
            &[pitm.clone(), iinf.clone(), make_iloc(0, 0), iprp.clone()].concat(),
        )
        .len();
        let offset = (ftyp.len() + meta_len + 8) as u32;
        let meta = full(
            b"meta",
            0,
            0,
            &[pitm, iinf, make_iloc(offset, item.len() as u32), iprp].concat(),
        );
        let mdat = bx(b"mdat", &item);
        [ftyp, meta, mdat].concat()
    }

    #[test]
    fn reads_size_orientation_icc_and_exif_of_the_primary_item() {
        let file = sample(1, None, b"MM\0*\0\0\0\x08");
        let scan = scan(&mut IoCursor::new(file)).expect("scan");
        assert_eq!((scan.width, scan.height), (4032, 3024));
        assert_eq!(scan.orientation, Orientation::Rotate270);
        assert_eq!(scan.icc.as_deref(), Some(&b"ICCDATA"[..]));
        assert_eq!(scan.nclx_primaries, None);
        assert_eq!(scan.exif_tiff.as_deref(), Some(&b"MM\0*\0\0\0\x08"[..]));
    }

    #[test]
    fn the_exif_block_of_a_file_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let heic = dir.path().join("a.heic");
        std::fs::write(&heic, sample(0, None, b"II*\0\x08\0\0\0")).unwrap();
        assert_eq!(
            heif_exif_tiff(&heic).as_deref(),
            Some(&b"II*\0\x08\0\0\0"[..])
        );
        let other = dir.path().join("b.jpg");
        std::fs::write(&other, b"\xFF\xD8\xFF\xD9").unwrap();
        assert_eq!(heif_exif_tiff(&other), None);
        assert_eq!(heif_exif_tiff(&dir.path().join("none.heic")), None);
    }

    #[test]
    fn composes_rotation_and_mirror_in_association_order() {
        // irot 3 (270 anticlockwise = 90 clockwise) then a left-right mirror is a transverse
        // or transpose, never a plain rotation.
        let file = sample(3, Some(0), b"II*\0\x08\0\0\0");
        let s = scan(&mut IoCursor::new(file)).unwrap();
        assert!(matches!(
            s.orientation,
            Orientation::Transpose | Orientation::Transverse
        ));
        for (irot, want) in [
            (0, Orientation::Normal),
            (1, Orientation::Rotate270),
            (2, Orientation::Rotate180),
            (3, Orientation::Rotate90),
        ] {
            let file = sample(irot, None, b"II*\0\x08\0\0\0");
            assert_eq!(scan(&mut IoCursor::new(file)).unwrap().orientation, want);
        }
    }

    #[test]
    fn truncated_and_empty_files_never_panic() {
        let file = sample(1, Some(1), b"MM\0*\0\0\0\x08");
        for n in 0..file.len() {
            let _ = scan(&mut IoCursor::new(file[..n].to_vec()));
        }
        assert!(scan(&mut IoCursor::new(Vec::new())).is_none());
    }
}
