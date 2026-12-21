//! `cargo xtask fetch-libmpv`: on Windows, downloads an LGPL libmpv development package
//! (zhongfly/mpv-winbuild, built with mpv's `-Dgpl=false` and an FFmpeg without
//! `--enable-gpl`) into `vendor/libmpv/`. The package is pinned by name and SHA-256, and the
//! archive is kept in `vendor/archives/`: the release is pruned upstream after a few weeks, and
//! the LGPL source offer must match the exact binary that ships. On macOS and Linux it only
//! checks the system libmpv and prints how to install it.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use crate::util::{self, TargetOs};

/// The zhongfly/mpv-winbuild release the Windows packages come from. Its tag points at commit
/// e8cb0989ed499533d21af1c27806460499648438 of that repository, whose workflow names the source
/// of every library in the package (for the LGPL source offer).
const WINDOWS_RELEASE: &str = "2026-12-21-af4a2cd749";

/// One pinned Windows package.
struct Package {
    arch: &'static str,
    name: &'static str,
    size: u64,
    sha256: &'static str,
}

/// The LGPL `mpv-dev-lgpl-<arch>` packages of [`WINDOWS_RELEASE`]. To move to a newer build,
/// take the names, sizes and digests from that release's assets (all three change together).
/// Upstream sometimes rebuilds a release and replaces its assets under the same names, so a
/// size or digest mismatch on a fresh download means the pin needs the new values.
const WINDOWS_PACKAGES: [Package; 2] = [
    Package {
        arch: "x86_64",
        name: "mpv-dev-lgpl-x86_64-20261221-git-af4a2cd749.7z",
        size: 29_803_505,
        sha256: "32f644986efc0fe61088b572259d8897933c437a3825d08a1530687bd497e58a",
    },
    Package {
        arch: "aarch64",
        name: "mpv-dev-lgpl-aarch64-20261221-git-af4a2cd749.7z",
        size: 25_116_666,
        sha256: "4bc22ae56ce7b2ac934a0d9323649c0b359a90480d173707194e5d8fde687c98",
    },
];

fn windows_package(arch: &str) -> Result<&'static Package> {
    WINDOWS_PACKAGES
        .iter()
        .find(|p| p.arch == arch)
        .with_context(|| format!("no libmpv package for architecture `{arch}`"))
}

fn download_url(package: &Package) -> String {
    format!(
        "https://github.com/zhongfly/mpv-winbuild/releases/download/{WINDOWS_RELEASE}/{}",
        package.name
    )
}

/// Where downloaded packages are kept (and where a saved copy can be put back).
fn archive_dir() -> PathBuf {
    util::repo_root().join("vendor").join("archives")
}

/// Files that must exist in `vendor/libmpv/` for a complete Windows install.
const WINDOWS_FILES: [&[&str]; 5] = [
    &["libmpv-2.dll"],
    &["libmpv.dll.a"],
    &["mpv.lib"],
    &["include", "mpv", "client.h"],
    &["VERSION.txt"],
];

pub fn vendor_dir() -> PathBuf {
    util::repo_root().join("vendor").join("libmpv")
}

/// Result of looking for libmpv.
pub enum Probe {
    Found(String),
    Missing(String),
}

pub fn probe(os: TargetOs) -> Probe {
    match os {
        TargetOs::Windows => match windows_installed_version(&vendor_dir()) {
            Some(version) => {
                Probe::Found(format!("{} ({version})", util::display_rel(&vendor_dir())))
            }
            None => Probe::Missing("run `cargo xtask fetch-libmpv`".to_owned()),
        },
        TargetOs::MacOs => {
            if let Some(found) = pkg_config_mpv() {
                return Probe::Found(found);
            }
            let dylib = ["/opt/homebrew/lib", "/usr/local/lib"]
                .iter()
                .map(|dir| Path::new(dir).join("libmpv.dylib"))
                .find(|path| path.exists());
            match dylib {
                Some(path) => Probe::Found(path.display().to_string()),
                None => Probe::Missing("install it with `brew install mpv`".to_owned()),
            }
        }
        TargetOs::Linux => {
            if util::which("pkg-config").is_none() {
                return Probe::Missing(
                    "pkg-config is not installed; install pkg-config and the libmpv \
                     development package (e.g. `sudo apt install pkg-config libmpv-dev`)"
                        .to_owned(),
                );
            }
            match pkg_config_mpv() {
                Some(found) => Probe::Found(found),
                None => Probe::Missing(
                    "install the libmpv development package:\n  \
                     Debian/Ubuntu: sudo apt install libmpv-dev\n  \
                     Fedora:        sudo dnf install mpv-devel\n  \
                     Arch:          sudo pacman -S mpv"
                        .to_owned(),
                ),
            }
        }
        TargetOs::Other => Probe::Missing("unsupported OS".to_owned()),
    }
}

