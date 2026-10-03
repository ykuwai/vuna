//! Clips that mimic a film breaking its chapters with black.
//!
//! `scenes-fades.mp4` is 100 seconds: a fade out, a hold of black and a fade in; a dip to black
//! with no hold; a flash of two black frames inside a scene (no chapter); a hard cut to a dark
//! scene that is not black; and an opening fade in and a closing fade out and hold of black (no
//! chapters either). `scenes-fades-longgop.mp4` is the same film with a keyframe only every 37
//! seconds and none at cuts (the detector then decodes every frame); the first one has default
//! x264 settings, whose keyframes are within about 10 seconds (the detector reads the keyframes
//! and looks closer where they differ).
//!
//! `scenes-fades-long.mp4` is ten minutes of the same kind of film with a hard cut every 30
//! seconds inside each place: only the fades and the change to the dark place are chapters, since
//! a chapter list has room for few.

use std::path::Path;

use anyhow::Result;

use super::rooms::{Place, grade};
use super::{Generator, Outcome};
use crate::util;

pub(super) const FADES: &str = "scenes-fades.mp4";
pub(super) const FADES_LONG_GOP: &str = "scenes-fades-longgop.mp4";
pub(super) const FADES_LONG: &str = "scenes-fades-long.mp4";
pub(super) const FADES_TRUTH: &str = "scenes-fades.txt";
pub(super) const FADES_LONG_TRUTH: &str = "scenes-fades-long.txt";
const FPS: u32 = 24;
const SIZE: &str = "s=320x180";
/// A black piece at least this many frames long is a hold of black (a chapter break); shorter is
/// a flash.
const HOLD_FRAMES: u32 = 12;

/// What a piece of the film looks like.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Indoor,
    Outdoor,
    /// A dark scene that is not black: a night street.
    Dark,
}

/// A piece of the film, in order.
#[derive(Clone, Copy)]
enum Piece {
    /// A shot of `secs` seconds from lavfi source number `src`, graded like its place, with a one
    /// second fade in and/or out of black. `flash` is the frame where two black frames are drawn
    /// over it.
    Shot {
        src: usize,
        secs: u32,
        look: Look,
        fade_in: bool,
        fade_out: bool,
        flash: Option<u32>,
    },
    /// Black of this many frames.
    Black(u32),
}

const fn shot(src: usize, secs: u32, look: Look, fade_in: bool, fade_out: bool) -> Piece {
    Piece::Shot {
        src,
        secs,
        look,
        fade_in,
        fade_out,
        flash: None,
    }
}

/// The 100 second film. Every fade is one second.
fn short_film() -> Vec<Piece> {
    use Look::*;
    vec![
        // The opening fade in, then a fade out into a hold of 1.5 s of black.
        shot(0, 23, Indoor, true, true),
        Piece::Black(36),
        // A dip to black with no hold.
        shot(2, 23, Outdoor, true, true),
        // A flash of two black frames in the middle, then a hard cut.
        Piece::Shot {
            src: 5,
            secs: 20,
            look: Indoor,
            fade_in: true,
            fade_out: false,
            flash: Some(240),
        },
        // A dark scene, then a fade out into a hold of one second of black.
        shot(6, 18, Dark, false, true),
        Piece::Black(24),
        // The closing fade out and two seconds of black.
        shot(2, 14, Outdoor, true, true),
        Piece::Black(48),
    ]
}

/// The ten minute film: the same, but each place is four shots with hard cuts between them.
fn long_film() -> Vec<Piece> {
    use Look::*;
    let place = |sources: [usize; 4], look: Look, fade_in: bool, fade_out: bool, flash: bool| {
        (0..4)
            .map(|i| Piece::Shot {
                src: sources[i],
                secs: 30,
                look,
                fade_in: fade_in && i == 0,
                fade_out: fade_out && i == 3,
                flash: (flash && i == 1).then_some(300),
            })
            .collect::<Vec<_>>()
    };
    let mut film = place([0, 1, 3, 5], Indoor, true, true, false);
    film.push(Piece::Black(36));
    film.extend(place([2, 4, 0, 3], Outdoor, true, true, false));
    film.extend(place([5, 0, 1, 4], Indoor, true, false, true));
    film.extend(place([6, 3, 6, 0], Dark, false, true, false));
    film.push(Piece::Black(24));
    film.extend(place([2, 5, 4, 1], Outdoor, true, true, false));
    film.push(Piece::Black(48));
    film
}

