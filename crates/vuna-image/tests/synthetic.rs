//! Tests that build their own pictures in memory, so they run on a clean checkout. The larger
//! generated files from `cargo xtask testdata-photos` are used by `tests/photos.rs`.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use vuna_image::{
    CancelToken, DecodeOptions, Error, Fit, Format, Orientation, RawKind, ThumbSpec,
    apply_orientation, content_identifier, decode, decode_animation, decode_bytes, detect_path,
    embedded_preview, encode_jpeg, read_details, read_info, thumb_key, thumbnail, thumbnail_jpeg,
};

#[path = "support/exif_builder.rs"]
mod exif_builder;
use exif_builder::{ExifSpec, GpsSpec, apple_maker_note, insert_exif};

// ---------------------------------------------------------------------------------------------
// Helpers

const RED: [u8; 3] = [220, 30, 30];
const GREEN: [u8; 3] = [30, 200, 30];
const BLUE: [u8; 3] = [30, 30, 220];
const YELLOW: [u8; 3] = [230, 220, 30];

/// The upright test picture: red, green, blue and yellow quadrants.
fn quadrants(w: u32, h: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let c = match (x < w / 2, y < h / 2) {
                (true, true) => RED,
                (false, true) => GREEN,
                (true, false) => BLUE,
                (false, false) => YELLOW,
            };
            v.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    v
}

/// The orientation that undoes `o`.
fn inverse(o: Orientation) -> Orientation {
    match o {
        Orientation::Rotate90 => Orientation::Rotate270,
        Orientation::Rotate270 => Orientation::Rotate90,
        other => other,
    }
}

/// The pixels as a file with orientation `o` would store them so that showing them with `o`
/// gives the upright picture again.
fn stored_for(o: Orientation, upright: &[u8], w: u32, h: u32) -> (Vec<u8>, u32, u32) {
    apply_orientation(upright.to_vec(), w, h, inverse(o))
}

fn pixel(rgba: &[u8], width: u32, fx: f64, fy: f64, height: u32) -> [u8; 3] {
    let x = ((f64::from(width) * fx) as usize).min(width as usize - 1);
    let y = ((f64::from(height) * fy) as usize).min(height as usize - 1);
    let i = (y * width as usize + x) * 4;
    [rgba[i], rgba[i + 1], rgba[i + 2]]
}

fn near(a: [u8; 3], b: [u8; 3], tolerance: u8) -> bool {
    a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= tolerance)
}

/// Asserts the four quadrant centres show the upright picture.
fn assert_upright(rgba: &[u8], w: u32, h: u32, what: &str) {
    for (fx, fy, want, name) in [
        (0.25, 0.25, RED, "top left"),
        (0.75, 0.25, GREEN, "top right"),
        (0.25, 0.75, BLUE, "bottom left"),
        (0.75, 0.75, YELLOW, "bottom right"),
    ] {
        let got = pixel(rgba, w, fx, fy, h);
        assert!(
            near(got, want, 40),
            "{what}: {name} is {got:?}, want {want:?}"
        );
    }
}

fn exif_jpeg(o: Orientation, w: u32, h: u32, spec: ExifSpec) -> Vec<u8> {
    let (stored, sw, sh) = stored_for(o, &quadrants(w, h), w, h);
    let jpeg = encode_jpeg(&stored, sw, sh, 95, [0, 0, 0]).unwrap();
    let spec = ExifSpec {
        orientation: Some(o.exif_value()),
        ..spec
    };
    insert_exif(&jpeg, &spec)
}

fn dated() -> ExifSpec {
    ExifSpec {
        make: Some("VunaCam".into()),
        model: Some("Synthetic One".into()),
        date_time_original: Some("2024:05:06 07:08:09".into()),
        offset_time_original: Some("+09:00".into()),
        ..ExifSpec::default()
    }
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn all_orientations() -> impl Iterator<Item = Orientation> {
    (1..=8).map(Orientation::from_exif)
}

// ---------------------------------------------------------------------------------------------
// Orientation, info, EXIF

#[test]
fn every_exif_orientation_decodes_upright_and_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    // 160x96 upright; the stored picture of 5 to 8 is 96x160.
    for o in all_orientations() {
        let path = write(dir.path(), "a.jpg", &exif_jpeg(o, 160, 96, dated()));
        let info = read_info(&path).unwrap();
        assert_eq!(info.format, Format::Jpeg);
        assert_eq!(info.orientation, o, "info of {o:?}");
        assert_eq!(
            (info.width, info.height),
            if o.swaps_axes() { (96, 160) } else { (160, 96) }
        );
        assert_eq!(info.display_size(), (160, 96));

        let upright = decode(&path, &DecodeOptions::default()).unwrap();
        assert_eq!((upright.width, upright.height), (160, 96), "{o:?}");
        assert!(upright.orientation_applied);
        assert_upright(
            &upright.rgba,
            upright.width,
            upright.height,
            &format!("{o:?}"),
        );

        let stored = decode(
            &path,
            &DecodeOptions {
                apply_orientation: false,
                ..DecodeOptions::default()
            },
        )
        .unwrap();
        assert!(!stored.orientation_applied);
        assert_eq!((stored.width, stored.height), (info.width, info.height));
    }
}

#[test]
fn max_size_fits_the_upright_picture() {
    let dir = tempfile::tempdir().unwrap();
    // Stored 160x96 landscape with orientation 6 shows as 96x160 portrait.
    let path = write(
        dir.path(),
        "a.jpg",
        &exif_jpeg(Orientation::Rotate90, 96, 160, dated()),
    );
    let img = decode(
        &path,
        &DecodeOptions {
            max_size: Some((48, 48)),
            ..DecodeOptions::default()
        },
    )
    .unwrap();
    assert_eq!((img.width, img.height), (29, 48));
    assert_upright(&img.rgba, img.width, img.height, "shrunk");
    assert_eq!((img.source_width, img.source_height), (160, 96));
    // Never enlarged.
    let same = decode(
        &path,
        &DecodeOptions {
            max_size: Some((1000, 1000)),
            ..DecodeOptions::default()
        },
    )
    .unwrap();
    assert_eq!((same.width, same.height), (96, 160));
}

