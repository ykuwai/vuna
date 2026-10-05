//! The rules of a player's life that do not need a window: when the video on screen starts,
//! whether it has just ended, and what follows its end. A video tab and a video that is a layer
//! over a page (the photo viewer's) ask the same functions, so the two cannot drift apart: the
//! tab's autoplay (`autoplay.rs`), the end-of-video keys (`endhold.rs`) and the viewer's player
//! (`overlay_video.rs`) only carry out what these decide.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a video must stay on screen before it starts to play while the sequence is moving
/// fast.
pub(super) const SETTLE: Duration = Duration::from_millis(120);
/// The item before a video must have stayed at least this long for the video to start at once.
pub(super) const QUICK: Duration = Duration::from_millis(300);

/// What the player has to do about the video on screen.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step {
    Nothing,
    Play(PathBuf),
    Stop,
}

/// `shown` is the video on screen, if the item is one; `playing` what the player has; `rested`
/// how long the item before had stayed. A video starts at once after a rest and after [`SETTLE`]
/// in a fast run; the second value is when to look again.
pub(super) fn plan(
    shown: Option<&Path>,
    seen: &mut Option<(PathBuf, Instant)>,
    playing: Option<&Path>,
    rested: Duration,
    now: Instant,
) -> (Step, Option<Duration>) {
    let Some(path) = shown else {
        *seen = None;
        return (
            if playing.is_some() {
                Step::Stop
            } else {
                Step::Nothing
            },
            None,
        );
    };
    if seen.as_ref().is_none_or(|(p, _)| p != path) {
        *seen = Some((path.to_path_buf(), now));
    }
    if playing == Some(path) {
        return (Step::Nothing, None);
    }
    if playing.is_some() {
        return (Step::Stop, Some(Duration::ZERO));
    }
    let since = seen.as_ref().map_or(now, |(_, t)| *t);
    let settle = if rested >= QUICK {
        Duration::ZERO
    } else {
        SETTLE
    };
    let waited = now.saturating_duration_since(since);
    if waited >= settle {
        (Step::Play(path.to_path_buf()), None)
    } else {
        (Step::Nothing, Some(settle - waited))
    }
}

/// Where a video of the overlay starts: a slideshow shows it from its beginning, a video asked
/// for at a position (Shift+P) starts there, and any other comes up where it was left (`None`).
pub(super) fn start_of(
    slideshow: bool,
    wanted: Option<(PathBuf, f64)>,
    path: &Path,
) -> Option<f64> {
    if slideshow {
        return Some(0.0);
    }
    wanted.filter(|(p, _)| p == path).map(|(_, at)| at)
}

/// What one sync of a player read from mpv's state, taken after the state was refreshed in that
/// very sync (a copy that is a cycle old shows the end a cycle late, and with no change left to
/// wake the next cycle, not before the pointer moves).
#[derive(Debug, Clone, Copy)]
pub(crate) struct EndView {
    /// mpv reached the end of the file.
    pub eof: bool,
    /// The state describes the file on screen (see `Tab::state_is_current`).
    pub state_current: bool,
    /// The file has shown a frame of its own, so an end of file is its own.
    pub frame_seen: bool,
}

/// What a player remembers about the end of the video it plays: whether the ending that is on
/// now has been dealt with.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct VideoSession {
    handled: bool,
}

impl VideoSession {
    /// The video has just reached its end: true once per ending. The ending is remembered and
    /// armed again when playback leaves the end. A state that still describes the file before,
    /// or a file that has shown no frame yet, is no end of this one and changes nothing: it must
    /// not use up the ending that arrives a moment later.
    pub(crate) fn observe(&mut self, view: EndView) -> bool {
        if !(view.state_current && view.frame_seen) {
            return false;
        }
        let ended = view.eof && !self.handled;
        self.handled = view.eof;
        ended
    }

    /// A new file was handed to the player: its ending has not happened yet.
    pub(crate) fn rearm(&mut self) {
        self.handled = false;
    }
}

/// Whether mpv is told to stop at the end of the file, where the video waits for a press (the
/// end hold). A slideshow lets it run off its end, and so does a looping video, which starts over.
pub(super) fn stops_at_end(holds: bool, slideshow_on: bool, looping: bool) -> bool {
    holds && !slideshow_on && !looping
}

/// What follows the video that ended, as far as the sequence is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NextKind {
    /// Nothing comes after it.
    None,
    /// A video.
    Video,
    /// A photo with more after it, so a slideshow has something to show.
    Photo,
    /// A photo that closes the sequence: a slideshow of one is no slideshow.
    LastPhoto,
}

/// What an ending does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndAction {
    Stay,
    /// The first video of the queue plays (D-017).
    GoQueued,
    /// On to the next item.
    GoNext,
    /// On to the next item, a photo: the slideshow carries on from there (see
    /// `App::slideshow_start_quiet`).
    GoNextAndShow,
}

