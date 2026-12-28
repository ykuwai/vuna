//! `cargo xtask dist`: build the release binary and gather what is needed to run vuna in a
//! clean `dist/` folder at the repo root (git-ignored). Only `dist/` is ever written or emptied.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::libmpv;
use crate::licensing;
use crate::notices;
use crate::util::{self, repo_root};

/// Where cargo puts the build: `CARGO_TARGET_DIR` when set (a relative one is relative to the
/// repo root, where the build runs), else `target/` in the repo.
fn target_dir(root: &Path, env: Option<std::ffi::OsString>) -> PathBuf {
    match env {
        Some(dir) if !dir.is_empty() => root.join(dir),
        _ => root.join("target"),
    }
}

/// What the App Store's vuna is built with: not the self update (the store updates it, and review
/// guideline 2.4.5 allows no other way) nor whisper.cpp, whose models are downloads that add a
/// feature (2.4.5 too). "Make subtitles" uses Apple's speech recognition there.
/// Nor the lyrics lookup: an app may only show what another service's terms clearly let it (5.2.2).
const APP_STORE_FEATURES: [&str; 3] = ["--no-default-features", "--features", "edit"];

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

pub fn run(app_store: bool) -> Result<()> {
    let root = repo_root();
    let windows = cfg!(windows);
    if app_store && !cfg!(target_os = "macos") {
        bail!("--app-store makes the Mac App Store's vuna.app: run it on macOS");
    }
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
    let features: &[&str] = if app_store { &APP_STORE_FEATURES } else { &[] };
    util::run(
        Command::new(cargo)
            .current_dir(&root)
            .args(["build", "--release", "-p", "vuna-app"])
            .args(features),
    )?;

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
        bundle_macos(&root, &dist, app_store, features)?;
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
/// Where scripts/build-libmpv-lgpl.sh puts the LGPL libmpv and FFmpeg.
const LGPL_DIR: &str = "vendor/mpv-lgpl";

/// macOS: wraps the binary in `dist/vuna.app`: an Info.plist, the icon, libmpv and the libraries
/// it needs copied inside (`dylibbundler`, from Homebrew), and an ad hoc signature (Apple silicon
/// refuses to run what is not signed at all). It is not signed with a Developer ID or notarized,
/// so the first start asks for a right click and Open. The binary beside it stays in `dist/`.
///
/// With `app_store` the app runs in the App Sandbox, as the Mac App Store requires: it is signed
/// with [`APP_ENTITLEMENTS`] and its helpers with [`HELPER_ENTITLEMENTS`], and no zip or disk
/// image is made (the store takes an installer package, made with the owner's own certificates).
fn bundle_macos(root: &Path, dist: &Path, app_store: bool, features: &[&str]) -> Result<()> {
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
    } else {
        println!(
            "  (no speech helper: swiftc did not build it; Apple's speech recognition is left out)"
        );
    }
    // The editor's ffmpeg and ffprobe: the LGPL FFmpeg's own programs, so editing works on a Mac
    // without Homebrew and inside the App Store's sandbox. The editor looks in Helpers before
    // anywhere else (vuna-videoedit's ffmpeg/locate.rs).
    let tools = ffmpeg_tools(&root.join(LGPL_DIR));
    if tools.is_empty() {
        println!(
            "  (no ffmpeg in vuna.app: run scripts/build-libmpv-lgpl.sh again to build it; the \
             editor will look for one installed on the Mac)"
        );
    } else {
        fs::create_dir_all(&helpers)?;
        for (source, name) in &tools {
            fs::copy(source, helpers.join(name))
                .with_context(|| format!("copying {}", source.display()))?;
        }
        let copied: Vec<PathBuf> = tools.iter().map(|(_, n)| helpers.join(n)).collect();
        licensing::check_files(
            &copied.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
            "Build them with scripts/build-libmpv-lgpl.sh, then run `cargo xtask dist` again.",
        )?;
        write_ffmpeg_notice(root, &resources)?;
    }
    fs::write(
        contents.join("Info.plist"),
        info_plist(&workspace_version(root)?),
    )?;
    fs::write(resources.join("PrivacyInfo.xcprivacy"), PRIVACY_MANIFEST)?;
    let english = "/* The English texts are in Info.plist. */\n";
    for (language, texts) in [("en", english), ("ja", JAPANESE_INFO)] {
        let dir = resources.join(format!("{language}.lproj"));
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("InfoPlist.strings"), texts)?;
    }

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
    let mut bundler = Command::new("dylibbundler");
    bundler.args(["-od", "-b", "-x"]).arg(macos.join("vuna"));
    // The programs in Helpers load the same FFmpeg libraries, from Frameworks too.
    for (_, name) in &tools {
        bundler.arg("-x").arg(helpers.join(name));
    }
    let bundled = bundler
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
    notices::write(
        root,
        features,
        &frameworks,
        app_store,
        &resources.join("Licenses.txt"),
    )?;
    // The App Store refuses an app that links functions Apple does not publish (winit's blur
    // did, see third_party/winit/VUNA_PATCH.md): none may come back with an update.
    check_no_private_symbols(&[&macos, &helpers, &frameworks])?;
    // dylibbundler adds its rpath to a library once for every library it links, and dyld
    // refuses a library with the same LC_RPATH twice ("duplicate LC_RPATH"): keep one.
    dedupe_rpaths(&macos.join("vuna"))?;
    for (_, name) in &tools {
        dedupe_rpaths(&helpers.join(name))?;
    }
    for entry in fs::read_dir(&frameworks)? {
        dedupe_rpaths(&entry?.path())?;
    }
    // Signed from the inside out, each part once: the libraries, the helpers, then the bundle.
    // `--deep` on the bundle would sign the helpers again without their entitlements. Ad hoc
    // and without the hardened runtime: if `--options runtime` is ever added, the microphone
    // (vuna-record) also needs `com.apple.security.device.audio-input` outside the sandbox.
    let plists = dist.join("entitlements");
    let (app_plist, helper_plist) = if app_store {
        fs::create_dir_all(&plists)?;
        let (app, helper) = (plists.join("vuna.plist"), plists.join("helper.plist"));
        fs::write(&app, APP_ENTITLEMENTS)?;
        fs::write(&helper, HELPER_ENTITLEMENTS)?;
        (Some(app), Some(helper))
    } else {
        (None, None)
    };
    for entry in fs::read_dir(&frameworks)? {
        sign(&entry?.path(), None)?;
    }
    if let Ok(entries) = fs::read_dir(&helpers) {
        for entry in entries {
            sign(&entry?.path(), helper_plist.as_deref())?;
        }
    }
    sign(&app, app_plist.as_deref())?;
    let _ = fs::remove_dir_all(&plists);
    if app_store {
        check_entitlements(&app, &helpers)?;
        println!("  vuna.app (App Sandbox, signed ad hoc: for testing, not for the store as is)");
        return Ok(());
    }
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

