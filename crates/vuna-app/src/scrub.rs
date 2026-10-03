//! The state of one press on a seek bar, like YouTube's: the press seeks once and holds the
//! video paused there, dragging only sends fast seeks (at most one in [`MIN_GAP`]), and the
//! release seeks exactly where the pointer is, but only if it was dragged. A plain click is
//! one seek and a resume. The player side (pausing, playing on) is `Player::scrub_begin` and
//! `Player::scrub_end`.

use std::time::{Duration, Instant};

/// The least time between two fast seeks while dragging.
pub const MIN_GAP: Duration = Duration::from_millis(30);
/// A drag that moves less than this (a fraction of the bar) sends nothing.
const MIN_STEP: f32 = 0.0002;

#[derive(Debug, Default)]
pub struct Gesture {
    active: bool,
    /// The pointer was dragged since the press, so the release needs an exact seek.
    dragged: bool,
    sent: Option<f32>,
    last: Option<Instant>,
}

impl Gesture {
    pub fn press(&mut self) {
        *self = Self {
            active: true,
            ..Self::default()
        };
    }

    /// The pointer moved to `fraction` while pressed; the position to seek to now, if any.
    pub fn drag(&mut self, fraction: f32, now: Instant) -> Option<f32> {
        if !self.active {
            return None;
        }
        self.dragged = true;
        if self.sent.is_some_and(|s| (s - fraction).abs() < MIN_STEP) {
            return None;
        }
        if self.last.is_some_and(|t| now.duration_since(t) < MIN_GAP) {
            return None;
        }
        self.sent = Some(fraction);
        self.last = Some(now);
        Some(fraction)
    }

    /// The press ended at `fraction`. The outer option is whether a gesture of this kind was on
    /// at all; the inner one is where to seek exactly (`None` after a plain click, whose press
    /// already seeked there).
    pub fn release(&mut self, fraction: f32) -> Option<Option<f32>> {
        if !self.active {
            return None;
        }
        let exact = self.dragged.then_some(fraction);
        *self = Self::default();
        Some(exact)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64, base: Instant) -> Instant {
        base + Duration::from_millis(ms)
    }

    #[test]
    fn a_plain_click_is_no_further_seek() {
        let mut g = Gesture::default();
        g.press();
        assert_eq!(g.release(0.4), Some(None));
    }

    #[test]
    fn a_release_without_a_press_is_nothing() {
        let mut g = Gesture::default();
        assert_eq!(g.release(0.4), None);
        assert_eq!(g.drag(0.5, Instant::now()), None);
    }

    #[test]
    fn a_drag_is_throttled_and_the_release_seeks_exactly() {
        let t0 = Instant::now();
        let mut g = Gesture::default();
        g.press();
        assert_eq!(g.drag(0.10, at(0, t0)), Some(0.10));
        assert_eq!(g.drag(0.11, at(10, t0)), None);
        assert_eq!(g.drag(0.12, at(20, t0)), None);
        assert_eq!(g.drag(0.13, at(40, t0)), Some(0.13));
        assert_eq!(g.release(0.14), Some(Some(0.14)));
    }

    #[test]
    fn a_throttled_only_drag_still_ends_with_a_seek() {
        let t0 = Instant::now();
        let mut g = Gesture::default();
        g.press();
        assert_eq!(g.drag(0.10, at(0, t0)), Some(0.10));
        assert_eq!(g.drag(0.30, at(5, t0)), None);
        assert_eq!(g.release(0.30), Some(Some(0.30)));
    }

    #[test]
    fn a_pointer_that_has_not_moved_sends_no_repeat() {
        let t0 = Instant::now();
        let mut g = Gesture::default();
        g.press();
        assert_eq!(g.drag(0.5, at(0, t0)), Some(0.5));
        assert_eq!(g.drag(0.5, at(100, t0)), None);
        assert_eq!(g.drag(0.5, at(200, t0)), None);
    }

    #[test]
    fn a_new_press_starts_clean() {
        let mut g = Gesture::default();
        g.press();
        g.drag(0.2, Instant::now());
        g.press();
        assert_eq!(g.release(0.2), Some(None));
    }
}
