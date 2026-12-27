#!/usr/bin/env bash
# Makes the apt repository that `apt install vuna` reads: one package, its index, the signature,
# and vuna.sources, the one file a computer needs to know the repository and trust its key.
#
# Usage: scripts/apt-repo.sh <vuna-linux-Setup.deb> <output folder> <URL the folder is served at>
# Needs curl, dpkg-deb, apt-ftparchive (apt-utils) and gpg, with the signing key in gpg's keyring.
set -euo pipefail

deb=$1 out=$2 url=${3%/}
name=$(dpkg-deb --field "$deb" Package)
version=$(dpkg-deb --field "$deb" Version)
arch=$(dpkg-deb --field "$deb" Architecture)

rm -rf "$out"
mkdir -p "$out"
cp "$deb" "$out/${name}_${version}_$arch.deb"
cd "$out"

apt-ftparchive packages . > Packages
gzip -9kn Packages
# The web server's cache may hold an index of the release before for some minutes. apt asks for
# the index by its hash instead, so it never gets one that does not match the signature.
mkdir -p by-hash/SHA256 by-hash/SHA512
for index in Packages Packages.gz; do
    cp "$index" "by-hash/SHA256/$(sha256sum "$index" | cut -d' ' -f1)"
    cp "$index" "by-hash/SHA512/$(sha512sum "$index" | cut -d' ' -f1)"
done
# For the same minutes, a computer may still be sent the signature of the release before: keep the
# index and the package it leads to. (On the first run there is none.)
if curl -fsSL "$url/Packages" -o before && curl -fsSL "$url/Packages.gz" -o before.gz; then
    for index in before before.gz; do
        cp "$index" "by-hash/SHA256/$(sha256sum "$index" | cut -d' ' -f1)"
        cp "$index" "by-hash/SHA512/$(sha512sum "$index" | cut -d' ' -f1)"
    done
    sed -n 's|^Filename: \(\./\)\{0,1\}||p' before | while read -r old; do
        [ -e "$old" ] || curl -fsSL "$url/$old" -o "$old"
    done
fi
rm -f before before.gz
release=$(mktemp)
apt-ftparchive \
    -o APT::FTPArchive::Release::Origin=vuna \
    -o APT::FTPArchive::Release::Label=vuna \
    -o APT::FTPArchive::Release::Architectures="$arch" \
    -o APT::FTPArchive::Release::Acquire-By-Hash=yes \
    release . > "$release"
gpg --batch --yes --clearsign --output InRelease "$release"
gpg --batch --yes --armor --detach-sign --output Release.gpg "$release"
mv "$release" Release
chmod 644 Release

{
    printf 'Types: deb\nURIs: %s/\nSuites: ./\nArchitectures: %s\nSigned-By:\n' "$url" "$arch"
    # A field's further lines start with a space, and a dot stands for an empty one.
    gpg --batch --armor --export-options export-minimal --export | sed 's/^$/./; s/^/ /'
} > vuna.sources
echo "$name $version in $out"
