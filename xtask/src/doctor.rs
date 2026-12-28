//! `cargo xtask doctor`: prints a checklist of the development environment.
//! Always exits successfully; missing items are marked, not fatal.

use anyhow::Result;

use crate::libmpv::{self, Probe};
use crate::testdata;
use crate::util::{self, TargetOs};

pub fn run(os: TargetOs) -> Result<()> {
    let mut missing = 0;
    let mut check = |ok: bool, label: &str, detail: &str| {
        let mark = if ok { "[ ok ]" } else { "[MISS]" };
        if !ok {
            missing += 1;
        }
        let mut lines = detail.lines();
        println!("{mark} {label:<9} {}", lines.next().unwrap_or_default());
        for line in lines {
            println!("{:17}{line}", "");
        }
    };

    let rustc = util::output("rustc", &["--version"]);
    check(
        rustc.is_some(),
        "rustc",
        rustc
            .as_deref()
            .unwrap_or("not found; install Rust from https://rustup.rs"),
    );

    let ffmpeg = util::which("ffmpeg").and_then(|path| util::output(path, &["-version"]));
    let ffmpeg_line = ffmpeg
        .as_deref()
        .and_then(|v| v.lines().next())
        .map(|line| line.split(" Copyright").next().unwrap_or(line));
    let hint = format!("not found; {}", testdata::ffmpeg_install_hint());
    check(
        ffmpeg_line.is_some(),
        "ffmpeg",
        ffmpeg_line.unwrap_or(&hint),
    );

    // whisper.cpp ("Make subtitles", the default `speech-whisper` feature) is built from source.
    let cmake = util::which("cmake").and_then(|path| util::output(path, &["--version"]));
    let cmake_hint = match os {
        TargetOs::Windows => {
            "not found; install CMake (winget install Kitware.CMake) or build with --no-default-features --features edit,online-lyrics"
        }
        TargetOs::MacOs => {
            "not found; brew install cmake, or build with --no-default-features --features edit,online-lyrics"
        }
        TargetOs::Linux | TargetOs::Other => {
            "not found; apt install cmake (or your distribution's), or build with --no-default-features --features edit,online-lyrics"
        }
    };
    check(
        cmake.is_some(),
        "cmake",
        cmake
            .as_deref()
            .and_then(|v| v.lines().next())
            .unwrap_or(cmake_hint),
    );

    match libmpv::probe(os) {
        Probe::Found(detail) => check(true, "libmpv", &detail),
        Probe::Missing(hint) => check(false, "libmpv", &format!("not found; {hint}")),
    }

    let files = testdata::expected_files();
    let present = files.iter().filter(|f| f.is_file()).count();
    let dir = util::display_rel(&testdata::dir());
    let detail = if present == files.len() {
        format!("{dir}: all {present} files present")
    } else {
        format!(
            "{dir}: {present} of {} files present; run `cargo xtask testdata`",
            files.len()
        )
    };
    check(present == files.len(), "testdata", &detail);

    println!();
    if missing == 0 {
        println!("All checks passed.");
    } else {
        println!("{missing} item(s) missing.");
    }
    Ok(())
}
