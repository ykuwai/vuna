//! Right-click menus: what was clicked, which actions apply to it, and running the chosen one.
//! The labels and icons are in `context.slint` (translated there); Rust only picks actions.

use super::App;
use crate::codes::{CardKey, PanelList, Section, named_enum};
use crate::home::Page;
use crate::{ContextItem, Strings};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::path::{Path, PathBuf};
use std::time::Duration;
use vuna_core::{Clock, MediaId, PlayerCommand, SeekTarget, TabId};

named_enum! {
    /// What can be clicked on for a menu (the first argument of `menu-request`).
    MenuKind {
        Video = "video",
        Item = "item",
        DupeCopy = "dupe-copy",
        HomeFolder = "home-folder",
        Panel = "panel",
        Tab = "tab",
        Tree = "tree",
        Subfolder = "subfolder",
        Playlist = "playlist",
        ThisPlaylist = "this-playlist",
        AddFolder = "add-folder",
        RailPlaylists = "rail-playlists",
        CreatePlaylist = "create-playlist",
        RailFolders = "rail-folders",
    }
}

named_enum! {
    /// The rows of a menu. The ones that can be chosen are run by `App::menu_action`; the
    /// others (`NameFile`, `NamePlaylist`, the headings) only label a heading or a text field.
    MenuAction {
        CopyPath = "copy-path",
        Reveal = "reveal",
        RenameFile = "rename-file",
        Favorite = "favorite",
        Unfavorite = "unfavorite",
        NotInterested = "not-interested",
        Interested = "interested",
        PlayNext = "play-next",
        Queue = "queue",
        Unqueue = "unqueue",
        Locations = "locations",
        RevealCopy = "reveal-copy",
        Play = "play",
        PlayNewTab = "play-new-tab",
        RemoveHistory = "remove-history",
        Rename = "rename",
        Jump = "jump",
        RemoveChapter = "remove-chapter",
        StarChapter = "star-chapter",
        UnstarChapter = "unstar-chapter",
        Thumbnail = "thumbnail",
        Chapter = "chapter",
        CopyFrame = "copy-frame",
        CopyTime = "copy-time",
        CloseTab = "close-tab",
        NewTab = "new-tab",
        NewWindow = "new-window",
        MoveToNewWindow = "move-to-new-window",
        OpenFolderNewTab = "open-folder-new-tab",
        OpenPlaylistNewTab = "open-playlist-new-tab",
        MuteTab = "mute-tab",
        UnmuteTab = "unmute-tab",
        CloseOthers = "close-others",
        ReopenTab = "reopen-tab",
        OpenFolder = "open-folder",
        SaveFolder = "save-folder",
        AddSuggested = "add-suggested",
        ChooseFolder = "choose-folder",
        OpenPlaylistRow = "open-playlist-row",
        OpenSaved = "open-saved",
        AddFolderMore = "add-folder-more",
        UnsaveFolder = "unsave-folder",
        HideFolder = "hide-folder",
        Playlists = "playlists",
        Playlist = "playlist",
        NewPlaylist = "new-playlist",
        OpenPlaylist = "open-playlist",
        PlayAll = "play-all",
        MoveUp = "move-up",
        MoveDown = "move-down",
        RenamePlaylist = "rename-playlist",
        DeletePlaylist = "delete-playlist",
        DeletePlaylistConfirm = "delete-playlist-confirm",
        RemoveFromPlaylist = "remove-from-playlist",
        Cancel = "cancel",
        NameFile = "name-file",
        NamePlaylist = "name-playlist",
        SuggestedFolders = "suggested-folders",
        LocationsHeading = "locations-heading",
        PlaylistsHeading = "playlists-heading",
        SavedFolders = "saved-folders",
        AskDeletePlaylist = "ask-delete-playlist",
    }
}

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
        section: Section,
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

/// The shortcut shown next to "Copy frame" and "Copy path".
const COPY_FRAME_HINT: &str = if cfg!(target_os = "macos") {
    "⌘C"
} else {
    "Ctrl+C"
};
const COPY_PATH_HINT: &str = if cfg!(target_os = "macos") {
    "⌘⇧C"
} else {
    "Ctrl+Shift+C"
};

fn item(action: MenuAction) -> ContextItem {
    ContextItem {
        action: action.as_str().into(),
        ..Default::default()
    }
}

fn heading(action: MenuAction) -> ContextItem {
    ContextItem {
        kind: 1,
        ..item(action)
    }
}

/// A one-line heading.
fn caption(action: MenuAction) -> ContextItem {
    ContextItem {
        kind: 3,
        ..item(action)
    }
}

