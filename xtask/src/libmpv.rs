//! `cargo xtask fetch-libmpv`: on Windows, downloads the GPL libmpv
//! development package (shinchiro/mpv-winbuild-cmake) into `vendor/libmpv/`.
//! On macOS and Linux it only checks the system libmpv and prints how to
//! install it.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::util::{self, TargetOs};

const RELEASE_API: &str =
    "https://api.github.com/repos/shinchiro/mpv-winbuild-cmake/releases/latest";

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
    if !force && let Some(version) = windows_installed_version(&dest) {
        println!(
            "libmpv is already in {} ({version}); use --force to re-download",
            util::display_rel(&dest)
        );
        return Ok(());
    }
    if util::which("curl").is_none() {
        bail!("curl was not found on PATH (it ships with Windows 10 and later)");
    }

    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        other => bail!("no libmpv package for architecture `{other}`"),
    };

    println!("looking up the latest release of shinchiro/mpv-winbuild-cmake ...");
    let release = github_api(RELEASE_API)?;
    let asset = release["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| a["name"].as_str().is_some_and(|n| is_dev_asset(n, arch)))
        .with_context(|| format!("no mpv-dev-{arch} asset in the latest release"))?;
    let name = asset["name"].as_str().unwrap_or_default().to_owned();
    let url = asset["browser_download_url"]
        .as_str()
        .context("asset has no download URL")?;

    let vendor = dest.parent().expect("vendor/libmpv has a parent");
    fs::create_dir_all(vendor)?;
    let archive = vendor.join(&name);
    println!("downloading {name} ...");
    let result = util::run(
        Command::new("curl")
            .args(["-fL", "--retry", "3", "--progress-bar", "-o"])
            .arg(&archive)
            .arg(url),
    )
    .context("download failed")
    .and_then(|()| verify(&archive, asset))
    .and_then(|()| install(&archive, &name, &dest));
    let _ = fs::remove_file(&archive);
    result?;
    println!("libmpv installed in {} ({name})", util::display_rel(&dest));
    Ok(())
}

/// `mpv-dev-<arch>-<date>-git-<hash>.7z`, excluding variants such as
/// `mpv-dev-x86_64-v3-...`.
fn is_dev_asset(name: &str, arch: &str) -> bool {
    let prefix = format!("mpv-dev-{arch}-");
    name.strip_prefix(&prefix)
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        && name.ends_with(".7z")
}

fn github_api(url: &str) -> Result<Value> {
    let mut cmd = Command::new("curl");
    cmd.args(["-fsSL", "--retry", "3"])
        .args(["-H", "Accept: application/vnd.github+json"])
        .args(["-H", "User-Agent: vuna-xtask"]);
    // A token avoids the anonymous rate limit (e.g. on CI). It goes through
    // stdin so it never shows up in the process list.
    let token = std::env::var("GITHUB_TOKEN").ok().filter(|t| !t.is_empty());
    if token.is_some() {
        cmd.args(["-H", "@-"]);
    }
    cmd.arg(url).stdin(Stdio::piped()).stdout(Stdio::piped());

    let mut child = cmd.spawn().context("failed to start curl")?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    if let Some(token) = token {
        writeln!(stdin, "Authorization: Bearer {token}")?;
    }
    drop(stdin);
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("GitHub API request failed ({}): {url}", out.status);
    }
    serde_json::from_slice(&out.stdout).context("GitHub API returned invalid JSON")
}

/// Checks the download against the size and SHA-256 digest GitHub reports.
fn verify(archive: &Path, asset: &Value) -> Result<()> {
    let size = fs::metadata(archive)?.len();
    if let Some(expected) = asset["size"].as_u64()
        && size != expected
    {
        bail!("downloaded {size} bytes, expected {expected}");
    }
    let Some(expected) = asset["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"))
    else {
        println!("warning: the release has no SHA-256 digest; checked size only");
        return Ok(());
    };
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
    if !actual.eq_ignore_ascii_case(expected) {
        bail!("SHA-256 mismatch: got {actual}, expected {expected}");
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
    use super::is_dev_asset;

    const NAMES: [&str; 4] = [
        "mpv-dev-aarch64-20260928-git-e470f8986e.7z",
        "mpv-dev-i686-20260928-git-e470f8986e.7z",
        "mpv-dev-x86_64-20260928-git-e470f8986e.7z",
        "mpv-dev-x86_64-v3-20260928-git-e470f8986e.7z",
    ];

    fn matches(arch: &str) -> Vec<&'static str> {
        NAMES
            .into_iter()
            .filter(|n| is_dev_asset(n, arch))
            .collect()
    }

    #[test]
    fn picks_plain_x86_64_build() {
        assert_eq!(matches("x86_64"), [NAMES[2]]);
    }

    #[test]
    fn picks_aarch64_build() {
        assert_eq!(matches("aarch64"), [NAMES[0]]);
    }

    #[test]
    fn ignores_other_files() {
        assert!(!is_dev_asset(
            "mpv-x86_64-20260928-git-e470f8986e.7z",
            "x86_64"
        ));
        assert!(!is_dev_asset(
            "mpv-dev-x86_64-20260928-git-e470f8986e.zip",
            "x86_64"
        ));
    }
}
