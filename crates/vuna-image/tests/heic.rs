//! HEIC and HEIF through the public API, on files assembled here from small real HEVC streams
//! (encoded once with x265, see `tests/data/README.txt`) by `support/heif_builder.rs`. The
//! builder writes the layout an iPhone uses, so grids, thumbnails, depth images, rotation,
//! colour descriptions and Exif are covered without a real photo.
#![cfg(feature = "heic")]

use std::path::Path;
use std::time::{Duration, Instant};

use vuna_image::{
    DecodeOptions, Error, Format, Orientation, ThumbSpec, decode_bytes, embedded_placeholder,
    read_info, thumbnail,
};

#[path = "support/exif_builder.rs"]
mod exif_builder;
#[path = "support/heif_builder.rs"]
mod heif_builder;

use exif_builder::{ExifSpec, GpsSpec, build_tiff};
use heif_builder::{
    Item, Ref, auxc, build, clap, colr_icc, colr_nclx, exif_item_payload, grid_payload,
    hevc_picture, imir, irot, ispe,
};

const RED: [u8; 3] = [220, 30, 30];
const GREEN: [u8; 3] = [30, 200, 30];
const BLUE: [u8; 3] = [30, 30, 220];
const YELLOW: [u8; 3] = [230, 220, 30];

fn stream(name: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/data/hevc")
            .join(format!("{name}.h265")),
    )
    .unwrap()
}

/// sRGB as an iPhone would tag a non Display P3 picture: BT.709 primaries, sRGB curve, BT.601
/// matrix, full range (the streams are coded that way).
fn srgb_nclx() -> Vec<u8> {
    colr_nclx(1, 13, 6, true)
}

fn p3_nclx() -> Vec<u8> {
    colr_nclx(12, 13, 6, true)
}

fn single(bits: u32, colr: Vec<u8>, extra: Vec<Vec<u8>>) -> Vec<u8> {
    let name = if bits == 10 { "q128_10" } else { "q128_8" };
    let mut item = hevc_picture(1, &stream(name), 128, 128).prop(true, colr);
    for p in extra {
        item = item.prop(true, p);
    }
    build(&[item], 1, &[])
}

/// What an iPhone writes: a 2x2 grid of 64 pixel tiles, a hidden thumbnail and a hidden depth
/// image that point at the primary item, and an Exif item.
fn iphone_like(exif: Option<&ExifSpec>, extra_props: Vec<Vec<u8>>) -> Vec<u8> {
    iphone_like_in(exif, extra_props, p3_nclx())
}

fn iphone_like_in(exif: Option<&ExifSpec>, extra_props: Vec<Vec<u8>>, colr: Vec<u8>) -> Vec<u8> {
    let tiles: Vec<Item> = (0..4)
        .map(|i| hevc_picture(2 + i, &stream(&format!("tile{i}_8")), 64, 64).hidden())
        .collect();
    let mut grid = Item::new(1, b"grid", grid_payload(2, 2, 128, 128))
        .prop(false, ispe(128, 128))
        .prop(true, colr.clone());
    for p in extra_props {
        grid = grid.prop(true, p);
    }
    let thumb = hevc_picture(6, &stream("thumb32_8"), 32, 32)
        .hidden()
        .prop(true, colr);
    let depth = hevc_picture(7, &stream("depth32"), 32, 32)
        .hidden()
        .prop(false, auxc("urn:com:apple:photo:2018:aux:depthmap"));
    let mut items = vec![grid];
    items.extend(tiles);
    items.push(thumb);
    items.push(depth);
    let mut refs: Vec<Ref> = vec![
        (*b"dimg", 1, vec![2, 3, 4, 5]),
        (*b"thmb", 6, vec![1]),
        (*b"auxl", 7, vec![1]),
    ];
    if let Some(spec) = exif {
        items.push(Item::new(8, b"Exif", exif_item_payload(&build_tiff(spec))).hidden());
        refs.push((*b"cdsc", 8, vec![1]));
    }
    build(&items, 1, &refs)
}

fn px(rgba: &[u8], w: u32, h: u32, fx: f64, fy: f64) -> [u8; 3] {
    let x = ((f64::from(w) * fx) as usize).min(w as usize - 1);
    let y = ((f64::from(h) * fy) as usize).min(h as usize - 1);
    let i = (y * w as usize + x) * 4;
    [rgba[i], rgba[i + 1], rgba[i + 2]]
}

