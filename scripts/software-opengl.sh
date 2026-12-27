#!/usr/bin/env bash
# Puts Mesa's software OpenGL beside a Windows program, for a computer without a graphics card,
# such as GitHub's: vuna draws with OpenGL and ends without it. Set GALLIUM_DRIVER=llvmpipe for
# the program.
#
# Only for trying a copy of vuna. It runs a third party's files, so do it in a job that makes
# nothing people get, and has no secrets.
#
# Usage: scripts/software-opengl.sh <folder of the .exe>   (Git Bash, with 7z)
set -euo pipefail

version=26.3.3
sha256=13e1eac06eae95235d9fc539479e76249aae620073db2a9f3724c25a4d92f48c

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl --fail --silent --show-error --location --retry 3 --output "$work/mesa.7z" \
  "https://github.com/pal1000/mesa-dist-win/releases/download/$version/mesa3d-$version-release-msvc.7z"
echo "$sha256 *$work/mesa.7z" | sha256sum --check
7z x -y "$work/mesa.7z" "-o$(cygpath -w "$work/mesa")" > /dev/null
cp "$work"/mesa/x64/{opengl32,libgallium_wgl}.dll "$1/"
