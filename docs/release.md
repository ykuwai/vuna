# Releasing vuna

A release is one tag. Everything else is done by `.github/workflows/release.yml`.

1. Raise `version` in the root `Cargo.toml` and write the text of the release in
   `docs/releases/<version>.md`, in a pull request of its own. The `release` workflow then
   rehearses on it: it builds, packs and starts the three packages, keeps them as artifacts for a
   week and publishes nothing. Merge when it passes.
2. On the Mac, tag the merge and push the tag (`git tag v0.1.0 && git push origin v0.1.0`). The
   workflow refuses a tag that differs from `Cargo.toml`.
3. The workflow builds vuna on Windows, macOS and Linux, packs each with
   [Velopack](https://github.com/velopack/velopack) and checks that each starts. When all three
   are packed, `scripts/publish-release.sh` uploads them to drafts and publishes those. A draft is
   invisible to installed copies, so nobody is offered a release that is missing a system.

There are two releases for a version. `v<version>` is the one people see and has only the
installers. `updates-v<version>` has the files that installed copies update from, is never the
latest release, and replaces the one of the version before. Do not delete it or make it a
prerelease: installed copies would stop finding updates.

GitHub's Macs are often all taken, and a Mac job that gets none within 15 minutes is cancelled.
`.github/workflows/retry-queued-mac.yml` runs it again until it gets one, so leave such a run
alone. If that gives up too (20 attempts or six hours), use `gh run rerun <run id> --failed`.

## What people get

| System | Download | Updates |
| --- | --- | --- |
| Windows | a `Setup.exe` that installs for the user alone (no administrator) | vuna itself |
| macOS 26 or later, Apple silicon | a `Setup.pkg` | vuna itself |
| Linux, Ubuntu 24.04 or later and relatives | `vuna-linux-Setup.deb`, installed with a double-click together with libmpv 2 | vuna itself |
| The same, from a terminal | `sudo apt install vuna`, from the apt repository below | vuna itself, and `apt upgrade` |
| Linux, others | an AppImage (needs the system's libmpv 2) | vuna itself |

The Mac App Store and the Microsoft Store build from the same sources and update through the
store ([docs/app-store.md](app-store.md) for Apple). Their copies have no Velopack updater, so the update settings say so and nothing is
checked.

## How an installed copy updates

`crates/vuna-update` checks the releases of this repository when vuna starts and every four hours,
downloads the new version in the background (only the difference when a delta package exists),
and swaps it in after vuna exits. A button in the toolbar offers to restart at once; the video on
show opens again where it was. Settings, Updates offers Automatically (the default), Ask first and
Never. A check reads the list of releases and sends nothing else.

On a Mac the updater can replace only an app that belongs to the user, and an installer package
leaves its files to root. `scripts/mac-pkg-owner.sh` changes vpk's package so that it hands the app
over. For an app that belongs to somebody else, "Restart to update" asks for a password.

On Windows, people see the window of `crates/vuna-setup`. Velopack's own Setup.exe is inside it and
does the installing without a word (`--silent`), so the workflow builds that crate after `vpk pack`
and puts it in the place of vpk's Setup.exe. Velopack would ask before it replaces a vuna that is
there. Ours updates an older one without a question, and asks only when this version or a newer one
is there, or when vuna is open. `scripts/check-setup.ps1` goes through all of that in the `window`
job and keeps pictures of the window as the artifact `installer-pictures`. `vuna-win-Setup.exe
--silent` installs without the window. Installed copies do not update through it.

`.github/workflows/update-check.yml` installs the previous release on Ubuntu and macOS after each
release and checks that it updates itself.

The Debian package (`cargo xtask deb`, `xtask/src/deb.rs`) holds the same AppImage. Its
`/usr/bin/vuna` starts a copy in `~/.local/share/vuna-app/`, made on the first start, because the
updater can replace a file of the user's without a password but not one of root's. Removing the
package leaves that copy behind.

## The apt repository

`https://ykuwai.github.io/vuna/apt/` is an apt repository on GitHub Pages with the Debian package
of the latest release. `.github/workflows/apt.yml` makes it again after each release
(`scripts/apt-repo.sh`), installs vuna from it with apt, and publishes it only if that worked. If
it failed, run it again by hand (`gh workflow run apt.yml`): it always takes the latest release.

People add it with one file, `vuna.sources`, which holds the address and the public key. So the key
must stay the same: with another one, apt refuses the updates of everybody who added the
repository, until they download the file again.

- The secret `APT_SIGNING_KEY` holds the private key (`gpg --armor --export-secret-keys`), which has
  no password and does not run out. The maintainer keeps a copy outside GitHub.
- Under Settings, Pages, the source has to be "GitHub Actions".
- GitHub Pages replaces the whole site each time. Anything else that is to be on it, such as a
  website, has to be published by the same workflow.

## Signing

- macOS: `vuna.app` and the installer are signed with Developer ID certificates and notarized.
  The repository's secrets hold what that needs. A release stops without them.
  - `MAC_CERTIFICATES_P12` the Developer ID Application and Developer ID Installer certificates
    with their keys, exported together from Keychain Access as a `.p12`, in base64
  - `MAC_CERTIFICATES_PASSWORD` the password of that export
  - `MAC_NOTARY_KEY_P8`, `MAC_NOTARY_KEY_ID` and `MAC_NOTARY_ISSUER_ID` a team API key from App
    Store Connect (Users and Access, Integrations) with the Developer role
  - The certificates run out on 21 January 2028. Make new ones as the team's Account Holder and
    replace the first two secrets before then. Releases already out keep working.
- Windows, the download from GitHub: not yet. Apply to [SignPath Foundation](https://signpath.org/),
  then add its signing step to the Windows job. SignPath asks for a
  [code signing policy](code-signing-policy.md), linked from the README and from the notes of each release. A signature puts a name in the place of "Unknown
  publisher", but SmartScreen goes on warning until enough people have installed vuna.
- Windows, the Microsoft Store: Microsoft signs it, and there is no warning
  ([microsoft-store.md](microsoft-store.md)).