/// The four quadrants (top left, top right, bottom left, bottom right) must show these colours.
fn assert_quadrants(img: &vuna_image::DecodedImage, want: [[u8; 3]; 4], tolerance: u8, what: &str) {
    for (n, (fx, fy)) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)]
        .into_iter()
        .enumerate()
    {
        let got = px(&img.rgba, img.width, img.height, fx, fy);
        assert!(
            got.iter()
                .zip(&want[n])
                .all(|(a, b)| a.abs_diff(*b) <= tolerance),
            "{what}: quadrant {n} is {got:?}, want {:?}",
            want[n]
        );
    }
}

const UPRIGHT: [[u8; 3]; 4] = [RED, GREEN, BLUE, YELLOW];

fn decode(bytes: &[u8]) -> vuna_image::DecodedImage {
    decode_bytes(bytes, &DecodeOptions::default()).unwrap()
}

#[test]
fn a_single_hevc_picture_decodes_in_8_and_10_bit() {
    for bits in [8, 10] {
        let img = decode(&single(bits, srgb_nclx(), vec![]));
        assert_eq!((img.width, img.height), (128, 128));
        assert_quadrants(&img, UPRIGHT, 14, &format!("{bits} bit"));
        assert!(img.orientation_applied);
    }
}

#[test]
fn the_ten_bit_picture_matches_the_eight_bit_one() {
    let a = decode(&single(8, srgb_nclx(), vec![]));
    let b = decode(&single(10, srgb_nclx(), vec![]));
    let worst = a
        .rgba
        .iter()
        .zip(&b.rgba)
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .unwrap();
    assert!(worst <= 6, "8 and 10 bit differ by {worst}");
}

#[test]
fn a_grid_is_assembled_from_its_tiles() {
    let bytes = iphone_like(None, vec![]);
    // The file is tagged Display P3, so compare against the 8 bit single picture tagged the
    // same way: tiles in the wrong order or at the wrong place would differ.
    let grid = decode(&bytes);
    let whole = decode(&single(8, p3_nclx(), vec![]));
    assert_eq!((grid.width, grid.height), (128, 128));
    let worst = grid
        .rgba
        .iter()
        .zip(&whole.rgba)
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .unwrap();
    assert!(worst <= 10, "grid and single picture differ by {worst}");
}

#[test]
fn a_grid_larger_than_its_output_is_cropped() {
    let tiles: Vec<Item> = (0..4)
        .map(|i| hevc_picture(2 + i, &stream(&format!("tile{i}_8")), 64, 64).hidden())
        .collect();
    let grid = Item::new(1, b"grid", grid_payload(2, 2, 120, 100))
        .prop(false, ispe(120, 100))
        .prop(true, srgb_nclx());
    let mut items = vec![grid];
    items.extend(tiles);
    let bytes = build(&items, 1, &[(*b"dimg", 1, vec![2, 3, 4, 5])]);
    let img = decode(&bytes);
    assert_eq!((img.width, img.height), (120, 100));
}

#[test]
fn thumbnail_and_depth_items_do_not_replace_the_picture() {
    let img = decode(&iphone_like(None, vec![]));
    assert_eq!((img.width, img.height), (128, 128));
    assert_eq!((img.source_width, img.source_height), (128, 128));
}

#[test]
fn display_p3_is_converted_to_srgb() {
    let p3 = decode(&single(8, p3_nclx(), vec![]));
    let srgb = decode(&single(8, srgb_nclx(), vec![]));
    // The same code values read as P3 are more saturated in sRGB: red is redder, green greener.
    let red_p3 = px(&p3.rgba, 128, 128, 0.25, 0.25);
    let red_srgb = px(&srgb.rgba, 128, 128, 0.25, 0.25);
    assert!(
        red_p3[0] > red_srgb[0] && red_p3[1] < red_srgb[1],
        "{red_p3:?} {red_srgb:?}"
    );
    let green_p3 = px(&p3.rgba, 128, 128, 0.75, 0.25);
    let green_srgb = px(&srgb.rgba, 128, 128, 0.75, 0.25);
    assert!(green_p3[1] > green_srgb[1] && green_p3[0] < green_srgb[0]);
}

