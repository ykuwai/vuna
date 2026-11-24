//! Browse tabs (D-056) and the tab strip as a whole: opening, reusing, switching, closing.
//!
//! A browse tab shows a page of the Home view. The page in front lives in `App::page` (many
//! parts of the app read it); each browse tab keeps a history of pages with their scroll
//! positions, and the page of the tab in front is copied into `App::page` when the tab comes to
//! the front or navigates.

use super::{App, RETIRE_AFTER};
use crate::Strings;
use crate::browse::{self, BrowseTab, TabRef};
use crate::home::Page;
use crate::sync::MutexExt;
use slint::ComponentHandle;
use std::time::{Duration, Instant};
use vuna_core::{BrowseKind, PlayerCommand, TabId};

/// A tab as the strip and the palette list it.
pub struct StripEntry {
    pub id: TabId,
    pub title: String,
    pub path: Option<std::path::PathBuf>,
    pub active: bool,
    /// The page a browse tab shows; `None` for a video tab.
    pub page: Option<BrowseKind>,
    pub closable: bool,
    /// A video tab that is playing sound right now (the speaker mark of the tab).
    pub playing: bool,
    pub muted: bool,
    /// A tab of photos (`page` is `None` too).
    pub photo: bool,
}

/// What a browse tab is called: the video over its page while it has one (the tab is, for as
/// long, that video's), else the page's own name.
pub(crate) fn tab_title(page: String, layer: Option<String>) -> String {
    layer.filter(|l| !l.is_empty()).unwrap_or(page)
}

impl App {
    /// Whether the tabs stand in a column down the left edge (D-092).
    pub fn tabs_left(&self) -> bool {
        self.prefs.borrow().tabs_left
    }

    /// Settings, the palette and the tab bar's menu: the tabs along the top or down the left
    /// edge, in every window (a setting of the app, D-062).
    pub fn set_tabs_left(&mut self, left: bool) {
        if self.tabs_left() == left {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.tabs_left = left);
        crate::windows::each_ui(|ui| ui.set_tabs_left(left));
    }

    /// The column's toggle: the full column or the rail of icons, in every window.
    pub fn toggle_tab_column(&mut self) {
        let collapsed = !self.prefs.borrow().tab_column_collapsed;
        crate::prefs::update(&self.prefs, |p| p.tab_column_collapsed = collapsed);
        crate::windows::each_ui(|ui| ui.set_tab_col_collapsed(collapsed));
    }

    /// Goes to `page` in the browse tab in front (or the one seen last while a video shows), as
    /// a new entry of its history, showing the kinds `kinds` (D-111). The caller brings the tab
    /// forward.
    pub(super) fn navigate_front_with(&mut self, page: Page, kinds: crate::folder::MediaKinds) {
        self.ensure_browse_tab();
        self.save_browse_scroll();
        self.browse[self.active_browse].navigate_with(page, kinds);
        self.adopt_front_page();
    }

    /// A window opened for a video has no browse tab (D-088). One asked to show a page gets a
    /// Home to show it in, at the right end of the strip and not brought to the front yet.
    pub(super) fn ensure_browse_tab(&mut self) {
        if self.browse.is_empty() {
            let mut tab = BrowseTab::new(self.ids.next(), Page::Home);
            tab.seq = self.next_strip_seq();
            self.browse.push(tab);
            self.active_browse = 0;
        }
    }

    /// Changes the page showing without making history (the playlist it showed is gone).
    pub(super) fn replace_page(&mut self, page: Page) {
        self.ensure_browse_tab();
        self.browse[self.active_browse].replace(page.clone());
        self.page = page;
    }

