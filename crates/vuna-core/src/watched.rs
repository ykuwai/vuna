//! When a video counts as watched, and so enters the history. Skipping through a folder, where
//! each video is left within its first seconds, does not; being at least a few seconds in does,
//! however the position was reached (a seek past the threshold counts at once). Pure: the app
//! asks it whenever it saves the position.

/// A video counts once its position reaches this many seconds.
pub const WATCHED_MIN_SECS: f64 = 10.0;
/// A video shorter than this counts once [`SHORT_VIDEO_FRACTION`] of it has been reached.
pub const SHORT_VIDEO_SECS: f64 = 20.0;
pub const SHORT_VIDEO_FRACTION: f64 = 0.5;

/// Whether a video of `duration` seconds (`None` when unknown) left or saved at `position`
/// counts as watched. `at_end` is a video that played to its end, which always counts.
pub fn counts(position: f64, duration: Option<f64>, at_end: bool) -> bool {
    if at_end || position >= WATCHED_MIN_SECS {
        return true;
    }
    match duration.filter(|d| d.is_finite() && *d > 0.0) {
        Some(d) if d < SHORT_VIDEO_SECS => position >= d * SHORT_VIDEO_FRACTION,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_seconds_is_the_boundary_for_a_long_video() {
        assert!(!counts(9.99, Some(600.0), false));
        assert!(counts(10.0, Some(600.0), false));
    }

    #[test]
    fn a_short_video_needs_half_of_it() {
        assert!(!counts(4.9, Some(10.0), false));
        assert!(counts(5.0, Some(10.0), false));
        assert!(counts(1.0, Some(2.0), false));
    }

    #[test]
    fn the_short_limit_is_exclusive() {
        assert!(!counts(9.9, Some(20.0), false));
        assert!(counts(10.0, Some(20.0), false));
        assert!(counts(9.995, Some(19.99), false));
        assert!(!counts(9.9, Some(19.99), false));
    }

    #[test]
    fn a_seek_past_the_threshold_counts_at_once() {
        assert!(counts(300.0, Some(3600.0), false));
    }

    #[test]
    fn a_video_left_at_three_seconds_does_not_count() {
        assert!(!counts(3.0, Some(3600.0), false));
        assert!(!counts(3.0, None, false));
    }

    #[test]
    fn the_end_counts() {
        assert!(counts(0.5, Some(600.0), true));
    }

    #[test]
    fn an_unknown_duration_uses_the_plain_rule() {
        assert!(!counts(5.0, Some(f64::NAN), false));
        assert!(counts(10.0, None, false));
    }
}