#[test]
fn a_p3_icc_profile_without_nclx_is_converted_by_the_crate() {
    // An ICC only file carries no range and matrix, so the decoder reads it as BT.709 limited
    // range; the stream is coded that way. The reference is the same stream tagged P3 in nclx,
    // which the HEIF decoder converts itself: two independent routes to the same colours.
    let profile = moxcms::ColorProfile::new_display_p3().encode().unwrap();
    let picture = |colr: Vec<u8>| {
        let item = hevc_picture(1, &stream("q128_8_709tv"), 128, 128).prop(true, colr);
        build(&[item], 1, &[])
    };
    let by_icc = decode(&picture(colr_icc(&profile)));
    assert!(by_icc.color_converted);
    let by_nclx = decode(&picture(colr_nclx(12, 13, 1, false)));
    let worst = by_nclx
        .rgba
        .iter()
        .zip(&by_icc.rgba)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(worst <= 12, "nclx and ICC routes differ by {worst}");
    let plain = decode(&picture(colr_nclx(1, 13, 1, false)));
    assert!(plain.rgba != by_icc.rgba);
    assert!(read_info_bytes(&picture(colr_icc(&profile))).has_icc);
}

/// The grid item carries the Display P3 ICC profile and the tiles carry the nclx description, a
/// layout the HEIF decoder reads the colour from the tile for. The picture must be converted
/// once, not by the decoder and again by the crate.
fn icc_on_the_grid_nclx_on_the_tiles(with_thumbnail: bool) -> Vec<u8> {
    let profile = moxcms::ColorProfile::new_display_p3().encode().unwrap();
    let tiles: Vec<Item> = (0..4)
        .map(|i| {
            hevc_picture(2 + i, &stream(&format!("tile{i}_8")), 64, 64)
                .hidden()
                .prop(true, p3_nclx())
        })
        .collect();
    let mut items = vec![
        Item::new(1, b"grid", grid_payload(2, 2, 128, 128))
            .prop(false, ispe(128, 128))
            .prop(true, colr_icc(&profile)),
    ];
    items.extend(tiles);
    let mut refs: Vec<Ref> = vec![(*b"dimg", 1, vec![2, 3, 4, 5])];
    if with_thumbnail {
        items.push(hevc_picture(6, &stream("thumb32_8"), 32, 32).hidden());
        refs.push((*b"thmb", 6, vec![1]));
    }
    build(&items, 1, &refs)
}

#[test]
fn a_profile_on_the_grid_and_nclx_on_the_tiles_is_converted_once() {
    let once = decode(&single(8, p3_nclx(), vec![]));
    let img = decode(&icc_on_the_grid_nclx_on_the_tiles(false));
    let worst = img
        .rgba
        .iter()
        .zip(&once.rgba)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(
        worst <= 10,
        "converted twice? differs from one conversion by {worst}"
    );
    assert!(!img.color_converted);
    // The thumbnail has no colour box of its own and gets the same treatment.
    let t = placeholder(&icc_on_the_grid_nclx_on_the_tiles(true)).expect("a placeholder");
    let reference = px(&once.rgba, 128, 128, 0.25, 0.25);
    let got = px(&t.rgba, t.width, t.height, 0.25, 0.25);
    assert!(
        got.iter()
            .zip(&reference)
            .all(|(a, b)| a.abs_diff(*b) <= 12),
        "{got:?} {reference:?}"
    );
}

#[test]
fn rotation_and_mirror_come_from_the_container_not_from_exif() {
    // The Exif tag says "rotate 90 clockwise" (6). The container says nothing, or something
    // else, and the container wins.
    let spec = ExifSpec {
        orientation: Some(6),
        ..ExifSpec::default()
    };
    let none = iphone_like_in(Some(&spec), vec![], srgb_nclx());
    let info = read_info_bytes(&none);
    assert_eq!(info.orientation, Orientation::Normal);
    assert_quadrants(&decode(&none), UPRIGHT, 20, "no irot");

    // irot 1 is one anticlockwise quarter turn: red (top left) goes to the bottom left.
    let turned = iphone_like_in(Some(&spec), vec![irot(1)], srgb_nclx());
    let info = read_info_bytes(&turned);
    assert_eq!(info.orientation, Orientation::Rotate270);
    assert_quadrants(&decode(&turned), [GREEN, YELLOW, RED, BLUE], 20, "irot 1");

    let upside_down = iphone_like_in(None, vec![irot(2)], srgb_nclx());
    assert_quadrants(
        &decode(&upside_down),
        [YELLOW, BLUE, GREEN, RED],
        20,
        "irot 2",
    );

    let mirrored = iphone_like_in(None, vec![imir(0)], srgb_nclx());
    assert_quadrants(&decode(&mirrored), [GREEN, RED, YELLOW, BLUE], 20, "imir");
}

