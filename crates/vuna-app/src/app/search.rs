//! The search box in the title bar (`/`) and its results page, and the folder page's order.
//!
//! Typing shows the results page on Home at once (debounced in main.rs); ↑ ↓ pick a row and
//! Enter opens it in a tab, like a Home card. Esc empties the box and goes back to where the
//! search started: the video that was showing (playing again if it was) or the Home page.

use super::App;
use crate::home::{FolderSort, Page};
use slint::ComponentHandle;
use std::path::PathBuf;
use vuna_core::{PlayerCommand, TabId};

#[derive(Default)]
pub struct SearchState {
    /// Where Esc goes back to, from the first keystroke of a search.
    back: Option<Back>,
    /// Enter came before the results for the typed text: this row opens when they arrive.
    open_when_ready: Option<usize>,
}

struct Back {
    /// The video tab that was showing, and whether it was playing.
    tab: Option<(TabId, bool)>,
    /// The Home page underneath.
    page: Page,
}

impl App {
    /// `/`: to the search box (leaving full screen, where the title bar is hidden).
    pub fn focus_search(&mut self) {
        let ui = self.ui();
        if ui.window().is_fullscreen() {
            self.toggle_fullscreen();
        }
        ui.set_menu_open(false);
        ui.set_settings_open(false);
        ui.invoke_focus_search();
    }

    /// The box got focus: index the sidebar folders now, so the first keystroke finds it ready.
    pub fn warm_search(&self) {
        let roots: Vec<PathBuf> = self
            .home
            .lock()
            .unwrap()
            .saved
            .iter()
            .map(|(p, _)| p.clone())
            .collect();
        crate::search::warm(roots);
    }

    /// The text in the box changed (after the debounce): show its results.
    pub fn search_typed(&mut self, text: &str) {
        let query = text.trim().to_owned();
        let on_page = self.on_search_page();
        if !on_page {
            // Focused and emptied again without searching: nothing to show.
            if query.is_empty() {
                return;
            }
            let tab = (!self.showing_home && self.tab().loaded).then(|| {
                let st = self.state();
                (self.tab().id, !st.paused && !st.eof)
            });
            let page = match &self.page {
                Page::Search(_) => Page::Home,
                p => p.clone(),
            };
            self.search.back = Some(Back { tab, page });
        } else if self.page == Page::Search(query.clone()) {
            return;
        }
        self.ui().set_search_selected(0);
        self.show_page(Page::Search(query));
    }

    /// Enter in the box: the chosen row opens (the first when none was chosen). If the results
    /// for the text aren't in yet, it opens as soon as they are.
    pub fn search_submit(&mut self, text: &str, row: i32) {
        self.search_typed(text);
        if !self.on_search_page() || matches!(&self.page, Page::Search(q) if q.is_empty()) {
            return;
        }
        // The row was picked on the results of an earlier text: those aren't what will open.
        let current = self.home.lock().unwrap().page == self.page;
        let row = if current {
            usize::try_from(row).unwrap_or(0)
        } else {
            0
        };
        self.search.open_when_ready = Some(row);
        self.open_search_result_when_ready();
    }

    /// Runs on every sync: opens the row Enter asked for once its results are in (see
    /// `search_submit`), and forgets the video to go back to once another one is watched.
    pub(super) fn open_search_result_when_ready(&mut self) {
        if !self.showing_home
            && let Some(back) = &mut self.search.back
            && back
                .tab
                .is_some_and(|(id, _)| id != self.tabs[self.active].id)
        {
            back.tab = None;
        }
        let Some(row) = self.search.open_when_ready else {
            return;
        };
        if !self.on_search_page() {
            self.search.open_when_ready = None;
            return;
        }
        let count = {
            let home = self.home.lock().unwrap();
            if home.page != self.page {
                return;
            }
            home.page_videos.len()
        };
        self.search.open_when_ready = None;
        if count > 0 {
            self.open_card(-2, row.min(count - 1));
        }
    }

    /// Esc in the box, or on the results page: the box empties and vuna goes back to where the
    /// search started. Esc in the box while a video shows only leaves the box.
    pub fn search_cancel(&mut self) {
        if !self.on_search_page() {
            // Home underneath goes back too, so it doesn't show results for an empty box.
            let back = self.search.back.take();
            self.leave_search();
            if matches!(self.page, Page::Search(_)) {
                self.replace_page(back.map_or(Page::Home, |b| b.page));
            }
            return;
        }
        let back = self.search.back.take().unwrap_or(Back {
            tab: None,
            page: Page::Home,
        });
        self.show_page(back.page);
        if let Some((id, playing)) = back.tab
            && let Some(index) = self.open_tab_by_id(id)
        {
            self.activate_tab(index);
            if playing {
                self.apply(PlayerCommand::Play);
            }
        }
    }

    /// The results page is showing.
    pub fn on_search_page(&self) -> bool {
        self.showing_home && matches!(self.page, Page::Search(_))
    }

    /// Another page was opened: the search is over.
    pub(super) fn leave_search(&mut self) {
        self.search = SearchState::default();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_search_text("".into());
            ui.set_search_selected(0);
        }
    }

    /// How the folder page being shown is sorted.
    pub fn folder_sort(&self) -> FolderSort {
        match &self.page {
            Page::Folder(dir) => self.prefs.borrow().folder_sort(dir),
            _ => FolderSort::default(),
        }
    }

    /// A sort chip on the folder page (remembered for that folder).
    pub fn set_folder_sort(&mut self, index: usize) {
        let (Page::Folder(dir), Some(&sort)) = (self.page.clone(), FolderSort::ALL.get(index))
        else {
            return;
        };
        if self.prefs.borrow().folder_sort(&dir) == sort {
            return;
        }
        self.prefs.borrow_mut().set_folder_sort(&dir, sort);
        self.prefs.borrow().save();
        // Hover previews are keyed by position, which is about to change.
        self.stop_preview();
        self.refresh_history();
        self.sync();
    }
}
