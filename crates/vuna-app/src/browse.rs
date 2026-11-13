//! Browse tabs (D-056): tabs that show a page of the Home view (Home, Library, History,
//! Favorites, a folder, a playlist, search results). Each keeps its own history of pages with
//! a scroll position for each. The pure rules for them (history, which tab to reuse, which to
//! show after a close, the strip's order) live here so they can be tested without a window.

use crate::folder::MediaKinds;
use crate::home::Page;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use vuna_core::{BrowseKind, TabId};

/// Most pages a browse tab remembers for going back.
const HISTORY_LIMIT: usize = 100;

/// Most pages the list under Back or Forward shows.
const TRAIL_LIMIT: usize = 12;

/// One page in a browse tab's history, with where it was scrolled to.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub page: Page,
    /// Slint's `content-y` (zero or negative), saved when the page is left.
    pub scroll: f32,
    /// Which kinds of media the page shows (D-111). Changing it makes no history of its own,
    /// like the conditions of a search (D-059); going back finds each page as it was left.
    pub kinds: MediaKinds,
    /// What is shown over the page of this entry, if anything: a video opened as the next page
    /// of the tab. The page stays as it is under it, and going back closes the layer.
    pub layer: Option<Layer>,
}

/// A page laid over the page of a history entry. It is a page of its own as far as Back and
/// Forward go, but the page under it is not rebuilt when it comes and goes.
#[derive(Debug, Clone, PartialEq)]
pub enum Layer {
    /// The viewer over the page: `path` is the item showing now (it follows the viewer as the
    /// sequence moves on, so Forward opens what was last seen) and `list` the items it goes
    /// through.
    Viewer {
        path: PathBuf,
        list: Arc<Vec<PathBuf>>,
        /// What the list is called in the side panel (a row of Home, a page): empty for a
        /// folder, which is named for itself.
        name: String,
    },
    /// The play page of a song: the music player's song `path` (it follows the player as the
    /// songs go on, in place, so Back leaves the page and not each song).
    Song { path: PathBuf },
}

impl Layer {
    /// The file the layer shows, for the list under Back and for the window's title.
    pub fn path(&self) -> &Path {
        match self {
            Layer::Viewer { path, .. } | Layer::Song { path } => path,
        }
    }
}

impl Entry {
    fn new(page: Page, kinds: MediaKinds) -> Self {
        Entry {
            page,
            scroll: 0.0,
            kinds,
            layer: None,
        }
    }
}

/// One browse tab. Home is an ordinary one (D-088): it closes and moves like any other, and a
/// window may have none. Like a browser tab it keeps a history of pages, each with its own scroll position: going to a new page
/// starts at the top and drops the pages ahead; back and forward bring a page back where it
/// was left.
#[derive(Debug, Clone)]
pub struct BrowseTab {
    pub id: TabId,
    history: Vec<Entry>,
    /// The page showing, an index into `history`.
    at: usize,
    /// The app's tab-switch counter when the tab was last in front.
    pub last_shown: u64,
    /// Where the tab sits in the strip: the order tabs were created in, browse and video tabs
    /// alike (D-058). The Home a window starts with has 0.
    pub seq: u64,
}

impl BrowseTab {
    /// A folder was renamed: the pages of this tab's history that show it, or a folder below
    /// it, show it under its new name.
    pub fn folder_renamed(&mut self, old: &std::path::Path, new: &std::path::Path) {
        for entry in &mut self.history {
            if let Page::Folder(p) = &mut entry.page
                && let Ok(rest) = p.strip_prefix(old)
            {
                *p = new.join(rest);
            }
        }
    }

    /// A file was renamed (or moved) in vuna: the layers of this tab's history that show it, or go
    /// through it, name it under its new name (Back and Forward come to it as it is called now).
    pub fn file_renamed(&mut self, old: &Path, new: &Path) {
        for entry in &mut self.history {
            match entry.layer.as_mut() {
                Some(Layer::Viewer { path, list, .. }) => {
                    if path == old {
                        *path = new.to_path_buf();
                    }
                    if list.iter().any(|p| p == old) {
                        for p in Arc::make_mut(list).iter_mut().filter(|p| *p == old) {
                            *p = new.to_path_buf();
                        }
                    }
                }
                Some(Layer::Song { path }) if path == old => *path = new.to_path_buf(),
                _ => {}
            }
        }
    }

    /// A tag was renamed (or merged into another one): the pages of this tab's history that
    /// show it under its old name show it under `new`.
    pub fn tag_renamed(&mut self, old: &str, new: &str) {
        let old = vuna_library::tag_key(old);
        for entry in &mut self.history {
            if let Page::Tag(name) = &mut entry.page
                && vuna_library::tag_key(name) == old
            {
                *name = new.to_owned();
            }
        }
    }

    pub fn new(id: TabId, page: Page) -> Self {
        BrowseTab {
            id,
            history: vec![Entry::new(page, MediaKinds::VIDEO)],
            at: 0,
            last_shown: 0,
            seq: 0,
        }
    }

    pub fn page(&self) -> &Page {
        &self.history[self.at].page
    }

    pub fn scroll(&self) -> f32 {
        self.history[self.at].scroll
    }

    /// The kinds of media the page showing was asked to show. A folder page follows the one
    /// remembered chip instead (see `App::active_media_kinds`).
    pub fn kinds(&self) -> MediaKinds {
        self.history[self.at].kinds
    }

    /// The layer over the page showing, if the entry in front has one.
    pub fn layer(&self) -> Option<&Layer> {
        self.history[self.at].layer.as_ref()
    }

    /// The layer of the entry at `index` of the history.
    pub fn layer_at(&self, index: usize) -> Option<&Layer> {
        self.history.get(index).and_then(|e| e.layer.as_ref())
    }

