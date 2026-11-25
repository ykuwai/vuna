#!/usr/bin/env bash
# Builds an LGPL libmpv for macOS into vendor/mpv-lgpl/: FFmpeg without --enable-gpl and
# --enable-nonfree, then mpv with -Dgpl=false and its GPL-only parts turned off. vuna links it
# instead of Homebrew's GPL build (crates/vuna-player/build.rs), and `cargo xtask dist` copies it
# into vuna.app and refuses a GPL build. The same FFmpeg's `ffmpeg` and `ffprobe` programs go
# into vuna.app's Helpers too: the editor runs them, so it works on a Mac without Homebrew (and
# in the App Store's sandbox, which runs nothing from outside the app).
#
# The source archives are pinned by SHA-256 and kept in vendor/archives/: they are the source
# that must be offered with a release (LGPL 2.1, section 6). The other libraries mpv uses come
# from Homebrew and are LGPL or more permissive (libass, libplacebo, little-cms2, uchardet, zimg,
# dav1d, ...); the check at the end lists every library libmpv loads.
#
# Needs: Xcode's command line tools, and `brew install meson ninja pkgconf nasm` plus the
# libraries in BREW_DEPS below (`scripts/build-libmpv-lgpl.sh --deps` prints them).
# Takes about ten minutes. Run it again after changing a version below; it starts from clean
# sources each time.
#
# macOS only for now. Linux will need the same with its own packaging (AppImage or similar).
set -euo pipefail

FFMPEG_VERSION=9.0.2
FFMPEG_SHA256=8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e
MPV_VERSION=0.42.0
MPV_SHA256=bcfebbfa2b65a6d88dc97ea18117831072373e38b5785a2afb874ed4df5070dd

# Homebrew's libraries mpv and FFmpeg are built against. libmpv refers to them by version
# (libplacebo.387.dylib, ...): after `brew upgrade` changes one of them, run this script again.
# ci.yml installs the same list and keys its cache on their versions.
BREW_DEPS="dav1d libass libplacebo little-cms2 uchardet zimg jpeg-turbo vulkan-loader"

if [[ "${1:-}" == --deps ]]; then
    echo "$BREW_DEPS"
    exit 0
fi

if [[ "$(uname -s)" != Darwin ]]; then
    echo "build-libmpv-lgpl.sh builds for macOS only for now" >&2
    exit 1
fi

ROOT=$(cd "$(dirname "$0")/.." && pwd)
PREFIX=$ROOT/vendor/mpv-lgpl
ARCHIVES=$ROOT/vendor/archives
WORK=$ROOT/target/libmpv-lgpl-build
JOBS=$(sysctl -n hw.ncpu)

# fetch <url> <file> <sha256>: downloads into vendor/archives/ unless a good copy is there.
fetch() {
    local url=$1 file=$ARCHIVES/$2 sha=$3
    mkdir -p "$ARCHIVES"
    if [[ -f $file ]] && shasum -a 256 "$file" | grep -q "^$sha "; then
        echo "using vendor/archives/$2"
        return
    fi
    echo "downloading $url"
    curl -fL --retry 5 -o "$file.partial" "$url"
    if ! shasum -a 256 "$file.partial" | grep -q "^$sha "; then
        rm -f "$file.partial"
        echo "SHA-256 mismatch for $2" >&2
        exit 1
    fi
    mv "$file.partial" "$file"
}

fetch "https://ffmpeg.org/releases/ffmpeg-$FFMPEG_VERSION.tar.xz" \
    "ffmpeg-$FFMPEG_VERSION.tar.xz" "$FFMPEG_SHA256"
fetch "https://github.com/mpv-player/mpv/archive/refs/tags/v$MPV_VERSION.tar.gz" \
    "mpv-$MPV_VERSION.tar.gz" "$MPV_SHA256"

rm -rf "$WORK" "$PREFIX"
mkdir -p "$WORK"
tar -xf "$ARCHIVES/ffmpeg-$FFMPEG_VERSION.tar.xz" -C "$WORK"
tar -xf "$ARCHIVES/mpv-$MPV_VERSION.tar.gz" -C "$WORK"

# Our FFmpeg is found first; Homebrew's (a GPL build with x264, x265, ...) is never used, and
# the check at the end makes sure. Homebrew's other libraries (dav1d, libass, ...) come through
# pkg-config's default path.
export PKG_CONFIG_PATH=$PREFIX/lib/pkgconfig

