//! A seek must never run a video off its end by accident (D-121). Skimming forward with the
//! arrow keys would otherwise reach the end, let autoplay move on, and leave no way back to the
//! old video's last moments. A seek that would land at or beyond the end stops just before it
//! instead; a deliberate press after a pause (D-130, tightened in D-131) goes on to the next video. Pure
//! functions only: the player and the app keep the state.

use crate::seek::SeekTarget;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// How far before the end a seek that would reach it stops, in seconds.
pub const END_MARGIN: f64 = 0.1;

/// Settings, "Stop at the end of a video": how long a held video waits before a forward key may
/// go on to the next one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EndStop {
    /// 2 s after the hold began and 1.5 s after the previous forward press.
    #[default]
    Standard,
    /// 4 s and 2.5 s.
    Slow,
    /// 1 s and 0.8 s.
    Short,
    /// Seeks run into the end like any other position, and autoplay goes on at once.
    Off,
    /// A name this build does not know (a newer vuna wrote it) reads as the default.
    #[serde(other, rename = "unknown")]
    Unknown,
}

/// The two waits a forward key must have outlasted, see [`forward_press`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waits {
    /// Since the hold began.
    pub hold: Duration,
    /// Since the previous forward press (a mashed or tapped key keeps this going).
    pub gap: Duration,
}

impl EndStop {
    /// The choices in the order Settings lists them.
    pub const ALL: [EndStop; 4] = [
        EndStop::Standard,
        EndStop::Slow,
        EndStop::Short,
        EndStop::Off,
    ];

    /// What the setting means; an unknown name is the default.
    pub fn resolved(self) -> Self {
        match self {
            EndStop::Unknown => EndStop::Standard,
            other => other,
        }
    }

    /// The number Settings keeps the choice by, see [`EndStop::ALL`].
    pub fn to_index(self) -> i32 {
        let me = self.resolved();
        Self::ALL.iter().position(|&c| c == me).unwrap_or(0) as i32
    }

    pub fn from_index(index: i32) -> Self {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
            .unwrap_or_default()
    }

    /// Whether a seek to the end stops there at all.
    pub fn holds(self) -> bool {
        self.resolved() != EndStop::Off
    }

    /// The waits, or `None` with the setting off.
    pub fn waits(self) -> Option<Waits> {
        let ms = |h, g| Waits {
            hold: Duration::from_millis(h),
            gap: Duration::from_millis(g),
        };
        match self.resolved() {
            EndStop::Standard => Some(ms(2000, 1500)),
            EndStop::Slow => Some(ms(4000, 2500)),
            EndStop::Short => Some(ms(1000, 800)),
            _ => None,
        }
    }
}

/// Where a seek goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Landing {
    /// Somewhere inside the video.
    Seek(f64),
    /// At or beyond the end: stop here, paused, and wait.
    End(f64),
    /// Nowhere that can be told (the length is unknown): leave the position alone.
    Nowhere,
}

/// Resolves `target` like [`SeekTarget::resolve`], but a landing at or beyond the end (within
/// [`END_MARGIN`]) is reported as [`Landing::End`] with the last moment to stop at. With an
/// unknown `duration` (0, negative or not finite) nothing is clamped at the top. With `stop`
/// false (setting off) the end is an ordinary position, as before D-130.
pub fn land(
    target: SeekTarget,
    position: f64,
    duration: f64,
    chapter_starts: &[f64],
    stop: bool,
) -> Landing {
    let known = duration.is_finite() && duration > 0.0;
    if !known {
        if matches!(target, SeekTarget::Percent(_)) {
            return Landing::Nowhere;
        }
        let raw = target.resolve(position, f64::MAX, chapter_starts);
        return if raw >= f64::MAX || raw.is_nan() {
            Landing::Nowhere
        } else {
            Landing::Seek(raw)
        };
    }
    let resolved = target.resolve(position, duration, chapter_starts);
    let last = (duration - END_MARGIN).max(0.0);
    if stop && resolved >= last {
        Landing::End(last)
    } else {
        Landing::Seek(resolved)
    }
}

/// What a forward-seek key does while the video is held at its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// Nothing moves; the wait starts over.
    Hold,
    /// On to the next video.
    Next,
}

/// Which message the held video shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hint {
    /// A press now would only hold.
    Wait,
    /// A press now goes on.
    Ready,
}

