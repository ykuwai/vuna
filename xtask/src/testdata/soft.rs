//! `scenes-soft.mp4` (D-100): 20 minutes that mimic the statistics of real footage. Hard cuts
//! between shots of nine places, but every picture is a muted, single-tinted grey pattern, so a
//! place keeps one palette, the cuts inside a place change only the layout and the brightness
//! a little, and the places differ by a rotation of the tint. The significances of its cuts are
//! 0.10 to 0.60 with a median of 0.22, and only a few reach 0.45 (D-093 asked 0.45 of a 20 minute
//! video and found no chapter at all here). The places are the chapters one would wish for, but the
//! tint steps are so small that finding about half of the eight changes is a good result.

use std::path::Path;

use anyhow::Result;

use super::{Generator, Outcome};
use crate::util;

pub(super) const SOFT: &str = "scenes-soft.mp4";
pub(super) const SOFT_TRUTH: &str = "scenes-soft.txt";
const FPS: u32 = 12;
const SIZE: &str = "s=320x180";
const TOTAL: u32 = 1200;
const PLACES: usize = 9;
/// Hue rotation between neighbouring places, in degrees.
const HUE_STEP: usize = 45;

/// Shot lengths in seconds (8 to 15), 104 shots that add up to [`TOTAL`].
fn shots() -> Vec<u32> {
    let mut lens = Vec::new();
    let mut at = 0;
    while at < TOTAL {
        let i = lens.len() as u32;
        let mut len = (8 + (i * 5 + i / 3) % 8).min(TOTAL - at);
        if TOTAL - at - len < 6 {
            len = TOTAL - at;
        }
        lens.push(len);
        at += len;
    }
    lens
}

fn place_of(shot: usize, shots: usize) -> usize {
    shot * PLACES / shots
}

fn source(i: usize) -> String {
    match i % 8 {
        0 => format!("testsrc2={SIZE}:r={FPS}"),
        1 => format!(
            "gradients={SIZE}:r={FPS}:c0=0xffffff:c1=0x000000:c2=0x808080:n=3:speed=0.02:seed={}",
            i + 3
        ),
        2 => format!("mandelbrot={SIZE}:r={FPS}"),
        3 => format!("rgbtestsrc={SIZE}:r={FPS}"),
        4 => format!(
            "life={SIZE}:r={FPS}:mold=10:ratio=0.15:seed={}:life_color=#ffffff:death_color=#404040:mold_color=#808080",
            i + 1
        ),
        5 => format!("smptebars={SIZE}:r={FPS}"),
        6 => format!("testsrc={SIZE}:r={FPS}"),
        _ => format!(
            "gradients={SIZE}:r={FPS}:c0=0x203040:c1=0xf0f0e0:x0=0:y0=0:x1=320:y1=0:speed=0.01:seed={}",
            i + 5
        ),
    }
}

/// Grey, tinted amber, rotated to the place's hue, low contrast, and a small brightness change
/// per shot.
fn grade(place: usize, i: usize) -> String {
    let jitter = [-0.12, 0.0, 0.12, 0.06, -0.06][(i * 3 + i / 4) % 5];
    format!(
        "hue=s=0,colorchannelmixer=rr=0.95:gg=0.7:bb=0.45,hue=h={},eq=contrast=0.5:brightness={jitter}",
        place * HUE_STEP
    )
}

/// The starts of the places after the first, in seconds.
fn truth() -> String {
    let lens = shots();
    let mut text = String::from("# Changes of place of scenes-soft.mp4 (seconds)\n");
    let mut at = 0;
    for (i, len) in lens.iter().enumerate() {
        if i > 0 && place_of(i, lens.len()) != place_of(i - 1, lens.len()) {
            text.push_str(&format!("{at}.000\n"));
        }
        at += len;
    }
    text
}

impl Generator {
    pub(super) fn soft_files(&mut self, dir: &Path) -> Result<()> {
        self.step(&dir.join(SOFT), |g, out| g.soft(out))?;
        self.step(&dir.join(SOFT_TRUTH), |_, out| {
            std::fs::write(out, truth())?;
            Ok(Outcome::Created)
        })?;
        Ok(())
    }

    fn soft(&self, out: &Path) -> Result<Outcome> {
        let lens = shots();
        let mut graph = String::new();
        let mut labels = String::new();
        for (i, secs) in lens.iter().enumerate() {
            graph.push_str(&format!(
                "{},trim=end_frame={},setpts=PTS-STARTPTS,format=rgb24,{},\
                 setsar=1,format=yuv420p[s{i}];",
                source(i),
                secs * FPS,
                grade(place_of(i, lens.len()), i)
            ));
            labels.push_str(&format!("[s{i}]"));
        }
        graph.push_str(&format!(
            "{labels}concat=n={}:v=1:a=0,fps={FPS}[out]",
            lens.len()
        ));
        // The graph has a hundred inputs: too long for the command line on Windows.
        let script = out.with_extension("graph.txt");
        std::fs::write(&script, &graph)?;
        let mut cmd = self.ffmpeg();
        cmd.arg("-filter_complex_script")
            .arg(&script)
            .args(["-map", "[out]"])
            .args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "34"])
            // A keyframe every 10 s, so that keyframe mode is used.
            .args([
                "-g",
                "120",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
            ])
            .arg(out);
        let result = util::run(&mut cmd);
        let _ = std::fs::remove_file(&script);
        result?;
        Ok(Outcome::Created)
    }
}