echo "== FFmpeg $FFMPEG_VERSION (LGPL)"
(
    cd "$WORK/ffmpeg-$FFMPEG_VERSION"
    # No --enable-gpl, --enable-nonfree or --enable-version3: LGPL 2.1 or later. Nothing is
    # autodetected: only Apple's decoders, the compression libraries of the system, and dav1d
    # for AV1. (iconv is not needed: mpv converts subtitles' character sets itself.)
    ./configure \
        --prefix="$PREFIX" \
        --enable-shared --disable-static \
        --disable-ffplay --disable-doc \
        --disable-autodetect \
        --enable-videotoolbox --enable-audiotoolbox \
        --enable-zlib --enable-bzlib \
        --enable-libdav1d
    make -j"$JOBS"
    make install
)

echo "== mpv $MPV_VERSION (-Dgpl=false)"
(
    cd "$WORK/mpv-$MPV_VERSION"
    # Every optional feature is off unless named here, so nothing is picked up just because
    # Homebrew has it installed (X11, Vulkan, curl, rubberband, ...). What vuna needs: libmpv's
    # OpenGL render API on Cocoa with VideoToolbox decoding, Core Audio and AVFoundation sound,
    # subtitles' character sets (uchardet), colour management (lcms2), zimg scaling, JPEG
    # screenshots, and libavdevice, which mpv's build asks for. On macOS, mpv's OpenGL needs
    # Cocoa, Cocoa needs mpv's Swift code, and that code needs Vulkan's Metal layer: the
    # combination upstream builds. Vulkan adds no library (libplacebo links the loader already).
    # mpv's own window (cocoa-cb) stays off: vuna draws into its own. No
    # scripting (`lua` is a choice, not a feature, so it is turned off by name), discs or SDL,
    # and nothing that needs the GPL.
    meson setup build \
        --prefix="$PREFIX" --libdir=lib \
        --buildtype=release \
        --auto-features=disabled \
        -Dgpl=false \
        -Dlibmpv=true -Dcplayer=false \
        -Dmanpage-build=disabled -Dhtml-build=disabled -Dpdf-build=disabled \
        -Diconv=enabled -Dzlib=enabled -Dvector=enabled \
        -Djpeg=enabled -Dlcms2=enabled -Duchardet=enabled -Dzimg=enabled -Dlibavdevice=enabled \
        -Dcoreaudio=enabled -Davfoundation=enabled \
        -Dcocoa=enabled -Dgl=enabled -Dgl-cocoa=enabled -Dplain-gl=enabled \
        -Dvideotoolbox-gl=enabled \
        -Dswift-build=enabled -Dvulkan=enabled -Dlua=disabled \
        -Dmacos-10-15-4-features=enabled -Dmacos-11-features=enabled \
        -Dmacos-11-3-features=enabled -Dmacos-12-features=enabled
    meson compile -C build -j "$JOBS"
    meson install -C build
)

echo "== check"
LIB=$PREFIX/lib/libmpv.2.dylib
# Every FFmpeg library libmpv loads is ours.
if otool -L "$LIB" | grep -E 'libav|libswscale|libswresample|libpostproc' | grep -v "$PREFIX/lib/" ; then
    echo "libmpv links an FFmpeg other than the one built here" >&2
    exit 1
fi
if otool -L "$LIB" "$PREFIX"/lib/libav*.dylib | grep -iE 'x264|x265|rubberband|postproc|xvid|fdk|vidstab'; then
    echo "a GPL or nonfree library is linked" >&2
    exit 1
fi
# Nothing from X11 (Homebrew has it; a Mac app has no use for it).
if otool -L "$PREFIX"/lib/*.dylib | grep -iE 'libX11|libxcb'; then
    echo "a library links X11" >&2
    exit 1
fi
grep -aq -- '-Dgpl=false' "$LIB" || { echo "libmpv was not configured with -Dgpl=false" >&2; exit 1; }
grep -aq 'LGPL version 2.1 or later' "$PREFIX"/lib/libavutil.*.dylib ||
    { echo "FFmpeg is not an LGPL build" >&2; exit 1; }
# The programs the editor runs: built, and LGPL like the libraries.
for program in ffmpeg ffprobe; do
    "$PREFIX/bin/$program" -hide_banner -L | grep -q 'GNU Lesser General Public' ||
        { echo "$program is missing or not an LGPL build" >&2; exit 1; }
done
otool -L "$LIB" | tail -n +2 | awk '{print "  " $1}'
# What this build was made from, for the release's notices and source offer.
{
    echo "FFmpeg $FFMPEG_VERSION (sha256 $FFMPEG_SHA256)"
    echo "mpv $MPV_VERSION (sha256 $MPV_SHA256)"
    echo "Homebrew:"
    # shellcheck disable=SC2086
    brew list --versions $BREW_DEPS | sed 's/^/  /'
} > "$PREFIX/BUILT-FROM.txt"
cat "$PREFIX/BUILT-FROM.txt"
echo "LGPL libmpv in vendor/mpv-lgpl (FFmpeg $FFMPEG_VERSION, mpv $MPV_VERSION)"
