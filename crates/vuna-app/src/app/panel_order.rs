//! The order of the side panel's lists (D-060) and the folder page's sort. The "same folder"
//! list can be dragged into any order, which is remembered for the folder, or sorted by name,
//! date, size, length or at random (D-094). The list of a playlist the video was started from
//! follows the playlist and its moves are saved to the playlist. The queue is part of the same list (D-209): it
//! can be dragged too, and a row dragged across the border joins or leaves it; it is only kept for the window.

use super::App;
use crate::codes::PanelList;
use crate::folder;
use crate::home::{FolderSort, Page};
use crate::sync::MutexExt;
use crate::tab::ListSource;
use crate::upnext::{self, Drop, Lineup};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// The index of `sort` in `FolderSort::ALL`, which is what the sort control shows.
fn sort_index(sort: FolderSort) -> i32 {
    FolderSort::ALL.iter().position(|a| *a == sort).unwrap_or(0) as i32
}

/// The sort a row of the panel's sort menu puts a list in, given the one in effect (if it is a
/// named one). A row of the order in effect turns it round, another starts its criterion the way
/// it is first read; Shuffle is itself.
pub(super) fn sort_after_pick(current: Option<FolderSort>, picked: FolderSort) -> FolderSort {
    match (picked, current) {
        (FolderSort::Shuffle, _) => picked,
        (_, Some(current)) => FolderSort::after_click(current, picked),
        (_, None) => FolderSort::from_parts(picked.key(), picked.key().first_direction()),
    }
}

impl App {
    /// The folder of the video shown, when the panel lists a folder (not a playlist).
    fn panel_folder(&self) -> Option<PathBuf> {
        if self.panel_in_playlist() {
            return None;
        }
        self.list_anchor()?.parent().map(PathBuf::from)
    }

    /// The panel lists the playlist the tab was started from.
    pub fn panel_in_playlist(&self) -> bool {
        let Some(ctx) = &self.tab().context else {
            return false;
        };
        self.list_anchor().is_some_and(|c| ctx.paths.contains(&c))
    }

    /// What the panel's sort control shows: -1 for the order the user dragged the rows into (for
    /// a playlist or a list of results, the order the list came in), otherwise the index of the
    /// named sort in `FolderSort::ALL`.
    pub fn panel_sort_index(&self) -> i32 {
        if self.panel_in_playlist() {
            let sort = self.tab().context.as_ref().and_then(|c| c.sort);
            return sort.map_or(-1, sort_index);
        }
        if self.folder_custom.load(Ordering::Acquire) {
            return -1;
        }
        let sort = self
            .panel_folder()
            .map(|dir| self.prefs.borrow().panel_sort(&dir))
            .unwrap_or_default();
        sort_index(sort)
    }

    /// The sort control: a named sort (index in `FolderSort::ALL`) replaces the order the user
    /// gave the folder; -1, "back to the original order", drops that order and returns to the
    /// folder's named sort.
    pub fn set_panel_sort(&mut self, index: i32) {
        if self.panel_in_playlist() {
            return self.set_context_sort(index);
        }
        let Some(dir) = self.panel_folder() else {
            return;
        };
        if index >= 0 {
            let Some(&picked) = FolderSort::ALL.get(index as usize) else {
                return;
            };
            // A row of the menu is a criterion: the one in effect turns round, another starts
            // the way it is first read. Shuffle is a button of its own.
            let current = if self.folder_custom.load(Ordering::Acquire) {
                None
            } else {
                Some(self.prefs.borrow().panel_sort(&dir))
            };
            let sort = sort_after_pick(current, picked);
            crate::prefs::update(&self.prefs, |p| p.set_panel_sort(&dir, sort));
            // Picking Shuffle, again too, makes a new random order, and the folder page shows
            // the same choice (D-094).
            if sort == FolderSort::Shuffle {
                crate::shuffle::reshuffle_keeping_first(&dir, self.list_anchor().as_deref());
                crate::prefs::update(&self.prefs, |p| p.shuffle_on(&dir));
                self.view.shuffle_cue.set(Some(std::time::Instant::now()));
            }
        }
        self.clear_folder_order(&dir);
        // The list is made again on a worker (the disk, and the library for the sort). The old
        // list stays on the panel until the new one is in, so the panel never flashes empty.
        let sort = self.prefs.borrow().panel_sort(&dir);
        self.stop_preview();
        self.spawn_folder_listing(dir, sort, self.list_anchor());
        self.sync();
    }