fn pkg_config_mpv() -> Option<String> {
    let version = util::output("pkg-config", &["--modversion", "mpv"])?;
    Some(format!("mpv {version} (pkg-config)"))
}

pub fn fetch(os: TargetOs, force: bool) -> Result<()> {
    if os == TargetOs::Windows {
        return fetch_windows(force);
    }
    match probe(os) {
        Probe::Found(detail) => {
            println!("libmpv found: {detail}");
            Ok(())
        }
        Probe::Missing(hint) => bail!("libmpv was not found; {hint}"),
    }
}

/// The asset name recorded in `VERSION.txt`, if the install is complete.
fn windows_installed_version(dir: &Path) -> Option<String> {
    let complete = WINDOWS_FILES
        .iter()
        .all(|parts| join_all(dir, parts).is_file());
    if !complete {
        return None;
    }
    let version = fs::read_to_string(dir.join("VERSION.txt")).ok()?;
    Some(version.trim().to_owned())
}

fn fetch_windows(force: bool) -> Result<()> {
    let dest = vendor_dir();
    let package = windows_package(std::env::consts::ARCH)?;
    // An install of another package (e.g. the GPL build vuna used before) is replaced.
    if !force && windows_installed_version(&dest).as_deref() == Some(package.name) {
        println!(
            "libmpv is already in {} ({}); use --force to install it again",
            util::display_rel(&dest),
            package.name
        );
        return Ok(());
    }
    let archives = archive_dir();
    fs::create_dir_all(&archives)?;
    let archive = archives.join(package.name);
    if verify(&archive, package).is_err() {
        if util::which("curl").is_none() {
            bail!("curl was not found on PATH (it ships with Windows 10 and later)");
        }
        let url = download_url(package);
        println!("downloading {} ...", package.name);
        let partial = archive.with_extension("7z.partial");
        let downloaded = util::run(
            Command::new("curl")
                .args(["-fL", "--retry", "3", "--progress-bar", "-o"])
                .arg(&partial)
                .arg(&url),
        )
        .with_context(|| {
            format!(
                "download failed: {url}\nThe release may be gone upstream; put a saved copy of \
                 {} in {}",
                package.name,
                util::display_rel(&archives)
            )
        });
        let checked = downloaded.and_then(|()| verify(&partial, package));
        if let Err(e) = checked {
            let _ = fs::remove_file(&partial);
            return Err(e);
        }
        fs::rename(&partial, &archive)?;
    } else {
        println!("using {}", util::display_rel(&archive));
    }
    install(&archive, package.name, &dest)?;
    println!(
        "libmpv installed in {} ({}); keep a copy of {} with the release",
        util::display_rel(&dest),
        package.name,
        util::display_rel(&archive)
    );
    Ok(())
}

/// Checks a package against its pinned size and SHA-256 digest.
fn verify(archive: &Path, package: &Package) -> Result<()> {
    let size = fs::metadata(archive)?.len();
    if size != package.size {
        bail!(
            "{}: {size} bytes, expected {}",
            archive.display(),
            package.size
        );
    }
    let mut file = fs::File::open(archive)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != package.sha256 {
        bail!(
            "SHA-256 mismatch: got {actual}, expected {}",
            package.sha256
        );
    }
    println!("SHA-256 verified");
    Ok(())
}

/// Extracts into a staging directory, completes it, then swaps it into place.
fn install(archive: &Path, name: &str, dest: &Path) -> Result<()> {
    let staging = dest.with_file_name("libmpv.partial");
    let result = extract(archive, &staging).and_then(|()| complete(&staging, name));
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result?;

    if dest.exists() {
        fs::remove_dir_all(dest).with_context(|| {
            format!(
                "failed to remove the old {} (is a program still using libmpv-2.dll?)",
                dest.display()
            )
        })?;
    }
    fs::rename(&staging, dest)
        .with_context(|| format!("failed to move libmpv into {}", dest.display()))
}