    /// Opens `layer` over the page showing as a new entry of the history, the way a link makes
    /// a page: the entries ahead are dropped and Back comes to the page as it is. The page, its
    /// scroll and its kinds are the same, so nothing under the layer moves.
    pub fn push_layer(&mut self, layer: Layer) {
        let here = &self.history[self.at];
        let entry = Entry {
            page: here.page.clone(),
            scroll: here.scroll,
            kinds: here.kinds,
            layer: Some(layer),
        };
        self.history.truncate(self.at + 1);
        self.history.push(entry);
        if self.history.len() > HISTORY_LIMIT {
            self.history.remove(0);
        }
        self.at = self.history.len() - 1;
    }

    /// The viewer went on to `path` (the next or the previous item) of `list` (what it goes
    /// through now, with the queue and the order of the panel): the layer gets an entry of its
    /// own, like a link to the next page, so Back returns to the item before and only the first
    /// Back of the run reaches the page. When the history is full the item replaces the one
    /// shown instead, so the page the run began on is never pushed out. False when the entry has
    /// no layer or already shows `path`.
    pub fn advance_layer(&mut self, path: &Path, list: &Arc<Vec<PathBuf>>) -> bool {
        let name = match self.history[self.at].layer.as_ref() {
            Some(Layer::Viewer { path: p, name, .. }) if p != path => name.clone(),
            _ => return false,
        };
        let next = Layer::Viewer {
            path: path.to_path_buf(),
            list: list.clone(),
            name,
        };
        if self.history.len() >= HISTORY_LIMIT {
            self.history[self.at].layer = Some(next);
        } else {
            self.push_layer(next);
        }
        true
    }

    /// The music player went on to `path`: the song layer in front names it, in place (no entry of
    /// its own). False when the entry has no song layer or already names `path`.
    pub fn follow_song(&mut self, path: &Path) -> bool {
        match self.history[self.at].layer.as_mut() {
            Some(Layer::Song { path: p }) if p != path => {
                *p = path.to_path_buf();
                true
            }
            _ => false,
        }
    }

    /// The entry after the one showing becomes `layer` over the same page, and the ones after it
    /// go: Forward comes to that layer. (I on a play page: Forward is the item the mini player
    /// shows, however far autoplay went.)
    pub fn set_layer_ahead(&mut self, layer: Layer) {
        let here = &self.history[self.at];
        let entry = Entry {
            page: here.page.clone(),
            scroll: here.scroll,
            kinds: here.kinds,
            layer: Some(layer),
        };
        self.history.truncate(self.at + 1);
        self.history.push(entry);
        if self.history.len() > HISTORY_LIMIT {
            self.history.remove(0);
            self.at -= 1;
        }
    }

    /// The entry after the one showing has `layer` over the same page: Forward would show it.
    pub fn layer_ahead(&self) -> Option<&Layer> {
        let next = self.history.get(self.at + 1)?;
        (next.page == self.history[self.at].page)
            .then_some(next.layer.as_ref())
            .flatten()
    }

    /// Steps back out of the layers to the entry that shows the page alone (Esc, the close
    /// button): the viewer is closed, not moved to the item before. Returns whether it moved.
    pub fn go_back_to_page(&mut self) -> bool {
        let mut moved = false;
        while self.history[self.at].layer.is_some() && self.can_go_back() {
            self.at -= 1;
            moved = true;
        }
        moved
    }

    /// Changes the kinds the page showing shows. Not a new history entry.
    pub fn set_kinds(&mut self, kinds: MediaKinds) {
        self.history[self.at].kinds = kinds;
    }

    /// Remembers where the page showing is scrolled to.
    pub fn set_scroll(&mut self, y: f32) {
        self.history[self.at].scroll = y;
    }

    /// Goes to `page`, starting at its top. Returns false (and only sends the scroll back to
    /// the top) when it is the page already showing. Search results refine in place while
    /// typing, and leaving the results for the page they came from steps back.
    #[cfg(test)]
    pub fn navigate(&mut self, page: Page) -> bool {
        self.navigate_with(page, MediaKinds::VIDEO)
    }

    /// `navigate` to a page that starts with the kinds `kinds` (a folder with a remembered
    /// scope, the Library opened from the sidebar's photos entry). Arriving at the page already
    /// showing only takes on the kinds.
    pub fn navigate_with(&mut self, page: Page, kinds: MediaKinds) -> bool {
        // With a layer over it (a video opened as the next page of the tab) the page showing is
        // not what the user sees: going to it is a step out of the layer, as a new entry (Back
        // returns to the video). A search is typed into, not gone to: the same query again leaves
        // the layer alone.
        if *self.page() == page && (self.layer().is_none() || matches!(page, Page::Search(..))) {
            self.history[self.at].scroll = 0.0;
            self.history[self.at].kinds = kinds;
            return false;
        }
        // A search that refines in place or steps back does so for its own entry, not a layer's.
        let on_search = matches!(self.page(), Page::Search(..)) && self.layer().is_none();
        if on_search && matches!(page, Page::Search(..)) {
            let kinds = self.history[self.at].kinds;
            self.history[self.at] = Entry::new(page, kinds);
            return true;
        }
        if on_search && self.at > 0 && self.history[self.at - 1].page == page {
            self.at -= 1;
            self.history[self.at].kinds = kinds;
            return true;
        }
        self.history.truncate(self.at + 1);
        self.history.push(Entry::new(page, kinds));
        if self.history.len() > HISTORY_LIMIT {
            self.history.remove(0);
        }
        self.at = self.history.len() - 1;
        true
    }

