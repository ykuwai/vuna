//! Picking several cards of a page at once (`crate::selection` holds what is picked) and what
//! the bar and the menu do with them: add the videos to a playlist, the queue or the favorites,
//! copy the paths, show them in the file manager, move them to the OS trash.
//!
//! The pages whose cards can be picked are the folder pages (photos and videos), History,
//! Favorites, a playlist, the search results, Home and the Library page. A listing's cards are
//! the page's grid (`Section::PageGrid`, `home.page_videos`, in the order shown); Home's are its
//! rows (recent, next episodes, one row per folder) and the Library page's are its favorites and
//! history strips, picked by file so a video in two rows is one pick. Picking belongs to the page
//! in front: it is let go when the page or the tab changes, and a file that leaves the page
//! drops out by itself.
//!
//! "Remove from history" (the bar, the menu and the x on a card) forgets the history entry and
//! the resume position of a video, nothing else (see `vuna_library::Library::remove_from_history`),
//! and offers to put it back for a few seconds (`HistoryUndo`).
//!
//! Work that reads files (fingerprints for playlists and favorites, the trash) runs on a worker
//! thread; the window hears of the result at its next refresh (`sync_selection`).

use super::App;
use super::menu::{MenuAction, Target};
use crate::codes::{Section, idx};
use crate::home::{HomeData, Page, VideoEntry};
use crate::selection::{self as model, Kind, Selection as Picked};
use crate::sync::MutexExt;
use crate::{AppWindow, ContextItem, HistoryUndo, Selection, Strings};
use slint::ComponentHandle;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use vuna_core::{MediaId, TabId};

/// Where picking happens: the browse tab in front and its page.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    tab: Option<TabId>,
    page: Page,
}

/// What a worker finished, for the window to say and show.
enum Done {
    Playlist {
        name: String,
        added: usize,
        already: usize,
        photos: usize,
    },
    /// How many files were starred (videos and photos alike).
    Favorites { count: usize },
    Trashed {
        sent: Vec<PathBuf>,
        kept: usize,
        /// When they were sent (seconds since the epoch), to find them again in the trash.
        at: i64,
    },
    /// Put back from the trash by "undo": the files that are back, and how many are not.
    PutBack { back: Vec<PathBuf>, failed: usize },
    /// Every video a search finds, to go into the playlist named after it.
    SearchFound { name: String, videos: Vec<PathBuf> },
    /// Taken out of the history; kept for "undo".
    HistoryRemoved(vuna_library::RemovedHistory),
    /// Put back by "undo": how many entries.
    HistoryRestored(usize),
}

/// The window's picking.
#[derive(Default)]
pub struct State {
    /// Shared with the window's question "is this file picked?" (see `wire`), which must never
    /// borrow the `App`.
    picked: Rc<RefCell<Picked>>,
    place: RefCell<Option<Place>>,
    /// The page data's version the picked files were last checked against.
    version: Cell<u64>,
    done: Arc<Mutex<Vec<Done>>>,
    /// How many cards of each strip the window draws (`CardGrid` reports it): the cards folded
    /// away by a strip's row limit are not in view, so they are never picked.
    shown: Rc<RefCell<HashMap<i32, usize>>>,
    /// The picked files that have a history entry, as of the last change of what is picked.
    in_history: RefCell<HashSet<PathBuf>>,
    /// What the last removal from the history took out, while "undo" is on offer.
    undo: RefCell<Option<vuna_library::RemovedHistory>>,
    /// What the last move to the trash took, and when, while "undo" is on offer.
    trashed: RefCell<Option<(Vec<PathBuf>, i64)>>,
}

/// The pages whose cards can be picked.
pub fn pickable_page(page: &Page) -> bool {
    matches!(
        page,
        Page::Folder(_)
            | Page::History
            | Page::Favorites
            | Page::FavoriteVideos
            | Page::FavoriteScenes
            | Page::Playlist(_)
            | Page::MixDetail(_)
            | Page::Search(..)
            | Page::Home
            | Page::Library
    )
}

/// Whether the page data holds the cards of `page` (search results stay up while the next ones
/// are on their way, as the window shows them).
fn shown_in(home: &HomeData, page: &Page) -> bool {
    home.page == *page
        || (matches!(home.page, Page::Search(..)) && matches!(page, Page::Search(..)))
}

/// Connects the window's selection callbacks.
pub(crate) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let global = ui.global::<Selection>();
    let picked = app.borrow().selection.picked.clone();
    global.on_has(move |path, _rev| {
        picked
            .try_borrow()
            .is_ok_and(|p| p.contains(Path::new(path.as_str())))
    });
    let picked = app.borrow().selection.picked.clone();
    global.on_number(move |path, _rev| {
        picked
            .try_borrow()
            .map_or(0, |p| p.number(Path::new(path.as_str())) as i32)
    });
    let a = app.clone();
    global.on_pick(move |list, index, how| a.borrow_mut().pick_card(list, index, how));
    let a = app.clone();
    global.on_span(move |list, from, to| {
        if let (Some(section), Some(from), Some(to)) = (Section::from_i32(list), idx(from), idx(to))
        {
            a.borrow_mut().pick_span_in(section, from, to);
        }
    });
    let a = app.clone();
    global.on_act(move |action, x, y| a.borrow_mut().selection_act(&action, x, y));
    let shown = app.borrow().selection.shown.clone();
    global.on_shown(move |list, count| {
        if let (Ok(mut shown), Ok(count)) = (shown.try_borrow_mut(), usize::try_from(count)) {
            shown.insert(list, count);
        }
    });
    let undo = ui.global::<HistoryUndo>();
    let a = app.clone();
    undo.on_undo(move || a.borrow_mut().undo_last_removal());
    let a = app.clone();
    undo.on_expired(move || {
        let app = a.borrow();
        *app.selection.undo.borrow_mut() = None;
        *app.selection.trashed.borrow_mut() = None;
    });
}

impl App {
    /// How many of the page's cards are in view, in its order: the ones folded away as "not
    /// interested" only while their fold is open.
    pub(super) fn pick_visible(&self, home: &HomeData) -> usize {
        let ui = self.ui();
        let hidden = usize::try_from(ui.get_page_hidden()).unwrap_or(0);
        if ui.get_page_hidden_open() {
            home.page_videos.len()
        } else {
            home.page_videos.len().saturating_sub(hidden)
        }
    }

