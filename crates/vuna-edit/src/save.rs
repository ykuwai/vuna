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
mod tests;
