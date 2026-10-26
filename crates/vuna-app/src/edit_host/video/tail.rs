//! The editor's tail: the time after the end of the video while a clip of the sound runs on
//! (`vuna_videoedit::tail`).
//!
//! mpv cannot show a moment past the end of the file, so the editor keeps the playhead there
//! itself while the player waits on the last frame:
//! - a take recorded past the end moves the playhead on the take's own clock
//!   (`Recording::timeline_at`), and the strip grows with it;
//! - a click in the tail puts the playhead there (`Tail::at`) and holds the player at the end;
//! - playing the result runs through the tail by itself: the edited sound is an external track
//!   longer than the video, and mpv's time goes on past the end with the last frame shown.
//!
//! What the picture shows meanwhile is the edit's [`TailMode`]: the last frame (what the player
//! shows anyway) or black (the picture is covered, `VideoTailState.black-now`). The choice is a
//! setting of the editor (`tail` in `video-edit.json`, the sheet beside the microphone) and is
//! kept in each edit's sidecar.

use super::Editor;
use crate::app::App;
use crate::{AppWindow, VideoEditState, VideoTailState};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;
use vuna_core::{PlayerCommand, SeekTarget};
use vuna_videoedit::{EditList, Sidecar, TailMode};

/// How far before the end of the video the player waits when the playhead is in the tail: past
/// the player's own end hold, which a seek closer to the end would start.
const WAIT_BEFORE_END: f64 = vuna_core::seek_end::END_MARGIN + 0.05;

/// The playhead's place in the tail, kept by the editor.
#[derive(Default)]
pub(super) struct Tail {
    /// The playhead in the tail (timeline seconds) while the player waits at the end: clicked
    /// there, or where a take past the end stopped.
    pub at: Option<f64>,
    /// Where a running take is on the timeline, for the strip and for `at` when it stops.
    recording_at: Option<f64>,
    /// The end of the timeline the view last showed whole.
    pub(super) fitted: f64,
}

/// The setting: what the picture shows after the end of the video.
pub(super) fn setting() -> TailMode {
    super::settings::Settings::load().tail()
}

/// An edit opened from a sidecar that does not say (or from nothing) takes the setting.
pub(super) fn adopt_setting(edl: &mut EditList, loaded: Option<&Sidecar>, setting: TailMode) {
    if loaded.and_then(|sc| sc.tail).is_none() {
        edl.set_tail_mode(setting);
    }
}

/// Where the playhead is: a running take's place once it is past where the player can go,
/// else the place picked in the tail while the player waits there, else the player's.
pub(super) fn shown_position(
    player: f64,
    paused: bool,
    video_end: f64,
    take_at: Option<f64>,
    at: Option<f64>,
) -> f64 {
    match (take_at, at) {
        (Some(t), _) if t > video_end => t,
        (None, Some(t)) if paused => t,
        _ => player,
    }
}

/// Whether the picture is covered black now: there is a tail (`extent` runs past the end of
/// the video), it is black, and the playhead is in it.
pub(super) fn black_now(
    mode: TailMode,
    shown: f64,
    video_end: f64,
    extent: f64,
    frame: f64,
) -> bool {
    mode == TailMode::Black && extent > video_end + 1e-6 && shown >= video_end - frame * 0.5
}

impl Editor {
    /// The end of what the strip shows: the timeline's, or further while a take runs past it.
    pub(super) fn extent(&self) -> f64 {
        self.edl
            .timeline_end()
            .max(self.tail.recording_at.unwrap_or(0.0))
    }

