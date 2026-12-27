//! Live results (D-098): what this window does when the file watcher reports changes.
//!
//! The watcher (`crate::watch`) is process-wide; each window tells it which folders it shows
//! and, when the generation of reported changes moves, refreshes only what it has on screen:
//! the search results page, the suggestions popup, or a folder page. Pages that are not open
//! are not touched (Home and the Library catch up on their next visit).

use super::App;
use crate::home::Page;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// At most one refresh this often per window; changes that come sooner are handled by one
/// refresh when the time is up.
const MIN_INTERVAL: Duration = Duration::from_secs(2);
/// Without a complete watch, the folders are looked at again this often while a page that shows
/// them is open.
const POLL_EVERY: Duration = Duration::from_secs(60);

pub struct State {
    /// The generation of the watcher's changes this window has handled.
    seen: u64,
    last_refresh: Option<Instant>,
    /// Fires once for the changes that came inside `MIN_INTERVAL`.
    later: slint::Timer,
    /// The slow recheck while the watch is not complete.
    poll: slint::Timer,
    /// What the watcher was last told about this window.
    told: Option<Told>,
    /// The result row picked with the arrow keys, kept on the same video when the list changes
    /// (an insertion above it would otherwise move the highlight to another one).
    keep_row: Option<(PathBuf, u64)>,
}

#[derive(PartialEq)]
struct Told {
    saved: Vec<PathBuf>,
    page: Option<PathBuf>,
    volumes: u64,
}

impl Default for State {
    fn default() -> Self {
        State {
            seen: crate::watch::generation(),
            last_refresh: None,
            later: slint::Timer::default(),
            poll: slint::Timer::default(),
            told: None,
            keep_row: None,
        }
    }
}

impl App {
    /// Runs on every sync.
    pub(super) fn sync_live(&mut self) {
        self.live_tell_watcher();
        self.live_handle_changes();
        self.live_keep_row();
        self.live_poll_when_blind();
    }

    /// The folder page being shown, if any.
    fn live_page_dir(&self) -> Option<PathBuf> {
        match (&self.page, self.showing_home) {
            (Page::Folder(dir), true) => Some(dir.clone()),
            _ => None,
        }
    }

    /// Tells the watcher which folders this window shows: the sidebar's, and the page's own.
    fn live_tell_watcher(&mut self) {
        let told = Told {
            saved: self.saved_dirs(),
            page: self.live_page_dir(),
            volumes: crate::volumes::generation(),
        };
        if self.live.told.as_ref() == Some(&told) {
            return;
        }
        crate::watch::set_window(self.window, &told.saved, told.page.as_deref());
        self.live.told = Some(told);
    }

    /// The suggestions popup is showing.
    fn suggestions_showing(&self) -> bool {
        !self.window_gone() && self.ui().get_suggest_open()
    }

    /// Whether this window shows something the watcher's changes update.
    fn live_shows_folders(&self) -> bool {
        self.on_search_page() || self.live_page_dir().is_some() || self.suggestions_showing()
    }

    /// Refreshes what is on screen when the watcher reported changes that touch it.
    fn live_handle_changes(&mut self) {
        let Some(seen) = crate::watch::since(self.live.seen) else {
            return;
        };
        let search = (self.on_search_page() || self.suggestions_showing()) && seen.index_changed();
        let page_dir = self.live_page_dir();
        let real_dir = page_dir
            .as_deref()
            .map(|d| crate::watch::real_page(self.window, d));
        let folder = real_dir.as_deref().is_some_and(|d| seen.touches(d));
        if !search && !folder {
            // Nothing on screen depends on it: Home and the other pages read it on next visit.
            self.live.seen = seen.generation;
            return;
        }
        // Stopped by the user: it is read again when they ask for it.
        if page_dir.is_some() && self.reading_stopped() {
            self.live.seen = seen.generation;
            return;
        }
        let now = Instant::now();
        // The page may still be on its first reading, which no live refresh started.
        let last = self.live.last_refresh.max(self.page_shown_at);
        let gap = if page_dir.is_some() {
            self.live_refresh_gap(MIN_INTERVAL)
        } else {
            MIN_INTERVAL
        };
        if let Some(last) = last
            && now.duration_since(last) < gap
        {
            if !self.live.later.running() {
                let weak = self.ui.clone();
                self.live.later.start(
                    slint::TimerMode::SingleShot,
                    // Looked at again soon: a page still being read may be done by then.
                    (gap - now.duration_since(last)).min(MIN_INTERVAL),
                    move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.invoke_sync_tick();
                        }
                    },
                );
            }
            return;
        }
        self.live.seen = seen.generation;
        self.live.last_refresh = Some(now);
        if let Some(dir) = &page_dir {
            let scanner = crate::folder::media_tree::shared();
            // The changes are told by the folder's real path.
            match seen.paths() {
                Some(paths) if real_dir.as_ref() == Some(dir) => {
                    scanner.forget_changed(paths);
                }
                _ => scanner.forget_under(dir),
            }
        }
        if self.on_search_page() || page_dir.is_some() {
            self.live_note_row();
            self.refresh_history();
        }
        if self.suggestions_showing() && seen.index_changed() {
            let text = self.ui().get_search_text();
            self.search_suggest(&text, true);
        }
    }

    /// Remembers which result the arrow keys picked, before the list is read again.
    fn live_note_row(&mut self) {
        if !self.on_search_page() {
            return;
        }
        let row = usize::try_from(self.ui().get_search_selected()).unwrap_or(0);
        let (path, version) =
            self.with_home(|h| (h.page_videos.get(row).map(|e| e.path.clone()), h.version));
        self.live.keep_row = path.map(|p| (p, version));
    }

    /// Once the list that was asked for has arrived, puts the highlight back on the same video.
    fn live_keep_row(&mut self) {
        let Some((path, version)) = self.live.keep_row.clone() else {
            return;
        };
        let found = self.with_home(|h| {
            (h.version > version && h.page == self.page)
                .then(|| h.page_videos.iter().position(|e| e.path == path))
        });
        let Some(found) = found else { return };
        self.live.keep_row = None;
        if let Some(row) = found
            && self.on_search_page()
        {
            self.ui().set_search_selected(row as i32);
        }
    }

    /// While the watcher cannot see everything (too many folders, or the OS limit of watches),
    /// look at the folders again every minute, but only while something that shows them is open.
    fn live_poll_when_blind(&mut self) {
        let blind = crate::watch::is_active()
            && self.live_shows_folders()
            && self
                .live
                .told
                .as_ref()
                .is_some_and(|t| !t.saved.is_empty() || t.page.is_some())
            && !crate::watch::is_complete();
        match (blind, self.live.poll.running()) {
            (true, false) => {
                self.live
                    .poll
                    .start(slint::TimerMode::Repeated, POLL_EVERY, || {
                        if !crate::watch::is_complete() {
                            crate::watch::recheck();
                        }
                    });
            }
            (false, true) => self.live.poll.stop(),
            _ => {}
        }
    }

    /// The window got the focus: without a complete watch, this is the moment to look again.
    pub fn live_recheck_on_focus(&self) {
        if crate::watch::is_active()
            && self.live_shows_folders()
            && !crate::watch::is_complete()
            && self.live.told.is_some()
        {
            crate::watch::recheck();
        }
    }
}
