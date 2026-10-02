# vuna-image

This is the photo toolkit of vuna. It covers everything between a picture file and RGBA pixels,
in safe, pure Rust.
No GUI, no mpv, no C build scripts, no system libraries. Every function is synchronous and every
public type is `Send`; the crate never starts a thread, the app decides where the work runs.
One exception sits inside a dependency: `heif-oxide` decodes the tiles of a HEIC grid on scoped
threads of its own, one per core, so the app's thread budget does not cover a HEIC decode.


## API

| Function | What it does |
|---|---|
| `detect(prefix) -> Option<Format>`, `detect_path(path)` | Finds the format from magic bytes: JPEG, PNG, APNG, GIF, WebP, BMP, TIFF, HEIC, AVIF, JPEG XL, SVG and the RAW families (CR2, CR3, NEF, ARW, ORF, RW2, RAF, DNG). `detect_path` also uses the extension to tell a TIFF based RAW from a plain TIFF |
| `read_info(path) -> ImageInfo` | Size, EXIF orientation, date taken (with offset), make, model, lens, exposure, f-number, ISO, focal length, GPS, ICC flag, animated flag and frame count. Walks the file with seeks (JPEG, PNG, WebP, GIF, BMP, HEIF), so it reads a few KB, not the file |
| `decode(path, &DecodeOptions) -> DecodedImage` | RGBA8. Options: `max_size`, `apply_orientation` (all eight EXIF values), `to_srgb` (embedded ICC to sRGB with moxcms), `prefer_scaled`, `max_pixels` (default 200 MP, checked from the header), `cancel` |
| `decode_animation(path, &AnimationLimits) -> Animation` | GIF, APNG and animated WebP as fully composited frames with delays; limits on frame count and total bytes |
| `thumbnail(path, &ThumbSpec) -> Thumbnail`, `thumbnail_jpeg` | Upright sRGB thumbnail, contain or cover, never enlarged. Uses the EXIF thumbnail of a JPEG when it is big enough |
| `encode_jpeg(rgba, w, h, quality, background)` | JPEG for the on-disk cache; transparent pixels are laid over `background` |
| `thumb_key(path, len, mtime, width)` | Cache file name: 16 hex numerals of an XXH3 hash plus the width, e.g. `00ab...-480.jpg` |
| `embedded_preview(path, &DecodeOptions)` | JPEG preview of a camera RAW file (feature `raw-preview`) |
| `content_identifier(path)` | Live Photo identifier of a HEIC, a JPEG or a MOV, to pair a still with its movie |
| `apply_orientation(rgba, w, h, orientation)` | The eight EXIF orientations on RGBA8 pixels |

AVIF, JPEG XL, SVG and RAW (as pixels) are recognised by `detect` and give
`Error::Unsupported` from `decode`.

A few things to know about how it behaves.

* **JPEG scaling.** `zune-jpeg` 0.5.15 (the decoder inside `image`) has no DCT scaled decode in its
  public API, so a JPEG is always decoded at full size and then shrunk with
  `fast_image_resize` (Lanczos3, or bilinear with `prefer_scaled`). Opaque pictures stay at three
  bytes per pixel until they have been shrunk.
* **HEIC** (feature `heic`, on by default) comes from `heif-oxide`, which applies `irot`, `imir` and
  `clap` and converts an nclx colour space (Display P3) itself, so the pixels come back upright
  and the EXIF orientation is ignored. `ImageInfo::orientation` is the container's. A file with an
  ICC profile that no P3 or BT.2020 nclx box covers is converted here with moxcms (the nclx box
  of the primary item, or of the first grid tile, is what `heif-oxide` uses, so a profile on the
  grid and nclx on the tiles is converted once). A file with no nclx box at all has no range or
  matrix, and `heif-oxide` reads it as BT.709 limited range. Not tried on real iPhone files, see "What is
  not verified".
  * The memory is bounded before the decoder runs: the pixel budget is checked against the size in
    the HEVC parameter sets of the primary item (of every tile for a grid), not against `ispe`,
    and a HEIC is capped at 100 MP whatever `max_pixels` says. The decoder needs about 17 bytes
    per pixel at peak (12 MP: 200 MB RSS).
  * `embedded_placeholder` and `thumbnail` use the hidden `thmb` item of the file (an iPhone writes
    320x240) the way they use an EXIF thumbnail: only its bytes are read, it is wrapped in a
    small HEIF of its own, and it takes the primary item's `irot` and `imir` when it has none.
    About 5 ms against 150 ms for the 12 MP picture on 20 cores (1 s on one core).
  * Depth maps, gain maps and other auxiliary items are ignored. AVIF shares the container reader
    (`read_info` works) but the pixels of `av01` items are not decoded.
* **GIF frame counts** need one sequential pass over the whole file in `read_info` (a 13 MB GIF takes
  about 2 ms from the page cache); the other formats read a few KB.
* **Animations** are decoded completely, up to the limits. Frame delays of 10 ms or less become
  100 ms like in browsers.
* **GPS** is read for the info panel only. Never write it to an index, to MCP output or to an
  exported copy.
* **Orientation of thumbnails** and decoded pictures is applied; `DecodedImage::orientation`
  keeps what the file asked for.

## Features

| Feature | Default | What |
|---|---|---|
| `heic` | on | HEIC and HEIF stills through `heif-oxide` |
| `raw-preview` | off | RAW embedded previews through `rawler`. **LGPL-2.1**: linking it into a GPL-3.0-or-later program is allowed, but it adds about 78 crates (about 108 counting build dependencies), so it is optional. Without it `embedded_preview` returns `Error::FeatureDisabled` |