#[test]
fn a_portrait_photo_reports_its_upright_size() {
    let bytes = {
        let item = hevc_picture(1, &stream("q128_8"), 128, 128)
            .prop(true, srgb_nclx())
            .prop(true, irot(1));
        build(&[item], 1, &[])
    };
    let info = read_info_bytes(&bytes);
    assert_eq!((info.width, info.height), (128, 128));
    let img = decode(&bytes);
    assert_eq!((img.width, img.height), (128, 128));
    assert_eq!(img.orientation, Orientation::Rotate270);
}

#[test]
fn clean_aperture_crops() {
    let item = hevc_picture(1, &stream("q128_8"), 128, 128)
        .prop(true, srgb_nclx())
        .prop(true, clap(100, 80, 128, 128));
    let img = decode(&build(&[item], 1, &[]));
    assert_eq!((img.width, img.height), (100, 80));
}

fn read_info_bytes(bytes: &[u8]) -> vuna_image::ImageInfo {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.heic");
    std::fs::write(&path, bytes).unwrap();
    read_info(&path).unwrap()
}

#[test]
fn exif_date_camera_and_gps_are_read_without_decoding() {
    let spec = ExifSpec {
        make: Some("Apple".into()),
        model: Some("iPhone 15".into()),
        date_time_original: Some("2024:05:06 07:08:09".into()),
        offset_time_original: Some("+09:00".into()),
        iso: Some(64),
        gps: Some(GpsSpec {
            latitude: 35.0,
            longitude: 139.0,
            altitude: 12.0,
        }),
        ..ExifSpec::default()
    };
    let bytes = iphone_like_in(Some(&spec), vec![], srgb_nclx());
    let start = Instant::now();
    let info = read_info_bytes(&bytes);
    assert!(start.elapsed() < Duration::from_millis(500));
    assert_eq!(info.format, Format::Heic);
    assert_eq!((info.width, info.height), (128, 128));
    assert_eq!(info.make.as_deref(), Some("Apple"));
    assert_eq!(info.model.as_deref(), Some("iPhone 15"));
    assert_eq!(info.iso, Some(64));
    let taken = info.taken.unwrap();
    assert_eq!((taken.year, taken.month, taken.day), (2024, 5, 6));
    let gps = info.gps.unwrap();
    assert!((gps.latitude - 35.0).abs() < 1e-6 && (gps.longitude - 139.0).abs() < 1e-6);
}

#[test]
fn thumbnails_are_made_from_heic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.heic");
    std::fs::write(&path, iphone_like(None, vec![])).unwrap();
    let spec = ThumbSpec {
        width: 64,
        height_max: 64,
        ..ThumbSpec::default()
    };
    let t = thumbnail(&path, &spec).unwrap();
    assert_eq!((t.width, t.height), (64, 64));
}

/// A 192x128 picture with a hidden 96x64 thumbnail item. `primary` and `thumb` are extra
/// property boxes for the two items.
fn landscape_with_thumbnail(
    primary: Vec<Vec<u8>>,
    thumb: Vec<Vec<u8>>,
    thumb_stream: &str,
) -> Vec<u8> {
    let mut main = hevc_picture(1, &stream("land192_8"), 192, 128).prop(true, srgb_nclx());
    for p in primary {
        main = main.prop(true, p);
    }
    let mut small = hevc_picture(2, &stream(thumb_stream), 96, 64)
        .hidden()
        .prop(true, srgb_nclx());
    for p in thumb {
        small = small.prop(true, p);
    }
    build(&[main, small], 1, &[(*b"thmb", 2, vec![1])])
}

fn placeholder(bytes: &[u8]) -> Option<vuna_image::Thumbnail> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.heic");
    std::fs::write(&path, bytes).unwrap();
    embedded_placeholder(&path, &ThumbSpec::default()).unwrap()
}

