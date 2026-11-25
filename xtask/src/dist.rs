//! `cargo xtask dist`: build the release binary and gather what is needed to run vuna in a
//! clean `dist/` folder at the repo root (git-ignored). Only `dist/` is ever written or emptied.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::libmpv;
use crate::licensing;
use crate::util::{self, repo_root};

/// Where cargo puts the build: `CARGO_TARGET_DIR` when set (a relative one is relative to the
/// repo root, where the build runs), else `target/` in the repo.
fn target_dir(root: &Path, env: Option<std::ffi::OsString>) -> PathBuf {
    match env {
        Some(dir) if !dir.is_empty() => root.join(dir),
        _ => root.join("target"),
    }
}

/// The files that make a runnable vuna, as (source, name inside dist/).
fn payload(root: &Path, windows: bool) -> Vec<(PathBuf, &'static str)> {
    let release = target_dir(root, std::env::var_os("CARGO_TARGET_DIR")).join("release");
    if windows {
        vec![
            (release.join("vuna.exe"), "vuna.exe"),
            (libmpv::vendor_dir().join("libmpv-2.dll"), "libmpv-2.dll"),
        ]
    } else {
        vec![(release.join("vuna"), "vuna")]
    }
}

pub fn run() -> Result<()> {
    let root = repo_root();
    let windows = cfg!(windows);
    let files = payload(&root, windows);

    // Fail early, before a long build, when the Windows runtime library is missing.
    if windows && !files[1].0.is_file() {
        bail!(
            "{} not found; run `cargo xtask fetch-libmpv` first",
            util::display_rel(&files[1].0)
        );
    }
    if windows {
        licensing::check_files(
            &[&files[1].0],
            "Run `cargo xtask fetch-libmpv` to install the pinned LGPL libmpv.",
        )?;
    }

    // Cargo does nothing when the release build is up to date.
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    util::run(Command::new(cargo).current_dir(&root).args([
        "build",
        "--release",
        "-p",
        "vuna-app",
    ]))?;

    let dist = root.join("dist");
    prepare(&dist)?;
    let mut total = 0;
    for (src, name) in &files {
        if !src.is_file() {
            bail!("{} not found after the build", util::display_rel(src));
        }
        let dest = dist.join(name);
        total += fs::copy(src, &dest)
            .with_context(|| format!("copying {} to {}", src.display(), dest.display()))?;
    }

    if cfg!(target_os = "macos") {
        bundle_macos(&root, &dist)?;
    }

    println!("{}", dist.display());
    for (_, name) in &files {
        let size = fs::metadata(dist.join(name))?.len();
        println!("  {name:<14} {}", util::human_size(size));
    }
    println!("total {}", util::human_size(total));
    Ok(())
}

/// The Swift helper of Apple's speech recognition (crates/vuna-speech/build.rs).
const SPEECH_HELPER: &str = "vuna-speech-helper";