#[test]
fn info_reads_every_exif_field() {
    let dir = tempfile::tempdir().unwrap();
    let spec = ExifSpec {
        lens: Some("VUNA 24-70mm F2.8".into()),
        exposure_time: Some((1, 250)),
        f_number: Some((28, 10)),
        iso: Some(400),
        focal_length: Some((50, 1)),
        gps: Some(GpsSpec {
            latitude: 35.658_58,
            longitude: -139.745_43,
            altitude: 333.0,
        }),
        ..dated()
    };
    let path = write(
        dir.path(),
        "a.jpg",
        &exif_jpeg(Orientation::Normal, 64, 48, spec),
    );
    let info = read_info(&path).unwrap();
    let taken = info.taken.expect("date");
    assert_eq!(taken.to_iso8601(), "2024-05-06T07:08:09+09:00");
    assert_eq!(taken.offset_minutes, Some(540));
    // 2024-05-06 07:08:09 at UTC+9 is 2024-05-05 22:08:09 UTC.
    assert_eq!(taken.unix_seconds(), 1_714_946_889);
    assert_eq!(info.make.as_deref(), Some("VunaCam"));
    assert_eq!(info.model.as_deref(), Some("Synthetic One"));
    assert_eq!(info.lens.as_deref(), Some("VUNA 24-70mm F2.8"));
    assert_eq!(info.exposure_seconds, Some(1.0 / 250.0));
    assert_eq!(info.f_number, Some(2.8));
    assert_eq!(info.iso, Some(400));
    assert_eq!(info.focal_length_mm, Some(50.0));
    let gps = info.gps.expect("gps");
    assert!((gps.latitude - 35.658_58).abs() < 1e-4, "{}", gps.latitude);
    assert!(
        (gps.longitude + 139.745_43).abs() < 1e-4,
        "{}",
        gps.longitude
    );
    assert!((gps.altitude.unwrap() - 333.0).abs() < 0.01);
    assert!(!info.has_icc && !info.animated);
    assert_eq!(info.file_size, std::fs::metadata(&path).unwrap().len());
}

#[test]
fn info_reads_the_settings_of_the_shot() {
    let dir = tempfile::tempdir().unwrap();
    let spec = ExifSpec {
        lens_make: Some("VUNA".into()),
        flash: Some(0x10),
        exposure_program: Some(3),
        white_balance: Some(1),
        color_space: Some(1),
        exposure_bias: Some((-2, 3)),
        gps: Some(GpsSpec {
            latitude: 35.658_58,
            longitude: 139.745_43,
            altitude: 333.0,
        }),
        ..dated()
    };
    let path = write(
        dir.path(),
        "a.jpg",
        &exif_jpeg(Orientation::Normal, 64, 48, spec),
    );
    for info in [read_info(&path).unwrap(), read_details(&path).unwrap()] {
        assert_eq!(info.lens_make.as_deref(), Some("VUNA"));
        assert_eq!(info.flash, Some(0x10));
        assert_eq!(info.exposure_program, Some(3));
        assert_eq!(info.white_balance, Some(1));
        assert!((info.exposure_bias.unwrap() + 2.0 / 3.0).abs() < 1e-9);
        assert_eq!(info.color, Some(vuna_image::ColorProfile::Srgb));
        assert_eq!(
            info.bit_depth,
            Some(vuna_image::BitDepth {
                bits: 8,
                palette: false
            })
        );
        assert!(info.modified.is_some());
        assert!(info.gps.is_some());
        // Printing it for a log never says where.
        let printed = format!("{info:?}");
        assert!(
            !printed.contains("35.6") && !printed.contains("139.7"),
            "{printed}"
        );
    }
}

#[test]
fn a_missing_setting_is_none_not_zero() {
    let dir = tempfile::tempdir().unwrap();
    let spec = ExifSpec {
        // 0 is "not defined" for the program.
        exposure_program: Some(0),
        ..dated()
    };
    let path = write(
        dir.path(),
        "a.jpg",
        &exif_jpeg(Orientation::Normal, 64, 48, spec),
    );
    let info = read_info(&path).unwrap();
    assert_eq!(info.exposure_program, None);
    assert_eq!(info.flash, None);
    assert_eq!(info.white_balance, None);
    assert_eq!(info.exposure_bias, None);
    assert_eq!(info.lens_make, None);
    assert_eq!(info.color, None);
}

/// A version 2 ICC profile that holds nothing but its name.
fn named_profile(name: &str) -> Vec<u8> {
    let mut tag = b"desc\0\0\0\0".to_vec();
    tag.extend_from_slice(&(name.len() as u32 + 1).to_be_bytes());
    tag.extend_from_slice(name.as_bytes());
    tag.push(0);
    let mut p = vec![0u8; 128];
    p[36..40].copy_from_slice(b"acsp");
    p.extend_from_slice(&1u32.to_be_bytes());
    p.extend_from_slice(b"desc");
    p.extend_from_slice(&144u32.to_be_bytes());
    p.extend_from_slice(&(tag.len() as u32).to_be_bytes());
    p.extend_from_slice(&tag);
    let size = p.len() as u32;
    p[..4].copy_from_slice(&size.to_be_bytes());
    p
}

/// `jpeg` with `profile` in one APP2 segment after the SOI.
fn with_profile(jpeg: &[u8], profile: &[u8]) -> Vec<u8> {
    let mut seg = vec![0xFF, 0xE2];
    seg.extend_from_slice(&((2 + 12 + 2 + profile.len()) as u16).to_be_bytes());
    seg.extend_from_slice(b"ICC_PROFILE\0\x01\x01");
    seg.extend_from_slice(profile);
    let mut file = jpeg[..2].to_vec();
    file.extend_from_slice(&seg);
    file.extend_from_slice(&jpeg[2..]);
    file
}

#[test]
fn the_profile_is_named_by_a_details_scan_only() {
    let dir = tempfile::tempdir().unwrap();
    let jpeg = encode_jpeg(&quadrants(64, 48), 64, 48, 90, [0; 3]).unwrap();
    let path = write(
        dir.path(),
        "p3.jpg",
        &with_profile(&jpeg, &named_profile("Display P3")),
    );
    let quick = read_info(&path).unwrap();
    assert!(quick.has_icc);
    assert_eq!(quick.color, None);
    let details = read_details(&path).unwrap();
    assert_eq!(details.color, Some(vuna_image::ColorProfile::DisplayP3));

    let path = write(
        dir.path(),
        "named.jpg",
        &with_profile(&jpeg, &named_profile("Studio Monitor 2026")),
    );
    assert_eq!(
        read_details(&path).unwrap().color,
        Some(vuna_image::ColorProfile::Named(
            "Studio Monitor 2026".into()
        ))
    );

    // A PNG's compressed profile is read through the PNG decoder.
    let path = write(dir.path(), "p3.png", &p3_png([10, 200, 10]));
    assert!(read_details(&path).unwrap().color.is_some());
}

