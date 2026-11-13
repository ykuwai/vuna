//! When a video counts as watched, and so enters the history. Skipping through a folder, where
//! each video is left within its first seconds, does not; being at least a few seconds in does,
//! however the position was reached (a seek past the threshold counts at once). Pure: the app
//! asks it whenever it saves the position. When a viewing counts as a play (the play count) is
//! decided here too ([`play_counts`]).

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

/// A play counts (the play count goes up by one) once this many seconds have been played.
pub const PLAY_MIN_SECS: f64 = 30.0;
/// A file shorter than this counts as played only when it played to its end.
pub const SHORT_PLAY_SECS: f64 = 60.0;
/// How close to its end a short file must come to be at its end (a player that moves on to the
/// next file may never report the end itself).
pub const PLAY_END_SLACK: f64 = 1.0;

/// Whether one viewing (or listening) of a file `duration` seconds long (`None` when unknown)
/// counts as a play: `played` seconds of it were actually played (not skipped over by seeking),
/// and it is now at `position`, or at its end when `at_end`. A file of a minute or more counts
/// after half a minute of playing; a shorter one only once it played to its end (at least half
/// of it played, so a seek to its last second is no play).
pub fn play_counts(played: f64, position: f64, duration: Option<f64>, at_end: bool) -> bool {
    match duration.filter(|d| d.is_finite() && *d > 0.0) {
        Some(d) if d < SHORT_PLAY_SECS => {
            played >= d * 0.5 && (at_end || position >= d - PLAY_END_SLACK)
        }
        _ => played >= PLAY_MIN_SECS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_file_counts_after_thirty_seconds_of_playing() {
        assert!(!play_counts(29.9, 600.0, Some(3600.0), false));
        assert!(play_counts(30.0, 30.0, Some(3600.0), false));
        assert!(play_counts(30.0, 30.0, Some(60.0), false));
        // A seek far in is no playing.
        assert!(!play_counts(2.0, 3000.0, Some(3600.0), false));
        assert!(play_counts(31.0, 5.0, None, false));
        assert!(!play_counts(10.0, 5.0, None, true));
    }

    #[test]
    fn a_short_file_counts_at_its_end() {
        assert!(!play_counts(40.0, 40.0, Some(59.0), false));
        assert!(play_counts(40.0, 58.2, Some(59.0), false));
        assert!(play_counts(13.0, 20.0, Some(25.0), true));
        assert!(!play_counts(1.0, 25.0, Some(25.0), true));
        // Opened at its end, never played: no play.
        assert!(!play_counts(0.0, 25.0, Some(25.0), true));
    }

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