/// macOS: wraps the binary in `dist/vuna.app`: an Info.plist, the icon, libmpv and the libraries
/// it needs copied inside (`dylibbundler`, from Homebrew), and an ad hoc signature (Apple silicon
/// refuses to run what is not signed at all). It is not signed with a Developer ID or notarized,
/// so the first start asks for a right click and Open. The binary beside it stays in `dist/`.
fn bundle_macos(root: &Path, dist: &Path) -> Result<()> {
    let app = dist.join("vuna.app");
    let contents = app.join("Contents");
    let (macos, frameworks, resources) = (
        contents.join("MacOS"),
        contents.join("Frameworks"),
        contents.join("Resources"),
    );
    for dir in [&macos, &frameworks, &resources] {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    fs::copy(dist.join("vuna"), macos.join("vuna")).context("copying the binary into vuna.app")?;
    // Apple's speech recognition for "Make subtitles": the Swift helper vuna-speech's build script
    // made beside the binary. A build without swiftc has none, and the app offers Whisper only.
    let helper = target_dir(root, std::env::var_os("CARGO_TARGET_DIR"))
        .join("release")
        .join(SPEECH_HELPER);
    let helpers = contents.join("Helpers");
    if helper.is_file() {
        fs::create_dir_all(&helpers)?;
        fs::copy(&helper, helpers.join(SPEECH_HELPER)).context("copying the speech helper")?;
        util::run(
            Command::new("codesign")
                .args(["--force", "-s", "-"])
                .arg(helpers.join(SPEECH_HELPER)),
        )?;
    } else {
        println!(
            "  (no speech helper: swiftc did not build it; Apple's speech recognition is left out)"
        );
    }
    fs::write(
        contents.join("Info.plist"),
        info_plist(&workspace_version(root)?),
    )?;

    // The icon: an iconset of the macOS icon's sizes (the mark on its white plate), turned into
    // .icns by the system's own tool.
    let iconset = dist.join("vuna.iconset");
    fs::create_dir_all(&iconset)?;
    for (size, name) in [
        (16, "icon_16x16.png"),
        (32, "icon_16x16@2x.png"),
        (32, "icon_32x32.png"),
        (64, "icon_32x32@2x.png"),
        (128, "icon_128x128.png"),
        (256, "icon_128x128@2x.png"),
        (256, "icon_256x256.png"),
        (512, "icon_256x256@2x.png"),
        (512, "icon_512x512.png"),
        (1024, "icon_512x512@2x.png"),
    ] {
        let logo = root
            .join("assets/logo/app/macos")
            .join(format!("icon-{size}.png"));
        fs::copy(&logo, iconset.join(name))
            .with_context(|| format!("copying {}", logo.display()))?;
    }
    let made = Command::new("iconutil")
        .args(["-c", "icns", "-o"])
        .arg(resources.join("vuna.icns"))
        .arg(&iconset)
        .status();
    if !made.is_ok_and(|s| s.success()) {
        println!("  (no icon: iconutil did not run)");
    }
    let _ = fs::remove_dir_all(&iconset);

    // libmpv and what it links, copied into Frameworks and pointed at from the binary.
    let bundled = Command::new("dylibbundler")
        .args(["-od", "-b", "-x"])
        .arg(macos.join("vuna"))
        .arg("-d")
        .arg(&frameworks)
        .args(["-p", "@executable_path/../Frameworks/"])
        .status();
    match bundled {
        Ok(s) if s.success() => {}
        _ => bail!("dylibbundler failed or is missing (brew install dylibbundler)"),
    }
    // vuna is not GPL: what ships must be the LGPL libmpv and FFmpeg.
    licensing::check_dir(
        &frameworks,
        "Build the LGPL libmpv with scripts/build-libmpv-lgpl.sh, then run `cargo xtask dist` again.",
    )?;
    // The App Store refuses an app that links functions Apple does not publish (winit's blur
    // did, see third_party/winit/VUNA_PATCH.md): none may come back with an update.
    check_no_private_symbols(&[&macos, &helpers, &frameworks])?;
    // dylibbundler adds its rpath to a library once for every library it links, and dyld
    // refuses a library with the same LC_RPATH twice ("duplicate LC_RPATH"): keep one.
    dedupe_rpaths(&macos.join("vuna"))?;
    for entry in fs::read_dir(&frameworks)? {
        dedupe_rpaths(&entry?.path())?;
    }
    // Everything inside is signed, then the bundle. Ad hoc and without the hardened runtime: if
    // `--options runtime` is ever added, the microphone (vuna-record) also needs the
    // `com.apple.security.device.audio-input` entitlement.
    for entry in fs::read_dir(&frameworks)? {
        let path = entry?.path();
        util::run(
            Command::new("codesign")
                .args(["--force", "-s", "-"])
                .arg(&path),
        )?;
    }
    util::run(
        Command::new("codesign")
            .args(["--force", "--deep", "-s", "-"])
            .arg(&app),
    )?;
    // A zip that keeps what a browser download would lose (links, modes).
    let zip = dist.join("vuna-macOS.zip");
    util::run(
        Command::new("ditto")
            .args(["-c", "-k", "--keepParent"])
            .arg(&app)
            .arg(&zip),
    )?;
    // A disk image to open and drag to Applications: it needs no unzipping, which is what a
    // download of the zip from a browser or from GitHub's artifacts can get wrong.
    let staging = dist.join("dmg-staging");
    fs::create_dir_all(&staging)?;
    util::run(
        Command::new("ditto")
            .arg(&app)
            .arg(staging.join("vuna.app")),
    )?;
    #[cfg(unix)]
    std::os::unix::fs::symlink("/Applications", staging.join("Applications"))
        .context("linking Applications into the disk image")?;
    util::run(
        Command::new("hdiutil")
            .args([
                "create",
                "-volname",
                "vuna",
                "-ov",
                "-format",
                "UDZO",
                "-srcfolder",
            ])
            .arg(&staging)
            .arg(dist.join("vuna-macOS.dmg")),
    )?;
    let _ = fs::remove_dir_all(&staging);
    println!("  vuna.app, vuna-macOS.zip, vuna-macOS.dmg");
    Ok(())
}

/// Fails when a file in `dirs` links a private macOS function (`nm -u`).
fn check_no_private_symbols(dirs: &[&Path]) -> Result<()> {
    let mut found = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries {
            let path = entry?.path();
            let out = Command::new("nm").arg("-u").arg(&path).output()?;
            for name in private_symbols(&String::from_utf8_lossy(&out.stdout)) {
                found.push(format!("{}: {name}", path.display()));
            }
        }
    }
    if !found.is_empty() {
        bail!(
            "private macOS functions are linked (the App Store refuses them):\n  {}",
            found.join("\n  ")
        );
    }
    Ok(())
}

