//! `.` held down while a video plays in the viewer (not the editor, which has its own in
//! `edit_host/video/hold.rs`): the video plays on at the speed chosen in the gear menu for as
//! long as the key is down, and stops where it is let go, at the speed it had before. The first
//! press is the usual frame step; `,` held keeps stepping back a frame at each repeat.

use super::App;
use vuna_core::PlayerCommand;

/// Whether a press is the key being held (a repeat flagged by the system, or a second press with
/// no release between the two).
fn is_repeat(flagged: bool, ups_now: i32, ups_at_last_press: Option<i32>) -> bool {
    flagged || ups_at_last_press == Some(ups_now)
}

/// A held `.` of the viewer: the speed to give back.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlayHold {
    speed_before: f64,
}

impl App {
    /// A press of `.` (`forward`) or `,` over a video of the viewer. `true` when the press was
    /// taken here (a held play began or goes on) and the frame step is not made.
    pub fn hold_play_press(&mut self, forward: bool) -> bool {
        if self.play_hold.is_some() {
            return true;
        }
        let ui = self.ui();
        let (flagged, ups) = (ui.get_key_repeat(), ui.get_key_up_count());
        let repeat = is_repeat(flagged, ups, self.play_hold_ups);
        self.play_hold_ups = Some(ups);
        if !repeat || !forward || self.front_video().is_none() {
            return false;
        }
        self.play_hold = Some(PlayHold {
            speed_before: self.video_state().speed,
        });
        self.video_apply(PlayerCommand::SetSpeed(crate::edit_host::hold_speed()));
        self.video_apply(PlayerCommand::Play);
        true
    }

    /// A key went up: a held play ends, paused where it is, at the speed it began with.
    pub fn hold_play_end(&mut self) {
        self.play_hold_ups = None;
        let Some(h) = self.play_hold.take() else {
            return;
        };
        self.video_apply(PlayerCommand::Pause);
        self.video_apply(PlayerCommand::SetSpeed(h.speed_before));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_with_no_release_before_it_is_the_key_held() {
        assert!(!is_repeat(false, 3, None));
        assert!(!is_repeat(false, 4, Some(3)));
        assert!(is_repeat(false, 3, Some(3)));
        assert!(is_repeat(true, 9, None));
    }
}
