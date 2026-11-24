//! What was right-clicked and which rows the menu shows for it.

use super::photo::Surface;
use super::video::{VideoMenuCtx, video_menu_items};
use super::{MenuAction, MenuKind};
use crate::ContextItem;
use crate::app::App;
use crate::codes::{PanelList, Section};
use crate::home::Page;
use crate::sync::MutexExt;
use crate::viewer::opening::PhotoOpening;
use crate::windows;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::path::{Path, PathBuf};
use vuna_core::{Clock, MediaId, TabId};
use vuna_volumes::VolumeId;

/// What a menu was opened on, by identity rather than by row: lists can change while the
/// menu is open (a download finishing in the folder, thumbnails arriving), and an action must
/// never land on a different item.
#[derive(Clone, Debug)]
pub enum Target {
    /// The playing video, at the moment that was right-clicked. Its file is kept: playback may
    /// have moved on to another video by the time an action is chosen. `overlay`: it plays over
    /// a page, so it can be moved into a tab of its own.
    Video {
        time: f64,
        path: Option<PathBuf>,
        overlay: bool,
    },
    /// A part of the video editor's strip. The part and the playhead were set by the click, so
    /// the actions work on what the editor already has chosen.
    EditStrip,
    /// A card or row on Home: `section` as in [`App::home_video`].
    HomeVideo {
        section: Section,
        path: PathBuf,
    },
    /// A photo card of a listing: `section` as in [`App::home_entry`].
    HomePhoto {
        section: Section,
        path: PathBuf,
    },
    /// The photo in the viewer (a photo tab or the overlay), as it was when right-clicked.
    Photo {
        path: PathBuf,
        overlay: bool,
    },
    /// A folder section on Home.
    HomeFolder(PathBuf),
    /// Side panel rows: a file in the same folder, a chapter, a favorite scene, a queued video.
    PanelFile(PathBuf),
    Chapter {
        time: f64,
        bookmark: Option<i64>,
        /// The first chapter of a video, which has no row of its own until it is named.
        implicit: bool,
    },
    FavoriteScene {
        time: f64,
        id: i64,
    },
    Queued(PathBuf),
    Tab(TabId),
    /// A browse tab in the strip (D-056).
    BrowseTab(TabId),
    /// The empty part of the tab strip, or the tab column (D-092).
    TabBar,
    /// A folder in the sidebar tree.
    Tree(PathBuf),
    /// A playlist in the sidebar.
    Playlist(i64),
    /// A mix list suggestion on Home or on the mix list page, by its word.
    Mix(String),
    /// A row of the Video editing page, by its video.
    VideoEdit(PathBuf),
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
    /// A removable volume in the sidebar's Devices section (D-085).
    Device(VolumeId),
    /// The device button of the icon rail: the volumes it listed.
    RailDevices(Vec<VolumeId>),
    /// Several picked cards of the page, in the order shown, as they were when the menu opened.
    Selection(Vec<(PathBuf, crate::selection::Kind)>),
    /// The empty part of a folder page, or its new folder button: the folder on show.
    FolderPage(PathBuf),
    /// A page of the sidebar under Home, or (None) its "More" row.
    SidebarNav(Option<crate::sidebar_layout::NavId>),
}

/// What the text typed into the menu is for.
#[derive(Clone, Debug)]
pub enum Input {
    /// A new playlist, with the video to put in it first.
    NewPlaylist(Option<PathBuf>),
    RenamePlaylist(i64),
    /// A new name for this video file (the extension is kept unless another one is typed).
    RenameFile(PathBuf),
    /// A new playlist for the picked cards (their videos go in).
    NewPlaylistFor(Vec<(PathBuf, crate::selection::Kind)>),
    /// A new folder inside this folder.
    NewFolder(PathBuf),
    /// A new name for this folder.
    RenameFolder(PathBuf),
}

