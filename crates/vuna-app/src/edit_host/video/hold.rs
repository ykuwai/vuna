//! The frame-step keys held down: `.` held plays on at a speed chosen in the gear menu (a step
//! at a time, the video moves smoothly under the mask being fitted), and stops where the key is
//! let go. `,` held steps back a frame at each repeat (a video cannot play backwards).

use super::settings::Settings;
use super::*;

pub(crate) use crate::edit_host::{HOLD_DEFAULT, HOLD_SPEEDS};

/// A held `.`: the speed to give back.
#[derive(Clone, Copy, Debug)]
pub(super) struct Holding {
    pub speed_before: f64,
}

/// The speed a held `.` plays at.
pub(crate) fn hold_speed() -> f64 {
    Settings::load().hold_speed()
}

/// Chooses the `index`th of [`HOLD_SPEEDS`] for a held `.`.
pub(crate) fn set_hold_speed_index(index: usize) {
    if let Some(&s) = HOLD_SPEEDS.get(index) {
        Settings::change(|st| st.set_hold_speed(s));
    }
}

/// Whether a press of the frame key is the key being held (a repeat flagged by the system, or a
/// second press with no release between the two).
pub(super) fn is_repeat(flagged: bool, ups_now: i32, ups_at_last_press: Option<i32>) -> bool {
    flagged || ups_at_last_press == Some(ups_now)
}

impl App {
    /// A press of `.` (`forward`) or `,` in the editor. `true` when the press was taken here
    /// (it began or goes on with a held play) and the usual frame step is not made.
    pub fn video_edit_hold_press(&mut self, forward: bool) -> bool {
        let ui = self.ui();
        let (flagged, ups) = (ui.get_key_repeat(), ui.get_key_up_count());
        let Some(e) = self.front_editor_mut() else {
            return false;
        };
        if e.hold.is_some() {
            return true;
        }
        let repeat = is_repeat(flagged, ups, e.step_ups);
        e.step_ups = Some(ups);
        if !repeat || !forward || e.index.is_none() {
            return false;
        }
        // Held: plays on at the chosen speed until the key goes up.
        e.preview.on = false;
        let before = self.state().speed;
        if let Some(e) = self.front_editor_mut() {
            e.hold = Some(Holding {
                speed_before: before,
            });
        }
        self.apply(PlayerCommand::SetSpeed(hold_speed()));
        self.apply(PlayerCommand::Play);
        true
    }

    /// A key went up: a held play ends, paused where it is, at the speed it began with.
    pub fn video_edit_key_up(&mut self) {
        if let Some(e) = self.front_editor_mut() {
            e.step_ups = None;
        }
        self.video_edit_end_hold();
    }

    /// Ends a held play (a key up, the editor closing, a window that lost the keyboard).
    pub(super) fn video_edit_end_hold(&mut self) {
        let Some(e) = self.slot_mut().editor.as_mut() else {
            return;
        };
        let Some(h) = e.hold.take() else { return };
        self.apply(PlayerCommand::Pause);
        self.apply(PlayerCommand::SetSpeed(h.speed_before));
        self.video_edit_sync();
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

    #[test]
    fn the_chosen_speed_is_the_nearest_offered() {
        use crate::edit_host::hold_index;
        assert_eq!(HOLD_SPEEDS[hold_index(0.25)], 0.25);
        assert_eq!(HOLD_SPEEDS[hold_index(1.0)], 1.0);
        assert_eq!(HOLD_SPEEDS[hold_index(1.1)], 1.0);
        assert_eq!(HOLD_SPEEDS[hold_index(9.0)], 3.0);
    }
}
