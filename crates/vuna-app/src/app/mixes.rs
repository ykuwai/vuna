//! Home's mix list suggestions (see `crate::mixes`): playing one, saving one as a playlist, and
//! telling vuna not to suggest a word again. Nothing exists in the database until one is saved,
//! and the videos themselves are never touched.

use super::App;
use crate::Strings;
use crate::sync::MutexExt;
use slint::ComponentHandle;

impl App {
    /// The play button of suggestion `index`: its first video now, the rest queued.
    pub fn play_mix(&mut self, index: usize) {
        let paths: Vec<_> = self.with_home(|h| {
            h.mixes
                .get(index)
                .map(|m| m.videos.iter().map(|(_, p)| p.clone()).collect())
                .unwrap_or_default()
        });
        self.play_paths(&paths);
    }

    /// The save button of suggestion `index`: a playlist named after the word, holding its
    /// videos. The suggestion goes, as a playlist of that name now says the same.
    pub fn save_mix(&mut self, index: usize) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let Some((label, media)) = self.with_home(|h| {
            h.mixes.get(index).map(|m| {
                let media: Vec<_> = m.videos.iter().map(|(id, _)| id.clone()).collect();
                (m.label.clone(), media)
            })
        }) else {
            return;
        };
        let saved = lib
            .create_playlist(&label)
            .and_then(|id| lib.add_many_to_playlist(id, &media));
        match saved {
            Ok(_) => {
                self.note_requested(self.ui().global::<Strings>().invoke_mix_saved(label.into()));
                self.refresh_history();
            }
            Err(e) => tracing::warn!("save mix list: {e}"),
        }
    }

    /// "Don't suggest" on suggestion `index`: its word is not offered again until Settings
    /// brings it back.
    pub fn dismiss_mix(&mut self, index: usize) {
        let key = {
            let mut home = self.home.locked();
            if index >= home.mixes.len() {
                return;
            }
            let key = home.mixes.remove(index).key;
            home.version += 1;
            key
        };
        crate::prefs::update(&self.prefs, |p| {
            p.mix_dismissed.insert(key);
        });
        self.mix_dismissed_changed();
        self.sync();
    }

    /// Settings: every dismissed word is offered again.
    pub fn reset_mix_dismissed(&mut self) {
        crate::prefs::update(&self.prefs, |p| p.mix_dismissed.clear());
        self.mix_dismissed_changed();
    }

    /// Shows the count in Settings in every window, and reads the suggestions again (a word
    /// that went makes room for the next, one that came back appears).
    fn mix_dismissed_changed(&self) {
        let count = self.prefs.borrow().mix_dismissed.len() as i32;
        crate::windows::each_ui(|ui| ui.set_mix_dismissed_count(count));
        self.refresh_history();
    }
}