    /// The sort control on a list that is not a folder (a playlist, the results of a search, a
    /// page with its subfolders): -1 brings the list back in the order it came in, a named sort
    /// (as in `set_panel_sort`) puts it in that order. Only this tab's copy of the list is
    /// ordered; the playlist itself is not.
    fn set_context_sort(&mut self, index: i32) {
        let current = self.tab().context.as_ref().and_then(|c| c.sort);
        let sort = match FolderSort::ALL.get(index.max(0) as usize) {
            _ if index < 0 => None,
            Some(&picked) => Some(sort_after_pick(current, picked)),
            None => return,
        };
        let lib = self.library.clone();
        let playing = self.list_anchor();
        self.stop_preview();
        if sort == Some(FolderSort::Shuffle) {
            self.view.shuffle_cue.set(Some(std::time::Instant::now()));
        }
        let Some(ctx) = self.tab_mut().context.as_mut() else {
            return;
        };
        let key = std::path::PathBuf::from(format!("\u{1}list/{}", ctx.name));
        if sort == Some(FolderSort::Shuffle) {
            crate::shuffle::reshuffle_keeping_first(&key, playing.as_deref());
        }
        ctx.arrange(sort, |paths, sort| {
            folder::sort_listed(lib.as_deref(), &key, paths, sort)
        });
        self.sync();
    }

    /// A row was dragged to a new place: `from` and `to` are places among the rows the panel
    /// shows, the queue spliced in after the video playing (D-209). What it means is
    /// `upnext::drop_row`: a row of the list moves in the list (a folder's own order, a
    /// playlist's), a queued video in the queue, and between the two a video joins or leaves the
    /// queue.
    pub fn reorder_panel(&mut self, list: PanelList, from: usize, to: usize) {
        // Hover previews are keyed by row, which is about to change.
        self.stop_preview();
        if matches!(list, PanelList::Chapters | PanelList::FavoriteScenes) {
            return;
        }
        let (files, anchor) = self.siblings();
        let playing = self.current_path();
        let queue: Vec<PathBuf> = self.queue.iter().cloned().collect();
        let played: Vec<PathBuf> = self
            .tab()
            .detour
            .as_ref()
            .map(|d| d.played.clone())
            .unwrap_or_default();
        let rows = upnext::layout(&Lineup {
            files: &files,
            anchor,
            playing: playing.as_deref(),
            queue: &queue,
            played: &played,
        });
        match upnext::drop_row(&rows, from, to) {
            None => return,
            // A list sorted by the panel has no order of its own to drag rows in.
            Some(Drop::Context { .. })
                if self.panel_in_playlist()
                    && self
                        .tab()
                        .context
                        .as_ref()
                        .is_some_and(|c| c.sort.is_some()) =>
            {
                return;
            }
            Some(Drop::Context { from, to }) if self.panel_in_playlist() => {
                self.reorder_playlist(from, to);
            }
            Some(Drop::Context { from, to }) => self.reorder_folder(from, to),
            Some(queue_drop) => {
                if !self.apply_queue_drop(queue_drop, &files) {
                    return;
                }
            }
        }
        self.view.reveal_quiet.set(true);
        self.sync();
        self.view.reveal_quiet.set(false);
    }

    /// Drops the order the user dragged the folder's rows into.
    pub(super) fn clear_folder_order(&self, dir: &Path) {
        if let Some(lib) = &self.library
            && let Err(e) = lib.set_folder_order(dir, &[])
        {
            tracing::warn!("set_folder_order: {e}");
        }
    }

    /// Drags in the folder list: the order shown becomes the folder's own order, kept in the
    /// library so the next visit, Shift+N and autoplay follow it.
    fn reorder_folder(&mut self, from: usize, to: usize) {
        let Some(dir) = self.panel_folder() else {
            return;
        };
        let files = {
            let mut slot = self.folder.locked();
            let Some((d, files)) = slot.as_mut() else {
                return;
            };
            if *d != dir || !folder::move_item(files, from, to) {
                return;
            }
            files.clone()
        };
        self.folder_custom.store(true, Ordering::Release);
        if let Some(lib) = &self.library
            && let Err(e) = lib.set_folder_order(&dir, &files)
        {
            tracing::warn!("set_folder_order: {e}");
        }
    }

