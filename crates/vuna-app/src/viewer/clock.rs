//! The clock of an animated picture: which frame is on screen, and when the next one is due.
//! It is given the time instead of reading it, so it is tested without waiting.

use std::time::{Duration, Instant};

pub struct Clock {
    delays: Vec<Duration>,
    index: usize,
    /// When the frame on screen ends. `None` while paused.
    due: Option<Instant>,
    /// How much of the frame on screen is left, while paused.
    left: Duration,
}

impl Clock {
    /// A clock starting at the first frame at `now`. `delays` has one entry per frame.
    pub fn new(delays: Vec<Duration>, now: Instant) -> Self {
        let first = delays.first().copied().unwrap_or_default();
        Clock {
            delays,
            index: 0,
            due: Some(now + first),
            left: first,
        }
    }

    pub fn index(&self) -> usize {
        self.index
    }

    /// How long one play through takes.
    pub fn cycle(&self) -> Duration {
        Self::cycle_of(&self.delays)
    }

    /// How long one play through of frames with these delays takes, as the clock plays them.
    pub fn cycle_of(delays: &[Duration]) -> Duration {
        delays.iter().map(|d| (*d).max(MIN_FRAME)).sum()
    }

    #[cfg(test)]
    pub fn is_playing(&self) -> bool {
        self.due.is_some()
    }

    /// When to look again: `None` for a picture with one frame, or while paused.
    pub fn next_due(&self) -> Option<Instant> {
        if self.delays.len() < 2 {
            return None;
        }
        self.due
    }

    /// Moves on to the frame that is on screen at `now`. Returns whether it changed. A long
    /// stall (the window was hidden) skips ahead instead of replaying every frame it missed.
    pub fn poll(&mut self, now: Instant) -> bool {
        let Some(mut due) = self.due.filter(|_| self.delays.len() > 1) else {
            return false;
        };
        let start = self.index;
        let total: Duration = self.delays.iter().map(|d| (*d).max(MIN_FRAME)).sum();
        if let Some(late) = now.checked_duration_since(due)
            && late > total
        {
            // Whole loops of lateness make no difference to which frame is next.
            let loops = late.as_nanos() / total.as_nanos();
            due += Duration::from_nanos((total.as_nanos() * loops).min(u64::MAX as u128) as u64);
        }
        while due <= now {
            self.index = (self.index + 1) % self.delays.len();
            due += self.delays[self.index].max(MIN_FRAME);
        }
        self.due = Some(due);
        self.index != start
    }

    pub fn pause(&mut self, now: Instant) {
        if let Some(due) = self.due.take() {
            self.left = due.saturating_duration_since(now);
        }
    }

    pub fn resume(&mut self, now: Instant) {
        if self.due.is_none() {
            self.due = Some(now + self.left);
        }
    }

    /// Back to the first frame, playing.
    #[cfg(test)]
    pub fn restart(&mut self, now: Instant) {
        self.index = 0;
        let first = self.delays.first().copied().unwrap_or_default();
        self.left = first;
        self.due = Some(now + first);
    }
}

/// A frame is never shown for less than this, whatever its delay says.
const MIN_FRAME: Duration = Duration::from_millis(1);

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn frames_change_when_their_delay_is_over() {
        let t0 = Instant::now();
        let mut c = Clock::new(vec![ms(100), ms(50), ms(200)], t0);
        assert_eq!(c.index(), 0);
        assert!(!c.poll(t0 + ms(99)));
        assert!(c.poll(t0 + ms(100)));
        assert_eq!(c.index(), 1);
        assert_eq!(c.next_due(), Some(t0 + ms(150)));
        assert!(c.poll(t0 + ms(150)));
        assert_eq!(c.index(), 2);
        // The end wraps to the first frame.
        assert!(c.poll(t0 + ms(350)));
        assert_eq!(c.index(), 0);
    }

    #[test]
    fn a_late_poll_lands_on_the_right_frame() {
        let t0 = Instant::now();
        let mut c = Clock::new(vec![ms(100), ms(100), ms(100)], t0);
        // 250 ms in: the third frame (200 to 300).
        assert!(c.poll(t0 + ms(250)));
        assert_eq!(c.index(), 2);
        assert_eq!(c.next_due(), Some(t0 + ms(300)));
    }

    #[test]
    fn a_long_stall_does_not_replay_every_frame() {
        let t0 = Instant::now();
        let mut c = Clock::new(vec![ms(10), ms(10)], t0);
        // An hour later this must return at once and be in step with the clock.
        let later = t0 + Duration::from_secs(3600) + ms(15);
        c.poll(later);
        assert!(c.next_due().is_some_and(|d| d > later));
        assert_eq!(c.index(), 1);
    }

    #[test]
    fn pausing_keeps_the_rest_of_the_frame() {
        let t0 = Instant::now();
        let mut c = Clock::new(vec![ms(100), ms(100)], t0);
        c.pause(t0 + ms(40));
        assert!(!c.is_playing());
        assert_eq!(c.next_due(), None);
        // Time passing while paused changes nothing.
        assert!(!c.poll(t0 + ms(5000)));
        assert_eq!(c.index(), 0);
        c.resume(t0 + ms(5000));
        assert_eq!(c.next_due(), Some(t0 + ms(5060)));
        assert!(c.poll(t0 + ms(5060)));
        assert_eq!(c.index(), 1);
    }

    #[test]
    fn a_still_picture_never_asks_to_be_polled() {
        let t0 = Instant::now();
        let mut c = Clock::new(vec![ms(100)], t0);
        assert_eq!(c.next_due(), None);
        assert!(!c.poll(t0 + Duration::from_secs(10)));
        let mut e = Clock::new(Vec::new(), t0);
        assert!(!e.poll(t0 + ms(10)));
        assert_eq!(e.next_due(), None);
    }

    #[test]
    fn restart_goes_back_to_the_first_frame_playing() {
        let t0 = Instant::now();
        let mut c = Clock::new(vec![ms(100), ms(100)], t0);
        c.poll(t0 + ms(150));
        c.pause(t0 + ms(150));
        c.restart(t0 + ms(400));
        assert_eq!(c.index(), 0);
        assert!(c.is_playing());
        assert_eq!(c.next_due(), Some(t0 + ms(500)));
    }

    #[test]
    fn one_play_through_adds_up_the_frames() {
        let c = Clock::new(vec![ms(100), ms(50), Duration::ZERO], Instant::now());
        assert_eq!(c.cycle(), ms(151));
        assert_eq!(Clock::cycle_of(&[]), Duration::ZERO);
    }

    #[test]
    fn zero_delays_do_not_spin() {
        let t0 = Instant::now();
        let mut c = Clock::new(vec![Duration::ZERO, Duration::ZERO, Duration::ZERO], t0);
        // Must terminate and keep a due time in the future.
        c.poll(t0 + ms(10));
        assert!(c.next_due().is_some_and(|d| d > t0 + ms(10)));
    }
}
