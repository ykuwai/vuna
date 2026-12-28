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

## What this build leaves out

Review guideline 2.4.5 lets only the store update an app, and lets no app download something that
adds a feature. So this build has neither the Velopack updater nor whisper.cpp with its models.
It has no lyrics lookup either (see Content rights below).
"Make subtitles" uses Apple's speech recognition, which is there on every Mac vuna runs on.

## What goes into every vuna.app

- `Resources/Licenses.txt`, the licences of the crates, the libraries, the font and the icons
  (`xtask/src/notices.rs`). About vuna opens it.
- `Resources/PrivacyInfo.xcprivacy`, Apple's privacy manifest.
- The texts of the permission questions in English and Japanese (`InfoPlist.strings`).

About vuna links to [the privacy policy](privacy.md) (guideline 5.1.1). In the sandbox it also
shows Slint's badge, which the royalty-free license asks for, and does not say that the copy is
under the GPL, because the store's terms do not fit the GPL. The maintainer may offer vuna there
under other terms ([CONTRIBUTING.md](../CONTRIBUTING.md)).

## Setting up, once

These need the Apple account of the team's Account Holder.

1. Register the App ID `dev.vuna.player` (macOS, no extra capabilities) at
   [Identifiers](https://developer.apple.com/account/resources/identifiers/list).
2. Make a **Mac Installer Distribution** certificate at
   [Certificates](https://developer.apple.com/account/resources/certificates/list). It signs the
   package. The app itself is signed with the team's Apple Distribution certificate.
3. Make a **Mac App Store Connect** profile for that App ID and certificate at
   [Profiles](https://developer.apple.com/account/resources/profiles/list) and download it.
4. In [App Store Connect](https://appstoreconnect.apple.com/apps), add a new macOS app with that
   bundle id.

## Sending a version

```bash
scripts/build-libmpv-lgpl.sh            # only after a change of its versions or brew upgrade
cargo xtask dist --app-store
scripts/mac-store-pkg.sh <profile.provisionprofile> <build number>
xcrun altool --validate-app -f dist/vuna-app-store.pkg -t macos --apiKey <id> --apiIssuer <issuer>
xcrun altool --upload-app -f dist/vuna-app-store.pkg -t macos --apiKey <id> --apiIssuer <issuer>
```

The Transporter app uploads it too. Try the build from TestFlight before sending it to review.
The texts for the store page and for the reviewer are in [app-store-listing.md](app-store-listing.md).

## Questions App Store Connect asks

- **Privacy.** "Data Not Collected". Nothing reaches the makers of vuna. The store build
  has no lyrics lookup, so no song names leave the Mac either.
- **Content rights.** No content of others: the store build leaves out the lyrics from LRCLIB (the
  `online-lyrics` feature), whose terms say nothing on the rights to the lyrics (guideline 5.2.2). Its
  Lyrics tab opens a web search in the browser instead, and takes lyrics the user copied.
- **Encryption.** vuna uses standard encryption (TLS) from its own library (rustls), not only what
  macOS brings. Apple then wants a
  [French declaration](https://developer.apple.com/help/app-store-connect/reference/app-information/export-compliance-documentation-for-encryption/)
  if the app is offered in France, and nothing otherwise. The question comes with each upload: the
  Info.plist does not answer it.
- **Countries.** Everywhere but France, for the declaration above, and mainland China, where
  App Store Connect asks for a security assessment and an AI services declaration.
- **EU.** The [trader status](https://developer.apple.com/support/upcoming-requirements/) of the
  developer has to be set for the app to be offered in the EU.
