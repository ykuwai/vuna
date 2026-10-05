//! What the "previous" button and key do (YouTube's rule): the first press goes back to the
//! start of the video, and only a press soon after that, while the position is still near the
//! start, goes on to the previous video.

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
}