/// What the sandboxed vuna.app may do (`dist --app-store`). Files: the ones the user picks,
/// opens or drops, kept for later launches with app-scoped bookmarks, and the Movies, Music,
/// Pictures and Downloads folders, where videos, songs, photos and saved frames usually are.
/// Network: lyrics and speech models (client), the MCP and single-instance ports on 127.0.0.1
/// and the server a Chromecast or TV plays from (server). The microphone re-records voice.
const APP_ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.app-sandbox</key><true/>
  <key>com.apple.security.files.user-selected.read-write</key><true/>
  <key>com.apple.security.files.bookmarks.app-scope</key><true/>
  <key>com.apple.security.assets.movies.read-write</key><true/>
  <key>com.apple.security.assets.music.read-write</key><true/>
  <key>com.apple.security.assets.pictures.read-write</key><true/>
  <key>com.apple.security.files.downloads.read-write</key><true/>
  <key>com.apple.security.network.client</key><true/>
  <key>com.apple.security.network.server</key><true/>
  <key>com.apple.security.device.audio-input</key><true/>
</dict>
</plist>
"#;

/// The helpers (ffmpeg, ffprobe, the speech helper) run in vuna's own sandbox and may do only
/// what it may: App Review refuses a helper with entitlements of its own.
const HELPER_ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.app-sandbox</key><true/>
  <key>com.apple.security.inherit</key><true/>
</dict>
</plist>
"#;

/// Signs one file or bundle ad hoc, with `entitlements` when given.
fn sign(path: &Path, entitlements: Option<&Path>) -> Result<()> {
    let mut cmd = Command::new("codesign");
    cmd.args(["--force", "-s", "-"]);
    if let Some(plist) = entitlements {
        cmd.arg("--entitlements").arg(plist);
    }
    util::run(cmd.arg(path))
}

/// Reads back what the app and each helper were signed with: exactly the entitlements meant
/// for them, so a later change to the signing can not quietly drop the sandbox.
fn check_entitlements(app: &Path, helpers: &Path) -> Result<()> {
    let mut parts = vec![(app.to_path_buf(), APP_ENTITLEMENTS)];
    if let Ok(entries) = fs::read_dir(helpers) {
        for entry in entries {
            parts.push((entry?.path(), HELPER_ENTITLEMENTS));
        }
    }
    for (path, meant) in parts {
        let out = Command::new("codesign")
            .args(["-d", "--entitlements", "-", "--xml"])
            .arg(&path)
            .output()?;
        let got = entitlement_keys(&String::from_utf8_lossy(&out.stdout));
        let want = entitlement_keys(meant);
        if got != want {
            bail!(
                "{} is signed with {got:?}, not {want:?}",
                util::display_rel(&path)
            );
        }
    }
    Ok(())
}

