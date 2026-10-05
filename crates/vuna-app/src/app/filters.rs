//! Sorting and filtering of the search results page (D-059): what the bar and its popovers ask
//! for (`ui/filters.slint`), and showing the page's conditions there.
//!
//! The conditions belong to the page, `Page::Search(text, filter)`, so they sit in the browse
//! tab's history entry: Back, Forward and tab switches keep them, and changing one refines the
//! entry in place instead of adding a page (see `BrowseTab::navigate`). Changing one loads the
//! results again on a worker, like typing does.

use super::App;
use crate::home::Page;
use crate::search::{MAX_RESULTS, SearchSummary};
use crate::{AppWindow, FilterState, FolderOpt};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use vuna_library::{AddedWithin, SearchFilter, SearchSort};

/// From this many folders on, the list of folders gets a field to narrow it by name.
const FOLDER_SEARCH_FROM: usize = 8;

/// The length presets, in seconds: under 4 minutes, 4 to 20 minutes, over 20 minutes.
const PRESETS: [(Option<u32>, Option<u32>); 3] = [
    (None, Some(240)),
    (Some(240), Some(1200)),
    (Some(1200), None),
];

impl App {
    /// The results page's conditions changed by `change`: the page is shown again with them.
    pub fn search_refine(&mut self, change: impl FnOnce(&mut SearchFilter)) {
        let Page::Search(text, filter) = &self.page else {
            return;
        };
        if !self.on_search_page() {
            return;
        }
        let mut next = filter.clone();
        change(&mut next);
        next.normalize();
        if next == *filter {
            return;
        }
        let page = Page::Search(text.clone(), next);
        self.ui().set_search_selected(0);
        self.show_page(page);
    }

    /// Shows the page's conditions in the bar and the panel, with what the results say about
    /// the whole match. Nothing to show away from the results page.
    pub fn sync_filters(&self, search: &SearchSummary) {
        let ui = self.ui();
        let state = ui.global::<FilterState>();
        let Page::Search(_, filter) = &self.page else {
            state.set_open(false);
            state.set_sort_open(false);
            return;
        };
        let minutes = |secs: Option<u32>| secs.map_or(-1, |s| i32::try_from(s / 60).unwrap_or(-1));
        let minutes_up =
            |secs: Option<u32>| secs.map_or(-1, |s| i32::try_from(s.div_ceil(60)).unwrap_or(-1));
        state.set_min_minutes(minutes(filter.min_secs));
        state.set_max_minutes(minutes_up(filter.max_secs));
        state.set_min_text(
            filter
                .min_secs
                .map(|s| (s / 60).to_string())
                .unwrap_or_default()
                .into(),
        );
        state.set_max_text(
            filter
                .max_secs
                .map(|s| s.div_ceil(60).to_string())
                .unwrap_or_default()
                .into(),
        );
        state.set_folders_selected(filter.folders.len() as i32);
        state.set_folder_name(
            filter
                .folders
                .first()
                .map(|d| crate::folder::file_name(d))
                .unwrap_or_default()
                .into(),
        );
        state.set_unwatched(filter.states.unwatched);
        state.set_partial(filter.states.partial);
        state.set_finished(filter.states.finished);
        state.set_favorite(filter.favorite);
        state.set_bookmarks(filter.bookmarks);
        state.set_hide_marked(filter.hide_not_interested);
        state.set_added(filter.added.map_or(0, |a| {
            AddedWithin::ALL
                .iter()
                .position(|x| *x == a)
                .map_or(0, |i| i as i32 + 1)
        }));
        state.set_sort(
            SearchSort::ALL
                .iter()
                .position(|s| *s == filter.sort)
                .unwrap_or(0) as i32,
        );
        state.set_active(filter.active_count() as i32);
        state.set_total(i32::try_from(search.total).unwrap_or(i32::MAX));
        state.set_shown(i32::try_from(search.total.min(MAX_RESULTS)).unwrap_or(i32::MAX));
        state.set_unknown_length(i32::try_from(search.unknown_length).unwrap_or(i32::MAX));
        // The folders the results are in, and the ones chosen even if nothing is in them now
        // (so they can still be taken off).
        let query = crate::search::fold(state.get_folder_query().trim());
        let mut folders: Vec<FolderOpt> = search
            .folders
            .iter()
            .filter(|f| {
                query.is_empty()
                    || filter.folders.contains(&f.path)
                    || crate::search::fold(&f.name).contains(&query)
            })
            .map(|f| FolderOpt {
                key: f.path.display().to_string().into(),
                name: f.name.as_str().into(),
                count: i32::try_from(f.count).unwrap_or(i32::MAX),
                selected: filter.folders.contains(&f.path),
            })
            .collect();
        for d in &filter.folders {
            if !search.folders.iter().any(|f| f.path == *d) {
                folders.push(FolderOpt {
                    key: d.display().to_string().into(),
                    name: crate::folder::file_name(d).into(),
                    count: 0,
                    selected: true,
                });
            }
        }
        // Chosen folders always show, so with many folders the list can be searched.
        state.set_folder_search(search.folders.len().max(folders.len()) > FOLDER_SEARCH_FROM);
        state.set_folders(ModelRc::new(VecModel::from(folders)));
    }

