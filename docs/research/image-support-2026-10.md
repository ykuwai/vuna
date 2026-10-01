# Research: photo (image) support next to video (2026-10-02)

Goal: vuna shows photos as well as videos. The requirements already list the viewer (I1 to I9 in
`docs/ja/requirements.md`): one large photo with a filmstrip, smooth `Left` and `Right`, wheel and
pinch zoom, drag to pan, a crossfade or slide between photos, sorting by date taken, an info panel
(date, camera, resolution), copy to clipboard, and formats JPEG, PNG, WebP, GIF, screenshots,
iPhone HEIC and, if feasible, camera RAW. This note answers which engine shows the photo, which
Rust code makes thumbnails and reads metadata, what that costs, and what has to be tried on real
files. No application code was changed.

Tags: **[V]** verified (at the linked source, in a crate's source on disk, by our own run on this
machine, or by a file we generated), **[I]** inference or reported behaviour we could not check
here.

Where the measurements come from. This machine is Ubuntu 24.04 with an Intel Core Ultra 7 265KF (20
cores, performance and efficiency cores mixed), libmpv 0.37.0 on ffmpeg 6.1.1, rustc 1.98.1.
Everything ran headless. Nothing touched a display, a GPU or the user's own photos. The mpv runs
drive the system `libmpv.so.2` through `ctypes` with `vo=null` (decode only) or `vo=libmpv` with
the **software** render API at a 1920x1080 target (no OpenGL). The Rust runs are release builds in
a scratch crate outside the repo, `nice -n 19`. The test files are synthetic (a smooth colour
field plus texture plus noise, JPEG q90 4:2:0, 1.8 MB for 12 MP where a phone JPEG is 3 to 5 MB),
plus 8 real RAW files from raw.pixls.us (CC0) and 5 HEIF conformance files from Nokia's
`heif_conformance` repository. Numbers from the noisy synthetic pictures are right for relative
comparisons and wrong for absolute file sizes.

## Summary

- **Recommendation.** Use mpv for the large, zoomable photo view, and use Rust for everything
  around it. mpv decodes JPEG, PNG, GIF, APNG, BMP, TIFF, static WebP, AVIF, JPEG XL and SVG
  with the Ubuntu 24.04 libmpv on this machine, shows a 12 MP photo in about 50 ms and a 50 MP photo in
  about 150 ms [V, software path], and re-renders a zoom or pan from the decoded frame in 2 to 25 ms
  without decoding again [V, software path]. It cannot show HEIC from an iPhone (tiled HEIF is not
  merged in any stable mpv), RAW, or animated WebP on older ffmpeg, so Rust decodes those and hands
  mpv raw RGBA, which mpv accepted in 60 to 65 ms for 12 MP [V]. Thumbnails, metadata and
  orientation are done in Rust, never through mpv.
- **The two caveats that decide the design.** First, the GPU path was not tried. Every mpv number above is from the software render API; the OpenGL path (what vuna really
  uses) was not run here, so texture upload time, the GPU texture size limit and colour handling are
  [I] until a spike runs on a window. Second, the crossfade and slide between photos (I2) cannot be
  done by mpv, which holds one image. It needs the previous frame kept as a second texture
  and animated on the Slint side [I]. If that spike disappoints, the fallback is a Slint `Image`
  fed from Rust, which is described in 1.6.
- **Thumbnails.** About 18 ms per 12 MP JPEG per core with a DCT-scaled decode (1/4) plus a
  Lanczos resize to 480 px, so 56 per second per core and about 700 per second on 16 threads [V,
  synthetic]. A full decode plus resize is 35 to 38 ms, 28 per second per core. The EXIF thumbnail
  costs 0.07 ms but is typically 160x120 [I], so it is a placeholder only. RAW previews come from
  the embedded JPEG in 7 to 100 ms per file on 7 of 8 real files [V].
- **Crates to add** (all permissive except `rawler`): `nom-exif` 3.8.0 (MIT), `fast_image_resize`
  6.1.0 (MIT or Apache-2.0), `heif-oxide` 0.1.0 (MIT or Apache-2.0, pure Rust HEIC), `rawler` 0.8.0
  (LGPL-2.1, RAW previews and metadata), `jxl-oxide` 0.12.6 (MIT or Apache-2.0), and the `image` crate
  already in the lock. `libheif-rs` is kept as an optional, dynamically linked alternative, not the
  default, because of its build requirements and its 61 security advisories in 2026 [V].
- **Do not use** `heic` (the other pure-Rust HEIC crate, AGPL-3.0-only or paid), `rexiv2` (GPL, C
  library), `turbojpeg` (needs a C build with cmake and nasm that this machine lacks), or
  `avif-decode` as a default (its AV1 decoder needs nasm on x86_64; the build failed here without it).
- **HEIC and patents.** vuna already depends on an HEVC decoder through libmpv, so HEIC adds no new
  kind of exposure, but the patent position of HEVC is a real question for anyone who ships software
  that decodes it. Section 6 states what is on record and leaves the decision to the owner.
- **Orientation.** mpv 0.37 applies EXIF orientation for 1, 3, 6 and 8, and gets the four mirrored
  values (2, 4, 5, 7) wrong, because it keeps only the rotation angle of the display matrix [V,
  values read back]. The source of v0.41.0 and master reads the flip from the matrix as well
  (`mp_image.c`, `params.vflip`), v0.40.0 does not [V, source, not run]. The app should read
  orientation itself and tell mpv `video-rotate=no`, which works on every version.