/// The private CoreGraphics / SkyLight functions in `nm -u` output: `CGS…` and `SLS…`, which
/// Apple does not publish (`CGShieldingWindowLevel` and the rest of `CG…` are public).
fn private_symbols(nm: &str) -> Vec<&str> {
    nm.lines()
        .map(str::trim)
        .filter(|l| {
            // `_CGShieldingWindowLevel` starts the same way: a private name goes on in capitals.
            ["_CGS", "_SLS"].iter().any(|p| {
                l.strip_prefix(p)
                    .and_then(|rest| rest.chars().next())
                    .is_some_and(|c| c.is_ascii_uppercase())
            })
        })
        .collect()
}

/// The LC_RPATH entries of a Mach-O file, in order (`otool -l`).
fn rpaths(file: &Path) -> Result<Vec<String>> {
    let out = Command::new("otool").arg("-l").arg(file).output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(parse_rpaths(&text))
}

fn parse_rpaths(otool: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut in_rpath = false;
    for line in otool.lines().map(str::trim) {
        if line.starts_with("cmd ") {
            in_rpath = line == "cmd LC_RPATH";
        } else if in_rpath && let Some(rest) = line.strip_prefix("path ") {
            found.push(rest.split(" (offset").next().unwrap_or(rest).to_owned());
        }
    }
    found
}

/// Removes the repeats of an rpath from `file`, keeping one of each.
fn dedupe_rpaths(file: &Path) -> Result<()> {
    let all = rpaths(file)?;
    let mut seen = Vec::new();
    for path in all {
        if seen.contains(&path) {
            util::run(
                Command::new("install_name_tool")
                    .args(["-delete_rpath", &path])
                    .arg(file),
            )?;
        } else {
            seen.push(path);
        }
    }
    Ok(())
}

/// The version of the `[workspace.package]` in the root Cargo.toml.
fn workspace_version(root: &Path) -> Result<String> {
    let text = fs::read_to_string(root.join("Cargo.toml"))?;
    text.lines()
        .skip_while(|l| l.trim() != "[workspace.package]")
        .find_map(|l| {
            let (k, v) = l.split_once('=')?;
            (k.trim() == "version").then(|| v.trim().trim_matches('"').to_owned())
        })
        .context("no version in [workspace.package]")
}