/// `since_hold` is the time since the video was stopped at its end, `since_press` the time since
/// the last forward press (or since the hold began when there was none). A key-repeat event
/// never moves on, and neither does a press that comes before both waits are over.
pub fn forward_press(
    waits: Waits,
    since_hold: Duration,
    since_press: Duration,
    repeat: bool,
) -> Press {
    if !repeat && since_hold >= waits.hold && since_press >= waits.gap {
        Press::Next
    } else {
        Press::Hold
    }
}

/// The message for a held video, with the same waits a press is judged by.
pub fn hint(waits: Waits, since_hold: Duration, since_press: Duration) -> Hint {
    match forward_press(waits, since_hold, since_press, false) {
        Press::Next => Hint::Ready,
        Press::Hold => Hint::Wait,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SeekTarget::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_seek_inside_goes_there() {
        assert_eq!(
            land(Relative(10.0), 5.0, 60.0, &[], true),
            Landing::Seek(15.0)
        );
        assert_eq!(
            land(Relative(-10.0), 5.0, 60.0, &[], true),
            Landing::Seek(0.0)
        );
        assert_eq!(
            land(Percent(50.0), 0.0, 60.0, &[], true),
            Landing::Seek(30.0)
        );
        assert_eq!(
            land(Absolute(0.0), 30.0, 60.0, &[], true),
            Landing::Seek(0.0)
        );
    }

    #[test]
    fn reaching_or_passing_the_end_stops_just_before() {
        assert_eq!(
            land(Relative(10.0), 55.0, 60.0, &[], true),
            Landing::End(59.9)
        );
        assert_eq!(
            land(Relative(5.0), 55.0, 60.0, &[], true),
            Landing::End(59.9)
        );
        assert_eq!(
            land(Percent(100.0), 0.0, 60.0, &[], true),
            Landing::End(59.9)
        );
        assert_eq!(
            land(Absolute(60.0), 0.0, 60.0, &[], true),
            Landing::End(59.9)
        );
        assert_eq!(
            land(Absolute(59.95), 0.0, 60.0, &[], true),
            Landing::End(59.9)
        );
        assert_eq!(
            land(Absolute(59.8), 0.0, 60.0, &[], true),
            Landing::Seek(59.8)
        );
    }

    #[test]
    fn the_last_chapter_goes_to_the_end() {
        let starts = [0.0, 20.0, 40.0];
        assert_eq!(
            land(Chapter(1), 10.0, 60.0, &starts, true),
            Landing::Seek(20.0)
        );
        assert_eq!(
            land(Chapter(1), 45.0, 60.0, &starts, true),
            Landing::End(59.9)
        );
        assert_eq!(
            land(Chapter(-1), 45.0, 60.0, &starts, true),
            Landing::Seek(40.0)
        );
    }

    #[test]
    fn a_video_shorter_than_the_margin_stops_at_the_start() {
        assert_eq!(land(Relative(1.0), 0.0, 0.05, &[], true), Landing::End(0.0));
        assert_eq!(land(Absolute(0.0), 0.0, 0.05, &[], true), Landing::End(0.0));
    }

    #[test]
    fn going_back_from_the_end_is_a_normal_seek() {
        assert_eq!(
            land(Relative(-5.0), 59.9, 60.0, &[], true),
            Landing::Seek(54.9)
        );
        assert_eq!(
            land(Absolute(0.0), 59.9, 60.0, &[], true),
            Landing::Seek(0.0)
        );
    }

    #[test]
    fn an_unknown_length_never_clamps_at_the_top() {
        for d in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(land(Relative(10.0), 5.0, d, &[], true), Landing::Seek(15.0));
            assert_eq!(land(Relative(-10.0), 5.0, d, &[], true), Landing::Seek(0.0));
            assert_eq!(land(Absolute(90.0), 5.0, d, &[], true), Landing::Seek(90.0));
            assert_eq!(land(Percent(50.0), 5.0, d, &[], true), Landing::Nowhere);
            assert_eq!(land(Chapter(1), 5.0, d, &[], true), Landing::Nowhere);
            assert_eq!(
                land(Chapter(1), 5.0, d, &[0.0, 30.0], true),
                Landing::Seek(30.0)
            );
        }
    }

    const STD: Waits = Waits {
        hold: Duration::from_millis(2000),
        gap: Duration::from_millis(1500),
    };

    /// Plays a series of forward presses (milliseconds after the hold began) the way the app
    /// does: a press that holds re-arms the gap. Returns the time of the press that went on.
    fn first_next(waits: Waits, presses: &[u64]) -> Option<u64> {
        let mut last = 0;
        for &t in presses {
            if forward_press(waits, ms(t), ms(t - last), false) == Press::Next {
                return Some(t);
            }
            last = t;
        }
        None
    }

    #[test]
    fn four_quick_presses_never_skip() {
        assert_eq!(first_next(STD, &[0, 150, 300, 450, 600]), None);
        assert_eq!(first_next(STD, &[100, 250, 400, 550]), None);
    }

    #[test]
    fn mashing_for_a_long_time_never_skips() {
        let presses: Vec<u64> = (1..80).map(|i| i * 150).collect();
        assert_eq!(first_next(STD, &presses), None);
    }

    #[test]
    fn presses_a_second_apart_never_skip() {
        let presses: Vec<u64> = (1..30).map(|i| i * 1000).collect();
        assert_eq!(first_next(STD, &presses), None);
        let presses: Vec<u64> = (1..30).map(|i| i * 1400).collect();
        assert_eq!(first_next(STD, &presses), None);
    }

    #[test]
    fn one_press_after_a_quiet_moment_skips() {
        assert_eq!(first_next(STD, &[2500]), Some(2500));
        assert_eq!(first_next(STD, &[300, 2500]), Some(2500));
        // Quiet for the gap but the hold is still young.
        assert_eq!(first_next(STD, &[1600]), None);
        // Past the hold but the last press was too near.
        assert_eq!(first_next(STD, &[1000, 2200]), None);
        assert_eq!(first_next(STD, &[1000, 2200, 3800]), Some(3800));
    }

    #[test]
    fn the_waits_are_exact() {
        assert_eq!(forward_press(STD, ms(1999), ms(5000), false), Press::Hold);
        assert_eq!(forward_press(STD, ms(2000), ms(1499), false), Press::Hold);
        assert_eq!(forward_press(STD, ms(2000), ms(1500), false), Press::Next);
    }

    #[test]
    fn key_repeat_never_moves_on() {
        assert_eq!(forward_press(STD, ms(9000), ms(9000), true), Press::Hold);
    }

    #[test]
    fn the_hint_follows_the_same_waits() {
        assert_eq!(hint(STD, ms(100), ms(100)), Hint::Wait);
        assert_eq!(hint(STD, ms(2100), ms(900)), Hint::Wait);
        assert_eq!(hint(STD, ms(2100), ms(1500)), Hint::Ready);
    }

    #[test]
    fn the_choices() {
        assert_eq!(EndStop::default().waits(), Some(STD));
        assert_eq!(EndStop::Slow.waits().unwrap().hold, ms(4000));
        assert_eq!(EndStop::Short.waits().unwrap().hold, ms(1000));
        assert_eq!(EndStop::Off.waits(), None);
        assert!(!EndStop::Off.holds());
        assert!(EndStop::Short.holds());
        for (i, c) in EndStop::ALL.iter().enumerate() {
            assert_eq!(EndStop::from_index(i as i32), *c);
            assert_eq!(c.to_index(), i as i32);
        }
        assert_eq!(EndStop::from_index(-1), EndStop::Standard);
        assert_eq!(EndStop::from_index(9), EndStop::Standard);
    }

    #[test]
    fn the_short_and_slow_choices_change_the_waits() {
        let short = EndStop::Short.waits().unwrap();
        assert_eq!(first_next(short, &[300, 1200]), Some(1200));
        assert_eq!(
            first_next(EndStop::Slow.waits().unwrap(), &[3000, 6000]),
            Some(6000)
        );
    }

    #[test]
    fn an_unknown_name_reads_as_the_default() {
        let c: EndStop = serde_json::from_str("\"later\"").unwrap();
        assert_eq!(c.resolved(), EndStop::Standard);
        assert_eq!(c.waits(), Some(STD));
        let off: EndStop = serde_json::from_str("\"off\"").unwrap();
        assert_eq!(off, EndStop::Off);
        assert_eq!(serde_json::to_string(&EndStop::Slow).unwrap(), "\"slow\"");
    }

    #[test]
    fn with_the_stop_off_the_end_is_an_ordinary_position() {
        assert_eq!(
            land(Relative(10.0), 55.0, 60.0, &[], false),
            Landing::Seek(60.0)
        );
        assert_eq!(
            land(Percent(100.0), 0.0, 60.0, &[], false),
            Landing::Seek(60.0)
        );
        assert_eq!(
            land(Relative(10.0), 5.0, 60.0, &[], false),
            Landing::Seek(15.0)
        );
    }
}
