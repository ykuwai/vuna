//! A small HEIF writer for tests and `cargo xtask testdata-photos`. It wraps HEVC streams
//! (Annex B, as `ffmpeg -f hevc` or `x265` write them) into the item layout an iPhone uses: a
//! primary `hvc1` item or a `grid` of tile items, `thmb` and `auxl` items that are hidden, an
//! `Exif` item, and the `ispe`, `irot`, `imir`, `colr` and `hvcC` properties. It is written from
//! ISO/IEC 14496-12 and 23008-12 and shares no code with the reader it is used to test.

#![allow(dead_code)]

pub struct Item {
    pub id: u32,
    pub kind: [u8; 4],
    pub payload: Vec<u8>,
    /// Property boxes with their `essential` flag, in association order.
    pub props: Vec<(bool, Vec<u8>)>,
    pub hidden: bool,
}

impl Item {
    pub fn new(id: u32, kind: &[u8; 4], payload: Vec<u8>) -> Self {
        Self {
            id,
            kind: *kind,
            payload,
            props: Vec::new(),
            hidden: false,
        }
    }

    pub fn prop(mut self, essential: bool, boxed: Vec<u8>) -> Self {
        self.props.push((essential, boxed));
        self
    }

    pub fn hidden(mut self) -> Self {
        self.hidden = true;
        self
    }
}

/// `(reference type, from item, to items)`.
pub type Ref = ([u8; 4], u32, Vec<u32>);

pub fn plain_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

pub fn full_box(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut inner = vec![version];
    inner.extend_from_slice(&flags.to_be_bytes()[1..]);
    inner.extend_from_slice(body);
    plain_box(kind, &inner)
}

pub fn ispe(width: u32, height: u32) -> Vec<u8> {
    let mut body = width.to_be_bytes().to_vec();
    body.extend_from_slice(&height.to_be_bytes());
    full_box(b"ispe", 0, 0, &body)
}

/// Anticlockwise quarter turns.
pub fn irot(angle: u8) -> Vec<u8> {
    plain_box(b"irot", &[angle & 3])
}

pub fn imir(axis: u8) -> Vec<u8> {
    plain_box(b"imir", &[axis & 1])
}

/// Clean aperture: the picture is `width` by `height`, centred on the coded one.
pub fn clap(width: u32, height: u32, coded_w: u32, coded_h: u32) -> Vec<u8> {
    let mut body = Vec::new();
    for (n, d) in [
        (width, 1),
        (height, 1),
        // The offsets of the centre from the middle of the coded picture, both zero.
        (0, 1),
        (0, 1),
    ] {
        body.extend_from_slice(&n.to_be_bytes());
        body.extend_from_slice(&(d as u32).to_be_bytes());
    }
    let _ = (coded_w, coded_h);
    plain_box(b"clap", &body)
}

pub fn colr_nclx(primaries: u16, transfer: u16, matrix: u16, full_range: bool) -> Vec<u8> {
    let mut body = b"nclx".to_vec();
    for v in [primaries, transfer, matrix] {
        body.extend_from_slice(&v.to_be_bytes());
    }
    body.push(if full_range { 0x80 } else { 0 });
    plain_box(b"colr", &body)
}

pub fn colr_icc(profile: &[u8]) -> Vec<u8> {
    let mut body = b"prof".to_vec();
    body.extend_from_slice(profile);
    plain_box(b"colr", &body)
}

/// The `auxC` property that marks an item as an auxiliary picture of the given kind.
pub fn auxc(urn: &str) -> Vec<u8> {
    let mut body = urn.as_bytes().to_vec();
    body.push(0);
    full_box(b"auxC", 0, 0, &body)
}

pub fn pixi(bits: u8, channels: u8) -> Vec<u8> {
    let mut body = vec![channels];
    body.extend(std::iter::repeat_n(bits, channels as usize));
    full_box(b"pixi", 0, 0, &body)
}

/// The payload of a `grid` item.
pub fn grid_payload(rows: u8, cols: u8, width: u32, height: u32) -> Vec<u8> {
    let mut out = vec![0, 1, rows - 1, cols - 1]; // flags bit 0: 32-bit sizes
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out
}

/// The NAL units of an Annex B stream.
pub fn split_annex_b(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nals = Vec::new();
    for (n, &start) in starts.iter().enumerate() {
        let mut end = starts.get(n + 1).map_or(data.len(), |next| next - 3);
        while end > start && data[end - 1] == 0 {
            end -= 1;
        }
        nals.push(&data[start..end]);
    }
    nals
}

/// `(hvcC property, item payload)` for one coded picture: parameter sets go to `hvcC`, the
/// slices get four byte length prefixes.
pub fn hevc_item(annex_b: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut sets: Vec<(u8, &[u8])> = Vec::new();
    let mut payload = Vec::new();
    for nal in split_annex_b(annex_b) {
        let kind = (nal[0] >> 1) & 0x3F;
        if (32..=34).contains(&kind) {
            sets.push((kind, nal));
        } else if kind < 32 {
            payload.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            payload.extend_from_slice(nal);
        }
    }
    let mut body = vec![1];
    body.extend_from_slice(&[0u8; 20]);
    body.push(0xFC | 3);
    body.push(sets.len() as u8);
    for (kind, nal) in sets {
        body.push(kind);
        body.extend_from_slice(&1u16.to_be_bytes());
        body.extend_from_slice(&(nal.len() as u16).to_be_bytes());
        body.extend_from_slice(nal);
    }
    (plain_box(b"hvcC", &body), payload)
}

