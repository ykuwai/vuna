//! What opening a video with a saved position does (Settings, Playback). The decision itself is
//! `vuna_core::ResumeMode::plan`, called by the open worker (`open.rs`), which every way of
//! opening goes through; here are the setting, the "Continued from 12:34 / Start over" cue of
//! "Ask me", and the position the menu's two rows lead to.

use super::*;
use vuna_core::{Clock, PlayerCommand, ResumeMode, SeekTarget};

impl App {
    /// Settings, Playback, "When a video has a saved position".
    pub fn resume_mode(&self) -> ResumeMode {
        self.prefs.borrow().resume_mode.resolved()
    }

    pub fn set_resume_mode(&mut self, mode: ResumeMode) {
        if self.resume_mode() == mode {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.resume_mode = mode);
        crate::windows::each_ui(|ui| ui.set_resume_mode(mode.to_index()));
    }

    /// Where the file at `path` would resume (the same rule as every other place), for the
    /// menu's rows. The fingerprint is not computed for it: a file nobody has looked at yet has
    /// no saved position to show.
    pub(super) fn resume_point(&self, path: &Path) -> Option<f64> {
        let lib = self.library.as_ref()?;
        let record = self
            .known_media(path)
            .and_then(|id| lib.playback(&id).ok().flatten());
        match record {
            Some(rec) => vuna_core::resume_position(&rec),
            None => self
                .home
                .locked()
                .all_entries_mut()
                .find(|e| e.path == path)
                .and_then(|e| e.resume),
        }
    }

    /// The start a menu row asked for the open of `path` happening now, if any.
    pub(super) fn start_override_for(&self, path: &Path) -> Option<f64> {
        self.resume_override
            .as_ref()
            .filter(|(p, _)| p.as_path() == path)
            .map(|(_, at)| *at)
    }

    /// "Continue from 12:34" / "Play from the beginning": the plain "Play" of the same target,
    /// with the start forced for the open it makes.
    pub(super) fn play_with_start(&mut self, path: &Path, at: f64, target: menu::Target, arg: i32) {
        self.resume_override = Some((canonical(path), at));
        self.menu_target = Some(target);
        self.menu_action(menu::MenuAction::Play.as_str(), arg);
        self.resume_override = None;
    }

    /// "Ask me": the video in tab `tab` started at `at`; the window says so for a few seconds
    /// and offers "Start over". Playback is never held up for the answer.
    pub(super) fn offer_start_over(&mut self, tab: TabId, at: f64) {
        let ui = self.ui();
        let note = ui.global::<crate::ResumeNote>();
        note.set_tab(tab as i32);
        note.set_time(Clock(at).to_string().into());
        note.set_seq(note.get_seq().wrapping_add(1));
    }

    /// The cue is over: another video is opening, or the answer was given.
    pub(super) fn dismiss_resume_offer(&self) {
        let ui = self.ui();
        let note = ui.global::<crate::ResumeNote>();
        if note.get_tab() >= 0 {
            note.set_tab(-1);
            note.set_dismiss_seq(note.get_dismiss_seq().wrapping_add(1));
        }
    }

    /// "Start over" on the cue.
    pub fn start_over(&mut self, tab: i32) {
        self.dismiss_resume_offer();
        if let Some(tab) = self.video_by_id_mut(tab as TabId) {
            tab.apply(PlayerCommand::Seek(SeekTarget::Absolute(0.0)));
        }
        self.poke();
    }
}