/// What the end of a video does, the same for a video tab and a video over a page.
///
/// Nothing moves on from a video held at its end by a seek (D-160) or one that loops. A
/// slideshow that runs does not start another, and it carries a photo on by itself. Otherwise
/// the queue comes first and plays whatever the autoplay setting says; then, with autoplay on,
/// the next item: a photo that has something after it starts a slideshow from there.
pub(crate) fn end_action(
    autoplay: bool,
    held: bool,
    looping: bool,
    slideshow_on: bool,
    queue_nonempty: bool,
    next: NextKind,
) -> EndAction {
    if held || looping {
        return EndAction::Stay;
    }
    if queue_nonempty {
        return EndAction::GoQueued;
    }
    if !autoplay {
        return EndAction::Stay;
    }
    match next {
        NextKind::None => EndAction::Stay,
        NextKind::Photo if !slideshow_on => EndAction::GoNextAndShow,
        NextKind::Video | NextKind::Photo | NextKind::LastPhoto => EndAction::GoNext,
    }
}

/// What a press of a forward key at the end of a held video does: the same choice as an ending,
/// whatever the autoplay setting says (the person asked), and it never starts a slideshow.
pub(crate) fn press_action(queue_nonempty: bool, next: NextKind) -> EndAction {
    match end_action(true, false, false, false, queue_nonempty, next) {
        EndAction::GoNextAndShow => EndAction::GoNext,
        action => action,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    const LONG: Duration = Duration::from_secs(5);

    #[test]
    fn a_video_of_the_overlay_comes_up_where_it_was_left_unless_asked_otherwise() {
        let a = Path::new("/v/a.mp4");
        let asked = Some((PathBuf::from("/v/a.mp4"), 0.0));
        assert_eq!(start_of(false, None, a), None);
        assert_eq!(start_of(false, asked.clone(), a), Some(0.0));
        // The request was for another video.
        assert_eq!(start_of(false, asked.clone(), Path::new("/v/b.mp4")), None);
        // A slideshow shows a video from its beginning.
        assert_eq!(start_of(true, None, a), Some(0.0));
        assert_eq!(start_of(true, asked, a), Some(0.0));
    }

    #[test]
    fn a_video_reached_after_a_rest_starts_at_once() {
        let t0 = Instant::now();
        let mut seen = None;
        let p = Path::new("/a/1.mp4");
        assert_eq!(
            plan(Some(p), &mut seen, None, LONG, t0),
            (Step::Play(p.to_path_buf()), None)
        );
    }

    #[test]
    fn in_a_fast_run_a_video_starts_after_it_has_stayed_and_not_before() {
        let t0 = Instant::now();
        let mut seen = None;
        let p = Path::new("/a/1.mp4");
        let fast = ms(40);
        assert_eq!(
            plan(Some(p), &mut seen, None, fast, t0),
            (Step::Nothing, Some(SETTLE))
        );
        let (step, again) = plan(Some(p), &mut seen, None, fast, t0 + ms(50));
        assert_eq!((step, again), (Step::Nothing, Some(SETTLE - ms(50))));
        let (step, _) = plan(Some(p), &mut seen, None, fast, t0 + SETTLE);
        assert_eq!(step, Step::Play(p.to_path_buf()));
    }

    #[test]
    fn running_through_videos_starts_none_of_them() {
        let t0 = Instant::now();
        let mut seen = None;
        for i in 0..20u64 {
            let p = PathBuf::from(format!("/a/{i}.mp4"));
            let (step, _) = plan(Some(&p), &mut seen, None, ms(80), t0 + ms(i * 80));
            assert_eq!(step, Step::Nothing, "video {i}");
        }
    }

    #[test]
    fn moving_on_stops_the_one_playing_and_a_photo_stops_it_too() {
        let t0 = Instant::now();
        let (a, b) = (Path::new("/a/1.mp4"), Path::new("/a/2.mp4"));
        let mut seen = Some((a.to_path_buf(), t0));
        assert_eq!(
            plan(Some(a), &mut seen, Some(a), LONG, t0 + ms(900)).0,
            Step::Nothing
        );
        assert_eq!(
            plan(Some(b), &mut seen, Some(a), ms(100), t0 + ms(1000)).0,
            Step::Stop
        );
        // Once stopped, the next one waits its moment from when it came.
        assert_eq!(
            plan(Some(b), &mut seen, None, ms(100), t0 + ms(1050)).0,
            Step::Nothing
        );
        assert_eq!(
            plan(Some(b), &mut seen, None, ms(100), t0 + ms(1000) + SETTLE).0,
            Step::Play(b.to_path_buf())
        );
        assert_eq!(
            plan(None, &mut seen, Some(b), LONG, t0 + ms(3000)).0,
            Step::Stop
        );
        assert!(seen.is_none());
        assert_eq!(
            plan(None, &mut seen, None, LONG, t0 + ms(3100)).0,
            Step::Nothing
        );
    }

    fn view(eof: bool, state_current: bool, frame_seen: bool) -> EndView {
        EndView {
            eof,
            state_current,
            frame_seen,
        }
    }

    #[test]
    fn an_ending_counts_once_and_only_for_the_file_it_belongs_to() {
        let mut s = VideoSession::default();
        assert!(s.observe(view(true, true, true)));
        // It stays the one ending until playback leaves the end.
        assert!(!s.observe(view(true, true, true)));
        assert!(!s.observe(view(false, true, true)));
        assert!(s.observe(view(true, true, true)));
    }

    #[test]
    fn an_end_of_file_of_the_file_before_does_not_use_up_the_ending_of_this_one() {
        // A short video: mpv's state still says "end of file" from the file before, or says it
        // before a frame of this one was shown. Neither is an ending, and neither may mark it as
        // dealt with, or the real end that follows would be missed (the show would not go on).
        let mut s = VideoSession::default();
        assert!(!s.observe(view(true, false, false)));
        assert!(!s.observe(view(true, false, true)));
        assert!(!s.observe(view(true, true, false)));
        assert!(!s.handled);
        assert!(s.observe(view(true, true, true)));
    }

    #[test]
    fn an_end_of_file_that_arrives_late_is_seen_in_the_sync_that_reads_it() {
        // The sync reads the state first and decides after: a copy taken before the read still
        // says "playing" (the cycle before), the copy after says "ended", and the ending counts
        // in the cycle of the second, not one later.
        let mut s = VideoSession::default();
        let before_read = view(false, true, true);
        let after_read = view(true, true, true);
        assert!(!s.observe(before_read));
        assert!(s.observe(after_read));
        assert!(!s.observe(after_read));
    }

    #[test]
    fn a_new_file_arms_the_ending_again() {
        let mut s = VideoSession::default();
        assert!(s.observe(view(true, true, true)));
        s.rearm();
        assert!(s.observe(view(true, true, true)));
    }

    #[test]
    fn a_stale_end_of_file_in_a_tab_changes_nothing() {
        // A tab that has just been handed another file still holds the old file's end of file
        // (the state is not current): that must not count as handled, or the new file's own end
        // would be taken for the old one's.
        let mut s = VideoSession::default();
        assert!(!s.observe(view(true, false, true)));
        assert!(s.observe(view(true, true, true)));
    }

    #[test]
    fn the_end_of_a_video_stays_or_goes_on_by_the_table() {
        use EndAction::*;
        use NextKind as N;
        // Autoplay on, nothing held, nothing queued.
        assert_eq!(
            end_action(true, false, false, false, false, N::Video),
            GoNext
        );
        assert_eq!(end_action(true, false, false, false, false, N::None), Stay);
        assert_eq!(
            end_action(true, false, false, false, false, N::Photo),
            GoNextAndShow
        );
        // A photo that closes the sequence is not worth a slideshow.
        assert_eq!(
            end_action(true, false, false, false, false, N::LastPhoto),
            GoNext
        );
        // Autoplay off: it stays, whatever follows.
        for next in [N::None, N::Video, N::Photo, N::LastPhoto] {
            assert_eq!(end_action(false, false, false, false, false, next), Stay);
        }
        // A video held at its end by a seek, and a looping one, never go on.
        for next in [N::None, N::Video, N::Photo, N::LastPhoto] {
            for queued in [false, true] {
                assert_eq!(end_action(true, true, false, false, queued, next), Stay);
                assert_eq!(end_action(true, false, true, false, queued, next), Stay);
            }
        }
    }

    #[test]
    fn a_slideshow_that_runs_does_not_start_another() {
        use EndAction::*;
        use NextKind as N;
        assert_eq!(
            end_action(true, false, false, true, false, N::Photo),
            GoNext
        );
        assert_eq!(
            end_action(true, false, false, true, false, N::Video),
            GoNext
        );
        assert_eq!(end_action(false, false, false, true, false, N::Photo), Stay);
    }

    #[test]
    fn the_queue_comes_first_whatever_autoplay_says() {
        use EndAction::*;
        use NextKind as N;
        for autoplay in [false, true] {
            for next in [N::None, N::Video, N::Photo, N::LastPhoto] {
                assert_eq!(
                    end_action(autoplay, false, false, false, true, next),
                    GoQueued,
                    "autoplay {autoplay}, next {next:?}"
                );
            }
        }
    }

    #[test]
    fn a_press_at_the_end_goes_on_without_starting_a_slideshow() {
        use EndAction::*;
        use NextKind as N;
        assert_eq!(press_action(true, N::Photo), GoQueued);
        assert_eq!(press_action(false, N::Video), GoNext);
        // The person asked for the next item: it is shown, but no slideshow starts.
        assert_eq!(press_action(false, N::Photo), GoNext);
        assert_eq!(press_action(false, N::LastPhoto), GoNext);
        assert_eq!(press_action(false, N::None), Stay);
    }

    #[test]
    fn a_looping_video_or_a_slideshow_is_not_stopped_at_its_end() {
        assert!(stops_at_end(true, false, false));
        assert!(!stops_at_end(false, false, false));
        assert!(!stops_at_end(true, true, false));
        // The loop the person switched on is not overwritten by the hold on the next sync.
        assert!(!stops_at_end(true, false, true));
    }
}
