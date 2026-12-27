//! Development tasks for vuna, run as `cargo xtask <task>`.
//!
//! Tasks are written in Rust instead of shell scripts so they behave the same
//! on Windows, macOS and Linux.

#[path = "testdata/audio.rs"]
mod audio_data;
mod deb;
mod demo_media;
mod desktop;
mod dist;
mod doctor;
#[path = "testdata/edit.rs"]
mod edit;
mod i18n;
mod icons;
mod libmpv;
mod licensing;
mod msix;
mod notices;
#[path = "testdata/photo_dupes.rs"]
mod photo_dupes;
#[path = "testdata/photo_folders.rs"]
mod photo_folders;
#[path = "testdata/photos.rs"]
mod photos;
mod scenes;
mod testdata;
mod util;

use std::process::ExitCode;

use anyhow::{Result, bail};

use crate::util::TargetOs;

const USAGE: &str = "\
Usage: cargo xtask <task> [options]

Tasks:
  testdata [--force]       Generate synthetic test media into testdata/ (needs ffmpeg)
  testdata-dupes [--force] Only the folder tree for the duplicate finder (testdata/dupes/)
  testdata-compact [--force] Only the folder tree for compact folders (testdata/compact/)
  testdata-audio [--force] Tagged songs, a podcast, an audiobook and an .lrc for vuna-audio into
                           testdata/audio/ (needs ffmpeg; also made by testdata)
  testdata-photos [--force] Synthetic pictures for vuna-image into testdata/photos/ (needs ffmpeg)
  testdata-photo-dupes [--force]
                           Pictures saved in many ways (copies, resized, other formats, turned,
                           trimmed) for the photo side of the duplicates page into
                           testdata/photo-dupes/ (needs ffmpeg)
  testdata-photo-folders [--force]
                           Folders of photos and videos for the folder pages into
                           testdata/photo-folders/ (needs ffmpeg; VUNA_MANY sets the size of many/)
  testdata-edit [--force] [--long]
                           Clips for the video cutter (long GOP, intra, TS, MKV with subtitles,
                           HEVC HDR, variable frame rate) into testdata/edit/; --long adds a
                           10 minute 1080p clip (needs ffmpeg)
  demo-media [options]     Render the landscape photos and videos for the README screenshots
                           into testdata/demo-media/ (needs Python 3 with numpy, scipy and
                           Pillow, and ffmpeg). See scripts/demo-media/README.md
  scenes <file>...         Run the chapter (scene) detector on videos and print its trace
                           (VUNA_SCENE_TRACE). Reads the files only, writes nothing
  i18n <command>           Translation tools: pot, status, check, add <code>, sync <code>
                           (cargo xtask i18n help; see docs/translating.md)
  fetch-libmpv [--force]   Windows: download libmpv into vendor/libmpv/
                           macOS/Linux: check that libmpv is installed
  doctor                   Check the development environment
  icons [--sheet <file.png>]
                           Render the app icons in assets/logo/app/ from their SVG masters
                           (PNGs, icon.ico, macos/); --sheet also writes a preview of them
  install-desktop          Linux: add vuna (release build) to the app menu and dock with its icon
  dist [--app-store]       Build the release binary and gather what runs it into dist/
                           (vuna, plus libmpv-2.dll on Windows); dist/ is emptied first.
                           macOS --app-store: vuna.app runs in the App Sandbox (the Mac App
                           Store's), signed ad hoc with its entitlements; no zip or disk image
                           (scripts/mac-store-pkg.sh then makes the package to upload)
  deb <vuna.AppImage>      Linux: wrap a packed AppImage in vuna-linux-Setup.deb beside it, which
                           Ubuntu and Debian install with a double-click (needs dpkg-deb)
  msix <folder>            Windows: the Microsoft Store's package around a release's files (vuna.exe
                           and its DLLs), into target/msix/; not signed (docs/microsoft-store.md)
  help                     Show this message

Options:
  --force                  Regenerate or re-download even if the files exist
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(task) = args.next() else {
        print!("{USAGE}");
        return Ok(());
    };
    if task == "scenes" {
        return scenes::run(args.collect());
    }
    if task == "testdata-edit" {
        return edit::run(args.collect());
    }
    if task == "i18n" {
        return i18n::run(args.collect());
    }
    if task == "icons" {
        return icons::run(args.collect());
    }
    if task == "deb" {
        return deb::run(args.collect());
    }
    if task == "msix" {
        return msix::run(args.collect());
    }
    if task == "demo-media" {
        return demo_media::run(args.collect());
    }
    let opts = Options::parse(args)?;

    match task.as_str() {
        "testdata" => testdata::run(opts.force),
        "testdata-dupes" => testdata::run_dupes(opts.force),
        "testdata-compact" => testdata::run_compact(opts.force),
        "testdata-audio" => audio_data::run(opts.force),
        "testdata-photos" => photos::run(opts.force),
        "testdata-photo-folders" => photo_folders::run(opts.force),
        "testdata-photo-dupes" => photo_dupes::run(opts.force),
        "fetch-libmpv" => libmpv::fetch(opts.target_os, opts.force),
        "install-desktop" => {
            opts.reject_force(&task)?;
            desktop::install()
        }
        "dist" => {
            opts.reject_force(&task)?;
            dist::run(opts.app_store)
        }
        "doctor" => {
            opts.reject_force(&task)?;
            doctor::run(opts.target_os)
        }
        "help" | "-h" | "--help" => {
            print!("{USAGE}");
            Ok(())
        }
        other => {
            eprint!("{USAGE}");
            bail!("unknown task `{other}`")
        }
    }
}

struct Options {
    force: bool,
    target_os: TargetOs,
    /// `dist --app-store`: the sandboxed vuna.app of the Mac App Store.
    app_store: bool,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let mut opts = Options {
            force: false,
            target_os: TargetOs::host(),
            app_store: false,
        };
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--force" | "-f" => opts.force = true,
                "--app-store" => opts.app_store = true,
                // Hidden: pretend to run on another OS, so the Windows download
                // path can be exercised from Linux or macOS.
                "--target-os" => {
                    let Some(value) = args.next() else {
                        bail!("--target-os needs a value (windows, macos, linux)");
                    };
                    opts.target_os = TargetOs::parse(&value)?;
                }
                other => {
                    eprint!("{USAGE}");
                    bail!("unknown option `{other}`")
                }
            }
        }
        Ok(opts)
    }

    fn reject_force(&self, task: &str) -> Result<()> {
        if self.force {
            bail!("`{task}` does not take --force");
        }
        Ok(())
    }
}