- **A crash to know about now.** libmpv 0.37.0's **software** render API aborts the whole
  process (`mp_image_crop` assertion) on the first frame of any image or video rotated by 90 or 270
  degrees (orientation 5 to 8, a phone video's display matrix) unless `video-rotate=no` is set [V]. vuna's seek-bar `Thumbnailer` uses that API and does not set
  `video-rotate=no`, so a phone video with a rotation flag may abort the app on Ubuntu 24.04 [I for
  vuna, not run]. The same capability flag is still in v0.41.0 and master [V, source].
- **Effort.** Thumbnails and metadata for JPEG, PNG, WebP, GIF, BMP, TIFF about 4 days. The mpv photo
  view with preload, zoom and orientation about 5 days plus a GPU spike of 2 days. HEIC about 3
  days, RAW previews about 3 days, JPEG XL about 1 day. A Mac and a Windows PC are needed for the
  parts in section 7.4.

## 1. mpv as the image viewer engine

### 1.1 What mpv does with a still image

| Option | What the manual says (master) | What we saw |
|---|---|---|
| `--image-display-duration=<seconds\|inf>` | "If the current file is an image, play the image for the given amount of seconds (default: 5). `inf` means the file is kept open forever." "Unlike `--keep-open`, the player is not paused." "It should not use any resources during 'playback'." Images are files with "only 1 video frame and no audio" [V]. From v0.41.0 the duration is `--speed` aware | We set `inf` plus `keep-open=yes` in every run; the player never ended a file by itself [V] |
| `--keep-open=<yes\|no\|always>` | Do not terminate at the end; "pause the player" [V]. vuna sets `keep-open=yes` already (`player.rs`) | Not needed for photos when the duration is `inf`, harmless |
| `--loop-file=<N\|inf\|no>` | With one file, loop "performs a seek on loop, instead of reloading the file" [V] | Not used for photos. Animated GIF and APNG have to loop, so set `loop-file=inf` for those only |
| `--video-zoom=<value>` | log2 scale, "`--video-zoom=0` is unscaled, `1` is twice the size" [V] | A change is picked up and re-rendered (1.3) |
| `--video-pan-x` / `-y` | Fractions "of the size of the scaled video" [V] | Same |
| `--video-align-x` / `-y` | When bigger than the window, `-1` shows the left or top edge, `1` the right or bottom [V] | Same |
| `--video-unscaled=<no\|yes\|downscale-big>` | "Disable scaling of the video"; `downscale-big` fits only when the window is smaller [V] | Gives the 100% view in one property |
| `--video-rotate=<0-359\|no>` | "If `no` is given, the video is never rotated, even if the file has rotation metadata. (The rotation value is added to the rotation metadata, which means the value `0` would rotate the video according to the rotation metadata.)" [V] There is no separate `--auto-rotate` option; a search of `options.rst` finds none | See 3.1 |
| `--scale`, `--cscale`, `--dscale` | mpv's built-in `high-quality` profile sets `scale=ewa_lanczossharp`, `scale-antiring=0.6` (`etc/builtin.conf`, master) [V]. vuna sets `profile=high-quality` already (`player.rs`) | Not testable without the GPU renderer. The software API uses swscale, not these filters |
| `--icc-profile-auto`, `MPV_RENDER_PARAM_ICC_PROFILE` | "Applications using libmpv with the render API need to provide the ICC profile via `MPV_RENDER_PARAM_ICC_PROFILE`" [V] | See 3.2 |
| `--prefetch-playlist` | "merely opens the URL of the next playlist entry as soon as the current URL is fully read" [V] | No measurable gain for images (1.2) |

### 1.2 Measured, mpv 0.37.0 (software render API, 1920x1080 target, `hwdec=no`)

Cold start of a process, `loadfile` to the first frame (`PLAYBACK_RESTART`), `vo=null`:

| 12 MP file | First frame |
|---|---|
| JPEG (4:2:0, EXIF orientation 6) | 79 ms cold, 35 to 50 ms warm |
| TIFF uncompressed RGB | 41 ms |
| AVIF (8 bit, dav1d) | 31 ms |
| BMP | 73 ms |
| WebP lossy | 173 ms |
| PNG (20 MB, noisy) | 284 ms |
| JPEG XL (libjxl) | 236 ms |
| Animated GIF 320x240, 6 frames / APNG | 6 ms / 8 ms |
| HDR10 AVIF (10 bit, BT.2020, PQ), 2000x1500 | 63 ms. mpv reports `yuv420p10`, `bt.2020`, `pq` [V] |
| 16 bit PNG, 2000x1500 | 130 ms. mpv reports `rgb48` [V] |

Big pictures with `vo=libmpv` software rendering (loadfile to a rendered frame, then a first
render, process resident memory including Python, about 25 MB):

| Size | Frame ready | First render | Peak RSS |
|---|---|---|---|
| 12 MP JPEG | 51 to 54 ms | 27 to 34 ms | 141 to 175 MB |
| 50 MP JPEG (8160x6120) | 151 ms | 57 ms | 257 MB |
| 100 MP JPEG (11520x8640) | 301 ms | 72 ms | 382 MB |

Switching to the next photo (`loadfile replace` or `playlist-next`, three photos in a row, the
first switch in each row discarded because it only redraws the previous frame):

- 12 MP: **46 to 60 ms** for every variant.
- 50 MP: **130 to 172 ms**.
- `--prefetch-playlist=yes` made at most a 10 to 20 ms difference, inside the noise. That fits the
  manual: it only opens the next URL, it does not decode. `--vd-lavc-threads=1` changed nothing.
- These include a software YUV to RGB conversion. GPU texture upload and the first GPU frame were
  not measured [I].

So mpv cannot warm up the next photo. For a smooth `Right` key the app shows the already-decoded
Rust preview (1.5) at once and lets mpv take over about 50 to 150 ms later.

### 1.3 The render API path and zoom

- [V] A still image renders through `vo=libmpv` like a video frame: after `loadfile`,
  `mpv_render_context_update` returns the frame flag and `mpv_render_context_render` fills the
  buffer. vuna's FBO path uses the same `vo=libmpv`, with the OpenGL backend instead of the
  software one [I for GL, not run].
- [V] Changing `video-zoom`, `video-pan-x`, `video-align-x` and `video-unscaled` re-rendered the held
  frame in **2 to 25 ms** (12 MP, software) with no new decode (resident memory stayed flat), and
  setting the zoom back to 0 reproduced the original pixels exactly. The visual effect of each single
  property was not proven one by one. Our harness waited 10 ms after a property change, and for
  `video-zoom=1` and `video-rotate=180` the hash was still the old one, so a change can show one
  render late. The app has to ask for a redraw after each property write.
- [I] On the GL backend a zoom or pan re-draws from the textures already on the GPU, so it should be
  cheaper than in software. That is the point of using mpv, and it is the first thing the GPU spike
  must confirm at 12, 50 and 100 MP.

### 1.4 What each libmpv we ship can decode

| libmpv source | mpv / ffmpeg | JPEG PNG GIF BMP TIFF | WebP | Animated WebP | AVIF | HEIC | JPEG XL | SVG |
|---|---|---|---|---|---|---|---|---|
| Ubuntu 24.04 (this machine) | 0.37.0 / 6.1.1 | yes [V] | yes [V] | **no**: loads, no frame [V] | yes, dav1d [V] | **no** for our x265 file and for the grid file (error -17); plays a plain 1280x720 conformance file [V] | yes, libjxl [V] | yes, librsvg, rasterised once at its own size, so zoom blurs [V] |
| Ubuntu 25.04 and 25.10 | 0.40.0 / 7.1.1 | [I] | [I] | no (needs 9.0) | [I] | single image only [I] | [I] | [I] |
| Ubuntu 26.04 | 0.41.0 / 8.0.1 | [I] | [I] | no | [I] | single image only [I] | [I] | [I] |
| Debian 13 (trixie) | 0.40.0 / 7.1.5 | [I] | [I] | no | [I] | single image only [I] | [I] | [I] |
| Debian testing | 0.41.0 / 9.0.2 | [I] | [I] | yes | [I] | single image only | [I] | [I] |
| Homebrew | mpv 0.41.0, ffmpeg 9.0.2 | [I] | [I] | yes [I] | yes, dav1d and svt-av1 [V] | single image only | **no**: ffmpeg depends on `dav1d`, `svt-av1`, `x265` and others but not `jpeg-xl`, `webp`, `aom` or `librsvg` [V] | no |
| Windows, `cargo xtask fetch-libmpv` | shinchiro daily build, ffmpeg from git master [V, `ffmpeg.cmake`] | [I] | libwebp [V] | yes (master) [I] | libaom, svt-av1, dav1d [V] | grid merge in master, see below | `--enable-libjxl` [V] | no `librsvg` in the configure list [V] |

Version sources. The Debian and Ubuntu versions come from `sources.debian.org` and the Launchpad API
on 2026-10-02; the Homebrew ones from `formulae.brew.sh`. `xtask/src/libmpv.rs` takes the latest
release of `shinchiro/mpv-winbuild-cmake` (daily builds, newest tag 20261001) [V].

The facts behind the HEIC column.

- [V] FFmpeg's `Changelog` lists "Support for HEIF/AVIF still images and tiled still images" under
  7.0. That means libavformat exports the tiles and the grid, not that a player assembles them. The
  entry "ffmpeg CLI tiled HEIF support" is under 8.1. Before 8.1 the `ffmpeg` tool picks one tile; a
  test by another project found 1280x720 on 7.1.5 where 8.1.3 gives 2560x1440 for the same 4 tile
  file <https://github.com/block/buzz/pull/7808>.
- [V] mpv issue #13585 ("mpv can't properly parse tile HEIF still images", open since 2024-02-27)
  was closed by PR #17738 "video: merge the tiles of grid heif and avif images", merged on
  **2026-05-13**. The newest release is v0.41.0 (2025-12-21), so **no stable mpv contains it**. The
  PR needs libavformat 61.1.100 or later, and its author notes that `--hwdec=vaapi` breaks grid
  images.
- [V] iPhone photos are grids of 512x512 HEVC tiles plus thumbnails, a depth map and an HDR gain
  map, so on every stable mpv a 4032x3024 iPhone photo is shown as a single tile or as several
  tracks.
- [V] Our own HEIC runs. 6.1.1 cannot open the 12 MP x265 file ("moov atom not found", mpv error
  -17). The Nokia grid file C007 fails the same way. C001 (a plain 1280x720 HEVC item) plays.

mpv 0.41.0's libmpv fixes nothing here, so **HEIC must not depend on libmpv** on any platform, even
though the Windows build will pick the merge up first.

### 1.5 Problems to design around

- **No RAW.** On 8 real RAW files mpv shows nothing for CR2, ARW and DNG (opened as TIFF, no
  frame), shows a 160x120 1 bit image for the D850 NEF, and fails with "unknown format" for ORF,
  RAF, RW2 and CR3 [V].
- **Mirrored orientation.** Wrong on 0.37 and 0.40, handled in 0.41.0 and master. See 3.1.
- **The software renderer aborts on rotated frames.** libmpv 0.37.0, software render API,
  assertion `x1 <= img->w && y1 <= img->h` in `mp_image_crop` (`video/mp_image.c`), on the first
  frame of a file whose rotation metadata is 90 or 270 degrees (a JPEG with orientation 6, an MP4
  with a display matrix made by `ffmpeg -display_rotation 90`). A later `video-rotate=180` on an
  unrotated file rendered without aborting [V]. The cause is visible in the source: `vo_libmpv.c`
  announces `VO_CAP_ROTATE90` for every backend, and `libmpv_sw.c` has no rotation code [V]. With
  `video-rotate=no` the same files render [V]. `v0.41.0` and master still announce the flag, so
  it very likely still happens [I, source only]. A search found a fork's release note that
  mentions a fix, not an upstream one. Two consequences. A photo viewer on the OpenGL backend is
  not affected [I]. Any use of the software API for photos (thumbnails) must set `video-rotate=no`
  and rotate in Rust, and the existing video `Thumbnailer` needs the same check (open question 1).
- **Huge pictures.** mpv uploads the whole picture as GPU textures. A texture above the GPU limit
  (16384 on most desktop GPUs [I]) fails, and the old issue #4264 "Unable to view large images on
  OpenGL video output" is still open [V]. A 100 MP photo (11520x8640) fits, a stitched panorama of
  30000 px does not. The app owns the GL context, so it can read `GL_MAX_TEXTURE_SIZE` and have Rust
  downscale anything larger before handing it over [I]. There is no tiling in mpv.
- **No crossfade.** mpv holds one picture. For I2 the app keeps the previous frame and animates two
  textures on the Slint side (see 1.6).
- **Colour.** See 3.2.
- **Animated WebP** only works with ffmpeg 9.0 (`Changelog`: "Animated WebP decoder" and "demuxer"
  under 9.0 [V]). Everywhere else Rust has to decode it (`image-webp` does animation [V]) or the
  file shows as a still frame or nothing.

### 1.6 How Rust-decoded pictures get to mpv, and the fallback

- [V] The hand-off works on mpv 0.37: write RGBA to a file and
  `loadfile <file> replace demuxer=rawvideo,demuxer-rawvideo-w=4000,demuxer-rawvideo-h=3000,demuxer-rawvideo-mp-format=rgba`
  reached a rendered frame in **60 to 65 ms** for a 48 MB frame (page cache warm). Other hand-offs in
  the same harness: uncompressed TIFF RGBA 91 ms, BMP 125 ms, PAM 563 ms (ffmpeg's PAM decoder is
  slow, avoid it), the original JPEG 71 ms. In mpv 0.38 and later `loadfile` takes an `index`
  argument before the options, so use the named-argument form that `player.rs` already uses.
- [I] The raw file can live in the cache directory or a tmpfs; `fd://` may avoid the file entirely.
  The app deletes its own temporary files.
- **Fallback if the GPU spike fails** (zoom too slow, transitions impossible). Decode in Rust, keep
  the decoded RGBA of the current and the two neighbouring photos, resample for the viewport with
  `fast_image_resize` (Lanczos3 to 1920 wide takes about 20 ms for 12 MP [V], and a crop box makes
  zoom a crop plus a resize), and show it as a Slint `Image` with a cheap GPU filter while the
  gesture runs and a sharp resample when it stops. That gives instant `Left` and `Right` and easy
  crossfades, at the price of re-implementing zoom, ICC and HDR handling.

### 1.7 Verdict on mpv for the zoomable view

**Yes, with Rust as the front end.** The reasons: one renderer for video and photo as the owner asked
(`requirements.md`, 写真), high quality scaling for free, decode that is fast enough (50 ms at 12 MP, 150
ms at 50 MP), no redecode on zoom, 16 bit and HDR10 pass through [V], GIF and APNG for free. The
conditions: Rust does thumbnails, metadata, orientation and the formats mpv cannot read; the
GPU spike confirms zoom, upload time and texture limits; and a Rust preview covers the switch
latency.

## 2. Rust-side decoding

### 2.1 Crates compared

Versions and licences from crates.io on 2026-10-02.

| Crate | Version | Licence | Role | Verdict |
|---|---|---|---|---|
| `image` | 0.25.10 (in the lock) | MIT or Apache-2.0 | Container for decoders, `thumbnail`, `apply_orientation`, `ImageDecoder::orientation()`, `icc_profile()`, `exif_metadata()` [V, source] | **Use**, with the formats we want enabled. `avif` in its default features is the **encoder** (`ravif`); decoding AVIF needs `avif-native` (C dav1d) [V, `Cargo.toml`] |
| `zune-jpeg` | 0.5.15 (in the lock) | MIT or Apache-2.0 or Zlib | `image`'s JPEG decoder. Safe except SIMD, AVX2 and SSE paths | **Use**. 12 MP in 30.9 ms. No DCT scaling in its public API [I, README lists none] |
| `jpeg-decoder` | 0.3.2 | MIT or Apache-2.0 | `Decoder::scale()` does DCT scaling | Works (27 ms full, 15.7 ms at 1/8) but its README says "in maintenance mode" [V]. Use only if nothing else gives scaling |
| `libjpeg-turbo-rs` | 0.8.0 | MIT or Apache-2.0 | Pure-Rust libjpeg-turbo port, all 16 scale factors, EXIF and ICC, `extract_embedded_jpeg` | 28.7 ms full, 13.2 ms at 1/8 [V]. Created 2026-03-29, "makes **no memory-safety guarantee**" until its audit closes [V]. Promising, not yet default |
| `turbojpeg` | 1.5.1 | MIT or Unlicense | C libjpeg-turbo binding, scaling | Needs cmake and nasm or a system `libturbojpeg`; neither was installed here [V]. Skip |
| `fast_image_resize` | 6.1.0 | MIT or Apache-2.0 | SIMD resize (Box, Bilinear, CatmullRom, Lanczos3) | **Use** (2.2) |
| `kamadak-exif` | 0.6.1 | BSD-2-Clause | EXIF from JPEG, PNG, WebP, HEIF, TIFF | Fine, but it reads the **whole file** of a TIFF-like RAW (8 to 13 ms) and fails on CR3, RAF, ORF, RW2 [V] |
| `nom-exif` | 3.8.0 | MIT (a `LICENSE` file; crates.io shows "non-standard") [V] | EXIF from JPEG, PNG, WebP, HEIC, AVIF, TIFF, CR3, RAF, IIQ, DNG, and MP4 or MOV tags | **Use** (2.5). Read orientation, date, camera correctly on JPEG, PNG, WebP, AVIF, HEIC, CR3, RAF, DNG; returned nothing for CR2, ARW, NEF, ORF, RW2 [V] |
| `rexiv2` | 0.10.0 | GPL-3.0-or-later | gexiv2 and Exiv2 binding | Needs GLib and Exiv2 on every OS. Skip |
| `libheif-rs` | 3.0.0 with `libheif-sys` 5.3.1 (libheif 1.23.1) | MIT binding; libheif is LGPL-3.0-or-later | Safe libheif wrapper | See 2.3 |
| `heif-oxide` | 0.1.0 (2026-07-27) | MIT or Apache-2.0 | Pure-Rust HEIC: container plus `rust_h265` | **Candidate default** (2.3) |
| `heic` | 0.1.6 | **AGPL-3.0-only** or a paid commercial licence | Pure-Rust HEIC, SIMD, about 180 ms for 12 MP with parallel tiles per its README | Skip without a decision from the owner (section 6) |
| `heic-rs`, `gamut-heic`, `oxideav-heif` | 0.1.1, 0.2.2, 0.0.5 | MIT or Apache-2.0, MIT | More pure-Rust HEIC | Weeks old or hooks without a decoder. Not evaluated |
| `jxl-oxide` | 0.12.6 | MIT or Apache-2.0 | Pure-Rust JPEG XL decoder | **Use** (2.4) |
| `zune-jpegxl` | 0.5.2 | MIT or Apache-2.0 or Zlib | JPEG XL **encoder** only (its crates.io description) | Not a decoding option |
| `libavif` | 0.14.0 (2024-07) | BSD-2-Clause | Binding to the C libavif, which needs libavif and dav1d or aom installed | Skip, a C dependency on every OS |
| `zune-image` | 0.5.0 | MIT or Apache-2.0 or Zlib | The `zune-*` codecs behind one API | No need next to `image` |
| `gdk-pixbuf` | 0.22.0 | MIT | GTK's loader binding | GTK stack, Linux only. Skip |
| `jxl` (`jxl-rs`) | 0.7.4 | BSD-3-Clause | The JPEG XL project's own Rust decoder, "used in Google Chrome and Mozilla Firefox" per its README | Strong alternative to `jxl-oxide`. Not benchmarked |
| `image-webp` | 0.2.4 (in the lock) | MIT or Apache-2.0 | WebP: lossy, lossless, alpha, **animation**, ICC and EXIF; 70 to 100% of libwebp's decode speed per its README [V]. Encoder is lossless only | **Use** |
| `gif` | 0.14.2 (in the lock) | MIT or Apache-2.0 | GIF with frames | **Use** |
| `png` | 0.18.1 (in the lock and a direct dependency) | MIT or Apache-2.0 | PNG and APNG | **Use** |
| `tiff` | 0.11.3 (in the lock) | MIT | TIFF, BigTIFF, 8 to 64 bit, CMYK, LZW, Deflate, JPEG, ZSTD | **Use** |
| `moxcms` | 0.8.1 in the lock, 0.9.1 latest | BSD-3-Clause or Apache-2.0 | ICC colour conversion | **Use** (3.2) |
| `resvg` | 0.48.1 (in the lock via Slint) | Apache-2.0 or MIT | SVG rasteriser | Already in the build, see 5 |
| `rawler` | 0.8.0 (2026-08-30) | **LGPL-2.1** | RAW decoder, metadata, preview and thumbnail extraction | **Use for previews** (2.5) |
| `rawloader` | 0.37.2 | LGPL-2.1 | Older RAW decoder (rawler's base) | Skip, rawler supersedes it |
| `quickraw` | 0.1.6 (2023) | LGPL-2.1 | Pure-Rust RAW | Unmaintained. Skip |
| `libraw-rs`, `rsraw` | 0.0.4 (2021), 0.1.1 | MIT or Apache-2.0, MIT | LibRaw bindings | Need LibRaw (LGPL-2.1 or CDDL) at build and run time. Skip |
| `dng` | 1.6.0 | AGPL-3.0 | DNG reader and writer | Skip (licence) |
| `glycin` | 4.0.0 | MPL-2.0 or LGPL-2.1-or-later | GNOME's sandboxed image loaders | Linux only, needs bubblewrap and loader processes. Skip |

### 2.2 JPEG decode and scaling, resize, measured

One thread, 12 MP (4000x3000, 4:2:0, q90, 1.8 MB), median of 10 to 15 runs after a warm-up.

| Step | Time |
|---|---|
| `zune-jpeg` full decode to RGB8 | 30.9 ms |
| `jpeg-decoder` full decode | 27.3 ms |
| `image::load_from_memory` | 30.2 ms |
| `libjpeg-turbo-rs` full | 28.7 ms |
| PIL (C libjpeg-turbo), full, Python overhead included | 38.1 ms |
| DCT scale 1/2, `jpeg-decoder` / `libjpeg-turbo-rs` | 21.1 / 21.4 ms |
| DCT scale 1/4 | 16.7 / 17.6 ms (PIL draft 13.0) |
| DCT scale 1/8 (500x375) | 15.7 / 13.2 ms (PIL draft 11.2) |
| Progressive JPEG, `image` | 77 ms (the baseline file takes 25 ms) |
| `fast_image_resize` 4000x3000 to 480 wide: Box / Bilinear / CatmullRom / Lanczos3 | 12.8 / 13.3 / 14.1 / 15.8 ms (each includes a 36 MB copy of the input) |
| `fast_image_resize` Lanczos3 to 1920 wide | 20.2 ms |
| `image` `thumbnail` (Triangle) / `resize` Lanczos3 to 480x360 | 17.0 / 71.4 ms |

Reading. DCT scaling saves about half the time, not 8 times, because the entropy decode of the
whole file dominates. Rust is as fast as the C library on this file. `fast_image_resize` is 4 to 5
times faster than the `image` crate's Lanczos3. 12 MP at 10 bit or 4:4:4 would change the ratios.

Memory for a full decode. 50 MP (8160x6120): 144 ms, a 142 MB RGB buffer, 155 MB peak resident.
100 MP (11520x8640): 268 ms, 284 MB, 304 MB peak. A DCT 1/8 decode of the 100 MP file takes 129 ms.
RGBA costs a third more than RGB (400 MB against 300 MB at 100 MP).

Other formats through `image` (12 MP, same machine): PNG 45 ms, WebP lossy 142 ms, uncompressed TIFF
22 ms, BMP 20 ms, an animated GIF of six 320x240 frames 0.3 ms [V].

### 2.3 HEIC

Which route, and what each costs.

| Route | Build and run needs | Licence consequences | Measured | Risks |
|---|---|---|---|---|
| `heif-oxide` 0.1.0 | None. Pure Rust, no `unsafe` (its README), `rust_h265` underneath | MIT or Apache-2.0 | 12 MP single-item file (x265 through libheif): **676 ms**, 153 MB resident. Grid file C007 (2560x1440): correct size, 91 MB. libheif 1.23.4 took 662 ms for the 12 MP file here [V] | One release, two months old. Its README: 44 of 63 Nokia conformance files decode, "roughly 5 times slower than FFmpeg's" HEVC decoder, ICC "reported but not applied", PQ and HLG not tone mapped, alpha only when 4:2:0, no overlays, no image sequences. It converts Display P3 to sRGB itself and applies `irot`, `imir`, `clap` [V] |
| `libheif-rs` 3.0.0 | Linux needs a system libheif at 1.17 or later (found by `pkg-config`; this machine has 1.17.6 without the `-dev` package); `embedded-libheif` builds libheif 1.23 with cmake **without its codecs**, so libde265 and aom still have to be installed ("Static linked version of libheif doesn't have statically linked its dependencies"). Windows needs vcpkg. macOS needs Homebrew | libheif is LGPL-3.0-or-later (Homebrew metadata), libde265 LGPL-3.0, x265 GPL-2.0. Dynamic linking is the clean route (6.1) | 662 ms through the C library for the 12 MP file. Grid files decode [V] | libheif's README (September 2026) says it is maintained by one developer, and that "61 security advisories" were published in 2026 up to September, nine releases mostly for security fixes [V]. A viewer that opens arbitrary files inherits that stream of fixes, and we would depend on each distribution to ship them |
| OS decoders | macOS ImageIO `CGImageSource` (`objc2-image-io` 0.3.2) reads HEIC, and RAW through Apple's engine, natively [I]. Windows WIC needs the **HEIF Image Extension** and, for `.heic`, the HEVC Video Extensions from the Microsoft Store; Microsoft's page says the HEVC and AV1 codecs "might not be available on all PCs" [V] | None for us | Not run (needs a Mac and a Windows PC) | Windows without the extensions has no HEIC. WIC also exposes iPhone depth and gain maps as pixel formats [V] |

Recommendation. Put a `HeicDecoder` trait in the app and ship `heif-oxide` as the one
implementation on all three OSes in v1, because it needs no installation, no C build and no
distribution packaging. Add ImageIO on macOS and WIC on Windows later for speed, and keep
`libheif-rs` behind an optional cargo feature for distributions that prefer the system library.
Re-check `heif-oxide` against 10 real iPhone files (HDR, portrait with depth, Live Photo stills,
ProRAW DNG) before relying on it, since the conformance files cannot stand in for them [V].

What an iPhone HEIC contains and what the viewer should do [I from specifications and the crates'
READMEs]. A grid of 512x512 HEVC tiles, a 320x240 thumbnail item, an HDR gain map, depth and matte
auxiliary images, a Display P3 colour profile, an `irot` rotation, and Exif and XMP. Show the primary
image only. A Live Photo is a HEIC plus a separate MOV, not one file, so v1 shows the still.

### 2.4 AVIF and JPEG XL

- **AVIF.** mpv decodes it (31 ms at 12 MP, dav1d) [V]. In Rust the choices are poor. The `image`
  crate's `avif` feature is the encoder (`ravif`) [V]. `avif-decode` 3.0.0 (BSD-3) wraps `rav1d`
  1.1.0 (BSD-2, a Rust port of dav1d) with `avif-parse` (MPL-2.0), **needs nasm on x86_64** (the
  build failed on this machine at `rav1d`'s build script) [V], and needs Rust 1.98, which is
  our pinned toolchain. `image`'s `avif-native` needs libdav1d from C. The pragmatic route is to make
  AVIF thumbnails through the same libmpv that shows them, with `video-rotate=no`: about 70 ms of
  work per 12 MP file when a fresh core is made for each file, plus a 180 ms teardown of the core
  [V]. The existing seek-bar `Thumbnailer` cannot be reused, because `thumbnail.rs` refuses a file
  whose only video track is a still image ("the only video track is a still image") [V, source].
  Write a small separate helper on `SwCore` that keeps **one core per worker** and uses
  `loadfile replace` for each file, which removes the per-file teardown [I, not measured]. Revisit when a Rust AV1 decoder without nasm exists.
- **JPEG XL.** `jxl-oxide` decoded the 12 MP file (distance 1.5, 544 KB) in **124 ms**, 297 MB
  resident [V]. mpv on Ubuntu 24.04 and Windows can decode it (236 ms on Linux) but the Homebrew
  build cannot [V], so Rust decodes JPEG XL on macOS. Version 1.1 rather than 1.0.

### 2.5 RAW

Real files from raw.pixls.us, `rawler` 0.8.0, `extract_thumbnail_pixels`, `extract_preview_pixels`
and `extract_full_pixels` in one run each (the first two fall back to a full decode when no
embedded JPEG exists):

| File | Size | Thumbnail / preview (px, ms) | Full demosaic (ms) |
|---|---|---|---|
| Canon EOS M `CR2` | 24 MB | 5184x3456, 80 / 45 | 499 |
| Sony A7 III `ARW` | 25 MB | 1616x1080, 9 / 8 | 515 |
| Olympus E-M10 `ORF` | 15 MB | 4608x3456, **490 / 483 (fell back to a full decode)** | 490 |
| Canon EOS R `CR3` (CRAW) | 16 MB | 6720x4480, 54 / 54 | 729 |
| Nikon D850 `NEF` | 38 MB | 8256x5504, 103 / 101 | 1117 |
| Fujifilm X-T3 `RAF` | 56 MB | 4416x2944, 37 / 38 | 645 |
| Panasonic `RW2` | 24 MB | 1920x1440, 8 / 7 | 322 |
| iPhone 12 Pro `DNG` | 29 MB | 4032x3024, 94 / 281 | 282 |

The peak resident memory of the whole run, which included eight full demosaics, was 1.6 GB, so the
viewer must never demosaic in v1. Findings. The embedded JPEG route works for 7 of 8 files and costs
7 to 100 ms; the camera's own JPEG is full size for Canon and Nikon, about 13 MP of 26 MP for the Fujifilm
(4416x2944 of 6240x4160), and about 2 MP for Sony and Panasonic. The iPhone DNG took 281 ms for the preview call against 282 ms for the full decode, so the preview
call fell back to a full decode there, while the thumbnail call found the 4032x3024 image in 94 ms:
call `extract_thumbnail_pixels` first. ORF has no extraction in 0.8.0 and falls back to a 0.5 second demosaic, so ORF
needs a workaround (scan the TIFF for the largest embedded JPEG) or a "no preview" placeholder.
`rawler` carries 738 camera definitions in `data/cameras` (Canon, Nikon, Sony, Fujifilm, Olympus,
OM Digital, Panasonic, Pentax, Leica, Apple and others) [V], and its `Exif` struct has orientation,
date, exposure, f-number, ISO, lens spec and offsets [V]. The decoders in its `src/decoders` cover
ARW, CR2, CR3, CRW, DNG, ERF, IIQ, KDC, MEF, MRW, NEF, NRW, ORF, PEF, RAF, RW2, SRW, X3F and more.
Its dependency tree is 107 crates (heif-oxide 8, jxl-oxide 27) [V, `cargo tree`]. `libjpeg-turbo-rs` has an `extract_embedded_jpeg` that only handles
TIFF-based files [V]. Small alternatives (`jpgfromraw-lib` 0.7.2, MIT, a month old; `raw_preview_rs`
0.1.2, GPL-3.0) are not better. Camera RAW pictures also carry rotation in EXIF, which the preview
JPEG often lacks, so apply `rawler`'s orientation to the preview.

### 2.6 One path or one per OS

Decoding with the OS (ImageIO, WIC) is the best for HEIC, RAW and colour on Mac and Windows, and is
the worst for tests and for uniform behaviour: WIC varies with the Store extensions, ImageIO cannot
be run on this Linux box, and the code would triple. A single Rust path is slower for HEIC (about
0.7 s per 12 MP) but is the same everywhere, runs on CI and in the headless tests we can write
today. **Use the single Rust path in v1, behind traits (`ImageDecoder`, `HeicDecoder`), and add
OS decoders one at a time where measurements on real hardware justify them** (HEIC on Windows and
macOS first, then RAW on macOS).

### 2.7 EXIF and privacy

- Fields to show (I5): date taken, camera make and model, lens, exposure, f-number, ISO, resolution.
  `nom-exif` returns them with typed values and time zone offsets from an iPhone DNG
  (`2020-12-29T14:24:45-05:00`) [V].
- **GPS is personal data.** Read it only for a "show on map" action the user asks for, never write it
  to the index or the MCP server's output by default, and never include it when the photo is copied
  or dragged out. `nom-exif` exposes GPS as a separate typed value, so omitting it is easy [I].
  Writing EXIF is out of scope (the editing requirement I8 saves a new file without touching the
  original).
- Embedded thumbnails. A JPEG's EXIF IFD1 thumbnail was read and decoded in **72 microseconds**
  [V, hand-built EXIF block]. They are typically 160x120 [I].

## 3. Colour and orientation

### 3.1 Orientation

EXIF orientation values and the correct display transform: 1 none, 2 mirror horizontal, 3
rotate 180, 4 mirror vertical, 5 transpose, 6 rotate 90 clockwise, 7 transverse, 8 rotate 270
clockwise.

We made a 400x200 JPEG for each value and read back what mpv 0.37 reports:

| EXIF | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 |
|---|---|---|---|---|---|---|---|---|
| `video-params/rotate` | 0 | 180 | 180 | 0 | 90 | 90 | 270 | 270 |
| Display size | 400x200 | 400x200 | 400x200 | 400x200 | 200x400 | 200x400 | 200x400 | 200x400 |
| Correct? | yes | **no** | yes | **no** | **no** | yes | **no** | yes |

[V for the properties; the picture itself was not seen.] mpv 0.37 keeps only the **rotation angle** of
the display matrix that ffmpeg builds from the EXIF tag, so the four mirrored values come out as a
plain rotation, which is wrong. From v0.41.0 `mp_image_from_av_frame` also computes a flip from the
determinant of the matrix and sets `params.vflip` (and `vo_libmpv.c` gains `VO_CAP_VFLIP`); v0.40.0
and 0.37.0 have no such code [V, source]. So the mirrored four are probably right on 0.41 and later,
and wrong on the Ubuntu 24.04 to 25.10 and Debian 13 libmpv. The `ffmpeg` mjpeg decoder does write a display matrix for 2 to 8
(`libavcodec/mjpegdec.c` at n6.1.1 and n8.0) [V], and the Exif tag is also exposed as a frame tag
(`Orientation=6`) [V]. Mirrored values are rare (some scanners and editors) but real.

Who applies what.

| Format | Where the orientation lives | Applied by | Note |
|---|---|---|---|
| JPEG, WebP, PNG (eXIf), AVIF, TIFF | EXIF tag 0x0112 | mpv 0.37 for 1, 3, 6, 8 only (0.41 and later probably all eight); Rust (`image::metadata::Orientation::from_exif_chunk`, `DynamicImage::apply_orientation`) for all eight | `nom-exif` reads the tag |
| HEIC and AVIF | `irot` and `imir` boxes in the container | `heif-oxide` applies `irot`, `imir`, `clap` itself [V per README]. mpv's HEIF demuxer exports them as display matrices | For HEIF and AVIF containers take the orientation from `irot` and `imir` and **ignore the EXIF tag** even when `nom-exif` returns one. Our generated HEIC carries EXIF orientation 6 (both `kamadak-exif` and `nom-exif` read 6) and no `irot`, and `heif-oxide` returned it unrotated at 4000x3000, so the two sources disagree and the container wins [V]. pillow-heif's API reports 1 for the same file because it normalises the tag [V] |
| RAW | EXIF in the file, not in the preview JPEG | the app, from `rawler`'s `Exif::orientation` | |

Plan. The app reads orientation once (`nom-exif` for JPEG, PNG, WebP and TIFF; `rawler` for RAW;
the `irot` and `imir` boxes for HEIF and AVIF, never the EXIF tag there) and applies it
everywhere itself. For mpv set `video-rotate=no`, then rotate with `video-rotate` for the rotations
and handle the mirrored four with a `vf=hflip` or `vflip` filter [I, not tried], or in the rare
mirrored case hand mpv a Rust-corrected raw frame.

### 3.2 Colour

- [V] mpv honours the picture's own tags: PQ HDR10 AVIF reports `bt.2020` and `pq`, 10 bit
  `yuv420p10`; a 16 bit PNG reports `rgb48`; a JPEG with no tags is `bt.709` with `bt.1886` [V].
  The renderer tone maps HDR to the display on its GPU path [I].
- [V, from the manual and `lcms.c`] An **embedded ICC profile in a photo is used only when a display
  profile is also set**: `--use-embedded-icc-profile` (default yes) "only works when also using a
  display ICC profile (`--icc-profile` or `--icc-profile-auto`)", and with the render API the
  application must provide the display profile with `MPV_RENDER_PARAM_ICC_PROFILE`. The profile
  passed to the render API is used only when `icc-profile-auto` is enabled (`render.h`).
- **Consequence.** With no display profile, an iPhone JPEG tagged Display P3 is shown as if it were
  sRGB, so reds and greens look flatter. This was not run on the GPU path (the software path does
  no colour management), so treat it as [V from source, untested].
- [I] A workable v1. Pass a plain **sRGB display profile** to the render API and set
  `icc-profile-auto=yes` (the header says the blob is "for use with the `icc-profile-auto` option. (If
  the option is not enabled, the ICC data will not be used.)" [V]). mpv should then convert any
  embedded profile into sRGB. On a wide-gamut display
  this wastes the extra gamut, which is the safe side. Real display profiles (macOS
  `CGColorSpace`, Windows `GetICMProfile`, X11 `_ICC_PROFILE`) are a later improvement.
- **Thumbnails.** Read the picture's ICC with `ImageDecoder::icc_profile()`; if it is not sRGB
  (check the description or compare with a built-in sRGB profile), convert to sRGB with `moxcms`
  after decoding. The cost is small: Display P3 to sRGB, 8 bit RGB, takes **0.22 ms for 480x360**,
  2.6 ms for 1080p and 11 ms for 12 MP [V]. `heif-oxide` already outputs sRGB.
- 16 bit and HDR thumbnails are tone mapped to 8 bit sRGB (clamp is acceptable for v1).

## 4. Thumbnails

### 4.1 The fastest path per format

| Format | Fastest path | Cost (12 MP, one thread) |
|---|---|---|
| JPEG | DCT-scaled decode to the smallest scale at least the target, then `fast_image_resize` | **17 to 18 ms** (56 per second). Without scaling 35 to 38 ms (28 per second) |
| JPEG, instant placeholder | EXIF IFD1 thumbnail (if its size is plausible) | 0.07 ms, 160x120 [I] |
| PNG, BMP, TIFF, GIF first frame | `image` full decode then resize | 20 to 45 ms plus 13 to 16 ms |
| WebP | `image-webp` full decode then resize | 142 ms plus resize. Lossy WebP in `image-webp` has no scaled decode |
| AVIF | a small `SwCore` helper (one core per worker, `loadfile replace`, `video-rotate=no`); the video `Thumbnailer` refuses stills | about 70 ms of work per 12 MP file [V, with a fresh core each time] |
| HEIC | HEIC thumbnail item if at least the target size, else a full `heif-oxide` decode | 0.7 s per 12 MP, so thumbnails of a big HEIC folder are the slowest part of the product |
| RAW | `rawler` embedded JPEG then the JPEG path | 7 to 100 ms plus the JPEG path |
| JPEG XL | `jxl-oxide` then resize (render at reduced size is not exposed) | 124 ms plus resize |
| SVG | `resvg` at the target size | not measured |

### 4.2 Throughput on this machine

Synthetic 12 MP JPEG, a Rayon pool of N threads over 96 to 384 images (the 16 thread rows include
efficiency cores):

| Pipeline | 1 thread | 4 threads | 8 threads | 16 threads |
|---|---|---|---|---|
| A. full decode (`zune-jpeg`) plus Bilinear to 480 | 28.6 per second | 108 | 176 | 276 |
| C. DCT 1/4 plus Lanczos3 to 480 | 56.1 | 219 | 404 | 707 |
| D. DCT 1/8 only (500x375 as the thumbnail) | 65.7 | 252 | 489 | 873 |

A folder of 5000 phone photos takes about 90 s on one core and **7 s on 16 threads** with C [V,
synthetic, from a warm cache]. Reading a real phone JPEG is 2 to 3 times bigger than our file, so
the disk becomes the limit before the CPU does on a slow drive.

### 4.3 Size, format and place of the cache

- **Sizes.** The Home cards are about 260 px wide, so 480 px on the long edge covers 2x
  HiDPI (the existing `thumbs.rs` uses 480 for videos). Add one larger preview size for the viewer,
  **1920 px on the long edge** for the instant picture while mpv loads.
  A third size is not needed. Keep the 480 px thumbnails separate from the video thumbnails with
  a different key (`media_id` plus `kind` plus size).
- **Format.** The existing `png_cache.rs` writes **PNG** (`Compression::Fast`). We measured on a 480x360
  picture of synthetic noise (the worst case for lossless): PNG encode 0.67 ms, 478 KB, decode 0.85
  ms; lossy JPEG q85 encode 1.16 ms, **72 KB**, decode 0.57 ms; WebP lossless encode 0.74 ms, 434 KB,
  decode 1.31 ms [V]. `image-webp` cannot write lossy WebP [V]. Real photographs compress better
  than noise, but PNG will stay roughly 3 to 6 times bigger than JPEG [I]. **Use JPEG q85
  for 480 px photo thumbnails** and for 1920 px previews (the JPEG decode is the fastest at 480 px, 0.57 ms
  against 0.85 ms for PNG), keep PNG for the video thumbnails, and keep alpha pictures (PNG, GIF,
  WebP with alpha) as PNG. `image` already includes a JPEG encoder (`codecs/jpeg/encoder.rs`) [V], so
  `jpeg-encoder` (whose licence is "(MIT OR Apache-2.0) AND IJG" with an IJG notice requirement) is
  not needed.
- **Location and key.** The OS cache directory (`ProjectDirs` as now). Key by the file's media
  identity (the `MediaId` already used) and the modification time and size, so an edited photo
  gets a new thumbnail.
- **Never write into the folder of the photos** (no `.thumbnails`, no `Thumbs.db`). Volumes may be
  read-only or removable (`removable-volumes-2026-10.md`).

### 4.4 Cost of reading metadata for thousands of files

- Warm cache: `kamadak-exif` 5 microseconds and `nom-exif` 8 microseconds per JPEG [V].
- Cold NVMe: reading only the first 64 KiB of 300 files, with their pages evicted before the run, took 0.18
  ms per file, against 1.08 ms per file for the 1.8 MB whole file [V]. That is the 6x saving of
  reading only the header.
- [I] On a spinning disk each cold open is a seek of about 10 ms, so 5000 files cost about 50 s for the
  headers alone, and about the same again to read pixels. The scan has to be incremental
  (show files as they arrive, thumbnails by visible rows first), never "read everything, then show".
  On an SD card or USB stick, cost per open is about a millisecond.
- **A TIFF-like RAW read by `kamadak-exif` reads the whole file** (8 to 13 ms warm for 25 to 38 MB),
  which is why `nom-exif` or `rawler` (header only) should be used for RAW [V].
- Memory to hold a decoded 50 MP picture in the Rust path is 150 MB as RGB and 200 MB as RGBA. Limit
  concurrent full-size decodes to 2, and cap the pixels (refuse above, say, 400 MP, since the 100 MP
  case already takes 300 MB).
- Decompression bombs. `image` has `Limits` for allocation; set them for every decoder.

## 5. File formats

MIME names are from the local shared-mime-info 2.x database
(`/usr/share/mime/packages/freedesktop.org.xml`) [V]. UTIs are Apple's: `public.jpeg`,
`public.png`, `com.compuserve.gif`, `public.tiff`, `com.microsoft.bmp`, `org.webmproject.webp`,
`public.heic`, `public.heif`, `public.avif`, `public.jpeg-xl`, `public.svg-image`,
`public.camera-raw-image` for RAW in general [I, from Apple's documentation as remembered and
third-party notes; check with `UTType` on a Mac]. ImageIO decodes JPEG XL from macOS 14 [I].

| Format | Extensions | MIME for `.desktop` | Animated | Typical source | v1? | Engine for the main view | Thumbnails | Effort and risk |
|---|---|---|---|---|---|---|---|---|
| JPEG | jpg jpeg jpe jfif | `image/jpeg` | no | camera, phone, web | **Yes** | mpv | Rust (DCT scaled) | Low. Progressive files are 3x slower |
| PNG | png | `image/png` | no | screenshots, graphics | **Yes** | mpv | Rust | Low. 16 bit and palette via mpv |
| APNG | apng, png | `image/apng` | **yes** | rare, web | **Yes** | mpv (`loop-file=inf`) | first frame, Rust (`png` crate) | Low |
| WebP | webp | `image/webp` | **maybe** | web, Android | **Yes** | mpv for still. Animated: Rust frames or mpv on ffmpeg 9 | Rust (`image-webp`) | Medium for animated |
| GIF | gif | `image/gif` | **yes** | web, memes | **Yes** | mpv (`loop-file=inf`) | first frame, Rust | Low. Frame timing from mpv |
| BMP | bmp dib | `image/bmp` (alias `image/x-bmp`) | no | old Windows files | **Yes** | mpv | Rust | Low |
| TIFF | tif tiff | `image/tiff` | no (multi-page) | scans, DNG-like | **Yes** (page 1) | mpv | Rust | Low. Multi-page, CMYK, 16 bit are rare cases |
| AVIF | avif avifs | `image/avif` | `avifs` yes | web, newer phones, cameras | **Yes** | mpv | `SwCore` helper (not the video `Thumbnailer`) | Medium. No Rust decoder without nasm |
| HEIC and HEIF | heic heif hif | `image/heic;image/heif` (the database lists `image/heif` as primary and `image/heic` as an alias) | no | iPhone, Samsung, Canon R | **Yes** (the owner's request) | Rust to raw RGBA, mpv draws | `heif-oxide` | **High.** Young crate, 0.7 s per 12 MP, iPhone files unverified |
| JPEG XL | jxl | `image/jxl` | maybe | niche, new | v1.1 | mpv where present, else Rust | `jxl-oxide` | Low to medium |
| SVG | svg | `image/svg+xml` | no | diagrams, logos | v1.1 | Slint's own `Image` (resvg is already in the build) or `resvg` to raw RGBA. mpv rasterises once at the intrinsic size, so zoom blurs [V] | `resvg` | Low. Security (external references) needs `resvg` options off |
| RAW | cr2 cr3 nef arw raf orf rw2 dng pef srw | `image/x-canon-cr2`, `x-canon-cr3`, `x-nikon-nef`, `x-sony-arw`, `x-fuji-raf`, `x-olympus-orf`, `x-panasonic-rw2`, `x-adobe-dng`, `x-pentax-pef` | no | cameras, iPhone ProRAW | **Preview only, v1.1 or v1** | Rust: embedded JPEG then mpv | `rawler` | Medium. ORF fallback; no edits; **no demosaic** |
| Others | psd, jp2, qoi, ico, exr | `image/vnd.adobe.photoshop`, `image/jp2`, ... | | | **Defer** | | | Not requested |

Notes. Add RAW and HEIC to the `.desktop` file only when the build can show them, or the app is
offered for files it cannot open. The `.desktop` `MimeType=` in `xtask/src/desktop.rs` today lists
video types only. Photo support means changing it and the video-only `VIDEO_EXTENSIONS` list in
`main.rs`.

## 6. Licences and patents

### 6.1 Compatibility with GPL-3.0-or-later

vuna is GPL-3.0-or-later and already links a GPL libmpv.

| Dependency | Licence | Combine with GPL-3.0-or-later? |
|---|---|---|
| `image`, `zune-*`, `fast_image_resize`, `png`, `gif`, `image-webp`, `heif-oxide`, `jxl-oxide`, `jxl`, `libjpeg-turbo-rs`, `nom-exif` | MIT, Apache-2.0, Zlib, BSD-3-Clause, or a mix | Yes. Apache-2.0 is compatible with GPLv3 |
| `kamadak-exif`, `moxcms`, `avif-decode`, `rav1d` | BSD-2 or BSD-3 | Yes |
| `avif-parse` | MPL-2.0 | Yes. MPL-2.0 allows combination with GPL via its "Secondary License" clause [I] |
| `rawler` | LGPL-2.1 (no "or later") | Yes, in practice. LGPL-2.1 section 3 lets any copy be switched to the GPL "version 2 ... If a newer version than version 2 of the ordinary GNU General Public License has appeared, then you can specify that version instead" [V, text read at gnu.org], so a GPL-3 program can include it. Keep its licence text and notices, and ship the source |
| `libheif-rs` (MIT) with libheif (LGPL-3.0-or-later), libde265 (LGPL-3.0) | LGPL-3 | Yes. **Dynamic linking** to the system libheif keeps the LGPL obligations simple: ship its licence, allow replacing the library. Static linking is allowed in a GPL program, since the whole becomes GPL anyway, but gives up the "swap the library" path and ties our releases to libheif's security fixes |
| x265 | GPL-2.0 (encoder) | Not needed. We only decode |
| `heic` (Imazen) | **AGPL-3.0-only** or commercial | GPLv3 section 13 allows linking GPLv3 and AGPLv3 code, but the combined work gets AGPL's network-use clause for the AGPL part, and the licence is "only", not "or later". Not for v1 without an explicit decision |
| `dng` | AGPL-3.0 | Same. Not needed |
| `rexiv2` | GPL-3.0-or-later | Compatible, but drags in GLib and Exiv2. No |
| `glycin` | MPL-2.0 or LGPL-2.1-or-later | Compatible, Linux only. No |
| `jpegxl-rs` | GPL-3.0-or-later | Compatible, needs libjxl (BSD-3) from C. Not needed with `jxl-oxide` |
| `libjxl-sys` | ISC | Last release 2022. No |
| `raw_preview_rs` | GPL-3.0 | Compatible. The combined binary would then be GPL-3.0 only, which closes the "or later" option for the whole program. A one-person crate with 1.5k downloads, so no for maturity |
| `jpeg-encoder` | "(MIT OR Apache-2.0) AND IJG" | The IJG clause needs an acknowledgement. Avoid by using `image`'s own encoder |

The binary distribution of the app should carry a `THIRD_PARTY_LICENSES` file made with
`cargo-about` or `cargo-deny`, which is a pending item for the project anyway [I].

### 6.2 HEVC and patents (facts, no legal advice)

- HEIC pictures are HEVC (H.265) intra frames in a HEIF container. The pure-Rust decoder chain
  and libde265 are copyright licences. The README of the `heic` crate (another project) says "HEVC (H.265) and its use
  in HEIF containers may be covered by patents held by third parties", is decode only, and "cannot
  grant any rights under third-party patents" (its README) [V]. The libde265 FAQ states that it is LGPL-3.0
  and does not describe a patent grant [V]. x265's documentation says the same about the GPL and
  patents [I, search summary].
- Access Advance runs the HEVC Advance pool, and its page says "Devices, Software, and Commercial
  Content Distribution on Physical Digital Media are included in the HEVC Advance Patent Pool
  License" [V]. A press search shows the former Via LA HEVC and VVC programme was taken over under the
  name VCL Advance in December 2025 [I, search result]. Some large holders stay outside every pool
  [I]. We did not find a statement about free, open-source software decoders.
- **What is already true for vuna.** libmpv with FFmpeg's native HEVC decoder plays HEVC video
  today, on every platform, so shipping HEIC adds a second route to the same codec, not a new
  codec. On Windows the HEVC codec is a separate Store extension (Microsoft's WIC page says the
  HEVC and AV1 codecs "might not be available on all PCs") [V], and macOS decodes HEIC inside the OS [I].
- **Who distributes the decoder in each option.** The decision is the owner's, and a qualified
  adviser should be asked. With OS decoders (ImageIO on macOS, WIC with the Store extension on
  Windows) the operating system vendor distributes the HEVC decoder. With the system libheif and the
  distribution's libde265 on Linux, the distribution does. With `heif-oxide`, vuna itself
  distributes a pure-Rust HEVC decoder, which is the most convenient to ship and the only one of
  the three where that is true.

## 7. Architecture and dependencies

### 7.1 Layout

- **`vuna-image`** (new crate, pure Rust, no Slint, no mpv). The same shape as `vuna-volumes` in
  `removable-volumes-2026-10.md`, so it can be checked for Windows and macOS on this Linux machine
  [I, same method as there].
  - `probe(path) -> ImageInfo` (format by magic bytes, size, orientation, date, camera, has ICC,
    animated, bytes) reading only the header.
  - `thumbnail(path, max_edge) -> Rgba` (the tiers of 4.1) with orientation and colour applied.
  - `decode_for_view(path, limits) -> ViewImage` that returns either `Native(path)` (mpv can
    open it) or `Raw { rgba, w, h }` (HEIC, RAW preview, animated WebP, JPEG XL on macOS, too big).
  - Traits `HeicDecoder`, `RawPreview`, with `heif-oxide` and `rawler` as the first
    implementations.
- **`vuna-player`** gets a photo mode: `video-rotate=no`, `image-display-duration=inf`,
  `loop-file=inf` for animated, `video-zoom`, `video-pan-x`, `video-pan-y`, `video-unscaled` as
  properties; a display ICC profile (3.2); `loadfile` with `demuxer=rawvideo` for the Rust hand-off,
  using the named-argument form already in `player.rs`.
- **`vuna-app`** owns the cache (`png_cache.rs` extended to a JPEG variant), the filmstrip, the
  preload of two neighbours into the Rust preview cache, and the crossfade (two textures) [I].
- The existing `Thumbnailer` for videos stays, but it refuses stills, so AVIF thumbnails need a
  separate small helper on `SwCore` (2.4). Both set `video-rotate=no` (open question 1).

### 7.2 What is already in `Cargo.lock`

674 packages. Present: `image` 0.25.10 (features `jpeg`, `png`, `tiff`; its dependencies are
`zune-jpeg` 0.5.15, `zune-core` 0.5.3, `png` 0.18.1, `tiff` 0.11.3, `moxcms` 0.8.1), `gif` 0.14.2 and
`image-webp` 0.2.4 and `resvg` 0.48.1 and `usvg` 0.48.1 (through Slint), `rayon` 1.12.0, `rgb`
0.8.53, `fdeflate` 0.3.7, `flate2`, `miniz_oxide`, `libmpv2` 6.0.0, `slint` 1.18.1, `zbus`
5.19.0, `objc2` 0.5.2 and 0.6.4 with many `objc2-*` crates (no `objc2-image-io`), and `windows` 0.62.2.
Absent: `kamadak-exif`, `nom-exif`, `fast_image_resize`, `jpeg-decoder`, `heif-oxide`, `jxl-oxide`,
`rawler`, `libheif-*`. The app depends on `png` 0.18 directly and on `arboard` (with `image`), and
and the lock shows `image` built without its `gif` and `webp` features (those two crates come in through `resvg`), so enable the formats we want in the new crate.

### 7.3 Recommended list

| Crate | Version | Licence | Why |
|---|---|---|---|
| `image` | 0.25.10 | MIT or Apache-2.0 | `jpeg`, `png`, `gif`, `webp`, `bmp`, `tiff`, `rayon`; no `avif` |
| `fast_image_resize` | 6.1.0 | MIT or Apache-2.0 | Resize. 4 to 5 times the `image` crate's Lanczos3 |
| `nom-exif` | 3.8.0 | MIT | Orientation, date, camera, lens, exposure, GPS, embedded thumbnail for JPEG, HEIC, AVIF, PNG, WebP, CR3, RAF, DNG |
| `moxcms` | 0.8 (lock) | BSD-3-Clause or Apache-2.0 | ICC to sRGB, already in the tree |
| `heif-oxide` | 0.1.0 | MIT or Apache-2.0 | HEIC on all OSes, behind a trait |
| `rawler` | 0.8.0 | LGPL-2.1 | RAW preview, thumbnail, EXIF |
| `jxl-oxide` | 0.12.6 | MIT or Apache-2.0 | JPEG XL (v1.1) |
| `libheif-rs` | 3.0.0 | MIT (binding), LGPL-3.0-or-later (libheif) | Optional `system-heif` feature, dynamic |
| `objc2-image-io`, `windows` (`Win32_Graphics_Imaging`) | 0.3.2, 0.62.2 (lock) | Zlib or Apache-2.0 or MIT; MIT or Apache-2.0 | Later OS decoders |

Measured in a scratch crate on this machine, release, `-j8`, cold build with a warm download cache.

| Scratch crate | Crates | Cold build | Stripped binary |
|---|---|---|---|
| `image` (6 codecs), `zune-jpeg`, `jpeg-decoder`, `fast_image_resize`, `kamadak-exif`, `nom-exif`, `png`, `image-webp`, `moxcms` | 83 | 24 s | 7.5 MB |
| `libjpeg-turbo-rs`, `heif-oxide`, `jxl-oxide`, `rawler`, `fast_image_resize`, `image` (no codecs) | 142 | 22 s | 8.6 MB |

Those are upper bounds for the added size, because no link-time optimisation was used and both
binaries include a benchmark harness, and the vuna-app build already holds part of these crates.
Expect about 3 to 5 MB added to the application and a rise of 15 to 30 seconds in a cold build [I].

### 7.4 What needs real hardware or real files

| Item | Needs | Why synthetic files are not enough |
|---|---|---|
| mpv zoom, pan, upload time, texture limit at 12, 50, 100 MP | A GPU and a window (the spike) | Everything above was the software path |
| Display P3 JPEG and HEIC colour on screen | A wide-gamut display and a reference photo | Needs eyes and a profile |
| Real iPhone HEIC: grid, HDR, portrait depth, Live Photo, 10 bit | iPhone files (ten of them) | Conformance files are 1280x720 or 2560x1440; our generated HEIC is a single item |
| ORF, other brands | Camera files for each brand | 8 files cannot cover 738 cameras |
| Windows WIC with and without the Store extensions | A Windows PC | |
| macOS ImageIO for HEIC, RAW, AVIF, JXL | A Mac | |
| Cold-disk behaviour on HDD, SD, USB | Those drives | The test used NVMe with evicted pages |
| mpv 0.41 and master (Homebrew, 26.04, shinchiro) | Those builds | We have 0.37 only |
| The `Thumbnailer` abort on a rotated phone video | A rotated MP4 on the existing code | Reproduced in a standalone harness, not in the app |

### 7.5 Test plan with synthetic files

- **Make files** with what is on this machine. `ffmpeg` 6.1.1 has encoders for JPEG (`mjpeg`),
  PNG, TIFF, BMP, GIF, APNG, `libwebp` and `libwebp_anim`, `libaom-av1`, `libsvtav1`, `libx265`
  and `libjxl`; it cannot write HEIC. Python Pillow 12.1.1 writes JPEG with EXIF (orientation,
  date, camera, GPS), PNG with `eXIf`, WebP, AVIF and TIFF, and `pip install pillow-heif` (1.8.0, libheif
  1.23.4, bundled x265) writes HEIC. ImageMagick, `heif-enc` and `exiftool` are **not**
  installed. The scripts in `/tmp` made 12, 50 and 100 MP JPEGs, orientation 1 to 8, an EXIF block with an embedded
  thumbnail, HDR10 AVIF, 16 bit PNG, an animated GIF, WebP and APNG. Grid HEIC files and
  RAW files come from public conformance and sample sets (the Nokia `heif_conformance`
  repository, raw.pixls.us); they are downloaded, not committed.
- **`cargo xtask testdata`** (the repo's rule is synthetic media only). Extend it with a photo set:
  the orientation matrix with a coloured corner so a test can check pixels, a 50 MP and a 12 MP JPEG,
  PNG with and without alpha, an ICC-tagged JPEG, WebP, GIF, APNG, AVIF and a HEIC, and a
  broken file for each format. Generate HEIC only when `pillow-heif` is available.
- **Unit tests** in `vuna-image`: orientation of all 8 values on pixels; ICC conversion of a
  known colour; `probe` on truncated files; limits (a file that declares 100000x100000 must fail
  without allocating); the `Raw` hand-off to a `ViewImage`.
- **Integration**: the mpv photo mode with `vo=null` for decode, SW render with `video-rotate=no`
  for pixels, the same way as the harness here.
- **GUI**: screenshots and scripted keys through the existing GUI test setup, never on `:1`.

## Open questions for the owner

1. **A possible crash in the current app, independent of photos.** The video `Thumbnailer`
   renders with the software API and does not set `video-rotate=no`. In a standalone harness,
   libmpv 0.37.0 aborts the whole process on a frame rotated by 90 or 270 degrees (a phone video).
   This was **not** run inside vuna. Should we check it now with a rotated phone MP4 on the real
   code on Ubuntu 24.04?
2. **HEIC and the HEVC patent position.** Which of these is acceptable. (a) Ship `heif-oxide`
   everywhere. (b) Use the OS decoders on Windows and macOS and the system libheif on Linux.
   (c) Leave HEIC out of the first release. This needs an answer from someone qualified.
3. **Colour on wide-gamut displays.** Is "everything shown as sRGB, correctly converted" acceptable
   for v1, or should Display P3 and the monitor's profile be honoured?
4. **RAW.** Is preview-only (the camera's own JPEG, no demosaic, no editing) enough?
   `rawler` is LGPL-2.1 and brings a tree of 107 crates.
5. **Crossfade and slide.** If the two-texture trick does not work with the Slint and mpv FBO, is a
   plain cut (with the Rust preview first) acceptable, or should the main view move to a Slint `Image`
   fed from Rust?
6. **Animated WebP.** Show a still frame (cheap) or decode frames in Rust (a day more)?
7. **Live Photo.** A HEIC with a MOV beside it: show the still only, or offer the clip?
8. **Privacy.** May the info panel show GPS, or should it only offer "copy coordinates" on request?
9. **Cache format.** JPEG q85 for photo thumbnails (6 times smaller than PNG) with PNG kept for
   videos. Fine?
10. **JPEG XL and SVG** in v1.1, not v1. Fine?

## Sources

- mpv manual `DOCS/man/options.rst`, `DOCS/man/input.rst`, `etc/builtin.conf`,
  `video/out/gpu/video.c`, `video/out/gpu/lcms.c`, `video/out/vo_libmpv.c`,
  `video/out/libmpv_sw.c`, `video/mp_image.c` (tags v0.37.0, v0.41.0, master), `render.h`
  (client API 2.2 on this machine): <https://github.com/mpv-player/mpv>
- mpv issues and PRs: #13585 (tiled HEIF, closed), PR #17738 (merged 2026-05-13), #4264
  (large images, open), #6834 (HEIC request); release list showing v0.41.0 as the latest
- FFmpeg `Changelog` (master) and `libavcodec/mjpegdec.c` at n6.1.1, n7.1, n8.0 and master:
  <https://github.com/FFmpeg/FFmpeg>; tiled HEIF behaviour by version:
  <https://github.com/block/buzz/pull/7808>, <https://github.com/julyx10/lap/pull/355>
- Package versions: `sources.debian.org` API, the Launchpad API (Ubuntu), `formulae.brew.sh`
  (mpv, ffmpeg, libheif, libde265, jpeg-xl); shinchiro `packages/ffmpeg.cmake` and releases
- crates.io pages and manifests on 2026-10-02 for every crate in section 2; sources read from
  the registry for `rawler` 0.8.0, `libjpeg-turbo-rs` 0.8.0, `image` 0.25.10, `jpeg-encoder`
  0.7.1, `nom-exif` 3.8.0
- READMEs: `image-rs/image-webp`, `image-rs/image-tiff`, `image-rs/jpeg-decoder` (maintenance mode),
  `etemesi254/zune-image` (zune-jpeg), `libjxl/jxl-rs`, `developer0hye/libjpeg-turbo-rs`,
  `dan335/heif-oxide`, `imazen/heic`, `mindeng/nom-exif`, `strukturag/libheif` (status and funding,
  September 2026), `Cykooz/libheif-sys` and `libheif-rs` manifests
- Licences: GNU LGPL-2.1 text (section 3) <https://www.gnu.org/licenses/old-licenses/lgpl-2.1.txt>;
  libde265 FAQ <https://www.libde265.org/faq/>; Access Advance HEVC Advance page
  <https://accessadvance.com/licensing-programs/hevc-advance/>; local shared-mime-info database
- Windows: Microsoft Learn, "HEIF extension codec"
  <https://learn.microsoft.com/en-us/windows/win32/wic/heif-codec>
- macOS: `objc2-image-io` 0.3.2 on docs.rs; ImageIO type support via search results (Apple UTIs
  for AVIF and JPEG XL not read from Apple's page)
- Test material: raw.pixls.us (CR2, ARW, ORF, CR3, NEF, RAF, RW2, DNG samples), Nokia
  `heif_conformance` (C001, C007, C012, C023, MIAF001)
- Our own measurements on this machine, 2026-10-02, scripts in the session scratch directory only
  (not committed)