    /// Drags in a playlist's list: the playlist itself is reordered, the same as on its page.
    fn reorder_playlist(&mut self, from: usize, to: usize) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let (id, moved, target) = {
            let Some(ctx) = self.tab_mut().context.as_mut() else {
                return;
            };
            if from >= ctx.paths.len() || to >= ctx.paths.len() || from == to {
                return;
            }
            let moved = ctx.paths[from].clone();
            let target = ctx.paths[to].clone();
            folder::move_item(&mut ctx.paths, from, to);
            // A search's list is this tab's own copy: it is only reordered here, like the queue.
            let ListSource::Playlist(id) = ctx.source else {
                return;
            };
            (id, moved, target)
        };
        // The playlist counts files that are missing right now too: find the place by the
        // video it lands on, not by the row number.
        let items = lib.playlist_items(id).unwrap_or_default();
        let media = items
            .iter()
            .find(|k| k.path == moved)
            .map(|k| k.media.clone());
        let index = items.iter().position(|k| k.path == target);
        if let (Some(media), Some(index)) = (media, index)
            && let Err(e) = lib.move_in_playlist(id, &media, index)
        {
            tracing::warn!("move_in_playlist: {e}");
        }
        self.refresh_history();
    }

    /// How the folder page being shown is sorted.
    pub fn folder_sort(&self) -> FolderSort {
        self.with_home(|home| self.folder_sort_with(home))
    }

    /// The named order of the folder page being shown, which is what Shuffle replaces while it
    /// is on (the order menu marks it).
    pub fn folder_base_sort_with(&self, home: &crate::home::HomeData) -> FolderSort {
        match &self.page {
            Page::Folder(dir) => self
                .prefs
                .borrow()
                .folder_base_sort(dir)
                .within(self.media_kinds_with(home)),
            Page::Tag(_) => self
                .list_shuffle
                .tag_sort
                .borrow()
                .within(self.media_kinds_with(home)),
            _ => FolderSort::default(),
        }
    }

    /// `folder_sort` for a caller that already holds the page's data.
    pub fn folder_sort_with(&self, home: &crate::home::HomeData) -> FolderSort {
        match &self.page {
            // Date taken is the newest first where there are no photos (D-112).
            Page::Folder(dir) => self
                .prefs
                .borrow()
                .folder_sort(dir)
                .within(self.media_kinds_with(home)),
            Page::Tag(_) if self.list_shuffled() => FolderSort::Shuffle,
            Page::Tag(_) => self
                .list_shuffle
                .tag_sort
                .borrow()
                .within(self.media_kinds_with(home)),
            _ => FolderSort::default(),
        }
    }

    /// A row of the folder page's order menu was clicked (remembered for that folder). The row
    /// of the order in effect turns it round (A to Z becomes Z to A); any other row starts its
    /// criterion. It replaces Shuffle if that was on, and then gives the order that was picked
    /// (the row of the order Shuffle covered, if it is that one, is not turned).
    pub fn set_folder_sort(&mut self, index: usize) {
        if matches!(self.page, Page::Tag(_)) {
            let Some(&picked) = FolderSort::ALL.get(index) else {
                return;
            };
            if picked == FolderSort::Shuffle {
                return self.shuffle_list();
            }
            let base = *self.list_shuffle.tag_sort.borrow();
            let sort = FolderSort::after_menu(base, self.list_shuffled(), picked);
            self.leave_list_shuffle();
            *self.list_shuffle.tag_sort.borrow_mut() = sort;
            self.reread_folder_page();
            return;
        }
        let (Page::Folder(dir), Some(&picked)) = (self.page.clone(), FolderSort::ALL.get(index))
        else {
            return;
        };
        if picked == FolderSort::Shuffle {
            return self.shuffle_folder();
        }
        let shuffled = self.prefs.borrow().folder_sort(&dir) == FolderSort::Shuffle;
        let shown = self.with_home(|home| self.folder_base_sort_with(home));
        let sort = FolderSort::after_menu(shown, shuffled, picked);
        self.leave_shuffle(&dir, shuffled, sort);
        self.reread_folder_page();
    }

    /// The Shuffle button of the folder page. Every press puts the folder in a new random order,
    /// another than the one before, and Shuffle stays on; a named order picked in the sort menu
    /// is the way back (D-094). The order holds for the session.
    pub fn shuffle_folder(&mut self) {
        if matches!(self.page, Page::Tag(_)) {
            return self.shuffle_list();
        }
        let Page::Folder(dir) = self.page.clone() else {
            return;
        };
        tracing::debug!(target: "shuffle", dir = %dir.display(), "folder shuffle pressed");
        crate::shuffle::reshuffle(&dir);
        crate::prefs::update(&self.prefs, |p| {
            p.shuffle_on(&dir);
            // Shuffle is meant for playing: the side panel, Shift+N and autoplay follow it
            // too, in place of any order the user dragged the rows into (D-094).
            p.set_panel_sort(&dir, FolderSort::Shuffle);
        });
        self.clear_folder_order(&dir);
        self.reread_folder_page();
    }

    /// The folder is put in `sort` (replacing Shuffle if `shuffled`); the side panel, which
    /// followed Shuffle, follows this too.
    fn leave_shuffle(&mut self, dir: &Path, shuffled: bool, sort: FolderSort) {
        crate::prefs::update(&self.prefs, |p| {
            p.pick_folder_sort(dir, sort);
            if shuffled && p.panel_sort(dir) == FolderSort::Shuffle {
                p.set_panel_sort(dir, sort);
            }
        });
    }

    /// The folder page is read again in the order now set.
    fn reread_folder_page(&mut self) {
        // Hover previews are keyed by position, which is about to change.
        self.stop_preview();
        self.refresh_history();
        self.sync();
    }
}
