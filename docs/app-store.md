# vuna in the Mac App Store

`cargo xtask dist --app-store` makes `dist/vuna.app` the way the Mac App Store needs it to run: in
the App Sandbox. It is signed ad hoc, which is enough to try it on this Mac, not to send it to
the store. The plain `cargo xtask dist` is unchanged (no sandbox, zip and disk image).

## What the sandbox changes

- **Files.** vuna may open its own container, Movies, Music, Pictures and Downloads, and what the
  user picked in a dialog, opened from the Finder or dropped on a window. Those are kept as
  security-scoped bookmarks in `folder-access.json` in the profile's data folder and opened again
  at every start (`crates/vuna-app/src/access.rs`). Other folders (the Desktop, Documents,
  external disks) need the user to pick or drop them once.
- **A file opened on its own.** Its folder stays closed: the subtitles beside it, the other
  videos of the folder and what vuna writes beside a file do not work. A note at the top of the
  video offers the folder ("Allow…" opens the folder dialog on it, "Not now" stops asking until
  the next start); once picked, the side list and the player's subtitles look again
  (`crates/vuna-app/src/app/folder_access.rs`, `ui/folder_access.slint`).
- **Programs.** Only the ones inside vuna.app run: the bundled LGPL ffmpeg and ffprobe and the
  speech helper. An ffmpeg from Homebrew or a path set in the editor's settings is not used, so
  smart cuts and joins use Apple's encoder and 10-bit HEVC exact export is not there.
- **The profile** lives in the container (`~/Library/Containers/dev.vuna.player/Data`), so a copy
  from the store starts with a fresh library next to a direct-download copy.

Entitlements are in `xtask/src/dist.rs` (`APP_ENTITLEMENTS`, `HELPER_ENTITLEMENTS`); the helpers
only inherit the app's sandbox, and the build reads back what each part was signed with.

## Trying it without touching the real profile

Copy `dist/vuna.app` somewhere, give the copy another bundle id (`PlistBuddy -c "Set
:CFBundleIdentifier dev.vuna.sandboxtest"`), sign the helpers and then the app again with the
same entitlements, and start it. It gets a container of its own. Denials show with
`log show --last 10m --predicate 'eventMessage BEGINSWITH "Sandbox:"'`.

## What the owner does to send it to the store

These need the owner's Apple account and are not done by the build:

1. In App Store Connect, register the bundle id `dev.vuna.player` and create the app.
2. Make a Mac App Store provisioning profile for it, and a **Mac Installer Distribution**
   certificate (the Apple Distribution certificate signs the app; the installer certificate
   signs the package).
3. Sign with the Apple Distribution identity instead of `-`, with the entitlements above plus
   `com.apple.application-identifier` and `com.apple.developer.team-identifier` from the profile,
   and put the profile in `Contents/embedded.provisionprofile`.
4. `productbuild --component vuna.app /Applications --sign "3rd Party Mac Developer Installer: …"
   vuna.pkg`, then upload with Transporter.

The licence key unlock has to become In-App Purchase before review: the store does not take
apps that unlock features with a key bought elsewhere.