    /// Changes the page showing without making history (the page it was is gone).
    pub fn replace(&mut self, page: Page) {
        self.history[self.at] = Entry::new(page, MediaKinds::VIDEO);
    }

    pub fn can_go_back(&self) -> bool {
        self.at > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.at + 1 < self.history.len()
    }

    pub fn go_back(&mut self) -> bool {
        self.can_go_back() && {
            self.at -= 1;
            true
        }
    }

    pub fn go_forward(&mut self) -> bool {
        self.can_go_forward() && {
            self.at += 1;
            true
        }
    }

    /// The pages the long press on Back or Forward lists: the ones before (nearest first) or
    /// after the page showing, as indices for `go_to`, at most `TRAIL_LIMIT`.
    pub fn trail(&self, forward: bool) -> Vec<usize> {
        if forward {
            (self.at + 1..self.history.len())
                .take(TRAIL_LIMIT)
                .collect()
        } else {
            (0..self.at).rev().take(TRAIL_LIMIT).collect()
        }
    }

    /// The page at `index` of the history.
    pub fn page_at(&self, index: usize) -> Option<&Page> {
        self.history.get(index).map(|e| &e.page)
    }

    /// Shows the page at `index` of the history. False when there is none or it is showing.
    pub fn go_to(&mut self, index: usize) -> bool {
        let moves = index < self.history.len() && index != self.at;
        if moves {
            self.at = index;
        }
        moves
    }
}

/// Identifies a tab in the strip by kind and index into its own list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabRef {
    Browse(usize),
    Video(usize),
}

/// A browse tab already showing `page`, so a request for a new tab can switch to it instead.
/// Search results never count: each search is its own thing. The Library page in the photos
/// scope is not the Library page in the videos scope; a folder is the same whatever it shows,
/// since its scope is remembered for the folder.
pub fn find_same_location(tabs: &[BrowseTab], page: &Page, kinds: MediaKinds) -> Option<usize> {
    if matches!(page, Page::Search(..)) {
        return None;
    }
    tabs.iter()
        .position(|t| t.page() == page && (*page != Page::Library || t.kinds() == kinds))
}

/// The tab that was in front most recently before `closing` (browse tabs, then the video tabs
/// as `(index, last_shown)` pairs). `None` when there is nothing else.
pub fn previous_tab(
    browse: &[BrowseTab],
    videos: &[(usize, u64)],
    closing: TabRef,
) -> Option<TabRef> {
    let browse = browse
        .iter()
        .enumerate()
        .map(|(i, t)| (TabRef::Browse(i), t.last_shown));
    let videos = videos.iter().map(|&(i, t)| (TabRef::Video(i), t));
    browse
        .chain(videos)
        .filter(|(r, _)| *r != closing)
        // The latest wins; on a tie (never shown) the leftmost.
        .max_by_key(|(r, shown)| {
            let left = match r {
                TabRef::Browse(i) => usize::MAX - i,
                TabRef::Video(i) => usize::MAX / 2 - i,
            };
            (*shown, left)
        })
        .map(|(r, _)| r)
}

/// Whether closing `closing` leaves its window with no tab at all, so the window closes with it
/// (D-088). `browse` counts every browse tab and `videos` the video tabs holding a video (the
/// window's hidden empty slot is not one).
pub fn closing_empties_window(
    browse: &[BrowseTab],
    videos: &[(usize, u64)],
    closing: TabRef,
) -> bool {
    let others_browse = (0..browse.len()).any(|i| TabRef::Browse(i) != closing);
    let others_video = videos.iter().any(|&(i, _)| TabRef::Video(i) != closing);
    !others_browse && !others_video
}

/// The tab `step` places from `current` in the strip order (wrapping around).
pub fn cycle(order: &[TabRef], current: Option<TabRef>, step: isize) -> Option<TabRef> {
    if order.is_empty() {
        return None;
    }
    let at = current
        .and_then(|c| order.iter().position(|&r| r == c))
        .unwrap_or(0) as isize;
    Some(order[(at + step).rem_euclid(order.len() as isize) as usize])
}

/// The strip's order (D-058): every tab, browse and video alike, in the order they were
/// created; each list holds `(index, seq)` pairs. A Home made late simply has a high number.
pub fn strip_order(browse: &[(usize, u64)], videos: &[(usize, u64)]) -> Vec<TabRef> {
    let mut all: Vec<(u64, TabRef)> = browse
        .iter()
        .map(|&(i, seq)| (seq, TabRef::Browse(i)))
        .chain(videos.iter().map(|&(i, seq)| (seq, TabRef::Video(i))))
        .collect();
    // Stable: tabs with the same number (never numbered) keep browse before video.
    all.sort_by_key(|&(seq, _)| seq);
    all.into_iter().map(|(_, r)| r).collect()
}

/// The kind code of a tab of photos (D-119).
pub const PHOTO_KIND: i32 = 9;

