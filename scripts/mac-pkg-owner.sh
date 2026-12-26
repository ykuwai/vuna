#!/usr/bin/env bash
# Makes the Mac installer that vpk built hand vuna.app to the person who installs it.
#
# A file that an installer package puts into /Applications belongs to root. The updater cannot
# replace such an app without a password, and it runs silently, so it gave up: a vuna installed
# from the package never updated itself (0.1.0 and 0.1.1). An app dragged into the folder belongs
# to the user as well.
#
# Usage: scripts/mac-pkg-owner.sh <vuna-osx-Setup.pkg>
# Signs and notarizes the package again with MAC_INSTALLER_IDENTITY, MAC_KEYCHAIN and the notary
# profile vuna-notary (release.yml), or leaves it unsigned without them.
set -euo pipefail

pkg=$1
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

pkgutil --expand "$pkg" "$tmp/open"
script=$(find "$tmp/open" -path '*/Scripts/postinstall')
[ -f "$script" ] || { echo "No postinstall in $pkg: vpk builds it differently now" >&2; exit 1; }
# Before vpk's own lines, which start vuna. $2 is the folder vuna.app went into. The person is the
# one at the screen: $USER is root when the installer was started with sudo.
{
    head -1 "$script"
    echo 'chown -R "$(stat -f %Su /dev/console)" "$2/vuna.app"'
    tail -n +2 "$script"
} > "$tmp/postinstall"
cat "$tmp/postinstall" > "$script"
pkgutil --flatten "$tmp/open" "$tmp/unsigned.pkg"

if [ -z "${MAC_INSTALLER_IDENTITY:-}" ]; then
    mv "$tmp/unsigned.pkg" "$pkg"
    exit 0
fi
productsign --timestamp --keychain "$MAC_KEYCHAIN" --sign "$MAC_INSTALLER_IDENTITY" \
    "$tmp/unsigned.pkg" "$tmp/signed.pkg"
# As in release.yml: one lost connection to Apple must not end the release.
for try in 1 2 3; do
    if xcrun notarytool submit "$tmp/signed.pkg" --wait --keychain "$MAC_KEYCHAIN" \
        --keychain-profile vuna-notary | tee "$tmp/notary.txt" &&
        grep -q 'status: Accepted' "$tmp/notary.txt"; then break; fi
    if [ "$try" = 3 ]; then exit 1; fi
    sleep 60
done
xcrun stapler staple "$tmp/signed.pkg"
mv "$tmp/signed.pkg" "$pkg"