    /// `App::page`, the search box and the scroll to give follow the browse tab's page.
    pub(super) fn adopt_front_page(&mut self) {
        let Some(tab) = self.browse.get(self.active_browse) else {
            return;
        };
        let (page, scroll) = (tab.page().clone(), tab.scroll());
        // A folder shows what the user last chose for it, also when it is found again by going
        // back or by switching tabs: the choice may have been changed in another tab.
        let kinds = self.kinds_for_new_page(&page);
        if matches!(page, Page::Folder(_)) {
            self.browse[self.active_browse].set_kinds(kinds);
        }
        self.stop_preview();
        self.preview_left_at.clear();
        let ui = self.ui();
        match &page {
            // The box shows what the results are for (not touched while typing: it holds the
            // text as typed, the query is trimmed).
            Page::Search(q, _) => {
                if ui.get_search_text().trim() != q.as_str() {
                    ui.set_search_text(q.as_str().into());
                }
            }
            _ => self.leave_search(),
        }
        if page != self.page {
            self.mix_rotation.entered(&page);
        }
        self.page = page;
        self.view.pending_scroll.set(Some(scroll));
    }

    /// Alt+Left / Alt+Right on a browse tab: the page before or after in its history. Returns
    /// false when a video tab is in front (the keys keep their meaning there).
    pub fn history_step(&mut self, forward: bool) -> bool {
        if !self.showing_home {
            return false;
        }
        self.save_browse_scroll();
        let tab = &mut self.browse[self.active_browse];
        let moved = if forward {
            tab.go_forward()
        } else {
            tab.go_back()
        };
        if moved {
            self.history_moved();
        }
        true
    }

    /// The entry in front of the browse tab changed by a step or a jump: the page follows it
    /// unless it is the same page (a layer came or went), and a layer opens or closes.
    pub(super) fn history_moved(&mut self) {
        let same_page = self
            .browse
            .get(self.active_browse)
            .is_some_and(|t| *t.page() == self.page);
        // A layer coming or going leaves the page as it is: reading it again would reorder the
        // cards (a video just watched moves to the front, the suggestions are drawn anew) in
        // front of the user, who asked only for the page back.
        if !same_page {
            self.adopt_front_page();
        }
        self.sync_video_layer();
        if !same_page {
            self.refresh_history();
        }
        self.sync();
    }

    /// The pages the list under Back (or Forward) offers: the history index to jump to and the
    /// title the page has as a tab, the nearest first.
    pub fn history_trail(&self, forward: bool) -> Vec<(usize, String)> {
        if !self.showing_home {
            return Vec::new();
        }
        let Some(tab) = self.browse.get(self.active_browse) else {
            return Vec::new();
        };
        tab.trail(forward)
            .into_iter()
            .filter_map(|i| {
                let page = tab.page_at(i)?;
                // A layer is listed by the file it shows.
                if let Some(layer) = tab.layer_at(i) {
                    return Some((i, crate::folder::file_name(layer.path())));
                }
                let title = self.browse_title(page, tab.kinds());
                // A search names what it was for, so it is told from a page of that name.
                Some(match page {
                    Page::Search(q, _) if !q.is_empty() => {
                        let word: String = self.ui().global::<Strings>().get_tab_search().into();
                        (i, format!("{word} {title}"))
                    }
                    _ => (i, title),
                })
            })
            .collect()
    }

    /// Jumps to the page at `index` of the browse tab's history (a row of that list).
    pub fn history_jump(&mut self, index: usize) {
        if !self.showing_home {
            return;
        }
        self.save_browse_scroll();
        if self.browse[self.active_browse].go_to(index) {
            self.history_moved();
        }
    }

    /// Whether the browse tab in front has a page to go back or forward to.
    pub fn can_step_history(&self, forward: bool) -> bool {
        self.showing_home
            && self.browse.get(self.active_browse).is_some_and(|t| {
                if forward {
                    t.can_go_forward()
                } else {
                    t.can_go_back()
                }
            })
    }