#[test]
fn a_date_without_an_offset_stays_without_one() {
    let dir = tempfile::tempdir().unwrap();
    let spec = ExifSpec {
        offset_time_original: None,
        ..dated()
    };
    let path = write(
        dir.path(),
        "a.jpg",
        &exif_jpeg(Orientation::Normal, 64, 48, spec),
    );
    let taken = read_info(&path).unwrap().taken.unwrap();
    assert_eq!(taken.offset_minutes, None);
    assert_eq!(taken.to_iso8601(), "2024-05-06T07:08:09");
    assert_eq!(taken.unix_seconds(), 1_714_979_289);
}

#[test]
fn info_without_exif_gives_the_size_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let jpeg = encode_jpeg(&quadrants(64, 48), 64, 48, 90, [0; 3]).unwrap();
    let info = read_info(&write(dir.path(), "a.jpg", &jpeg)).unwrap();
    assert_eq!((info.width, info.height), (64, 48));
    assert_eq!(info.orientation, Orientation::Normal);
    assert!(info.taken.is_none() && info.make.is_none() && info.gps.is_none());
}

#[test]
fn info_finds_the_frame_header_after_a_big_profile_block() {
    // An APP2 segment of 60 KB before the frame header, as ICC profiles and MPF blocks make.
    let jpeg = encode_jpeg(&quadrants(64, 48), 64, 48, 90, [0; 3]).unwrap();
    let mut seg = vec![0xFF, 0xE2, 0xEA, 0x60];
    seg.extend_from_slice(b"ICC_PROFILE\0");
    seg.resize(2 + 0xEA60, 0);
    let mut file = jpeg[..2].to_vec();
    file.extend_from_slice(&seg);
    file.extend_from_slice(&jpeg[2..]);
    let dir = tempfile::tempdir().unwrap();
    let info = read_info(&write(dir.path(), "a.jpg", &file)).unwrap();
    assert_eq!((info.width, info.height), (64, 48));
    assert!(info.has_icc);
}

#[test]
fn info_for_png_gif_webp_bmp_and_tiff() {
    use image::ExtendedColorType::Rgba8;
    let dir = tempfile::tempdir().unwrap();
    let rgba = quadrants(40, 30);
    let img = image::RgbaImage::from_raw(40, 30, rgba.clone()).unwrap();
    let mut files: Vec<(&str, Vec<u8>, Format)> = Vec::new();

    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    files.push(("a.png", png, Format::Png));
    let mut bmp = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut bmp), image::ImageFormat::Bmp)
        .unwrap();
    files.push(("a.bmp", bmp, Format::Bmp));
    let mut tif = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut tif),
        image::ImageFormat::Tiff,
    )
    .unwrap();
    files.push(("a.tif", tif, Format::Tiff));
    let mut gif = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut gif), image::ImageFormat::Gif)
        .unwrap();
    files.push(("a.gif", gif, Format::Gif));
    let mut webp = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
        .encode(&rgba, 40, 30, Rgba8)
        .unwrap();
    files.push(("a.webp", webp, Format::WebP));

    for (name, bytes, format) in files {
        let path = write(dir.path(), name, &bytes);
        let info = read_info(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(info.format, format, "{name}");
        assert_eq!((info.width, info.height), (40, 30), "{name}");
        assert!(!info.animated, "{name}");
        assert!(info.animation_duration.is_none(), "{name}");
        if format != Format::Tiff {
            let depth = info.bit_depth.unwrap_or_else(|| panic!("{name} depth"));
            assert_eq!(depth.palette, format == Format::Gif, "{name}");
            assert!(depth.bits >= 1 && depth.bits <= 8, "{name}");
        }
        let img =
            decode(&path, &DecodeOptions::default()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((img.width, img.height), (40, 30), "{name}");
        // Lossless formats keep the exact colours.
        assert_upright(&img.rgba, 40, 30, name);
    }
}

#[test]
fn read_info_rejects_what_is_not_a_picture() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        read_info(&write(dir.path(), "a.txt", b"hello, this is text")),
        Err(Error::Unrecognized)
    ));
    assert!(matches!(
        read_info(&write(dir.path(), "zero.jpg", b"")),
        Err(Error::Unrecognized)
    ));
    assert!(matches!(
        read_info(&dir.path().join("missing.jpg")),
        Err(Error::Io(_))
    ));
}

#[test]
fn a_tiff_with_a_raw_extension_is_that_raw_family() {
    let dir = tempfile::tempdir().unwrap();
    let mut tif = Vec::new();
    image::RgbaImage::from_raw(8, 8, quadrants(8, 8))
        .unwrap()
        .write_to(
            &mut std::io::Cursor::new(&mut tif),
            image::ImageFormat::Tiff,
        )
        .unwrap();
    assert_eq!(
        detect_path(&write(dir.path(), "a.tif", &tif)).unwrap(),
        Format::Tiff
    );
    assert_eq!(
        detect_path(&write(dir.path(), "a.nef", &tif)).unwrap(),
        Format::Raw(RawKind::Nef)
    );
    assert_eq!(
        detect_path(&write(dir.path(), "a.dng", &tif)).unwrap(),
        Format::Raw(RawKind::Dng)
    );
    assert!(matches!(
        decode(&dir.path().join("a.nef"), &DecodeOptions::default()),
        Err(Error::Unsupported(Format::Raw(RawKind::Nef)))
    ));
    // A TIFF that is not a camera file has no RAW preview, with the feature or without it.
    let preview = embedded_preview(&dir.path().join("a.nef"), &DecodeOptions::default());
    if cfg!(feature = "raw-preview") {
        assert!(preview.is_err());
    } else {
        assert!(matches!(
            preview,
            Err(Error::FeatureDisabled("raw-preview"))
        ));
    }
}

#[test]
fn known_but_undecodable_formats_say_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let svg = write(
        dir.path(),
        "a.svg",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>",
    );
    let jxl = write(dir.path(), "a.jxl", &[0xFF, 0x0A, 0, 0, 0, 0, 0, 0]);
    let mut avif = 24u32.to_be_bytes().to_vec();
    avif.extend_from_slice(b"ftypavif\0\0\0\0mif1avif");
    let avif = write(dir.path(), "a.avif", &avif);
    for (path, format) in [(svg, Format::Svg), (jxl, Format::Jxl), (avif, Format::Avif)] {
        assert_eq!(detect_path(&path).unwrap(), format);
        match decode(&path, &DecodeOptions::default()) {
            Err(Error::Unsupported(f)) => assert_eq!(f, format),
            other => panic!("{format:?}: {other:?}"),
        }
        // Info still works, with what the header gave.
        assert_eq!(read_info(&path).unwrap().format, format);
    }
}

