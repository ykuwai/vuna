//! Frame stepping that survives key repeat.
//!
//! mpv's `frame-back-step` is a backward seek. A second one that arrives while the first is still
//! decoding is dropped, so a held `,` or quick taps lose most of their steps (a burst of ten
//! landed one frame back). Backward steps therefore go out one at a time: presses that come in
//! while one runs are counted and then sent as a single combined step once it has finished.
//! Forward steps are reliable and go straight to mpv, unless a backward step is running, in
//! which case they cancel against it so the order of the key presses is kept.

use std::time::{Duration, Instant};

/// A backward step that mpv never reports as finished (it ignored it) is given up after this.
const STALL: Duration = Duration::from_secs(2);

/// mpv runs a frame step a little after it was sent and does not report it done, and a backward
/// step sent before that works from the old position (and ends one frame short). So a backward
/// press this soon after a forward one waits this long, and the two stay in order.
const FORWARD_SETTLE: Duration = Duration::from_millis(80);

/// What to send to mpv.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Forward(u32),
    Back(u32),
}

#[derive(Debug, Clone, Copy)]
struct Running {
    since: Instant,
    /// Waiting out [`FORWARD_SETTLE`] rather than for a backward step to finish.
    settling: bool,
}

#[derive(Debug, Default)]
pub(super) struct StepQueue {
    /// Presses waiting for what is running: backward counts negative.
    net: i32,
    running: Option<Running>,
    /// When a forward step was last sent straight through.
    forward_at: Option<Instant>,
}

impl StepQueue {
    /// A press of `.` (`forward`) or `,`. Returns what to send now, if anything; if not, the
    /// press is waiting (see [`StepQueue::next_deadline`]).
    pub(super) fn press(&mut self, forward: bool, now: Instant) -> Option<Step> {
        if self.running.is_some() {
            self.net += if forward { 1 } else { -1 };
            return None;
        }
        if forward {
            self.forward_at = Some(now);
            return Some(Step::Forward(1));
        }
        let settling = self
            .forward_at
            .is_some_and(|at| now.duration_since(at) < FORWARD_SETTLE);
        self.running = Some(Running {
            since: now,
            settling,
        });
        if settling {
            self.net -= 1;
            None
        } else {
            Some(Step::Back(1))
        }
    }

    /// mpv restarted playback: a running backward step is over. Returns the next thing to send
    /// for the presses that came in meanwhile.
    pub(super) fn restarted(&mut self, now: Instant) -> Option<Step> {
        match self.running {
            Some(Running {
                settling: false, ..
            }) => self.next(now),
            _ => None,
        }
    }

    /// Call when [`StepQueue::next_deadline`] has passed.
    pub(super) fn tick(&mut self, now: Instant) -> Option<Step> {
        let due = self.next_deadline()?;
        if now >= due { self.next(now) } else { None }
    }

    /// When a waiting press must be looked at even if mpv says nothing: the end of the settling
    /// time, or the point a backward step is given up.
    pub(super) fn next_deadline(&self) -> Option<Instant> {
        self.running
            .map(|r| r.since + if r.settling { FORWARD_SETTLE } else { STALL })
    }

    fn next(&mut self, now: Instant) -> Option<Step> {
        let net = std::mem::take(&mut self.net);
        if net < 0 {
            self.running = Some(Running {
                since: now,
                settling: false,
            });
            Some(Step::Back(net.unsigned_abs()))
        } else {
            self.running = None;
            if net > 0 {
                self.forward_at = Some(now);
                Some(Step::Forward(net.unsigned_abs()))
            } else {
                None
            }
        }
    }

    /// Puts back `count` backward presses that could not be sent combined.
    pub(super) fn defer_back(&mut self, count: u32) {
        self.net -= i32::try_from(count).unwrap_or(i32::MAX);
    }

