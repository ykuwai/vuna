//! The search box in the title bar (`/`) and its results page, and the folder page's order.
//!
//! Typing shows the results page on Home at once (debounced in main.rs); ↑ ↓ pick a row and
//! Enter opens it in a tab, like a Home card. Esc empties the box and goes back to where the
//! search started: the video that was showing (playing again if it was) or the Home page.

use super::App;
use crate::SuggestItem;
use crate::home::{FolderSort, Page, VideoEntry};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use vuna_core::{PlayerCommand, TabId};
use vuna_library::SearchFilter;

/// Suggestions under the box (D-053).
const SUGGESTIONS: usize = 5;

#[derive(Default)]
pub struct SearchState {
    /// Where Esc goes back to, from the first keystroke of a search.
    back: Option<Back>,
    /// Enter came before the results for the typed text: this row opens when they arrive.
    open_when_ready: Option<usize>,
    /// Bumped for every request for suggestions (and when the box is left): a worker whose
    /// number is no longer the latest drops what it found.
    suggest_gen: Arc<AtomicU64>,
    /// The files behind the suggestions on screen, row by row.
    suggest_paths: Arc<Mutex<Vec<PathBuf>>>,
}

/// The suggestion rows for `entries`. Thumbnails are loaded here, on the UI thread.
fn suggest_items(entries: &[VideoEntry]) -> Vec<SuggestItem> {
    entries
        .iter()
        .map(|e| {
            let thumb = e
                .thumbnail
                .as_ref()
                .and_then(|p| slint::Image::load_from_path(p).ok());
            SuggestItem {
                title: e.title.as_str().into(),
                folder: e.folder.as_str().into(),
                has_thumb: thumb.is_some(),
                thumb: thumb.unwrap_or_default(),
                dimmed: e.not_interested,
            }
        })
        .collect()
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
        if ui.get_has_media() {
            // A video tab has no search box (D-061): go to the browse tab last in front, and
            // focus the box once the title bar has grown its toolbar row back.
            self.enter_browse(self.active_browse);
            let weak = self.ui.clone();
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_focus_search();
                }
            });
            return;
        }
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

    /// The text in the box changed (after the debounce). On the results page they follow the
    /// typing; otherwise the suggestions under the box do, and the page waits for Enter.
    pub fn search_edited(&mut self, text: &str) {
        if self.on_search_page() {
            self.search_typed(text);
        } else {
            self.search_suggest(text);
        }
    }

    /// Looks for the videos to suggest for `text` on a worker thread and shows them when they
    /// are in (only the latest request may). Thumbnails that aren't made yet follow one by one.
    fn search_suggest(&mut self, text: &str) {
        let query = text.trim().to_owned();
        let generation = self.search.suggest_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let ui = self.ui();
        let Some(lib) = self.library.clone().filter(|_| !query.is_empty()) else {
            self.search.suggest_paths.lock().unwrap().clear();
            ui.set_suggest_ready(false);
            return;
        };
        let roots: Vec<PathBuf> = self
            .home
            .lock()
            .unwrap()
            .saved
            .iter()
            .map(|(p, _)| p.clone())
            .collect();
        let latest = self.search.suggest_gen.clone();
        let paths = self.search.suggest_paths.clone();
        let weak = self.ui.clone();
        std::thread::spawn(move || {
            let current = || latest.load(Ordering::Acquire) == generation;
            // Shows `entries`, if this is still the newest request. `first`: the popup opens
            // (or its rows are replaced) and nothing is picked; later calls only add thumbnails.
            let show = |entries: Vec<VideoEntry>, first: bool| {
                let (weak, paths, latest) = (weak.clone(), paths.clone(), latest.clone());
                let _ = slint::invoke_from_event_loop(move || {
                    if latest.load(Ordering::Acquire) != generation {
                        return;
                    }
                    let Some(ui) = weak.upgrade() else { return };
                    *paths.lock().unwrap() = entries.iter().map(|e| e.path.clone()).collect();
                    ui.set_suggestions(ModelRc::new(VecModel::from(suggest_items(&entries))));
                    if first {
                        ui.set_suggest_selected(-1);
                        ui.set_suggest_ready(true);
                    }
                });
            };
            if !current() {
                return;
            }
            let mut entries = crate::home::suggestions(&lib, &query, &roots, SUGGESTIONS);
            if !current() {
                return;
            }
            show(entries.clone(), true);
            for i in 0..entries.len() {
                if entries[i].thumbnail.is_some() {
                    continue;
                }
                crate::home::complete_entry(&lib, &mut entries[i]);
                if !current() {
                    return;
                }
                if entries[i].thumbnail.is_some() {
                    show(entries.clone(), false);
                }
            }
        });
    }

    /// Enter on a suggested video, or a click on it: it plays in a tab, like a Home card, and
    /// the search is over.
    pub fn search_open_suggestion(&mut self, row: usize) {
        let Some(path) = self.search.suggest_paths.lock().unwrap().get(row).cloned() else {
            return;
        };
        if self.background_click() {
            // A middle click on the row: the video opens in the background, the box and the
            // list stay for the next one.
            self.open_in_background(&path, None);
            return;
        }
        self.stop_preview();
        self.preview_left_at.clear();
        self.leave_search();
        self.open_in_new_tab(&path);
    }

    /// The magnifier, or the last suggestion: the results page for `text`.
    pub fn search_show(&mut self, text: &str) {
        self.search_typed(text);
        // Nothing to suggest on the page itself.
        self.search.suggest_gen.fetch_add(1, Ordering::AcqRel);
        self.ui().set_suggest_ready(false);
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
                Page::Search(..) => Page::Home,
                p => p.clone(),
            };
            self.search.back = Some(Back { tab, page });
        }
        // Typing keeps the conditions and the order chosen for this search (D-059).
        let filter = match &self.page {
            Page::Search(_, f) if on_page => f.clone(),
            _ => SearchFilter::default(),
        };
        if on_page && self.page == Page::Search(query.clone(), filter.clone()) {
            return;
        }
        self.ui().set_search_selected(0);
        self.show_page(Page::Search(query, filter));
    }

    /// Enter in the box with no suggestion picked. Away from the results page it opens the
    /// page for the text. On the page the chosen row opens (the first when none was chosen);
    /// if the results for the text aren't in yet, it opens as soon as they are.
    pub fn search_submit(&mut self, text: &str, row: i32) {
        if !self.on_search_page() {
            self.search_show(text);
            return;
        }
        self.search_typed(text);
        if !self.on_search_page() || matches!(&self.page, Page::Search(q, _) if q.is_empty()) {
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
            if matches!(self.page, Page::Search(..)) {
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
        self.showing_home && matches!(self.page, Page::Search(..))
    }

    /// Another page was opened: the search is over.
    pub(super) fn leave_search(&mut self) {
        // Suggestions still being looked up are dropped, and the popup closes.
        self.search.suggest_gen.fetch_add(1, Ordering::AcqRel);
        self.search.suggest_paths.lock().unwrap().clear();
        self.search.back = None;
        self.search.open_when_ready = None;
        if let Some(ui) = self.ui.upgrade() {
            ui.set_search_text("".into());
            ui.set_search_selected(0);
            ui.set_suggest_ready(false);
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
