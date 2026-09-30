//! Right-click menus: what was clicked, which actions apply to it, and running the chosen one.
//! The labels and icons are in `context.slint` (translated there); Rust only picks actions.

use super::App;
use crate::home::Page;
use crate::{ContextItem, Strings};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::path::PathBuf;
use std::time::Duration;
use vuna_core::{Clock, MediaId, PlayerCommand, SeekTarget, TabId};

/// What a menu was opened on, by identity rather than by row: lists can change while the
/// menu is open (a download finishing in the folder, thumbnails arriving), and an action must
/// never land on a different item.
#[derive(Clone, Debug)]
pub enum Target {
    /// The playing video, at the moment that was right-clicked.
    Video {
        time: f64,
    },
    /// A card or row on Home: `section` as in [`App::home_video`].
    HomeVideo {
        section: i32,
        /// Its card, for renaming in place (see CardEdit).
        index: usize,
        path: PathBuf,
    },
    /// A folder section on Home.
    HomeFolder(PathBuf),
    /// Side panel rows: a file in the same folder, a chapter, a queued video.
    PanelFile(PathBuf),
    Chapter {
        time: f64,
        bookmark: Option<i64>,
    },
    Queued(PathBuf),
    Tab(TabId),
    /// A browse tab in the strip (D-056).
    BrowseTab(TabId),
    /// A folder in the sidebar tree.
    Tree(PathBuf),
    /// A playlist in the sidebar.
    Playlist(i64),
    /// The sidebar's "add a folder" button: the suggested folders it offered.
    AddFolder(Vec<PathBuf>),
    /// The folder button of the icon rail: the saved folders it listed.
    RailFolders(Vec<PathBuf>),
    /// The playlist button of the icon rail: the playlists it listed.
    RailPlaylists(Vec<i64>),
    /// The + next to "Playlists": a name for a new, empty playlist.
    CreatePlaylist,
    /// A copy on the duplicates page (D-069).
    DupeCopy(PathBuf),
}

/// What the text typed into the menu is for.
#[derive(Clone, Debug)]
pub enum Input {
    /// A new playlist, with the video to put in it first.
    NewPlaylist(Option<PathBuf>),
    RenamePlaylist(i64),
    /// A new name for this video file (the extension is kept unless another one is typed).
    RenameFile(PathBuf),
}

fn item(action: &str) -> ContextItem {
    ContextItem {
        action: action.into(),
        ..Default::default()
    }
}

fn heading(action: &str) -> ContextItem {
    ContextItem {
        kind: 1,
        ..item(action)
    }
}

fn field(action: &str, text: &str) -> ContextItem {
    ContextItem {
        kind: 2,
        text: text.into(),
        ..item(action)
    }
}

/// "Move up" / "Move down" for the item at `at` of `count`, where it can move.
fn move_items(at: Option<usize>, count: usize) -> Vec<ContextItem> {
    let Some(at) = at else { return Vec::new() };
    let mut items = Vec::new();
    if at > 0 {
        items.push(item("move-up"));
    }
    if at + 1 < count {
        items.push(item("move-down"));
    }
    items
}

/// An item with a divider above it.
fn after_line(action: &str) -> ContextItem {
    ContextItem {
        separator: true,
        ..item(action)
    }
}