    /// A new file replaces everything.
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Where a combined backward step of `count` frames lands, from the position shown now. Aimed a
/// tenth of a frame past the frame's start, so a position that is the frame's start or
/// anywhere inside it, and float error, all land on the same frame.
pub(super) fn back_target(position: f64, fps: f64, count: u32) -> f64 {
    let frame = 1.0 / fps;
    (position - f64::from(count) * frame + 0.1 * frame).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn forward_goes_straight_through() {
        let mut q = StepQueue::default();
        let now = Instant::now();
        assert_eq!(q.press(true, now), Some(Step::Forward(1)));
        assert_eq!(q.press(true, now + ms(5)), Some(Step::Forward(1)));
        assert_eq!(q.restarted(now), None);
        assert_eq!(q.next_deadline(), None);
    }

    #[test]
    fn presses_during_a_backward_step_are_counted_and_sent_together() {
        let mut q = StepQueue::default();
        let now = Instant::now();
        assert_eq!(q.press(false, now), Some(Step::Back(1)));
        for _ in 0..7 {
            assert_eq!(q.press(false, now), None);
        }
        assert_eq!(q.restarted(now), Some(Step::Back(7)));
        // Nothing came in while that one ran.
        assert_eq!(q.restarted(now), None);
        assert_eq!(q.press(false, now), Some(Step::Back(1)));
    }

    #[test]
    fn forward_presses_cancel_waiting_backward_ones() {
        let mut q = StepQueue::default();
        let now = Instant::now();
        q.press(false, now);
        q.press(false, now);
        q.press(false, now);
        q.press(true, now);
        assert_eq!(q.restarted(now), Some(Step::Back(1)));
        q.press(true, now);
        q.press(true, now);
        assert_eq!(q.restarted(now), Some(Step::Forward(2)));
        assert_eq!(q.press(true, now), Some(Step::Forward(1)));
    }

    #[test]
    fn a_backward_press_right_after_a_forward_one_waits() {
        let mut q = StepQueue::default();
        let t0 = Instant::now();
        assert_eq!(q.press(true, t0), Some(Step::Forward(1)));
        assert_eq!(q.press(false, t0 + ms(10)), None);
        assert_eq!(q.press(false, t0 + ms(20)), None);
        assert_eq!(q.tick(t0 + ms(50)), None, "not yet");
        // A restart is not what ends the wait.
        assert_eq!(q.restarted(t0 + ms(60)), None);
        let due = q.next_deadline().unwrap();
        assert_eq!(q.tick(due), Some(Step::Back(2)));
        assert_eq!(q.restarted(due), None);
    }

    #[test]
    fn waiting_presses_keep_their_order_around_a_forward_step() {
        let mut q = StepQueue::default();
        let t0 = Instant::now();
        q.press(true, t0);
        q.press(false, t0 + ms(10));
        q.press(true, t0 + ms(20));
        q.press(true, t0 + ms(30));
        let due = q.next_deadline().unwrap();
        assert_eq!(q.tick(due), Some(Step::Forward(1)));
        assert_eq!(q.next_deadline(), None);
    }

    #[test]
    fn a_backward_press_long_after_a_forward_one_goes_through() {
        let mut q = StepQueue::default();
        let t0 = Instant::now();
        q.press(true, t0);
        assert_eq!(q.press(false, t0 + ms(200)), Some(Step::Back(1)));
    }

    #[test]
    fn a_stalled_step_is_given_up() {
        let mut q = StepQueue::default();
        let t0 = Instant::now();
        q.press(false, t0);
        q.press(false, t0);
        assert_eq!(q.tick(t0 + ms(500)), None);
        // Given up: what waited is sent, and that one is watched in turn.
        assert_eq!(q.tick(t0 + ms(2100)), Some(Step::Back(1)));
        assert_eq!(q.tick(t0 + ms(2200)), None);
        assert_eq!(q.tick(t0 + ms(4200)), None);
        assert_eq!(q.next_deadline(), None);
    }

    #[test]
    fn deferred_steps_come_back_one_at_a_time() {
        let mut q = StepQueue::default();
        let now = Instant::now();
        q.press(false, now);
        for _ in 0..3 {
            q.press(false, now);
        }
        assert_eq!(q.restarted(now), Some(Step::Back(3)));
        q.defer_back(2);
        assert_eq!(q.restarted(now), Some(Step::Back(2)));
    }

    #[test]
    fn reset_forgets_everything() {
        let mut q = StepQueue::default();
        let now = Instant::now();
        q.press(false, now);
        q.press(false, now);
        q.reset();
        assert_eq!(q.restarted(now), None);
        assert_eq!(q.press(false, now), Some(Step::Back(1)));
    }

    #[test]
    fn combined_target_lands_on_the_right_frame() {
        let fps = 30.0;
        for k in 20..30u32 {
            for n in 1..=12u32 {
                let pts = f64::from(k) / fps;
                // The frame's start and a point inside it both count as "the frame k".
                for pos in [pts, pts + 0.5 / fps, pts + 0.8 / fps] {
                    let landed = (back_target(pos, fps, n) * fps).floor() as i64;
                    assert_eq!(landed, i64::from(k) - i64::from(n), "k={k} n={n} pos={pos}");
                }
            }
        }
        assert_eq!(back_target(0.05, 30.0, 5), 0.0);
    }
}