/// The keys of an entitlements plist, sorted.
fn entitlement_keys(plist: &str) -> Vec<String> {
    let mut keys: Vec<String> = plist
        .split("<key>")
        .skip(1)
        .filter_map(|rest| rest.split_once("</key>").map(|(k, _)| k.trim().to_owned()))
        .collect();
    keys.sort();
    keys
}

/// The LGPL FFmpeg's `ffmpeg` and `ffprobe` (scripts/build-libmpv-lgpl.sh), as (source, name);
/// none unless both are there.
fn ffmpeg_tools(lgpl: &Path) -> Vec<(PathBuf, &'static str)> {
    let tools: Vec<(PathBuf, &'static str)> = ["ffmpeg", "ffprobe"]
        .into_iter()
        .map(|name| (lgpl.join("bin").join(name), name))
        .collect();
    if tools.iter().all(|(p, _)| p.is_file()) {
        tools
    } else {
        Vec::new()
    }
}

/// What the LGPL asks of a copy of FFmpeg given away (section 6): its licence, what it was built
/// from, and where its source is. Written into Resources/FFmpeg.
fn write_ffmpeg_notice(root: &Path, resources: &Path) -> Result<()> {
    let built_from =
        fs::read_to_string(root.join(LGPL_DIR).join("BUILT-FROM.txt")).unwrap_or_default();
    let dir = resources.join("FFmpeg");
    fs::create_dir_all(&dir)?;
    // The licence text, from the very archive FFmpeg was built from.
    if let Some(version) = ffmpeg_version(&built_from) {
        let archive = root
            .join("vendor/archives")
            .join(format!("ffmpeg-{version}.tar.xz"));
        let text = Command::new("tar")
            .arg("-xOf")
            .arg(&archive)
            .arg(format!("ffmpeg-{version}/COPYING.LGPLv2.1"))
            .output()
            .with_context(|| format!("reading the licence from {}", archive.display()))?;
        if !text.status.success() || text.stdout.is_empty() {
            bail!("no COPYING.LGPLv2.1 in {}", archive.display());
        }
        fs::write(dir.join("COPYING.LGPLv2.1"), text.stdout)?;
    } else {
        bail!("vendor/mpv-lgpl/BUILT-FROM.txt does not say which FFmpeg was built");
    }
    fs::write(dir.join("README.txt"), ffmpeg_readme(&built_from))?;
    Ok(())
}

/// The FFmpeg version in BUILT-FROM.txt's `FFmpeg 9.0.2 (sha256 ...)` line.
fn ffmpeg_version(built_from: &str) -> Option<&str> {
    built_from
        .lines()
        .find_map(|l| l.strip_prefix("FFmpeg "))
        .and_then(|rest| rest.split_whitespace().next())
}

fn ffmpeg_readme(built_from: &str) -> String {
    format!(
        "vuna comes with FFmpeg (https://ffmpeg.org): the libraries in Contents/Frameworks and the \
         ffmpeg and ffprobe programs in Contents/Helpers.\n\
         \n\
         This FFmpeg is licensed under the GNU Lesser General Public License, version 2.1 or later \
         (COPYING.LGPLv2.1 beside this file). It was configured without --enable-gpl and \
         --enable-nonfree. The source it was built from is the unchanged release archive from \
         ffmpeg.org named below; a copy is available from the makers of vuna on request.\n\
         \n\
         {built_from}"
    )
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
pub fn workspace_version(root: &Path) -> Result<String> {
    let text = fs::read_to_string(root.join("Cargo.toml"))?;
    text.lines()
        .skip_while(|l| l.trim() != "[workspace.package]")
        .find_map(|l| {
            let (k, v) = l.split_once('=')?;
            (k.trim() == "version").then(|| v.trim().trim_matches('"').to_owned())
        })
        .context("no version in [workspace.package]")
}

/// What vuna collects (nothing) and the functions Apple wants a reason for, with the reasons it
/// lists (https://developer.apple.com/documentation/bundleresources/describing-use-of-required-reason-api).
/// Apple does not ask it of Mac apps so far; being there, it has to be true:
/// the dates of the files the user gave access to are shown to them (3B52.1, DDA9.1), the free
/// space decides whether a file fits (E174.1), and time is measured inside the app
/// (35F9.1).
const PRIVACY_MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>NSPrivacyTracking</key><false/>
  <key>NSPrivacyTrackingDomains</key><array/>
  <key>NSPrivacyCollectedDataTypes</key><array/>
  <key>NSPrivacyAccessedAPITypes</key>
  <array>
    <dict>
      <key>NSPrivacyAccessedAPIType</key>
      <string>NSPrivacyAccessedAPICategoryFileTimestamp</string>
      <key>NSPrivacyAccessedAPITypeReasons</key>
      <array><string>3B52.1</string><string>DDA9.1</string></array>
    </dict>
    <dict>
      <key>NSPrivacyAccessedAPIType</key>
      <string>NSPrivacyAccessedAPICategoryDiskSpace</string>
      <key>NSPrivacyAccessedAPITypeReasons</key>
      <array><string>E174.1</string></array>
    </dict>
    <dict>
      <key>NSPrivacyAccessedAPIType</key>
      <string>NSPrivacyAccessedAPICategorySystemBootTime</string>
      <key>NSPrivacyAccessedAPITypeReasons</key>
      <array><string>35F9.1</string></array>
    </dict>
  </array>
</dict>
</plist>
"#;

/// The Japanese of what macOS says when it asks for a permission (`ja.lproj/InfoPlist.strings`).
const JAPANESE_INFO: &str = r#""NSLocalNetworkUsageDescription" = "同じネットワークにある Chromecast やテレビを探して、動画をそこで再生するために使います。";
"NSAppleMusicUsageDescription" = "キーボードやヘッドセットの再生、一時停止、次へ、前へのボタンに応えるために使います。ミュージックのライブラリは読みません。";
"NSMicrophoneUsageDescription" = "動画の一部の音声を録り直すときに、声を録音するために使います。";
"NSSpeechRecognitionUsageDescription" = "字幕の作成を頼まれたときに、動画の中の話し声をこの Mac の中で文字にするために使います。";
"#;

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
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleLocalizations</key>
  <array><string>en</string><string>ja</string></array>
  <key>CFBundleSupportedPlatforms</key>
  <array><string>MacOSX</string></array>
  <key>NSHumanReadableCopyright</key><string>Copyright © 2026 Yasuyuki Kuwai</string>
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

    /// A text for every permission macOS asks about, and none that is not asked.
    #[test]
    fn every_permission_text_is_in_japanese_too() {
        let plist = info_plist("1.2.3");
        let asked: Vec<&str> = plist
            .split("<key>")
            .filter_map(|r| r.split_once("</key>").map(|(k, _)| k))
            .filter(|k| k.ends_with("UsageDescription"))
            .collect();
        let translated: Vec<&str> = JAPANESE_INFO
            .lines()
            .filter_map(|l| l.strip_prefix('"')?.split_once('"').map(|(k, _)| k))
            .collect();
        assert_eq!(asked, translated);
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
    fn the_ffmpeg_version_is_read_from_what_the_build_was_made_from() {
        let built = "FFmpeg 9.0.2 (sha256 8c38)\nmpv 0.42.0 (sha256 bcfe)\n";
        assert_eq!(ffmpeg_version(built), Some("9.0.2"));
        assert_eq!(ffmpeg_version("mpv 0.42.0\n"), None);
        assert!(ffmpeg_readme(built).contains("FFmpeg 9.0.2"));
    }

    #[test]
    fn the_helpers_only_inherit_the_apps_sandbox() {
        assert_eq!(
            entitlement_keys(HELPER_ENTITLEMENTS),
            [
                "com.apple.security.app-sandbox",
                "com.apple.security.inherit"
            ]
        );
        let app = entitlement_keys(APP_ENTITLEMENTS);
        assert!(app.contains(&"com.apple.security.app-sandbox".to_owned()));
        assert!(app.contains(&"com.apple.security.files.bookmarks.app-scope".to_owned()));
        assert!(!app.contains(&"com.apple.security.inherit".to_owned()));
        // Every key is switched on: a `<false/>` would read as granted in this list.
        assert_eq!(APP_ENTITLEMENTS.matches("<true/>").count(), app.len());
    }

    #[test]
    fn ffmpeg_tools_come_only_as_a_pair() {
        let dir = scratch("tools");
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("ffmpeg"), b"").unwrap();
        assert!(ffmpeg_tools(&dir).is_empty(), "ffprobe is missing");
        fs::write(bin.join("ffprobe"), b"").unwrap();
        let names: Vec<_> = ffmpeg_tools(&dir).into_iter().map(|(_, n)| n).collect();
        assert_eq!(names, ["ffmpeg", "ffprobe"]);
        let _ = fs::remove_dir_all(&dir);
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
