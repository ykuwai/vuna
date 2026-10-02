//! A seek that reaches the end stops just before it and waits (D-121, the logic is in
//! `vuna_core::seek_end`, the hold itself in the player). Here the keys deal with the wait: a
//! forward press within the guard only shows the hint, one after it goes on to the next video,
//! and the hint shows whenever a video was newly held.

use super::App;
use crate::Strings;
use crate::feedback::Input;
use slint::ComponentHandle;
use vuna_core::seek_end::{self, Press};

/// A hold that has drifted this far from the end (a frame step back, say) is no longer one.
const HOLD_DRIFT: f64 = 1.5;

impl App {
    /// A forward seek (arrow, L, End, next chapter) is about to run. While the video waits at
    /// its end this takes the press instead: true when it did.
    pub fn forward_key_at_end(&mut self) -> bool {
        let repeat = self.input == Input::Keyboard && self.ui().get_key_repeat();
        let st = self.state();
        let (position, duration) = (st.position, st.duration());
        let Some(player) = self.tab().player().cloned() else {
            return false;
        };
        let Some(quiet) = player.end_hold_quiet() else {
            return false;
        };
        if duration > 0.0 && position < duration - HOLD_DRIFT {
            player.clear_end_hold();
            return false;
        }
        match seek_end::forward_press(quiet, repeat) {
            Press::Hold => {
                player.touch_end_hold();
                if !repeat {
                    self.show_end_hint();
                }
            }
            Press::Next => {
                player.clear_end_hold();
                self.advance_from_end();
            }
        }
        true
    }

    /// The queue first, then the next video of the folder or playlist, like Shift+N. At the
    /// last video there is nothing to go on to, as when a video ends by itself.
    fn advance_from_end(&mut self) {
        if !self.queue.is_empty() {
            self.play_queued(0);
        } else if !self.open_sibling(1) {
            self.show_end_hint();
        }
    }

    fn show_end_hint(&self) {
        let more = !self.queue.is_empty() || self.sibling_ends().1;
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        self.note(if more {
            strings.get_end_hint()
        } else {
            strings.get_end_hint_last()
        });
    }

    /// In `sync`: tells the user, once, that a seek stopped the video at its end.
    pub(super) fn show_new_end_holds(&mut self) {
        let shown = (self.active, !self.showing_home);
        let mut hint = false;
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            let Some(count) = tab.player().map(|p| p.end_holds()) else {
                continue;
            };
            if count != tab.end_holds_seen {
                tab.end_holds_seen = count;
                hint |= shown == (i, true);
            }
        }
        if hint {
            self.show_end_hint();
        }
    }
}
