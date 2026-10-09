//! `cargo xtask dist`: build the release binary and gather what is needed to run vuna in a
//! clean `dist/` folder at the repo root (git-ignored). Only `dist/` is ever written or emptied.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::libmpv;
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

    #[cfg(target_os = "macos")]
    macos_bundle(&root, &dist)?;

    println!("{}", dist.display());
    for (_, name) in &files {
        let size = fs::metadata(dist.join(name))?.len();
        println!("  {name:<14} {}", util::human_size(size));
    }
    println!("total {}", util::human_size(total));
    Ok(())
}

/// macOS: `dist/vuna.app`, so the Dock, Finder and Launchpad show vuna's icon and name (a bare
/// binary has neither). The binary inside is a copy of `dist/vuna`; the icon is made from
/// `assets/logo/vuna-1024.png` with `sips` and `iconutil`, which ship with macOS.
#[cfg(target_os = "macos")]
fn macos_bundle(root: &Path, dist: &Path) -> Result<()> {
    let app = dist.join("vuna.app/Contents");
    fs::create_dir_all(app.join("MacOS"))?;
    fs::create_dir_all(app.join("Resources"))?;
    fs::copy(dist.join("vuna"), app.join("MacOS/vuna"))
        .context("copying the binary into vuna.app")?;

    let logo = root.join("assets/logo/vuna-1024.png");
    let iconset = dist.join("vuna.iconset");
    fs::create_dir_all(&iconset)?;
    for (size, name) in [
        (16, "icon_16x16"),
        (32, "icon_16x16@2x"),
        (32, "icon_32x32"),
        (64, "icon_32x32@2x"),
        (128, "icon_128x128"),
        (256, "icon_128x128@2x"),
        (256, "icon_256x256"),
        (512, "icon_256x256@2x"),
        (512, "icon_512x512"),
        (1024, "icon_512x512@2x"),
    ] {
        util::run(
            Command::new("sips")
                .args(["-z", &size.to_string(), &size.to_string()])
                .arg(&logo)
                .arg("--out")
                .arg(iconset.join(format!("{name}.png")))
                .stdout(std::process::Stdio::null()),
        )?;
    }
    util::run(
        Command::new("iconutil")
            .args(["-c", "icns"])
            .arg(&iconset)
            .arg("-o")
            .arg(app.join("Resources/vuna.icns")),
    )?;
    fs::remove_dir_all(&iconset)?;

    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleName</key><string>vuna</string>
	<key>CFBundleDisplayName</key><string>vuna</string>
	<key>CFBundleIdentifier</key><string>io.github.ykuwai.vuna</string>
	<key>CFBundleExecutable</key><string>vuna</string>
	<key>CFBundleIconFile</key><string>vuna</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>{}</string>
	<key>CFBundleVersion</key><string>{}</string>
	<key>LSMinimumSystemVersion</key><string>11.0</string>
	<key>NSHighResolutionCapable</key><true/>
	<key>LSApplicationCategoryType</key><string>public.app-category.video</string>
</dict>
</plist>
"#,
        env!("CARGO_PKG_VERSION"),
        env!("CARGO_PKG_VERSION")
    );
    fs::write(app.join("Info.plist"), plist)?;
    println!("  vuna.app       (macOS bundle)");
    Ok(())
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
fn empty(dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        let meta = fs::symlink_metadata(&path)?;
        let result = if meta.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        result.with_context(|| {
            format!(
                "removing {} (is vuna from an earlier dist still running?)",
                path.display()
            )
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn payload_is_the_executable_plus_libmpv_on_windows_only() {
        let root = Path::new("/r");
        let unix: Vec<_> = payload(root, false).into_iter().map(|p| p.1).collect();
        assert_eq!(unix, ["vuna"]);
        let win: Vec<_> = payload(root, true).into_iter().map(|p| p.1).collect();
        assert_eq!(win, ["vuna.exe", "libmpv-2.dll"]);
    }
}
