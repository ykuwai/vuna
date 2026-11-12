//! What is shown where two kept parts meet: a dissolve, a wipe, a slide... One effect (a kind and
//! a length) is set for the whole edit; it is made at every join the cuts leave.
//!
//! A transition overlaps the end of one part with the start of the next, so each join makes the
//! result `secs` shorter. The picture and every sound stream are joined by `xfade` and
//! `acrossfade` (the sound by a plain triangle cross fade). A part shorter than twice the length
//! shortens the transition: `secs` is at most half of both neighbours, so two joins never
//! overlap. Too short a join (under [`MIN_SECS`]) stays a hard cut.
//!
//! An edit with a transition and more than one kept part is always made again in full (exact
//! mode): there is no copying a picture that is blended.

use serde::{Deserialize, Serialize};

/// The shortest transition that is made; shorter joins stay cuts.
pub const MIN_SECS: f64 = 0.1;
/// The longest transition that can be set.
pub const MAX_SECS: f64 = 5.0;
/// The length a new transition starts with.
pub const DEFAULT_SECS: f64 = 0.6;

/// The look of a transition. The ids are what the sidecar and the assistant's tools say.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The classic cross dissolve.
    Fade,
    /// Out to black, then in.
    FadeBlack,
    /// Out to white, then in.
    FadeWhite,
    /// A hard edge sweeping to the left / right.
    WipeLeft,
    WipeRight,
    /// The next part pushes the last one out to the left / right.
    SlideLeft,
    SlideRight,
    /// A circle opening from the middle.
    Circle,
    /// The next part opens as a vertical split.
    VerticalOpen,
    /// A blurry zoom into the next part.
    ZoomIn,
    /// Blocks of growing size.
    Pixelize,
    /// A sweep around the middle, like a clock hand.
    Radial,
}

impl Kind {
    pub const ALL: [Kind; 12] = [
        Kind::Fade,
        Kind::FadeBlack,
        Kind::FadeWhite,
        Kind::WipeLeft,
        Kind::WipeRight,
        Kind::SlideLeft,
        Kind::SlideRight,
        Kind::Circle,
        Kind::VerticalOpen,
        Kind::ZoomIn,
        Kind::Pixelize,
        Kind::Radial,
    ];

    /// The id used in files and tools.
    pub fn id(self) -> &'static str {
        match self {
            Kind::Fade => "fade",
            Kind::FadeBlack => "fade_black",
            Kind::FadeWhite => "fade_white",
            Kind::WipeLeft => "wipe_left",
            Kind::WipeRight => "wipe_right",
            Kind::SlideLeft => "slide_left",
            Kind::SlideRight => "slide_right",
            Kind::Circle => "circle",
            Kind::VerticalOpen => "vertical_open",
            Kind::ZoomIn => "zoom_in",
            Kind::Pixelize => "pixelize",
            Kind::Radial => "radial",
        }
    }

    pub fn from_id(id: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.id() == id)
    }

    /// The position in [`Kind::ALL`], for the UI.
    pub fn index(self) -> usize {
        Kind::ALL.iter().position(|&k| k == self).unwrap_or(0)
    }

    /// The `xfade` transition's name.
    pub fn xfade(self) -> &'static str {
        match self {
            Kind::Fade => "fade",
            Kind::FadeBlack => "fadeblack",
            Kind::FadeWhite => "fadewhite",
            Kind::WipeLeft => "wipeleft",
            Kind::WipeRight => "wiperight",
            Kind::SlideLeft => "slideleft",
            Kind::SlideRight => "slideright",
            Kind::Circle => "circleopen",
            Kind::VerticalOpen => "vertopen",
            Kind::ZoomIn => "zoomin",
            Kind::Pixelize => "pixelize",
            Kind::Radial => "radial",
        }
    }
}

/// A kind and a length (seconds): the effect made at every join.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    pub kind: Kind,
    pub secs: f64,
}

impl Transition {
    /// A transition with its length put within the allowed range.
    pub fn new(kind: Kind, secs: f64) -> Transition {
        let secs = if secs.is_finite() { secs } else { DEFAULT_SECS };
        Transition {
            kind,
            secs: (secs.clamp(MIN_SECS, MAX_SECS) * 100.0).round() / 100.0,
        }
    }
}

/// One made join of a plan: between kept part `k` and `k + 1`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Join {
    pub kind: Kind,
    /// The overlap, seconds.
    pub secs: f64,
}

/// The joins for parts of the given lengths (seconds): `None` where the neighbours are too short
/// for a transition to be seen.
pub fn joins(t: Transition, lens: &[f64]) -> Vec<Option<Join>> {
    lens.windows(2)
        .map(|w| {
            let secs = t.secs.min(w[0] / 2.0).min(w[1] / 2.0);
            // A whole number of hundredths, so the sound and the picture agree on the length.
            let secs = (secs * 100.0).floor() / 100.0;
            (secs >= MIN_SECS).then_some(Join { kind: t.kind, secs })
        })
        .collect()
}

