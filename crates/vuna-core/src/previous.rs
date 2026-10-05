//! What the "previous" button and key do (YouTube's rule): the first press goes back to the
//! start of the video, and only a press soon after that, while the position is still near the
//! start, goes on to the previous video. The player's position is stale for a moment after the
//! restart seek, so a press soon after a restart is told by the clock ([`PreviousMemo`]), not by
//! the position.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long after a restart the next "previous" press goes to the previous video whatever
/// position the player still reports.
pub const PREVIOUS_AGAIN_WINDOW: Duration = Duration::from_secs(3);

/// Seconds into a video up to which "previous" counts as pressed again and goes to the
/// previous video. Past it, "previous" restarts the video.
pub const PREVIOUS_RESTART_AFTER: f64 = 3.0;

/// What a "previous" press does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviousPress {
    /// Seek to the start and keep this video.
    Restart,
    /// Open the previous video of the list, from its start.
    PreviousVideo,
}

/// The effect of a "previous" press at `position` seconds. A position that is not a number or
/// is negative counts as the start.
pub fn previous_press(position: f64) -> PreviousPress {
    if position.is_finite() && position > PREVIOUS_RESTART_AFTER {
        PreviousPress::Restart
    } else {
        PreviousPress::PreviousVideo
    }
}

/// Remembers that the last "previous" press restarted a video, for [`PREVIOUS_AGAIN_WINDOW`].
/// The clock is passed in so tests can drive it.
#[derive(Debug, Default)]
pub struct PreviousMemo {
    restarted: Option<(Instant, PathBuf)>,
}

impl PreviousMemo {
    fn pending(&self, video: &Path, now: Instant) -> bool {
        self.restarted.as_ref().is_some_and(|(at, path)| {
            path == video && now.saturating_duration_since(*at) <= PREVIOUS_AGAIN_WINDOW
        })
    }

    /// What the button would do now, without pressing it (for its label and tooltip).
    pub fn peek(&self, video: &Path, position: f64, now: Instant) -> PreviousPress {
        if self.pending(video, now) {
            PreviousPress::PreviousVideo
        } else {
            previous_press(position)
        }
    }

    /// A press of the on-screen button. A restart is remembered; anything else forgets.
    pub fn press(&mut self, video: &Path, position: f64, now: Instant) -> PreviousPress {
        let effect = self.peek(video, position, now);
        self.restarted = (effect == PreviousPress::Restart).then(|| (now, video.to_path_buf()));
        effect
    }

    /// Remembers a restart again, for a caller whose own seek has just forgotten it.
    pub fn note_restart(&mut self, video: &Path, now: Instant) {
        self.restarted = Some((now, video.to_path_buf()));
    }

    /// The user sought, or the video changed: the next press starts over.
    pub fn forget(&mut self) {
        self.restarted = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn far_into_the_video_restarts_it() {
        assert_eq!(previous_press(3.1), PreviousPress::Restart);
        assert_eq!(previous_press(600.0), PreviousPress::Restart);
    }

    #[test]
    fn near_the_start_goes_to_the_previous_video() {
        assert_eq!(previous_press(0.0), PreviousPress::PreviousVideo);
        assert_eq!(previous_press(1.5), PreviousPress::PreviousVideo);
        assert_eq!(
            previous_press(PREVIOUS_RESTART_AFTER),
            PreviousPress::PreviousVideo
        );
    }

    #[test]
    fn a_second_press_after_a_restart_goes_back_a_video() {
        let first = previous_press(42.0);
        let after_restart = 0.4;
        assert_eq!(first, PreviousPress::Restart);
        assert_eq!(previous_press(after_restart), PreviousPress::PreviousVideo);
    }

    #[test]
    fn odd_positions_count_as_the_start() {
        assert_eq!(previous_press(-1.0), PreviousPress::PreviousVideo);
        assert_eq!(previous_press(f64::NAN), PreviousPress::PreviousVideo);
    }

    fn v() -> &'static Path {
        Path::new("/a.mp4")
    }

    #[test]
    fn a_second_press_goes_back_whatever_the_stale_position_says() {
        let mut m = PreviousMemo::default();
        let t = Instant::now();
        assert_eq!(m.press(v(), 40.0, t), PreviousPress::Restart);
        let again = t + Duration::from_millis(400);
        assert_eq!(m.peek(v(), 40.0, again), PreviousPress::PreviousVideo);
        assert_eq!(m.press(v(), 40.0, again), PreviousPress::PreviousVideo);
    }

    #[test]
    fn after_the_window_it_restarts_again() {
        let mut m = PreviousMemo::default();
        let t = Instant::now();
        m.press(v(), 40.0, t);
        let late = t + Duration::from_secs(4);
        assert_eq!(m.press(v(), 40.0, late), PreviousPress::Restart);
    }

    #[test]
    fn near_the_start_goes_back_at_once() {
        let mut m = PreviousMemo::default();
        assert_eq!(
            m.press(v(), 1.0, Instant::now()),
            PreviousPress::PreviousVideo
        );
    }

    #[test]
    fn another_video_or_a_seek_starts_over() {
        let mut m = PreviousMemo::default();
        let t = Instant::now();
        m.press(v(), 40.0, t);
        let other = Path::new("/b.mp4");
        assert_eq!(m.peek(other, 40.0, t), PreviousPress::Restart);
        m.forget();
        assert_eq!(m.peek(v(), 40.0, t), PreviousPress::Restart);
    }

    #[test]
    fn the_press_that_went_back_is_not_remembered() {
        let mut m = PreviousMemo::default();
        let t = Instant::now();
        m.press(v(), 40.0, t);
        m.press(v(), 40.0, t);
        assert_eq!(m.peek(v(), 40.0, t), PreviousPress::Restart);
    }
}
