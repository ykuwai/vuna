//! `cargo xtask scenes <file>...`: runs the chapter detector on any videos and prints what it
//! saw and decided (D-100). It is `VUNA_SCENE_TRACE` for a file given on the command line:
//! the files are only read, and no library, settings or database is opened or written.

use std::path::PathBuf;
use std::process::Command;

use anyhow::{Result, bail};

use crate::util;

pub fn run(files: Vec<String>) -> Result<()> {
    if files.is_empty() {
        bail!("usage: cargo xtask scenes <video file>...");
    }
    // The child runs in the repo, so relative paths are made absolute first.
    let cwd = std::env::current_dir()?;
    let files: Vec<PathBuf> = files.into_iter().map(|f| cwd.join(f)).collect();
    let mut cmd = Command::new("cargo");
    cmd.current_dir(util::repo_root())
        .args(["run", "--release", "--quiet", "-p", "vuna-player"])
        .args(["--example", "scenes", "--"])
        .args(&files)
        .env("VUNA_SCENE_TRACE", "1");
    util::run(&mut cmd)
}
