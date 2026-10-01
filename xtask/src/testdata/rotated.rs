//! Clips with a display matrix (D-103), as a phone writes them when it is held upright. One
//! 640x360 picture with a red, green, blue and yellow box in its top left, top right, bottom left
//! and bottom right corner and a white bar in the middle, stored once as it was encoded
//! (`base.mp4`) and then with its display rotated (`rot90`, `rot180`, `rot270`), mirrored
//! (`flip`, `vflip`) and both (`rot90flip`). Only the container's matrix differs, the encoded
//! frames are the same, so the tests know which corner has which colour once a clip is upright.

use std::path::Path;

use anyhow::Result;

use super::{Generator, Outcome};
use crate::util;

pub(super) const DIR: &str = "rotated";
pub(super) const BASE: &str = "base.mp4";

/// `(file, ffmpeg input options that write the display matrix)`.
const VARIANTS: [(&str, &[&str]); 6] = [
    ("rot90.mp4", &["-display_rotation", "90"]),
    ("rot180.mp4", &["-display_rotation", "180"]),
    ("rot270.mp4", &["-display_rotation", "270"]),
    ("flip.mp4", &["-display_hflip"]),
    ("vflip.mp4", &["-display_vflip"]),
    (
        "rot90flip.mp4",
        &["-display_rotation", "90", "-display_hflip"],
    ),
];

const PICTURE: &str = "color=c=0x404040:size=640x360:rate=30:duration=20,\
    drawbox=x=0:y=0:w=160:h=90:color=red:t=fill,\
    drawbox=x=480:y=0:w=160:h=90:color=lime:t=fill,\
    drawbox=x=0:y=270:w=160:h=90:color=blue:t=fill,\
    drawbox=x=480:y=270:w=160:h=90:color=yellow:t=fill,\
    drawbox=x=300:y=0:w=40:h=360:color=white:t=fill";

pub fn files() -> Vec<std::path::PathBuf> {
    let dir = super::dir().join(DIR);
    std::iter::once(BASE)
        .chain(VARIANTS.iter().map(|(name, _)| *name))
        .map(|name| dir.join(name))
        .collect()
}

impl Generator {
    pub(super) fn rotated_files(&mut self, root: &Path) -> Result<()> {
        std::fs::create_dir_all(root)?;
        let base = root.join(BASE);
        let fresh = self.step(&base, |g, out| g.rotated_base(out))?;
        for (name, options) in VARIANTS {
            let target = root.join(name);
            if fresh && target.exists() {
                std::fs::remove_file(&target)?;
            }
            self.step(&target, |g, out| g.rotated_variant(&base, options, out))?;
        }
        Ok(())
    }

    fn rotated_base(&self, out: &Path) -> Result<Outcome> {
        let mut cmd = self.ffmpeg();
        cmd.args(["-f", "lavfi", "-i", PICTURE])
            .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-g", "15"])
            .args(["-f", "mp4"])
            .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }

    fn rotated_variant(&self, base: &Path, options: &[&str], out: &Path) -> Result<Outcome> {
        let mut cmd = self.ffmpeg();
        cmd.args(options)
            .arg("-i")
            .arg(base)
            .args(["-c", "copy", "-f", "mp4"])
            .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }
}