// ---------------------------------------------------------------------------------------------
// Colour

fn p3_png(rgb: [u8; 3]) -> Vec<u8> {
    use image::ImageEncoder;
    let profile = moxcms::ColorProfile::new_display_p3().encode().unwrap();
    let mut out = Vec::new();
    let mut enc = image::codecs::png::PngEncoder::new(&mut out);
    enc.set_icc_profile(profile).unwrap();
    let px: Vec<u8> = std::iter::repeat_n(rgb, 16 * 16).flatten().collect();
    enc.write_image(&px, 16, 16, image::ExtendedColorType::Rgb8)
        .unwrap();
    out
}

#[test]
fn display_p3_pictures_are_converted_to_srgb() {
    let dir = tempfile::tempdir().unwrap();
    let green = write(dir.path(), "g.png", &p3_png([0, 255, 0]));
    let orange = write(dir.path(), "o.png", &p3_png([200, 100, 50]));

    assert!(read_info(&green).unwrap().has_icc);
    let converted = decode(&green, &DecodeOptions::default()).unwrap();
    assert!(converted.color_converted);
    let [r, g, b] = pixel(&converted.rgba, 16, 0.5, 0.5, 16);
    assert!(r <= 3 && g >= 252 && b <= 3, "P3 green became {r},{g},{b}");

    let plain = decode(
        &green,
        &DecodeOptions {
            to_srgb: false,
            ..DecodeOptions::default()
        },
    )
    .unwrap();
    assert!(!plain.color_converted);
    assert_eq!(pixel(&plain.rgba, 16, 0.5, 0.5, 16), [0, 255, 0]);

    let o = decode(&orange, &DecodeOptions::default()).unwrap();
    let [r, _, b] = pixel(&o.rgba, 16, 0.5, 0.5, 16);
    assert!(r > 205 && b < 45, "P3 orange became red {r}, blue {b}");
}

#[test]
fn an_srgb_tagged_picture_is_not_touched() {
    use image::ImageEncoder;
    let dir = tempfile::tempdir().unwrap();
    let mut out = Vec::new();
    let mut enc = image::codecs::png::PngEncoder::new(&mut out);
    enc.set_icc_profile(moxcms::ColorProfile::new_srgb().encode().unwrap())
        .unwrap();
    let px: Vec<u8> = std::iter::repeat_n([10u8, 200, 90], 8 * 8)
        .flatten()
        .collect();
    enc.write_image(&px, 8, 8, image::ExtendedColorType::Rgb8)
        .unwrap();
    let img = decode(&write(dir.path(), "s.png", &out), &DecodeOptions::default()).unwrap();
    assert!(!img.color_converted);
    assert_eq!(pixel(&img.rgba, 8, 0.5, 0.5, 8), [10, 200, 90]);
}

#[test]
fn sixteen_bit_alpha_gray_and_cmyk_pictures_decode() {
    use image::ImageEncoder;
    let dir = tempfile::tempdir().unwrap();

    // 16 bit RGB: 0x8000 is about 128 in 8 bit.
    let mut out = Vec::new();
    let sample = |v: u16| v.to_ne_bytes();
    let px: Vec<u8> = (0..4 * 4)
        .flat_map(|_| [sample(0x8000), sample(0x4000), sample(0xC000)].concat())
        .collect();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&px, 4, 4, image::ExtendedColorType::Rgb16)
        .unwrap();
    let img = decode(&write(dir.path(), "w.png", &out), &DecodeOptions::default()).unwrap();
    assert!(near(
        pixel(&img.rgba, 4, 0.5, 0.5, 4),
        [0x80, 0x40, 0xC0],
        1
    ));

    // Alpha survives, and shrinking does not bleed colour out of transparent pixels.
    let mut rgba = Vec::new();
    for y in 0..16u32 {
        for x in 0..16u32 {
            rgba.extend_from_slice(if x < 8 {
                &[255, 0, 0, 255]
            } else {
                &[0, 255, 0, 0]
            });
            let _ = y;
        }
    }
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&rgba, 16, 16, image::ExtendedColorType::Rgba8)
        .unwrap();
    let path = write(dir.path(), "a.png", &out);
    let img = decode(&path, &DecodeOptions::default()).unwrap();
    assert_eq!(img.rgba[3], 255);
    assert_eq!(img.rgba[(15 * 4) + 3], 0);
    let small = decode(
        &path,
        &DecodeOptions {
            max_size: Some((4, 4)),
            ..DecodeOptions::default()
        },
    )
    .unwrap();
    assert_eq!((small.width, small.height), (4, 4));
    let opaque = &small.rgba[..4];
    assert!(
        opaque[0] > 240 && opaque[1] < 15 && opaque[3] == 255,
        "{opaque:?}"
    );

    // Grayscale JPEG.
    let gray: Vec<u8> = (0..32 * 32).map(|i| (i % 32 * 8) as u8).collect();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95)
        .encode(&gray, 32, 32, image::ExtendedColorType::L8)
        .unwrap();
    let img = decode(&write(dir.path(), "g.jpg", &out), &DecodeOptions::default()).unwrap();
    assert_eq!((img.width, img.height), (32, 32));
    let [r, g, b] = pixel(&img.rgba, 32, 0.9, 0.5, 32);
    assert!(r == g && g == b && r > 200, "{r},{g},{b}");

    // CMYK JPEG (a fixture made with Pillow): CMYK red must come out red.
    let cmyk = decode(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/cmyk-red.jpg"),
        &DecodeOptions::default(),
    )
    .unwrap();
    assert_eq!((cmyk.width, cmyk.height), (16, 16));
    let [r, g, b] = pixel(&cmyk.rgba, 16, 0.5, 0.5, 16);
    assert!(
        r > 200 && g < 60 && b < 60,
        "CMYK red decoded as {r},{g},{b}"
    );
}

// ---------------------------------------------------------------------------------------------
// Thumbnails

