//! The mix list suggestions (see `crate::mixes`): playing one, saving one as a playlist, and
//! telling vuna not to suggest a word again, from a card of Home or of the mix list page. Nothing exists in the database until one is saved,
//! and the videos themselves are never touched.

use super::App;
use crate::home::Page;
use crate::mixes::{HOME_SHARPNESS, Order, PAGE_SHARPNESS};
use crate::sync::MutexExt;
use std::sync::{Arc, Mutex};

/// Which of the pool of suggestions Home and the mix list page show. Each gets a fresh seed when
/// the page is entered, and keeps it while it stays: what is on screen does not move when
/// pictures arrive or the window changes size.
pub struct Rotation {
    home: u64,
    page: u64,
    /// The words of the set Home showed before this visit, which it avoids showing again whole.
    last: Vec<String>,
    /// The words of the set Home shows now (written by the worker that works them out).
    shown: Arc<Mutex<Vec<String>>>,
    turns: u64,
}

impl Rotation {
    pub fn new() -> Self {
        let mut r = Rotation {
            home: 0,
            page: 0,
            last: Vec::new(),
            shown: Arc::default(),
            turns: 0,
        };
        r.home = r.fresh();
        r.page = r.fresh();
        r
    }

    /// A seed that differs from the last ones: the clock and a counter, mixed.
    fn fresh(&mut self) -> u64 {
        self.turns += 1;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        (nanos ^ self.turns.wrapping_mul(0x9E37_79B9_7F4A_7C15)).wrapping_mul(0xBF58_476D_1CE4_E5B9)
    }

    /// `page` came on screen from another page (or a new Home tab was made).
    pub fn entered(&mut self, page: &Page) {
        match page {
            Page::Home => {
                self.last = self.shown.locked().clone();
                self.home = self.fresh();
            }
            Page::Mixes => self.page = self.fresh(),
            _ => {}
        }
    }

    /// The Shuffle button of the mix list page.
    fn shuffle(&mut self) {
        self.page = self.fresh();
    }

    /// How `page` picks from the pool now.
    pub fn order(&self, page: &Page) -> Order {
        match page {
            Page::Mixes => Order {
                seed: self.page,
                sharpness: PAGE_SHARPNESS,
                last: Vec::new(),
            },
            _ => Order {
                seed: self.home,
                sharpness: HOME_SHARPNESS,
                last: self.last.clone(),
            },
        }
    }

    pub fn shown(&self) -> Arc<Mutex<Vec<String>>> {
        self.shown.clone()
    }
}

impl App {
    /// Where the suggestion of the word `key` is in the list now (it may have moved since a
    /// menu was opened on it).
    pub fn mix_position(&self, key: &str) -> Option<usize> {
        self.with_home(|h| h.mixes.iter().position(|m| m.key == key))
    }

    /// The play button of suggestion `index`: its first video now, the rest queued.
    pub fn play_mix(&mut self, index: usize) {
        let paths: Vec<_> = self.with_home(|h| {
            h.mixes
                .get(index)
                .map(|m| m.videos.clone())
                .unwrap_or_default()
        });
        self.play_paths(&paths);
    }

    /// Shuffle on the mix list page: a new order of the pool.
    pub fn shuffle_mixes(&mut self) {
        self.mix_rotation.shuffle();
        self.refresh_history();
    }

    /// "Save as playlist" of suggestion `index`: a playlist named after the word, holding its
    /// videos (the ones the library has not seen yet are fingerprinted on a worker, as when
    /// they are picked on a page). The suggestion goes, as a playlist of that name now says the
    /// same.
    pub fn save_mix(&mut self, index: usize) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let Some((label, paths)) = self.with_home(|h| {
            h.mixes
                .get(index)
                .map(|m| (m.label.clone(), m.videos.clone()))
        }) else {
            return;
        };
        match lib.create_playlist(&label) {
            Ok(id) => {
                self.add_videos_to_playlist(id, label, paths, 0);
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