/// How much shorter the joins make the result, seconds.
pub fn overlap(joins: &[Option<Join>]) -> f64 {
    joins.iter().flatten().map(|j| j.secs).sum()
}

/// The filters that join the parts `<v>t0..` / `<a>t0..` (lengths `lens`) into one stream. The
/// picture goes to `[out_v]` (when `video`), each sound stream named in `audio` (the label
/// prefixes: `a0` reads `[a0t0]`.. and makes `[a0]`) to its own label.
///
/// `names` maps a sound stream's prefix to the label it writes (`a0` -> `a0body`).
pub fn join_graph(
    joins: &[Option<Join>],
    lens: &[f64],
    video: Option<(&str, &str)>,
    audio: &[(String, String)],
) -> String {
    use std::fmt::Write as _;
    let mut g = String::new();
    // The picture: `xfade` needs the length of everything joined so far to place the overlap.
    if let Some((prefix, out)) = video {
        let mut acc = lens[0];
        let mut cur = format!("{prefix}t0");
        for (j, join) in joins.iter().enumerate() {
            let next = format!("{prefix}t{}", j + 1);
            let last = j + 1 == joins.len();
            let to = if last {
                out.to_string()
            } else {
                format!("{prefix}j{}", j + 1)
            };
            match join {
                Some(x) => {
                    let _ = write!(
                        g,
                        "[{cur}][{next}]xfade=transition={}:duration={}:offset={}",
                        x.kind.xfade(),
                        x.secs,
                        crate::graph::num((acc - x.secs).max(0.0))
                    );
                    acc += lens[j + 1] - x.secs;
                }
                None => {
                    let _ = write!(g, "[{cur}][{next}]concat=n=2:v=1:a=0");
                    acc += lens[j + 1];
                }
            }
            let _ = write!(g, "[{to}];");
            cur = to;
        }
    }
    for (prefix, out) in audio {
        let mut cur = format!("{prefix}t0");
        for (j, join) in joins.iter().enumerate() {
            let next = format!("{prefix}t{}", j + 1);
            let to = if j + 1 == joins.len() {
                out.clone()
            } else {
                format!("{prefix}j{}", j + 1)
            };
            match join {
                Some(x) => {
                    let _ = write!(g, "[{cur}][{next}]acrossfade=d={}:c1=tri:c2=tri", x.secs);
                }
                None => {
                    let _ = write!(g, "[{cur}][{next}]concat=n=2:v=0:a=1");
                }
            }
            let _ = write!(g, "[{to}];");
            cur = to;
        }
    }
    g
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_and_are_unique() {
        for k in Kind::ALL {
            assert_eq!(Kind::from_id(k.id()), Some(k));
            assert_eq!(Kind::ALL[k.index()], k);
        }
        assert_eq!(Kind::from_id("nope"), None);
    }

    #[test]
    fn a_length_stays_in_range() {
        assert_eq!(Transition::new(Kind::Fade, 0.0).secs, MIN_SECS);
        assert_eq!(Transition::new(Kind::Fade, 99.0).secs, MAX_SECS);
        assert_eq!(Transition::new(Kind::Fade, f64::NAN).secs, DEFAULT_SECS);
        assert_eq!(Transition::new(Kind::Fade, 0.456).secs, 0.46);
    }

    #[test]
    fn short_neighbours_shorten_or_drop_the_join() {
        let t = Transition::new(Kind::Fade, 1.0);
        let j = joins(t, &[10.0, 1.2, 10.0, 0.1, 5.0]);
        assert_eq!(j[0].map(|x| x.secs), Some(0.6));
        assert_eq!(j[1].map(|x| x.secs), Some(0.6));
        assert_eq!(j[2], None);
        assert_eq!(j[3], None);
        assert!((overlap(&j) - 1.2).abs() < 1e-9);
    }

    #[test]
    fn the_graph_chains_xfade_with_running_offsets() {
        let t = Transition::new(Kind::Fade, 1.0);
        let lens = [5.0, 5.0, 5.0];
        let j = joins(t, &lens);
        let g = join_graph(&j, &lens, Some(("v", "v")), &[("a0".into(), "a0".into())]);
        assert!(
            g.contains("[vt0][vt1]xfade=transition=fade:duration=1:offset=4[vj1];"),
            "{g}"
        );
        assert!(
            g.contains("[vj1][vt2]xfade=transition=fade:duration=1:offset=8[v];"),
            "{g}"
        );
        assert!(
            g.contains("[a0t0][a0t1]acrossfade=d=1:c1=tri:c2=tri[a0j1];"),
            "{g}"
        );
        assert!(
            g.contains("[a0j1][a0t2]acrossfade=d=1:c1=tri:c2=tri[a0];"),
            "{g}"
        );
    }

    #[test]
    fn a_dropped_join_is_a_concat() {
        let t = Transition::new(Kind::Fade, 1.0);
        let lens = [5.0, 0.1];
        let j = joins(t, &lens);
        let g = join_graph(&j, &lens, Some(("v", "v")), &[]);
        assert_eq!(g, "[vt0][vt1]concat=n=2:v=1:a=0[v];");
    }
}