#[test]
fn thumbnails_fit_cover_and_never_enlarge() {
    let dir = tempfile::tempdir().unwrap();
    let wide = write(
        dir.path(),
        "wide.jpg",
        &exif_jpeg(Orientation::Normal, 640, 320, dated()),
    );
    let tall = write(
        dir.path(),
        "tall.jpg",
        &exif_jpeg(Orientation::Rotate90, 320, 640, dated()),
    );
    let spec = |w, h, fit| ThumbSpec {
        width: w,
        height_max: h,
        fit,
        ..ThumbSpec::default()
    };

    let t = thumbnail(&wide, &spec(160, 160, Fit::Contain)).unwrap();
    assert_eq!((t.width, t.height), (160, 80));
    assert_upright(&t.rgba, t.width, t.height, "wide contain");
    assert!(!t.from_embedded);

    // Cover keeps the width and cuts a tall picture down to height_max.
    let t = thumbnail(&tall, &spec(100, 100, Fit::Cover)).unwrap();
    assert_eq!((t.width, t.height), (100, 100));
    assert_eq!(t.rgba.len(), 100 * 100 * 4);
    let t = thumbnail(&tall, &spec(100, 400, Fit::Cover)).unwrap();
    assert_eq!((t.width, t.height), (100, 200));
    assert_upright(&t.rgba, t.width, t.height, "tall cover");
    let t = thumbnail(&tall, &spec(100, 100, Fit::Contain)).unwrap();
    assert_eq!((t.width, t.height), (50, 100));

    // Never enlarged.
    let t = thumbnail(&wide, &spec(2000, 2000, Fit::Contain)).unwrap();
    assert_eq!((t.width, t.height), (640, 320));
    assert!(thumbnail(&wide, &spec(0, 10, Fit::Contain)).is_err());
}

#[test]
fn the_exif_thumbnail_is_used_when_big_enough_and_turned_upright() {
    let dir = tempfile::tempdir().unwrap();
    let o = Orientation::Rotate90;
    // The main picture is upright 600x800 (stored 800x600); the thumbnails are stored the same
    // way at 400x300 and 80x60.
    let thumb = |w: u32, h: u32| {
        let (stored, sw, sh) = stored_for(o, &quadrants(w, h), w, h);
        encode_jpeg(&stored, sw, sh, 95, [0; 3]).unwrap()
    };
    let main = |t: Vec<u8>| {
        exif_jpeg(
            o,
            600,
            800,
            ExifSpec {
                thumbnail: Some(t),
                ..dated()
            },
        )
    };
    let big = write(dir.path(), "big.jpg", &main(thumb(300, 400)));
    let small = write(dir.path(), "small.jpg", &main(thumb(60, 80)));
    let spec = ThumbSpec {
        width: 240,
        height_max: 320,
        ..ThumbSpec::default()
    };

    let t = thumbnail(&big, &spec).unwrap();
    assert!(t.from_embedded, "a 300x400 thumbnail covers 240x320");
    assert_eq!((t.width, t.height), (240, 320));
    assert_upright(&t.rgba, t.width, t.height, "embedded");

    let t = thumbnail(&small, &spec).unwrap();
    assert!(!t.from_embedded, "a 60x80 thumbnail is too small");
    assert_eq!((t.width, t.height), (240, 320));
    assert_upright(&t.rgba, t.width, t.height, "decoded");

    let off = ThumbSpec {
        use_embedded: false,
        ..spec
    };
    assert!(!thumbnail(&big, &off).unwrap().from_embedded);
}

#[test]
fn a_thumbnail_with_the_wrong_shape_is_not_used() {
    let dir = tempfile::tempdir().unwrap();
    // A square thumbnail in a 3:4 picture (cameras that crop their thumbnails).
    let thumb = encode_jpeg(&quadrants(300, 300), 300, 300, 90, [0; 3]).unwrap();
    let path = write(
        dir.path(),
        "a.jpg",
        &exif_jpeg(
            Orientation::Normal,
            600,
            800,
            ExifSpec {
                thumbnail: Some(thumb),
                ..dated()
            },
        ),
    );
    let t = thumbnail(
        &path,
        &ThumbSpec {
            width: 200,
            height_max: 200,
            ..ThumbSpec::default()
        },
    )
    .unwrap();
    assert!(!t.from_embedded);
}

#[test]
fn encoded_thumbnails_decode_back_and_flatten_alpha_on_the_background() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        "a.jpg",
        &exif_jpeg(Orientation::Normal, 320, 240, dated()),
    );
    let spec = ThumbSpec {
        width: 160,
        height_max: 160,
        quality: 80,
        ..ThumbSpec::default()
    };
    let enc = thumbnail_jpeg(&path, &spec).unwrap();
    assert_eq!((enc.width, enc.height), (160, 120));
    let back = decode_bytes(&enc.jpeg, &DecodeOptions::default()).unwrap();
    assert_eq!((back.width, back.height), (160, 120));
    assert_upright(&back.rgba, 160, 120, "encoded thumbnail");

    // Half transparent white over a red background is pink.
    let jpeg = encode_jpeg(
        &[255, 255, 255, 128].repeat(16 * 16),
        16,
        16,
        95,
        [255, 0, 0],
    )
    .unwrap();
    let img = decode_bytes(&jpeg, &DecodeOptions::default()).unwrap();
    let [r, g, b] = pixel(&img.rgba, 16, 0.5, 0.5, 16);
    assert!(
        r > 240 && (110..145).contains(&g) && (110..145).contains(&b),
        "{r},{g},{b}"
    );

    assert!(
        encode_jpeg(&[0; 8], 2, 2, 80, [0; 3]).is_err(),
        "wrong buffer length"
    );
    assert!(encode_jpeg(&[], 0, 0, 80, [0; 3]).is_err());
}

#[test]
fn the_cache_key_changes_with_every_input() {
    let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let p = Path::new("/photos/a.jpg");
    let key = thumb_key(p, 1000, t0, 480);
    assert_eq!(key, thumb_key(p, 1000, t0, 480), "stable");
    assert!(
        key.ends_with("-480.jpg") && key.len() == 16 + "-480.jpg".len(),
        "{key}"
    );
    assert!(key[..16].chars().all(|c| c.is_ascii_hexdigit()));
    for other in [
        thumb_key(Path::new("/photos/b.jpg"), 1000, t0, 480),
        thumb_key(p, 1001, t0, 480),
        // (Windows keeps file times in 100 ns steps, so one nanosecond would not be a change.)
        thumb_key(p, 1000, t0 + Duration::from_micros(1), 480),
        thumb_key(p, 1000, t0, 960),
    ] {
        assert_ne!(other, key);
    }
    // The hash part ignores the width; only the suffix differs.
    assert_eq!(thumb_key(p, 1000, t0, 960)[..16], key[..16]);
    // Backslashes and slashes name the same file.
    assert_eq!(
        thumb_key(Path::new("C:\\photos\\a.jpg"), 1, t0, 480),
        thumb_key(Path::new("C:/photos/a.jpg"), 1, t0, 480)
    );
    let dir = tempfile::tempdir().unwrap();
    let file = write(dir.path(), "a.jpg", b"x");
    assert_eq!(
        vuna_image::thumb_key_for_file(&file, 480).unwrap().len(),
        key.len()
    );
}

