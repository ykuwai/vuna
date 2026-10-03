//! Encoding an edited picture and writing it as a new file, or in place of the original after the
//! original went to the trash.
//!
//! Colour. Pictures are decoded to sRGB (an embedded profile is converted, `vuna_image`), so a
//! saved file is sRGB and carries no ICC profile. The edit screen says so.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use image::{ExtendedColorType, ImageEncoder};
use vuna_image::{DecodeOptions, Format};

use crate::atomic::{EDITED, create_temp_file, publish_copy, publish_new_file, write_copy};
use crate::error::{Error, Result};
use crate::exif;
use crate::pixels::RgbaImage;

/// The first bytes of a source file searched for its EXIF segment.
const EXIF_SCAN_LEN: u64 = 256 * 1024;

/// The JPEG quality used unless the user picks another.
pub const DEFAULT_QUALITY: u8 = 92;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputFormat {
    Jpeg,
    Png,
    /// Lossless only: the pure Rust encoder (`image-webp`) has no lossy mode, so `quality` has no
    /// effect and files are larger than a lossy WebP would be.
    WebP,
}

impl OutputFormat {
    pub fn extension(self) -> &'static str {
        match self {
            OutputFormat::Jpeg => "jpg",
            OutputFormat::Png => "png",
            OutputFormat::WebP => "webp",
        }
    }

    /// The format a copy of a picture in `source` is written in: a JPEG stays a JPEG, a PNG a
    /// PNG, a WebP a WebP, and everything else (HEIC, RAW, JPEG XL, BMP, TIFF) becomes a JPEG
    /// (there is no HEIC encoder).
    pub fn for_source(source: Format) -> Self {
        match source {
            Format::Png | Format::Apng => OutputFormat::Png,
            Format::WebP => OutputFormat::WebP,
            _ => OutputFormat::Jpeg,
        }
    }

    /// The extension to give a file of this format next to `original`: the original's own when
    /// it is one of this format's (`.JPEG` stays `.JPEG`), else the usual one.
    pub fn extension_beside(self, original: &Path) -> String {
        let own = original
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_default();
        let fits = match self {
            OutputFormat::Jpeg => {
                ["jpg", "jpeg", "jpe", "jfif"].contains(&own.to_lowercase().as_str())
            }
            OutputFormat::Png => own.eq_ignore_ascii_case("png"),
            OutputFormat::WebP => own.eq_ignore_ascii_case("webp"),
        };
        if fits {
            own
        } else {
            self.extension().to_owned()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MetadataPolicy {
    /// Carry the EXIF over (JPEG to JPEG only, see [`crate::exif`]) with the Orientation set to
    /// 1, because the pixels are saved upright.
    #[default]
    KeepExif,
    /// The same without where the picture was taken: the GPS block is taken out.
    KeepExifWithoutGps,
    /// Write no metadata.
    Strip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveOptions {
    pub format: OutputFormat,
    /// 1 to 100, JPEG only.
    pub quality: u8,
    pub metadata: MetadataPolicy,
}

impl SaveOptions {
    pub fn new(format: OutputFormat) -> Self {
        Self {
            format,
            quality: DEFAULT_QUALITY,
            metadata: MetadataPolicy::KeepExif,
        }
    }

    fn wants_exif(&self) -> bool {
        self.format == OutputFormat::Jpeg && self.metadata != MetadataPolicy::Strip
    }
}

/// Encodes `image`. `exif_tiff` is the TIFF block of the original's EXIF (see
/// [`read_source_exif`]); it is used for JPEG output only, as the policy says. A block that
/// cannot be patched is dropped, never written as is.
pub fn encode(
    image: &RgbaImage,
    options: &SaveOptions,
    exif_tiff: Option<&[u8]>,
) -> Result<Vec<u8>> {
    match options.format {
        OutputFormat::Jpeg => {
            // JPEG has no alpha: transparent areas become white.
            let jpeg = vuna_image::encode_jpeg(
                &image.rgba,
                image.width,
                image.height,
                options.quality,
                [255, 255, 255],
            )?;
            let segment = exif_tiff.filter(|_| options.wants_exif()).and_then(|tiff| {
                let mut tiff = tiff.to_vec();
                let clean = options.metadata != MetadataPolicy::KeepExifWithoutGps
                    || exif::strip_gps(&mut tiff);
                (clean && exif::patch_for_edited_pixels(&mut tiff, image.width, image.height))
                    .then(|| exif::app1_segment(&tiff))
                    .flatten()
            });
            Ok(match segment {
                Some(s) => exif::insert_segment(&jpeg, &s),
                None => jpeg,
            })
        }
        OutputFormat::Png => {
            let mut out = Vec::new();
            image::codecs::png::PngEncoder::new(&mut out)
                .write_image(
                    &image.rgba,
                    image.width,
                    image.height,
                    ExtendedColorType::Rgba8,
                )
                .map_err(|e| Error::Encode(e.to_string()))?;
            Ok(out)
        }
        OutputFormat::WebP => {
            let mut out = Vec::new();
            image::codecs::webp::WebPEncoder::new_lossless(&mut out)
                .write_image(
                    &image.rgba,
                    image.width,
                    image.height,
                    ExtendedColorType::Rgba8,
                )
                .map_err(|e| Error::Encode(e.to_string()))?;
            Ok(out)
        }
    }
}

/// The EXIF TIFF block of a JPEG (its APP1 segment, in the first 256 KiB) or a HEIC (its Exif
/// item) on disk, or `None` for other formats and files without EXIF. A HEIC saved as a JPEG
/// copy so keeps its date, camera and the rest.
pub fn read_source_exif(path: &Path) -> Option<Vec<u8>> {
    let mut head = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(EXIF_SCAN_LEN)
        .read_to_end(&mut head)
        .ok()?;
    if head.starts_with(&[0xFF, 0xD8]) {
        return exif::jpeg_exif_tiff(&head).map(<[u8]>::to_vec);
    }
    vuna_image::heif_exif_tiff(path)
}

fn dir_and_stem(original: &Path) -> Result<(&Path, String)> {
    let dir = original
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stem = original
        .file_stem()
        .ok_or_else(|| Error::Encode("the original has no file name".into()))?
        .to_string_lossy()
        .into_owned();
    Ok((dir, stem))
}

/// The bytes of `image` as `options` say, with the EXIF of `original` when they want it.
pub fn encode_for(original: &Path, image: &RgbaImage, options: &SaveOptions) -> Result<Vec<u8>> {
    let exif = options
        .wants_exif()
        .then(|| read_source_exif(original))
        .flatten();
    encode(image, options, exif.as_deref())
}

/// Saves `image` as a new file next to `original`, named `<stem> edited.<ext>` (then
/// `<stem> edited (2).<ext>`, and so on), and returns its path. The original and every existing
/// file are left alone. EXIF is taken from `original` when the policy asks for it.
pub fn save_copy(original: &Path, image: &RgbaImage, options: &SaveOptions) -> Result<PathBuf> {
    save_copy_named(original, image, options, EDITED)
}

/// [`save_copy`] with another word in the name (`resized`).
pub fn save_copy_named(
    original: &Path,
    image: &RgbaImage,
    options: &SaveOptions,
    word: &str,
) -> Result<PathBuf> {
    let (dir, stem) = dir_and_stem(original)?;
    let bytes = encode_for(original, image, options)?;
    let ext = options.format.extension_beside(original);
    Ok(write_copy(dir, &stem, word, &ext, &bytes)?)
}

/// Like [`save_copy`] but to an exact path chosen by the caller (a save dialog). Fails with
/// `Error::Io(AlreadyExists)` if the path exists; replacing a file is the caller's decision and
/// goes through [`replace_original`].
pub fn save_copy_to(
    dest: &Path,
    image: &RgbaImage,
    options: &SaveOptions,
    exif_source: Option<&Path>,
) -> Result<()> {
    let exif = exif_source
        .filter(|_| options.wants_exif())
        .and_then(read_source_exif);
    let bytes = encode(image, options, exif.as_deref())?;
    Ok(crate::atomic::write_new_file_atomic(dest, &bytes)?)
}

/// Whether [`replace_original`] can put a file of `format` in the place of `original`: only
/// when the format keeps the original's extension (a HEIC saved as a JPEG would be another
/// file, not the same one replaced).
pub fn can_replace(original: &Path, format: OutputFormat) -> bool {
    let own = original
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();
    !own.is_empty() && format.extension_beside(original) == own
}

/// Puts the edited picture in the place of `original`, which goes to the trash first.
///
/// The order keeps the original safe at every step: the new file is written under a hidden
/// temporary name next to the original and flushed, it is decoded again to check that it is a
/// whole picture of the right size, then `trash` moves the original away (the caller's OS trash;
/// this crate never trashes or deletes anything), and only then the new file takes the
/// original's name. If anything fails before the trash step, the temporary file is removed and
/// the original is where it was. If the trash refuses (a removable volume, no trash), nothing is
/// changed ([`Error::Trash`]). If the name cannot be taken after the trash step, the new picture
/// is kept as an edited copy and [`Error::Stranded`] says where it is.
///
/// The picture is taken by value and let go once encoded, so the check's decode does not sit
/// beside it in memory.
pub fn replace_original(
    original: &Path,
    image: RgbaImage,
    options: &SaveOptions,
    trash: impl FnOnce(&Path) -> std::result::Result<(), String>,
) -> Result<PathBuf> {
    if !can_replace(original, options.format) {
        return Err(Error::Refused(
            "the edited picture would have another file type",
        ));
    }
    let (dir, stem) = dir_and_stem(original)?;
    let bytes = encode_for(original, &image, options)?;
    let size = image.size();
    drop(image);
    let name = original
        .file_name()
        .ok_or_else(|| Error::Encode("the original has no file name".into()))?
        .to_string_lossy()
        .into_owned();
    let (tmp, mut file) = create_temp_file(dir, &name)?;
    let written = file.write_all(&bytes).and_then(|()| file.sync_all());
    drop(file);
    let checked = written.map_err(Error::from).and_then(|()| {
        let back = vuna_image::decode_bytes(&bytes, &DecodeOptions::default())?;
        if (back.width, back.height) == size {
            Ok(())
        } else {
            Err(Error::Encode("the new file did not read back whole".into()))
        }
    });
    if let Err(e) = checked {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(why) = trash(original) {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::Trash(why));
    }
    match publish_new_file(&tmp, original) {
        Ok(()) => Ok(original.to_path_buf()),
        Err(error) => {
            let ext = options.format.extension_beside(original);
            match publish_copy(&tmp, dir, &stem, EDITED, &ext) {
                Ok(kept) => Err(Error::Stranded { kept, error }),
                Err(_) => Err(Error::Stranded { kept: tmp, error }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exif::tests::{sample_tiff, sample_tiff_with_gps};
    use vuna_image::{decode, decode_bytes, read_info};

    fn picture(w: u32, h: u32) -> RgbaImage {
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[(x * 255 / w) as u8, (y * 255 / h) as u8, 90, 255]);
            }
        }
        RgbaImage::new(w, h, rgba).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn format_for_source() {
        assert_eq!(OutputFormat::for_source(Format::Jpeg), OutputFormat::Jpeg);
        assert_eq!(OutputFormat::for_source(Format::Png), OutputFormat::Png);
        assert_eq!(OutputFormat::for_source(Format::WebP), OutputFormat::WebP);
        assert_eq!(OutputFormat::for_source(Format::Heic), OutputFormat::Jpeg);
        assert_eq!(OutputFormat::for_source(Format::Tiff), OutputFormat::Jpeg);
        assert_eq!(
            OutputFormat::Jpeg.extension_beside(Path::new("a/B.JPEG")),
            "JPEG"
        );
        assert_eq!(
            OutputFormat::Jpeg.extension_beside(Path::new("a/b.heic")),
            "jpg"
        );
        assert!(can_replace(Path::new("x.Jpg"), OutputFormat::Jpeg));
        assert!(!can_replace(Path::new("x.heic"), OutputFormat::Jpeg));
        assert!(!can_replace(Path::new("x"), OutputFormat::Png));
        assert_eq!(SaveOptions::new(OutputFormat::Jpeg).quality, 92);
    }

    #[test]
    fn png_and_webp_round_trip_exactly() {
        let img = picture(40, 30);
        for format in [OutputFormat::Png, OutputFormat::WebP] {
            let bytes = encode(&img, &SaveOptions::new(format), None).unwrap();
            let back = decode_bytes(&bytes, &DecodeOptions::default()).unwrap();
            assert_eq!((back.width, back.height), (40, 30));
            assert_eq!(back.rgba, img.rgba, "{format:?} is lossless");
        }
    }

    #[test]
    fn jpeg_round_trips_closely_and_flattens_alpha() {
        let img = picture(64, 48);
        let bytes = encode(&img, &SaveOptions::new(OutputFormat::Jpeg), None).unwrap();
        let back = decode_bytes(&bytes, &DecodeOptions::default()).unwrap();
        assert_eq!((back.width, back.height), (64, 48));
        let worst = img
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(back.rgba.as_chunks::<4>().0.iter())
            .flat_map(|(a, b)| (0..3).map(move |c| (i32::from(a[c]) - i32::from(b[c])).abs()))
            .max()
            .unwrap();
        assert!(worst < 24, "worst channel error {worst}");
        let clear = RgbaImage::new(8, 8, [0u8, 0, 0, 0].repeat(64)).unwrap();
        let bytes = encode(&clear, &SaveOptions::new(OutputFormat::Jpeg), None).unwrap();
        let back = decode_bytes(&bytes, &DecodeOptions::default()).unwrap();
        assert!(
            back.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] > 245 && p[1] > 245 && p[2] > 245)
        );
    }

    #[test]
    fn jpeg_carries_patched_exif() {
        let img = picture(50, 30);
        let tiff = sample_tiff(false, 6);
        let bytes = encode(&img, &SaveOptions::new(OutputFormat::Jpeg), Some(&tiff)).unwrap();
        let carried = exif::jpeg_exif_tiff(&bytes).expect("exif segment");
        assert_eq!(carried.len(), tiff.len());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.jpg");
        std::fs::write(&path, &bytes).unwrap();
        let info = read_info(&path).unwrap();
        assert_eq!(info.orientation, vuna_image::Orientation::Normal);
        assert_eq!(info.make.as_deref(), Some("Cam"));
        assert_eq!((info.width, info.height), (50, 30));
        // Still decodes, and the original block was not modified.
        assert!(decode(&path, &DecodeOptions::default()).is_ok());
        assert_eq!(sample_tiff(false, 6), tiff);

        // Strip: no EXIF at all. A broken block is dropped, not written.
        let mut strip = SaveOptions::new(OutputFormat::Jpeg);
        strip.metadata = MetadataPolicy::Strip;
        let bytes = encode(&img, &strip, Some(&tiff)).unwrap();
        assert!(exif::jpeg_exif_tiff(&bytes).is_none());
        let bytes = encode(&img, &SaveOptions::new(OutputFormat::Jpeg), Some(b"junk")).unwrap();
        assert!(exif::jpeg_exif_tiff(&bytes).is_none());
        assert!(decode_bytes(&bytes, &DecodeOptions::default()).is_ok());
    }

    #[test]
    fn the_gps_can_be_left_out_and_the_rest_kept() {
        let img = picture(40, 20);
        let tiff = sample_tiff_with_gps(false);
        let dir = tempfile::tempdir().unwrap();
        let keep = encode(&img, &SaveOptions::new(OutputFormat::Jpeg), Some(&tiff)).unwrap();
        let kept = dir.path().join("kept.jpg");
        std::fs::write(&kept, &keep).unwrap();
        let info = read_info(&kept).unwrap();
        let gps = info.gps.expect("the sample has a position");
        assert!((gps.latitude - 35.6895).abs() < 1e-3, "{gps:?}");

        let mut options = SaveOptions::new(OutputFormat::Jpeg);
        options.metadata = MetadataPolicy::KeepExifWithoutGps;
        let bytes = encode(&img, &options, Some(&tiff)).unwrap();
        let without = dir.path().join("without.jpg");
        std::fs::write(&without, &bytes).unwrap();
        let info = read_info(&without).unwrap();
        assert!(info.gps.is_none(), "{:?}", info.gps);
        assert_eq!(info.make.as_deref(), Some("Cam"), "the rest is kept");
        // Not a byte of the coordinates is left in the file.
        let seconds = 3025u32.to_le_bytes();
        assert!(keep.windows(4).any(|w| w == seconds));
        assert!(!bytes.windows(4).any(|w| w == seconds));
    }

    #[test]
    fn save_copy_names_and_exif_from_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("IMG_1234.jpg");
        let src = encode(
            &picture(20, 20),
            &SaveOptions::new(OutputFormat::Jpeg),
            Some(&sample_tiff(true, 8)),
        )
        .unwrap();
        std::fs::write(&original, &src).unwrap();
        let before = std::fs::read(&original).unwrap();

        let out = picture(10, 12);
        let opts = SaveOptions::new(OutputFormat::Jpeg);
        let a = save_copy(&original, &out, &opts).unwrap();
        let b = save_copy(&original, &out, &opts).unwrap();
        assert_eq!(a.file_name().unwrap(), "IMG_1234 edited.jpg");
        assert_eq!(b.file_name().unwrap(), "IMG_1234 edited (2).jpg");
        assert_eq!(
            std::fs::read(&original).unwrap(),
            before,
            "original untouched"
        );
        let info = read_info(&a).unwrap();
        assert_eq!(info.make.as_deref(), Some("Cam"));
        assert_eq!(info.orientation, vuna_image::Orientation::Normal);
        assert_eq!((info.width, info.height), (10, 12));

        // A PNG copy takes the PNG name and has no EXIF.
        let p = save_copy(&original, &out, &SaveOptions::new(OutputFormat::Png)).unwrap();
        assert_eq!(p.file_name().unwrap(), "IMG_1234 edited.png");
        let r = save_copy_named(&original, &out, &opts, crate::atomic::RESIZED).unwrap();
        assert_eq!(r.file_name().unwrap(), "IMG_1234 resized.jpg");
        // No temporary file is left behind.
        assert!(names(dir.path()).iter().all(|n| !n.starts_with('.')));
    }

    #[test]
    fn save_copy_to_refuses_to_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.png");
        let img = picture(4, 4);
        let opts = SaveOptions::new(OutputFormat::Png);
        save_copy_to(&dest, &img, &opts, None).unwrap();
        let first = std::fs::read(&dest).unwrap();
        match save_copy_to(&dest, &picture(5, 5), &opts, None) {
            Err(Error::Io(e)) => assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists),
            other => panic!("{other:?}"),
        }
        assert_eq!(std::fs::read(&dest).unwrap(), first);
    }

    /// A trash that moves the file into `bin` (what the OS trash does, for the test).
    fn bin_trash(bin: &Path) -> impl FnOnce(&Path) -> std::result::Result<(), String> + '_ {
        move |p: &Path| {
            std::fs::rename(p, bin.join(p.file_name().unwrap())).map_err(|e| e.to_string())
        }
    }

    #[test]
    fn replacing_sends_the_original_to_the_trash_first() {
        let dir = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let original = dir.path().join("p.png");
        std::fs::write(
            &original,
            encode(&picture(8, 8), &SaveOptions::new(OutputFormat::Png), None).unwrap(),
        )
        .unwrap();
        let old = std::fs::read(&original).unwrap();
        let new = picture(6, 4);
        let out = replace_original(
            &original,
            new,
            &SaveOptions::new(OutputFormat::Png),
            bin_trash(bin.path()),
        )
        .unwrap();
        assert_eq!(out, original);
        let back = decode(&original, &DecodeOptions::default()).unwrap();
        assert_eq!((back.width, back.height), (6, 4));
        // The old picture is in the trash, whole.
        assert_eq!(std::fs::read(bin.path().join("p.png")).unwrap(), old);
        assert_eq!(names(dir.path()), ["p.png"]);
    }

    #[test]
    fn a_refusing_trash_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("p.png");
        std::fs::write(
            &original,
            encode(&picture(8, 8), &SaveOptions::new(OutputFormat::Png), None).unwrap(),
        )
        .unwrap();
        let old = std::fs::read(&original).unwrap();
        let err = replace_original(
            &original,
            picture(6, 4),
            &SaveOptions::new(OutputFormat::Png),
            |_| Err("no trash on this volume".into()),
        )
        .unwrap_err();
        assert!(matches!(err, Error::Trash(_)), "{err:?}");
        assert_eq!(std::fs::read(&original).unwrap(), old);
        assert_eq!(names(dir.path()), ["p.png"], "no temporary file left");
        // Another file type is refused before anything is written.
        let err = replace_original(
            &original,
            picture(6, 4),
            &SaveOptions::new(OutputFormat::Jpeg),
            |_| panic!("must not trash"),
        )
        .unwrap_err();
        assert!(matches!(err, Error::Refused(_)));
        assert_eq!(names(dir.path()), ["p.png"]);
    }

    #[test]
    fn when_the_name_is_taken_after_the_trash_the_picture_is_kept_as_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("p.png");
        std::fs::write(&original, b"old").unwrap();
        // A trash that "moves" the original but something else takes the name at once.
        let err = replace_original(
            &original,
            picture(3, 3),
            &SaveOptions::new(OutputFormat::Png),
            |p: &Path| {
                std::fs::write(p, b"someone else").map_err(|e| e.to_string())?;
                Ok(())
            },
        )
        .unwrap_err();
        match err {
            Error::Stranded { kept, .. } => {
                assert_eq!(kept.file_name().unwrap(), "p edited.png");
                assert!(decode(&kept, &DecodeOptions::default()).is_ok());
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(std::fs::read(&original).unwrap(), b"someone else");
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_folder_is_an_error_and_leaves_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("p.png");
        std::fs::write(&original, b"x").unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        // Root can write anyway; then there is nothing to show.
        let probe = dir.path().join(".probe");
        if std::fs::write(&probe, b"").is_ok() {
            let _ = std::fs::remove_file(&probe);
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
            return;
        }
        let err = save_copy(
            &original,
            &picture(2, 2),
            &SaveOptions::new(OutputFormat::Png),
        )
        .unwrap_err();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        match err {
            Error::Io(e) => assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied),
            other => panic!("{other:?}"),
        }
        assert_eq!(names(dir.path()), ["p.png"]);
    }
}