impl App {
    /// Called when an element asks for its menu (`kind` and `a`/`b` as sent by the UI). `x`, `y`
    /// are window coordinates of the click.
    pub fn open_menu(&mut self, kind: &str, a: i32, b: i32, x: f32, y: f32) {
        let index = usize::try_from(b).unwrap_or(usize::MAX);
        let first = usize::try_from(a).unwrap_or(usize::MAX);
        let target = match kind {
            "video" => Target::Video {
                time: self.state().position,
            },
            // The Library page's queue strip: the same actions as the queue panel.
            "item" if a == -3 => match self.queue.get(index) {
                Some(p) => Target::Queued(p.clone()),
                None => return,
            },
            "item" => match self.home_video(a, index) {
                Some(path) => Target::HomeVideo {
                    section: a,
                    index,
                    path,
                },
                None => return,
            },
            "dupe-copy" => match self.dupe_copy_path(first, index) {
                Some(path) => Target::DupeCopy(path),
                None => return,
            },
            "home-folder" => match self.home.lock().unwrap().folders.get(first) {
                Some(f) => Target::HomeFolder(f.path.clone()),
                None => return,
            },
            "panel" => match a {
                0 => match self.siblings().0.get(index) {
                    Some(p) => Target::PanelFile(p.clone()),
                    None => return,
                },
                1 => match self.tab().markers().get(index) {
                    Some(m) => Target::Chapter {
                        time: m.time,
                        bookmark: m.bookmark,
                    },
                    None => return,
                },
                _ => match self.queue.get(index) {
                    Some(p) => Target::Queued(p.clone()),
                    None => return,
                },
            },
            // The strip names tabs by id (see `view::sync_tabs`).
            "tab" => match self.open_tab_by_id(a as TabId) {
                Some(i) => Target::Tab(self.tabs[i].id),
                None if self.browse.iter().any(|t| t.id == a as TabId) => {
                    Target::BrowseTab(a as TabId)
                }
                None => return,
            },
            "tree" => match self.tree_rows.borrow().get(first) {
                Some(p) => Target::Tree(p.clone()),
                None => return,
            },
            // A subfolder tile on a folder page: the same actions as in the tree.
            "subfolder" => match self.home.lock().unwrap().page_folders.get(first) {
                Some(f) => Target::Tree(f.path.clone()),
                None => return,
            },
            "playlist" => match self.playlist_at(first) {
                Some(id) => Target::Playlist(id),
                None => return,
            },
            // The more button on a playlist's page.
            "this-playlist" => match self.page {
                Page::Playlist(id) => Target::Playlist(id),
                _ => return,
            },
            "add-folder" => {
                let suggested: Vec<PathBuf> = self
                    .home
                    .lock()
                    .unwrap()
                    .suggested
                    .iter()
                    .map(|(p, _)| p.clone())
                    .collect();
                // Nothing left to suggest: straight to the folder picker.
                if suggested.is_empty() {
                    self.add_folder_dialog();
                    return;
                }
                Target::AddFolder(suggested)
            }
            "rail-playlists" => Target::RailPlaylists(
                self.home
                    .lock()
                    .unwrap()
                    .playlists
                    .iter()
                    .map(|p| p.id)
                    .collect(),
            ),
            "create-playlist" => Target::CreatePlaylist,
            "rail-folders" => Target::RailFolders(
                self.home
                    .lock()
                    .unwrap()
                    .saved
                    .iter()
                    .map(|(p, _)| p.clone())
                    .collect(),
            ),
            _ => return,
        };
        let items = self.menu_items(&target);
        if items.is_empty() {
            return;
        }
        self.menu_input = match target {
            Target::CreatePlaylist => Some(Input::NewPlaylist(None)),
            _ => None,
        };
        let ui = self.ui();
        ui.set_menu_items(ModelRc::new(VecModel::from(items)));
        ui.set_menu_x(x);
        ui.set_menu_y(y);
        ui.set_menu_open(true);
        self.menu_target = Some(target);
    }

    /// The file or folder a target refers to, if any.
    fn target_path(&self, target: &Target) -> Option<PathBuf> {
        match target {
            Target::Video { .. } => self.current_path(),
            Target::HomeVideo { path, .. }
            | Target::HomeFolder(path)
            | Target::PanelFile(path)
            | Target::Queued(path)
            | Target::DupeCopy(path)
            | Target::Tree(path) => Some(path.clone()),
            Target::Tab(id) => self.tab_by_id(*id).and_then(|i| self.tabs[i].path.clone()),
            Target::Chapter { .. }
            | Target::Playlist(_)
            | Target::BrowseTab(_)
            | Target::AddFolder(_)
            | Target::RailFolders(_)
            | Target::RailPlaylists(_)
            | Target::CreatePlaylist => None,
        }
    }