// ---------------------------------------------------------------------------------------------
// Animation

fn gif_frame(
    w: u16,
    h: u16,
    left: u16,
    top: u16,
    rgba: [u8; 4],
    delay: u16,
    dispose: gif::DisposalMethod,
) -> gif::Frame<'static> {
    let mut pixels: Vec<u8> = std::iter::repeat_n(rgba, usize::from(w) * usize::from(h))
        .flatten()
        .collect();
    let mut f = gif::Frame::from_rgba(w, h, &mut pixels);
    (f.left, f.top, f.delay, f.dispose) = (left, top, delay, dispose);
    f
}

fn px(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * width + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

#[test]
fn gif_frames_are_composited_with_their_disposal_methods() {
    use gif::DisposalMethod::{Background, Keep, Previous};
    let dir = tempfile::tempdir().unwrap();

    let make = |dispose_second| {
        let mut out = Vec::new();
        {
            let mut enc = gif::Encoder::new(&mut out, 4, 4, &[]).unwrap();
            enc.set_repeat(gif::Repeat::Infinite).unwrap();
            enc.write_frame(&gif_frame(4, 4, 0, 0, [255, 0, 0, 255], 10, Keep))
                .unwrap();
            enc.write_frame(&gif_frame(2, 2, 0, 0, [0, 0, 255, 255], 20, dispose_second))
                .unwrap();
            enc.write_frame(&gif_frame(2, 2, 2, 2, [0, 255, 0, 255], 30, Keep))
                .unwrap();
        }
        out
    };

    let anim = decode_animation(
        &write(dir.path(), "bg.gif", &make(Background)),
        &Default::default(),
    )
    .unwrap();
    assert_eq!((anim.width, anim.height, anim.frames.len()), (4, 4, 3));
    assert_eq!(
        anim.frames
            .iter()
            .map(|f| f.delay.as_millis())
            .collect::<Vec<_>>(),
        [100, 200, 300]
    );
    assert_eq!(anim.total_duration(), Duration::from_millis(600));
    let f = |i: usize| &anim.frames[i].rgba;
    assert_eq!(px(f(0), 4, 0, 0), [255, 0, 0, 255]);
    assert_eq!(
        px(f(1), 4, 0, 0),
        [0, 0, 255, 255],
        "frame 2 draws blue on top"
    );
    assert_eq!(
        px(f(1), 4, 3, 3),
        [255, 0, 0, 255],
        "and keeps red elsewhere"
    );
    // After disposal to background the blue square is gone (transparent), red stays.
    assert_eq!(px(f(2), 4, 0, 0)[3], 0, "disposed to background");
    assert_eq!(px(f(2), 4, 3, 0), [255, 0, 0, 255]);
    assert_eq!(px(f(2), 4, 3, 3), [0, 255, 0, 255], "frame 3 adds green");

    let anim = decode_animation(
        &write(dir.path(), "prev.gif", &make(Previous)),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(px(&anim.frames[1].rgba, 4, 0, 0), [0, 0, 255, 255]);
    assert_eq!(
        px(&anim.frames[2].rgba, 4, 0, 0),
        [255, 0, 0, 255],
        "restored to the previous picture"
    );
    assert_eq!(px(&anim.frames[2].rgba, 4, 3, 3), [0, 255, 0, 255]);

    let info = read_info(&dir.path().join("prev.gif")).unwrap();
    assert!(info.animated);
    assert_eq!(info.frame_count, Some(3));
    // The header says what playback will take, without decoding a frame.
    assert_eq!(info.animation_duration, Some(anim.total_duration()));
}

#[test]
fn a_zero_gif_delay_becomes_the_browser_default() {
    let dir = tempfile::tempdir().unwrap();
    let mut out = Vec::new();
    {
        let mut enc = gif::Encoder::new(&mut out, 2, 2, &[]).unwrap();
        enc.write_frame(&gif_frame(
            2,
            2,
            0,
            0,
            [1, 2, 3, 255],
            0,
            gif::DisposalMethod::Keep,
        ))
        .unwrap();
        enc.write_frame(&gif_frame(
            2,
            2,
            0,
            0,
            [4, 5, 6, 255],
            1,
            gif::DisposalMethod::Keep,
        ))
        .unwrap();
    }
    let anim = decode_animation(&write(dir.path(), "z.gif", &out), &Default::default()).unwrap();
    assert!(
        anim.frames
            .iter()
            .all(|f| f.delay == vuna_image::DEFAULT_DELAY)
    );
    let info = read_info(&dir.path().join("z.gif")).unwrap();
    assert_eq!(info.animation_duration, Some(anim.total_duration()));
}

#[test]
fn apng_frames_and_delays() {
    let dir = tempfile::tempdir().unwrap();
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, 4, 4);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_animated(3, 0).unwrap();
        let mut w = enc.write_header().unwrap();
        for (i, color) in [[255u8, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]]
            .iter()
            .enumerate()
        {
            w.set_frame_delay((i as u16 + 1) * 100, 1000).unwrap();
            w.write_image_data(&color.repeat(16)).unwrap();
        }
    }
    let path = write(dir.path(), "a.png", &out);
    assert_eq!(detect_path(&path).unwrap(), Format::Apng);
    let info = read_info(&path).unwrap();
    assert!(info.animated);
    assert_eq!(info.frame_count, Some(3));
    // The frame headers sit after the image data: only a details scan reads them.
    assert_eq!(info.animation_duration, None);
    let details = read_details(&path).unwrap();
    assert_eq!(details.animation_duration, Some(Duration::from_millis(600)));
    let anim = decode_animation(&path, &Default::default()).unwrap();
    assert_eq!(anim.frames.len(), 3);
    assert_eq!(
        anim.frames
            .iter()
            .map(|f| f.delay.as_millis())
            .collect::<Vec<_>>(),
        [100, 200, 300]
    );
    assert_eq!(px(&anim.frames[0].rgba, 4, 1, 1), [255, 0, 0, 255]);
    assert_eq!(px(&anim.frames[2].rgba, 4, 1, 1), [0, 0, 255, 255]);
    // A still decode of an APNG gives the first frame.
    let still = decode(&path, &DecodeOptions::default()).unwrap();
    assert_eq!(px(&still.rgba, 4, 1, 1), [255, 0, 0, 255]);
}

