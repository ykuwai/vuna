# Contributing to vuna

Thank you for helping. Bug reports, ideas, translations and pull requests are all welcome.

## Reporting a bug

Open an issue with what you did, what you expected and what happened instead. Please include your OS and its version, the vuna version or commit, and, when a file plays wrongly, its format (the output of `ffprobe` helps). Never attach videos or photos you do not want to be public.

Security problems go through [SECURITY.md](SECURITY.md), not public issues.

## Suggesting a feature

Open an issue first and describe the situation it helps with. vuna tries to stay small and to feel like watching on a video site, so not every idea fits, and it is better to talk before you write a lot of code.

## Building

See "Install" in the [README](README.md). `cargo xtask doctor` checks your setup, and `cargo xtask help` lists the other tasks, such as synthetic test media (`cargo xtask testdata`).

## Pull requests

- Keep one change per pull request, and branch from `main`.
- Run `cargo fmt`, `cargo clippy --workspace --all-targets` and `cargo test --workspace` before you push.
- Add a test for behaviour that can be tested without a window. Most logic lives in plain functions for that reason.
- Text shown in the app goes through the translation files in `locales/`. See [docs/translating.md](docs/translating.md).
- New dependencies must have a licence compatible with GPL-3.0-or-later. Say which licence in the pull request.

## Translations

To add or improve a language, start with [docs/translating.md](docs/translating.md).

## Licence of contributions

vuna is licensed under [GPL-3.0-or-later](LICENSE). By sending a pull request you agree that your contribution is licensed under the same terms, and you confirm that you have the right to contribute it.

The terms of some app stores, such as the Mac App Store and the Microsoft Store, do not fit the GPL. So that vuna itself can still be offered there for free, you also give the vuna maintainer (GitHub user `ykuwai`) a permanent, worldwide, non-exclusive, royalty-free permission to distribute your contribution as part of vuna through such stores. Everywhere else your contribution stays under the GPL only.
