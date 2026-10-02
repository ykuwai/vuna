//! Encoding an edited picture and writing it as a new file.

use std::io::Read;
use std::path::{Path, PathBuf};

use image::{ExtendedColorType, ImageEncoder};
use vuna_image::Format;

use crate::atomic::{write_edited_copy, write_new_file_atomic};
use crate::error::{Error, Result};
use crate::exif;
use crate::pixels::RgbaImage;

/// The first bytes of a source file searched for its EXIF segment.
const EXIF_SCAN_LEN: u64 = 256 * 1024;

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
    /// PNG, a WebP a WebP, and everything else (HEIC, RAW, JPEG XL, BMP, TIFF) becomes a JPEG.
    pub fn for_source(source: Format) -> Self {
        match source {
            Format::Png | Format::Apng => OutputFormat::Png,
            Format::WebP => OutputFormat::WebP,
            _ => OutputFormat::Jpeg,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MetadataPolicy {
    /// Carry the EXIF over (JPEG to JPEG only, see [`crate::exif`]) with the Orientation set to
    /// 1, because the pixels are saved upright.
    #[default]
    KeepExif,
    /// Write no metadata.
    Strip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveOptions {
    pub format: OutputFormat,
    /// 1 to 100, JPEG only. The design default is 95.
    pub quality: u8,
    pub metadata: MetadataPolicy,
}

impl SaveOptions {
    pub fn new(format: OutputFormat) -> Self {
        Self {
            format,
            quality: 95,
            metadata: MetadataPolicy::KeepExif,
        }
    }
}

/// Encodes `image`. `exif_tiff` is the TIFF block of the original's EXIF (see
/// [`read_source_exif`]); it is used for JPEG output only and only with
/// [`MetadataPolicy::KeepExif`]. A block that cannot be patched is dropped, never written as is.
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
            let segment = match (options.metadata, exif_tiff) {
                (MetadataPolicy::KeepExif, Some(tiff)) => {
                    let mut tiff = tiff.to_vec();
                    exif::patch_for_edited_pixels(&mut tiff, image.width, image.height)
                        .then(|| exif::app1_segment(&tiff))
                        .flatten()
                }
                _ => None,
            };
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

/// The EXIF TIFF block of a JPEG file on disk (reads at most the first 256 KiB), or `None` for
/// other formats and files without EXIF.
pub fn read_source_exif(path: &Path) -> Option<Vec<u8>> {
    let mut head = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(EXIF_SCAN_LEN)
        .read_to_end(&mut head)
        .ok()?;
    exif::jpeg_exif_tiff(&head).map(<[u8]>::to_vec)
}

/// Saves `image` as a new file next to `original`, named `<stem>-edited.<ext>` (then
/// `-edited-2`, and so on), and returns its path. The original and every existing file are left
/// alone. EXIF is taken from `original` when the policy asks for it.
pub fn save_copy(original: &Path, image: &RgbaImage, options: &SaveOptions) -> Result<PathBuf> {
    let dir = original
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stem = original
        .file_stem()
        .ok_or_else(|| Error::Encode("the original has no file name".into()))?
        .to_string_lossy();
    let exif = (options.metadata == MetadataPolicy::KeepExif
        && options.format == OutputFormat::Jpeg)
        .then(|| read_source_exif(original))
        .flatten();
    let bytes = encode(image, options, exif.as_deref())?;
    Ok(write_edited_copy(
        dir,
        &stem,
        options.format.extension(),
        &bytes,
    )?)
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
        .filter(|_| {
            options.metadata == MetadataPolicy::KeepExif && options.format == OutputFormat::Jpeg
        })
        .and_then(read_source_exif);
    let bytes = encode(image, options, exif.as_deref())?;
    Ok(write_new_file_atomic(dest, &bytes)?)
}

/// Phase E2, not implemented. The flow will be: write the new file under a temporary name next
/// to the original, decode it again to check it, send the original to the OS trash (the app's
/// `TrashCan`, because the rules for removable volumes live there, D-082), then rename the new
/// file to the original's name. If any step fails the original stays where it is. This crate
/// never trashes or deletes anything itself.
pub fn replace_original(
    _original: &Path,
    _image: &RgbaImage,
    _options: &SaveOptions,
) -> Result<PathBuf> {
    Err(Error::NotImplemented("replace_original (phase E2)"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exif::tests::sample_tiff;
    use vuna_image::{DecodeOptions, decode, decode_bytes, read_info};

    fn picture(w: u32, h: u32) -> RgbaImage {
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[(x * 255 / w) as u8, (y * 255 / h) as u8, 90, 255]);
            }
        }
        RgbaImage::new(w, h, rgba).unwrap()
    }

    #[test]
    fn format_for_source() {
        assert_eq!(OutputFormat::for_source(Format::Jpeg), OutputFormat::Jpeg);
        assert_eq!(OutputFormat::for_source(Format::Png), OutputFormat::Png);
        assert_eq!(OutputFormat::for_source(Format::WebP), OutputFormat::WebP);
        assert_eq!(OutputFormat::for_source(Format::Heic), OutputFormat::Jpeg);
        assert_eq!(OutputFormat::for_source(Format::Tiff), OutputFormat::Jpeg);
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
        assert_eq!(a.file_name().unwrap(), "IMG_1234-edited.jpg");
        assert_eq!(b.file_name().unwrap(), "IMG_1234-edited-2.jpg");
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
        assert_eq!(p.file_name().unwrap(), "IMG_1234-edited.png");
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

    #[test]
    fn replace_original_is_a_stub() {
        let img = picture(2, 2);
        assert!(matches!(
            replace_original(
                Path::new("x.jpg"),
                &img,
                &SaveOptions::new(OutputFormat::Jpeg)
            ),
            Err(Error::NotImplemented(_))
        ));
    }
}