## Dependencies

Versions as locked. Licences from `cargo tree -p vuna-image -e normal --format "{p} {l}"`, also
run with `--features raw-preview`. All are compatible with GPL-3.0-or-later. No dependency has a
build script that compiles C (the dependency tree has no `cc`, `cmake`, `nasm` or `bindgen`).

| Crate | Version | Licence | Used for |
|---|---|---|---|
| `image` | 0.25.10 | MIT OR Apache-2.0 | decoders and the JPEG encoder; features `png`, `jpeg`, `gif`, `webp`, `bmp`, `tiff` |
| `zune-jpeg` (via `image`) | 0.5.15 | MIT OR Apache-2.0 OR Zlib | JPEG decoding |
| `png`, `gif`, `image-webp`, `tiff` (via `image`) | 0.18.1, 0.14.2, 0.2.4, 0.11.3 | MIT OR Apache-2.0 (`tiff` MIT) | PNG and APNG, GIF, WebP, TIFF |
| `moxcms` | 0.8.1 | BSD-3-Clause OR Apache-2.0 | ICC profile to sRGB |
| `fast_image_resize` | 6.1.0 | MIT OR Apache-2.0 | SIMD resize |
| `nom-exif` | 3.8.0 | MIT (a LICENSE file; crates.io shows no SPDX name) | EXIF values. Brings `chrono` 0.4.45, `regex` 1.13.1, `nom` 8.0.0 and 7.1.3, `bytes`, `iso6709parse`, `tracing` (all MIT or Apache-2.0 or MIT) |
| `xxhash-rust` | 0.8.18 | BSL-1.0 (Boost, GPL compatible) | cache file names |
| `heif-oxide` (feature `heic`) | 0.1.0 | MIT OR Apache-2.0 | HEIC decoding, with `rust_h265` 0.1.0 (MIT OR Apache-2.0) |
| `rawler` (feature `raw-preview`) | 0.8.0 | **LGPL-2.1** | RAW previews |
| `tempfile`, `gif`, `png` (dev) | 3.27.0, 0.14.2, 0.18.1 | MIT OR Apache-2.0 | tests |

The cache key uses XXH3, not the BLAKE3 of the original design, because `blake3`'s build script
compiles C (NEON code on aarch64, assembly on x86_64), which this crate avoids and which does not
cross-check from Linux to `aarch64-apple-darwin`.

## Tests and timings

`cargo test -p vuna-image --release` runs on a clean checkout, and most tests build their pictures in
memory (JPEGs with hand written EXIF, PNGs with a Display P3 profile, GIF and APNG with disposal
and delay, a 50 MP JPEG for the memory guard, and a truncation and bit flip loop over every
format). The files from `cargo xtask testdata-photos` (4000x3000 JPEGs for the eight
orientations, ffmpeg made animated WebP, GIF and APNG, a P3 PNG, a Live Photo style JPEG and MOV)
are used by `tests/photos.rs`, which skips with a note when they are missing.

`tests/heic.rs` builds HEIC files in memory from small HEVC streams that x265 encoded (in
`tests/data/hevc/`, a few KB each) with `tests/support/heif_builder.rs`, a writer for the layout of an
iPhone photo: grids of tiles, hidden thumbnail and depth items, `irot`, `imir`, `clap`, nclx and ICC
colour, Exif. They cover 8 and 10 bit, Display P3, rotation against the Exif tag, the budget, and
truncation and bit flip loops over the whole file. `cargo xtask testdata-photos` also writes two
12 MP files of the same layout (`iphone-12mp.heic`, `iphone-12mp-10bit.heic`); `real_heic_files_decode`
decodes them, and any `.heic` copied into `testdata/photos/` (the folder is untracked), and when a
`.mov` with the same name sits next to it checks that both carry the same Live Photo identifier.
One 64x64 HEIC from the `heif-oxide` test data is committed in `tests/data/`. `cargo run --release
-p vuna-image --example pictime -- file.heic` times `read_info`, `decode` and the thumbnail routes.

These timings come from `cargo run --release -p vuna-image --example bench`, on a synthetic JPEG
with noise, on a 20 core desktop with one thread. Camera files are 2 to 3 times slower.

| | 12 MP | 50 MP |
|---|---|---|
| `decode`, full size | 64 ms | 276 ms |
| `decode`, fit 1920 | 51 ms | 200 ms |
| `thumbnail` 480 | 44 ms | 199 ms |

## What is not verified

The following was not run against real files.

* HEIC from real iPhones and Android phones (HDR gain maps, iOS 18 `tmap` items, Display P3 as ICC
  only, Live Photo stills, burst and portrait files). What ran are files built here from x265
  streams in the iPhone layout (up to 12 MP, 8 and 10 bit), a 64x64 flat HEIC from the
  `heif-oxide` tests and hand built containers. The HEIF container was written by the same
  author as the reader, so a shared misreading of the specification would not show.
* HEIC on macOS and Windows (the code is the same Rust path, but it was only built and run on
  Linux).
* The Apple MakerNote content identifier of a real HEIC or JPEG. The parser follows ExifTool's
  documented layout and is tested against hand built data. The MOV side was checked against a
  movie written by ffmpeg (`com.apple.quicktime.content.identifier`), not an iPhone movie.
* `raw-preview` compiles on Linux, Windows (gnu) and macOS targets, but no RAW file was
  available to run it.
* Windows and macOS were only cross-checked with `cargo check`.