fn info_plist(version: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>vuna</string>
  <key>CFBundleDisplayName</key><string>vuna</string>
  <key>CFBundleExecutable</key><string>vuna</string>
  <key>CFBundleIdentifier</key><string>dev.vuna.player</string>
  <key>CFBundleIconFile</key><string>vuna</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{version}</string>
  <key>CFBundleVersion</key><string>{version}</string>
  <key>LSMinimumSystemVersion</key><string>26.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
  <key>NSLocalNetworkUsageDescription</key>
  <string>vuna looks for Chromecast devices on your home network to play a video on them.</string>
  <key>NSBonjourServices</key>
  <array><string>_googlecast._tcp</string></array>
  <key>NSAppleMusicUsageDescription</key>
  <string>vuna answers the media keys of your keyboard and headset (play, pause, next, previous). It does not read your music library.</string>
  <key>NSMicrophoneUsageDescription</key>
  <string>vuna records your voice when you re-record part of a video.</string>
  <key>NSSpeechRecognitionUsageDescription</key>
  <string>vuna makes subtitles from what is said in a video, on this Mac, when you ask it to.</string>
  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeName</key><string>Video and photos</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key>
      <array><string>public.movie</string><string>public.audiovisual-content</string><string>public.image</string></array>
    </dict>
  </array>
</dict>
</plist>
"#
    )
}

/// Makes `dist` an empty folder: creates it, or empties what an earlier run left. Nothing
/// outside `dist` is touched, and a `dist` that is a link or a file is refused rather than
/// followed.
fn prepare(dist: &Path) -> Result<()> {
    match fs::symlink_metadata(dist) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(dist).with_context(|| format!("creating {}", dist.display()))?;
        }
        Err(e) => return Err(e).with_context(|| format!("looking at {}", dist.display())),
        Ok(meta) if meta.is_dir() => empty(dist)?,
        Ok(_) => bail!(
            "{} exists and is not a plain folder; remove it yourself first",
            util::display_rel(dist)
        ),
    }
    Ok(())
}

/// Removes everything inside `dir`. Links are removed as links, never followed.
///
/// On Windows a program that is running (and a DLL it has loaded) cannot be deleted, but it can
/// be renamed: it is put aside as `name.old-N` and the new one takes its place, so vuna can stay
/// open while the next build is made. Close it and start it again to run the new one. The
/// leftovers are removed the next time, once the old program has been closed.
fn empty(dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        let meta = fs::symlink_metadata(&path)?;
        let result = if meta.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        let Err(err) = result else { continue };
        let leftover = path
            .extension()
            .is_some_and(|e| e.to_string_lossy().starts_with("old-"));
        if cfg!(windows) && err.kind() == std::io::ErrorKind::PermissionDenied && meta.is_file() {
            // A leftover that is still in use stays where it is; anything else is put aside.
            if !leftover {
                set_aside(&path).with_context(|| {
                    format!(
                        "moving {} out of the way (is it still running?)",
                        path.display()
                    )
                })?;
            }
            continue;
        }
        return Err(err).with_context(|| {
            format!(
                "removing {} (is vuna from an earlier dist still running?)",
                path.display()
            )
        });
    }
    Ok(())
}