fn field(action: MenuAction, text: &str) -> ContextItem {
    ContextItem {
        kind: 2,
        text: text.into(),
        ..item(action)
    }
}

/// An item with a right-aligned time or shortcut.
fn hinted(action: MenuAction, hint: impl Into<slint::SharedString>) -> ContextItem {
    ContextItem {
        hint: hint.into(),
        ..item(action)
    }
}

/// An item with a divider above it.
fn after_line(action: MenuAction) -> ContextItem {
    ContextItem {
        separator: true,
        ..item(action)
    }
}

/// An item that has a divider above it unless it is the `first` of its menu.
fn divided(action: MenuAction, first: bool) -> ContextItem {
    ContextItem {
        separator: !first,
        ..item(action)
    }
}

/// "Move up" / "Move down" for the item at `at` of `count`, where it can move.
fn move_items(at: Option<usize>, count: usize) -> Vec<ContextItem> {
    let Some(at) = at else { return Vec::new() };
    let mut items = Vec::new();
    if at > 0 {
        items.push(item(MenuAction::MoveUp));
    }
    if at + 1 < count {
        items.push(item(MenuAction::MoveDown));
    }
    items
}

/// Where the item at `at` goes for "Move up" or "Move down".
fn move_target(action: MenuAction, at: usize) -> usize {
    if action == MenuAction::MoveUp {
        at.saturating_sub(1)
    } else {
        at + 1
    }
}