#[test]
fn animation_limits_refuse_big_animations_before_decoding_them() {
    use gif::DisposalMethod::Keep;
    let dir = tempfile::tempdir().unwrap();
    let mut out = Vec::new();
    {
        let mut enc = gif::Encoder::new(&mut out, 16, 16, &[]).unwrap();
        for i in 0..10u8 {
            enc.write_frame(&gif_frame(16, 16, 0, 0, [i * 20, 0, 0, 255], 10, Keep))
                .unwrap();
        }
    }
    let path = write(dir.path(), "a.gif", &out);
    let few = vuna_image::AnimationLimits {
        max_frames: 5,
        ..Default::default()
    };
    assert!(matches!(
        decode_animation(&path, &few),
        Err(Error::AnimationTooLarge { frames: 10, .. })
    ));
    let small = vuna_image::AnimationLimits {
        max_bytes: 16 * 16 * 4 * 3,
        ..Default::default()
    };
    assert!(matches!(
        decode_animation(&path, &small),
        Err(Error::AnimationTooLarge { .. })
    ));
    // Shrinking the frames brings it under the byte limit.
    let shrunk = vuna_image::AnimationLimits {
        max_bytes: 8 * 8 * 4 * 10,
        max_size: Some((8, 8)),
        ..Default::default()
    };
    let anim = decode_animation(&path, &shrunk).unwrap();
    assert_eq!((anim.width, anim.height, anim.frames.len()), (8, 8, 10));
    assert_eq!(anim.frames[0].rgba.len(), 8 * 8 * 4);

    let token = CancelToken::new();
    token.cancel();
    let cancelled = vuna_image::AnimationLimits {
        cancel: Some(token),
        ..Default::default()
    };
    assert!(matches!(
        decode_animation(&path, &cancelled),
        Err(Error::Cancelled)
    ));

    // A still JPEG is not an animation.
    let jpeg = write(
        dir.path(),
        "a.jpg",
        &encode_jpeg(&quadrants(8, 8), 8, 8, 90, [0; 3]).unwrap(),
    );
    assert!(matches!(
        decode_animation(&jpeg, &Default::default()),
        Err(Error::Unsupported(Format::Jpeg))
    ));
}

#[test]
fn a_huge_canvas_is_refused_even_when_the_frames_would_be_shrunk() {
    use gif::DisposalMethod::Keep;
    let dir = tempfile::tempdir().unwrap();
    // A 60000 x 60000 logical screen (14 GB as RGBA) with one 1x1 frame.
    let mut out = Vec::new();
    {
        let mut enc = gif::Encoder::new(&mut out, 60000, 60000, &[]).unwrap();
        enc.write_frame(&gif_frame(1, 1, 0, 0, [1, 2, 3, 255], 10, Keep))
            .unwrap();
    }
    let path = write(dir.path(), "huge.gif", &out);
    for max_size in [None, Some((64, 64))] {
        let limits = vuna_image::AnimationLimits {
            max_size,
            ..Default::default()
        };
        assert!(
            matches!(
                decode_animation(&path, &limits),
                Err(Error::AnimationTooLarge { .. })
            ),
            "max_size {max_size:?}"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Guards: memory, cancel

#[test]
fn the_pixel_budget_refuses_from_the_header_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        "a.jpg",
        &exif_jpeg(Orientation::Normal, 400, 300, dated()),
    );
    let tight = DecodeOptions {
        max_pixels: 100_000,
        ..DecodeOptions::default()
    };
    match decode(&path, &tight) {
        Err(Error::TooLarge { pixels, limit }) => assert_eq!((pixels, limit), (120_000, 100_000)),
        other => panic!("{other:?}"),
    }
    // Exactly at the limit is fine.
    let exact = DecodeOptions {
        max_pixels: 120_000,
        ..DecodeOptions::default()
    };
    assert!(decode(&path, &exact).is_ok());
    // A thumbnail goes through the same budget.
    let spec = ThumbSpec {
        max_pixels: 100_000,
        ..ThumbSpec::default()
    };
    assert!(matches!(
        thumbnail(&path, &spec),
        Err(Error::TooLarge { .. })
    ));
}

/// A JPEG of about 50 megapixels, made on the spot (never committed).
fn fifty_megapixel_jpeg(dir: &Path) -> PathBuf {
    let (w, h) = (8688u32, 5792u32);
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            rgb.extend_from_slice(&[
                (x * 255 / w) as u8,
                (y * 255 / h) as u8,
                ((x + y) % 256) as u8,
            ]);
        }
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 60)
        .encode(&rgb, w, h, image::ExtendedColorType::Rgb8)
        .unwrap();
    write(dir, "50mp.jpg", &out)
}

#[test]
fn fifty_megapixels_decode_by_default_and_trip_a_tighter_budget() {
    let dir = tempfile::tempdir().unwrap();
    let path = fifty_megapixel_jpeg(dir.path());
    let info = read_info(&path).unwrap();
    assert_eq!((info.width, info.height), (8688, 5792));

    // 50 MP is under the default 200 MP budget; ask for a small result so the test stays light.
    let small = decode(
        &path,
        &DecodeOptions {
            max_size: Some((800, 800)),
            ..DecodeOptions::default()
        },
    )
    .unwrap();
    assert_eq!((small.width, small.height), (800, 533));

    let tight = DecodeOptions {
        max_pixels: 20_000_000,
        ..DecodeOptions::default()
    };
    assert!(matches!(decode(&path, &tight), Err(Error::TooLarge { .. })));
    assert!(matches!(
        thumbnail(&path, &ThumbSpec::default()),
        Ok(t) if t.width == 480
    ));
}

#[test]
fn a_cancelled_token_stops_a_decode() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        "a.jpg",
        &exif_jpeg(Orientation::Normal, 64, 48, dated()),
    );
    let token = CancelToken::new();
    let options = DecodeOptions {
        cancel: Some(token.clone()),
        ..DecodeOptions::default()
    };
    assert!(decode(&path, &options).is_ok(), "not cancelled yet");
    token.cancel();
    assert!(token.is_cancelled() && token.clone().is_cancelled());
    assert!(matches!(decode(&path, &options), Err(Error::Cancelled)));
    let spec = ThumbSpec {
        cancel: Some(token),
        ..ThumbSpec::default()
    };
    assert!(matches!(thumbnail(&path, &spec), Err(Error::Cancelled)));
}

// ---------------------------------------------------------------------------------------------
// HEIC, Live Photo