    fn tab_by_id(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// The fingerprint of a file, from what we already know or computed now (a few MB read:
    /// only for an action the user chose, never just to show a menu).
    fn media_of(&self, path: &std::path::Path) -> Option<MediaId> {
        self.known_media(path)
            .or_else(|| vuna_library::fingerprint(path).ok())
    }

    /// The fingerprint if a tab, Home or the side panel already computed it.
    fn known_media(&self, path: &std::path::Path) -> Option<MediaId> {
        if let Some(t) = self
            .tabs
            .iter()
            .find(|t| t.path.as_deref() == Some(path) && t.media.is_some())
        {
            return t.media.clone();
        }
        {
            let mut home = self.home.lock().unwrap();
            if let Some(e) = home
                .all_entries_mut()
                .find(|e| e.path == path && e.media.is_some())
            {
                return e.media.clone();
            }
        }
        self.sibling_thumbs
            .lock()
            .unwrap()
            .get(path)
            .and_then(|e| e.media.clone())
    }

    /// For the menu's label: a file on a slow drive must not freeze the menu, so a file whose
    /// fingerprint isn't known yet counts as not starred (it can't be starred without one).
    fn is_favorite(&self, path: &std::path::Path) -> bool {
        match (&self.library, self.known_media(path)) {
            (Some(lib), Some(id)) => lib.is_favorite(&id).unwrap_or(false),
            _ => false,
        }
    }

    /// For the menu's label, like [`App::is_favorite`], but also by path: a folder page's files
    /// have no fingerprint until their thumbnail is made, and the path of a marked video is
    /// remembered when it is marked.
    fn is_not_interested(&self, path: &std::path::Path) -> bool {
        let Some(lib) = &self.library else {
            return false;
        };
        let marked = crate::home::NotInterested::load(lib);
        self.known_media(path)
            .is_some_and(|id| marked.has_media(&id))
            || marked.has_path(path)
    }

    /// "Not interested" or its undo, in a group of its own at the end: rarely wanted, never
    /// in the way (D-034).
    fn not_interested_item(&self, path: &std::path::Path) -> ContextItem {
        after_line(if self.is_not_interested(path) {
            "interested"
        } else {
            "not-interested"
        })
    }

    /// Anything is playing (or paused) in a tab, so a queue makes sense.
    pub(super) fn has_player(&self) -> bool {
        !self.open_tab_indices().is_empty()
    }

    /// Actions for a video file: play, queue, favorite, then path actions.
    fn video_items(&self, path: &std::path::Path, play: &[&str]) -> Vec<ContextItem> {
        let mut items: Vec<ContextItem> = play.iter().map(|a| item(a)).collect();
        if self.has_player() && self.current_path().as_deref() != Some(path) {
            items.push(after_line("play-next"));
            items.push(item("queue"));
        }
        items.push(after_line(if self.is_favorite(path) {
            "unfavorite"
        } else {
            "favorite"
        }));
        items.push(item("playlists"));
        items.push(after_line("rename-file"));
        items.push(item("copy-path"));
        items.push(item("reveal"));
        // The same file is in other places too (D-069): they can be listed.
        if crate::dupes::copies_of(path) >= 2 {
            items.push(item("locations"));
        }
        items
    }

    fn menu_items(&self, target: &Target) -> Vec<ContextItem> {
        let path = self.target_path(target);
        match *target {
            Target::Video { time } => {
                let Some(path) = path else { return Vec::new() };
                let at = Clock(time).to_string();
                vec![
                    item("thumbnail"),
                    ContextItem {
                        hint: at.clone().into(),
                        ..item("chapter")
                    },
                    ContextItem {
                        hint: at.into(),
                        ..item("copy-time")
                    },
                    ContextItem {
                        hint: if cfg!(target_os = "macos") {
                            "⌘C"
                        } else {
                            "Ctrl+C"
                        }
                        .into(),
                        ..item("copy-frame")
                    },
                    after_line(if self.is_favorite(&path) {
                        "unfavorite"
                    } else {
                        "favorite"
                    }),
                    after_line("rename-file"),
                    ContextItem {
                        hint: if cfg!(target_os = "macos") {
                            "⌘⇧C"
                        } else {
                            "Ctrl+Shift+C"
                        }
                        .into(),
                        ..item("copy-path")
                    },
                    item("reveal"),
                    self.not_interested_item(&path),
                ]
            }
            Target::HomeVideo { section, .. } => {
                let Some(path) = path else { return Vec::new() };
                let mut items = self.video_items(&path, &["play"]);
                if section == -2 && matches!(self.page, Page::Playlist(_)) {
                    let (at, count) = {
                        let home = self.home.lock().unwrap();
                        let at = home.page_videos.iter().position(|e| e.path == path);
                        (at, home.page_videos.len())
                    };
                    let mut moves = move_items(at, count);
                    if let Some(first) = moves.first_mut() {
                        first.separator = true;
                    }
                    items.extend(moves);
                    items.push(after_line("remove-from-playlist"));
                }
                items.push(self.not_interested_item(&path));
                // Together, the two ways to see less of a video.
                let history = section == -1 || (section == -2 && self.page == Page::History);
                if history {
                    items.push(item("remove-history"));
                }
                items
            }
            Target::PanelFile(_) => {
                let Some(path) = path else { return Vec::new() };
                let mut items = if self.current_path().as_deref() == Some(path.as_path()) {
                    self.video_items(&path, &[])
                } else {
                    self.video_items(&path, &["play", "play-new-tab"])
                };
                // The row renames itself in place; not the menu's own field.
                items.retain(|i| i.action != "rename-file");
                items.push(after_line("rename"));
                items.push(self.not_interested_item(&path));
                if let Some(first) = items.first_mut() {
                    first.separator = false;
                }
                items
            }
            Target::Queued(_) => {
                let Some(path) = path else { return Vec::new() };
                vec![
                    item("play"),
                    item("unqueue"),
                    after_line(if self.is_favorite(&path) {
                        "unfavorite"
                    } else {
                        "favorite"
                    }),
                    item("playlists"),
                    after_line("copy-path"),
                    item("reveal"),
                    self.not_interested_item(&path),
                ]
            }
            Target::DupeCopy(_) => {
                let Some(path) = path else { return Vec::new() };
                let _ = path;
                vec![item("play"), after_line("copy-path"), item("reveal")]
            }
            Target::Chapter { time, bookmark } => {
                let mut items = vec![ContextItem {
                    hint: Clock(time).to_string().into(),
                    ..item("jump")
                }];
                // Chapters from the file itself can't be changed.
                let mark = bookmark.and_then(|id| self.tab().bookmarks.iter().find(|b| b.id == id));
                if let Some(b) = mark {
                    items.push(item(if b.favorite {
                        "unstar-chapter"
                    } else {
                        "star-chapter"
                    }));
                }
                if bookmark.is_some() {
                    items.push(item("rename"));
                    items.push(after_line("remove-chapter"));
                }
                items
            }
            Target::Tab(id) => {
                let i = self.tab_by_id(id).unwrap_or(usize::MAX);
                // Per-tab mute (the tab keeps playing, D-058); the state is that tab's mpv `mute`.
                let muted = self.tabs.get(i).is_some_and(|t| t.state.muted);
                let mut items = vec![
                    item(if muted { "unmute-tab" } else { "mute-tab" }),
                    after_line("close-tab"),
                ];
                if self.open_tab_indices().len() > 1 {
                    items.push(item("close-others"));
                }
                if !self.closed_tabs.is_empty() {
                    items.push(item("reopen-tab"));
                }
                items.push(after_line("move-to-new-window"));
                if self.tabs.get(i).is_some_and(|t| t.path.is_some()) {
                    items.push(after_line("copy-path"));
                    items.push(item("reveal"));
                }
                items
            }
            Target::BrowseTab(id) => {
                let mut items = Vec::new();
                let closable = self
                    .browse
                    .iter()
                    .position(|t| t.id == id)
                    .is_some_and(|i| i > 0);
                if closable {
                    items.push(item("close-tab"));
                }
                items.push(if items.is_empty() {
                    item("new-tab")
                } else {
                    after_line("new-tab")
                });
                items.push(item("new-window"));
                // The permanent Home stays in its window.
                if closable {
                    items.push(item("move-to-new-window"));
                }
                items
            }
            Target::HomeFolder(_) => {
                let Some(dir) = path else { return Vec::new() };
                let saved = self
                    .home
                    .lock()
                    .unwrap()
                    .saved
                    .iter()
                    .any(|(p, _)| *p == dir);
                let mut items = vec![item("open-folder"), item("open-folder-new-tab")];
                if !saved {
                    items.push(item("save-folder"));
                }
                items.push(item("hide-folder"));
                items.push(after_line("copy-path"));
                items.push(item("reveal"));
                items
            }
            Target::Playlist(id) => {
                let (at, count, empty) = {
                    let home = self.home.lock().unwrap();
                    let at = home.playlists.iter().position(|p| p.id == id);
                    let empty = at.is_some_and(|i| home.playlists[i].count == 0);
                    (at, home.playlists.len(), empty)
                };
                let mut items = Vec::new();
                // On its own page, "Open" would do nothing.
                if !(self.showing_home && self.page == Page::Playlist(id)) {
                    items.push(item("open-playlist"));
                }
                items.push(item("open-playlist-new-tab"));
                if !empty {
                    items.push(item("play-all"));
                }
                items.push(after_line("rename-playlist"));
                if let Some(first) = items.first_mut() {
                    first.separator = false;
                }
                items.extend(move_items(at, count));
                items.push(after_line("delete-playlist"));
                items
            }
            Target::Tree(_) => {
                let Some(dir) = path else { return Vec::new() };
                let saved = self
                    .home
                    .lock()
                    .unwrap()
                    .saved
                    .iter()
                    .any(|(p, _)| *p == dir);
                let mut items = vec![item("open-folder"), item("open-folder-new-tab")];
                if saved {
                    items.push(item("unsave-folder"));
                } else {
                    items.push(item("save-folder"));
                }
                items.push(after_line("copy-path"));
                items.push(item("reveal"));
                items
            }
            Target::AddFolder(ref dirs) => {
                let mut items = vec![ContextItem {
                    kind: 3,
                    ..item("suggested-folders")
                }];
                items.extend(dirs.iter().enumerate().map(|(i, dir)| ContextItem {
                    text: crate::folder::file_name(dir).into(),
                    arg: i as i32,
                    ..item("add-suggested")
                }));
                items.push(after_line("choose-folder"));
                items
            }
            Target::CreatePlaylist => vec![heading("new-playlist"), field("name-playlist", "")],
            Target::RailPlaylists(ref ids) => {
                let home = self.home.lock().unwrap();
                let mut items = vec![ContextItem {
                    kind: 3,
                    ..item("playlists-heading")
                }];
                items.extend(ids.iter().enumerate().filter_map(|(i, id)| {
                    let p = home.playlists.iter().find(|p| p.id == *id)?;
                    Some(ContextItem {
                        text: p.name.as_str().into(),
                        arg: i as i32,
                        checked: self.showing_home && self.page == Page::Playlist(*id),
                        ..item("open-playlist-row")
                    })
                }));
                let new = item("new-playlist");
                items.push(if ids.is_empty() {
                    new
                } else {
                    ContextItem {
                        separator: true,
                        ..new
                    }
                });
                items
            }
            Target::RailFolders(ref dirs) => {
                let mut items = vec![ContextItem {
                    kind: 3,
                    ..item("saved-folders")
                }];
                items.extend(dirs.iter().enumerate().map(|(i, dir)| ContextItem {
                    text: crate::folder::file_name(dir).into(),
                    arg: i as i32,
                    checked: self.showing_home && self.page == Page::Folder(dir.clone()),
                    ..item("open-saved")
                }));
                let add = item("add-folder-more");
                items.push(if dirs.is_empty() {
                    add
                } else {
                    ContextItem {
                        separator: true,
                        ..add
                    }
                });
                items
            }
        }
    }

    /// Replaces the open menu's items (a second step: pick a playlist, type a name, confirm).
    fn reopen_menu(&mut self, target: Target, items: Vec<ContextItem>) {
        let ui = self.ui();
        ui.set_menu_items(ModelRc::new(VecModel::from(items)));
        ui.set_menu_open(true);
        self.menu_target = Some(target);
    }

    fn playlist_id(&self, target: &Target) -> Option<i64> {
        match *target {
            Target::Playlist(id) => Some(id),
            _ => match self.page {
                Page::Playlist(id) => Some(id),
                _ => None,
            },
        }
    }

    /// Text typed into the menu (Enter).
    pub fn menu_text(&mut self, text: &str) {
        let (Some(input), Some(lib)) = (self.menu_input.take(), self.library.clone()) else {
            return;
        };
        match input {
            Input::NewPlaylist(video) => match lib.create_playlist(text) {
                Ok(id) => {
                    if let Some(path) = video {
                        self.toggle_in_playlist(id, &path);
                    } else {
                        self.refresh_history();
                    }
                }
                Err(e) => tracing::warn!("create_playlist: {e}"),
            },
            Input::RenamePlaylist(id) => {
                if let Err(e) = lib.rename_playlist(id, text) {
                    tracing::warn!("rename_playlist: {e}");
                }
                self.refresh_history();
            }
            Input::RenameFile(path) => {
                if self.rename_file_or_explain(&path, text) {
                    self.refresh_history();
                }
            }
        }
    }

    /// Adds `path` to playlist `id`, or takes it out if it's already there.
    fn toggle_in_playlist(&mut self, id: i64, path: &std::path::Path) {
        let (Some(lib), Some(media)) = (self.library.clone(), self.media_of(path)) else {
            return;
        };
        let inside = lib
            .playlists_containing(&media)
            .unwrap_or_default()
            .contains(&id);
        let result = if inside {
            lib.remove_from_playlist(id, &media)
        } else {
            remember_path(&lib, &media, path).and_then(|()| lib.add_to_playlist(id, &media))
        };
        match result {
            Ok(()) => {
                let ui = self.ui();
                let strings = ui.global::<Strings>();
                self.note(if inside {
                    strings.get_removed_from_playlist()
                } else {
                    strings.get_added_to_playlist()
                });
                self.refresh_history();
            }
            Err(e) => tracing::warn!("playlist: {e}"),
        }
    }

    /// Adds the video at `path` to playlist `id` (named `name`), saying so in the center of the
    /// window; one already there stays where it is. For drops, not the menu's toggle.
    pub fn add_to_playlist_named(&mut self, id: i64, name: &str, path: &std::path::Path) {
        let (Some(lib), Some(media)) = (self.library.clone(), self.media_of(path)) else {
            return;
        };
        let inside = lib
            .playlists_containing(&media)
            .unwrap_or_default()
            .contains(&id);
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        if inside {
            self.note(strings.invoke_already_in(name.into()));
            return;
        }
        match remember_path(&lib, &media, path).and_then(|()| lib.add_to_playlist(id, &media)) {
            Ok(()) => {
                self.note(strings.invoke_added_to(name.into()));
                self.refresh_history();
            }
            Err(e) => tracing::warn!("playlist: {e}"),
        }
    }

    /// A Home card carried onto a sidebar playlist (`row`, in the sidebar's order).
    pub fn drop_card_on_playlist(&mut self, section: i32, index: usize, row: usize) {
        let Some(path) = self.home_video(section, index) else {
            return;
        };
        let playlist = self
            .home
            .lock()
            .unwrap()
            .playlists
            .get(row)
            .map(|p| (p.id, p.name.clone()));
        if let Some((id, name)) = playlist {
            self.add_to_playlist_named(id, &name, &path);
        }
    }

    /// Runs the chosen menu action on the target the menu was opened for.
    pub fn menu_action(&mut self, action: &str, arg: i32) {
        let Some(target) = self.menu_target.take() else {
            return;
        };
        let path = self.target_path(&target);
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        match (action, &target) {
            ("copy-path", _) => {
                if let Some(p) = path {
                    self.copy_path(&p);
                }
            }
            ("reveal", _) => {
                if let Some(p) = path {
                    self.reveal(&p);
                }
            }
            // A Home card: its title turns into the field, in place.
            ("rename-file", Target::HomeVideo { section, index, .. }) => {
                if let Some(p) = path {
                    let stem = p
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let edit = ui.global::<crate::CardEdit>();
                    edit.set_text(stem.into());
                    edit.set_key(format!("{section}:{index}").into());
                }
            }
            ("rename-file", _) => {
                if let Some(p) = path {
                    let stem = p
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.menu_input = Some(Input::RenameFile(p));
                    self.reopen_menu(target, vec![field("name-file", &stem)]);
                }
            }
            ("favorite" | "unfavorite", _) => {
                let on = action == "favorite";
                if let (Some(p), Some(lib)) = (path, self.library.clone())
                    && let Some(id) = self.media_of(&p)
                {
                    let result = if on {
                        remember_path(&lib, &id, &p).and_then(|()| lib.set_favorite(&id, true))
                    } else {
                        lib.set_favorite(&id, false)
                    };
                    match result {
                        Ok(()) => {
                            self.note(if on {
                                strings.get_favorited()
                            } else {
                                strings.get_unfavorited()
                            });
                            self.refresh_history();
                        }
                        Err(e) => tracing::warn!("set_favorite: {e}"),
                    }
                }
            }
            ("not-interested" | "interested", _) => {
                let on = action == "not-interested";
                if let (Some(p), Some(lib)) = (path, self.library.clone())
                    && let Some(id) = self.media_of(&p)
                {
                    // The path is remembered so folder pages recognize the file by it.
                    let result = if on {
                        remember_path(&lib, &id, &p)
                            .and_then(|()| lib.set_not_interested(&id, true))
                    } else {
                        lib.set_not_interested(&id, false)
                    };
                    match result {
                        Ok(()) => {
                            self.note(if on {
                                strings.get_not_interested()
                            } else {
                                strings.get_interested_again()
                            });
                            // The side panel's folder list leaves it out (or takes it back).
                            *self.folder.lock().unwrap() = None;
                            self.refresh_history();
                            self.sync();
                        }
                        Err(e) => tracing::warn!("set_not_interested: {e}"),
                    }
                }
            }
            ("play-next" | "queue", _) => {
                if let Some(p) = path {
                    self.queue.retain(|q| *q != p);
                    self.ensure_thumb(&p);
                    if action == "play-next" {
                        self.queue.push_front(p);
                        self.note(strings.get_playing_next());
                    } else {
                        self.queue.push_back(p);
                        self.note(strings.get_queued());
                    }
                    self.sync();
                }
            }
            ("unqueue", Target::Queued(p)) => {
                self.queue.retain(|q| q != p);
                self.sync();
            }
            // Every place the same file is in (D-069); a click shows one in the file manager.
            ("locations", _) => {
                if let Some(p) = path {
                    let home = directories::UserDirs::new().map(|d| d.home_dir().to_path_buf());
                    let roots: Vec<PathBuf> = self
                        .home
                        .lock()
                        .unwrap()
                        .saved
                        .iter()
                        .map(|(p, _)| dunce::canonicalize(p).unwrap_or_else(|_| p.clone()))
                        .collect();
                    let mut items = vec![ContextItem {
                        kind: 3,
                        ..item("locations-heading")
                    }];
                    items.extend(
                        crate::dupes::locations(&p)
                            .iter()
                            .enumerate()
                            .map(|(i, c)| {
                                let folder =
                                    crate::dupes::short_folder(c, &roots, home.as_deref(), 30);
                                ContextItem {
                                    text: format!(
                                        "{folder}{}{}",
                                        std::path::MAIN_SEPARATOR,
                                        crate::folder::file_name(c)
                                    )
                                    .into(),
                                    arg: i as i32,
                                    checked: *c == p,
                                    ..item("reveal-copy")
                                }
                            }),
                    );
                    if items.len() > 1 {
                        self.reopen_menu(target, items);
                    }
                }
            }
            ("reveal-copy", _) => {
                if let Some(p) = path
                    && let Ok(i) = usize::try_from(arg)
                    && let Some(c) = crate::dupes::locations(&p).get(i)
                {
                    self.reveal(c);
                }
            }
            ("play", Target::Queued(p)) => {
                if let Some(i) = self.queue.iter().position(|q| q == p) {
                    self.play_queued(i);
                }
            }
            ("play", Target::PanelFile(_)) => {
                if let Some(p) = path {
                    self.open(&p);
                }
            }
            ("play" | "play-new-tab", _) => {
                if let Some(p) = path {
                    self.open_in_new_tab(&p);
                }
            }
            ("remove-history", Target::HomeVideo { section, path, .. }) => {
                // Where the card is now (the list may have changed since the menu opened).
                let index = {
                    let home = self.home.lock().unwrap();
                    let list = if *section == -2 {
                        &home.page_videos
                    } else {
                        &home.recent
                    };
                    list.iter().position(|e| e.path == *path)
                };
                if let Some(index) = index {
                    self.remove_recent(*section, index);
                }
            }
            ("rename", Target::PanelFile(p)) => {
                if let Some(row) = self.siblings().0.iter().position(|f| f == p) {
                    self.edit_panel_row(0, row);
                }
            }
            (
                "rename",
                Target::Chapter {
                    bookmark: Some(id), ..
                },
            ) => {
                let row = self
                    .tab()
                    .markers()
                    .iter()
                    .position(|m| m.bookmark == Some(*id));
                if let Some(row) = row {
                    self.edit_panel_row(1, row);
                }
            }
            ("jump", Target::Chapter { time, .. }) => {
                self.apply(PlayerCommand::Seek(SeekTarget::Absolute(*time)));
            }
            (
                "remove-chapter",
                Target::Chapter {
                    bookmark: Some(id), ..
                },
            ) => {
                self.remove_bookmark(*id);
            }
            (
                "star-chapter" | "unstar-chapter",
                Target::Chapter {
                    bookmark: Some(id), ..
                },
            ) => {
                self.toggle_bookmark_favorite(*id);
            }
            ("thumbnail", Target::Video { time }) => {
                if self.set_thumbnail_at(*time) {
                    self.note(strings.get_thumbnail_set());
                }
            }
            ("chapter", Target::Video { time }) => {
                if let Some(row) = self.add_chapter_at(*time) {
                    self.edit_panel_row(1, row);
                }
            }
            ("copy-frame", Target::Video { .. }) => self.copy_frame(),
            ("copy-time", Target::Video { time }) => {
                let name = self
                    .current_path()
                    .map(|p| crate::folder::file_name(&p))
                    .unwrap_or_default();
                let text = format!("{name} {}", Clock(*time));
                if arboard::Clipboard::new()
                    .and_then(|mut c| c.set_text(text))
                    .is_ok()
                {
                    self.note(strings.get_copied());
                }
            }
            ("close-tab", Target::BrowseTab(id)) => self.close_by_id(*id),
            ("new-tab", _) => self.new_browse_tab(),
            ("new-window", _) => self.new_window(),
            ("move-to-new-window", Target::Tab(id) | Target::BrowseTab(id)) => {
                self.move_tab_to_new_window(*id, None)
            }
            ("open-folder-new-tab", _) => {
                if let Some(dir) = path {
                    self.show_page_in_new_tab(Page::Folder(dir));
                }
            }
            ("open-playlist-new-tab", _) => {
                if let Some(id) = self.playlist_id(&target) {
                    self.show_page_in_new_tab(Page::Playlist(id));
                }
            }
            ("mute-tab" | "unmute-tab", Target::Tab(id)) => {
                let (id, mute) = (*id, action == "mute-tab");
                if let Some(i) = self.tab_by_id(id) {
                    self.tabs[i].apply(PlayerCommand::SetMute(mute));
                    self.poke();
                }
            }
            ("close-tab", Target::Tab(id)) => {
                if let Some(i) = self.tab_by_id(*id) {
                    self.close_tab_at(i);
                }
            }
            ("close-others", Target::Tab(id)) => {
                let keep = self.tab_by_id(*id).map(|i| self.tabs[i].id);
                // From the end, so indices stay valid.
                for j in self.open_tab_indices().into_iter().rev() {
                    if Some(self.tabs[j].id) != keep {
                        self.close_tab_at(j);
                    }
                }
                if let Some(k) = keep.and_then(|id| self.tabs.iter().position(|t| t.id == id)) {
                    self.activate_tab(k);
                }
            }
            ("reopen-tab", _) => self.reopen_closed_tab(),
            ("open-folder", _) => {
                if let Some(dir) = path {
                    self.show_page(Page::Folder(dir));
                }
            }
            ("save-folder", _) => {
                if let Some(dir) = path {
                    self.save_folder(&dir);
                }
            }
            ("add-suggested", Target::AddFolder(dirs)) => {
                if let Some(dir) = usize::try_from(arg).ok().and_then(|i| dirs.get(i)) {
                    self.save_folder(dir);
                }
            }
            ("choose-folder", _) => self.add_folder_dialog(),
            ("open-playlist-row", Target::RailPlaylists(ids)) => {
                if let Some(&id) = usize::try_from(arg).ok().and_then(|i| ids.get(i)) {
                    self.show_page(Page::Playlist(id));
                }
            }
            ("open-saved", Target::RailFolders(dirs)) => {
                if let Some(dir) = usize::try_from(arg).ok().and_then(|i| dirs.get(i)) {
                    self.show_page(Page::Folder(dir.clone()));
                }
            }
            // From the rail's folder menu: the same choices as the + in the expanded sidebar.
            ("add-folder-more", _) => {
                let suggested: Vec<PathBuf> = self
                    .home
                    .lock()
                    .unwrap()
                    .suggested
                    .iter()
                    .map(|(p, _)| p.clone())
                    .collect();
                if suggested.is_empty() {
                    self.add_folder_dialog();
                } else {
                    let target = Target::AddFolder(suggested);
                    let items = self.menu_items(&target);
                    self.reopen_menu(target, items);
                }
            }
            ("unsave-folder", _) => {
                if let (Some(dir), Some(lib)) = (path, self.library.clone()) {
                    if let Err(e) = lib.remove_saved_folder(&dir) {
                        tracing::warn!("remove_saved_folder: {e}");
                    }
                    self.tree_expanded.remove(&dir);
                    self.refresh_history();
                }
            }
            ("hide-folder", Target::HomeFolder(dir)) => {
                let section = self
                    .home
                    .lock()
                    .unwrap()
                    .folders
                    .iter()
                    .position(|f| f.path == *dir);
                if let Some(section) = section {
                    self.hide_home_folder(section);
                }
            }
            ("playlists", _) => {
                let Some(p) = path else { return };
                let (Some(lib), Some(media)) = (self.library.clone(), self.media_of(&p)) else {
                    return;
                };
                let inside = lib.playlists_containing(&media).unwrap_or_default();
                let mut items: Vec<ContextItem> = lib
                    .playlists()
                    .unwrap_or_default()
                    .iter()
                    .map(|pl| ContextItem {
                        text: pl.name.as_str().into(),
                        arg: pl.id as i32,
                        checked: inside.contains(&pl.id),
                        ..item("playlist")
                    })
                    .collect();
                let first = items.is_empty();
                items.push(ContextItem {
                    separator: !first,
                    ..item("new-playlist")
                });
                self.reopen_menu(target, items);
            }
            ("playlist", _) => {
                if let Some(p) = path {
                    self.toggle_in_playlist(i64::from(arg), &p);
                }
            }
            ("new-playlist", _) => {
                self.menu_input = Some(Input::NewPlaylist(path));
                self.reopen_menu(
                    target,
                    vec![heading("new-playlist"), field("name-playlist", "")],
                );
            }
            ("open-playlist", _) => {
                if let Some(id) = self.playlist_id(&target) {
                    self.show_page(Page::Playlist(id));
                }
            }
            ("play-all", _) => {
                if let Some(id) = self.playlist_id(&target) {
                    self.play_playlist(id);
                }
            }
            ("move-up" | "move-down", Target::Playlist(id)) => {
                let at = self
                    .home
                    .lock()
                    .unwrap()
                    .playlists
                    .iter()
                    .position(|p| p.id == *id);
                if let Some(at) = at {
                    let to = if action == "move-up" {
                        at.saturating_sub(1)
                    } else {
                        at + 1
                    };
                    self.move_playlist(at, to);
                }
            }
            ("move-up" | "move-down", Target::HomeVideo { path, .. }) => {
                let at = self
                    .home
                    .lock()
                    .unwrap()
                    .page_videos
                    .iter()
                    .position(|e| e.path == *path);
                if let Some(at) = at {
                    let to = if action == "move-up" {
                        at.saturating_sub(1)
                    } else {
                        at + 1
                    };
                    self.move_page_video(at, to);
                }
            }
            ("rename-playlist", _) => {
                if let Some(id) = self.playlist_id(&target) {
                    let name = self
                        .home
                        .lock()
                        .unwrap()
                        .playlists
                        .iter()
                        .find(|p| p.id == id)
                        .map(|p| p.name.clone())
                        .unwrap_or_default();
                    self.menu_input = Some(Input::RenamePlaylist(id));
                    self.reopen_menu(target, vec![field("name-playlist", &name)]);
                }
            }
            ("delete-playlist", _) => {
                let items = vec![
                    heading("ask-delete-playlist"),
                    item("delete-playlist-confirm"),
                    item("cancel"),
                ];
                self.reopen_menu(target, items);
            }
            ("delete-playlist-confirm", _) => {
                if let (Some(id), Some(lib)) = (self.playlist_id(&target), self.library.clone()) {
                    if let Err(e) = lib.delete_playlist(id) {
                        tracing::warn!("delete_playlist: {e}");
                    }
                    // Leave its page for the Library if it's the one on screen; a playing video
                    // keeps playing.
                    if self.page == Page::Playlist(id) {
                        self.replace_page(Page::Library);
                    }
                    self.refresh_history();
                }
            }
            ("remove-from-playlist", _) => {
                if let (Some(id), Some(p)) = (self.playlist_id(&target), path) {
                    self.toggle_in_playlist(id, &p);
                }
            }
            ("cancel", _) => {}
            _ => tracing::debug!("menu action {action} does not apply to {target:?}"),
        }
    }

    /// `s`: star or unstar the visible video.
    pub fn toggle_favorite_current(&mut self) {
        let (Some(lib), Some(media)) = (self.library.clone(), self.tab().media.clone()) else {
            return;
        };
        let path = self.tab().path.clone();
        match lib.toggle_favorite(&media).and_then(|on| {
            // In case it left the history while playing.
            if let (true, Some(path)) = (on, &path) {
                remember_path(&lib, &media, path)?;
            }
            Ok(on)
        }) {
            Ok(on) => {
                let ui = self.ui();
                let strings = ui.global::<Strings>();
                self.note(if on {
                    strings.get_favorited()
                } else {
                    strings.get_unfavorited()
                });
                self.refresh_history();
            }
            Err(e) => tracing::warn!("toggle_favorite: {e}"),
        }
    }

    /// Opens the side panel on `tab` (0 folder, 1 chapters) with `row` in rename mode.
    pub fn edit_panel_row(&self, tab: i32, row: usize) {
        let ui = self.ui();
        ui.set_panel_tab(tab);
        ui.set_panel_open(true);
        ui.set_panel_edit_index(row as i32);
        // Back to "none" so the next request triggers again.
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(400), move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_panel_edit_index(-1);
            }
        });
    }
}

/// Records where a video added to a playlist or the favorites lives, so those lists show it
/// even if it was never opened. Canonicalized like `App::open_at` does before recording an
/// open, so adding a file and opening it later store one path, not two spellings of it.
fn remember_path(
    lib: &vuna_library::Library,
    media: &MediaId,
    path: &std::path::Path,
) -> vuna_library::Result<()> {
    let path = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    lib.remember_path(media, &path)
}