    /// Where the playhead is shown (see [`shown_position`]); notes a running take's place and
    /// leaves a place in the tail once the player plays or is somewhere else.
    pub(super) fn tail_position(&mut self, player: f64, paused: bool, now: Instant) -> f64 {
        let video_end = self.edl.duration();
        let take_at = self.sound.record.as_ref().and_then(|r| r.timeline_at(now));
        match take_at {
            Some(t) => self.tail.recording_at = Some(t),
            None => {
                // A take that stopped past the end leaves the playhead where it stopped.
                if let Some(t) = self.tail.recording_at.take()
                    && t > video_end
                {
                    self.tail.at = Some(t.min(self.edl.timeline_end()));
                }
            }
        }
        if self.tail.at.is_some()
            && (!paused || player < video_end - WAIT_BEFORE_END - 0.5 || self.preview.on)
        {
            self.tail.at = None;
        }
        // The view shows the whole timeline: it grows with the tail.
        let end = self.extent();
        let (a, b) = self.strip.view;
        if (end - self.tail.fitted).abs() > 1e-9 && self.parts.trimming.is_none() {
            if a <= 1e-9 && b >= self.tail.fitted - 1e-6 {
                self.strip.view = (0.0, end);
            } else if b > end {
                self.strip.view = ((a - (b - end)).max(0.0), end);
            }
            self.tail.fitted = end;
            self.pushed.forget();
        }
        shown_position(player, paused, video_end, take_at, self.tail.at)
    }
}

impl Editor {
    /// Where playing the result starts when the playhead is in the tail: just before the end of
    /// the video, so the sound of the tail follows at once.
    pub(super) fn tail_preview_start(&self, position: f64) -> Option<f64> {
        (position > self.edl.duration() && self.edl.tail() > 0.0)
            .then(|| (self.edl.duration() - WAIT_BEFORE_END).max(0.0))
    }
}

impl App {
    /// A click (or a scrub) on the strip past the end of the video: the playhead goes there and
    /// the player waits at the end. `false` when `t` is not in the tail.
    pub(super) fn video_edit_tail_pick(&mut self, t: f64) -> bool {
        let paused = self.state().paused;
        let Some(e) = self.front_editor_mut() else {
            return false;
        };
        let video_end = e.edl.duration();
        if t <= video_end || e.sound.recording() || e.edl.tail() <= 0.0 {
            return false;
        }
        e.tail.at = Some(t.min(e.edl.timeline_end()));
        e.preview.on = false;
        e.parts.range = None;
        e.pushed.forget();
        let wait = (video_end - WAIT_BEFORE_END).max(0.0);
        if !paused {
            self.apply(PlayerCommand::Pause);
        }
        self.apply(PlayerCommand::Seek(SeekTarget::Absolute(wait)));
        self.video_edit_sync();
        true
    }

    /// The tail's part of every sync: the strip's length and where the video ends, the black
    /// picture, the setting.
    pub(super) fn tail_sync(&mut self, position: f64) {
        let ui = self.ui();
        let st = ui.global::<VideoTailState>();
        let Some(e) = self.front_editor() else {
            if st.get_black_now() {
                st.set_black_now(false);
            }
            return;
        };
        let video_end = e.edl.duration();
        let extent = e.extent();
        ui.global::<VideoEditState>().set_duration(extent as f32);
        st.set_video_end(video_end as f32);
        st.set_has_tail(extent > video_end + 1e-6);
        st.set_hold(e.edl.hold() as f32);
        st.set_held_end(if e.edl.hold() > 0.0 {
            (video_end + e.edl.hold()) as f32
        } else {
            0.0
        });
        let mode = e.edl.tail_mode();
        st.set_mode(mode_index(mode));
        st.set_black_now(black_now(mode, position, video_end, extent, e.frame));
    }

    /// The sheet's choice: 0 the last frame, 1 black. The setting, and the open edit's.
    fn set_tail_mode(&mut self, index: i32) {
        let mode = if index == 1 {
            TailMode::Black
        } else {
            TailMode::Hold
        };
        super::settings::Settings::change(|s| s.set_tail(mode));
        if let Some(e) = self.front_editor_mut()
            && e.edl.set_tail_mode(mode)
        {
            // Remembered with the edit; the plans make the other picture.
            e.version += 1;
            if e.edl.has_work() {
                e.remember();
            }
        }
        self.ui()
            .global::<VideoTailState>()
            .set_mode(mode_index(mode));
        self.video_edit_sync();
    }
}

impl App {
    /// The sheet's field: how long the last picture is held after the end of the video, seconds
    /// (0 lets go of it). One undo step.
    fn set_tail_hold(&mut self, secs: f32) {
        let secs = f64::from(secs);
        if let Some(e) = self.front_editor_mut()
            && !e.sound.recording()
            && e.edl.set_hold(secs)
        {
            e.changed_keeping_range();
        }
        self.video_edit_sync();
    }
}

