# libmpv and FFmpeg in vuna's builds

vuna plays everything through libmpv, which carries FFmpeg. Both are available as GPL and as
LGPL builds. The macOS and Windows packages ship **LGPL builds only**, so vuna's own code never
has to be under the GPL because of them. `cargo xtask dist` checks this and stops when a GPL or
nonfree library would ship (`xtask/src/licensing.rs`).

vuna talks to libmpv through its own small binding (`crates/vuna-player/src/mpv/`), written from
mpv's ISC-licensed headers, so no LGPL code is compiled into vuna's binary either. libmpv is
always a separate shared library that a user can replace.

## Windows

`cargo xtask fetch-libmpv` installs `mpv-dev-lgpl-<arch>` from
[zhongfly/mpv-winbuild](https://github.com/zhongfly/mpv-winbuild) (mpv with `-Dgpl=false`, FFmpeg
without `--enable-gpl`) into `vendor/libmpv/`. The release, file names, sizes and SHA-256 digests
are pinned in `xtask/src/libmpv.rs`.

That repository keeps only its last 30 releases, so the downloaded archive is kept in
`vendor/archives/`. Keep a copy of it with each vuna release. When the pinned release is gone
upstream, putting the saved archive back in `vendor/archives/` is enough.

## macOS

`scripts/build-libmpv-lgpl.sh` builds FFmpeg 9 (LGPL) and mpv 0.42 (`-Dgpl=false`) into
`vendor/mpv-lgpl/`. Neither picks anything up by itself (FFmpeg's `--disable-autodetect`,
mpv's `--auto-features=disabled`): every feature vuna uses is named in the script, so a library
Homebrew happens to have (X11, curl, rubberband, x264, ...) never slips in. Their source archives are
pinned by SHA-256 and kept in `vendor/archives/`. `crates/vuna-player/build.rs` links this build
when it is there, and Homebrew's GPL libmpv otherwise (fine for development; `dist` refuses it).
The other libraries mpv loads come from Homebrew and are LGPL or more permissive (libass,
libplacebo, little-cms2, uchardet, zimg, dav1d, ...). `dylibbundler` copies them all into
`vuna.app/Contents/Frameworks`.

## Linux

Not done yet. `dist` uses the system libmpv, which distributions build with the GPL. A Linux
package that ships its own libraries (AppImage or similar) needs the same LGPL build.

## What a release must include

The LGPL (2.1, section 6) asks for this with every binary release:

- The licenses: LGPL 2.1 for FFmpeg and mpv, and the notices of the other bundled libraries.
- The complete source of the LGPL libraries as shipped, or a written offer for it. These are
  the archives in `vendor/archives/`. For Windows, they are the sources zhongfly/mpv-winbuild
  built from: mpv and FFmpeg at the commits in the package name, and the dependencies its
  workflow lists.
- No terms that forbid replacing the libraries or reverse engineering for debugging such
  changes. A shared library in the bundle can already be replaced.
