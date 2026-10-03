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

/// Where a held video that ran off its end anyway goes back to, seconds before the end.
pub const RECOVER_MARGIN: f64 = 0.5;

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
    /// The choices in the order Settings lists them: by how long they hold, the shortest first.
    pub const ALL: [EndStop; 4] = [
        EndStop::Off,
        EndStop::Short,
        EndStop::Standard,
        EndStop::Slow,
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

/// Whether a forward press comes from a key that is still down: it came from the keyboard and
/// either carries the repeat flag or no key has gone up since the press before (`ups` is the
/// window's count of releases, `mark` the count when that press was taken). Clicks on the skip
/// buttons are never held.
pub fn key_still_down(keyboard: bool, repeat: bool, ups: i32, mark: i32) -> bool {
    keyboard && (repeat || ups == mark)
}

/// `since_hold` is the time since the video was stopped at its end, `since_press` the time since
/// the last forward press (or since the hold began when there was none). `held` is true when the
/// key has not gone up since the press before (a key-repeat event, or a platform that does not
/// flag repeats): only a press the key was let go for moves on, and only once both waits are
/// over, so holding the key down never goes on however long the wait is.
pub fn forward_press(
    waits: Waits,
    since_hold: Duration,
    since_press: Duration,
    held: bool,
) -> Press {
    if !held && since_hold >= waits.hold && since_press >= waits.gap {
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

/// The ring beside the hold hint: it sweeps once over the hold time, so the viewer sees how long
/// to wait. `offset_ms` is how far into the hold it already is when the ring is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ring {
    pub total_ms: i32,
    pub offset_ms: i32,
}

/// The ring for a held video: none with the setting off (`waits` is `None`) or when there is no
/// next video to wait for. It runs for exactly `waits.hold`, and stays full after that.
pub fn ring(waits: Option<Waits>, since_hold: Duration, has_next: bool) -> Option<Ring> {
    let waits = waits.filter(|_| has_next)?;
    let ms = |d: Duration| i32::try_from(d.as_millis()).unwrap_or(i32::MAX);
    Some(Ring {
        total_ms: ms(waits.hold),
        offset_ms: ms(since_hold).min(ms(waits.hold)),
    })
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
    fn a_key_held_down_never_moves_on() {
        assert_eq!(forward_press(STD, ms(9000), ms(9000), true), Press::Hold);
    }

    /// A held key: one press, then repeats every 33 ms after a delay, for ten seconds, with the
    /// key never going up. Whatever the repeat flag says, nothing goes on.
    #[test]
    fn holding_the_key_for_a_long_time_never_goes_on() {
        let mut last = 0u64;
        for t in (0..10_000u64).step_by(33) {
            let held = t > 0;
            let p = forward_press(STD, ms(t), ms(t - last), held);
            assert_eq!(p, Press::Hold, "at {t} ms");
            last = t;
        }
    }

    /// The whole gate, as the app runs it: a press, repeats with the key down, a release and a
    /// new press. Returns the time (ms after the hold began) of the press that went on.
    fn gate(waits: Waits, events: &[(u64, bool)], flag_repeats: bool) -> Option<u64> {
        // `(time, is_release)`; the first event is the press that began the hold.
        let (mut ups, mut mark, mut last) = (0, 0, 0u64);
        for &(t, release) in events {
            if release {
                ups += 1;
                continue;
            }
            let down = key_still_down(true, flag_repeats && t > last && ups == mark, ups, mark);
            let went = forward_press(waits, ms(t), ms(t - last), down) == Press::Next;
            mark = ups;
            if went {
                return Some(t);
            }
            last = t;
        }
        None
    }

    #[test]
    fn the_gate_holds_through_a_long_key_hold_with_or_without_the_repeat_flag() {
        let mut ev = vec![(0, false)];
        ev.extend((1..300).map(|i| (500 + i * 33, false)));
        assert_eq!(gate(STD, &ev, true), None);
        assert_eq!(gate(STD, &ev, false), None);
    }

    #[test]
    fn the_gate_needs_a_release_and_a_new_press_after_the_waits() {
        // Let go and pressed again too early.
        assert_eq!(
            gate(STD, &[(0, false), (500, true), (900, false)], false),
            None
        );
        // Held past the hold time, then let go and pressed: goes on at the new press.
        let mut ev = vec![(0, false)];
        ev.extend((1..150).map(|i| (500 + i * 33, false)));
        ev.push((5600, true));
        ev.push((5700, false));
        // The repeats kept the gap young, so the first new press still holds...
        assert_eq!(gate(STD, &ev, true), None);
        // ...and one after a quiet moment goes on.
        ev.push((5800, true));
        ev.push((7500, false));
        assert_eq!(gate(STD, &ev, true), Some(7500));
        // A tap after the hold time with nothing before it goes on.
        assert_eq!(
            gate(STD, &[(0, false), (100, true), (2600, false)], false),
            Some(2600)
        );
    }

    #[test]
    fn a_click_is_never_held() {
        assert!(!key_still_down(false, true, 3, 3));
        assert!(key_still_down(true, false, 3, 3));
        assert!(!key_still_down(true, false, 4, 3));
    }

    /// Let go and pressed again once the hold time is over: that goes on.
    #[test]
    fn a_new_press_after_the_hold_goes_on() {
        assert_eq!(forward_press(STD, ms(2600), ms(2600), false), Press::Next);
        // Let go too early: the press is new but the hold is not over.
        assert_eq!(forward_press(STD, ms(900), ms(900), false), Press::Hold);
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

    /// The rule, video after video: the first press holds, presses and repeats during the hold
    /// are ignored (and keep the wait going), and only a fresh press after the waits goes on.
    /// Each video starts the same way, so the same schedule gives the same result every time.
    #[test]
    fn the_rule_repeats_identically_for_every_following_video() {
        // (time since the hold began in ms, key released before this press)
        let mashing: Vec<(u64, bool)> = (0..70).map(|i| (i * 100, true)).collect();
        let holding: Vec<(u64, bool)> = (0..70).map(|i| (i * 33, i == 0)).collect();
        let tap_after_the_wait: Vec<(u64, bool)> = vec![(0, true), (600, true), (4000, true)];
        for _video in 0..5 {
            let run = |events: &[(u64, bool)]| {
                let mut last = 0;
                for &(t, fresh) in events {
                    if forward_press(STD, ms(t), ms(t - last), !fresh) == Press::Next {
                        return Some(t);
                    }
                    last = t;
                }
                None
            };
            assert_eq!(run(&mashing), None);
            assert_eq!(run(&holding), None);
            assert_eq!(run(&tap_after_the_wait), Some(4000));
        }
    }

    #[test]
    fn the_ring_runs_for_the_hold_time_and_not_without_a_wait() {
        assert_eq!(
            ring(Some(STD), ms(300), true),
            Some(Ring {
                total_ms: 2000,
                offset_ms: 300
            })
        );
        // Past the hold it stays full.
        assert_eq!(ring(Some(STD), ms(9000), true).unwrap().offset_ms, 2000);
        let slow = EndStop::Slow.waits();
        assert_eq!(ring(slow, ms(0), true).unwrap().total_ms, 4000);
        let short = EndStop::Short.waits();
        assert_eq!(ring(short, ms(0), true).unwrap().total_ms, 1000);
        // "No stop" and the last video have no ring.
        assert_eq!(ring(EndStop::Off.waits(), ms(0), true), None);
        assert_eq!(ring(Some(STD), ms(0), false), None);
    }
}
