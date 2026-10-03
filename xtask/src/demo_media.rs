//! `cargo xtask demo-media [options]`: renders the landscape photos and videos used for the
//! README screenshots into `testdata/demo-media/`. The renderer is the Python program in
//! `scripts/demo-media/` (numpy, scipy and Pillow, plus ffmpeg for the videos); this task
//! only finds a Python and runs it from the repository root with the options given.

use std::process::Command;

use anyhow::{Result, bail};

use crate::util;

pub fn run(args: Vec<String>) -> Result<()> {
    let Some(python) = ["python3", "python"].into_iter().find_map(util::which) else {
        bail!("demo-media needs Python 3 with numpy, scipy and Pillow on PATH");
    };
    let root = util::repo_root();
    let mut cmd = Command::new(python);
    cmd.current_dir(&root)
        .arg(root.join("scripts").join("demo-media").join("generate.py"))
        .args(args)
        .env("PYTHONDONTWRITEBYTECODE", "1");
    util::run(&mut cmd)
}