/// Where the film's chapters start, in seconds: after a hold of black (where the picture comes
/// back), at the bottom of a dip to black and at a hard cut to another place. Not chapters: the
/// opening fade in, a flash of black frames, cuts inside a place and the closing fade out.
fn truth(film: &[Piece]) -> String {
    let mut text = String::from(
        "# Chapter starts (seconds): the end of a hold of black, the bottom of a dip to black\n\
         # and a hard cut between places. Not chapters: the opening fade in, the flash of two\n\
         # black frames, the cuts inside a place and the closing fade out.\n",
    );
    let fps = f64::from(FPS);
    let mut at = 0.0;
    let mut after_hold = false;
    let mut previous: Option<(Look, bool)> = None;
    for piece in film {
        match *piece {
            Piece::Black(frames) => {
                at += f64::from(frames) / fps;
                after_hold = frames >= HOLD_FRAMES;
            }
            Piece::Shot {
                secs,
                look,
                fade_in,
                fade_out,
                ..
            } => {
                let dip = fade_in && previous.is_some_and(|(_, out)| out);
                let hard_cut = !fade_in && previous.is_some_and(|(l, _)| l != look);
                if at > 0.0 && (after_hold || dip || hard_cut) {
                    text.push_str(&format!("{at:.3}\n"));
                }
                at += f64::from(secs);
                after_hold = false;
                previous = Some((look, fade_out));
            }
        }
    }
    text
}

/// The lavfi source of shot `src`.
fn source(src: usize) -> String {
    match src % 8 {
        0 => format!("testsrc2={SIZE}:r={FPS}"),
        1 => format!(
            "gradients={SIZE}:r={FPS}:c0=0xffffff:c1=0x000000:c2=0x808080:n=3:speed=0.02:seed=9"
        ),
        2 => format!("mandelbrot={SIZE}:r={FPS}"),
        3 => format!("rgbtestsrc={SIZE}:r={FPS}"),
        4 => format!(
            "life={SIZE}:r={FPS}:mold=10:ratio=0.15:seed=3:life_color=#ffffff:death_color=#404040:mold_color=#808080"
        ),
        5 => format!("smptebars={SIZE}:r={FPS}"),
        _ => format!("testsrc={SIZE}:r={FPS}"),
    }
}

fn dark_grade() -> &'static str {
    "hue=s=0.5,colorchannelmixer=rr=0.3:rg=0.2:rb=0.3:gr=0.1:gg=0.3:gb=0.3:br=0.2:bg=0.3:bb=0.9,\
     eq=contrast=0.7:brightness=-0.12"
}

impl Generator {
    pub(super) fn fades_files(&mut self, dir: &Path) -> Result<()> {
        self.step(&dir.join(FADES), |g, out| g.fades(&short_film(), &[], out))?;
        self.step(&dir.join(FADES_LONG_GOP), |g, out| {
            g.fades(&short_film(), &["-g", "900", "-sc_threshold", "0"], out)
        })?;
        self.step(&dir.join(FADES_TRUTH), |_, out| {
            std::fs::write(out, truth(&short_film()))?;
            Ok(Outcome::Created)
        })?;
        self.step(&dir.join(FADES_LONG), |g, out| {
            g.fades(&long_film(), &[], out)
        })?;
        self.step(&dir.join(FADES_LONG_TRUTH), |_, out| {
            std::fs::write(out, truth(&long_film()))?;
            Ok(Outcome::Created)
        })?;
        Ok(())
    }

    fn fades(&self, film: &[Piece], x264_args: &[&str], out: &Path) -> Result<Outcome> {
        let mut graph = String::new();
        let mut labels = String::new();
        for (i, piece) in film.iter().enumerate() {
            match *piece {
                Piece::Shot {
                    src,
                    secs,
                    look,
                    fade_in,
                    fade_out,
                    flash,
                } => {
                    let grading = match look {
                        Look::Indoor => grade(Place::Indoor, i),
                        Look::Outdoor => grade(Place::Outdoor, i),
                        Look::Dark => dark_grade().to_owned(),
                    };
                    graph.push_str(&format!(
                        "{},trim=end_frame={},setpts=PTS-STARTPTS,format=rgb24,{grading},\
                         setsar=1,format=yuv420p",
                        source(src),
                        secs * FPS,
                    ));
                    if let Some(frame) = flash {
                        graph.push_str(&format!(
                            ",drawbox=x=0:y=0:w=iw:h=ih:color=black:t=fill:\
                             enable='between(n,{frame},{})'",
                            frame + 1
                        ));
                    }
                    if fade_in {
                        graph.push_str(",fade=t=in:st=0:d=1");
                    }
                    if fade_out {
                        graph.push_str(&format!(",fade=t=out:st={}:d=1", secs - 1));
                    }
                    graph.push_str(&format!("[s{i}];"));
                }
                Piece::Black(frames) => graph.push_str(&format!(
                    "color=c=black:{SIZE}:r={FPS},trim=end_frame={frames},setpts=PTS-STARTPTS,\
                     format=yuv420p,setsar=1[s{i}];"
                )),
            }
            labels.push_str(&format!("[s{i}]"));
        }
        graph.push_str(&format!(
            "{labels}concat=n={}:v=1:a=0,fps={FPS}[out]",
            film.len()
        ));
        let mut cmd = self.ffmpeg();
        cmd.args(["-filter_complex", &graph, "-map", "[out]"])
            .args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "28"])
            .args(x264_args)
            .args(["-pix_fmt", "yuv420p", "-movflags", "+faststart"])
            .arg(out);
        util::run(&mut cmd)?;
        Ok(Outcome::Created)
    }
}