/// Renames `path` to `path.old-N` for the first N that is free.
fn set_aside(path: &Path) -> std::io::Result<()> {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    for n in 0..100 {
        let to = path.with_file_name(format!("{name}.old-{n}"));
        if !to.exists() {
            return fs::rename(path, &to);
        }
    }
    Err(std::io::Error::other(
        "too many leftovers of earlier builds",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_workspace_version_goes_into_the_plist() {
        let root = crate::util::repo_root();
        let v = workspace_version(&root).unwrap();
        assert!(info_plist(&v).contains(&format!("<string>{v}</string>")));
        assert!(info_plist(&v).contains("_googlecast._tcp"));
        // The libraries copied in are built for macOS 26: the app says so.
        assert!(info_plist(&v).contains("<key>LSMinimumSystemVersion</key><string>26.0</string>"));
        // Without it macOS ends the app the moment vuna-record opens the microphone.
        assert!(info_plist(&v).contains("<key>NSMicrophoneUsageDescription</key>"));
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vuna-dist-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn prepare_creates_and_empties_only_the_folder() {
        let base = scratch("empty");
        let dist = base.join("dist");
        let neighbour = base.join("keep.txt");
        fs::write(&neighbour, "x").unwrap();
        prepare(&dist).unwrap();
        fs::create_dir_all(dist.join("old/deeper")).unwrap();
        fs::write(dist.join("old/deeper/f"), "x").unwrap();
        fs::write(dist.join("vuna"), "x").unwrap();
        prepare(&dist).unwrap();
        assert!(dist.is_dir());
        assert_eq!(fs::read_dir(&dist).unwrap().count(), 0);
        assert!(neighbour.is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn prepare_does_not_follow_links() {
        let base = scratch("link");
        let elsewhere = base.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("precious"), "x").unwrap();
        // dist itself a link: refused.
        let dist = base.join("dist");
        std::os::unix::fs::symlink(&elsewhere, &dist).unwrap();
        assert!(prepare(&dist).is_err());
        assert!(elsewhere.join("precious").is_file());
        // A link inside dist is removed as a link, its target stays.
        fs::remove_file(&dist).unwrap();
        fs::create_dir(&dist).unwrap();
        std::os::unix::fs::symlink(&elsewhere, dist.join("inside")).unwrap();
        prepare(&dist).unwrap();
        assert_eq!(fs::read_dir(&dist).unwrap().count(), 0);
        assert!(elsewhere.join("precious").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    /// A running program cannot be deleted on Windows, but dist/ is still made ready: it is put
    /// aside, so vuna can stay open while the next build is made.
    #[cfg(windows)]
    #[test]
    fn prepare_puts_a_running_program_aside() {
        let base = scratch("running");
        let dist = base.join("dist");
        fs::create_dir_all(&dist).unwrap();
        let ping = Path::new(&std::env::var("SystemRoot").unwrap()).join("System32/PING.EXE");
        fs::copy(&ping, dist.join("vuna.exe")).unwrap();
        let mut running = Command::new(dist.join("vuna.exe"))
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let result = prepare(&dist);
        let _ = running.kill();
        let _ = running.wait();
        result.unwrap();
        assert!(!dist.join("vuna.exe").exists());
        assert!(dist.join("vuna.exe.old-0").is_file());
        // Once the old program is closed, the next run removes what was left.
        prepare(&dist).unwrap();
        assert_eq!(fs::read_dir(&dist).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_file_called_dist_is_refused() {
        let base = scratch("file");
        let dist = base.join("dist");
        fs::write(&dist, "x").unwrap();
        assert!(prepare(&dist).is_err());
        assert!(dist.is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn target_dir_follows_the_environment() {
        let root = Path::new("/r");
        assert_eq!(target_dir(root, None), Path::new("/r/target"));
        assert_eq!(target_dir(root, Some("".into())), Path::new("/r/target"));
        assert_eq!(target_dir(root, Some("out".into())), Path::new("/r/out"));
        assert_eq!(target_dir(root, Some("/abs".into())), Path::new("/abs"));
    }

    #[test]
    fn only_the_unpublished_window_server_functions_count_as_private() {
        let nm =
            "_CGShieldingWindowLevel\n_CGSMainConnectionID\n_SLSSetWindowAlpha\n_objc_msgSend\n";
        assert_eq!(
            private_symbols(nm),
            ["_CGSMainConnectionID", "_SLSSetWindowAlpha"]
        );
    }

    #[test]
    fn rpaths_are_read_from_otool_output_and_repeats_kept_in_order() {
        let text = "Load command 9\n          cmd LC_LOAD_DYLIB\n         path /not/an/rpath (offset 24)\nLoad command 10\n          cmd LC_RPATH\n      cmdsize 48\n         path @executable_path/../Frameworks/ (offset 12)\nLoad command 11\n          cmd LC_RPATH\n      cmdsize 48\n         path @executable_path/../Frameworks/ (offset 12)\n";
        assert_eq!(
            parse_rpaths(text),
            [
                "@executable_path/../Frameworks/",
                "@executable_path/../Frameworks/"
            ]
        );
    }

    #[test]
    fn payload_is_the_executable_plus_libmpv_on_windows_only() {
        let root = Path::new("/r");
        let unix: Vec<_> = payload(root, false).into_iter().map(|p| p.1).collect();
        assert_eq!(unix, ["vuna"]);
        let win: Vec<_> = payload(root, true).into_iter().map(|p| p.1).collect();
        assert_eq!(win, ["vuna.exe", "libmpv-2.dll"]);
    }
}
