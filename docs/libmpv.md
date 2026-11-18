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
The other libraries mpv loads come from Homebrew (the list is `BREW_DEPS` in the script) and
are LGPL or more permissive. `dylibbundler` copies them, with what they load in turn, into
`vuna.app/Contents/Frameworks`.

libmpv refers to these Homebrew libraries by version (`libplacebo.387.dylib`, ...). **After a
`brew upgrade` that changes one of them, run the script again**; tests and `dist` fail to load
libmpv otherwise. The versions a build was made from are in `vendor/mpv-lgpl/BUILT-FROM.txt`,
and CI keys its cached build on them.

## Linux

Not done yet. `dist` uses the system libmpv, which distributions build with the GPL. A Linux
package that ships its own libraries (AppImage or similar) needs the same LGPL build.

## What a release must include

The LGPL (2.1, section 6) asks for this with every binary release:

- The licenses: LGPL 2.1 for FFmpeg and mpv, and the notices of the other bundled libraries.
- The complete source of every LGPL library as shipped, or a written offer for it:
  - macOS: FFmpeg and mpv are the archives in `vendor/archives/`. The bundle also carries
    other LGPL libraries from Homebrew: libplacebo, fribidi, glib, gettext's libintl and
    graphite2. Their sources, at the versions in the bundle, come from
    `brew fetch --build-from-source <formula>` (or the projects' own releases).
  - Windows: the sources zhongfly/mpv-winbuild built from. mpv and FFmpeg are at the commits
    in the package name. The other libraries are named by that repository's workflow at the
    commit the release's tag points to (recorded in `xtask/src/libmpv.rs`).
- No terms that forbid replacing the libraries or reverse engineering for debugging such
  changes. A shared library in the bundle can already be replaced.
