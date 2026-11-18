//! The check `cargo xtask dist` runs on the libraries it ships: vuna's binaries are not GPL, so
//! libmpv and FFmpeg must be LGPL builds (scripts/build-libmpv-lgpl.sh on macOS, the pinned
//! `mpv-dev-lgpl` package on Windows) and nothing GPL or nonfree may come with them.

use std::fs;
use std::path::Path;

use anyhow::{Result, bail};

/// Names of libraries that are GPL or may not be redistributed at all.
const REFUSED_NAMES: [&str; 7] = [
    "x264",
    "x265",
    "rubberband",
    "postproc",
    "xvid",
    "fdk",
    "vidstab",
];

/// What is wrong with one library, judged by its file name and contents.
pub fn problems(name: &str, bytes: &[u8]) -> Vec<String> {
    let mut found = Vec::new();
    let lower = name.to_ascii_lowercase();
    if let Some(bad) = REFUSED_NAMES.iter().find(|bad| lower.contains(*bad)) {
        found.push(format!("{name}: {bad} is GPL or nonfree"));
    }
    // FFmpeg's license string (av_license), as configured.
    for gpl in [&b"GPL version 2 or later"[..], b"GPL version 3 or later"] {
        let mut at = 0;
        while let Some(i) = find(&bytes[at..], gpl) {
            let start = at + i;
            if start == 0 || bytes[start - 1] != b'L' {
                found.push(format!("{name}: an FFmpeg configured with --enable-gpl"));
                break;
            }
            at = start + 1;
        }
    }
    if find(bytes, b"nonfree and unredistributable").is_some() {
        found.push(format!(
            "{name}: an FFmpeg configured with --enable-nonfree"
        ));
    }
    // mpv keeps its meson options in the library (the `mpv-configuration` property).
    if lower.starts_with("libmpv") && find(bytes, b"-Dgpl=false").is_none() {
        found.push(format!("{name}: libmpv was not built with -Dgpl=false"));
    }
    found.dedup();
    found
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Checks every file in `dir` (not recursive) and fails with all that is wrong.
pub fn check_dir(dir: &Path, how_to_fix: &str) -> Result<()> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if !path.is_file() {
            continue;
        }
        check_file(&path, &mut found)?;
    }
    report(found, how_to_fix)
}

/// Checks the given files and fails with all that is wrong.
pub fn check_files(files: &[&Path], how_to_fix: &str) -> Result<()> {
    let mut found = Vec::new();
    for path in files {
        check_file(path, &mut found)?;
    }
    report(found, how_to_fix)
}

fn check_file(path: &Path, found: &mut Vec<String>) -> Result<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    found.extend(problems(&name, &fs::read(path)?));
    Ok(())
}

fn report(found: Vec<String>, how_to_fix: &str) -> Result<()> {
    if found.is_empty() {
        println!("  license check: libmpv and FFmpeg are LGPL builds");
        return Ok(());
    }
    bail!(
        "the libraries to ship are not all LGPL or more permissive:\n  {}\n{how_to_fix}",
        found.join("\n  ")
    )
}

#[cfg(test)]
mod tests {
    use super::problems;

    #[test]
    fn an_lgpl_ffmpeg_and_libmpv_pass() {
        assert!(problems("libavutil.60.dylib", b"..LGPL version 2.1 or later..").is_empty());
        assert!(problems("libmpv.2.dylib", b"meson -Dgpl=false -Dlua=disabled").is_empty());
        assert!(problems("libplacebo.360.dylib", b"LGPL version 3 or later").is_empty());
    }

    #[test]
    fn a_gpl_ffmpeg_is_refused() {
        let found = problems("libavutil.60.dylib", b"\0GPL version 3 or later\0");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(!problems("libavcodec.dll", b"\0GPL version 2 or later\0").is_empty());
        assert!(!problems("libavcodec.dll", b"nonfree and unredistributable").is_empty());
    }

    #[test]
    fn a_libmpv_without_gpl_false_is_refused() {
        assert!(!problems("libmpv.2.dylib", b"-Dlua=enabled").is_empty());
        assert!(!problems("libmpv-2.dll", b"").is_empty());
    }

    #[test]
    fn gpl_and_nonfree_libraries_are_refused_by_name() {
        assert!(!problems("libx264.165.dylib", b"").is_empty());
        assert!(!problems("librubberband.3.dylib", b"").is_empty());
        assert!(!problems("libfdk-aac.2.dylib", b"").is_empty());
        assert!(problems("libdav1d.7.dylib", b"").is_empty());
    }
}