    /// Remembers where the page in front is scrolled to (its start view is destroyed while a
    /// video shows, so this runs before leaving it).
    pub(super) fn save_browse_scroll(&mut self) {
        if !self.showing_home {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let y = ui.get_home_scroll();
        if let Some(tab) = self.browse.get_mut(self.active_browse) {
            tab.set_scroll(y);
        }
    }

    /// Shows browse tab `index`, leaving whatever is in front (a video plays on, unseen).
    pub fn enter_browse(&mut self, index: usize) {
        if index >= self.browse.len() {
            return;
        }
        if self.showing_home {
            self.save_browse_scroll();
        } else {
            // The card of the video that was playing gets marked on the page it came from.
            let playing = self.tabs.get(self.active).and_then(|t| t.path.clone());
            crate::view::return_focus::remember(self, playing);
            self.save_position(true);
        }
        self.show_browse(index);
    }

    /// The part of `enter_browse` after the old tab is put away.
    pub(super) fn show_browse(&mut self, index: usize) {
        let switching = !self.showing_home || index != self.active_browse;
        self.clear_skip_cue();
        self.active_browse = index;
        self.showing_home = true;
        self.shown_clock += 1;
        self.browse[index].last_shown = self.shown_clock;
        if switching {
            self.adopt_front_page();
        }
        let ui = self.ui();
        if crate::app::chrome_fullscreen(&ui) {
            self.toggle_fullscreen();
        }
        ui.set_panel_open(false);
        ui.global::<crate::VideoView>().set_settings_open(false);
        self.refresh_history();
        self.sync();
    }

    /// Opens a new browse tab on `page`, at the right end of the strip. `show`: bring it to the
    /// front (the "+" button); otherwise it opens in the background, like a link opened with
    /// a middle click.
    pub(super) fn open_browse_tab(&mut self, page: Page, show: bool) {
        let kinds = self.kinds_for_new_page(&page);
        self.open_browse_tab_with(page, kinds, show);
    }

    /// `open_browse_tab` for a page that shows the kinds `kinds` (D-111).
    pub(super) fn open_browse_tab_with(
        &mut self,
        page: Page,
        kinds: crate::folder::MediaKinds,
        show: bool,
    ) {
        let id = self.ids.next();
        let mut tab = BrowseTab::new(id, page);
        tab.set_kinds(kinds);
        tab.seq = self.next_strip_seq();
        self.browse.push(tab);
        if show {
            self.enter_browse(self.browse.len() - 1);
        } else {
            self.sync();
        }
    }

    /// The quiet note over the page after something opened in the background.
    pub(super) fn note_opened_in_new_tab(&self) {
        let text = self.ui().global::<Strings>().get_opened_in_new_tab();
        self.note(text);
    }

    /// The number that puts a tab at the right end of the strip.
    pub(super) fn next_strip_seq(&mut self) -> u64 {
        let seq = self.strip_seq;
        self.strip_seq += 1;
        seq
    }

    /// The leftmost browse tab (Alt+Home). A window without one gets a Home (D-088).
    pub fn activate_home_tab(&mut self) {
        if self.browse.is_empty() {
            self.new_browse_tab();
        } else {
            self.enter_browse(self.leftmost_browse());
        }
    }

    /// The browse tab that comes first in the strip.
    fn leftmost_browse(&self) -> usize {
        (0..self.browse.len())
            .min_by_key(|&i| (self.browse[i].seq, i))
            .unwrap_or(0)
    }

    /// The "+" button and Ctrl+T: always a new browse tab showing Home, at the right end of the
    /// strip, even when another untouched Home exists (D-058). It does not open the file
    /// dialog; the search box is focused so typing can start right away.
    pub fn new_browse_tab(&mut self) {
        self.save_browse_scroll();
        self.mix_rotation.entered(&Page::Home);
        self.open_browse_tab(Page::Home, true);
    }

    /// Ctrl+click and middle click on a sidebar item or folder card, and "open in new tab" of
    /// the menus: a new browse tab opens in the background and the front tab stays (D-058). A
    /// browse tab that already shows the location is switched to instead of opening a second.
    pub fn show_page_in_new_tab(&mut self, page: Page) {
        let kinds = self.kinds_for_new_page(&page);
        self.show_page_in_new_tab_with(page, kinds);
    }

    /// `show_page_in_new_tab` for a page that shows the kinds `kinds` (D-111).
    pub fn show_page_in_new_tab_with(&mut self, page: Page, kinds: crate::folder::MediaKinds) {
        self.save_browse_scroll();
        match browse::find_same_location(&self.browse, &page, kinds) {
            Some(i) => self.enter_browse(i),
            None => {
                self.open_browse_tab_with(page, kinds, false);
                self.note_opened_in_new_tab();
            }
        }
    }

    /// The `open-in-new-tab` callback of the window (see app.slint for the kinds).
    pub fn open_place_in_new_tab(&mut self, kind: i32, index: usize) {
        if kind == 0 {
            // A sidebar page; the photos entry opens the Library in the photos scope.
            let nav = index as i32;
            self.show_page_in_new_tab_with(Page::from_nav(nav), Page::kinds_of_nav(nav));
            return;
        }
        let page = match kind {
            1 => self.playlist_at(index).map(Page::Playlist),
            2 => self
                .view
                .tree_rows
                .borrow()
                .get(index)
                .cloned()
                .map(Page::Folder),
            3 => self
                .view
                .tile_paths
                .borrow()
                .get(index)
                .cloned()
                .map(Page::Folder),
            4 => self.device_at(index).map(|v| Page::Folder(v.mount_path)),
            _ => None,
        };
        if let Some(page) = page {
            self.show_page_in_new_tab(page);
        }
    }

    /// Closes browse tab `index`. If it was in front, the tab that was in front before it comes
    /// back. The last tab of a window closes the window (D-088).
    pub fn close_browse_at(&mut self, index: usize) {
        if index >= self.browse.len() {
            return;
        }
        if browse::closing_empties_window(&self.browse, &self.video_shown(), TabRef::Browse(index))
        {
            self.close_this_window();
            return;
        }
        let in_front = self.showing_home && index == self.active_browse;
        let target = in_front
            .then(|| self.previous_tab_id(TabRef::Browse(index)))
            .flatten();
        let hidden_front = !self.showing_home && index == self.active_browse;
        self.browse.remove(index);
        if index < self.active_browse {
            self.active_browse -= 1;
        } else if index == self.active_browse {
            // The one in front (or the last one that was) is gone: the one seen last takes
            // its place, and `page` follows.
            let latest = (0..self.browse.len())
                .max_by_key(|&i| (self.browse[i].last_shown, usize::MAX - i))
                .unwrap_or(0);
            self.active_browse = latest;
            // No browse tab left (a video is the rest of the window): `page` keeps what it
            // was, nothing shows it.
            if let Some(tab) = self.browse.get(latest) {
                self.page = tab.page().clone();
            }
            if hidden_front {
                self.refresh_history();
                self.sync();
                return;
            }
        }
        if !in_front {
            self.sync();
            return;
        }
        match target.and_then(|id| self.tab_ref_by_id(id)) {
            Some(TabRef::Video(i)) => {
                self.showing_home = false;
                self.active = i;
                self.after_tab_switch();
            }
            Some(TabRef::Browse(i)) => self.show_browse(i),
            None => self.show_browse(0),
        }
    }

    /// The video tabs holding a video as `(index, last shown)`, for choosing the tab that comes
    /// back and for telling whether a window has any tab left.
    pub(super) fn video_shown(&self) -> Vec<(usize, u64)> {
        (0..self.tabs.len())
            .filter(|&i| self.tabs[i].loaded)
            .map(|i| (i, self.tabs[i].last_shown))
            .collect()
    }

    /// The tab in front before `closing` was, by id (indexes move when tabs close).
    pub(super) fn previous_tab_id(&self, closing: TabRef) -> Option<TabId> {
        browse::previous_tab(&self.browse, &self.video_shown(), closing).map(|r| match r {
            TabRef::Browse(i) => self.browse[i].id,
            TabRef::Video(i) => self.tabs[i].id,
        })
    }

    /// Where the tab with this id is now.
    pub(super) fn tab_ref_by_id(&self, id: TabId) -> Option<TabRef> {
        if let Some(i) = self.browse.iter().position(|t| t.id == id) {
            return Some(TabRef::Browse(i));
        }
        self.open_tab_by_id(id).map(TabRef::Video)
    }

    /// The tab in front.
    fn front_tab(&self) -> TabRef {
        if self.showing_home {
            TabRef::Browse(self.active_browse)
        } else {
            TabRef::Video(self.active)
        }
    }

    /// Every tab in strip order: the order they were created in (D-058).
    pub fn strip_order(&self) -> Vec<TabRef> {
        let browse: Vec<(usize, u64)> = self.browse.iter().map(|t| t.seq).enumerate().collect();
        let videos: Vec<(usize, u64)> = self
            .open_tab_indices()
            .into_iter()
            .map(|i| (i, self.tabs[i].seq))
            .collect();
        browse::strip_order(&browse, &videos)
    }

    pub fn activate_ref(&mut self, tab: TabRef) {
        match tab {
            TabRef::Browse(i) => self.enter_browse(i),
            TabRef::Video(i) => self.activate_tab(i),
        }
    }

    /// A click on a tab in the strip (they are named by id).
    pub fn activate_by_id(&mut self, id: TabId) {
        if let Some(tab) = self.tab_ref_by_id(id) {
            self.activate_ref(tab);
        }
    }

    /// The close button, middle click or menu of a tab in the strip.
    pub fn close_by_id(&mut self, id: TabId) {
        match self.tab_ref_by_id(id) {
            Some(TabRef::Browse(i)) => self.close_browse_at(i),
            Some(TabRef::Video(i)) => self.close_tab_at(i),
            None => {}
        }
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab / Ctrl+PageDown / Ctrl+PageUp over every tab.
    pub fn cycle_tab(&mut self, step: isize) {
        let order = self.strip_order();
        if let Some(next) = browse::cycle(&order, Some(self.front_tab()), step) {
            self.activate_ref(next);
        }
    }

    /// Ctrl+1 to 9: the n-th tab of the strip (`None` = the last, Ctrl+9).
    pub fn activate_nth(&mut self, n: Option<usize>) {
        let order = self.strip_order();
        let pick = match n {
            Some(n) => order.get(n),
            None => order.last(),
        };
        if let Some(&tab) = pick {
            self.activate_ref(tab);
        }
    }

    /// Title of a browse tab showing `page` with the kinds `kinds`: the Library page in the photos
    /// scope is called Photos (D-111).
    pub(super) fn browse_title(&self, page: &Page, kinds: crate::folder::MediaKinds) -> String {
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        match page {
            Page::Home => strings.get_tab_home().into(),
            Page::Library if kinds == crate::folder::MediaKinds::IMAGE => {
                strings.get_tab_photos().into()
            }
            Page::Library => strings.get_tab_library().into(),
            Page::History => strings.get_tab_history().into(),
            Page::Duplicates => strings.get_tab_duplicates().into(),
            Page::Mixes => strings.get_tab_mixes().into(),
            Page::VideoEdits => strings.get_tab_video_edits().into(),
            Page::Music => strings.get_tab_music().into(),
            Page::MusicAlbum { title, .. } => title.clone(),
            Page::MusicArtist(name) if name.is_empty() => strings.get_tab_music().into(),
            Page::MusicArtist(name) => name.clone(),
            Page::Favorites => strings.get_tab_favorites().into(),
            Page::Tag(name) => format!("#{name}"),
            Page::Tags => strings.get_tab_tags().into(),
            Page::FavoriteVideos => strings.get_tab_favorite_videos().into(),
            Page::FavoriteScenes => strings.get_tab_favorite_scenes().into(),
            Page::Folder(dir) => {
                let unnamed = strings.get_unnamed_drive();
                let name = crate::view::devices::mount_label(dir, &unnamed)
                    .unwrap_or_else(|| crate::folder::file_name(dir));
                if name.is_empty() {
                    dir.display().to_string()
                } else {
                    name
                }
            }
            Page::Playlist(id) => self
                .home
                .locked()
                .playlists
                .iter()
                .find(|p| p.id == *id)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| strings.get_tab_playlist().into()),
            Page::MixDetail(key) => self
                .home
                .locked()
                .mixes
                .iter()
                .find(|m| m.key == *key)
                .map(|m| m.label.clone())
                .unwrap_or_else(|| key.clone()),
            Page::Search(q, _) if q.is_empty() => strings.get_tab_search().into(),
            Page::Search(q, _) => q.clone(),
        }
    }

    /// The name of the video a browse tab shows as a layer over its page (D-201): the one
    /// playing in the overlay while it is the layer's, else the layer's file. `None` when the
    /// entry in front has no layer.
    pub(super) fn layer_label(&self, tab: &BrowseTab) -> Option<String> {
        let layer = tab.layer()?;
        let playing = self
            .overlay_video_title()
            .filter(|_| self.overlay_video_path().as_deref() == Some(layer.path()))
            .filter(|_| {
                self.photo_overlay
                    .as_ref()
                    .is_some_and(|o| o.host.0 == tab.id)
            });
        Some(playing.unwrap_or_else(|| crate::folder::file_name(layer.path())))
    }

    /// The strip's tabs in order.
    pub fn strip_entries(&self) -> Vec<StripEntry> {
        self.strip_order()
            .into_iter()
            .map(|r| match r {
                TabRef::Browse(i) => {
                    let t = &self.browse[i];
                    let layer = self.layer_label(t);
                    StripEntry {
                        id: t.id,
                        title: tab_title(self.browse_title(t.page(), t.kinds()), layer.clone()),
                        path: t.layer().map(|l| l.path().to_path_buf()),
                        active: self.showing_home && i == self.active_browse,
                        page: layer.is_none().then(|| t.page().browse_kind()),
                        closable: true,
                        playing: false,
                        muted: false,
                        photo: false,
                    }
                }
                TabRef::Video(i) => {
                    let t = &self.tabs[i];
                    StripEntry {
                        id: t.id,
                        title: t.label(),
                        path: t.path.clone(),
                        active: i == self.active && !self.showing_home,
                        page: None,
                        closable: true,
                        playing: t.is_playing(),
                        muted: t.state.muted,
                        photo: t.is_photo(),
                    }
                }
            })
            .collect()
    }

    /// Closes the tab in front (Ctrl+W). The last tab of a window closes the window (D-088).
    pub fn close_front_tab(&mut self) {
        match self.front_tab() {
            TabRef::Browse(i) => self.close_browse_at(i),
            TabRef::Video(i) => self.close_tab_at(i),
        }
    }

    /// Where each browse tab is, for the MCP status: `(id, active, kind, location)`.
    pub fn browse_locations(&self) -> Vec<(TabId, bool, BrowseKind, String)> {
        self.browse
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let location = match t.page() {
                    Page::Folder(d) => d.display().to_string(),
                    Page::Playlist(id) => id.to_string(),
                    Page::MixDetail(key) => key.clone(),
                    Page::Search(q, _) => q.clone(),
                    Page::MusicAlbum { title, .. } => title.clone(),
                    Page::MusicArtist(name) | Page::Tag(name) => name.clone(),
                    Page::Music
                    | Page::Tags
                    | Page::Home
                    | Page::Library
                    | Page::History
                    | Page::Duplicates
                    | Page::Mixes
                    | Page::VideoEdits
                    | Page::Favorites
                    | Page::FavoriteVideos
                    | Page::FavoriteScenes => String::new(),
                };
                (
                    t.id,
                    self.showing_home && i == self.active_browse,
                    t.page().browse_kind(),
                    location,
                )
            })
            .collect()
    }

    /// Closes the tab that held a song's editor once the editor closes: the song's place is the
    /// music player, not a tab. Never the window's last tab (the window would close with it).
    pub(crate) fn close_edit_tab(&mut self, id: TabId) {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        if browse::closing_empties_window(&self.browse, &self.video_shown(), TabRef::Video(index)) {
            return;
        }
        self.close_tab_at(index);
    }

    pub fn close_tab_at(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        // Its video is being exported: closing would stop that, so the user is asked first.
        if self.video_edit_hold_close(crate::edit_host::Closing::Tab(self.tabs[index].id)) {
            return;
        }
        // The last tab of the window: the window closes (`close_window` saves the position and
        // stops the player), no empty tab is left behind.
        if browse::closing_empties_window(&self.browse, &self.video_shown(), TabRef::Video(index)) {
            self.close_this_window();
            return;
        }
        let was_active = index == self.active;
        let old_active = self.active;
        // The tab in front before this one comes back (by id: the indexes are about to move).
        let back = (was_active && !self.showing_home)
            .then(|| self.previous_tab_id(crate::browse::TabRef::Video(index)))
            .flatten();
        let closed_path = self.tabs[index].path.clone();
        self.page_origin.remove(&self.tabs[index].id);
        self.active = index;
        self.save_position(true);
        if let Some(path) = self.tabs[index].path.clone() {
            let position = self.tabs[index].state.position;
            self.closed_tabs.push((path, position));
            if self.closed_tabs.len() > 20 {
                self.closed_tabs.remove(0);
            }
        }
        if self.tabs.len() > 1 {
            let tab = self.tabs.remove(index);
            tab.apply(PlayerCommand::Stop);
            self.graveyard.push((Instant::now(), tab));
            // A frame after the animation, so that the tab is retired even when nothing moves.
            let ui = self.ui.clone();
            slint::Timer::single_shot(RETIRE_AFTER + Duration::from_millis(20), move || {
                if let Some(ui) = ui.upgrade() {
                    ui.window().request_redraw();
                }
            });
            self.active = if old_active > index {
                old_active - 1
            } else if was_active {
                index.min(self.tabs.len() - 1)
            } else {
                old_active
            };
            if was_active && !self.showing_home {
                match back.and_then(|id| self.tab_ref_by_id(id)) {
                    Some(crate::browse::TabRef::Browse(i)) => {
                        crate::view::return_focus::remember(self, closed_path);
                        self.show_browse(i);
                    }
                    Some(crate::browse::TabRef::Video(i)) => {
                        self.active = i;
                        self.after_tab_switch();
                    }
                    None => self.after_tab_switch(),
                }
            } else {
                self.sync();
            }
        } else {
            // The last video of a window that has browse tabs: keep an empty tab and go back to
            // them.
            self.tab_mut().reset_media();
            self.apply(PlayerCommand::Stop);
            crate::view::return_focus::remember(self, closed_path);
            self.go_home();
        }
    }

    /// Something starts playing that has the window's attention (a video on the play page, a
    /// song): the videos of the tabs, which play on unseen while pages are browsed (D-058),
    /// wait, so that one thing plays at a time.
    pub(super) fn pause_tab_videos(&mut self) {
        for t in &mut self.tabs {
            if t.is_photo() {
                continue;
            }
            if t.opening.is_some() {
                // Its file is still being looked at: it is handed to mpv paused.
                t.open_paused = true;
            } else if t.loaded && !t.state.paused {
                t.apply(PlayerCommand::Pause);
            }
        }
    }

    pub fn activate_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        if index == self.active && !self.showing_home {
            return;
        }
        if self.showing_home {
            self.save_browse_scroll();
        } else {
            // A tab going to the background keeps playing (D-058: the sound of a video goes on
            // while another tab is browsed), only its position is saved. Playing tabs are saved
            // again every few seconds by `save_position`, whichever tab is in front.
            self.save_position(true);
        }
        self.active = index;
        self.showing_home = false;
        self.after_tab_switch();
    }
}

#[cfg(test)]
mod tests {
    use super::tab_title;

    #[test]
    fn a_tab_with_a_video_layer_is_named_after_the_video() {
        assert_eq!(tab_title("Home".into(), None), "Home");
        assert_eq!(
            tab_title("Home".into(), Some("clip.mp4".into())),
            "clip.mp4"
        );
        // A layer with no name to give leaves the page's name.
        assert_eq!(tab_title("Home".into(), Some(String::new())), "Home");
    }
}
