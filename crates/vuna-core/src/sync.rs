//! A-B repeat and the delays that line subtitles and sound up with the picture. Only the rules
//! live here; mpv does the looping and the delaying.

use serde::{Deserialize, Serialize};

/// One press of a delay key moves the delay this much, in seconds.
pub const DELAY_STEP: f64 = 0.1;

/// The most a delay can reach either way, in seconds.
pub const DELAY_LIMIT: f64 = 30.0;

/// Points closer than this are one point: a loop between them would flicker, not repeat.
pub const MIN_LOOP: f64 = 0.5;

/// The two ends of the A-B repeat. Playback loops between them once both are set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct AbLoop {
    pub a: Option<f64>,
    pub b: Option<f64>,
}

/// What a press of the A-B key did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AbStep {
    /// The start was set here.
    StartSet,
    /// The end was set here: the loop is on.
    EndSet,
    /// The loop was cleared.
    Cleared,
    /// The end would be too close to the start; nothing changed.
    TooClose,
}

impl AbLoop {
    /// Both ends are set, so playback loops.
    pub fn is_on(&self) -> bool {
        matches!((self.a, self.b), (Some(_), Some(_)))
    }

    pub fn is_empty(&self) -> bool {
        self.a.is_none() && self.b.is_none()
    }

    /// What the A-B key does next at `position`: set the start, then the end, then clear. A start
    /// is set again (not the end) when the position is before it, so the person can move the
    /// start by pressing at an earlier moment.
    pub fn press(self, position: f64) -> (AbLoop, AbStep) {
        match (self.a, self.b) {
            (None, _) => (
                AbLoop {
                    a: Some(position),
                    b: None,
                },
                AbStep::StartSet,
            ),
            (Some(a), None) if position < a => (
                AbLoop {
                    a: Some(position),
                    b: None,
                },
                AbStep::StartSet,
            ),
            (Some(a), None) if position - a < MIN_LOOP => (self, AbStep::TooClose),
            (Some(a), None) => (
                AbLoop {
                    a: Some(a),
                    b: Some(position),
                },
                AbStep::EndSet,
            ),
            (Some(_), Some(_)) => (AbLoop::default(), AbStep::Cleared),
        }
    }

    /// The two ends as fractions of `duration` (0..1), `None` for an end not set or when the
    /// length is not known.
    pub fn fractions(&self, duration: f64) -> (Option<f32>, Option<f32>) {
        if !(duration > 0.0 && duration.is_finite()) {
            return (None, None);
        }
        let f = |t: f64| (t / duration).clamp(0.0, 1.0) as f32;
        (self.a.map(f), self.b.map(f))
    }

    /// Reads mpv's `ab-loop-a` / `ab-loop-b` text: `no` for an end not set, else seconds.
    pub fn parse_point(text: &str) -> Option<f64> {
        text.trim().parse::<f64>().ok().filter(|t| t.is_finite())
    }
}

/// Everything about the A-B repeat and the delays that mpv reports.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SyncInfo {
    pub ab: AbLoop,
    pub delays: Delays,
    /// The video repeats from its start when it ends (mpv's `loop-file`).
    pub looping: bool,
}

/// How much the subtitles and the sound are shifted against the picture, in seconds. Positive
/// shows the subtitles, or plays the sound, later.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Delays {
    pub subtitle: f64,
    pub audio: f64,
}

/// A delay after a step of `by`, kept inside the limit and on the 0.1 s grid (so the sum of
/// many presses never shows 0.30000000000000004).
pub fn stepped(current: f64, by: f64) -> f64 {
    let sum = (current + by).clamp(-DELAY_LIMIT, DELAY_LIMIT);
    (sum * 10.0).round() / 10.0
}

/// A delay for a toast: `+0.3` or `-1.2` (seconds), `0` for none.
pub fn delay_text(seconds: f64) -> String {
    let tenths = (seconds * 10.0).round() as i64;
    match tenths {
        0 => "0".to_owned(),
        t if t > 0 => format!("+{}.{}", t / 10, t % 10),
        t => format!("-{}.{}", -t / 10, -t % 10),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_sets_the_start_then_the_end_then_clears() {
        let none = AbLoop::default();
        let (a, step) = none.press(10.0);
        assert_eq!((a.a, a.b, step), (Some(10.0), None, AbStep::StartSet));
        assert!(!a.is_on());
        let (ab, step) = a.press(25.0);
        assert_eq!((ab.a, ab.b, step), (Some(10.0), Some(25.0), AbStep::EndSet));
        assert!(ab.is_on());
        let (cleared, step) = ab.press(30.0);
        assert!(cleared.is_empty());
        assert_eq!(step, AbStep::Cleared);
    }

    #[test]
    fn an_end_too_close_to_the_start_is_refused() {
        let (a, _) = AbLoop::default().press(10.0);
        let (same, step) = a.press(10.2);
        assert_eq!(same, a);
        assert_eq!(step, AbStep::TooClose);
    }

    #[test]
    fn a_press_before_the_start_moves_the_start() {
        let (a, _) = AbLoop::default().press(10.0);
        let (moved, step) = a.press(4.0);
        assert_eq!(
            (moved.a, moved.b, step),
            (Some(4.0), None, AbStep::StartSet)
        );
    }

    #[test]
    fn the_range_as_fractions_of_the_length() {
        let ab = AbLoop {
            a: Some(25.0),
            b: Some(50.0),
        };
        assert_eq!(ab.fractions(100.0), (Some(0.25), Some(0.5)));
        assert_eq!(ab.fractions(0.0), (None, None));
        assert_eq!(ab.fractions(f64::NAN), (None, None));
        let past = AbLoop {
            a: Some(-5.0),
            b: Some(500.0),
        };
        assert_eq!(past.fractions(100.0), (Some(0.0), Some(1.0)));
        assert_eq!(AbLoop::default().fractions(100.0), (None, None));
    }

    #[test]
    fn mpv_point_text() {
        assert_eq!(AbLoop::parse_point("no"), None);
        assert_eq!(AbLoop::parse_point("12.500000"), Some(12.5));
        assert_eq!(AbLoop::parse_point(""), None);
        assert_eq!(AbLoop::parse_point("nan"), None);
    }

    #[test]
    fn delays_move_in_tenths_and_stay_inside_the_limit() {
        let mut d = 0.0;
        for _ in 0..3 {
            d = stepped(d, DELAY_STEP);
        }
        assert_eq!(d, 0.3);
        assert_eq!(stepped(0.0, -DELAY_STEP), -0.1);
        assert_eq!(stepped(DELAY_LIMIT, DELAY_STEP), DELAY_LIMIT);
        assert_eq!(stepped(-DELAY_LIMIT, -DELAY_STEP), -DELAY_LIMIT);
        assert_eq!(stepped(0.30000000000000004, 0.0), 0.3);
    }

    #[test]
    fn delay_text_for_a_toast() {
        assert_eq!(delay_text(0.0), "0");
        assert_eq!(delay_text(0.04), "0");
        assert_eq!(delay_text(0.3), "+0.3");
        assert_eq!(delay_text(-1.2), "-1.2");
        assert_eq!(delay_text(12.0), "+12.0");
        assert_eq!(delay_text(-0.1), "-0.1");
    }
}