#[test]
fn the_thumbnail_item_is_the_placeholder_and_takes_the_rotation_of_the_picture() {
    // Stored landscape, shown turned by irot: the thumbnail has no rotation of its own and must
    // end up portrait like the picture.
    let turned = landscape_with_thumbnail(vec![irot(1)], vec![], "thumb96_8");
    let t = placeholder(&turned).expect("a placeholder");
    assert_eq!((t.width, t.height), (64, 96));
    assert!(t.from_embedded);
    let at = |fx: f64, fy: f64| px(&t.rgba, t.width, t.height, fx, fy);
    for (got, want) in [
        (at(0.25, 0.25), GREEN),
        (at(0.75, 0.25), YELLOW),
        (at(0.25, 0.75), RED),
        (at(0.75, 0.75), BLUE),
    ] {
        assert!(
            got.iter().zip(&want).all(|(a, b)| a.abs_diff(*b) <= 20),
            "{got:?} {want:?}"
        );
    }

    // A thumbnail that carries the same rotation is not turned twice.
    let own = landscape_with_thumbnail(vec![irot(1)], vec![irot(1)], "thumb96_8");
    let t = placeholder(&own).expect("a placeholder");
    assert_eq!((t.width, t.height), (64, 96));
    assert!(
        px(&t.rgba, 64, 96, 0.25, 0.25)
            .iter()
            .zip(&GREEN)
            .all(|(a, b)| a.abs_diff(*b) <= 20)
    );

    let upright = landscape_with_thumbnail(vec![], vec![], "thumb96_8");
    let t = placeholder(&upright).expect("a placeholder");
    assert_eq!((t.width, t.height), (96, 64));
    assert!(
        px(&t.rgba, 96, 64, 0.25, 0.25)
            .iter()
            .zip(&RED)
            .all(|(a, b)| a.abs_diff(*b) <= 20)
    );
}

#[test]
fn a_thumbnail_of_another_shape_is_not_used() {
    // 32x32 under a 192x128 picture.
    let item = hevc_picture(1, &stream("land192_8"), 192, 128).prop(true, srgb_nclx());
    let small = hevc_picture(2, &stream("thumb32_8"), 32, 32).hidden();
    let bytes = build(&[item, small], 1, &[(*b"thmb", 2, vec![1])]);
    assert!(placeholder(&bytes).is_none());
    // And a file without a thumbnail item has no placeholder.
    assert!(placeholder(&single(8, srgb_nclx(), vec![])).is_none());
}

#[test]
fn a_big_enough_thumbnail_item_makes_the_thumbnail_without_the_full_decode() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.heic");
    std::fs::write(&path, landscape_with_thumbnail(vec![], vec![], "thumb96_8")).unwrap();
    let spec = ThumbSpec {
        width: 96,
        height_max: 64,
        ..ThumbSpec::default()
    };
    let t = thumbnail(&path, &spec).unwrap();
    assert!(t.from_embedded);
    assert_eq!((t.width, t.height), (96, 64));
    // Wanting more than the thumbnail has goes to the full picture.
    let spec = ThumbSpec {
        width: 192,
        height_max: 128,
        ..ThumbSpec::default()
    };
    let t = thumbnail(&path, &spec).unwrap();
    assert!(!t.from_embedded);
    assert_eq!((t.width, t.height), (192, 128));
}

// ---------------------------------------------------------------------------------------------
// Damaged and hostile files

/// Runs `decode_bytes` and `read_info` on a damaged file: any answer is fine, a panic or a long
/// wait is not.
fn survive(bytes: &[u8], what: &str) {
    let start = Instant::now();
    let _ = decode_bytes(
        bytes,
        &DecodeOptions {
            max_pixels: 4_000_000,
            ..DecodeOptions::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("damaged.heic");
    std::fs::write(&path, bytes).unwrap();
    let _ = read_info(&path);
    let _ = thumbnail(&path, &ThumbSpec::default());
    let _ = embedded_placeholder(&path, &ThumbSpec::default());
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{what} took {:?}",
        start.elapsed()
    );
}

#[test]
fn a_truncated_heic_is_an_error_at_every_length() {
    let bytes = iphone_like(
        Some(&ExifSpec {
            date_time_original: Some("2024:05:06 07:08:09".into()),
            ..ExifSpec::default()
        }),
        vec![irot(1)],
    );
    // Every cut inside the container header, then a coarser walk through the picture data.
    let meta_end = bytes.windows(4).position(|w| w == b"mdat").unwrap();
    let mut cuts: Vec<usize> = (0..meta_end + 16).collect();
    cuts.extend((meta_end + 16..bytes.len()).step_by(37));
    for cut in cuts {
        let part = &bytes[..cut];
        let result = decode_bytes(part, &DecodeOptions::default());
        assert!(
            result.is_err(),
            "a file cut at {cut} of {} decoded",
            bytes.len()
        );
    }
}

#[test]
fn flipped_bytes_never_panic_or_hang() {
    let bytes = iphone_like(
        Some(&ExifSpec {
            date_time_original: Some("2024:05:06 07:08:09".into()),
            ..ExifSpec::default()
        }),
        vec![],
    );
    let mut x = 0x2545_F491u32;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x
    };
    for round in 0..400 {
        let mut damaged = bytes.clone();
        for _ in 0..1 + round % 4 {
            let at = next() as usize % damaged.len();
            damaged[at] ^= 1 << (next() % 8);
        }
        survive(&damaged, &format!("round {round}"));
    }
}