#[cfg(feature = "heic")]
#[test]
fn the_heif_oxide_fixture_decodes_red() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/flat_red_64.heic");
    assert_eq!(detect_path(&path).unwrap(), Format::Heic);
    let info = read_info(&path).unwrap();
    assert_eq!(info.format, Format::Heic);
    assert_eq!((info.width, info.height), (64, 64));
    let img = decode(&path, &DecodeOptions::default()).unwrap();
    assert_eq!((img.width, img.height), (64, 64));
    assert!(img.orientation_applied);
    let [r, g, b] = pixel(&img.rgba, 64, 0.5, 0.5, 64);
    assert!(r > 200 && g < 60 && b < 60, "{r},{g},{b}");

    let small = decode(
        &path,
        &DecodeOptions {
            max_size: Some((16, 16)),
            ..DecodeOptions::default()
        },
    )
    .unwrap();
    assert_eq!((small.width, small.height), (16, 16));
    let tight = DecodeOptions {
        max_pixels: 1000,
        ..DecodeOptions::default()
    };
    assert!(matches!(decode(&path, &tight), Err(Error::TooLarge { .. })));
    assert_eq!(thumbnail(&path, &ThumbSpec::default()).unwrap().width, 64);
}

#[cfg(not(feature = "heic"))]
#[test]
fn without_the_heic_feature_heic_is_unsupported() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/flat_red_64.heic");
    assert!(matches!(
        decode(&path, &DecodeOptions::default()),
        Err(Error::Unsupported(Format::Heic))
    ));
}

#[test]
fn the_live_photo_identifier_comes_out_of_a_jpeg_with_an_apple_maker_note() {
    let dir = tempfile::tempdir().unwrap();
    let id = "A1B2C3D4-0000-4000-8000-0123456789AB";
    let spec = ExifSpec {
        make: Some("Apple".into()),
        maker_note: Some(apple_maker_note(id)),
        ..dated()
    };
    let path = write(
        dir.path(),
        "a.jpg",
        &exif_jpeg(Orientation::Normal, 64, 48, spec),
    );
    assert_eq!(content_identifier(&path).as_deref(), Some(id));
    let plain = write(
        dir.path(),
        "b.jpg",
        &exif_jpeg(Orientation::Normal, 64, 48, dated()),
    );
    assert_eq!(content_identifier(&plain), None);
}

// ---------------------------------------------------------------------------------------------
// Damaged files never panic

/// Runs everything the crate can do with a file; the answers do not matter, only that nothing
/// panics.
fn poke(dir: &Path, bytes: &[u8]) {
    let path = write(dir, "poke.bin", bytes);
    let _ = detect_path(&path);
    let _ = read_info(&path);
    let _ = content_identifier(&path);
    let small = DecodeOptions {
        max_size: Some((32, 32)),
        max_pixels: 4_000_000,
        ..DecodeOptions::default()
    };
    let _ = decode(&path, &small);
    let _ = decode_bytes(bytes, &small);
    let _ = thumbnail(
        &path,
        &ThumbSpec {
            width: 16,
            height_max: 16,
            max_pixels: 4_000_000,
            ..ThumbSpec::default()
        },
    );
    for max_size in [None, Some((16, 16))] {
        let limits = vuna_image::AnimationLimits {
            max_bytes: 16 << 20,
            max_size,
            ..Default::default()
        };
        let _ = decode_animation(&path, &limits);
    }
}

/// Every truncation of `bytes` (a stride for big ones), and a few hundred single byte changes.
fn fuzz(dir: &Path, bytes: &[u8]) {
    let stride = (bytes.len() / 300).max(1);
    for n in (0..=bytes.len()).step_by(stride) {
        poke(dir, &bytes[..n]);
    }
    poke(dir, &bytes[..bytes.len().saturating_sub(1)]);
    let mut x = 0x2545_F491u32;
    for _ in 0..150 {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        let mut copy = bytes.to_vec();
        let at = x as usize % copy.len().max(1);
        if let Some(b) = copy.get_mut(at) {
            *b ^= 1 << ((x >> 24) & 7);
        }
        poke(dir, &copy);
    }
}

#[test]
fn damaged_files_never_panic() {
    use gif::DisposalMethod::Keep;
    use image::ExtendedColorType::Rgba8;
    let dir = tempfile::tempdir().unwrap();
    let rgba = quadrants(40, 30);
    let img = image::RgbaImage::from_raw(40, 30, rgba.clone()).unwrap();
    let encode = |f| {
        let mut v = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut v), f).unwrap();
        v
    };

    let mut samples: Vec<Vec<u8>> = vec![
        exif_jpeg(
            Orientation::Rotate90,
            40,
            30,
            ExifSpec {
                lens: Some("L".into()),
                gps: Some(GpsSpec {
                    latitude: 1.0,
                    longitude: 2.0,
                    altitude: 3.0,
                }),
                maker_note: Some(apple_maker_note("A1B2C3D4-0000-4000-8000-0123456789AB")),
                thumbnail: Some(encode_jpeg(&quadrants(16, 12), 16, 12, 80, [0; 3]).unwrap()),
                ..dated()
            },
        ),
        p3_png([10, 20, 30]),
        encode(image::ImageFormat::Png),
        encode(image::ImageFormat::Bmp),
        encode(image::ImageFormat::Tiff),
        encode(image::ImageFormat::Gif),
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/cmyk-red.jpg"))
            .unwrap(),
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/flat_red_64.heic"))
            .unwrap(),
    ];
    let mut webp = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
        .encode(&rgba, 40, 30, Rgba8)
        .unwrap();
    samples.push(webp);
    let mut gif = Vec::new();
    {
        let mut enc = gif::Encoder::new(&mut gif, 4, 4, &[]).unwrap();
        for i in 0..3u8 {
            enc.write_frame(&gif_frame(4, 4, 0, 0, [i * 90, 9, 9, 255], 5, Keep))
                .unwrap();
        }
    }
    samples.push(gif);
    let mut apng = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut apng, 4, 4);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_animated(2, 0).unwrap();
        let mut w = enc.write_header().unwrap();
        for i in 0..2u8 {
            w.write_image_data(&[i * 100, 0, 0, 255].repeat(16))
                .unwrap();
        }
    }
    samples.push(apng);

    for sample in &samples {
        fuzz(dir.path(), sample);
    }
    // Nothing at all, and garbage that starts like a JPEG.
    poke(dir.path(), b"");
    poke(dir.path(), &[0xFF, 0xD8, 0xFF, 0xE1, 0xFF, 0xFF]);
    poke(dir.path(), &[0xFF; 70_000]);
}