pub(super) fn item(action: MenuAction) -> ContextItem {
    ContextItem {
        action: action.as_str().into(),
        ..Default::default()
    }
}

pub(super) fn heading(action: MenuAction) -> ContextItem {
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

pub(super) fn field(action: MenuAction, text: &str) -> ContextItem {
    ContextItem {
        kind: 2,
        text: text.into(),
        ..item(action)
    }
}

/// An item with a right-aligned time or shortcut.
pub(super) fn hinted(action: MenuAction, hint: impl Into<slint::SharedString>) -> ContextItem {
    ContextItem {
        hint: hint.into(),
        ..item(action)
    }
}

/// An item with a divider above it.
pub(super) fn after_line(action: MenuAction) -> ContextItem {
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
pub(super) fn move_target(action: MenuAction, at: usize) -> usize {
    if action == MenuAction::MoveUp {
        at.saturating_sub(1)
    } else {
        at + 1
    }
}

impl App {
    /// Called when an element asks for its menu (`kind` and `a`/`b` as sent by the UI). `x`, `y`
    /// are window coordinates of the click.
    pub fn open_menu(&mut self, kind: MenuKind, a: i32, b: i32, x: f32, y: f32) {
        // A card among several picked ones: the menu is for all of them.
        let picked = match kind {
            MenuKind::Item => self.selection_menu_target(a, b),
            _ => None,
        };
        let Some(target) = picked.or_else(|| self.menu_target_of(kind, a, b)) else {
            return;
        };
        let mut items = self.menu_items(&target);
        // The button goes straight to the name field.
        if let (MenuKind::NewFolder, Target::FolderPage(_)) = (kind, &target) {
            items = vec![field(MenuAction::NameFolder, &self.new_folder_name())];
        }
        if items.is_empty() {
            return;
        }
        // A right click elsewhere gives up a rename in place.
        self.end_inline_rename();
        self.menu_input = match (&target, kind) {
            (Target::CreatePlaylist, _) => Some(Input::NewPlaylist(None)),
            (Target::FolderPage(dir), MenuKind::NewFolder) => Some(Input::NewFolder(dir.clone())),
            _ => None,
        };
        let ui = self.ui();
        ui.set_menu_items(ModelRc::new(VecModel::from(items)));
        ui.set_menu_x(x);
        ui.set_menu_y(y);
        ui.set_menu_peek(false);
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
                path: self.current_path(),
                overlay: false,
            },
            MenuKind::EditStrip if self.video_editing() => Target::EditStrip,
            MenuKind::EditStrip => return None,
            MenuKind::Item => match Section::from_i32(a)? {
                // The Library page's queue strip: the same actions as the queue panel.
                Section::Queue => Target::Queued(self.queue.get(index)?.clone()),
                section => match self.home_video(section, index) {
                    Some(path) => Target::HomeVideo { section, path },
                    None => Target::HomePhoto {
                        section,
                        path: self
                            .home_entry(section, index)
                            .filter(|e| e.kind == crate::photo::EntryKind::Photo)?
                            .path,
                    },
                },
            },
            MenuKind::Photo => self.viewer_target()?,
            MenuKind::DupeCopy => Target::DupeCopy(self.dupe_copy_path(first, index)?),
            MenuKind::HomeFolder => Target::HomeFolder(
                self.with_home(|h| h.folders.get(first).map(|f| f.path.clone()))?,
            ),
            MenuKind::Panel => match PanelList::from_i32(a) {
                Some(PanelList::Folder) => match self.front_session() {
                    // The viewer's own list: only a video has these actions.
                    Some(s) => {
                        let path = s.list.get(index)?.clone();
                        if !crate::folder::is_video_file(&path) {
                            return None;
                        }
                        Target::PanelFile(path)
                    }
                    None => Target::PanelFile(self.siblings().0.get(index)?.clone()),
                },
                Some(PanelList::Chapters) => {
                    let markers = self.video().markers();
                    let m = markers.get(index)?;
                    Target::Chapter {
                        time: m.time,
                        bookmark: m.bookmark,
                        implicit: m.implicit,
                    }
                }
                Some(PanelList::FavoriteScenes) => {
                    let f = self.video().favorite_scenes.get(index)?;
                    Target::FavoriteScene {
                        time: f.time,
                        id: f.id,
                    }
                }
                Some(PanelList::Queue) | None => Target::Queued(self.queue.get(index)?.clone()),
            },
            MenuKind::TabBar => Target::TabBar,
            MenuKind::FolderPage | MenuKind::NewFolder => match &self.page {
                Page::Folder(dir) if self.showing_home => Target::FolderPage(dir.clone()),
                _ => return None,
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
            MenuKind::Subfolder => Target::Tree(self.view.tile_paths.borrow().get(first)?.clone()),
            MenuKind::VideoEdit => Target::VideoEdit(self.video_edit_listed(a)?),
            MenuKind::Playlist => Target::Playlist(self.playlist_at(first)?),
            MenuKind::Mix => {
                Target::Mix(self.with_home(|h| h.mixes.get(first).map(|m| m.key.clone()))?)
            }
            // The more button on a playlist's page.
            MenuKind::ThisPlaylist => match self.page.clone() {
                Page::Playlist(id) => Target::Playlist(id),
                Page::MixDetail(key) => Target::Mix(key),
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
            MenuKind::SidebarNav => self.sidebar_nav_target(a)?,
            MenuKind::RailFolders => Target::RailFolders(self.saved_dirs()),
            MenuKind::Device => Target::Device(self.device_at(first)?.id),
            MenuKind::RailDevices => {
                let ids: Vec<VolumeId> = self.view.device_rows.borrow().clone();
                if ids.is_empty() {
                    return None;
                }
                Target::RailDevices(ids)
            }
        })
    }

    /// The folders the sidebar's "add a folder" offers.
    pub(super) fn suggested_folders(&self) -> Vec<PathBuf> {
        self.with_home(|h| h.suggested.iter().map(|(p, _)| p.clone()).collect())
    }

    /// The file or folder a target refers to, if any.
    pub(super) fn target_path(&self, target: &Target) -> Option<PathBuf> {
        match target {
            Target::Video { path, .. } => path.clone(),
            Target::HomeVideo { path, .. }
            | Target::HomePhoto { path, .. }
            | Target::Photo { path, .. }
            | Target::HomeFolder(path)
            | Target::PanelFile(path)
            | Target::Queued(path)
            | Target::VideoEdit(path)
            | Target::DupeCopy(path)
            | Target::FolderPage(path)
            | Target::Tree(path) => Some(path.clone()),
            Target::Tab(id) => self.tab_by_id(*id).and_then(|i| self.tabs[i].path.clone()),
            Target::Device(id) => crate::volumes::list()
                .iter()
                .find(|v| v.id == *id)
                .map(|v| v.mount_path.clone()),
            Target::Chapter { .. }
            | Target::EditStrip
            | Target::FavoriteScene { .. }
            | Target::Playlist(_)
            | Target::Mix(_)
            | Target::BrowseTab(_)
            | Target::TabBar
            | Target::AddFolder(_)
            | Target::RailFolders(_)
            | Target::RailPlaylists(_)
            | Target::RailDevices(_)
            | Target::Selection(_)
            | Target::SidebarNav(_)
            | Target::CreatePlaylist => None,
        }
    }

    pub(super) fn tab_by_id(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// The fingerprint of a file, from what we already know or computed now (a few MB read:
    /// only for an action the user chose, never just to show a menu).
    pub(in crate::app) fn media_of(&self, path: &std::path::Path) -> Option<MediaId> {
        self.known_media(path)
            .or_else(|| vuna_library::fingerprint(path).ok())
    }

    /// The fingerprint if a tab, Home or the side panel already computed it.
    pub(in crate::app) fn known_media(&self, path: &std::path::Path) -> Option<MediaId> {
        if let Some(t) = self
            .tabs
            .iter()
            .find(|t| t.path.as_deref() == Some(path) && t.media.is_some())
        {
            return t.media.clone();
        }
        {
            let mut home = self.home.locked();
            if let Some(e) = home
                .all_entries_mut()
                .find(|e| e.path == path && e.media.is_some())
            {
                return e.media.clone();
            }
        }
        self.sibling_thumbs
            .locked()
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
        after_line(self.not_interested_action(path))
    }

    /// "Not interested" or its undo, as the video stands.
    fn not_interested_action(&self, path: &std::path::Path) -> MenuAction {
        if self.is_not_interested(path) {
            MenuAction::Interested
        } else {
            MenuAction::NotInterested
        }
    }

    /// Anything is playing (or paused) in a tab, so a queue makes sense.
    pub(in crate::app) fn has_player(&self) -> bool {
        !self.open_tab_indices().is_empty()
    }

    /// Actions for a video file: play, queue, favorite, then path actions.
    fn video_items(&self, path: &std::path::Path, play: &[MenuAction]) -> Vec<ContextItem> {
        let mut items = super::resume::play_items(self.resume_point(path), play);
        if (self.has_player() || self.overlay_video_live())
            && self.current_path().as_deref() != Some(path)
        {
            items.push(after_line(MenuAction::PlayNext));
            items.push(item(MenuAction::Queue));
        }
        items.push(after_line(self.favorite_action(path)));
        items.push(item(MenuAction::Playlists));
        items.push(after_line(MenuAction::RenameFile));
        items.push(item(MenuAction::CopyPath));
        items.push(item(MenuAction::Reveal));
        items.push(item(MenuAction::ShowInFolder));
        // The same file is in other places too (D-069): they can be listed.
        if crate::dupes::copies_of(path) >= 2 {
            items.push(item(MenuAction::Locations));
        }
        items
    }

    pub(super) fn menu_items(&self, target: &Target) -> Vec<ContextItem> {
        let path = self.target_path(target);
        match target {
            Target::Video { time, overlay, .. } => self.playing_video_items(*time, path, *overlay),
            Target::EditStrip => self.edit_strip_items(),
            Target::HomeVideo { section, .. } => self.home_video_items(*section, path),
            Target::HomePhoto { .. } => {
                let mut items = self.photo_menu_items(Surface::Tile, path.as_deref());
                // A photo has a history entry only if it was viewed and recorded as such.
                let recorded = path.as_deref().is_some_and(|p| self.has_history_entry(p));
                let trash = items
                    .iter()
                    .position(|i| i.action == MenuAction::Trash.as_str());
                if let (true, Some(at)) = (recorded, trash) {
                    items.insert(at, item(MenuAction::RemoveHistory));
                }
                // On a folder page the card goes to the trash at once, as Delete does.
                for row in &mut items {
                    if row.action == MenuAction::Trash.as_str() {
                        row.action = MenuAction::TrashNow.as_str().into();
                    }
                }
                items
            }
            Target::Selection(picked) => self.selection_menu_items(picked),
            Target::Photo { overlay, .. } => self.photo_menu_items(
                if *overlay {
                    Surface::Overlay
                } else {
                    Surface::Tab
                },
                path.as_deref(),
            ),
            Target::PanelFile(_) => {
                let Some(path) = path else { return Vec::new() };
                let in_viewer = self.front_session().is_some();
                let playing = match self.front_session() {
                    Some(s) => s.path().map(std::path::Path::to_path_buf),
                    None => self.current_path(),
                };
                let mut items = if playing.as_deref() == Some(path.as_path()) {
                    self.video_items(&path, &[])
                } else {
                    self.video_items(&path, &[MenuAction::Play, MenuAction::PlayNewTab])
                };
                // The row renames itself in place; not the menu's own field.
                items.retain(|i| i.action != MenuAction::RenameFile.as_str());
                if !in_viewer {
                    items.push(after_line(MenuAction::Rename));
                }
                items.push(self.not_interested_item(&path));
                if let Some(first) = items.first_mut() {
                    first.separator = false;
                }
                items
            }
            Target::Queued(_) => {
                let Some(path) = path else { return Vec::new() };
                let mut items =
                    super::resume::play_items(self.resume_point(&path), &[MenuAction::Play]);
                items.extend([
                    item(MenuAction::Unqueue),
                    item(MenuAction::ClearQueue),
                    after_line(self.favorite_action(&path)),
                    item(MenuAction::Playlists),
                    after_line(MenuAction::RenameFile),
                    item(MenuAction::CopyPath),
                    item(MenuAction::Reveal),
                    item(MenuAction::ShowInFolder),
                    self.not_interested_item(&path),
                ]);
                items
            }
            Target::DupeCopy(_) => {
                let Some(path) = path else {
                    return Vec::new();
                };
                let photo = crate::folder::is_media_file(&path, crate::folder::MediaKinds::IMAGE);
                vec![
                    item(if photo {
                        MenuAction::PlayNewTab
                    } else {
                        MenuAction::Play
                    }),
                    after_line(MenuAction::RenameFile),
                    item(MenuAction::CopyPath),
                    item(MenuAction::Reveal),
                ]
            }
            Target::Chapter {
                time,
                bookmark,
                implicit,
            } => self.chapter_items(*time, *bookmark, *implicit),
            Target::FavoriteScene { time, .. } => vec![
                hinted(MenuAction::Jump, Clock(*time).to_string()),
                item(MenuAction::Rename),
                item(MenuAction::ChangeTime),
                after_line(MenuAction::RemoveFavoriteScene),
            ],
            Target::Tab(id) => self.tab_items(*id),
            Target::BrowseTab(_) => self.browse_tab_items(),
            Target::TabBar => self.tab_bar_items(),
            Target::SidebarNav(id) => self.sidebar_nav_items(*id),
            Target::FolderPage(_) => vec![item(MenuAction::NewFolder), item(MenuAction::Reload)],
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
                items.push(after_line(MenuAction::RenameFolder));
                items.push(item(MenuAction::CopyPath));
                items.push(item(MenuAction::Reveal));
                items
            }
            Target::Playlist(id) => self.playlist_menu_items(*id),
            Target::VideoEdit(video) => {
                let archived = self.video_edit_archived(video);
                // A video that is not there (moved, or its drive out) cannot be opened; the
                // rest of the menu is still what can be done with its edit.
                let open = (!self.video_edit_missing(video)).then(|| item(MenuAction::OpenEdit));
                open.into_iter()
                    .chain([
                        item(if archived {
                            MenuAction::UnarchiveEdit
                        } else {
                            MenuAction::ArchiveEdit
                        }),
                        item(MenuAction::DiscardEdit),
                        after_line(MenuAction::Reveal),
                        item(MenuAction::CopyPath),
                    ])
                    .collect()
            }
            Target::Mix(_) => vec![
                item(MenuAction::Play),
                item(MenuAction::SaveMix),
                after_line(MenuAction::DismissMix),
            ],
            Target::Tree(_) => {
                let Some(dir) = path else { return Vec::new() };
                let mut items = vec![
                    item(MenuAction::OpenFolder),
                    item(MenuAction::OpenFolderNewTab),
                ];
                items.push(item(self.save_toggle(&dir)));
                items.push(after_line(MenuAction::RenameFolder));
                items.push(item(MenuAction::CopyPath));
                items.push(item(MenuAction::Reveal));
                items
            }
            Target::Device(_) => {
                let Some(dir) = path else { return Vec::new() };
                let mut items = vec![
                    item(MenuAction::OpenDevice),
                    item(MenuAction::OpenFolderNewTab),
                ];
                items.push(item(self.save_toggle(&dir)));
                items.push(after_line(MenuAction::Reveal));
                items.push(item(MenuAction::CopyPath));
                items.push(after_line(MenuAction::Eject));
                items
            }
            Target::RailDevices(ids) => {
                let here = self
                    .front_location()
                    .and_then(|p| crate::volumes::volume_of(&p))
                    .map(|v| v.id);
                let unnamed = self.unnamed_drive();
                let mut items = vec![caption(MenuAction::DevicesHeading)];
                let volumes = crate::volumes::list();
                items.extend(ids.iter().enumerate().filter_map(|(i, id)| {
                    let v = volumes.iter().find(|v| v.id == *id)?;
                    Some(ContextItem {
                        text: crate::view::devices::device_name(&v.label, &unnamed).into(),
                        arg: i as i32,
                        checked: here.as_ref() == Some(id),
                        ..item(MenuAction::OpenDevice)
                    })
                }));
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
                let home = self.home.locked();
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

    /// The row that saves the folder to the sidebar, or takes it out when it is there.
    fn save_toggle(&self, dir: &Path) -> MenuAction {
        if self.is_saved_folder(dir) {
            MenuAction::UnsaveFolder
        } else {
            MenuAction::SaveFolder
        }
    }

    /// The folder is one of the sidebar's own.
    fn is_saved_folder(&self, dir: &Path) -> bool {
        self.with_home(|h| h.saved.iter().any(|(p, _)| p == dir))
    }

    /// The video being played, at the moment that was right-clicked.
    fn playing_video_items(
        &self,
        time: f64,
        path: Option<PathBuf>,
        overlay: bool,
    ) -> Vec<ContextItem> {
        let Some(path) = path else { return Vec::new() };
        video_menu_items(&VideoMenuCtx {
            overlay,
            looping: self.video().sync.looping,
            favorite: self.favorite_action(&path),
            not_interested: self.not_interested_action(&path),
            copies: crate::dupes::copies_of(&path),
            time,
            editing: self.video_editing(),
        })
    }

    /// The video editor's strip: what the parts and the playhead allow. The rows read the state
    /// the editor handed to the window, so nothing is looked up twice.
    fn edit_strip_items(&self) -> Vec<ContextItem> {
        use crate::keymap::{Action, key_label_compact as key};
        let ui = self.ui();
        let st = ui.global::<crate::VideoEditState>();
        if !st.get_ready() {
            return Vec::new();
        }
        let mut items = vec![
            hinted(MenuAction::EditSplit, key(Action::EditSplit)),
            if st.get_selected_kept() {
                hinted(MenuAction::EditSkip, key(Action::EditRemove))
            } else {
                hinted(MenuAction::EditUse, key(Action::EditRemove))
            },
            hinted(MenuAction::EditKeepOnly, key(Action::EditKeepOnly)),
            ContextItem {
                separator: true,
                ..hinted(MenuAction::EditStart, key(Action::EditStartHere))
            },
            hinted(MenuAction::EditEnd, key(Action::EditEndHere)),
            after_line(MenuAction::EditSelectAll),
        ];
        if st.get_modified() {
            items.push(hinted(MenuAction::EditInvert, key(Action::EditInvert)));
            items.push(hinted(MenuAction::EditPreview, key(Action::EditPreview)));
        }
        if self.video_edit_can_paste() {
            items.push(ContextItem {
                separator: true,
                ..hinted(MenuAction::EditPaste, key(Action::EditPaste))
            });
        }
        let mut divider = true;
        if st.get_can_undo() {
            items.push(ContextItem {
                separator: divider,
                ..hinted(MenuAction::EditUndo, key(Action::EditUndo))
            });
            divider = false;
        }
        if st.get_can_redo() {
            items.push(ContextItem {
                separator: divider,
                ..hinted(MenuAction::EditRedo, key(Action::EditRedo))
            });
        }
        items
    }

    /// A card or row on Home or in a list page.
    fn home_video_items(&self, section: Section, path: Option<PathBuf>) -> Vec<ContextItem> {
        let Some(path) = path else { return Vec::new() };
        // A click plays the video as the next page of the tab (D-193): the tab is a way of its
        // own then, and when that is what a click does already there is only one way to offer.
        let plays: &[MenuAction] = if self.video_opening() == PhotoOpening::Overlay {
            &[MenuAction::Play, MenuAction::PlayNewTab]
        } else {
            &[MenuAction::Play]
        };
        let mut items = self.video_items(&path, plays);
        // A song can be trimmed (its editor opens in a tab of its own), after its plays.
        if crate::folder::is_audio_file(&path) && crate::edit_host::video_edit_available() {
            let at = items
                .iter()
                .position(|i| i.separator)
                .unwrap_or(items.len());
            items.insert(at, after_line(MenuAction::TrimAudio));
        }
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
        // A folder page's cards can go to the trash (at once, with an undo note).
        if section == Section::PageGrid && matches!(self.page, Page::Folder(_)) {
            items.push(after_line(MenuAction::TrashNow));
        }
        // Together, the two ways to see less of a video. It is offered wherever the video is
        // listed, as long as it has a history entry.
        if self.has_history_entry(&path) {
            items.push(item(MenuAction::RemoveHistory));
        }
        items
    }

    /// Whether the library has a history entry for the file at `path`: its own rows by path,
    /// so no file is read just to show a menu.
    pub(in crate::app) fn has_history_entry(&self, path: &Path) -> bool {
        self.library.as_ref().is_some_and(|lib| {
            lib.history_media_at(std::slice::from_ref(&path.to_path_buf()))
                .is_ok_and(|rows| !rows.is_empty())
        })
    }

    /// A chapter row. The first chapter (at 0:00) can be renamed but not moved or deleted, and
    /// chapters from the file itself can't be changed at all.
    fn chapter_items(&self, time: f64, bookmark: Option<i64>, implicit: bool) -> Vec<ContextItem> {
        let mut items = vec![hinted(MenuAction::Jump, Clock(time).to_string())];
        let editable = bookmark.is_some() || implicit;
        let first = time < crate::tab::START_WINDOW;
        if editable {
            items.push(item(MenuAction::Rename));
        }
        if bookmark.is_some() && !first {
            items.push(item(MenuAction::MoveChapter));
            items.push(item(MenuAction::ChangeTime));
        }
        items.push(item(MenuAction::FavoriteScene));
        if bookmark.is_some() && !first {
            items.push(after_line(MenuAction::RemoveChapter));
        }
        items
    }

    fn tab_items(&self, id: TabId) -> Vec<ContextItem> {
        let i = self.tab_by_id(id).unwrap_or(usize::MAX);
        // Per-tab mute (the tab keeps playing, D-058); the state is that tab's mpv `mute`.
        let muted = self.tabs.get(i).is_some_and(|t| t.state.muted);
        // A photo has no sound to mute.
        let mut items = if self.tabs.get(i).is_some_and(|t| t.is_photo()) {
            vec![item(MenuAction::CloseTab)]
        } else {
            vec![
                item(if muted {
                    MenuAction::UnmuteTab
                } else {
                    MenuAction::MuteTab
                }),
                after_line(MenuAction::CloseTab),
            ]
        };
        if self.open_tab_indices().len() > 1 {
            items.push(item(MenuAction::CloseOthers));
        }
        if !self.closed_tabs.is_empty() {
            items.push(item(MenuAction::ReopenTab));
        }
        if self.strip_order().len() > 1 {
            items.push(after_line(MenuAction::MoveToNewWindow));
        }
        // Another window can take even the only tab (D-089).
        if windows::count() > 1 {
            items.push(item(MenuAction::MoveToWindow));
        }
        if self.tabs.get(i).is_some_and(|t| t.path.is_some()) {
            items.push(after_line(MenuAction::RenameFile));
            items.push(item(MenuAction::CopyPath));
            items.push(item(MenuAction::Reveal));
        }
        items
    }

    /// The tab strip's empty part and the column's header: a tab, a window, where the tabs go.
    fn tab_bar_items(&self) -> Vec<ContextItem> {
        let left = self.tabs_left();
        let mut items = vec![item(MenuAction::NewTab), item(MenuAction::NewWindow)];
        items.push(after_line(if left {
            MenuAction::TabsTop
        } else {
            MenuAction::TabsLeft
        }));
        if left {
            items.push(item(if self.prefs.borrow().tab_column_collapsed {
                MenuAction::TabColumnExpand
            } else {
                MenuAction::TabColumnCollapse
            }));
        }
        items
    }

    fn browse_tab_items(&self) -> Vec<ContextItem> {
        // Every browse tab closes, Home too (D-088); the last tab of a window closes the window.
        let mut items = vec![
            item(MenuAction::CloseTab),
            divided(MenuAction::NewTab, false),
            item(MenuAction::NewWindow),
        ];
        // Alone in its window a tab has nowhere to move to.
        if self.strip_order().len() > 1 {
            items.push(item(MenuAction::MoveToNewWindow));
        }
        if windows::count() > 1 {
            items.push(item(MenuAction::MoveToWindow));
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
    pub(in crate::app) fn reopen_menu(&mut self, target: Target, items: Vec<ContextItem>) {
        let ui = self.ui();
        ui.set_menu_items(ModelRc::new(VecModel::from(items)));
        ui.set_menu_peek(false);
        ui.set_menu_open(true);
        self.menu_target = Some(target);
    }

    pub(super) fn playlist_id(&self, target: &Target) -> Option<i64> {
        match *target {
            Target::Playlist(id) => Some(id),
            _ => match self.page {
                Page::Playlist(id) => Some(id),
                _ => None,
            },
        }
    }

    /// The second step of "Locations": every place the file is in, one per row.
    pub(super) fn locations_items(&self, file: &Path) -> Vec<ContextItem> {
        let home = crate::app::home_dir();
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
}

/// The windows a tab can move to, one row each (D-089): its number and the tab in front there.
pub(super) fn window_choices(
    others: Vec<(usize, crate::windows::WindowId, String)>,
    name: impl Fn(usize) -> String,
) -> Vec<ContextItem> {
    others
        .into_iter()
        .map(|(number, id, title)| ContextItem {
            text: if title.is_empty() {
                name(number)
            } else {
                format!("{}  {title}", name(number))
            }
            .into(),
            arg: id as i32,
            ..item(MenuAction::MoveToWindowPick)
        })
        .collect()
}

/// The playlists to put a video in, each ticked if the video is in it, and "New playlist".
pub(super) fn playlist_choices(lib: &vuna_library::Library, media: &MediaId) -> Vec<ContextItem> {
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
    fn windows_are_named_by_number_and_front_tab() {
        let name = |n: usize| format!("Window {n}");
        let items = window_choices(vec![(1, 7, "a.mp4".into()), (3, 9, String::new())], name);
        let texts: Vec<_> = items.iter().map(|i| i.text.to_string()).collect();
        assert_eq!(texts, ["Window 1  a.mp4", "Window 3"]);
        assert_eq!(items[0].arg, 7);
        assert_eq!(items[1].arg, 9);
        assert!(items.iter().all(|i| i.action == "move-to-window-pick"));
        assert!(window_choices(Vec::new(), name).is_empty());
    }

    #[test]
    fn a_divider_only_after_something() {
        assert!(!divided(MenuAction::NewTab, true).separator);
        assert!(divided(MenuAction::NewTab, false).separator);
    }
}
