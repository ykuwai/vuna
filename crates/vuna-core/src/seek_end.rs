//! A seek must never run a video off its end by accident (D-121). Skimming forward with the
//! arrow keys would otherwise reach the end, let autoplay move on, and leave no way back to the
//! old video's last moments. A seek that would land at or beyond the end stops just before it
//! instead; a press that follows after a short quiet moment goes on to the next video. Pure
//! functions only: the player and the app keep the state.

use crate::seek::SeekTarget;
use std::time::Duration;

/// How far before the end a seek that would reach it stops, in seconds.
pub const END_MARGIN: f64 = 0.1;

/// A forward press goes on to the next video only after this long without another forward
/// press (a held or mashed key keeps the wait going).
pub const GUARD: Duration = Duration::from_millis(800);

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
/// unknown `duration` (0, negative or not finite) nothing is clamped at the top.
pub fn land(target: SeekTarget, position: f64, duration: f64, chapter_starts: &[f64]) -> Landing {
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
    if resolved >= last {
        Landing::End(last)
    } else {
        Landing::Seek(resolved)
    }
}

/// What a forward-seek key does while the video is held at its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// Nothing moves; the hint shows and the wait starts over.
    Hold,
    /// On to the next video.
    Next,
}

/// `quiet` is the time since the video reached its end or since the last forward press, whichever
/// is later. A key-repeat event never moves on.
pub fn forward_press(quiet: Duration, repeat: bool) -> Press {
    if repeat || quiet < GUARD {
        Press::Hold
    } else {
        Press::Next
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
        assert_eq!(land(Relative(10.0), 5.0, 60.0, &[]), Landing::Seek(15.0));
        assert_eq!(land(Relative(-10.0), 5.0, 60.0, &[]), Landing::Seek(0.0));
        assert_eq!(land(Percent(50.0), 0.0, 60.0, &[]), Landing::Seek(30.0));
        assert_eq!(land(Absolute(0.0), 30.0, 60.0, &[]), Landing::Seek(0.0));
    }

    #[test]
    fn reaching_or_passing_the_end_stops_just_before() {
        assert_eq!(land(Relative(10.0), 55.0, 60.0, &[]), Landing::End(59.9));
        assert_eq!(land(Relative(5.0), 55.0, 60.0, &[]), Landing::End(59.9));
        assert_eq!(land(Percent(100.0), 0.0, 60.0, &[]), Landing::End(59.9));
        assert_eq!(land(Absolute(60.0), 0.0, 60.0, &[]), Landing::End(59.9));
        assert_eq!(land(Absolute(59.95), 0.0, 60.0, &[]), Landing::End(59.9));
        assert_eq!(land(Absolute(59.8), 0.0, 60.0, &[]), Landing::Seek(59.8));
    }

    #[test]
    fn the_last_chapter_goes_to_the_end() {
        let starts = [0.0, 20.0, 40.0];
        assert_eq!(land(Chapter(1), 10.0, 60.0, &starts), Landing::Seek(20.0));
        assert_eq!(land(Chapter(1), 45.0, 60.0, &starts), Landing::End(59.9));
        assert_eq!(land(Chapter(-1), 45.0, 60.0, &starts), Landing::Seek(40.0));
    }

    #[test]
    fn a_video_shorter_than_the_margin_stops_at_the_start() {
        assert_eq!(land(Relative(1.0), 0.0, 0.05, &[]), Landing::End(0.0));
        assert_eq!(land(Absolute(0.0), 0.0, 0.05, &[]), Landing::End(0.0));
    }

    #[test]
    fn going_back_from_the_end_is_a_normal_seek() {
        assert_eq!(land(Relative(-5.0), 59.9, 60.0, &[]), Landing::Seek(54.9));
        assert_eq!(land(Absolute(0.0), 59.9, 60.0, &[]), Landing::Seek(0.0));
    }

    #[test]
    fn an_unknown_length_never_clamps_at_the_top() {
        for d in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(land(Relative(10.0), 5.0, d, &[]), Landing::Seek(15.0));
            assert_eq!(land(Relative(-10.0), 5.0, d, &[]), Landing::Seek(0.0));
            assert_eq!(land(Absolute(90.0), 5.0, d, &[]), Landing::Seek(90.0));
            assert_eq!(land(Percent(50.0), 5.0, d, &[]), Landing::Nowhere);
            assert_eq!(land(Chapter(1), 5.0, d, &[]), Landing::Nowhere);
            assert_eq!(land(Chapter(1), 5.0, d, &[0.0, 30.0]), Landing::Seek(30.0));
        }
    }

    #[test]
    fn a_press_moves_on_only_after_the_quiet_moment() {
        assert_eq!(forward_press(ms(0), false), Press::Hold);
        assert_eq!(forward_press(ms(799), false), Press::Hold);
        assert_eq!(forward_press(ms(800), false), Press::Next);
        assert_eq!(forward_press(ms(5000), false), Press::Next);
    }

    #[test]
    fn key_repeat_never_moves_on() {
        assert_eq!(forward_press(ms(5000), true), Press::Hold);
    }
}
