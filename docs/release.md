# Releasing vuna

A release is one tag. Everything else is done by `.github/workflows/release.yml`.

1. Raise `version` in the root `Cargo.toml` and write the text of the release in
   `docs/releases/<version>.md`, in a pull request of its own. Rehearse it: run the `release`
   workflow by hand on the branch (Actions, release, Run workflow). It builds, packs and starts
   the three packages, keeps them as artifacts for a week and publishes nothing. Then merge.
2. On the Mac, tag the merge and push the tag (`git tag v0.1.0 && git push origin v0.1.0`). The
   workflow refuses a tag that differs from `Cargo.toml`.
3. The workflow builds vuna on Windows, macOS and Linux, packs each with
   [Velopack](https://github.com/velopack/velopack) and checks that each starts. When all three
   are packed it uploads them to a draft release and publishes it. A draft is invisible to installed copies, so nobody is
   offered a release that is missing a system.

## What people get

| System | Download | Updates |
| --- | --- | --- |
| Windows | a `Setup.exe` that installs for the user alone (no administrator) | vuna itself |
| macOS 26 or later, Apple silicon | a `Setup.pkg` | vuna itself |
| Linux | an AppImage (needs the system's libmpv 2, `libmpv2` on Ubuntu 24.04 and later) | vuna itself |

The Mac App Store and the Microsoft Store build from the same sources and update through the
store. Their copies have no Velopack updater, so the update settings say so and nothing is
checked.

## How an installed copy updates

`crates/vuna-update` checks the releases of this repository when vuna starts and every four hours,
downloads the new version in the background (only the difference when a delta package exists),
and swaps it in after vuna exits. A button in the toolbar offers to restart at once; the video on
show opens again where it was. Settings, Updates offers Automatically (the default), Ask first and
Never. A check reads the list of releases and sends nothing else.

## Signing (not yet)

- Windows: apply to [SignPath Foundation](https://signpath.org/) after the first release, then add
  its signing step to the Windows job. Until then SmartScreen warns on the first start.
- macOS: the Developer ID certificate and an App Store Connect API key go into the repository's
  secrets, and `vpk pack` gets `--signAppIdentity`, `--signInstallIdentity` and `--notaryProfile`.
  Until then the app is signed ad hoc and the first open of
  the installer has to be allowed in System Settings, Privacy & Security.
