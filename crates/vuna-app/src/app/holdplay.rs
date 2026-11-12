//! `.` and `,` held down over a video of the viewer (and `,` in the editor, whose `.` is in
//! `edit_host/video/hold.rs`). A held `.` plays on at the speed chosen in the gear menu for as
//! long as the key is down, and stops where it is let go, at the speed it had before. A held `,`
//! plays back at that speed: a video cannot run backwards, so a frame is stepped back as often
//! as the speed has frames go by. The first press is the usual frame step.

use super::App;
use std::time::Duration;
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
    /// A held `,`: frames stepped back by a timer, no speed to give back.
    reverse: bool,
}

/// How long between the steps back of a held `,`: the frames of `fps` at `speed`.
fn back_interval(fps: f64, speed: f64) -> Duration {
    let fps = if fps >= 1.0 { fps } else { 30.0 };
    Duration::from_secs_f64((1.0 / (fps * speed.max(0.05))).clamp(0.005, 2.0))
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
        if !repeat || self.front_video().is_none() {
            return false;
        }
        if !forward {
            let Some(player) = self.front_video().and_then(|t| t.player().cloned()) else {
                return false;
            };
            let every = back_interval(self.video_state().fps, crate::edit_host::hold_speed());
            self.play_hold = Some(PlayHold {
                speed_before: 0.0,
                reverse: true,
            });
            // Weakly: a stopped timer keeps its callback, and the player must go with its tab
            // (dropped on the worker that closes it, not here at the next start).
            let player = std::sync::Arc::downgrade(&player);
            self.play_hold_timer
                .start(slint::TimerMode::Repeated, every, move || {
                    if let Some(player) = player.upgrade() {
                        player.apply(PlayerCommand::FrameStep { forward: false });
                    }
                });
            return true;
        }
        self.play_hold = Some(PlayHold {
            speed_before: self.video_state().speed,
            reverse: false,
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
        if h.reverse {
            self.play_hold_timer.stop();
            return;
        }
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

    #[test]
    fn a_held_comma_steps_back_as_often_as_the_speed_has_frames_go_by() {
        assert_eq!(
            back_interval(30.0, 1.0),
            Duration::from_secs_f64(1.0 / 30.0)
        );
        assert_eq!(
            back_interval(30.0, 0.5),
            Duration::from_secs_f64(1.0 / 15.0)
        );
        // An unknown rate counts as 30; a very fast one is not stepped faster than 200 a second.
        assert_eq!(back_interval(0.0, 1.0), Duration::from_secs_f64(1.0 / 30.0));
        assert_eq!(back_interval(240.0, 3.0), Duration::from_millis(5));
    }
}
