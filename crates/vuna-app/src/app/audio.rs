//! Remembering the volume and mute the person leaves (see `audio_memory`): changes made with the
//! controls are noted, and written to the settings a moment after the last one, so dragging the
//! slider does not write the file for every pixel.

use super::*;
use crate::audio_memory::{self, Audio};

/// The settings are written this long after the last change.
const SAVE_AFTER: Duration = Duration::from_millis(600);

impl App {
    /// A command for the video in front, run for the person: if it moves the volume or mute, the
    /// new setting is remembered.
    pub(super) fn remember_audio(&self, cmd: &PlayerCommand) {
        let tab = self.tab();
        let kept = audio_memory::raw();
        // The volume the memory holds does not lag behind a held key as a snapshot does; the
        // mute is the front video's, so a toggle undoes what the person sees.
        let base = Audio {
            volume: kept.volume,
            muted: if tab.state_is_current() {
                tab.state.muted
            } else {
                kept.muted
            },
        };
        self.note_audio(base, cmd);
    }

    /// As `remember_audio`, for a command run for the overlay's video.
    pub(super) fn remember_overlay_audio(&self, shown_muted: Option<bool>, cmd: &PlayerCommand) {
        let kept = audio_memory::raw();
        let base = Audio {
            muted: shown_muted.unwrap_or(kept.muted),
            ..kept
        };
        self.note_audio(base, cmd);
    }

    fn note_audio(&self, base: Audio, cmd: &PlayerCommand) {
        let Some(next) = base.after(cmd) else { return };
        if next == audio_memory::raw() {
            return;
        }
        audio_memory::set(next);
        let prefs = self.prefs.clone();
        self.audio_timer
            .start(slint::TimerMode::SingleShot, SAVE_AFTER, move || {
                save(&prefs)
            });
    }

    /// Writes what is remembered now (before quitting).
    pub(super) fn flush_audio(&self) {
        if self.audio_timer.running() {
            self.audio_timer.stop();
            save(&self.prefs);
        }
    }
}

fn save(prefs: &std::rc::Rc<std::cell::RefCell<crate::prefs::Prefs>>) {
    let now = audio_memory::raw();
    crate::prefs::update(prefs, |p| {
        p.volume = Some(now.volume);
        p.muted = now.muted;
    });
}
