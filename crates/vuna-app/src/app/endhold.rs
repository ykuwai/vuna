//! A seek that reaches the end stops just before it and waits (D-130, the logic is in
//! `vuna_core::seek_end`, the hold itself in the player). Here the keys deal with the wait: a
//! forward press before the wait is over only starts it again (the meter fills up and runs down
//! anew), one after it goes on to the next video, and the hint stays up for as long as the video
//! is held (D-131).

use super::App;
use super::video_session::{EndAction, NextKind, press_action, stops_at_end};
use crate::Strings;
use crate::feedback::Input;
use slint::ComponentHandle;
use std::sync::Arc;
use std::time::Duration;
use vuna_core::seek_end::{self, EndStop, Hint, Press};
use vuna_player::Player;

/// A hold that has drifted this far from the end (a frame step back, say) is no longer one.
const HOLD_DRIFT: f64 = 1.5;
/// The position mpv reports is a snapshot that can still be the one from before the hold's own
/// seek; it only counts as drift once the hold is this old.
const DRIFT_AFTER: Duration = Duration::from_secs(2);

/// The video the end-of-video keys and the hint act on.
pub(super) struct EndFront {
    pub player: Arc<Player>,
    /// Tells one viewer's hold from another's.
    pub id: u32,
    pub position: f64,
    pub duration: f64,
    /// There is something to go on to.
    pub has_next: bool,
    /// It plays in the photo overlay, not in a tab.
    pub overlay: bool,
}

/// Whether a seek holds the video of `tab` at its end (D-160). One that mpv ran off the end of
/// anyway is put back, so neither the queue nor autoplay takes the end for a natural one.
pub(super) fn recover_if_held(tab: &crate::tab::Tab) -> bool {
    let Some(player) = tab.player() else {
        return false;
    };
    if player.end_hold_times().is_none() {
        return false;
    }
    if tab.state.eof {
        player.recover_end_hold();
    }
    true
}

impl App {
    /// A forward seek (arrow, L, End, next chapter, the skip buttons) is about to run. While the
    /// video waits at its end this takes the press instead: true when it did.
    pub fn forward_key_at_end(&mut self) -> bool {
        // The editor has no next video: its end is only the end of the timeline.
        if self.video_editing() {
            return false;
        }
        let keyboard = self.input == Input::Keyboard;
        let ui = self.ui();
        let ups = ui.get_key_up_count();
        let Some(front) = self.end_front() else {
            return false;
        };
        let (position, duration) = (front.position, front.duration);
        let Some(waits) = self.end_stop().waits() else {
            return false;
        };
        let player = front.player;
        let Some((since_hold, since_press)) = player.end_hold_times() else {
            tracing::debug!(target: "endhold", position, duration, "forward press, no hold yet");
            // The press that is about to take the video to its end: the key is down now, and
            // must go up before another press may go on.
            self.end_press_mark = ups;
            return false;
        };
        // A position of 0 is mpv saying it has none, not a drift back to the start.
        if since_hold >= DRIFT_AFTER
            && duration > 0.0
            && position > 0.0
            && position < duration - HOLD_DRIFT
        {
            player.clear_end_hold();
            return false;
        }
        let held = seek_end::key_still_down(
            keyboard,
            ui.get_key_repeat(),
            ups,
            self.end_press_mark,
            since_press,
        );
        // Whatever this press does, the key has to go up before the next one counts.
        self.end_press_mark = ups;
        tracing::debug!(target: "endhold", ?since_hold, ?since_press, held, position, duration, "forward press at the end");
        match seek_end::forward_press(waits, since_press, held) {
            Press::Hold => {
                player.touch_end_hold();
                self.sync_end_hint();
            }
            Press::Next if !front.has_next => {
                // Nothing to go on to: the video stays held with its hint.
                player.touch_end_hold();
                self.sync_end_hint();
            }
            Press::Next => {
                player.clear_end_hold();
                self.advance_from_end(front.overlay);
                self.sync_end_hint();
            }
        }
        true
    }

    /// The video the end-of-video keys act on: the one playing in the photo overlay while there
    /// is one, else the front tab's.
    fn end_front(&self) -> Option<EndFront> {
        if let Some(front) = self.overlay_video_front() {
            return Some(front);
        }
        let st = self.video_state();
        Some(EndFront {
            player: self.video().player().cloned()?,
            id: self.video().id,
            position: st.position,
            duration: st.duration(),
            has_next: !self.queue.is_empty() || self.sibling_ends().1,
            overlay: false,
        })
    }