    fn can_pick(&self) -> bool {
        self.showing_home && pickable_page(&self.page)
    }

    /// The lists of the page whose cards can be picked, in the order they are laid out, each
    /// with how many of its cards are in view. A listing page has one (its grid), Home has its
    /// recent row, the next episodes and a row per folder, the Library page its favorites and
    /// history strips.
    fn pick_lists<'a>(&self, home: &'a HomeData) -> Vec<(Section, &'a [VideoEntry], usize)> {
        let strip = |section: Section, cards: &'a [VideoEntry]| {
            let shown = self
                .selection
                .shown
                .borrow()
                .get(&section.to_i32())
                .copied();
            (
                section,
                cards,
                shown.map_or(cards.len(), |n| n.min(cards.len())),
            )
        };
        match self.page {
            Page::Home => {
                let mut lists = vec![
                    strip(Section::Recent, &home.recent),
                    strip(Section::NextUp, &home.next_up),
                ];
                lists.extend(
                    home.folders
                        .iter()
                        .enumerate()
                        .map(|(n, f)| (Section::Folder(n), &f.videos[..], f.videos.len())),
                );
                lists
            }
            Page::Library => vec![
                strip(Section::PageGrid, &home.page_videos),
                strip(Section::Recent, &home.recent),
            ],
            _ => vec![(
                Section::PageGrid,
                &home.page_videos[..],
                self.pick_visible(home),
            )],
        }
    }

    /// Every card of the page's lists, in the order laid out (a file in two rows comes twice).
    fn pick_cards<'a>(&self, home: &'a HomeData) -> Vec<&'a VideoEntry> {
        self.pick_lists(home)
            .into_iter()
            .flat_map(|(_, cards, _)| cards.iter())
            .collect()
    }

    /// A card was clicked to pick it (`how` 0) or the span to it (`how` 1), in the list `list`
    /// (its section).
    pub fn pick_card(&mut self, list: i32, index: i32, how: i32) {
        let Some(section) = Section::from_i32(list) else {
            return;
        };
        if !self.can_pick() {
            return;
        }
        let Some(at) = idx(index) else { return };
        {
            let home = self.home.locked();
            if !shown_in(&home, &self.page) {
                return;
            }
            let lists = self.pick_lists(&home);
            let Some((_, cards, visible)) = lists.iter().find(|(s, ..)| *s == section) else {
                return;
            };
            let mut picked = self.selection.picked.borrow_mut();
            if how == 1 {
                picked.extend(cards, *visible, at);
            } else {
                picked.toggle(cards, at);
            }
        }
        self.publish_selection();
        self.tiles_pointed_at(at);
        // The listing has the keyboard now (Esc, Ctrl+A, Delete), not the search box.
        self.ui().invoke_focus_keys();
    }

    /// Shift+arrow: the span from the card the keyboard focus left to the one it reached.
    pub(super) fn pick_span_from(&mut self, from: usize, to: usize) {
        self.pick_span_in(Section::PageGrid, from, to);
    }

    /// A keyboard range in a shelf (Home/Library) or the page's grid.
    fn pick_span_in(&mut self, section: Section, from: usize, to: usize) {
        if !self.can_pick() || self.overlay_exists() {
            return;
        }
        {
            let home = self.home.locked();
            if !shown_in(&home, &self.page) {
                return;
            }
            let lists = self.pick_lists(&home);
            let Some((_, cards, visible)) = lists.iter().find(|(s, ..)| *s == section) else {
                return;
            };
            self.selection
                .picked
                .borrow_mut()
                .extend_from(cards, *visible, from, to);
        }
        self.publish_selection();
    }

    /// Delete on a focused card with nothing picked: picks it alone, so the question of the
    /// trash and the bar are about it. False when the page's cards cannot be picked.
    pub(super) fn pick_only_at(&mut self, at: usize) -> bool {
        if !self.can_pick() {
            return false;
        }
        {
            let home = self.home.locked();
            if !shown_in(&home, &self.page) || at >= home.page_videos.len() {
                return false;
            }
            self.selection
                .picked
                .borrow_mut()
                .only(&home.page_videos, at);
        }
        self.publish_selection();
        true
    }

    /// Whether anything is picked on the page.
    pub(super) fn has_picked(&self) -> bool {
        !self.selection.picked.borrow().is_empty()
    }

    /// Ctrl+A on a page whose cards can be picked: all of them.
    pub fn select_all(&mut self) {
        if !self.can_pick() {
            return;
        }
        {
            let home = self.home.locked();
            if !shown_in(&home, &self.page) {
                return;
            }
            let lists: Vec<(&[VideoEntry], usize)> = self
                .pick_lists(&home)
                .into_iter()
                .map(|(_, cards, visible)| (cards, visible))
                .collect();
            let seen = model::in_view(&lists);
            if seen.is_empty() {
                return;
            }
            self.selection.picked.borrow_mut().all(&seen, seen.len());
        }
        self.publish_selection();
    }

    /// Esc: lets go of what is picked. False when nothing was.
    pub fn clear_selection(&mut self) -> bool {
        if self.selection.picked.borrow().is_empty() {
            return false;
        }
        self.selection.picked.borrow_mut().clear();
        self.publish_selection();
        true
    }

    /// The file of the one card that is picked on the page in front.
    pub(super) fn single_picked_path(&self) -> Option<PathBuf> {
        if !self.can_pick() {
            return None;
        }
        let picked = self.selection.picked.borrow();
        if picked.len() == 1 {
            picked.paths().pop()
        } else {
            None
        }
    }

    /// How many cards are picked on the page in front (MCP's status reads it, no paths).
    pub fn selection_count(&self) -> usize {
        if self.can_pick() {
            self.selection.picked.borrow().len()
        } else {
            0
        }
    }

    /// Tells the window what is picked now: the cards in view ask again.
    fn publish_selection(&self) {
        let (count, (videos, photos)) = {
            let p = self.selection.picked.borrow();
            (p.len(), p.counts())
        };
        let in_history = self.picked_history();
        let ui = self.ui();
        let g = ui.global::<Selection>();
        g.set_count(count as i32);
        g.set_videos(videos as i32);
        g.set_photos(photos as i32);
        g.set_history(in_history as i32);
        self.publish_offer(&g, videos, photos);
        g.set_rev(g.get_rev().wrapping_add(1));
        self.update_panel();
    }

    /// How many of the picked files have a history entry (a read of the library's own rows by
    /// path: no file is opened).
    fn picked_history(&self) -> usize {
        let paths = self.selection.picked.borrow().paths();
        let found = match (&self.library, paths.is_empty()) {
            (Some(lib), false) => lib
                .history_media_at(&paths)
                .map(|rows| rows.into_iter().map(|(p, _)| p).collect::<HashSet<_>>())
                .unwrap_or_else(|e| {
                    tracing::warn!("history_media_at: {e}");
                    HashSet::new()
                }),
            _ => HashSet::new(),
        };
        let count = found.len();
        *self.selection.in_history.borrow_mut() = found;
        count
    }

    /// What the bar's buttons can do for what is picked.
    fn publish_offer(&self, g: &Selection<'_>, videos: usize, photos: usize) {
        let offer = model::offer(
            videos,
            photos,
            self.has_player(),
            usize::try_from(g.get_history()).unwrap_or(0),
        );
        let code = |b: Option<model::Blocked>| match b {
            None => 0,
            Some(model::Blocked::PhotosOnly) => 1,
            Some(model::Blocked::NothingPlaying) => 2,
        };
        let (playlist, queue) = (code(offer.playlist), code(offer.queue));
        if g.get_playlist_block() != playlist {
            g.set_playlist_block(playlist);
        }
        if g.get_queue_block() != queue {
            g.set_queue_block(queue);
        }
    }

    /// At every refresh: what workers finished is said, picking follows the page in front, and
    /// files that left the page drop out.
    pub(super) fn sync_selection(&mut self) {
        self.finish_selection_jobs();
        let place = Place {
            tab: self
                .showing_home
                .then(|| self.browse.get(self.active_browse).map(|t| t.id))
                .flatten(),
            page: self.page.clone(),
        };
        let mut changed = false;
        if self.selection.place.borrow().as_ref() != Some(&place) {
            *self.selection.place.borrow_mut() = Some(place);
            self.tiles_page_changed();
            if !self.selection.picked.borrow().is_empty() {
                self.selection.picked.borrow_mut().clear();
                changed = true;
            }
        }
        if !self.selection.picked.borrow().is_empty() {
            let home = self.home.locked();
            if home.version != self.selection.version.get() && shown_in(&home, &self.page) {
                self.selection.version.set(home.version);
                let cards = self.pick_cards(&home);
                changed |= self.selection.picked.borrow_mut().retain_listed(&cards);
            }
        }
        let ui = self.ui();
        let g = ui.global::<Selection>();
        let enabled = self.can_pick();
        if g.get_enabled() != enabled {
            g.set_enabled(enabled);
        }
        // Which lists of the page can be picked (see `Selection.can`).
        let mode = match self.page {
            Page::Home => 1,
            Page::Library => 2,
            _ => 0,
        };
        if g.get_mode() != mode {
            g.set_mode(mode);
        }
        if changed {
            self.publish_selection();
        } else if g.get_count() > 0 {
            // Something may have started or stopped playing (the queue's buttons).
            self.publish_offer(&g, g.get_videos() as usize, g.get_photos() as usize);
        }
        self.tiles_sync();
    }

    /// The picked files in the order the page shows them.
    pub(super) fn picked_in_order(&self) -> Vec<(PathBuf, Kind)> {
        let home = self.home.locked();
        if !shown_in(&home, &self.page) {
            return Vec::new();
        }
        let cards = self.pick_cards(&home);
        self.selection.picked.borrow().ordered(&cards)
    }

    /// A right click on a card of the page while cards are picked: on a picked card (of
    /// several) the menu is for all of them; on another card, that card alone is picked and its
    /// own menu opens.
    pub(super) fn selection_menu_target(&mut self, list: i32, index: i32) -> Option<Target> {
        let section = Section::from_i32(list)?;
        if !self.can_pick() || self.selection.picked.borrow().is_empty() {
            return None;
        }
        let at = idx(index)?;
        let (on_picked, many) = {
            let home = self.home.locked();
            if !shown_in(&home, &self.page) {
                return None;
            }
            let lists = self.pick_lists(&home);
            let (_, cards, _) = lists.iter().find(|(s, ..)| *s == section)?;
            let path = &cards.get(at)?.path;
            let picked = self.selection.picked.borrow();
            (picked.contains(path), picked.len() > 1)
        };
        if on_picked && many {
            return Some(Target::Selection(self.picked_in_order()));
        }
        if !on_picked {
            {
                let home = self.home.locked();
                let lists = self.pick_lists(&home);
                if let Some((_, cards, _)) = lists.iter().find(|(s, ..)| *s == section) {
                    self.selection.picked.borrow_mut().only(cards, at);
                }
            }
            self.publish_selection();
        }
        None
    }

    /// The rows of the menu for several picked files.
    pub(super) fn selection_menu_items(&self, picked: &[(PathBuf, Kind)]) -> Vec<ContextItem> {
        let (videos, photos) = kind_counts(picked);
        let paths: Vec<PathBuf> = picked.iter().map(|(p, _)| p.clone()).collect();
        let in_history = self
            .library
            .as_ref()
            .and_then(|lib| lib.history_media_at(&paths).ok())
            .map_or(0, |rows| rows.len());
        let offer = model::offer(videos, photos, self.has_player(), in_history);
        selection_rows(
            &self.selection_caption(videos as i32, photos as i32),
            &offer,
        )
    }

    fn selection_caption(&self, videos: i32, photos: i32) -> String {
        self.ui()
            .global::<Strings>()
            .invoke_picked_summary(videos, photos)
            .into()
    }

    /// A button of the bar.
    pub fn selection_act(&mut self, action: &str, x: f32, y: f32) {
        if !self.can_pick() {
            return;
        }
        let picked = self.picked_in_order();
        if action == "clear" {
            self.clear_selection();
            return;
        }
        if picked.is_empty() {
            return;
        }
        let found = model::in_history(&picked, &self.selection.in_history.borrow());
        let target = Target::Selection(picked);
        match action {
            "playlist" => {
                let items = self.selection_playlist_items();
                self.open_menu_at(target, items, x, y);
            }
            "trash" => {
                let items = self.selection_trash_question(&target);
                self.open_menu_at(target, items, x, y);
            }
            "play-next" => self.selection_menu_action(MenuAction::PlayNext, 0, &target),
            "queue" => self.selection_menu_action(MenuAction::Queue, 0, &target),
            "favorite" => self.selection_menu_action(MenuAction::Favorite, 0, &target),
            "history" => self.remove_history_in_background(found),
            // The videos in the order they were picked, not the order the page shows.
            "join" => {
                let order: Vec<PathBuf> = self
                    .selection
                    .picked
                    .borrow()
                    .in_pick_order()
                    .into_iter()
                    .filter(|(_, k)| *k == Kind::Video)
                    .map(|(p, _)| p)
                    .collect();
                self.join_open(order);
            }
            // The picked photos, each saved smaller as a copy (the videos are left out).
            "resize" => {
                let Target::Selection(picked) = target else {
                    return;
                };
                let photos = picked
                    .into_iter()
                    .filter(|(_, k)| *k == Kind::Photo)
                    .map(|(p, _)| p)
                    .collect();
                self.photo_export_paths(photos);
            }
            _ => {}
        }
    }

    /// Opens the menu at a place of the window with `items` for `target` (a button of the bar).
    fn open_menu_at(&mut self, target: Target, items: Vec<ContextItem>, x: f32, y: f32) {
        self.end_inline_rename();
        self.menu_input = None;
        let ui = self.ui();
        ui.set_menu_x(x);
        ui.set_menu_y(y);
        self.reopen_menu(target, items);
    }

    /// The playlists to put the picked videos in, and a new one. No ticks: whether each of
    /// them is in a playlist would mean reading every file now.
    fn selection_playlist_items(&self) -> Vec<ContextItem> {
        let names = self.with_home(|h| {
            h.playlists
                .iter()
                .map(|p| (p.id, p.name.clone()))
                .collect::<Vec<_>>()
        });
        playlist_rows(&names)
    }

    /// The question before the trash: how many, with "Cancel" first.
    fn selection_trash_question(&self, target: &Target) -> Vec<ContextItem> {
        let Target::Selection(picked) = target else {
            return Vec::new();
        };
        let (videos, photos) = kind_counts(picked);
        let ui = self.ui();
        let question = ui
            .global::<Strings>()
            .invoke_picked_trash_question(videos as i32, photos as i32);
        trash_rows(question.as_str())
    }

    /// Runs a menu row chosen for several picked files.
    pub(super) fn selection_menu_action(&mut self, action: MenuAction, arg: i32, target: &Target) {
        let Target::Selection(picked) = target else {
            return;
        };
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        let (videos, photos) = model::videos_of(picked);
        match action {
            MenuAction::Playlists => {
                let items = self.selection_playlist_items();
                self.reopen_menu(target.clone(), items);
            }
            MenuAction::Playlist => {
                let id = i64::from(arg);
                let name = self.with_home(|h| {
                    h.playlists
                        .iter()
                        .find(|p| p.id == id)
                        .map(|p| p.name.clone())
                });
                if let Some(name) = name {
                    self.add_videos_to_playlist(id, name, videos, photos);
                }
            }
            MenuAction::NewPlaylist => {
                self.menu_input = Some(super::menu::Input::NewPlaylistFor(picked.clone()));
                self.reopen_menu(
                    target.clone(),
                    vec![
                        heading_row(MenuAction::NewPlaylist),
                        field_row(MenuAction::NamePlaylist, ""),
                    ],
                );
            }
            MenuAction::PlayNext | MenuAction::Queue => {
                let current = self.current_path();
                // Songs go to the music player's Up next, never to the videos' queue (D-083).
                let (songs, videos): (Vec<PathBuf>, Vec<PathBuf>) = videos
                    .into_iter()
                    .filter(|p| current.as_ref() != Some(p))
                    .partition(|p| crate::folder::is_audio_file(p));
                if action == MenuAction::PlayNext {
                    self.music_play_next(&songs);
                } else {
                    for song in &songs {
                        self.music_add(song);
                    }
                }
                if videos.is_empty() || !self.has_player() {
                    return;
                }
                let next = action == MenuAction::PlayNext;
                queue_videos(&mut self.queue, &videos, next);
                for p in &videos {
                    self.ensure_thumb(p);
                }
                self.note(strings.invoke_picked_queued(videos.len() as i32, next, photos as i32));
                self.sync();
            }
            MenuAction::Favorite => self.favorite_picked(picked.clone()),
            // Every picked file goes in; the ones without a history entry are left alone.
            MenuAction::RemoveHistory => {
                self.remove_history_in_background(picked.iter().map(|(p, _)| p.clone()).collect());
            }
            MenuAction::CopyPath => {
                let text = picked
                    .iter()
                    .map(|(p, _)| p.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("\n");
                self.copy_text(text, strings.get_paths_copied());
            }
            MenuAction::Reveal => {
                let paths: Vec<PathBuf> = picked.iter().map(|(p, _)| p.clone()).collect();
                let same = paths
                    .first()
                    .and_then(|f| f.parent())
                    .is_some_and(|dir| paths.iter().all(|p| p.parent() == Some(dir)));
                if same {
                    self.reveal(&paths[0]);
                } else if let Some(dir) = model::common_folder(&paths) {
                    crate::spawn::named("vuna-reveal", move || {
                        if let Err(e) = opener::open(&dir) {
                            tracing::warn!("open {}: {e}", dir.display());
                        }
                    });
                }
            }
            MenuAction::Trash => {
                let items = self.selection_trash_question(target);
                self.reopen_menu(target.clone(), items);
            }
            MenuAction::TrashConfirm => {
                let paths = picked.iter().map(|(p, _)| p.clone()).collect();
                self.selection.picked.borrow_mut().clear();
                self.publish_selection();
                self.trash_in_background(paths);
            }
            _ => {}
        }
    }

    /// The fingerprints the page already knows for these files.
    fn known_media_of(&self, paths: &[PathBuf]) -> HashMap<PathBuf, MediaId> {
        let wanted: std::collections::HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
        self.with_home(|home| {
            self.pick_cards(home)
                .into_iter()
                .filter(|e| wanted.contains(e.path.as_path()))
                .filter_map(|e| Some((e.path.clone(), e.media.clone()?)))
                .collect()
        })
    }

    /// A worker that finds the fingerprints of `videos` (reading a few MB of each the page has
    /// none for yet), remembers where each is and runs `then` with them; the window hears back.
    fn with_media_in_background(
        &self,
        videos: Vec<PathBuf>,
        then: impl FnOnce(&vuna_library::Library, Vec<MediaId>) -> Option<Done> + Send + 'static,
    ) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let known = self.known_media_of(&videos);
        let done = self.selection.done.clone();
        let ui = self.ui.clone();
        crate::spawn::named("vuna-picked", move || {
            let mut media = Vec::with_capacity(videos.len());
            for p in &videos {
                let Some(id) = media_or_fingerprint(&known, p) else {
                    continue;
                };
                if let Err(e) = super::menu::remember_path(&lib, &id, p) {
                    tracing::warn!("remember_path: {e}");
                }
                media.push(id);
            }
            if let Some(d) = then(&lib, media) {
                done.locked().push(d);
                super::notify::tick(&ui);
            }
        });
    }

    /// Adds the picked videos to playlist `id`, in the page's order; those already in it stay
    /// where they are. Photos are not put in (playlists list videos).
    pub(super) fn add_videos_to_playlist(
        &self,
        id: i64,
        name: String,
        videos: Vec<PathBuf>,
        photos: usize,
    ) {
        if videos.is_empty() {
            return;
        }
        self.with_media_in_background(videos, move |lib, media| {
            match lib.add_many_to_playlist(id, &media) {
                Ok(added) => Some(Done::Playlist {
                    name,
                    added,
                    already: media.len() - added,
                    photos,
                }),
                Err(e) => {
                    tracing::warn!("add_many_to_playlist: {e}");
                    None
                }
            }
        });
    }

    /// Looks for every video `query` matches under `filter` (not only the rows the page lists),
    /// on a worker, and hands them to the playlist named `name` when it is done.
    pub(super) fn save_search_in_background(
        &self,
        name: String,
        query: String,
        filter: vuna_library::SearchFilter,
    ) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let roots = self.saved_dirs();
        let done = self.selection.done.clone();
        let ui = self.ui.clone();
        crate::spawn::named("vuna-search-save", move || {
            let videos = crate::search::video_paths(
                &lib,
                &query,
                &filter,
                &roots,
                crate::search::SAVE_LIMIT,
            );
            done.locked().push(Done::SearchFound { name, videos });
            super::notify::tick(&ui);
        });
    }

    /// Stars the picked files, videos and photos alike, on a worker: each one's fingerprint (a
    /// few MB at most) is read there, and its path remembered so the favorites list can show it
    /// (a photo as a photo, without a history entry).
    pub(super) fn favorite_picked(&self, picked: Vec<(PathBuf, Kind)>) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        if picked.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = picked.iter().map(|(p, _)| p.clone()).collect();
        let known = self.known_media_of(&paths);
        let done = self.selection.done.clone();
        let ui = self.ui.clone();
        crate::spawn::named("vuna-picked", move || {
            let mut count = 0;
            for (path, kind) in &picked {
                let _reading = crate::volumes::read_guard(path);
                let Some(id) = media_or_fingerprint(&known, path) else {
                    continue;
                };
                let remembered = match kind {
                    Kind::Video => super::menu::remember_path(&lib, &id, path),
                    Kind::Photo => super::menu::remember_photo_path(&lib, &id, path),
                };
                match remembered.and_then(|()| lib.set_favorite(&id, true)) {
                    Ok(()) => count += 1,
                    Err(e) => tracing::warn!("set_favorite: {e}"),
                }
            }
            done.locked().push(Done::Favorites { count });
            super::notify::tick(&ui);
        });
    }

    /// Moves the files to the OS trash on a worker: never one that is open in a tab or on a
    /// removable drive, and never for good (see `dupes::TrashCan`).
    pub(crate) fn trash_in_background(&self, paths: Vec<PathBuf>) {
        let done = self.selection.done.clone();
        let ui = self.ui.clone();
        crate::spawn::named("vuna-trash", move || {
            use vuna_library::Trasher;
            let plan = model::trash_plan(
                &paths,
                crate::volumes::is_removable_path,
                |p| crate::dupes::get().is_open(p),
                Path::exists,
            );
            let mut kept = plan.removable + plan.open + plan.missing;
            let at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64);
            let mut sent = Vec::with_capacity(plan.send.len());
            for p in plan.send {
                match crate::dupes::TrashCan.send_to_trash(&p) {
                    Ok(()) => sent.push(p),
                    Err(e) => {
                        tracing::warn!("trash {}: {e}", p.display());
                        kept += 1;
                    }
                }
            }
            done.locked().push(Done::Trashed { sent, kept, at });
            super::notify::tick(&ui);
        });
    }

    /// Says what the workers finished, and tidies up after the trash.
    fn finish_selection_jobs(&mut self) {
        let finished: Vec<Done> = std::mem::take(&mut *self.selection.done.locked());
        if finished.is_empty() {
            return;
        }
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        for d in finished {
            match d {
                Done::Playlist {
                    name,
                    added,
                    already,
                    photos,
                } => {
                    self.note(strings.invoke_picked_to_playlist(
                        name.into(),
                        added as i32,
                        already as i32,
                        photos as i32,
                    ));
                    // The playlist's count in the sidebar, and a mix list that was saved.
                    self.refresh_history();
                }
                Done::SearchFound { name, videos } => {
                    if videos.is_empty() {
                        self.note_requested(strings.get_search_not_saved());
                    } else {
                        self.save_found_videos(&name, videos);
                    }
                }
                Done::Favorites { count } => {
                    self.photo_favorite.mark_stale();
                    self.note(match count {
                        0 => continue,
                        1 => strings.get_favorited(),
                        n => strings.invoke_picked_favorited(n as i32),
                    });
                }
                Done::Trashed { sent, kept, at } => {
                    for p in &sent {
                        self.forget_photo_in_viewers(p);
                    }
                    crate::dupes::get().remove(&sent);
                    *self.folder.locked() = None;
                    let text = if kept == 0 && sent.len() == 1 {
                        strings.get_trashed_one()
                    } else {
                        strings.invoke_picked_trashed(sent.len() as i32, kept as i32)
                    };
                    if sent.is_empty() {
                        self.note_error(text);
                    } else if crate::dupes::CAN_PUT_BACK {
                        self.offer_put_back(text, sent, at);
                    } else {
                        self.note(text);
                    }
                }
                Done::PutBack { back, failed } => {
                    *self.folder.locked() = None;
                    self.refresh_history();
                    if back.is_empty() {
                        self.note_error(strings.get_put_back_failed());
                    } else if failed > 0 {
                        self.note(strings.invoke_put_back_some(back.len() as i32, failed as i32));
                    } else {
                        self.note(strings.get_put_back());
                    }
                }
                Done::HistoryRemoved(removed) => {
                    if !removed.is_empty() {
                        self.offer_undo(removed);
                    }
                }
                Done::HistoryRestored(count) => {
                    self.note(strings.invoke_history_restored(count as i32));
                }
            }
        }
        // What is picked may have gained or lost its history entry.
        if !self.selection.picked.borrow().is_empty() {
            self.publish_selection();
        }
        self.refresh_history();
    }

    /// Takes the picked or given files out of the history on a worker (their entry and resume
    /// position only: the files, favorites, bookmarks and playlists are not touched), and says
    /// how many went, with "undo".
    pub(super) fn remove_history_in_background(&self, paths: Vec<PathBuf>) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        if paths.is_empty() {
            return;
        }
        let done = self.selection.done.clone();
        let ui = self.ui.clone();
        crate::spawn::named("vuna-history", move || {
            match lib.remove_paths_from_history(&paths) {
                Ok(removed) => {
                    done.locked().push(Done::HistoryRemoved(removed));
                    super::notify::tick(&ui);
                }
                Err(e) => tracing::warn!("remove_paths_from_history: {e}"),
            }
        });
    }

    /// Shows the note for files moved to the trash, with "undo" for a few seconds
    /// (`HistoryUndo`); the files are put back from the trash if it is pressed.
    fn offer_put_back(&self, text: slint::SharedString, sent: Vec<PathBuf>, at: i64) {
        *self.selection.undo.borrow_mut() = None;
        *self.selection.trashed.borrow_mut() = Some((sent, at));
        let ui = self.ui();
        let g = ui.global::<HistoryUndo>();
        g.set_text(text);
        g.set_hold(5000);
        g.set_serial(g.get_serial().wrapping_add(1));
    }

    /// Delete: what is picked goes to the trash at once, with an "undo" note. False when
    /// nothing is picked on the page in front (the key then does what it did before).
    pub fn trash_selection_now(&mut self) -> bool {
        if !self.can_pick() || self.overlay_exists() || self.selection.picked.borrow().is_empty() {
            return false;
        }
        let paths: Vec<PathBuf> = self.picked_in_order().into_iter().map(|(p, _)| p).collect();
        self.selection.picked.borrow_mut().clear();
        self.publish_selection();
        self.trash_in_background(paths);
        true
    }

    /// The right-click menu's trash on one card of a folder page: the same as Delete on it.
    pub(super) fn trash_file_now(&mut self, path: &Path) -> bool {
        let row = self.with_home(|h| h.page_videos.iter().position(|e| e.path == path));
        match row {
            Some(row) if self.pick_only_at(row) => self.trash_selection_now(),
            _ => false,
        }
    }

    /// "Undo" on the note: whatever the note was about comes back.
    fn undo_last_removal(&mut self) {
        let trashed = self.selection.trashed.borrow_mut().take();
        let Some((paths, at)) = trashed else {
            self.undo_history_removal();
            return;
        };
        let done = self.selection.done.clone();
        let ui = self.ui.clone();
        crate::spawn::named("vuna-put-back", move || {
            // The clock of the trash may be a second off from ours.
            let (back, failed) = crate::dupes::put_back(&paths, at - 2);
            done.locked().push(Done::PutBack { back, failed });
            super::notify::tick(&ui);
        });
    }

    /// Keeps what a removal took out and shows the note with "undo" (`HistoryUndo`).
    pub(super) fn offer_undo(&self, removed: vuna_library::RemovedHistory) {
        *self.selection.trashed.borrow_mut() = None;
        let ui = self.ui();
        let text = ui
            .global::<Strings>()
            .invoke_history_removed(removed.len() as i32);
        *self.selection.undo.borrow_mut() = Some(removed);
        let g = ui.global::<HistoryUndo>();
        g.set_text(text);
        g.set_hold(7000);
        g.set_serial(g.get_serial().wrapping_add(1));
    }

    /// "Undo" on the note: puts the entries back, as they were.
    fn undo_history_removal(&mut self) {
        let removed = self.selection.undo.borrow_mut().take();
        let (Some(removed), Some(lib)) = (removed, self.library.clone()) else {
            return;
        };
        let done = self.selection.done.clone();
        let ui = self.ui.clone();
        crate::spawn::named("vuna-history", move || {
            match lib.restore_history(&removed) {
                Ok(count) => {
                    done.locked().push(Done::HistoryRestored(count));
                    super::notify::tick(&ui);
                }
                Err(e) => tracing::warn!("restore_history: {e}"),
            }
        });
    }

    /// A picked card carried onto a sidebar playlist: every picked video goes in.
    pub(super) fn drop_selection_on_playlist(&self, path: &Path, id: i64, name: &str) -> bool {
        if !self.can_pick() {
            return false;
        }
        let picked = {
            let p = self.selection.picked.borrow();
            if !p.contains(path) || p.len() < 2 {
                return false;
            }
            drop(p);
            self.picked_in_order()
        };
        let (videos, photos) = model::videos_of(&picked);
        self.add_videos_to_playlist(id, name.to_owned(), videos, photos);
        true
    }

    /// The files a picked card carries out of the window (copies only, D-046): all that are
    /// picked, when it is one of several.
    pub(super) fn carried_selection(&self, path: &Path) -> Option<Vec<PathBuf>> {
        if !self.can_pick() {
            return None;
        }
        {
            let p = self.selection.picked.borrow();
            if !p.contains(path) || p.len() < 2 {
                return None;
            }
        }
        Some(
            self.picked_in_order()
                .into_iter()
                .map(|(p, _)| p)
                .filter(|p| p.is_file())
                .collect(),
        )
    }
}