    /// The search field over the folder list changed: the list is narrowed again.
    pub fn resync_filters(&self) {
        let search = self.with_home(|h| h.search.clone());
        self.sync_filters(&search);
    }
}

/// Connects the bar and the popovers to the page's conditions.
pub fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let state = ui.global::<FilterState>();
    let a = app.clone();
    state.on_set_sort(move |i| {
        if let Some(&sort) = usize::try_from(i).ok().and_then(|i| SearchSort::ALL.get(i)) {
            a.borrow_mut().search_refine(|f| f.sort = sort);
        }
    });
    let a = app.clone();
    state.on_length_preset(move |p| {
        let Some(&(min, max)) = usize::try_from(p - 1).ok().and_then(|i| PRESETS.get(i)) else {
            return;
        };
        a.borrow_mut().search_refine(|f| {
            // Choosing the one that is on takes it off.
            if (f.min_secs, f.max_secs) == (min, max) {
                (f.min_secs, f.max_secs) = (None, None);
            } else {
                (f.min_secs, f.max_secs) = (min, max);
            }
        });
    });
    let a = app.clone();
    state.on_custom_length(move |min, max| {
        let minutes = |t: &str| {
            t.trim()
                .parse::<u32>()
                .ok()
                .map(|m| m.saturating_mul(60).min(u32::MAX / 2))
        };
        let (min, max) = (minutes(&min), minutes(&max));
        a.borrow_mut().search_refine(|f| {
            f.min_secs = min;
            f.max_secs = max;
        });
    });
    let a = app.clone();
    state.on_toggle_state(move |i| {
        a.borrow_mut().search_refine(|f| match i {
            0 => f.states.unwatched = !f.states.unwatched,
            1 => f.states.partial = !f.states.partial,
            2 => f.states.finished = !f.states.finished,
            _ => {}
        });
    });
    let a = app.clone();
    state.on_toggle_flag(move |i| {
        a.borrow_mut().search_refine(|f| match i {
            0 => f.favorite = !f.favorite,
            1 => f.bookmarks = !f.bookmarks,
            2 => f.hide_not_interested = !f.hide_not_interested,
            _ => {}
        });
    });
    let a = app.clone();
    state.on_set_added(move |i| {
        let chosen = usize::try_from(i - 1)
            .ok()
            .and_then(|i| AddedWithin::ALL.get(i))
            .copied();
        a.borrow_mut()
            .search_refine(|f| f.added = if f.added == chosen { None } else { chosen });
    });
    let a = app.clone();
    state.on_toggle_folder(move |key| {
        let dir = PathBuf::from(key.as_str());
        a.borrow_mut().search_refine(|f| {
            match f.folders.iter().position(|d| *d == dir) {
                Some(at) => {
                    f.folders.remove(at);
                }
                None => f.folders.push(dir),
            };
        });
    });
    let a = app.clone();
    state.on_remove_group(move |g| {
        a.borrow_mut().search_refine(|f| match g {
            0 => (f.min_secs, f.max_secs) = (None, None),
            1 => f.folders.clear(),
            2 => f.states = Default::default(),
            3 => f.favorite = false,
            4 => f.bookmarks = false,
            5 => f.added = None,
            6 => f.hide_not_interested = false,
            _ => {}
        });
    });
    let a = app.clone();
    state.on_clear(move || {
        // The order stays; only the conditions go.
        a.borrow_mut().search_refine(|f| {
            *f = SearchFilter {
                sort: f.sort,
                ..SearchFilter::default()
            }
        });
    });
    let a = app.clone();
    state.on_save_playlist(move || a.borrow_mut().save_search_as_playlist());
    let a = app.clone();
    state.on_folder_query_edited(move || a.borrow().resync_filters());
    let weak = ui.as_weak();
    let a = app.clone();
    state.on_closed(move || {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_focus_keys();
        }
        // The folder list comes back whole (the field over it was emptied). Later, since this
        // can run inside a key handler that holds the app.
        let a = a.clone();
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            // Not once the window has closed (D-062).
            if let Ok(app) = a.try_borrow()
                && app.ui.upgrade().is_some()
            {
                app.resync_filters();
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_the_three_youtube_lengths() {
        assert_eq!(PRESETS[0], (None, Some(4 * 60)));
        assert_eq!(PRESETS[1], (Some(4 * 60), Some(20 * 60)));
        assert_eq!(PRESETS[2], (Some(20 * 60), None));
    }
}