    pub fn end_stop(&self) -> EndStop {
        self.prefs.borrow().end_stop.resolved()
    }

    /// Settings, "Stop at the end of a video": every window and every tab follows at once.
    pub fn set_end_stop(&mut self, choice: EndStop) {
        if self.end_stop() == choice {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.end_stop = choice);
        crate::windows::each_ui(|ui| ui.set_end_stop(choice.to_index()));
        self.sync_end_hint();
        crate::windows::each_other_app(|app| app.sync_end_hint());
    }

    /// Tells the window to run the meter down for the hold in front, once per press. The offset goes
    /// first and the counter last, since the window starts the sweep when the counter moves.
    fn sync_end_ring(&mut self, ring: Option<seek_end::Ring>) {
        let ui = self.ui();
        let Some(ring) = ring else {
            self.end_ring_key = None;
            ui.set_end_ring_ms(0);
            return;
        };
        // Every press that only holds starts the wait over, so the sweep starts over with it.
        let key = self
            .end_front()
            .map(|f| (f.id, f.player.end_holds(), f.player.end_hold_presses()));
        ui.set_end_ring_offset_ms(ring.offset_ms);
        ui.set_end_ring_ms(ring.total_ms);
        if key != self.end_ring_key {
            self.end_ring_key = key;
            self.end_ring_seq = self.end_ring_seq.wrapping_add(1);
            ui.set_end_ring_seq(self.end_ring_seq);
        }
    }

    /// What a press after the wait does: the queue first, then the next video of the folder or
    /// playlist, or the next item of the viewer's sequence, like Shift+N (`press_action`).
    fn advance_from_end(&mut self, overlay: bool) {
        let queued = !self.queue.is_empty();
        let next = if overlay {
            self.overlay_next_kind()
        } else if self.sibling_ends().1 {
            NextKind::Video
        } else {
            NextKind::None
        };
        match (press_action(queued, next), overlay) {
            (EndAction::Stay, _) => {}
            (EndAction::GoQueued, true) => {
                self.overlay_play_queued(true);
            }
            (EndAction::GoQueued, false) => self.play_queued(0),
            (_, true) => {
                self.overlay_video_advance(true);
            }
            (_, false) => {
                self.open_sibling(1);
            }
        }
    }

    /// In `sync` and after a press: the hint under the video while it is held at its end, which
    /// stays until the hold is over. Also keeps every tab's player in line with the setting.
    pub(super) fn sync_end_hint(&mut self) {
        let choice = self.end_stop();
        let waits = choice.waits();
        for tab in &self.tabs {
            if let Some(p) = tab.player() {
                // A looping video runs into its end and starts over: nothing to hold.
                p.set_stop_at_end(stops_at_end(choice.holds(), false, tab.sync.looping));
            }
        }
        let mut text = slint::SharedString::default();
        let mut again = None;
        let mut ring = None;
        // Nor is any said over the editor (its end is only the end of the timeline, and the
        // pointer moving there must not bring it up).
        let front = self
            .end_front()
            .filter(|f| f.overlay || (!self.showing_home && !self.video_editing()));
        if let (Some(waits), Some(front)) = (waits, front)
            && let Some((_, since_press)) = front.player.end_hold_times()
        {
            let ui = self.ui();
            let strings = ui.global::<Strings>();
            let has_next = front.has_next;
            ring = seek_end::ring(Some(waits), since_press, has_next);
            text = if has_next {
                match seek_end::hint(waits, since_press) {
                    Hint::Wait => {
                        again = Some(waits.wait.saturating_sub(since_press));
                        strings.get_end_hint()
                    }
                    Hint::Ready => strings.get_end_hint_ready(),
                }
            } else {
                strings.get_end_hint_last()
            };
        }
        self.sync_end_ring(ring);
        let ui = self.ui();
        if ui.get_end_hint() != text {
            ui.set_end_hint(text);
        }
        match again {
            Some(left) => {
                let weak = self.ui.clone();
                self.end_hint_timer.start(
                    slint::TimerMode::SingleShot,
                    left + Duration::from_millis(20),
                    move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.invoke_sync_tick();
                        }
                    },
                );
            }
            None => self.end_hint_timer.stop(),
        }
    }
}