/// How many videos and photos are picked.
fn kind_counts(picked: &[(PathBuf, Kind)]) -> (usize, usize) {
    picked.iter().fold((0, 0), |(v, p), (_, k)| match k {
        Kind::Video => (v + 1, p),
        Kind::Photo => (v, p + 1),
    })
}

/// The fingerprint the page already knew for `path`, or else one read from the file (a few MB at
/// most). A file that cannot be read is logged and left out.
fn media_or_fingerprint(known: &HashMap<PathBuf, MediaId>, path: &Path) -> Option<MediaId> {
    if let Some(id) = known.get(path) {
        return Some(id.clone());
    }
    match vuna_library::fingerprint(path) {
        Ok(id) => Some(id),
        Err(e) => {
            tracing::warn!("fingerprint {}: {e}", path.display());
            None
        }
    }
}

/// `videos` into the queue: after what is queued, or (`next`) before it, in their order. One
/// already queued moves to its new place.
pub(super) fn queue_videos(
    queue: &mut std::collections::VecDeque<PathBuf>,
    videos: &[PathBuf],
    next: bool,
) {
    queue.retain(|q| !videos.contains(q));
    if next {
        for p in videos.iter().rev() {
            queue.push_front(p.clone());
        }
    } else {
        queue.extend(videos.iter().cloned());
    }
}

