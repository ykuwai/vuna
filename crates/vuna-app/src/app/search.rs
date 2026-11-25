//! The search box in the title bar (`/`) and its results page.
//!
//! Typing shows the results page on Home at once (debounced in window.rs); ↑ ↓ pick a row and
//! Enter opens it in a tab, like a Home card. Esc empties the box and goes back to where the
//! search started: the video that was showing (playing again if it was) or the Home page.

use super::App;
use crate::SuggestItem;
use crate::codes::Section;
use crate::home::{Page, VideoEntry};
use crate::sync::MutexExt;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::path::{Path, PathBuf};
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
    /// The tags behind the suggestions on screen when the box holds `#…` (then there are no
    /// files), row by row.
    suggest_tags: Arc<Mutex<Vec<String>>>,
    /// Every tag, read once when the box starts with `#` and kept while it does, so a keystroke
    /// after the `#` only filters it.
    tag_cache: Arc<Mutex<Option<Arc<Vec<vuna_library::TagOverview>>>>>,
}

/// The suggestions that a video opened from them plays through: the videos among them (a memo
/// or a tag can suggest photos and songs too).
fn suggested_videos(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths
        .iter()
        .filter(|p| crate::folder::is_video_file(p))
        .cloned()
        .collect()
}

/// Tags suggested under the box for `#…`.
const TAG_SUGGESTIONS: usize = 8;

/// The text after a leading `#` (or `＃`) in the box, if it starts with one: the box then
/// suggests tags. `Some("")` for a lone `#`.
fn typed_tag(query: &str) -> Option<String> {
    let rest = query.trim_start().strip_prefix(['#', '＃'])?;
    Some(rest.trim().to_owned())
}

/// The tags to suggest for `typed`: those whose name starts with it first, then those that hold
/// it, each most used first (all of them, most used first, for nothing typed).
/// The text is compared as tag names are ([`vuna_library::tag_key`]: widths, case and runs of
/// spaces folded).
fn tags_for(list: &[vuna_library::TagOverview], typed: &str) -> Vec<vuna_library::TagOverview> {
    let key = vuna_library::tag_key(typed).unwrap_or_default();
    let mut found: Vec<(bool, vuna_library::TagOverview)> = list
        .iter()
        .filter_map(|t| {
            let name = vuna_library::tag_key(&t.tag.name).unwrap_or_default();
            name.find(key.as_str()).map(|at| (at != 0, t.clone()))
        })
        .collect();
    // Stable: the library lists them most used first, then by name.
    found.sort_by_key(|(inside, _)| *inside);
    found
        .into_iter()
        .map(|(_, t)| t)
        .take(TAG_SUGGESTIONS)
        .collect()
}

/// The suggestion rows for tags.
fn tag_items(tags: &[vuna_library::TagOverview]) -> Vec<SuggestItem> {
    let n = |v: usize| i32::try_from(v).unwrap_or(i32::MAX);
    tags.iter()
        .map(|t| SuggestItem {
            title: format!("#{}", t.tag.name).into(),
            tag: true,
            videos: n(t.counts.video),
            photos: n(t.counts.image),
            songs: n(t.counts.audio),
            ..SuggestItem::default()
        })
        .collect()
}

/// The paths of the results to play through: the videos, in the order the page shows them.
pub(super) fn search_snapshot(entries: &[VideoEntry]) -> Vec<PathBuf> {
    entries
        .iter()
        .filter(|e| e.kind == crate::photo::EntryKind::Video)
        .map(|e| e.path.clone())
        .collect()
}