/// The name of a file without its extension, for the rename field.
fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl App {
    /// Called when an element asks for its menu (`kind` and `a`/`b` as sent by the UI). `x`, `y`
    /// are window coordinates of the click.
    pub fn open_menu(&mut self, kind: MenuKind, a: i32, b: i32, x: f32, y: f32) {
        let Some(target) = self.menu_target_of(kind, a, b) else {
            return;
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

    /// What the click named by `kind`, `a` and `b` is on, if it is still there.
    fn menu_target_of(&self, kind: MenuKind, a: i32, b: i32) -> Option<Target> {
        let index = usize::try_from(b).unwrap_or(usize::MAX);
        let first = usize::try_from(a).unwrap_or(usize::MAX);
        Some(match kind {
            MenuKind::Video => Target::Video {
                time: self.state().position,
            },
            MenuKind::Item => match Section::from_i32(a)? {
                // The Library page's queue strip: the same actions as the queue panel.
                Section::Queue => Target::Queued(self.queue.get(index)?.clone()),
                section => Target::HomeVideo {
                    section,
                    index,
                    path: self.home_video(section, index)?,
                },
            },
            MenuKind::DupeCopy => Target::DupeCopy(self.dupe_copy_path(first, index)?),
            MenuKind::HomeFolder => Target::HomeFolder(
                self.with_home(|h| h.folders.get(first).map(|f| f.path.clone()))?,
            ),
            MenuKind::Panel => match PanelList::from_i32(a) {
                Some(PanelList::Folder) => Target::PanelFile(self.siblings().0.get(index)?.clone()),
                Some(PanelList::Chapters) => {
                    let markers = self.tab().markers();
                    let m = markers.get(index)?;
                    Target::Chapter {
                        time: m.time,
                        bookmark: m.bookmark,
                    }
                }
                Some(PanelList::Queue) | None => Target::Queued(self.queue.get(index)?.clone()),
            },
            // The strip names tabs by id (see `view::tabs::sync_tabs`).
            MenuKind::Tab => match self.open_tab_by_id(a as TabId) {
                Some(i) => Target::Tab(self.tabs[i].id),
                None if self.browse.iter().any(|t| t.id == a as TabId) => {
                    Target::BrowseTab(a as TabId)
                }
                None => return None,
            },
            MenuKind::Tree => Target::Tree(self.view.tree_rows.borrow().get(first)?.clone()),
            // A subfolder tile on a folder page: the same actions as in the tree.
            MenuKind::Subfolder => {
                Target::Tree(self.with_home(|h| h.page_folders.get(first).map(|f| f.path.clone()))?)
            }
            MenuKind::Playlist => Target::Playlist(self.playlist_at(first)?),
            // The more button on a playlist's page.
            MenuKind::ThisPlaylist => match self.page {
                Page::Playlist(id) => Target::Playlist(id),
                _ => return None,
            },
            MenuKind::AddFolder => {
                let suggested = self.suggested_folders();
                // Nothing left to suggest: straight to the folder picker.
                if suggested.is_empty() {
                    self.add_folder_dialog();
                    return None;
                }
                Target::AddFolder(suggested)
            }
            MenuKind::RailPlaylists => Target::RailPlaylists(
                self.with_home(|h| h.playlists.iter().map(|p| p.id).collect()),
            ),
            MenuKind::CreatePlaylist => Target::CreatePlaylist,
            MenuKind::RailFolders => Target::RailFolders(self.saved_dirs()),
        })
    }

    /// The folders the sidebar's "add a folder" offers.
    fn suggested_folders(&self) -> Vec<PathBuf> {
        self.with_home(|h| h.suggested.iter().map(|(p, _)| p.clone()).collect())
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
    pub(super) fn media_of(&self, path: &std::path::Path) -> Option<MediaId> {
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

    /// "Favorite" or its undo, as the file stands now.
    fn favorite_action(&self, path: &Path) -> MenuAction {
        if self.is_favorite(path) {
            MenuAction::Unfavorite
        } else {
            MenuAction::Favorite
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
            MenuAction::Interested
        } else {
            MenuAction::NotInterested
        })
    }

    /// Anything is playing (or paused) in a tab, so a queue makes sense.
    pub(super) fn has_player(&self) -> bool {
        !self.open_tab_indices().is_empty()
    }

    /// Actions for a video file: play, queue, favorite, then path actions.
    fn video_items(&self, path: &std::path::Path, play: &[MenuAction]) -> Vec<ContextItem> {
        let mut items: Vec<ContextItem> = play.iter().map(|&a| item(a)).collect();
        if self.has_player() && self.current_path().as_deref() != Some(path) {
            items.push(after_line(MenuAction::PlayNext));
            items.push(item(MenuAction::Queue));
        }
        items.push(after_line(self.favorite_action(path)));
        items.push(item(MenuAction::Playlists));
        items.push(after_line(MenuAction::RenameFile));
        items.push(item(MenuAction::CopyPath));
        items.push(item(MenuAction::Reveal));
        // The same file is in other places too (D-069): they can be listed.
        if crate::dupes::copies_of(path) >= 2 {
            items.push(item(MenuAction::Locations));
        }
        items
    }

    fn menu_items(&self, target: &Target) -> Vec<ContextItem> {
        let path = self.target_path(target);
        match target {
            Target::Video { time } => self.playing_video_items(*time, path),
            Target::HomeVideo { section, .. } => self.home_video_items(*section, path),
            Target::PanelFile(_) => {
                let Some(path) = path else { return Vec::new() };
                let mut items = if self.current_path().as_deref() == Some(path.as_path()) {
                    self.video_items(&path, &[])
                } else {
                    self.video_items(&path, &[MenuAction::Play, MenuAction::PlayNewTab])
                };
                // The row renames itself in place; not the menu's own field.
                items.retain(|i| i.action != MenuAction::RenameFile.as_str());
                items.push(after_line(MenuAction::Rename));
                items.push(self.not_interested_item(&path));
                if let Some(first) = items.first_mut() {
                    first.separator = false;
                }
                items
            }
            Target::Queued(_) => {
                let Some(path) = path else { return Vec::new() };
                vec![
                    item(MenuAction::Play),
                    item(MenuAction::Unqueue),
                    after_line(self.favorite_action(&path)),
                    item(MenuAction::Playlists),
                    after_line(MenuAction::CopyPath),
                    item(MenuAction::Reveal),
                    self.not_interested_item(&path),
                ]
            }
            Target::DupeCopy(_) => {
                if path.is_none() {
                    return Vec::new();
                }
                vec![
                    item(MenuAction::Play),
                    after_line(MenuAction::CopyPath),
                    item(MenuAction::Reveal),
                ]
            }
            Target::Chapter { time, bookmark } => self.chapter_items(*time, *bookmark),
            Target::Tab(id) => self.tab_items(*id),
            Target::BrowseTab(id) => self.browse_tab_items(*id),
            Target::HomeFolder(_) => {
                let Some(dir) = path else { return Vec::new() };
                let mut items = vec![
                    item(MenuAction::OpenFolder),
                    item(MenuAction::OpenFolderNewTab),
                ];
                if !self.is_saved_folder(&dir) {
                    items.push(item(MenuAction::SaveFolder));
                }
                items.push(item(MenuAction::HideFolder));
                items.push(after_line(MenuAction::CopyPath));
                items.push(item(MenuAction::Reveal));
                items
            }
            Target::Playlist(id) => self.playlist_menu_items(*id),
            Target::Tree(_) => {
                let Some(dir) = path else { return Vec::new() };
                let mut items = vec![
                    item(MenuAction::OpenFolder),
                    item(MenuAction::OpenFolderNewTab),
                ];
                if self.is_saved_folder(&dir) {
                    items.push(item(MenuAction::UnsaveFolder));
                } else {
                    items.push(item(MenuAction::SaveFolder));
                }
                items.push(after_line(MenuAction::CopyPath));
                items.push(item(MenuAction::Reveal));
                items
            }
            Target::AddFolder(dirs) => {
                let mut items = vec![caption(MenuAction::SuggestedFolders)];
                items.extend(dirs.iter().enumerate().map(|(i, dir)| ContextItem {
                    text: crate::folder::file_name(dir).into(),
                    arg: i as i32,
                    ..item(MenuAction::AddSuggested)
                }));
                items.push(after_line(MenuAction::ChooseFolder));
                items
            }
            Target::CreatePlaylist => vec![
                heading(MenuAction::NewPlaylist),
                field(MenuAction::NamePlaylist, ""),
            ],
            Target::RailPlaylists(ids) => {
                let home = self.home.lock().unwrap();
                let mut items = vec![caption(MenuAction::PlaylistsHeading)];
                items.extend(ids.iter().enumerate().filter_map(|(i, id)| {
                    let p = home.playlists.iter().find(|p| p.id == *id)?;
                    Some(ContextItem {
                        text: p.name.as_str().into(),
                        arg: i as i32,
                        checked: self.showing_home && self.page == Page::Playlist(*id),
                        ..item(MenuAction::OpenPlaylistRow)
                    })
                }));
                items.push(divided(MenuAction::NewPlaylist, ids.is_empty()));
                items
            }
            Target::RailFolders(dirs) => {
                let mut items = vec![caption(MenuAction::SavedFolders)];
                items.extend(dirs.iter().enumerate().map(|(i, dir)| ContextItem {
                    text: crate::folder::file_name(dir).into(),
                    arg: i as i32,
                    checked: self.showing_home && self.page == Page::Folder(dir.clone()),
                    ..item(MenuAction::OpenSaved)
                }));
                items.push(divided(MenuAction::AddFolderMore, dirs.is_empty()));
                items
            }
        }
    }

    /// The folder is one of the sidebar's own.
    fn is_saved_folder(&self, dir: &Path) -> bool {
        self.with_home(|h| h.saved.iter().any(|(p, _)| p == dir))
    }

    /// The video being played, at the moment that was right-clicked.
    fn playing_video_items(&self, time: f64, path: Option<PathBuf>) -> Vec<ContextItem> {
        let Some(path) = path else { return Vec::new() };
        let at = Clock(time).to_string();
        vec![
            item(MenuAction::Thumbnail),
            hinted(MenuAction::Chapter, at.clone()),
            hinted(MenuAction::CopyTime, at),
            hinted(MenuAction::CopyFrame, COPY_FRAME_HINT),
            after_line(self.favorite_action(&path)),
            after_line(MenuAction::RenameFile),
            hinted(MenuAction::CopyPath, COPY_PATH_HINT),
            item(MenuAction::Reveal),
            self.not_interested_item(&path),
        ]
    }

    /// A card or row on Home or in a list page.
    fn home_video_items(&self, section: Section, path: Option<PathBuf>) -> Vec<ContextItem> {
        let Some(path) = path else { return Vec::new() };
        let mut items = self.video_items(&path, &[MenuAction::Play]);
        if section == Section::PageGrid && matches!(self.page, Page::Playlist(_)) {
            let (at, count) = self.with_home(|home| {
                let at = home.page_videos.iter().position(|e| e.path == path);
                (at, home.page_videos.len())
            });
            let mut moves = move_items(at, count);
            if let Some(first) = moves.first_mut() {
                first.separator = true;
            }
            items.extend(moves);
            items.push(after_line(MenuAction::RemoveFromPlaylist));
        }
        items.push(self.not_interested_item(&path));
        // Together, the two ways to see less of a video.
        let history = section == Section::Recent
            || (section == Section::PageGrid && self.page == Page::History);
        if history {
            items.push(item(MenuAction::RemoveHistory));
        }
        items
    }

    fn chapter_items(&self, time: f64, bookmark: Option<i64>) -> Vec<ContextItem> {
        let mut items = vec![hinted(MenuAction::Jump, Clock(time).to_string())];
        // Chapters from the file itself can't be changed.
        let mark = bookmark.and_then(|id| self.tab().bookmarks.iter().find(|b| b.id == id));
        if let Some(b) = mark {
            items.push(item(if b.favorite {
                MenuAction::UnstarChapter
            } else {
                MenuAction::StarChapter
            }));
        }
        if bookmark.is_some() {
            items.push(item(MenuAction::Rename));
            items.push(after_line(MenuAction::RemoveChapter));
        }
        items
    }

    fn tab_items(&self, id: TabId) -> Vec<ContextItem> {
        let i = self.tab_by_id(id).unwrap_or(usize::MAX);
        // Per-tab mute (the tab keeps playing, D-058); the state is that tab's mpv `mute`.
        let muted = self.tabs.get(i).is_some_and(|t| t.state.muted);
        let mut items = vec![
            item(if muted {
                MenuAction::UnmuteTab
            } else {
                MenuAction::MuteTab
            }),
            after_line(MenuAction::CloseTab),
        ];
        if self.open_tab_indices().len() > 1 {
            items.push(item(MenuAction::CloseOthers));
        }
        if !self.closed_tabs.is_empty() {
            items.push(item(MenuAction::ReopenTab));
        }
        items.push(after_line(MenuAction::MoveToNewWindow));
        if self.tabs.get(i).is_some_and(|t| t.path.is_some()) {
            items.push(after_line(MenuAction::CopyPath));
            items.push(item(MenuAction::Reveal));
        }
        items
    }

    fn browse_tab_items(&self, id: TabId) -> Vec<ContextItem> {
        let mut items = Vec::new();
        let closable = self
            .browse
            .iter()
            .position(|t| t.id == id)
            .is_some_and(|i| i > 0);
        if closable {
            items.push(item(MenuAction::CloseTab));
        }
        items.push(divided(MenuAction::NewTab, items.is_empty()));
        items.push(item(MenuAction::NewWindow));
        // The permanent Home stays in its window.
        if closable {
            items.push(item(MenuAction::MoveToNewWindow));
        }
        items
    }

    fn playlist_menu_items(&self, id: i64) -> Vec<ContextItem> {
        let (at, count, empty) = self.with_home(|home| {
            let at = home.playlists.iter().position(|p| p.id == id);
            let empty = at.is_some_and(|i| home.playlists[i].count == 0);
            (at, home.playlists.len(), empty)
        });
        let mut items = Vec::new();
        // On its own page, "Open" would do nothing.
        if !(self.showing_home && self.page == Page::Playlist(id)) {
            items.push(item(MenuAction::OpenPlaylist));
        }
        items.push(item(MenuAction::OpenPlaylistNewTab));
        if !empty {
            items.push(item(MenuAction::PlayAll));
        }
        items.push(after_line(MenuAction::RenamePlaylist));
        if let Some(first) = items.first_mut() {
            first.separator = false;
        }
        items.extend(move_items(at, count));
        items.push(after_line(MenuAction::DeletePlaylist));
        items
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

    /// Runs the chosen menu action on the target the menu was opened for.
    pub fn menu_action(&mut self, action: &str, arg: i32) {
        let Some(target) = self.menu_target.take() else {
            return;
        };
        let Ok(action) = action.parse::<MenuAction>() else {
            tracing::debug!("menu action {action} does not apply to {target:?}");
            return;
        };
        let path = self.target_path(&target);
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        match (action, &target) {
            (MenuAction::CopyPath, _) => {
                if let Some(p) = path {
                    self.copy_path(&p);
                }
            }
            (MenuAction::Reveal, _) => {
                if let Some(p) = path {
                    self.reveal(&p);
                }
            }
            // A Home card: its title turns into the field, in place.
            (MenuAction::RenameFile, Target::HomeVideo { section, index, .. }) => {
                if let Some(p) = path {
                    let edit = ui.global::<crate::CardEdit>();
                    edit.set_text(file_stem(&p).into());
                    let card = CardKey {
                        section: *section,
                        index: *index,
                    };
                    edit.set_key(card.to_key().into());
                }
            }
            (MenuAction::RenameFile, _) => {
                if let Some(p) = path {
                    let stem = file_stem(&p);
                    self.menu_input = Some(Input::RenameFile(p));
                    self.reopen_menu(target, vec![field(MenuAction::NameFile, &stem)]);
                }
            }
            (MenuAction::Favorite | MenuAction::Unfavorite, _) => {
                let on = action == MenuAction::Favorite;
                if let (Some(p), Some(lib)) = (path, self.library.clone())
                    && let Some(id) = self.media_of(&p)
                {
                    let result = if on {
                        remember_path(&lib, &id, &p).and_then(|()| lib.set_favorite(&id, true))
                    } else {
                        lib.set_favorite(&id, false)
                    };
                    self.finish_favorite("set_favorite", result.map(|()| on));
                }
            }
            (MenuAction::NotInterested | MenuAction::Interested, _) => {
                let on = action == MenuAction::NotInterested;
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
            (MenuAction::PlayNext | MenuAction::Queue, _) => {
                if let Some(p) = path {
                    self.queue.retain(|q| *q != p);
                    self.ensure_thumb(&p);
                    if action == MenuAction::PlayNext {
                        self.queue.push_front(p);
                        self.note(strings.get_playing_next());
                    } else {
                        self.queue.push_back(p);
                        self.note(strings.get_queued());
                    }
                    self.sync();
                }
            }
            (MenuAction::Unqueue, Target::Queued(p)) => {
                self.queue.retain(|q| q != p);
                self.sync();
            }
            // Every place the same file is in (D-069); a click shows one in the file manager.
            (MenuAction::Locations, _) => {
                if let Some(p) = path {
                    let items = self.locations_items(&p);
                    if items.len() > 1 {
                        self.reopen_menu(target, items);
                    }
                }
            }
            (MenuAction::RevealCopy, _) => {
                if let Some(p) = path
                    && let Ok(i) = usize::try_from(arg)
                    && let Some(c) = crate::dupes::locations(&p).get(i)
                {
                    self.reveal(c);
                }
            }
            (MenuAction::Play, Target::Queued(p)) => {
                if let Some(i) = self.queue.iter().position(|q| q == p) {
                    self.play_queued(i);
                }
            }
            (MenuAction::Play, Target::PanelFile(_)) => {
                if let Some(p) = path {
                    self.open(&p);
                }
            }
            (MenuAction::Play | MenuAction::PlayNewTab, _) => {
                if let Some(p) = path {
                    self.open_in_new_tab(&p);
                }
            }
            (MenuAction::RemoveHistory, Target::HomeVideo { section, path, .. }) => {
                // Where the card is now (the list may have changed since the menu opened).
                let index = self.with_home(|home| {
                    let list = if *section == Section::PageGrid {
                        &home.page_videos
                    } else {
                        &home.recent
                    };
                    list.iter().position(|e| e.path == *path)
                });
                if let Some(index) = index {
                    self.remove_recent(*section, index);
                }
            }
            (MenuAction::Rename, Target::PanelFile(p)) => {
                if let Some(row) = self.siblings().0.iter().position(|f| f == p) {
                    self.edit_panel_row(PanelList::Folder, row);
                }
            }
            (
                MenuAction::Rename,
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
                    self.edit_panel_row(PanelList::Chapters, row);
                }
            }
            (MenuAction::Jump, Target::Chapter { time, .. }) => {
                self.apply(PlayerCommand::Seek(SeekTarget::Absolute(*time)));
            }
            (
                MenuAction::RemoveChapter,
                Target::Chapter {
                    bookmark: Some(id), ..
                },
            ) => {
                self.remove_bookmark(*id);
            }
            (
                MenuAction::StarChapter | MenuAction::UnstarChapter,
                Target::Chapter {
                    bookmark: Some(id), ..
                },
            ) => {
                self.toggle_bookmark_favorite(*id);
            }
            (MenuAction::Thumbnail, Target::Video { time }) => {
                if self.set_thumbnail_at(*time) {
                    self.note(strings.get_thumbnail_set());
                }
            }
            (MenuAction::Chapter, Target::Video { time }) => {
                if let Some(row) = self.add_chapter_at(*time) {
                    self.edit_panel_row(PanelList::Chapters, row);
                }
            }
            (MenuAction::CopyFrame, Target::Video { .. }) => self.copy_frame(),
            (MenuAction::CopyTime, Target::Video { time }) => {
                let name = self
                    .current_path()
                    .map(|p| crate::folder::file_name(&p))
                    .unwrap_or_default();
                let text = format!("{name} {}", Clock(*time));
                self.copy_text(text, strings.get_copied());
            }
            (MenuAction::CloseTab, Target::BrowseTab(id)) => self.close_by_id(*id),
            (MenuAction::NewTab, _) => self.new_browse_tab(),
            (MenuAction::NewWindow, _) => self.new_window(),
            (MenuAction::MoveToNewWindow, Target::Tab(id) | Target::BrowseTab(id)) => {
                self.move_tab_to_new_window(*id, None)
            }
            (MenuAction::OpenFolderNewTab, _) => {
                if let Some(dir) = path {
                    self.show_page_in_new_tab(Page::Folder(dir));
                }
            }
            (MenuAction::OpenPlaylistNewTab, _) => {
                if let Some(id) = self.playlist_id(&target) {
                    self.show_page_in_new_tab(Page::Playlist(id));
                }
            }
            (MenuAction::MuteTab | MenuAction::UnmuteTab, Target::Tab(id)) => {
                let mute = action == MenuAction::MuteTab;
                if let Some(i) = self.tab_by_id(*id) {
                    self.tabs[i].apply(PlayerCommand::SetMute(mute));
                    self.poke();
                }
            }
            (MenuAction::CloseTab, Target::Tab(id)) => {
                if let Some(i) = self.tab_by_id(*id) {
                    self.close_tab_at(i);
                }
            }
            (MenuAction::CloseOthers, Target::Tab(id)) => {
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
            (MenuAction::ReopenTab, _) => self.reopen_closed_tab(),
            (MenuAction::OpenFolder, _) => {
                if let Some(dir) = path {
                    self.show_page(Page::Folder(dir));
                }
            }
            (MenuAction::SaveFolder, _) => {
                if let Some(dir) = path {
                    self.save_folder(&dir);
                }
            }
            (MenuAction::AddSuggested, Target::AddFolder(dirs)) => {
                if let Some(dir) = usize::try_from(arg).ok().and_then(|i| dirs.get(i)) {
                    self.save_folder(dir);
                }
            }
            (MenuAction::ChooseFolder, _) => self.add_folder_dialog(),
            (MenuAction::OpenPlaylistRow, Target::RailPlaylists(ids)) => {
                if let Some(&id) = usize::try_from(arg).ok().and_then(|i| ids.get(i)) {
                    self.show_page(Page::Playlist(id));
                }
            }
            (MenuAction::OpenSaved, Target::RailFolders(dirs)) => {
                if let Some(dir) = usize::try_from(arg).ok().and_then(|i| dirs.get(i)) {
                    self.show_page(Page::Folder(dir.clone()));
                }
            }
            // From the rail's folder menu: the same choices as the + in the expanded sidebar.
            (MenuAction::AddFolderMore, _) => {
                let suggested = self.suggested_folders();
                if suggested.is_empty() {
                    self.add_folder_dialog();
                } else {
                    let target = Target::AddFolder(suggested);
                    let items = self.menu_items(&target);
                    self.reopen_menu(target, items);
                }
            }
            (MenuAction::UnsaveFolder, _) => {
                if let (Some(dir), Some(lib)) = (path, self.library.clone()) {
                    if let Err(e) = lib.remove_saved_folder(&dir) {
                        tracing::warn!("remove_saved_folder: {e}");
                    }
                    self.tree_expanded.remove(&dir);
                    self.refresh_history();
                }
            }
            (MenuAction::HideFolder, Target::HomeFolder(dir)) => {
                let section = self.with_home(|h| h.folders.iter().position(|f| f.path == *dir));
                if let Some(section) = section {
                    self.hide_home_folder(section);
                }
            }
            (MenuAction::Playlists, _) => {
                let Some(p) = path else { return };
                let (Some(lib), Some(media)) = (self.library.clone(), self.media_of(&p)) else {
                    return;
                };
                let items = playlist_choices(&lib, &media);
                self.reopen_menu(target, items);
            }
            (MenuAction::Playlist, _) => {
                if let Some(p) = path {
                    self.toggle_in_playlist(i64::from(arg), &p);
                }
            }
            (MenuAction::NewPlaylist, _) => {
                self.menu_input = Some(Input::NewPlaylist(path));
                self.reopen_menu(
                    target,
                    vec![
                        heading(MenuAction::NewPlaylist),
                        field(MenuAction::NamePlaylist, ""),
                    ],
                );
            }
            (MenuAction::OpenPlaylist, _) => {
                if let Some(id) = self.playlist_id(&target) {
                    self.show_page(Page::Playlist(id));
                }
            }
            (MenuAction::PlayAll, _) => {
                if let Some(id) = self.playlist_id(&target) {
                    self.play_playlist(id);
                }
            }
            (MenuAction::MoveUp | MenuAction::MoveDown, Target::Playlist(id)) => {
                let at = self.with_home(|h| h.playlists.iter().position(|p| p.id == *id));
                if let Some(at) = at {
                    self.move_playlist(at, move_target(action, at));
                }
            }
            (MenuAction::MoveUp | MenuAction::MoveDown, Target::HomeVideo { path, .. }) => {
                let at = self.with_home(|h| h.page_videos.iter().position(|e| e.path == *path));
                if let Some(at) = at {
                    self.move_page_video(at, move_target(action, at));
                }
            }
            (MenuAction::RenamePlaylist, _) => {
                if let Some(id) = self.playlist_id(&target) {
                    let name = self.with_home(|h| {
                        h.playlists
                            .iter()
                            .find(|p| p.id == id)
                            .map(|p| p.name.clone())
                            .unwrap_or_default()
                    });
                    self.menu_input = Some(Input::RenamePlaylist(id));
                    self.reopen_menu(target, vec![field(MenuAction::NamePlaylist, &name)]);
                }
            }
            (MenuAction::DeletePlaylist, _) => {
                let items = vec![
                    heading(MenuAction::AskDeletePlaylist),
                    item(MenuAction::DeletePlaylistConfirm),
                    item(MenuAction::Cancel),
                ];
                self.reopen_menu(target, items);
            }
            (MenuAction::DeletePlaylistConfirm, _) => {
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
            (MenuAction::RemoveFromPlaylist, _) => {
                if let (Some(id), Some(p)) = (self.playlist_id(&target), path) {
                    self.toggle_in_playlist(id, &p);
                }
            }
            (MenuAction::Cancel, _) => {}
            _ => tracing::debug!(
                "menu action {} does not apply to {target:?}",
                action.as_str()
            ),
        }
    }

    /// The second step of "Locations": every place the file is in, one per row.
    fn locations_items(&self, file: &Path) -> Vec<ContextItem> {
        let home = super::home_dir();
        let roots = self.saved_roots();
        let mut items = vec![caption(MenuAction::LocationsHeading)];
        items.extend(
            crate::dupes::locations(file)
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let folder = crate::dupes::short_folder(c, &roots, home.as_deref(), 30);
                    ContextItem {
                        text: format!(
                            "{folder}{}{}",
                            std::path::MAIN_SEPARATOR,
                            crate::folder::file_name(c)
                        )
                        .into(),
                        arg: i as i32,
                        checked: c == file,
                        ..item(MenuAction::RevealCopy)
                    }
                }),
        );
        items
    }

    /// Says what a favorite change did (`result` is whether the video is a favorite now) and
    /// refreshes the lists that show favorites. `what` names the change in the log.
    fn finish_favorite(&self, what: &str, result: vuna_library::Result<bool>) {
        match result {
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
            Err(e) => tracing::warn!("{what}: {e}"),
        }
    }

    /// `s`: star or unstar the visible video.
    pub fn toggle_favorite_current(&mut self) {
        let (Some(lib), Some(media)) = (self.library.clone(), self.tab().media.clone()) else {
            return;
        };
        let path = self.tab().path.clone();
        let result = lib.toggle_favorite(&media).and_then(|on| {
            // In case it left the history while playing.
            if let (true, Some(path)) = (on, &path) {
                remember_path(&lib, &media, path)?;
            }
            Ok(on)
        });
        self.finish_favorite("toggle_favorite", result);
    }

    /// Opens the side panel on `list` (the folder or the chapters) with `row` in rename mode.
    pub fn edit_panel_row(&self, list: PanelList, row: usize) {
        let ui = self.ui();
        ui.set_panel_tab(list.to_i32());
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

/// The playlists to put a video in, each ticked if the video is in it, and "New playlist".
fn playlist_choices(lib: &vuna_library::Library, media: &MediaId) -> Vec<ContextItem> {
    let inside = lib.playlists_containing(media).unwrap_or_default();
    let mut items: Vec<ContextItem> = lib
        .playlists()
        .unwrap_or_default()
        .iter()
        .map(|pl| ContextItem {
            text: pl.name.as_str().into(),
            arg: pl.id as i32,
            checked: inside.contains(&pl.id),
            ..item(MenuAction::Playlist)
        })
        .collect();
    items.push(divided(MenuAction::NewPlaylist, items.is_empty()));
    items
}

/// Records where a video added to a playlist or the favorites lives, so those lists show it
/// even if it was never opened. Canonicalized like `App::open_at` does before recording an
/// open, so adding a file and opening it later store one path, not two spellings of it.
pub(super) fn remember_path(
    lib: &vuna_library::Library,
    media: &MediaId,
    path: &std::path::Path,
) -> vuna_library::Result<()> {
    let path = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    lib.remember_path(media, &path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_names_round_trip() {
        for &action in MenuAction::ALL {
            assert_eq!(action.as_str().parse(), Ok(action));
        }
        for &kind in MenuKind::ALL {
            assert_eq!(kind.as_str().parse(), Ok(kind));
        }
        assert_eq!("no-such-action".parse::<MenuAction>(), Err(()));
        assert_eq!("".parse::<MenuKind>(), Err(()));
    }

    #[test]
    fn moving_stays_at_the_top() {
        assert_eq!(move_target(MenuAction::MoveUp, 0), 0);
        assert_eq!(move_target(MenuAction::MoveUp, 3), 2);
        assert_eq!(move_target(MenuAction::MoveDown, 3), 4);
    }

    #[test]
    fn a_divider_only_after_something() {
        assert!(!divided(MenuAction::NewTab, true).separator);
        assert!(divided(MenuAction::NewTab, false).separator);
    }
}
