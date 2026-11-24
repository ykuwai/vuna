//! Running the chosen menu row: what each action does to the app.

use super::target::{
    after_line, field, heading, item, move_target, playlist_choices, window_choices,
};
use super::{Input, MenuAction, Target};
use crate::app::App;
use crate::app::rename_edit::{Route, route};
use crate::codes::{PanelList, Section, idx};
use crate::edit_host::EditRowAction;
use crate::home::Page;
use crate::marks::{self, MarkKind, MarksView};
use crate::sync::MutexExt;
use crate::windows;
use crate::{ContextItem, Strings};
use slint::ComponentHandle;
use std::time::Duration;
use vuna_core::{MediaId, PlayerCommand, SeekTarget};

impl App {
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
            Input::NewPlaylistFor(picked) => match lib.create_playlist(text) {
                Ok(id) => {
                    let (videos, photos) = crate::selection::videos_of(&picked);
                    self.add_videos_to_playlist(id, text.trim().to_owned(), videos, photos);
                    self.refresh_history();
                }
                Err(e) => tracing::warn!("create_playlist: {e}"),
            },
            Input::RenamePlaylist(id) => {
                if let Err(e) = lib.rename_playlist(id, text) {
                    tracing::warn!("rename_playlist: {e}");
                }
                self.refresh_history();
            }
            Input::NewFolder(dir) => {
                match crate::app::folder_tools::make_folder(&dir, text, cfg!(windows)) {
                    Ok(_) => self.folder_made(&dir),
                    Err(e) => {
                        // The menu opens again with the name as typed and what went wrong above it.
                        let message = self.rename_error_text(&e);
                        self.menu_input = Some(Input::NewFolder(dir.clone()));
                        self.reopen_menu(
                            Target::FolderPage(dir),
                            vec![
                                ContextItem {
                                    kind: 3,
                                    checked: true,
                                    text: message.into(),
                                    ..Default::default()
                                },
                                field(MenuAction::NameFolder, text),
                            ],
                        );
                    }
                }
            }
            Input::RenameFolder(dir) => {
                if let Err(e) = self.rename_folder(&dir, text) {
                    let message = self.rename_error_text(&e);
                    self.menu_input = Some(Input::RenameFolder(dir));
                    match self.menu_target.clone() {
                        Some(target) => self.reopen_menu(
                            target,
                            vec![
                                ContextItem {
                                    kind: 3,
                                    checked: true,
                                    text: message.into(),
                                    ..Default::default()
                                },
                                field(MenuAction::NameFolder, text),
                            ],
                        ),
                        None => self.note_error(message),
                    }
                }
            }
            Input::RenameFile(path) => {
                if let Err(e) = self.rename_file(&path, text) {
                    // The menu opens again with the name as typed and what went wrong above it.
                    let message = self.rename_error_text(&e);
                    self.menu_input = Some(Input::RenameFile(path));
                    match self.menu_target.clone() {
                        Some(target) => self.reopen_menu(
                            target,
                            vec![
                                ContextItem {
                                    kind: 3,
                                    checked: true,
                                    text: message.into(),
                                    ..Default::default()
                                },
                                field(MenuAction::NameFile, text),
                            ],
                        ),
                        None => self.note_error(message),
                    }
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
        if matches!(target, Target::Selection(_)) {
            self.selection_menu_action(action, arg, &target);
            return;
        }
        let path = self.target_path(&target);
        // The two rows of a video with a saved position are "Play" with the start forced.
        if matches!(action, MenuAction::ContinueFrom | MenuAction::PlayFromStart) {
            if let Some(p) = path {
                let at = match action {
                    MenuAction::ContinueFrom => self.resume_point(&p),
                    _ => Some(0.0),
                };
                match at {
                    Some(at) => self.play_with_start(&p, at, target, arg),
                    // The position went away since the menu opened: a plain play.
                    None => {
                        self.menu_target = Some(target);
                        self.menu_action(MenuAction::Play.as_str(), arg);
                    }
                }
            }
            return;
        }
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        match (action, &target) {
            (MenuAction::Play, Target::Mix(key)) => {
                if let Some(at) = self.mix_position(key) {
                    self.play_mix(at);
                }
            }
            // A song's card: its editor, in a tab of its own.
            (MenuAction::TrimAudio, _) => {
                if let Some(p) = path {
                    self.audio_edit_open(&p);
                }
            }
            // The rows of the Video editing page.
            (MenuAction::OpenEdit, Target::VideoEdit(p)) => {
                self.video_edit_row_do(EditRowAction::Open, p);
            }
            (MenuAction::ArchiveEdit | MenuAction::UnarchiveEdit, Target::VideoEdit(p)) => {
                self.video_edit_row_do(EditRowAction::Archive, p);
            }
            // Throwing the cuts away asks once, with "Cancel" first so that the click that
            // asked cannot answer it.
            (MenuAction::DiscardEdit, Target::VideoEdit(_)) => {
                self.reopen_menu(
                    target,
                    vec![
                        heading(MenuAction::AskDiscardEdit),
                        item(MenuAction::Cancel),
                        after_line(MenuAction::DiscardEditConfirm),
                    ],
                );
            }
            (MenuAction::DiscardEditConfirm, Target::VideoEdit(p)) => {
                self.video_edit_row_do(EditRowAction::Discard, p);
            }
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
            // The folder the file is in, as a page of the app (a video that plays goes back to
            // the pages).
            (MenuAction::ShowInFolder, _) => {
                if let Some(dir) = path.as_deref().and_then(std::path::Path::parent) {
                    self.show_page(crate::home::Page::Folder(dir.to_path_buf()));
                }
            }
            // A card or row of a list: its title turns into the field, in place. Where there is
            // nothing to edit in place (the playing video, a tab, a photo tile) the menu itself
            // shows the field.
            (MenuAction::RenameFolder, _) => {
                if let Some(dir) = path {
                    let name = dir
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.menu_input = Some(Input::RenameFolder(dir));
                    self.reopen_menu(target, vec![field(MenuAction::NameFolder, &name)]);
                }
            }
            (MenuAction::RenameFile, _) => match route(&target, path) {
                Some(Route::Inline { section, path }) => self.begin_inline_rename(section, path),
                Some(Route::MenuField(p)) => {
                    let stem = crate::folder::stem_title(&p);
                    self.menu_input = Some(Input::RenameFile(p));
                    self.reopen_menu(target, vec![field(MenuAction::NameFile, &stem)]);
                }
                None => {}
            },
            // A photo is starred by its path and a fingerprint read on a worker.
            (MenuAction::Favorite | MenuAction::Unfavorite, _)
                if path.as_deref().is_some_and(crate::folder::is_photo_file) =>
            {
                if let Some(p) = path {
                    self.set_photos_favorite(vec![p], action == MenuAction::Favorite);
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
                            *self.folder.locked() = None;
                            self.refresh_history();
                            self.sync();
                        }
                        Err(e) => tracing::warn!("set_not_interested: {e}"),
                    }
                }
            }
            (MenuAction::PlayNext | MenuAction::Queue, _) => {
                // A song goes to the music player's Up next, never to the videos' queue (D-083).
                if let Some(p) = path.as_ref().filter(|p| crate::folder::is_audio_file(p)) {
                    if action == MenuAction::PlayNext {
                        self.music_play_next(std::slice::from_ref(p));
                    } else {
                        self.music_add(p);
                    }
                } else if let Some(p) = path {
                    let next = action == MenuAction::PlayNext;
                    super::super::selection::queue_videos(
                        &mut self.queue,
                        std::slice::from_ref(&p),
                        next,
                    );
                    self.ensure_thumb(&p);
                    self.note(if next {
                        strings.get_playing_next()
                    } else {
                        strings.get_queued()
                    });
                    self.sync();
                }
            }
            (MenuAction::Unqueue, Target::Queued(p)) => {
                self.queue.retain(|q| q != p);
                self.sync();
            }
            (MenuAction::ClearQueue, _) => {
                self.queue.clear();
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
                    && let Some(i) = idx(arg)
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
                    // In the viewer's list the item goes on screen; in a tab it opens there.
                    let at = self
                        .front_session()
                        .and_then(|s| s.list.iter().position(|f| *f == p));
                    match at {
                        Some(i) => {
                            // "Continue from" / "Play from the beginning": the video starts
                            // there when the viewer gets to it (after this menu call returns).
                            if let Some(start) =
                                self.start_override_for(&crate::folder::canonical(&p))
                            {
                                self.carry_overlay_start(&p, start);
                            }
                            self.photo_panel_pick(i)
                        }
                        None => self.open(&p),
                    }
                }
            }
            (MenuAction::PlayNewTab, Target::DupeCopy(p)) if crate::folder::is_photo_file(p) => {
                self.open_photo(p, None, super::super::photo_view::Target::New);
            }
            (MenuAction::PlayNewTab, Target::HomePhoto { path: p, .. }) => {
                let list = self.page_photo_list();
                self.open_photo(p, Some(list), super::super::photo_view::Target::New);
            }
            (MenuAction::PlayNewTab, Target::Photo { path: p, overlay }) => {
                // The overlay moves into a tab, with the photos it was stepping through.
                if *overlay && self.overlay_open() && self.photo_path().as_deref() == Some(p) {
                    self.overlay_to_tab();
                } else {
                    self.open_photo(p, None, super::super::photo_view::Target::New);
                }
            }
            (MenuAction::OpenPhoto, Target::HomePhoto { section, path: p }) => {
                self.open_photo_tile(*section, p);
            }
            (MenuAction::EditPhoto, Target::Photo { .. }) => self.photo_edit_open(),
            (MenuAction::ResizePhoto, _) => {
                if let Some(p) = path {
                    self.photo_export_paths(vec![p]);
                }
            }
            (MenuAction::CopyImage, _) => {
                if let Some(p) = path {
                    self.copy_photo_at(p);
                }
            }
            (MenuAction::CopyName, _) => {
                if let Some(p) = path {
                    self.copy_text(crate::folder::file_name(&p), strings.get_copied());
                }
            }
            (MenuAction::PhotoInfo, _) => {
                if let Some(p) = path {
                    let items = self.info_items(&p);
                    self.reopen_menu(target, items);
                }
            }
            // A folder page's card: to the trash at once, as the Delete key does.
            (MenuAction::TrashNow, _) => {
                if let Some(p) = path {
                    self.trash_file_now(&p);
                }
            }
            (MenuAction::NewFolder, Target::FolderPage(dir)) => {
                let name = self.new_folder_name();
                self.menu_input = Some(Input::NewFolder(dir.clone()));
                self.reopen_menu(target.clone(), vec![field(MenuAction::NameFolder, &name)]);
            }
            (MenuAction::Reload, _) => {
                self.reload_listing();
            }
            (MenuAction::Trash, _) => {
                if let Some(p) = path {
                    if crate::volumes::is_removable_path(&p) {
                        self.note_error(strings.get_photo_trash_failed());
                    } else {
                        let items = self.trash_question();
                        self.reopen_menu(target, items);
                    }
                }
            }
            (MenuAction::TrashConfirm, _) => {
                if let Some(p) = path {
                    self.trash_photo(&p);
                }
            }
            // The video playing over a page moves into a tab of its own, from where it is.
            (MenuAction::PlayNewTab, Target::Video { overlay: true, .. }) => {
                self.viewer_play_video();
            }
            // And back: the video of a tab goes to the play page, from where it is.
            (MenuAction::WatchOnPage, _) => {
                self.tab_to_page();
            }
            // "Play" on a card is the same as a click on it.
            (
                MenuAction::Play,
                Target::HomeVideo {
                    section, path: p, ..
                },
            ) => {
                self.open_video_tile(*section, p);
            }
            (MenuAction::Play | MenuAction::PlayNewTab, _) => {
                if let Some(p) = path {
                    self.open_in_new_tab(&p);
                }
            }
            (MenuAction::RemoveHistory, Target::HomeVideo { section, path, .. }) => {
                // The history's own cards leave the row they are in (the same as the x on
                // them); anywhere else the card stays, and only its entry goes.
                let own = *section == Section::Recent
                    || (*section == Section::PageGrid && self.page == Page::History);
                // Where the card is now (the list may have changed since the menu opened).
                let index = own
                    .then(|| {
                        self.with_home(|home| {
                            let list = if *section == Section::PageGrid {
                                &home.page_videos
                            } else {
                                &home.recent
                            };
                            list.iter().position(|e| e.path == *path)
                        })
                    })
                    .flatten();
                match index {
                    Some(index) => self.remove_recent(*section, index),
                    None => self.remove_history_in_background(vec![path.clone()]),
                }
            }
            (MenuAction::RemoveHistory, Target::HomePhoto { path, .. }) => {
                self.remove_history_in_background(vec![path.clone()]);
            }
            (MenuAction::Rename, Target::PanelFile(p)) => {
                if let Some(row) = self.siblings().0.iter().position(|f| f == p) {
                    self.edit_panel_row(PanelList::Folder, row);
                }
            }
            (
                MenuAction::Rename,
                Target::Chapter {
                    bookmark, implicit, ..
                },
            ) => {
                let row = self.video().markers().iter().position(|m| {
                    (bookmark.is_some() && m.bookmark == *bookmark) || (*implicit && m.implicit)
                });
                if let Some(row) = row {
                    self.edit_panel_row(PanelList::Chapters, row);
                }
            }
            (
                MenuAction::ChangeTime,
                Target::Chapter {
                    bookmark: Some(id), ..
                },
            ) => {
                let row = self
                    .video()
                    .markers()
                    .iter()
                    .position(|m| m.bookmark == Some(*id));
                if let Some(row) = row {
                    self.edit_panel_time(PanelList::Chapters, row);
                }
            }
            (MenuAction::ChangeTime, Target::FavoriteScene { id, .. }) => {
                let row = self
                    .video()
                    .favorite_scenes
                    .iter()
                    .position(|f| f.id == *id);
                if let Some(row) = row {
                    self.edit_panel_time(PanelList::FavoriteScenes, row);
                }
            }
            (MenuAction::Rename, Target::FavoriteScene { id, .. }) => {
                let row = self
                    .video()
                    .favorite_scenes
                    .iter()
                    .position(|f| f.id == *id);
                if let Some(row) = row {
                    self.edit_panel_row(PanelList::FavoriteScenes, row);
                }
            }
            (MenuAction::Jump, Target::FavoriteScene { time, .. }) => {
                self.video_apply(PlayerCommand::Seek(SeekTarget::Absolute(*time)));
            }
            (MenuAction::RemoveFavoriteScene, Target::FavoriteScene { id, .. }) => {
                self.remove_favorite_scene(*id);
            }
            (
                MenuAction::MoveChapter,
                Target::Chapter {
                    bookmark: Some(id), ..
                },
            ) => {
                self.move_chapter_here(*id);
            }
            (MenuAction::FavoriteScene, Target::Chapter { time, .. }) => {
                if let Some(row) = self.add_favorite_scene_at(*time) {
                    self.edit_panel_row(PanelList::FavoriteScenes, row);
                }
            }
            (MenuAction::Jump, Target::Chapter { time, .. }) => {
                self.video_apply(PlayerCommand::Seek(SeekTarget::Absolute(*time)));
            }
            (
                MenuAction::RemoveChapter,
                Target::Chapter {
                    bookmark: Some(id), ..
                },
            ) => {
                self.remove_bookmark(*id);
            }
            (MenuAction::Thumbnail, Target::Video { time, .. }) => {
                if self.set_thumbnail_at(*time) {
                    self.note(strings.get_thumbnail_set());
                }
            }
            (MenuAction::Chapter, Target::Video { time, overlay, .. }) => {
                if let Some(row) = self.add_chapter_at(*time) {
                    if *overlay {
                        // The overlay's list only seeks: it opens on the chapters to show it.
                        self.overlay_video_open_list(PanelList::Chapters.to_i32());
                    } else {
                        self.edit_panel_row(PanelList::Chapters, row);
                    }
                }
            }
            (MenuAction::FavoriteScene, Target::Video { time, overlay, .. }) => {
                // On the overlay the new scene shows as a star on the seek bar.
                if let Some(row) = self.add_favorite_scene_at(*time)
                    && !*overlay
                {
                    self.edit_panel_row(PanelList::FavoriteScenes, row);
                }
            }
            (MenuAction::Loop, Target::Video { .. }) => self.toggle_loop(),
            (MenuAction::Cast, Target::Video { .. }) => self.toggle_cast(),
            (MenuAction::CopyFrame, Target::Video { .. }) => self.copy_frame(),
            (MenuAction::SaveFrame, Target::Video { .. }) => self.save_frame(),
            (MenuAction::EditPaste, Target::EditStrip) => self.video_edit_paste(),
            (act, Target::EditStrip) => {
                use crate::edit_host::EditKey;
                let key = match act {
                    MenuAction::EditSplit => EditKey::Split,
                    MenuAction::EditUse => EditKey::Use,
                    MenuAction::EditSkip => EditKey::Skip,
                    MenuAction::EditKeepOnly => EditKey::KeepOnly,
                    MenuAction::EditStart => EditKey::StartHere,
                    MenuAction::EditEnd => EditKey::EndHere,
                    MenuAction::EditSelectAll => EditKey::SelectAll,
                    MenuAction::EditInvert => EditKey::Invert,
                    MenuAction::EditUndo => EditKey::Undo,
                    MenuAction::EditRedo => EditKey::Redo,
                    MenuAction::EditPreview => EditKey::Preview,
                    _ => return,
                };
                self.video_edit_key(key);
            }
            (MenuAction::CloseTab, Target::BrowseTab(id)) => self.close_by_id(*id),
            (
                MenuAction::SidebarToMore | MenuAction::SidebarToBar | MenuAction::SidebarReset,
                Target::SidebarNav(id),
            ) => self.sidebar_nav_action(action, *id),
            (MenuAction::NewTab, _) => self.new_browse_tab(),
            (MenuAction::NewWindow, _) => self.new_window(),
            (MenuAction::TabsLeft, _) => self.set_tabs_left(true),
            (MenuAction::TabsTop, _) => self.set_tabs_left(false),
            (MenuAction::TabColumnCollapse | MenuAction::TabColumnExpand, _) => {
                self.toggle_tab_column()
            }
            (MenuAction::MoveToNewWindow, Target::Tab(id) | Target::BrowseTab(id)) => {
                self.move_tab_to_new_window(*id, None)
            }
            (MenuAction::MoveToWindow, Target::Tab(_) | Target::BrowseTab(_)) => {
                let items = window_choices(windows::others(self.window), |n| {
                    strings.invoke_window_name(n as i32).into()
                });
                if !items.is_empty() {
                    self.reopen_menu(target, items);
                }
            }
            (MenuAction::MoveToWindowPick, Target::Tab(id) | Target::BrowseTab(id)) => {
                if let Ok(window) = u32::try_from(arg) {
                    self.move_tab_to_window(*id, window, None);
                }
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
            (MenuAction::OpenDevice, Target::Device(id)) => self.open_device(id.as_str()),
            (MenuAction::OpenDevice, Target::RailDevices(ids)) => {
                if let Some(id) = idx(arg).and_then(|i| ids.get(i)) {
                    self.open_device(id.as_str());
                }
            }
            (MenuAction::Eject, Target::Device(id)) => self.eject_device(id.as_str()),
            (MenuAction::SaveFolder, _) => {
                if let Some(dir) = path {
                    self.save_folder(&dir);
                }
            }
            (MenuAction::AddSuggested, Target::AddFolder(dirs)) => {
                if let Some(dir) = idx(arg).and_then(|i| dirs.get(i)) {
                    self.save_folder(dir);
                }
            }
            (MenuAction::ChooseFolder, _) => self.add_folder_dialog(),
            (MenuAction::OpenPlaylistRow, Target::RailPlaylists(ids)) => {
                if let Some(&id) = idx(arg).and_then(|i| ids.get(i)) {
                    self.show_page(Page::Playlist(id));
                }
            }
            (MenuAction::OpenSaved, Target::RailFolders(dirs)) => {
                if let Some(dir) = idx(arg).and_then(|i| dirs.get(i)) {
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
                    // Its songs leave the music library (the pass drops them first).
                    crate::music::scan::request(lib.clone());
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
            (MenuAction::SaveMix, Target::Mix(key)) => {
                if let Some(at) = self.mix_position(key) {
                    self.save_mix(at);
                }
            }
            (MenuAction::DismissMix, Target::Mix(key)) => {
                if let Some(at) = self.mix_position(key) {
                    self.dismiss_mix(at);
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

    /// Says what a favorite change did (`result` is whether the video is a favorite now) and
    /// refreshes the lists that show favorites. `what` names the change in the log.
    pub(in crate::app) fn finish_favorite(&self, what: &str, result: vuna_library::Result<bool>) {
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
        // A photo on screen (the viewer over a page) is starred like the video would be; a video
        // playing in the viewer is a video.
        if !self.overlay_video_live() && self.photo_path().is_some() {
            self.toggle_photo_favorite_current();
            return;
        }
        let (Some(lib), Some(media)) = (self.library.clone(), self.video().media.clone()) else {
            return;
        };
        let path = self.video().path.clone();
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
    /// For the chapters and the favorite scenes, `row` is the number in their own list; they
    /// share one panel list, which shows both if it was leaving out the kind asked for.
    pub fn edit_panel_row(&self, list: PanelList, row: usize) {
        self.open_panel_row(list, row, false);
    }

    /// Like [`App::edit_panel_row`], with the time of the chapter or favorite scene in the field
    /// instead of its name.
    fn edit_panel_time(&self, list: PanelList, row: usize) {
        self.open_panel_row(list, row, true);
    }

    fn open_panel_row(&self, list: PanelList, row: usize, time: bool) {
        let ui = self.ui();
        let video = ui.global::<crate::VideoView>();
        let (tab, row) = match list {
            PanelList::Chapters | PanelList::FavoriteScenes => {
                let kind = if list == PanelList::Chapters {
                    MarkKind::Chapter
                } else {
                    MarkKind::Favorite
                };
                let chapters: Vec<f64> = self.video().markers().iter().map(|m| m.time).collect();
                let scenes: Vec<f64> = self
                    .video()
                    .favorite_scenes
                    .iter()
                    .map(|f| f.time)
                    .collect();
                let mut view = MarksView::from_i32(video.get_marks_view());
                let mut rows = marks::rows(&chapters, &scenes, view);
                if marks::position(&rows, kind, row).is_none() {
                    view = MarksView::All;
                    video.set_marks_view(view.to_i32());
                    rows = marks::rows(&chapters, &scenes, view);
                }
                (
                    PanelList::Chapters,
                    marks::position(&rows, kind, row).unwrap_or(row),
                )
            }
            _ => (list, row),
        };
        if self.overlay_video_live() {
            // The list beside a video that plays over a page.
            video.set_panel_tab(tab.to_i32());
            ui.global::<crate::PhotoInfoState>().set_open(false);
            ui.global::<crate::PhotoState>().set_panel_open(true);
        } else {
            ui.set_panel_tab(tab.to_i32());
            ui.set_panel_open(true);
        }
        let edit = ui.global::<crate::MarkEdit>();
        if time {
            edit.set_time_index(row as i32);
        } else {
            video.set_edit_index(row as i32);
        }
        // Back to "none" so the next request triggers again.
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(400), move || {
            if let Some(ui) = weak.upgrade() {
                ui.global::<crate::VideoView>().set_edit_index(-1);
                ui.global::<crate::MarkEdit>().set_time_index(-1);
            }
        });
    }
}

/// Records where a video added to a playlist or the favorites lives, so those lists show it
/// even if it was never opened. Canonicalized like `App::open_at` does before recording an
/// open, so adding a file and opening it later store one path, not two spellings of it.
///
/// A song or spoken audio (the side panel lists a song's folder) is remembered as audio, and a
/// row an older build made a video is turned back into one: it never shows on the video pages
/// (D-083). Every favorite, playlist and not-interested write of a path goes through here.
pub(in crate::app) fn remember_path(
    lib: &vuna_library::Library,
    media: &MediaId,
    path: &std::path::Path,
) -> vuna_library::Result<()> {
    let path = crate::folder::canonical(path);
    if crate::folder::MediaKind::of(&path) == Some(crate::folder::MediaKind::Audio) {
        lib.remember_path_kind(vuna_library::StoredKind::Audio, media, &path)
    } else {
        lib.remember_path(media, &path)
    }
}

/// [`remember_path`] for a photo, so the library lists it as a photo (and not in the history).
pub(in crate::app) fn remember_photo_path(
    lib: &vuna_library::Library,
    media: &MediaId,
    path: &std::path::Path,
) -> vuna_library::Result<()> {
    let path = crate::folder::canonical(path);
    lib.remember_path_kind(vuna_library::StoredKind::Image, media, &path)
}

#[cfg(test)]
mod tests {
    use super::remember_path;
    use vuna_core::MediaId;
    use vuna_library::{Library, StoredKinds};

    /// A song starred or playlisted from the side panel (its folder's list) before it was ever
    /// opened is stored as audio: it never shows on the video pages, and a video stays a video.
    #[test]
    fn a_song_remembered_from_the_panel_is_stored_as_audio() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::open(&tmp.path().join("library.sqlite3")).unwrap();
        let (song, video, older) = (MediaId::v1(1, 1), MediaId::v1(1, 2), MediaId::v1(1, 3));
        let (song_path, video_path) = (tmp.path().join("a.mp3"), tmp.path().join("b.mp4"));
        let older_path = tmp.path().join("c.flac");
        for p in [&song_path, &video_path, &older_path] {
            std::fs::write(p, b"x").unwrap();
        }
        // Favorite.
        remember_path(&lib, &song, &song_path).unwrap();
        lib.set_favorite(&song, true).unwrap();
        // Playlist.
        let list = lib.create_playlist("Mix").unwrap();
        remember_path(&lib, &video, &video_path).unwrap();
        lib.add_to_playlist(list, &video).unwrap();
        remember_path(&lib, &song, &song_path).unwrap();
        lib.add_to_playlist(list, &song).unwrap();
        // A row an older build made a video (kind 0) is repaired by the next remember.
        lib.remember_path(&older, &older_path).unwrap();
        lib.set_favorite(&older, true).unwrap();
        remember_path(&lib, &older, &older_path).unwrap();

        assert!(lib.favorites(10, 0).unwrap().is_empty());
        let listed: Vec<MediaId> = lib
            .playlist_items(list)
            .unwrap()
            .into_iter()
            .map(|k| k.media)
            .collect();
        assert_eq!(listed, [video]);
        let mut audio: Vec<MediaId> = lib
            .favorites_kinds(StoredKinds::AUDIO, 10, 0)
            .unwrap()
            .into_iter()
            .map(|k| k.media)
            .collect();
        audio.sort();
        assert_eq!(audio, [song.clone(), older]);
        assert_eq!(
            lib.playlist_items_kinds(list, StoredKinds::AUDIO)
                .unwrap()
                .into_iter()
                .map(|k| k.media)
                .collect::<Vec<_>>(),
            [song]
        );
    }
}