/// The rows of the menu for several picked files: what fits the kinds picked, nothing that is
/// only for one file (rename, open, info).
fn selection_rows(caption: &str, offer: &model::Offer) -> Vec<ContextItem> {
    let mut items = vec![caption_row(caption)];
    if offer.playlist.is_none() {
        items.push(item_row(MenuAction::Playlists));
    }
    if offer.queue.is_none() {
        items.push(item_row(MenuAction::PlayNext));
        items.push(item_row(MenuAction::Queue));
    }
    // Photos can be starred as videos can.
    items.push(item_row(MenuAction::Favorite));
    items.push(after_line_row(MenuAction::CopyPath));
    items.push(item_row(MenuAction::Reveal));
    // The history and the trash are the two ways to be rid of a card: one group.
    if offer.history {
        items.push(after_line_row(MenuAction::RemoveHistory));
        items.push(item_row(MenuAction::Trash));
    } else {
        items.push(after_line_row(MenuAction::Trash));
    }
    items
}

/// The playlists by name, and "New playlist".
fn playlist_rows(playlists: &[(i64, String)]) -> Vec<ContextItem> {
    let mut items: Vec<ContextItem> = playlists
        .iter()
        .map(|(id, name)| ContextItem {
            text: name.as_str().into(),
            arg: *id as i32,
            ..item_row(MenuAction::Playlist)
        })
        .collect();
    items.push(if items.is_empty() {
        item_row(MenuAction::NewPlaylist)
    } else {
        after_line_row(MenuAction::NewPlaylist)
    });
    items
}

