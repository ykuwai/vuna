#!/usr/bin/env bash
# Makes the package the Mac App Store takes from what `cargo xtask dist --app-store` left in dist/:
# signs vuna.app with the Apple Distribution certificate and the provisioning profile, and wraps
# it in a signed installer package. Nothing is uploaded (docs/app-store.md says how).
#
#   scripts/mac-store-pkg.sh <profile.provisionprofile> <build number> [output.pkg]
#
# Every upload of the same version needs a higher build number. The two certificates are found in
# the keychain by the team of the profile.
set -euo pipefail

if [[ $# -lt 2 ]]; then
    sed -n '2,10s/^# \{0,1\}//p' "$0" >&2
    exit 2
fi
PROFILE=$1
BUILD=$2
ROOT=$(cd "$(dirname "$0")/.." && pwd)
SOURCE=$ROOT/dist/vuna.app
PKG=${3:-$ROOT/dist/vuna-app-store.pkg}
[[ $BUILD =~ ^[1-9][0-9]*$ ]] || { echo "the build number has to be a whole number" >&2; exit 2; }
[[ -d $SOURCE ]] || { echo "no dist/vuna.app: run cargo xtask dist --app-store first" >&2; exit 1; }

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
buddy() { /usr/libexec/PlistBuddy -c "$1" "$2"; }

# What the profile is for.
security cms -D -i "$PROFILE" -o "$WORK/profile.plist"
APP_ID=$(buddy "Print :Entitlements:com.apple.application-identifier" "$WORK/profile.plist" 2> /dev/null) || {
    echo "$PROFILE is not a profile for macOS: make a Mac App Store Connect one" >&2
    exit 1
}
TEAM=$(buddy "Print :Entitlements:com.apple.developer.team-identifier" "$WORK/profile.plist")
BUNDLE_ID=$(buddy "Print :CFBundleIdentifier" "$SOURCE/Contents/Info.plist")
if [[ $APP_ID != *".$BUNDLE_ID" ]]; then
    echo "the profile is for $APP_ID, the app is $BUNDLE_ID" >&2
    exit 1
fi
if buddy "Print :ProvisionedDevices" "$WORK/profile.plist" > /dev/null 2>&1; then
    echo "this profile is for development: make a Mac App Store Connect one" >&2
    exit 1
fi

# identity <name>: the SHA-1 of the team's certificate of that kind, or nothing.
identity() {
    security find-identity -v | grep -E "\"($1): .*\($TEAM\)\"" | awk 'NR == 1 { print $2 }' || true
}
SIGN=$(identity "Apple Distribution|3rd Party Mac Developer Application")
SIGN_PKG=$(identity "3rd Party Mac Developer Installer|Mac Installer Distribution")
[[ -n $SIGN ]] || { echo "no Apple Distribution certificate of $TEAM in the keychain" >&2; exit 1; }
[[ -n $SIGN_PKG ]] || { echo "no Mac Installer Distribution certificate of $TEAM in the keychain" >&2; exit 1; }

APP=$WORK/vuna.app
ditto "$SOURCE" "$APP"
# The app has to be in the sandbox: dist without --app-store makes one that is not.
codesign -d --entitlements - --xml "$APP" > "$WORK/app.plist" 2> /dev/null
if [[ $(buddy "Print :com.apple.security.app-sandbox" "$WORK/app.plist" 2> /dev/null) != true ]]; then
    echo "dist/vuna.app is not the App Store's: run cargo xtask dist --app-store" >&2
    exit 1
fi
buddy "Add :com.apple.application-identifier string $APP_ID" "$WORK/app.plist"
buddy "Add :com.apple.developer.team-identifier string $TEAM" "$WORK/app.plist"

buddy "Set :CFBundleVersion $BUILD" "$APP/Contents/Info.plist"
cp "$PROFILE" "$APP/Contents/embedded.provisionprofile"
# App Store Connect refuses files that still carry the mark of a download.
xattr -cr "$APP"
chmod -R u+w,go+rX "$APP"

# From the inside out, as xtask does. The helpers keep their own two entitlements.
for library in "$APP"/Contents/Frameworks/*; do
    codesign --force --timestamp -s "$SIGN" "$library"
done
for helper in "$APP"/Contents/Helpers/*; do
    codesign --force --timestamp --preserve-metadata=entitlements \
        -i "$BUNDLE_ID.$(basename "$helper")" -s "$SIGN" "$helper"
done
codesign --force --timestamp --entitlements "$WORK/app.plist" -s "$SIGN" "$APP"
codesign --verify --deep --strict --verbose=2 "$APP"

rm -f "$PKG"
productbuild --sign "$SIGN_PKG" --component "$APP" /Applications "$PKG"
pkgutil --check-signature "$PKG"
echo "$PKG ($BUNDLE_ID, version $(buddy "Print :CFBundleShortVersionString" "$APP/Contents/Info.plist"), build $BUILD)"
