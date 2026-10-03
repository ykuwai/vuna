//! `scenes-rooms.mp4` (D-093): a 6 minute clip that mimics the case automatic chapters get wrong.
//! Many hard cuts between different shots of one place must make one chapter; only the change of
//! place makes another. It is an indoor block (warm, dark colours), an outdoor block (cool, green
//! and blue, bright) and an indoor block again, each with a dozen cuts.

use std::path::Path;

use anyhow::Result;

use super::{Generator, Outcome};
use crate::util;

pub(super) const ROOMS: &str = "scenes-rooms.mp4";
pub(super) const ROOMS_TRUTH: &str = "scenes-rooms.txt";
const FPS: u32 = 15;
const SIZE: &str = "s=320x180";

#[derive(Clone, Copy)]
pub(super) enum Place {
    Indoor,
    Outdoor,
}

/// The shots: (place, length in seconds). The lengths vary on purpose (some far below the minimum
/// chapter length, some above) so that merging the weak cuts is the detector's doing, not the
/// minimum length's.
const SHOTS: [(Place, u32); 38] = [
    // Indoor, 0 to 110 s.
    (Place::Indoor, 14),
    (Place::Indoor, 6),
    (Place::Indoor, 11),
    (Place::Indoor, 5),
    (Place::Indoor, 9),
    (Place::Indoor, 8),
    (Place::Indoor, 12),
    (Place::Indoor, 7),
    (Place::Indoor, 10),
    (Place::Indoor, 6),
    (Place::Indoor, 13),
    (Place::Indoor, 9),
    // Outdoor, 110 to 251 s.
    (Place::Outdoor, 12),
    (Place::Outdoor, 9),
    (Place::Outdoor, 15),
    (Place::Outdoor, 7),
    (Place::Outdoor, 11),
    (Place::Outdoor, 10),
    (Place::Outdoor, 13),
    (Place::Outdoor, 8),
    (Place::Outdoor, 12),
    (Place::Outdoor, 6),
    (Place::Outdoor, 14),
    (Place::Outdoor, 9),
    (Place::Outdoor, 15),
    // Indoor again, 251 to 361 s.
    (Place::Indoor, 10),
    (Place::Indoor, 7),
    (Place::Indoor, 12),
    (Place::Indoor, 6),
    (Place::Indoor, 11),
    (Place::Indoor, 9),
    (Place::Indoor, 8),
    (Place::Indoor, 13),
    (Place::Indoor, 7),
    (Place::Indoor, 12),
    (Place::Indoor, 5),
    (Place::Indoor, 6),
    (Place::Indoor, 4),
];

/// The lavfi source of shot number `i`; neighbours differ in layout and motion.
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

/// Colours the shot with the palette and the lighting of its place: the picture keeps its layout,
/// but its own colours are mostly washed out, so every shot of one place lands in the same few
/// hues and the same range of brightness.
pub(super) fn grade(place: Place, i: usize) -> String {
    let shift = (i % 5) as f32 * 4.0 - 8.0;
    match place {
        Place::Indoor => format!(
            "hue=s=0.35,colorchannelmixer=rr=0.8:rg=0.5:rb=0.2:gr=0.45:gg=0.4:gb=0.15:br=0.15:bg=0.1:bb=0.1,\
             hue=h={shift},eq=contrast=0.6:brightness=-0.12"
        ),
        Place::Outdoor => format!(
            "hue=s=0.35,colorchannelmixer=rr=0.15:rg=0.1:rb=0.1:gr=0.3:gg=0.7:gb=0.25:br=0.35:bg=0.3:bb=0.8,\
             hue=h={shift},eq=contrast=0.6:brightness=0.22:saturation=1.2"
        ),
    }
}

/// The chapter starts one would expect: the change of place.
fn truth() -> String {
    let mut text = String::from("# Place changes of scenes-rooms.mp4 (seconds)\n");
    let mut at = 0;
    let mut previous = None;
    for (place, secs) in SHOTS {
        let indoor = matches!(place, Place::Indoor);
        if previous.is_some_and(|p| p != indoor) {
            text.push_str(&format!("{at}.000\n"));
        }
        previous = Some(indoor);
        at += secs;
    }
    text
}

impl Generator {
    pub(super) fn rooms_files(&mut self, dir: &Path) -> Result<()> {
        self.step(&dir.join(ROOMS), |g, out| g.rooms(out))?;
        self.step(&dir.join(ROOMS_TRUTH), |_, out| {
            std::fs::write(out, truth())?;
            Ok(Outcome::Created)
        })?;
        Ok(())
    }

    fn rooms(&self, out: &Path) -> Result<Outcome> {
        let mut graph = String::new();
        let mut labels = String::new();
        for (i, (place, secs)) in SHOTS.iter().enumerate() {
            graph.push_str(&format!(
                "{},trim=end_frame={},setpts=PTS-STARTPTS,format=rgb24,{},\
                 setsar=1,format=yuv420p[s{i}];",
                source(i),
                secs * FPS,
                grade(*place, i)
            ));
            labels.push_str(&format!("[s{i}]"));
        }
        graph.push_str(&format!(
            "{labels}concat=n={}:v=1:a=0,fps={FPS}[out]",
            SHOTS.len()
        ));
        let mut cmd = self.ffmpeg();
        cmd.args(["-filter_complex", &graph, "-map", "[out]"])
            .args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "30"])
            .args(["-pix_fmt", "yuv420p", "-movflags", "+faststart"])
            .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }
}