fn mode_index(mode: TailMode) -> i32 {
    match mode {
        TailMode::Hold => 0,
        TailMode::Black => 1,
    }
}

/// Connects the tail's callbacks of a window.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<VideoTailState>();
    st.set_mode(mode_index(setting()));
    on!(app, st.on_set_mode, |a, i| a.set_tail_mode(i));
    on!(app, st.on_set_hold, |a, v| a.set_tail_hold(v));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_playhead_follows_a_take_past_the_end_and_stays_where_it_was_put() {
        // Before the end the player's place is the playhead, take or not.
        assert_eq!(shown_position(5.0, false, 10.0, Some(5.01), None), 5.0);
        // Past it, the take's clock.
        assert_eq!(shown_position(10.0, true, 10.0, Some(11.5), None), 11.5);
        // A place picked in the tail, while the player waits.
        assert_eq!(shown_position(9.85, true, 10.0, None, Some(12.0)), 12.0);
        // Playing (the result through the tail): the player's own time, past the end too.
        assert_eq!(shown_position(10.4, false, 10.0, None, Some(12.0)), 10.4);
    }

    #[test]
    fn black_covers_the_picture_only_in_the_tail() {
        let frame = 1.0 / 30.0;
        assert!(!black_now(TailMode::Black, 9.0, 10.0, 12.0, frame));
        assert!(black_now(TailMode::Black, 10.0, 10.0, 12.0, frame));
        assert!(black_now(TailMode::Black, 11.0, 10.0, 12.0, frame));
        assert!(!black_now(TailMode::Hold, 11.0, 10.0, 12.0, frame));
        // No tail: the end of the video is the end, whatever the setting says.
        assert!(!black_now(TailMode::Black, 10.0, 10.0, 10.0, frame));
    }

    #[test]
    fn an_edit_without_a_word_on_it_takes_the_setting() {
        let mut e = EditList::new(10.0).with_tail_mode(TailMode::Black);
        let mut sc = Sidecar::new(&e, vuna_videoedit::EditState::Editing);
        adopt_setting(&mut e, Some(&sc), TailMode::Hold);
        assert_eq!(
            e.tail_mode(),
            TailMode::Black,
            "the edit's own choice stays"
        );
        sc.tail = None;
        adopt_setting(&mut e, Some(&sc), TailMode::Hold);
        assert_eq!(e.tail_mode(), TailMode::Hold);
        let mut fresh = EditList::new(10.0);
        adopt_setting(&mut fresh, None, TailMode::Black);
        assert_eq!(fresh.tail_mode(), TailMode::Black);
    }

    #[test]
    fn the_view_grows_with_the_tail_and_a_take_past_the_end() {
        use vuna_videoedit::{AudioClip, ClipKind};
        let mut e = super::super::testing::editor_on("/v/clip.mp4", 10.0);
        e.tail.fitted = 10.0;
        assert_eq!(e.strip.view, (0.0, 10.0));
        e.edl.edit_audio(|a| {
            a.add(AudioClip::new("t.wav", 4.0, 8.0, ClipKind::Recording));
            true
        });
        let shown = e.tail_position(10.0, true, Instant::now());
        assert_eq!(shown, 10.0);
        assert!((e.strip.view.1 - 12.0).abs() < 1e-9, "{:?}", e.strip.view);
        // Zoomed in somewhere else: the view stays.
        e.strip.view = (2.0, 4.0);
        e.edl.edit_audio(|a| {
            a.add(AudioClip::new("u.wav", 2.0, 11.0, ClipKind::Recording));
            true
        });
        e.tail_position(3.0, true, Instant::now());
        assert_eq!(e.strip.view, (2.0, 4.0));
        // A place picked in the tail is kept while the player waits, and left when it plays.
        e.tail.at = Some(12.5);
        assert_eq!(e.tail_position(9.85, true, Instant::now()), 12.5);
        assert_eq!(e.tail_position(9.9, false, Instant::now()), 9.9);
        assert_eq!(e.tail.at, None);
    }
}