fn complete(dir: &Path, name: &str) -> Result<()> {
    // `mpv.lib` and `VERSION.txt` are written below, not shipped in the archive.
    let shipped = WINDOWS_FILES
        .iter()
        .filter(|parts| !matches!(parts, ["mpv.lib"] | ["VERSION.txt"]));
    for parts in shipped {
        if !join_all(dir, parts).is_file() {
            bail!("the archive has no {}", parts.join("/"));
        }
    }
    // MSVC's linker looks for `mpv.lib`; the MinGW import library works as-is.
    fs::copy(dir.join("libmpv.dll.a"), dir.join("mpv.lib"))?;
    fs::write(dir.join("VERSION.txt"), format!("{name}\n"))?;
    Ok(())
}

fn join_all(dir: &Path, parts: &[&str]) -> PathBuf {
    parts
        .iter()
        .fold(dir.to_path_buf(), |path, part| path.join(part))
}

/// Tries 7-Zip first, then `tar` (bsdtar on Windows reads 7z archives).
fn extract(archive: &Path, out: &Path) -> Result<()> {
    let mut tried = Vec::new();
    for sevenzip in seven_zip_candidates() {
        reset_dir(out)?;
        let mut arg = std::ffi::OsString::from("-o");
        arg.push(out);
        println!("extracting with {} ...", sevenzip.display());
        let status = Command::new(&sevenzip)
            .args(["x", "-y", "-bso0", "-bsp0"])
            .arg(arg)
            .arg(archive)
            .status();
        if status.is_ok_and(|s| s.success()) {
            return Ok(());
        }
        tried.push(sevenzip.display().to_string());
    }
    if let Some(tar) = tar() {
        reset_dir(out)?;
        println!("extracting with {} ...", tar.display());
        let status = Command::new(&tar)
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(out)
            .status();
        if status.is_ok_and(|s| s.success()) {
            return Ok(());
        }
        tried.push(tar.display().to_string());
    }
    let _ = fs::remove_dir_all(out);
    if tried.is_empty() {
        bail!("no extractor found; install 7-Zip (`winget install 7zip.7zip`) or add tar to PATH");
    }
    bail!("could not extract the archive (tried {})", tried.join(", "))
}

/// On Windows, prefer the bundled bsdtar over e.g. Git's GNU tar, which
/// cannot read 7z.
fn tar() -> Option<PathBuf> {
    if cfg!(windows)
        && let Some(root) = std::env::var_os("SystemRoot")
    {
        let exe = PathBuf::from(root).join("System32").join("tar.exe");
        if exe.is_file() {
            return Some(exe);
        }
    }
    util::which("tar")
}

fn seven_zip_candidates() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = ["7z", "7za"].into_iter().filter_map(util::which).collect();
    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(dir) = std::env::var_os(var) {
                let exe = PathBuf::from(dir).join("7-Zip").join("7z.exe");
                if exe.is_file() && !found.contains(&exe) {
                    found.push(exe);
                }
            }
        }
    }
    found
}

fn reset_dir(dir: &Path) -> Result<()> {
    if dir.exists() {
        fs::remove_dir_all(dir).with_context(|| format!("failed to clear {}", dir.display()))?;
    }
    fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::{WINDOWS_PACKAGES, WINDOWS_RELEASE, download_url, windows_package};

    #[test]
    fn every_windows_package_is_an_lgpl_build_of_the_pinned_release() {
        let commit = WINDOWS_RELEASE.rsplit('-').next().unwrap();
        for p in &WINDOWS_PACKAGES {
            assert!(
                p.name.starts_with(&format!("mpv-dev-lgpl-{}-", p.arch)),
                "{}",
                p.name
            );
            assert!(p.name.ends_with(&format!("-git-{commit}.7z")), "{}", p.name);
            assert_eq!(p.sha256.len(), 64);
            assert!(
                p.sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            );
        }
    }

    #[test]
    fn both_windows_architectures_are_pinned() {
        assert!(windows_package("x86_64").is_ok());
        assert!(windows_package("aarch64").is_ok());
        assert!(windows_package("i686").is_err());
    }

    #[test]
    fn the_download_comes_from_the_pinned_release() {
        let url = download_url(&WINDOWS_PACKAGES[0]);
        assert!(url.contains(&format!(
            "/releases/download/{WINDOWS_RELEASE}/mpv-dev-lgpl-"
        )));
    }
}