/// The question before the trash, with "Cancel" first so that the click that asked cannot
/// answer it.
fn trash_rows(question: &str) -> Vec<ContextItem> {
    vec![
        ContextItem {
            text: question.into(),
            ..heading_row(MenuAction::AskTrash)
        },
        item_row(MenuAction::Cancel),
        after_line_row(MenuAction::TrashConfirm),
    ]
}

fn item_row(action: MenuAction) -> ContextItem {
    ContextItem {
        action: action.as_str().into(),
        ..Default::default()
    }
}

fn after_line_row(action: MenuAction) -> ContextItem {
    ContextItem {
        separator: true,
        ..item_row(action)
    }
}

fn heading_row(action: MenuAction) -> ContextItem {
    ContextItem {
        kind: 1,
        ..item_row(action)
    }
}

fn field_row(action: MenuAction, text: &str) -> ContextItem {
    ContextItem {
        kind: 2,
        text: text.into(),
        ..item_row(action)
    }
}

/// A one-line heading with its own text.
fn caption_row(text: &str) -> ContextItem {
    ContextItem {
        kind: 3,
        text: text.into(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actions(items: &[ContextItem]) -> Vec<String> {
        items.iter().map(|i| i.action.to_string()).collect()
    }

    #[test]
    fn the_menu_for_several_has_no_row_for_one_file_only() {
        let items = selection_rows("3", &model::offer(2, 1, true, 0));
        let a = actions(&items);
        for want in [
            "playlists",
            "play-next",
            "queue",
            "favorite",
            "copy-path",
            "reveal",
            "trash",
        ] {
            assert!(a.contains(&want.to_owned()), "{want} missing");
        }
        for single in [
            "rename-file",
            "play",
            "play-new-tab",
            "open-photo",
            "photo-info",
            "copy-name",
            "copy-image",
            "locations",
        ] {
            assert!(!a.contains(&single.to_owned()), "{single} is for one file");
        }
        // Nothing that deletes for good.
        assert!(!a.iter().any(|x| x.contains("delete")));
        assert_eq!(items[0].kind, 3);
        assert_eq!(items[0].text, "3");
    }

    #[test]
    fn photos_alone_get_no_video_rows_and_nothing_playing_no_queue() {
        let photos = actions(&selection_rows("", &model::offer(0, 4, true, 0)));
        for video_only in ["playlists", "play-next", "queue"] {
            assert!(!photos.contains(&video_only.to_owned()));
        }
        // Photos are favorites like videos, with or without videos among the picked.
        assert!(photos.contains(&"favorite".to_owned()));
        assert!(photos.contains(&"trash".to_owned()));
        let idle = actions(&selection_rows("", &model::offer(3, 0, false, 0)));
        assert!(idle.contains(&"playlists".to_owned()));
        assert!(!idle.contains(&"queue".to_owned()) && !idle.contains(&"play-next".to_owned()));
    }

    #[test]
    fn the_history_row_comes_only_with_a_picked_card_in_the_history_and_sits_by_the_trash() {
        let with = actions(&selection_rows("", &model::offer(2, 1, true, 1)));
        let at = |a: &[String], name: &str| a.iter().position(|x| x == name).unwrap();
        assert_eq!(at(&with, "remove-history") + 1, at(&with, "trash"));
        let without = actions(&selection_rows("", &model::offer(2, 1, true, 0)));
        assert!(!without.contains(&"remove-history".to_owned()));
        // Photos alone can have one too (a photo that was viewed), with no video rows.
        let photos = actions(&selection_rows("", &model::offer(0, 3, true, 3)));
        assert!(photos.contains(&"remove-history".to_owned()));
        assert!(!photos.contains(&"queue".to_owned()));
        // It never deletes a file: the menu has no row that does.
        assert!(!with.iter().any(|x| x.contains("delete")));
    }

    #[test]
    fn the_trash_question_puts_cancel_first() {
        let items = trash_rows("Move 3?");
        assert_eq!(actions(&items), ["ask-trash", "cancel", "trash-confirm"]);
        assert_eq!(items[0].kind, 1);
        assert_eq!(items[0].text, "Move 3?");
        assert!(items[2].separator);
    }

    #[test]
    fn the_playlist_picker_lists_every_playlist_unticked_and_a_new_one() {
        let items = playlist_rows(&[(4, "Trip".into()), (9, "Later".into())]);
        assert_eq!(actions(&items), ["playlist", "playlist", "new-playlist"]);
        assert_eq!((items[0].arg, items[0].text.as_str()), (4, "Trip"));
        assert!(items.iter().all(|i| !i.checked));
        assert!(items[2].separator);
        let none = playlist_rows(&[]);
        assert_eq!(actions(&none), ["new-playlist"]);
        assert!(!none[0].separator);
    }

    #[test]
    fn queued_videos_keep_their_order_and_move_if_already_queued() {
        let p = |s: &str| PathBuf::from(s);
        let mut q: std::collections::VecDeque<PathBuf> = [p("/x"), p("/b")].into_iter().collect();
        queue_videos(&mut q, &[p("/a"), p("/b")], true);
        assert_eq!(Vec::from(q.clone()), [p("/a"), p("/b"), p("/x")]);
        queue_videos(&mut q, &[p("/c"), p("/a")], false);
        assert_eq!(Vec::from(q), [p("/b"), p("/x"), p("/c"), p("/a")]);
    }

    /// A card asks the window whether its file is picked; the answer follows `rev`, the list
    /// and the page, and nothing is kept per card.
    #[test]
    fn a_card_asks_whether_its_file_is_picked() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        let g = ui.global::<Selection>();
        let picked = Rc::new(RefCell::new(std::collections::HashSet::<String>::new()));
        let p = picked.clone();
        g.on_has(move |path, _| p.borrow().contains(path.as_str()));
        assert!(!g.invoke_on("/v/a.mp4".into(), -2));
        g.set_enabled(true);
        g.set_count(1);
        picked.borrow_mut().insert("/v/a.mp4".into());
        g.set_rev(g.get_rev() + 1);
        assert!(g.invoke_on("/v/a.mp4".into(), -2));
        assert!(g.invoke_picking(-2));
        // Another list of the page (Home's rows), another file, another page.
        assert!(!g.invoke_on("/v/a.mp4".into(), -1));
        assert!(!g.invoke_on("/v/b.mp4".into(), -2));
        // Home picks its own rows (the recent row, the next episodes, the folder rows) and
        // not the grid; the Library page its two strips; the queue strip never.
        g.set_mode(1);
        for list in [-1, -4, 0, 3] {
            assert!(g.invoke_can(list), "{list}");
        }
        for list in [-2, -3, -10, -12, -100] {
            assert!(!g.invoke_can(list), "{list}");
        }
        assert!(!g.invoke_on("/v/a.mp4".into(), -2));
        assert!(g.invoke_on("/v/a.mp4".into(), -4));
        g.set_mode(2);
        for list in [-1, -2] {
            assert!(g.invoke_can(list), "{list}");
        }
        for list in [-3, -4, 0] {
            assert!(!g.invoke_can(list), "{list}");
        }
        g.set_mode(0);
        g.set_enabled(false);
        assert!(!g.invoke_on("/v/a.mp4".into(), -2));
        assert!(!g.invoke_can(-2));
    }

    #[test]
    fn the_notes_say_how_many_went_in_and_what_was_left_out() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        let s = ui.global::<Strings>();
        let all = s.invoke_picked_to_playlist("Trip".into(), 12, 3, 2);
        for part in ["12", "Trip", "3", "2"] {
            assert!(all.contains(part), "{all}");
        }
        let plain = s.invoke_picked_to_playlist("Trip".into(), 5, 0, 0);
        assert!(plain.contains('5') && plain.contains("Trip"));
        // Nothing new: no count of added ones.
        let none = s.invoke_picked_to_playlist("Trip".into(), 0, 7, 0);
        assert!(none.contains("Trip") && !none.contains('7'), "{none}");
        assert!(s.invoke_picked_trashed(4, 1).contains('4'));
        assert!(s.invoke_picked_queued(3, true, 0).contains('3'));
        assert!(s.invoke_picked_summary(2, 5).contains('5'));
        assert!(s.invoke_history_removed(3).contains('3'));
        assert!(s.invoke_history_restored(3).contains('3'));
    }

    #[test]
    fn only_the_listing_pages_can_pick() {
        assert!(pickable_page(&Page::Folder(PathBuf::from("/v"))));
        assert!(pickable_page(&Page::History));
        assert!(pickable_page(&Page::Favorites));
        assert!(pickable_page(&Page::Playlist(3)));
        assert!(pickable_page(&Page::Search(
            "a".into(),
            vuna_library::SearchFilter::default()
        )));
        assert!(pickable_page(&Page::Home));
        assert!(pickable_page(&Page::Library));
        assert!(!pickable_page(&Page::Duplicates));
    }
}
