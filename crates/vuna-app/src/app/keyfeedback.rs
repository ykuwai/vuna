//! The setting "What full screen shows for keyboard actions" (D-097).

use super::App;
use crate::feedback::KeyFeedback;
use slint::ComponentHandle;

impl App {
    pub fn key_feedback(&self) -> KeyFeedback {
        self.prefs.borrow().key_feedback
    }

    /// Settings and the command palette: a setting of the app, so every window follows at once.
    pub fn set_key_feedback(&mut self, level: KeyFeedback) {
        if self.key_feedback() == level {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.key_feedback = level);
        crate::windows::each_ui(|ui| ui.set_key_feedback(level.to_index()));
    }

    /// The palette's command: the next level, with a note saying which (shown whatever the
    /// level, since the user asked for it).
    pub fn cycle_key_feedback(&mut self) {
        let level = self.key_feedback().next();
        self.set_key_feedback(level);
        let note = self
            .ui()
            .global::<crate::Strings>()
            .invoke_key_feedback_note(level.to_index());
        self.note_requested(note);
    }
}