/// The playlist already named `name` (ignoring case and the spaces around it), if any.
fn playlist_named<'a>(
    lists: &'a [vuna_library::Playlist],
    name: &str,
) -> Option<&'a vuna_library::Playlist> {
    let key = name.trim().to_lowercase();
    lists.iter().find(|p| p.name.trim().to_lowercase() == key)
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
                kind: match e.kind {
                    crate::photo::EntryKind::Video => 0,
                    crate::photo::EntryKind::Photo => 1,
                    crate::photo::EntryKind::Audio => 2,
                },
                ..SuggestItem::default()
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
        if crate::app::chrome_fullscreen(&ui) {
            self.toggle_fullscreen();
        }
        ui.set_menu_open(false);
        ui.global::<crate::VideoView>().set_settings_open(false);
        if self.has_media() {
            // A video tab has no search box (D-061): go to the browse tab last in front (a
            // window without one gets a Home, D-088), and focus the box once the title bar
            // has grown its toolbar row back.
            self.go_home();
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

    /// The box got focus: index the sidebar folders now, so the first keystroke finds it ready,
    /// and bring the list of recent searches up to date (another window may have added to it).
    pub fn warm_search(&self) {
        crate::search::warm(self.saved_dirs());
        self.publish_search_history();
    }

    /// Hands the window the recent searches that the empty box offers.
    pub(super) fn publish_search_history(&self) {
        let rows: Vec<slint::SharedString> = self
            .prefs
            .borrow()
            .search_history
            .iter()
            .map(|q| q.as_str().into())
            .collect();
        self.ui()
            .set_search_history(ModelRc::new(VecModel::from(rows)));
    }

    /// `text` was searched for: it goes first in the recent searches.
    pub(super) fn remember_search(&self, text: &str) {
        let mut changed = false;
        crate::prefs::update(&self.prefs, |p| {
            changed = crate::search_history::remember(&mut p.search_history, text);
        });
        if changed {
            self.publish_search_history();
        }
    }

    /// The x beside one recent search: that one alone is forgotten.
    pub fn forget_search(&self, text: &str) {
        let mut changed = false;
        crate::prefs::update(&self.prefs, |p| {
            changed = crate::search_history::forget(&mut p.search_history, text);
        });
        if changed {
            self.publish_search_history();
        }
    }

    /// The recent searches are forgotten (with the watch history).
    pub(super) fn forget_searches(&self) {
        crate::prefs::update(&self.prefs, |p| p.search_history.clear());
        self.publish_search_history();
    }

    /// The text in the box changed (after the debounce). On the results page they follow the
    /// typing; otherwise the suggestions under the box do, and the page waits for Enter.
    pub fn search_edited(&mut self, text: &str) {
        if self.on_search_page() {
            self.search_typed(text);
        } else {
            self.search_suggest(text, false);
        }
    }

    /// Looks for the videos to suggest for `text` on a worker thread and shows them when they
    /// are in (only the latest request may). Thumbnails that aren't made yet follow one by one.
    /// `keep`: the popup is already open and its rows are being updated (a file came or went),
    /// so the row picked stays on the same video when it is still listed.
    pub(super) fn search_suggest(&mut self, text: &str, keep: bool) {
        let query = text.trim().to_owned();
        let generation = self.search.suggest_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let ui = self.ui();
        let tag = typed_tag(&query);
        ui.global::<crate::SuggestTags>().set_active(tag.is_some());
        let Some(lib) = self.library.clone().filter(|_| !query.is_empty()) else {
            self.search.suggest_paths.locked().clear();
            self.search.suggest_tags.locked().clear();
            *self.search.tag_cache.locked() = None;
            ui.set_suggest_ready(false);
            ui.set_suggest_empty(false);
            return;
        };
        if let Some(typed) = tag {
            self.suggest_tags(lib, query, typed, generation);
            return;
        }
        self.search.suggest_tags.locked().clear();
        *self.search.tag_cache.locked() = None;
        let roots = self.saved_dirs();
        let latest = self.search.suggest_gen.clone();
        let paths = self.search.suggest_paths.clone();
        let weak = self.ui.clone();
        crate::spawn::named("vuna-suggest", move || {
            let current = || latest.load(Ordering::Acquire) == generation;
            // Shows `entries`, if this is still the newest request. `first`: the popup opens
            // (or its rows are replaced) and nothing is picked; later calls only add thumbnails.
            let show = |entries: Vec<VideoEntry>, first: bool| {
                let (weak, paths, latest) = (weak.clone(), paths.clone(), latest.clone());
                let query = query.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if latest.load(Ordering::Acquire) != generation {
                        return;
                    }
                    let Some(ui) = weak.upgrade() else { return };
                    let was = usize::try_from(ui.get_suggest_selected())
                        .ok()
                        .and_then(|row| paths.locked().get(row).cloned());
                    *paths.locked() = entries.iter().map(|e| e.path.clone()).collect();
                    ui.set_suggestions(ModelRc::new(VecModel::from(suggest_items(&entries))));
                    if first {
                        let row = if keep {
                            was.and_then(|p| entries.iter().position(|e| e.path == p))
                        } else {
                            None
                        };
                        ui.set_suggest_selected(row.map_or(-1, |r| r as i32));
                        // Only for the text now in the box: a keystroke that has not been
                        // searched yet must not be told it matches nothing.
                        let typed = ui.get_search_text();
                        ui.set_suggest_empty(entries.is_empty() && typed.trim() == query);
                        ui.set_suggest_ready(true);
                    }
                });
            };
            if !current() {
                return;
            }
            let mut entries = crate::home::suggestions(&lib, &query, &roots, SUGGESTIONS, &current);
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

    /// `#…` in the box: the tags whose name holds what follows, read on a worker, as the
    /// suggestions (a lone `#` lists the most used).
    fn suggest_tags(
        &mut self,
        lib: Arc<vuna_library::Library>,
        query: String,
        typed: String,
        generation: u64,
    ) {
        let latest = self.search.suggest_gen.clone();
        let paths = self.search.suggest_paths.clone();
        let names = self.search.suggest_tags.clone();
        let cache = self.search.tag_cache.clone();
        let weak = self.ui.clone();
        crate::spawn::named("vuna-suggest-tags", move || {
            let cached = cache.locked().clone();
            let list = match cached {
                Some(list) => list,
                None => {
                    let list = Arc::new(lib.tag_overview().unwrap_or_default());
                    *cache.locked() = Some(list.clone());
                    list
                }
            };
            let tags = tags_for(&list, &typed);
            let _ = slint::invoke_from_event_loop(move || {
                if latest.load(Ordering::Acquire) != generation {
                    return;
                }
                let Some(ui) = weak.upgrade() else { return };
                paths.locked().clear();
                *names.locked() = tags.iter().map(|t| t.tag.name.clone()).collect();
                ui.set_suggestions(ModelRc::new(VecModel::from(tag_items(&tags))));
                ui.set_suggest_selected(-1);
                let typed_now = ui.get_search_text();
                ui.set_suggest_empty(tags.is_empty() && typed_now.trim() == query);
                ui.set_suggest_ready(true);
            });
        });
    }

    /// Enter on a suggested video, or a click on it: it plays in a tab, like a Home card, and
    /// the search is over. A suggested tag opens its page.
    pub fn search_open_suggestion(&mut self, row: usize) {
        let tag = self.search.suggest_tags.locked().get(row).cloned();
        if let Some(name) = tag {
            let typed = self.ui().get_search_text();
            self.remember_search(&typed);
            self.leave_search();
            self.search.suggest_tags.locked().clear();
            *self.search.tag_cache.locked() = None;
            self.play_open_tag(&name);
            return;
        }
        let Some(path) = self.search.suggest_paths.locked().get(row).cloned() else {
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
        let typed = self.ui().get_search_text();
        self.remember_search(&typed);
        let suggested = suggested_videos(&self.search.suggest_paths.locked());
        self.leave_search();
        // A video goes where a click on its card would: the suggestions are its list there too.
        if self.open_on_play_page(&path, suggested.clone(), typed.trim()) {
            return;
        }
        self.open_in_new_tab(&path);
        // A photo (the viewer) or a song (the music player), found by its memo or a tag, has no
        // tab whose list the suggestions could be.
        if !crate::folder::is_video_file(&path) {
            return;
        }
        // The suggestions are what the user was looking at: next and the panel go through them.
        self.attach_list(
            self.active,
            crate::tab::ListSource::Search,
            typed.trim(),
            suggested,
            &path,
        );
    }

    /// The magnifier, or the last suggestion: the results page for `text`.
    pub fn search_show(&mut self, text: &str) {
        self.remember_search(text);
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
        self.remember_search(text);
        if !self.on_search_page() {
            self.search_show(text);
            return;
        }
        self.search_typed(text);
        if !self.on_search_page() || matches!(&self.page, Page::Search(q, _) if q.is_empty()) {
            return;
        }
        // The row was picked on the results of an earlier text: those aren't what will open.
        let current = self.with_home(|h| h.page == self.page);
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
        let Some(count) =
            self.with_home(|home| (home.page == self.page).then_some(home.page_videos.len()))
        else {
            return;
        };
        self.search.open_when_ready = None;
        if count > 0 {
            self.open_card(Section::PageGrid, row.min(count - 1));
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

    /// A video was opened from the results page into tab `index`: the page's videos, in the
    /// order shown, become that tab's list (a snapshot: later searches leave it alone), so
    /// Shift+N / Shift+P, autoplay and the side panel follow the results from the clicked
    /// video on. Does nothing on another page or when the tab did not open `path`.
    pub(super) fn attach_search(&mut self, index: usize, path: &Path) {
        // The results page, or a folder page that lists the folders below too (D-132): the
        // list is what the page shows, so next and previous walk the whole tree in its order.
        let (name, source) = match self.page.clone() {
            Page::Search(query, _) => (query, crate::tab::ListSource::Search),
            Page::MixDetail(key) => {
                let label = self.with_home(|h| {
                    h.mixes
                        .iter()
                        .find(|m| m.key == key)
                        .map(|m| m.label.clone())
                });
                (label.unwrap_or(key), crate::tab::ListSource::Mix)
            }
            Page::Folder(dir) if self.flat_listing() => (
                crate::folder::file_name(&dir),
                crate::tab::ListSource::Subfolders,
            ),
            // A plain folder is the video's own folder, which the panel lists anyway.
            Page::History | Page::Favorites | Page::FavoriteVideos | Page::FavoriteScenes => {
                (self.page_list_name(), crate::tab::ListSource::Page)
            }
            _ => return,
        };
        if let Page::Search(query, _) = &self.page {
            self.remember_search(query);
        }
        let paths = self.with_home(|h| search_snapshot(&h.page_videos));
        self.attach_list(index, source, &name, paths, path);
    }

    /// "Save as playlist" on the results page: a playlist named after the search holds every
    /// video the search finds (the page lists only the first rows), under the filter now set.
    /// Saving the same search again adds to that playlist what it lacks. Photos stay out
    /// (playlists list videos), as the note says.
    pub fn save_search_as_playlist(&mut self) {
        let Page::Search(query, filter) = &self.page else {
            return;
        };
        let name = query.trim().to_owned();
        if name.is_empty() {
            return;
        }
        self.save_search_in_background(name, query.clone(), filter.clone());
    }

    /// The videos a search found go into its playlist, which is made if there is none by that
    /// name yet.
    pub(super) fn save_found_videos(&mut self, name: &str, videos: Vec<PathBuf>) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let lists = lib.playlists().unwrap_or_default();
        let (id, name) = match playlist_named(&lists, name) {
            Some(p) => (p.id, p.name.clone()),
            None => match lib.create_playlist(name) {
                Ok(id) => (id, name.to_owned()),
                Err(e) => {
                    tracing::warn!("save search as playlist: {e}");
                    return;
                }
            },
        };
        self.add_videos_to_playlist(id, name, videos, 0);
    }

    /// The results page is showing.
    pub fn on_search_page(&self) -> bool {
        self.showing_home && matches!(self.page, Page::Search(..))
    }

    /// Another page was opened: the search is over.
    pub(super) fn leave_search(&mut self) {
        // Suggestions still being looked up are dropped, and the popup closes.
        self.search.suggest_gen.fetch_add(1, Ordering::AcqRel);
        self.search.suggest_paths.locked().clear();
        self.search.suggest_tags.locked().clear();
        *self.search.tag_cache.locked() = None;
        self.search.back = None;
        self.search.open_when_ready = None;
        if let Some(ui) = self.ui.upgrade() {
            ui.set_search_text("".into());
            ui.set_search_selected(0);
            ui.set_suggest_ready(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo::EntryKind;

    #[test]
    fn a_video_opened_from_the_suggestions_plays_through_the_videos_only() {
        let paths: Vec<PathBuf> = ["/v/a.mp4", "/p/b.jpg", "/m/c.mp3", "/v/d.mkv"]
            .iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(
            suggested_videos(&paths),
            [PathBuf::from("/v/a.mp4"), PathBuf::from("/v/d.mkv")]
        );
    }

    #[test]
    fn a_hash_in_the_box_suggests_tags_that_start_with_the_text_first() {
        use vuna_library::{Tag, TagKindCounts, TagOverview};
        let tag = |id: i64, name: &str, count: usize| TagOverview {
            tag: Tag {
                id,
                name: name.into(),
                count,
                created_at: 0,
            },
            counts: TagKindCounts {
                video: count,
                image: 1,
                audio: 0,
            },
            last_tagged: 0,
        };
        // As the library lists them: most used first.
        let list = vec![
            tag(1, "Summer trip", 9),
            tag(2, "travel", 5),
            tag(3, "Trip", 2),
        ];
        assert_eq!(typed_tag("#tr").as_deref(), Some("tr"));
        assert_eq!(typed_tag(" ＃ ").as_deref(), Some(""));
        assert_eq!(typed_tag("travel"), None);
        let names =
            |l: Vec<TagOverview>| -> Vec<String> { l.into_iter().map(|t| t.tag.name).collect() };
        assert_eq!(
            names(tags_for(&list, "TR")),
            ["travel", "Trip", "Summer trip"]
        );
        assert_eq!(
            names(tags_for(&list, "")),
            ["Summer trip", "travel", "Trip"]
        );
        assert!(tags_for(&list, "zz").is_empty());
        // Spaces typed as tag names fold them.
        let spaced = vec![tag(4, "summer trip", 1)];
        assert_eq!(
            names(tags_for(&spaced, "summer  ＴＲＩＰ")),
            ["summer trip"]
        );
        let items = tag_items(&tags_for(&list, "trav"));
        assert_eq!(items[0].title, "#travel");
        assert!(items[0].tag);
        assert_eq!(
            (items[0].videos, items[0].photos, items[0].songs),
            (5, 1, 0)
        );
    }

    fn entry(path: &str, kind: EntryKind) -> VideoEntry {
        VideoEntry {
            kind,
            ..VideoEntry::bare(Path::new(path))
        }
    }

    #[test]
    fn a_saved_search_finds_its_playlist_again_whatever_the_case() {
        let list = |id, name: &str| vuna_library::Playlist {
            id,
            name: name.to_owned(),
            count: 0,
            cover: None,
            updated_at: 0,
        };
        let lists = [list(1, "Trip"), list(2, "Cats")];
        assert_eq!(playlist_named(&lists, " cats ").map(|p| p.id), Some(2));
        assert_eq!(playlist_named(&lists, "TRIP").map(|p| p.id), Some(1));
        assert!(playlist_named(&lists, "dogs").is_none());
        assert!(playlist_named(&[], "cats").is_none());
    }

    #[test]
    fn the_snapshot_keeps_the_displayed_order_and_leaves_photos_out() {
        let shown = [
            entry("/v/c.mp4", EntryKind::Video),
            entry("/v/p.jpg", EntryKind::Photo),
            entry("/v/a.mp4", EntryKind::Video),
            entry("/v/b.mp4", EntryKind::Video),
        ];
        let paths = search_snapshot(&shown);
        assert_eq!(
            paths,
            ["/v/c.mp4", "/v/a.mp4", "/v/b.mp4"].map(PathBuf::from)
        );
        // Next and previous from the middle one follow that order, and stop at the ends.
        let ctx =
            crate::tab::PlaylistContext::of_snapshot(crate::tab::ListSource::Search, "clip", paths);
        assert_eq!(ctx.name, "clip");
        assert_eq!(ctx.source, crate::tab::ListSource::Search);
        let step = |from: &str, by: isize| {
            crate::folder::step_in(&ctx.paths, Path::new(from), by, |_| false)
        };
        assert_eq!(step("/v/a.mp4", 1), Some(PathBuf::from("/v/b.mp4")));
        assert_eq!(step("/v/a.mp4", -1), Some(PathBuf::from("/v/c.mp4")));
        assert_eq!(step("/v/b.mp4", 1), None);
        assert_eq!(step("/v/c.mp4", -1), None);
    }

    /// A folder page that includes its subfolders hands over the whole tree in its own order:
    /// next and previous cross from one subfolder into the next, and photos stay out.
    #[test]
    fn a_flat_folder_listing_is_the_context_across_subfolders() {
        let shown = [
            entry("/m/a.mp4", EntryKind::Video),
            entry("/m/p.jpg", EntryKind::Photo),
            entry("/m/2020/jan/b.mp4", EntryKind::Video),
            entry("/m/2021/c.mp4", EntryKind::Video),
        ];
        let ctx = crate::tab::PlaylistContext::of_snapshot(
            crate::tab::ListSource::Subfolders,
            "m",
            search_snapshot(&shown),
        );
        assert_eq!(ctx.name, "m");
        let step = |from: &str, by: isize| {
            crate::folder::step_in(&ctx.paths, Path::new(from), by, |_| false)
        };
        assert_eq!(
            step("/m/a.mp4", 1),
            Some(PathBuf::from("/m/2020/jan/b.mp4"))
        );
        assert_eq!(
            step("/m/2020/jan/b.mp4", 1),
            Some(PathBuf::from("/m/2021/c.mp4"))
        );
        assert_eq!(step("/m/2021/c.mp4", 1), None);
        assert_eq!(
            step("/m/2021/c.mp4", -1),
            Some(PathBuf::from("/m/2020/jan/b.mp4"))
        );
    }
}