/// An `hvc1` item (with `hvcC`, `ispe`) for a coded picture of the given size.
pub fn hevc_picture(id: u32, annex_b: &[u8], width: u32, height: u32) -> Item {
    let (hvcc, payload) = hevc_item(annex_b);
    Item::new(id, b"hvc1", payload)
        .prop(true, hvcc)
        .prop(false, ispe(width, height))
}

/// The payload of an `Exif` item around a TIFF block.
pub fn exif_item_payload(tiff: &[u8]) -> Vec<u8> {
    let mut out = 6u32.to_be_bytes().to_vec();
    out.extend_from_slice(b"Exif\0\0");
    out.extend_from_slice(tiff);
    out
}

/// A whole file: `ftyp`, `meta` and `mdat`, offsets absolute (construction method 0).
pub fn build(items: &[Item], primary: u32, refs: &[Ref]) -> Vec<u8> {
    let mut ftyp = b"heic".to_vec();
    ftyp.extend_from_slice(&0u32.to_be_bytes());
    ftyp.extend_from_slice(b"mif1heic");
    let ftyp = plain_box(b"ftyp", &ftyp);
    let meta_len = meta(items, primary, refs, 0).len();
    let start = (ftyp.len() + meta_len + 8) as u32;
    let meta = meta(items, primary, refs, start);
    let mdat: Vec<u8> = items.iter().flat_map(|i| i.payload.clone()).collect();
    let mut file = ftyp;
    file.extend_from_slice(&meta);
    file.extend_from_slice(&plain_box(b"mdat", &mdat));
    file
}

fn meta(items: &[Item], primary: u32, refs: &[Ref], mdat_start: u32) -> Vec<u8> {
    let hdlr = {
        let mut body = 0u32.to_be_bytes().to_vec();
        body.extend_from_slice(b"pict");
        body.extend_from_slice(&[0; 12]);
        body.push(0);
        full_box(b"hdlr", 0, 0, &body)
    };
    let pitm = full_box(b"pitm", 0, 0, &(primary as u16).to_be_bytes());

    let mut iinf = (items.len() as u16).to_be_bytes().to_vec();
    for item in items {
        let mut body = (item.id as u16).to_be_bytes().to_vec();
        body.extend_from_slice(&0u16.to_be_bytes());
        body.extend_from_slice(&item.kind);
        body.push(0);
        iinf.extend_from_slice(&full_box(b"infe", 2, u32::from(item.hidden), &body));
    }
    let iinf = full_box(b"iinf", 0, 0, &iinf);

    let mut iloc = vec![0x44, 0x00];
    iloc.extend_from_slice(&(items.len() as u16).to_be_bytes());
    let mut offset = mdat_start;
    for item in items {
        iloc.extend_from_slice(&(item.id as u16).to_be_bytes());
        iloc.extend_from_slice(&0u16.to_be_bytes());
        iloc.extend_from_slice(&1u16.to_be_bytes());
        iloc.extend_from_slice(&offset.to_be_bytes());
        iloc.extend_from_slice(&(item.payload.len() as u32).to_be_bytes());
        offset += item.payload.len() as u32;
    }
    let iloc = full_box(b"iloc", 0, 0, &iloc);

    let mut ipco = Vec::new();
    let mut ipma = (items.iter().filter(|i| !i.props.is_empty()).count() as u32)
        .to_be_bytes()
        .to_vec();
    let mut index = 0u8;
    for item in items.iter().filter(|i| !i.props.is_empty()) {
        ipma.extend_from_slice(&(item.id as u16).to_be_bytes());
        ipma.push(item.props.len() as u8);
        for (essential, boxed) in &item.props {
            ipco.extend_from_slice(boxed);
            index += 1;
            ipma.push(if *essential { 0x80 | index } else { index });
        }
    }
    let mut iprp = plain_box(b"ipco", &ipco);
    iprp.extend_from_slice(&full_box(b"ipma", 0, 0, &ipma));
    let iprp = plain_box(b"iprp", &iprp);

    let mut body = hdlr;
    body.extend_from_slice(&pitm);
    body.extend_from_slice(&iinf);
    body.extend_from_slice(&iloc);
    body.extend_from_slice(&iprp);
    if !refs.is_empty() {
        let mut children = Vec::new();
        for (kind, from, to) in refs {
            let mut r = (*from as u16).to_be_bytes().to_vec();
            r.extend_from_slice(&(to.len() as u16).to_be_bytes());
            for id in to {
                r.extend_from_slice(&(*id as u16).to_be_bytes());
            }
            children.extend_from_slice(&plain_box(kind, &r));
        }
        body.extend_from_slice(&full_box(b"iref", 0, 0, &children));
    }
    full_box(b"meta", 0, 0, &body)
}