/// The kind of a strip tab as the UI numbers it, for the tab's icon: 1 Home, 2 Library,
/// 3 History, 4 Favorites, 5 folder, 6 playlist, 7 search, 8 duplicates, 10 mix lists, 11 video editing,
/// 12 music; `None` is
/// a video tab (0).
pub fn kind_code(kind: Option<BrowseKind>) -> i32 {
    match kind {
        None => 0,
        Some(BrowseKind::Home) => 1,
        Some(BrowseKind::Library) => 2,
        Some(BrowseKind::History) => 3,
        Some(BrowseKind::Favorites) => 4,
        Some(BrowseKind::Folder) => 5,
        Some(BrowseKind::Playlist) => 6,
        Some(BrowseKind::Search) => 7,
        Some(BrowseKind::Duplicates) => 8,
        Some(BrowseKind::Mixes) => 10,
        Some(BrowseKind::VideoEdits) => 11,
        Some(BrowseKind::Music) => 12,
        // The tag page and the Tags page share the tag icon.
        Some(BrowseKind::Tag) | Some(BrowseKind::Tags) => 13,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tab(id: TabId, page: Page, shown: u64) -> BrowseTab {
        BrowseTab {
            last_shown: shown,
            ..BrowseTab::new(id, page)
        }
    }

    fn folder(name: &str) -> Page {
        Page::Folder(PathBuf::from(name))
    }

    #[test]
    fn a_renamed_file_is_followed_through_the_layers() {
        let (a, b) = (PathBuf::from("/v/a.mp4"), PathBuf::from("/v/b.mp4"));
        let new = PathBuf::from("/v/Summit.mp4");
        let list = Arc::new(vec![a.clone(), b.clone()]);
        let mut t = tab(1, folder("/v"), 0);
        t.push_layer(Layer::Viewer {
            path: a.clone(),
            list: list.clone(),
            name: String::new(),
        });
        assert!(t.advance_layer(&b, &list));
        t.file_renamed(&a, &new);
        // The item now, and the one Back comes to, under its new name.
        match t.layer() {
            Some(Layer::Viewer { path, list, .. }) => {
                assert_eq!(path, &b);
                assert_eq!(list.as_slice(), [new.clone(), b.clone()]);
            }
            other => panic!("{other:?}"),
        }
        assert!(t.go_back());
        assert_eq!(t.layer().map(Layer::path), Some(new.as_path()));
        // A song's page too.
        let song = PathBuf::from("/m/a.mp3");
        let mut s = tab(2, Page::Home, 0);
        s.push_layer(Layer::Song { path: song.clone() });
        s.file_renamed(&song, Path::new("/m/Carry.mp3"));
        assert_eq!(s.layer().map(Layer::path), Some(Path::new("/m/Carry.mp3")));
    }

    #[test]
    fn a_renamed_tag_is_followed_through_the_history() {
        let mut t = tab(1, Page::Tag("Trip".into()), 0);
        t.navigate(Page::Home);
        t.navigate(Page::Tag("other".into()));
        t.tag_renamed("ＴＲＩＰ", "travel");
        assert!(t.go_back());
        assert!(t.go_back());
        assert_eq!(t.page(), &Page::Tag("travel".into()));
        assert!(t.go_forward());
        assert!(t.go_forward());
        assert_eq!(t.page(), &Page::Tag("other".into()));
    }

    #[test]
    fn a_location_already_open_is_found() {
        let tabs = [
            tab(1, Page::Home, 0),
            tab(2, folder("/a"), 0),
            tab(3, Page::Playlist(7), 0),
        ];
        assert_eq!(
            find_same_location(&tabs, &folder("/a"), MediaKinds::VIDEO),
            Some(1)
        );
        assert_eq!(
            find_same_location(&tabs, &Page::Playlist(7), MediaKinds::VIDEO),
            Some(2)
        );
        assert_eq!(
            find_same_location(&tabs, &Page::Home, MediaKinds::VIDEO),
            Some(0)
        );
        assert_eq!(
            find_same_location(&tabs, &folder("/b"), MediaKinds::VIDEO),
            None
        );
        assert_eq!(
            find_same_location(&tabs, &Page::History, MediaKinds::VIDEO),
            None
        );
    }

    #[test]
    fn a_tab_is_found_by_the_page_showing_not_by_its_past() {
        let mut t = tab(1, Page::Home, 0);
        t.navigate(folder("/a"));
        let tabs = [t];
        assert_eq!(
            find_same_location(&tabs, &Page::Home, MediaKinds::VIDEO),
            None
        );
        assert_eq!(
            find_same_location(&tabs, &folder("/a"), MediaKinds::VIDEO),
            Some(0)
        );
    }

    #[test]
    fn search_results_are_never_shared() {
        let tabs = [tab(1, Page::Search("cat".into(), Default::default()), 0)];
        assert_eq!(
            find_same_location(
                &tabs,
                &Page::Search("cat".into(), Default::default()),
                MediaKinds::VIDEO
            ),
            None
        );
    }

    #[test]
    fn closing_shows_the_tab_seen_last() {
        let browse = [tab(1, Page::Home, 3), tab(2, folder("/a"), 5)];
        let videos = [(0, 4), (1, 9)];
        // A video was in front more recently than either browse tab.
        assert_eq!(
            previous_tab(&browse, &videos, TabRef::Browse(1)),
            Some(TabRef::Video(1))
        );
        // Closing that video goes back to the browse tab seen last.
        assert_eq!(
            previous_tab(&browse, &videos, TabRef::Video(1)),
            Some(TabRef::Browse(1))
        );
        assert_eq!(
            previous_tab(&browse[..1], &[], TabRef::Browse(0)),
            None,
            "nothing else open"
        );
    }

    #[test]
    fn ties_go_to_the_leftmost_browse_tab() {
        let browse = [tab(1, Page::Home, 0), tab(2, Page::Library, 0)];
        assert_eq!(
            previous_tab(&browse, &[(0, 0)], TabRef::Video(0)),
            Some(TabRef::Browse(0))
        );
    }

    #[test]
    fn the_strip_is_in_creation_order_with_both_kinds_mixed() {
        // Home (0), a video (1), a browse tab (2), another video (3), a browse tab (4).
        let browse = [(0, 0), (1, 2), (2, 4)];
        let videos = [(0, 1), (1, 3)];
        assert_eq!(
            strip_order(&browse, &videos),
            [
                TabRef::Browse(0),
                TabRef::Video(0),
                TabRef::Browse(1),
                TabRef::Video(1),
                TabRef::Browse(2)
            ]
        );
        // A video tab reused later (a higher number) moves to the right end, past the newer
        // browse tab; the permanent Home stays leftmost whatever the numbers.
        let videos = [(0, 9), (1, 3)];
        assert_eq!(
            strip_order(&browse, &videos),
            [
                TabRef::Browse(0),
                TabRef::Browse(1),
                TabRef::Video(1),
                TabRef::Browse(2),
                TabRef::Video(0)
            ]
        );
    }

    #[test]
    fn a_new_home_tab_goes_to_the_right_end_even_beside_an_untouched_home() {
        // "+" always makes a tab (D-058): the untouched permanent Home does not count, and the
        // strip simply gets one more entry after the last one.
        // Home (0) and three tabs made with "+", numbered as they were made.
        let browse: Vec<(usize, u64)> = (0..4).map(|n| (n, n as u64)).collect();
        let order = strip_order(&browse, &[]);
        assert_eq!(order.len(), 4);
        assert_eq!(order[3], TabRef::Browse(3));
    }

    #[test]
    fn cycling_goes_through_every_tab_in_strip_order_and_wraps() {
        // Home, a video, a browse tab, a video: the order they were opened in.
        let order = strip_order(&[(0, 0), (1, 2)], &[(0, 1), (1, 3)]);
        assert_eq!(
            order,
            [
                TabRef::Browse(0),
                TabRef::Video(0),
                TabRef::Browse(1),
                TabRef::Video(1)
            ]
        );
        let mut at = Some(TabRef::Browse(0));
        let mut seen = Vec::new();
        for _ in 0..order.len() {
            at = cycle(&order, at, 1);
            seen.push(at.unwrap());
        }
        // Forward from Home, one tab at a time, then around to Home.
        assert_eq!(
            seen,
            [
                TabRef::Video(0),
                TabRef::Browse(1),
                TabRef::Video(1),
                TabRef::Browse(0)
            ]
        );
        // Backward from Home wraps to the last tab; forward from it wraps to Home.
        assert_eq!(
            cycle(&order, Some(TabRef::Browse(0)), -1),
            Some(TabRef::Video(1))
        );
        assert_eq!(
            cycle(&order, Some(TabRef::Video(1)), 1),
            Some(TabRef::Browse(0))
        );
        assert_eq!(cycle(&[], None, 1), None);
        // Only Home: cycling stays there.
        let only = strip_order(&[(0, 0)], &[]);
        assert_eq!(
            cycle(&only, Some(TabRef::Browse(0)), 1),
            Some(TabRef::Browse(0))
        );
    }

    #[test]
    fn kinds_tell_the_icon() {
        assert_eq!(Page::Home.kind(), 1);
        assert_eq!(folder("/a").kind(), 5);
        assert_eq!(Page::Search(String::new(), Default::default()).kind(), 7);
        assert_eq!(Page::Duplicates.kind(), 8);
        assert_eq!(kind_code(None), 0);
    }

    #[test]
    fn each_page_of_the_history_keeps_its_own_kinds() {
        let mut t = BrowseTab::new(1, Page::Home);
        assert_eq!(t.kinds(), MediaKinds::VIDEO);
        t.navigate_with(folder("/trip"), MediaKinds::ALL_VISUAL);
        assert_eq!(t.kinds(), MediaKinds::ALL_VISUAL);
        t.navigate(folder("/clips"));
        assert_eq!(t.kinds(), MediaKinds::VIDEO);
        // Changing the kinds is no new page: back goes to the page before.
        t.set_kinds(MediaKinds::IMAGE);
        assert_eq!(t.kinds(), MediaKinds::IMAGE);
        assert_eq!(t.history.len(), 3);
        assert!(t.go_back());
        assert_eq!(t.kinds(), MediaKinds::ALL_VISUAL);
        assert!(t.go_back());
        assert_eq!(t.kinds(), MediaKinds::VIDEO);
        assert!(t.go_forward() && t.go_forward());
        assert_eq!(t.kinds(), MediaKinds::IMAGE);
    }

    #[test]
    fn opening_the_page_already_showing_takes_on_the_kinds_without_history() {
        let mut t = BrowseTab::new(1, Page::Library);
        assert!(!t.navigate_with(Page::Library, MediaKinds::IMAGE));
        assert_eq!(t.kinds(), MediaKinds::IMAGE);
        assert!(!t.can_go_back());
        // Search results refining in place keep the kinds of the search.
        let mut s = BrowseTab::new(2, Page::Search("a".into(), Default::default()));
        s.set_kinds(MediaKinds::ALL_VISUAL);
        s.navigate(Page::Search("ab".into(), Default::default()));
        assert_eq!(s.kinds(), MediaKinds::ALL_VISUAL);
    }

    #[test]
    fn nav_entries_open_their_pages() {
        assert_eq!(Page::from_nav(0), Page::Home);
        assert_eq!(Page::from_nav(1), Page::History);
        assert_eq!(Page::from_nav(3), Page::Favorites);
        assert_eq!(Page::from_nav(5), Page::Library);
        assert_eq!(Page::from_nav(7), Page::Duplicates);
        assert_eq!(Page::from_nav(2), Page::Home);
    }

    #[test]
    fn a_new_page_starts_at_the_top_and_the_old_one_keeps_its_place() {
        let mut t = BrowseTab::new(1, Page::Home);
        t.set_scroll(-300.0);
        assert!(t.navigate(Page::Library));
        assert_eq!(t.scroll(), 0.0);
        t.set_scroll(-80.0);
        assert!(t.go_back());
        assert_eq!(*t.page(), Page::Home);
        assert_eq!(t.scroll(), -300.0);
        assert!(t.go_forward());
        assert_eq!(*t.page(), Page::Library);
        assert_eq!(t.scroll(), -80.0);
    }

    #[test]
    fn going_to_the_page_showing_only_scrolls_to_the_top() {
        let mut t = BrowseTab::new(1, Page::Home);
        t.set_scroll(-300.0);
        assert!(!t.navigate(Page::Home));
        assert_eq!(t.scroll(), 0.0);
        assert!(!t.can_go_back());
    }

    #[test]
    fn navigating_drops_the_pages_ahead() {
        let mut t = BrowseTab::new(1, Page::Home);
        t.navigate(Page::Library);
        t.navigate(Page::History);
        t.go_back();
        assert!(t.can_go_forward());
        t.navigate(Page::Favorites);
        assert!(!t.can_go_forward());
        assert!(t.go_back());
        assert_eq!(*t.page(), Page::Library);
        assert!(t.go_back());
        assert_eq!(*t.page(), Page::Home);
    }

    #[test]
    fn back_and_forward_stop_at_the_ends() {
        let mut t = BrowseTab::new(1, Page::Home);
        assert!(!t.go_back());
        assert!(!t.go_forward());
        t.navigate(Page::Library);
        assert!(!t.go_forward());
        assert!(t.go_back());
        assert!(!t.go_back());
        assert_eq!(*t.page(), Page::Home);
    }

    #[test]
    fn typing_a_search_refines_one_entry_and_leaving_it_steps_back() {
        let mut t = BrowseTab::new(1, folder("/a"));
        t.set_scroll(-120.0);
        t.navigate(Page::Search("c".into(), Default::default()));
        t.navigate(Page::Search("ca".into(), Default::default()));
        t.navigate(Page::Search("cat".into(), Default::default()));
        // One entry for the whole search: back is the folder, at its place.
        assert!(t.go_back());
        assert_eq!(*t.page(), folder("/a"));
        assert_eq!(t.scroll(), -120.0);
        assert!(!t.go_back());
        // Esc out of the results (navigating to where the search began) is a step back too.
        t.go_forward();
        assert!(t.navigate(folder("/a")));
        assert_eq!(*t.page(), folder("/a"));
        assert_eq!(t.scroll(), -120.0);
        assert!(t.can_go_forward());
    }

    #[test]
    fn history_is_capped() {
        let mut t = BrowseTab::new(1, Page::Home);
        for i in 0..(HISTORY_LIMIT as i64 + 20) {
            t.navigate(Page::Playlist(i));
        }
        let mut steps = 0;
        while t.go_back() {
            steps += 1;
        }
        assert_eq!(steps, HISTORY_LIMIT - 1);
    }

    #[test]
    fn replacing_a_page_makes_no_history() {
        let mut t = BrowseTab::new(1, Page::Home);
        t.navigate(Page::Playlist(3));
        t.replace(Page::Library);
        assert_eq!(*t.page(), Page::Library);
        assert!(t.go_back());
        assert_eq!(*t.page(), Page::Home);
    }

    #[test]
    fn a_search_keeps_its_conditions_in_its_history_entry() {
        use vuna_library::{SearchFilter, SearchSort};
        let mut t = BrowseTab::new(1, Page::Home);
        t.navigate(Page::Search("cat".into(), SearchFilter::default()));
        let long = SearchFilter {
            min_secs: Some(1200),
            sort: SearchSort::Shortest,
            ..SearchFilter::default()
        };
        // Changing the conditions refines the entry in place (no page is added)...
        assert!(t.navigate(Page::Search("cat".into(), long.clone())));
        assert_eq!(t.page(), &Page::Search("cat".into(), long.clone()));
        // ...and the same text with other conditions is another page.
        assert_ne!(
            Page::Search("cat".into(), long.clone()),
            Page::Search("cat".into(), SearchFilter::default())
        );
        // Leaving for a video's folder and coming back finds them again.
        t.navigate(Page::Folder(PathBuf::from("/v")));
        assert!(t.go_back());
        assert_eq!(t.page(), &Page::Search("cat".into(), long.clone()));
        assert!(t.go_back());
        assert_eq!(t.page(), &Page::Home);
        assert!(!t.can_go_back());
        assert!(t.go_forward());
        assert_eq!(t.page(), &Page::Search("cat".into(), long));
    }

    #[test]
    fn the_list_under_back_names_the_pages_before_nearest_first() {
        let mut t = BrowseTab::new(1, Page::Home);
        t.navigate(Page::Library);
        t.navigate(Page::History);
        t.navigate(Page::Favorites);
        assert_eq!(t.trail(false), [2, 1, 0]);
        assert!(t.trail(true).is_empty());
        assert_eq!(t.page_at(2), Some(&Page::History));
        t.go_back();
        t.go_back();
        assert_eq!(t.trail(false), [0]);
        assert_eq!(t.trail(true), [2, 3]);
    }

    #[test]
    fn a_jump_lands_on_the_page_picked_and_keeps_the_rest() {
        let mut t = BrowseTab::new(1, Page::Home);
        t.navigate(Page::Library);
        t.navigate(Page::History);
        t.navigate(Page::Favorites);
        t.set_scroll(-10.0);
        assert!(t.go_to(1));
        assert_eq!(*t.page(), Page::Library);
        // Back still goes one step, and Forward reaches the pages jumped over.
        assert!(t.can_go_forward());
        assert_eq!(t.trail(true), [2, 3]);
        assert!(t.go_to(3));
        assert_eq!(t.scroll(), -10.0);
        // Nothing to do for the page showing or one that is not there.
        assert!(!t.go_to(3));
        assert!(!t.go_to(9));
        assert_eq!(*t.page(), Page::Favorites);
    }

    #[test]
    fn the_list_is_cut_to_the_most_recent_pages() {
        let mut t = BrowseTab::new(1, Page::Home);
        for i in 0..30 {
            t.navigate(Page::Playlist(i));
        }
        let back = t.trail(false);
        assert_eq!(back.len(), TRAIL_LIMIT);
        assert_eq!(back[0], 29);
    }

    #[test]
    fn a_search_left_for_another_page_can_be_gone_back_to_with_its_conditions() {
        use vuna_library::{SearchFilter, SearchSort};
        let mut t = BrowseTab::new(1, Page::Home);
        let wide = SearchFilter {
            sort: SearchSort::Shortest,
            ..SearchFilter::default()
        };
        t.navigate(Page::Search("cat".into(), SearchFilter::default()));
        t.navigate(Page::Search("cat dog".into(), wide.clone()));
        t.set_scroll(-250.0);
        t.navigate(Page::Library);
        t.navigate(Page::Folder(PathBuf::from("/v")));
        // The list shows the folder's way back: Library, the search (one entry), Home.
        assert_eq!(t.trail(false), [2, 1, 0]);
        assert!(t.go_to(1));
        assert_eq!(*t.page(), Page::Search("cat dog".into(), wide));
        assert_eq!(t.scroll(), -250.0);
    }

    #[test]
    fn closing_the_last_tab_empties_the_window() {
        let home = [tab(1, Page::Home, 1)];
        // Only Home, or only a video: that tab is the last.
        assert!(closing_empties_window(&home, &[], TabRef::Browse(0)));
        assert!(closing_empties_window(&[], &[(0, 1)], TabRef::Video(0)));
        // Any other tab keeps the window.
        assert!(!closing_empties_window(&home, &[(0, 1)], TabRef::Browse(0)));
        assert!(!closing_empties_window(&home, &[(0, 1)], TabRef::Video(0)));
        let two = [tab(1, Page::Home, 1), tab(2, Page::Library, 2)];
        assert!(!closing_empties_window(&two, &[], TabRef::Browse(1)));
    }

    #[test]
    fn a_window_with_no_tabs_at_all_counts_as_empty() {
        // The hidden empty video slot is not in `videos`, so it never keeps a window open.
        assert!(closing_empties_window(&[], &[], TabRef::Video(0)));
    }

    #[test]
    fn a_home_made_late_sits_at_the_right_end() {
        // A video-only window (video seq 1) that then gets a Home (seq 2).
        let order = strip_order(&[(0, 2)], &[(0, 1)]);
        assert_eq!(order, [TabRef::Video(0), TabRef::Browse(0)]);
        // Two videos, then the Home: still last.
        let order = strip_order(&[(0, 3)], &[(0, 1), (1, 2)]);
        assert_eq!(order.last(), Some(&TabRef::Browse(0)));
    }

    #[test]
    fn cycling_works_without_a_browse_tab() {
        let order = strip_order(&[], &[(0, 1), (1, 2)]);
        assert_eq!(order, [TabRef::Video(0), TabRef::Video(1)]);
        assert_eq!(
            cycle(&order, Some(TabRef::Video(1)), 1),
            Some(TabRef::Video(0))
        );
        assert_eq!(
            cycle(&order, Some(TabRef::Video(0)), -1),
            Some(TabRef::Video(1))
        );
        // One video only: stays on it.
        let one = strip_order(&[], &[(0, 1)]);
        assert_eq!(
            cycle(&one, Some(TabRef::Video(0)), 1),
            Some(TabRef::Video(0))
        );
    }

    #[test]
    fn closing_a_tab_in_a_video_only_window_goes_to_the_other_video() {
        let videos = [(0, 5), (1, 9)];
        assert_eq!(
            previous_tab(&[], &videos, TabRef::Video(1)),
            Some(TabRef::Video(0))
        );
        assert_eq!(previous_tab(&[], &[(0, 5)], TabRef::Video(0)), None);
    }

    fn viewer(name: &str) -> Layer {
        Layer::Viewer {
            path: PathBuf::from(name),
            list: Arc::new(vec![PathBuf::from("/v/a.mp4"), PathBuf::from("/v/b.mp4")]),
            name: String::new(),
        }
    }

    #[test]
    fn going_to_the_page_under_a_layer_leaves_the_layer() {
        // A video opened over Home, then Home: the layer goes, and Back returns to the video.
        let mut t = BrowseTab::new(1, Page::Home);
        t.push_layer(viewer("/v/a.mp4"));
        assert!(t.layer().is_some());
        assert!(t.navigate(Page::Home));
        assert!(t.layer().is_none());
        assert!(t.go_back());
        assert!(t.layer().is_some());
    }

    #[test]
    fn a_layer_is_a_page_of_its_own_over_the_same_page() {
        let mut t = BrowseTab::new(1, Page::Home);
        t.navigate(folder("/v"));
        t.set_scroll(-240.0);
        t.push_layer(viewer("/v/a.mp4"));
        assert_eq!(*t.page(), folder("/v"));
        assert_eq!(t.layer().map(Layer::path), Some(Path::new("/v/a.mp4")));
        // The page keeps its place: the layer's entry starts where the page was.
        assert_eq!(t.scroll(), -240.0);
        assert!(t.can_go_back());
        // Back closes the layer and finds the page where it was left.
        assert!(t.go_back());
        assert!(t.layer().is_none());
        assert_eq!(*t.page(), folder("/v"));
        assert_eq!(t.scroll(), -240.0);
        // Forward opens the same layer again.
        assert!(t.can_go_forward());
        assert!(t.go_forward());
        assert_eq!(t.layer().map(Layer::path), Some(Path::new("/v/a.mp4")));
        assert!(!t.can_go_forward());
    }

    #[test]
    fn moving_on_inside_a_layer_makes_an_entry_so_back_returns_to_the_item_before() {
        let mut t = BrowseTab::new(1, folder("/v"));
        let list = Arc::new(vec![PathBuf::from("/v/a.mp4")]);
        t.push_layer(viewer("/v/a.mp4"));
        assert!(t.advance_layer(Path::new("/v/b.mp4"), &list));
        // The same item again is no change.
        assert!(!t.advance_layer(Path::new("/v/b.mp4"), &list));
        // Back returns to the item before, then to the page.
        assert!(t.go_back());
        assert_eq!(t.layer().map(Layer::path), Some(Path::new("/v/a.mp4")));
        assert!(t.go_back());
        assert!(t.layer().is_none());
        assert!(!t.can_go_back());
        // Forward opens the first item again, and once more the one after.
        assert!(t.go_forward());
        assert!(t.go_forward());
        assert_eq!(t.layer().map(Layer::path), Some(Path::new("/v/b.mp4")));
        // A page without a layer has nothing to move on.
        t.go_back();
        t.go_back();
        assert!(!t.advance_layer(Path::new("/v/a.mp4"), &list));
    }

    #[test]
    fn a_long_run_of_items_never_pushes_the_page_out_of_the_history() {
        let mut t = BrowseTab::new(1, folder("/v"));
        let list = Arc::new(vec![PathBuf::from("/v/a.mp4")]);
        t.push_layer(viewer("/v/0.mp4"));
        for n in 1..=(HISTORY_LIMIT * 2) {
            assert!(t.advance_layer(Path::new(&format!("/v/{n}.mp4")), &list));
        }
        assert!(t.go_back_to_page());
        assert!(t.layer().is_none());
        assert_eq!(*t.page(), folder("/v"));
    }

    #[test]
    fn closing_the_viewer_leaves_every_layer_at_once() {
        let mut t = BrowseTab::new(1, folder("/v"));
        let list = Arc::new(vec![PathBuf::from("/v/a.mp4")]);
        t.push_layer(viewer("/v/a.mp4"));
        t.advance_layer(Path::new("/v/b.mp4"), &list);
        t.advance_layer(Path::new("/v/c.mp4"), &list);
        assert!(t.go_back_to_page());
        assert!(t.layer().is_none());
        assert!(!t.go_back_to_page());
    }

    #[test]
    fn a_new_layer_or_page_drops_what_was_ahead() {
        let mut t = BrowseTab::new(1, folder("/v"));
        t.push_layer(viewer("/v/a.mp4"));
        t.go_back();
        t.push_layer(viewer("/v/b.mp4"));
        assert!(!t.can_go_forward());
        assert_eq!(t.trail(false).len(), 1);
        t.go_back();
        assert!(t.navigate(Page::Library));
        assert!(!t.can_go_forward());
        // Back from the new page lands on the page the layer was over.
        assert!(t.go_back());
        assert_eq!(*t.page(), folder("/v"));
        assert!(t.layer().is_none());
    }

    #[test]
    fn leaving_a_layered_page_for_another_keeps_the_layer_behind() {
        let mut t = BrowseTab::new(1, folder("/v"));
        t.push_layer(viewer("/v/a.mp4"));
        t.set_scroll(-50.0);
        assert!(t.navigate(Page::History));
        assert!(t.go_back());
        // Back lands on the layer, so the video opens again.
        assert_eq!(t.layer().map(Layer::path), Some(Path::new("/v/a.mp4")));
        assert_eq!(t.scroll(), -50.0);
    }

    #[test]
    fn layers_count_in_the_history_limit() {
        let mut t = BrowseTab::new(1, Page::Home);
        for i in 0..(HISTORY_LIMIT as i64 + 20) {
            t.navigate(Page::Playlist(i));
            t.push_layer(viewer("/v/a.mp4"));
            t.go_back();
        }
        t.push_layer(viewer("/v/a.mp4"));
        let mut steps = 0;
        while t.go_back() {
            steps += 1;
        }
        assert_eq!(steps, HISTORY_LIMIT - 1);
    }

    #[test]
    fn the_list_under_back_and_forward_holds_the_layers_too() {
        let mut t = BrowseTab::new(1, Page::Home);
        t.navigate(folder("/v"));
        t.push_layer(viewer("/v/a.mp4"));
        // Home, the folder, the folder with the video.
        assert_eq!(t.trail(false), [1, 0]);
        assert_eq!(t.layer_at(1), None);
        assert!(t.layer_at(2).is_some());
        t.go_back();
        assert_eq!(t.trail(true), [2]);
        assert_eq!(t.layer_at(2).map(Layer::path), Some(Path::new("/v/a.mp4")));
        // A jump straight to the layer works as a step.
        assert!(t.go_to(2));
        assert_eq!(t.layer().map(Layer::path), Some(Path::new("/v/a.mp4")));
    }

    #[test]
    fn a_search_under_a_layer_is_not_refined_into_it() {
        let mut t = BrowseTab::new(1, Page::Home);
        t.navigate(Page::Search("cat".into(), Default::default()));
        t.push_layer(viewer("/v/a.mp4"));
        // Searching on from under a layer makes a page of its own and keeps the layer entry.
        assert!(t.navigate(Page::Search("cats".into(), Default::default())));
        assert!(t.layer().is_none());
        assert!(t.go_back());
        assert!(t.layer().is_some());
        // The same page again with a layer showing is not a new page.
        assert!(!t.navigate(Page::Search("cat".into(), Default::default())));
    }

    #[test]
    fn replacing_a_page_drops_its_layer() {
        let mut t = BrowseTab::new(1, Page::Playlist(3));
        t.push_layer(viewer("/v/a.mp4"));
        t.replace(Page::Library);
        assert!(t.layer().is_none());
    }
}
