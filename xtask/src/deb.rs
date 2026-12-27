//! `cargo xtask deb <vuna.AppImage>`: a Debian package around the AppImage of a release, for
//! Ubuntu, Debian and their relatives. A double-click installs it with the libraries vuna needs,
//! and vuna is in the app menu: nothing to make executable and no command to type.
//!
//! The package holds the AppImage itself, not the program inside it, because that is what
//! Velopack's updater replaces. It cannot replace a file of root's without a password (and vuna
//! runs it silently, so it does not ask for one), so `/usr/bin/vuna` gives each user a copy of
//! their own and starts that one: an installed vuna keeps updating itself, unasked.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::desktop;
use crate::util::repo_root;

/// Where the package puts the AppImage.
const APPIMAGE: &str = "opt/vuna/vuna.AppImage";

/// `/usr/bin/vuna`. The user's copy is made on the first start, and again when a package
/// was installed since. The times tell: a copy keeps the packaged file's, an update gets its own, and
/// [`POSTINST`] gives the packaged file the time of the installation.
const LAUNCHER: &str = r#"#!/bin/sh
packaged=/opt/vuna/vuna.AppImage
dir="${XDG_DATA_HOME:-$HOME/.local/share}/vuna-app"
own="$dir/vuna.AppImage"
if [ ! -e "$own" ] || [ "$packaged" -nt "$own" ]; then
    # Beside the copy first, then into place, so that it is never half a file.
    mkdir -p "$dir" && cp -p "$packaged" "$own.$$" && mv -f "$own.$$" "$own" || rm -f "$own.$$"
fi
# No room for a copy, or a home that runs no programs: the packaged one works too, without updates.
[ -x "$own" ] || own=$packaged
exec "$own" "$@"
"#;

/// Without it, the packaged file would have the time it was built, and a package installed over an
/// older vuna that updated itself after that build would change nothing.
const POSTINST: &str = "#!/bin/sh\nset -e\ntouch /opt/vuna/vuna.AppImage\n";

/// - libc6: what the release is built with (Ubuntu 24.04, `release.yml`).
/// - fuse3: the AppImage mounts itself with its `fusermount3`.
/// - the xkbcommon and GL libraries: opened by winit and Slint at run time.
const DEPENDS: &str = "libc6 (>= 2.39), libstdc++6, libgcc-s1, libmpv2, \
    libasound2t64 | libasound2, libfontconfig1, fuse3, libegl1, libgl1, \
    libxkbcommon0, libxkbcommon-x11-0";

/// ffmpeg is for editing videos.
const RECOMMENDS: &str = "ffmpeg, xdg-utils";

pub fn run(args: Vec<String>) -> Result<()> {
    let [appimage] = args.as_slice() else {
        bail!("usage: cargo xtask deb <vuna.AppImage>");
    };
    let appimage = Path::new(appimage);
    if !appimage.is_file() {
        bail!("{} not found", appimage.display());
    }
    let out = appimage.with_file_name("vuna-linux-Setup.deb");
    let version = version()?;
    let root = repo_root();
    let tree = root.join("target").join("deb");
    if tree.exists() {
        std::fs::remove_dir_all(&tree)?;
    }

    put(&tree.join(APPIMAGE), appimage)?;
    let share = tree.join("usr/share");
    desktop::copy_icons(&share)?;
    write(
        &share.join("applications/vuna.desktop"),
        &desktop::entry("/usr/bin/vuna"),
    )?;
    put(&share.join("doc/vuna/copyright"), &root.join("LICENSE"))?;
    let launcher = tree.join("usr/bin/vuna");
    write(&launcher, LAUNCHER)?;

    let kib = std::fs::metadata(appimage)?.len().div_ceil(1024);
    write(&tree.join("DEBIAN/control"), &control(&version, kib))?;

    let postinst = tree.join("DEBIAN/postinst");
    write(&postinst, POSTINST)?;

    // Whatever the umask here, everybody can read the files, and run the program.
    chmod("u=rwX,go=rX", &tree, true)?;
    chmod("755", &tree.join(APPIMAGE), false)?;
    chmod("755", &launcher, false)?;
    chmod("755", &postinst, false)?;
    // The AppImage is compressed already, so the package is only stored.
    let status = Command::new("dpkg-deb")
        .args(["--root-owner-group", "-Znone", "--build"])
        .arg(&tree)
        .arg(&out)
        .status()
        .context("running dpkg-deb")?;
    if !status.success() {
        bail!("dpkg-deb failed");
    }
    println!("built {}", out.display());
    Ok(())
}

fn control(version: &str, installed_kib: u64) -> String {
    // In a Debian version `-` starts the packaging's own number, and `~` sorts before the release.
    let version = version.replace('-', "~");
    format!(
        "Package: vuna\n\
         Version: {version}\n\
         Architecture: amd64\n\
         Maintainer: ykuwai <ykuwai@users.noreply.github.com>\n\
         Installed-Size: {installed_kib}\n\
         Depends: {DEPENDS}\n\
         Recommends: {RECOMMENDS}\n\
         Section: video\n\
         Priority: optional\n\
         Homepage: https://github.com/ykuwai/vuna\n\
         Description: Video, photo and music player for your own files\n \
         Watch, browse and edit the videos and photos on your computer, with hover\n \
         previews, chapters, resume and a list of what comes next.\n"
    )
}

/// The version in the root `Cargo.toml` (xtask has one of its own).
fn version() -> Result<String> {
    let manifest = std::fs::read_to_string(repo_root().join("Cargo.toml"))?;
    manifest
        .lines()
        .find_map(|l| l.strip_prefix("version = \"")?.strip_suffix('"'))
        .map(str::to_owned)
        .context("no version in Cargo.toml")
}

fn parent(path: &Path) -> Result<PathBuf> {
    let dir = path.parent().context("a path without a folder")?;
    std::fs::create_dir_all(dir)?;
    Ok(dir.to_owned())
}

fn put(to: &Path, from: &Path) -> Result<()> {
    parent(to)?;
    std::fs::copy(from, to).with_context(|| format!("copying {}", from.display()))?;
    Ok(())
}

fn write(to: &Path, text: &str) -> Result<()> {
    parent(to)?;
    std::fs::write(to, text).with_context(|| format!("writing {}", to.display()))
}

fn chmod(mode: &str, path: &Path, recursive: bool) -> Result<()> {
    let status = Command::new("chmod")
        .args(recursive.then_some("-R"))
        .arg(mode)
        .arg(path)
        .status()
        .context("running chmod")?;
    if !status.success() {
        bail!("chmod failed on {}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preview_sorts_before_its_release() {
        assert!(control("0.2.0-beta.1", 1).contains("\nVersion: 0.2.0~beta.1\n"));
    }

    #[test]
    fn the_description_is_indented_as_debian_wants() {
        let text = control("0.1.0", 1);
        let (_, body) = text.split_once("Description: ").unwrap();
        assert!(body.lines().skip(1).all(|l| l.starts_with(' ')));
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn the_version_is_found() {
        assert!(version().unwrap().starts_with(|c: char| c.is_ascii_digit()));
    }
}