#[test]
fn absurd_sizes_are_refused_before_any_allocation() {
    // A 4 KB file that claims to be 100000 x 100000 pixels.
    let item = hevc_picture(1, &stream("q128_8"), 100_000, 100_000).prop(true, srgb_nclx());
    let bytes = build(&[item], 1, &[]);
    let start = Instant::now();
    assert!(matches!(
        decode_bytes(&bytes, &DecodeOptions::default()),
        Err(Error::TooLarge { .. })
    ));
    assert!(start.elapsed() < Duration::from_millis(200));

    // A grid whose declared output is huge but whose ispe is small.
    let tiles: Vec<Item> = (0..4)
        .map(|i| hevc_picture(2 + i, &stream(&format!("tile{i}_8")), 64, 64).hidden())
        .collect();
    let grid =
        Item::new(1, b"grid", grid_payload(2, 2, 60_000, 60_000)).prop(false, ispe(128, 128));
    let mut items = vec![grid];
    items.extend(tiles);
    let bytes = build(&items, 1, &[(*b"dimg", 1, vec![2, 3, 4, 5])]);
    let options = DecodeOptions {
        max_pixels: 10_000_000,
        ..DecodeOptions::default()
    };
    let start = Instant::now();
    assert!(decode_bytes(&bytes, &options).is_err());
    assert!(start.elapsed() < Duration::from_secs(2));

    // Tiles that say 64x64 in `ispe` and are 2048x2048 in their parameter sets: the decoder
    // allocates from the latter. Four of them are 16.8 MP.
    let tiles: Vec<Item> = (0..4)
        .map(|i| hevc_picture(2 + i, &stream("flat2048_8"), 64, 64).hidden())
        .collect();
    let grid = Item::new(1, b"grid", grid_payload(2, 2, 128, 128)).prop(false, ispe(128, 128));
    let mut items = vec![grid];
    items.extend(tiles);
    let bytes = build(&items, 1, &[(*b"dimg", 1, vec![2, 3, 4, 5])]);
    let tight = DecodeOptions {
        max_pixels: 10_000_000,
        ..DecodeOptions::default()
    };
    let start = Instant::now();
    assert!(matches!(
        decode_bytes(&bytes, &tight),
        Err(Error::TooLarge {
            pixels: 16_777_216,
            ..
        })
    ));
    assert!(start.elapsed() < Duration::from_millis(200));
    // The same file within the budget does decode (and shows the real size of the tiles).
    let img = decode_bytes(&bytes, &DecodeOptions::default()).unwrap();
    assert_eq!((img.width, img.height), (128, 128));

    // One picture whose parameter set is bigger than its `ispe` says.
    let item = hevc_picture(1, &stream("flat2048_8"), 64, 64).prop(true, srgb_nclx());
    assert!(matches!(
        decode_bytes(
            &build(&[item], 1, &[]),
            &DecodeOptions {
                max_pixels: 1_000_000,
                ..DecodeOptions::default()
            }
        ),
        Err(Error::TooLarge { .. })
    ));

    // A grid that names tiles which do not exist, or itself.
    let grid = Item::new(1, b"grid", grid_payload(2, 2, 128, 128)).prop(false, ispe(128, 128));
    let bytes = build(&[grid], 1, &[(*b"dimg", 1, vec![1, 1, 9, 9])]);
    assert!(decode_bytes(&bytes, &DecodeOptions::default()).is_err());
}

#[test]
fn garbage_that_looks_like_heic_is_an_error() {
    let mut bytes = b"\0\0\0\x18ftypheic\0\0\0\0mif1heic".to_vec();
    bytes.extend_from_slice(&[0xFF; 300]);
    assert!(decode_bytes(&bytes, &DecodeOptions::default()).is_err());
    let mut meta_only = b"\0\0\0\x18ftypheic\0\0\0\0mif1heic".to_vec();
    meta_only.extend_from_slice(b"\0\0\0\x0cmeta\0\0\0\0");
    assert!(decode_bytes(&meta_only, &DecodeOptions::default()).is_err());
}
