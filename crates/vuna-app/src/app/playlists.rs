//! Managing playlists (D-023): the Library page's tiles, and the order of a playlist's videos.
//! Every change here is to database rows only; the videos themselves are never touched.
//!
//! Moves update the lists on screen at once (the UI has already shown the drop), then the
//! database, then a refresh confirms it.

use super::App;
use super::menu::remember_path;
use crate::Strings;
use crate::codes::Section;
use crate::home::Page;
use crate::sync::MutexExt;
use slint::ComponentHandle;
use std::path::{Path, PathBuf};
use vuna_core::MediaId;
use vuna_library::Library;

/// Whether the video is in playlist `id`.
fn in_playlist(lib: &Library, media: &MediaId, id: i64) -> bool {
    lib.playlists_containing(media)
        .unwrap_or_default()
        .contains(&id)
}

/// Adds the video to playlist `id`, after recording where it lives.
fn add_known(lib: &Library, media: &MediaId, path: &Path, id: i64) -> vuna_library::Result<()> {
    remember_path(lib, media, path).and_then(|()| lib.add_to_playlist(id, media))
}

impl App {
    /// "New playlist" on the Library page: an empty playlist at the top.
    pub fn create_playlist(&mut self, name: &str) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        match lib.create_playlist(name) {
            Ok(_) => self.refresh_history(),
            Err(e) => tracing::warn!("create_playlist: {e}"),
        }
    }

    /// The videos of playlist `id` that are there now, in the playlist's order.
    fn playlist_paths(&self, id: i64) -> Vec<PathBuf> {
        let Some(lib) = &self.library else {
            return Vec::new();
        };
        lib.playlist_items(id)
            .unwrap_or_default()
            .into_iter()
            .map(|k| k.path)
            .filter(|p| p.is_file())
            .collect()
    }

    /// The name of playlist `id` ("" when it is gone).
    fn playlist_name(&self, id: i64) -> String {
        self.with_home(|h| {
            h.playlists
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.name.clone())
        })
        .unwrap_or_default()
    }

    /// Plays playlist `id` from the start (the Library's "Play all"). The tab keeps the
    /// playlist as its context: the side panel lists it and autoplay goes through it (D-060).
    pub fn play_playlist(&mut self, id: i64) {
        let paths = self.playlist_paths(id);
        let Some(first) = paths.first() else {
            return;
        };
        // A playlist that starts with a song plays in the music player (D-083).
        let name = self.playlist_name(id);
        if self.music_play_list(&paths, first, &name) {
            return;
        }
        self.queue.clear();
        // From its page, like a click on its first video: on the play page (D-193).
        if self.open_on_play_page(first, paths.clone(), &name) {
            return;
        }
        self.open_in_new_tab(first);
        self.attach_playlist(id);
    }

    /// Makes playlist `id` the visible tab's context (the tab shows one of its videos).
    pub(super) fn attach_playlist(&mut self, id: i64) {
        self.attach_playlist_at(self.active, id);
    }

    /// Makes playlist `id` the context of tab `index`.
    pub(super) fn attach_playlist_at(&mut self, index: usize, id: i64) {
        let paths = self.playlist_paths(id);
        let name = self.playlist_name(id);
        for p in &paths {
            self.ensure_thumb(p);
        }
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        tab.context = Some(crate::tab::PlaylistContext {
            source: crate::tab::ListSource::Playlist(id),
            name,
            paths,
            original: Vec::new(),
            sort: None,
        });
    }

    /// The id of the playlist at `index` in the sidebar / Library order.
    pub fn playlist_at(&self, index: usize) -> Option<i64> {
        self.with_home(|h| h.playlists.get(index).map(|p| p.id))
    }

    /// Moves the playlist at `from` to `to` (indices in the Library order).
    pub fn move_playlist(&mut self, from: usize, to: usize) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let id = {
            let mut home = self.home.locked();
            if from >= home.playlists.len() || to >= home.playlists.len() || from == to {
                return;
            }
            let p = home.playlists.remove(from);
            let id = p.id;
            home.playlists.insert(to, p);
            if from < home.playlist_covers.len() && to < home.playlist_covers.len() {
                let c = home.playlist_covers.remove(from);
                home.playlist_covers.insert(to, c);
            }
            home.version += 1;
            id
        };
        self.sync();
        if let Err(e) = lib.move_playlist(id, to) {
            tracing::warn!("move_playlist: {e}");
        }
        self.refresh_history();
    }

    /// On a playlist's page: moves the video at `from` to `to` (indices in the page's grid).
    pub fn move_page_video(&mut self, from: usize, to: usize) {
        let (Page::Playlist(id), Some(lib)) = (self.page.clone(), self.library.clone()) else {
            return;
        };
        let (media, target) = {
            let mut home = self.home.locked();
            if home.page != self.page
                || from >= home.page_videos.len()
                || to >= home.page_videos.len()
                || from == to
            {
                return;
            }
            let media = home.page_videos[from].media.clone();
            let target = home.page_videos[to].media.clone();
            let e = home.page_videos.remove(from);
            home.page_videos.insert(to, e);
            home.version += 1;
            (media, target)
        };
        self.sync();
        // The page skips files that aren't there right now; the library's indices count them.
        let (Some(media), Some(target)) = (media, target) else {
            return;
        };
        let index = lib
            .playlist_items(id)
            .unwrap_or_default()
            .iter()
            .position(|k| k.media == target);
        if let Some(index) = index
            && let Err(e) = lib.move_in_playlist(id, &media, index)
        {
            tracing::warn!("move_in_playlist: {e}");
        }
        self.refresh_history();
    }

    /// Adds `path` to playlist `id`, or takes it out if it's already there.
    pub(super) fn toggle_in_playlist(&mut self, id: i64, path: &std::path::Path) {
        let (Some(lib), Some(media)) = (self.library.clone(), self.media_of(path)) else {
            return;
        };
        let inside = in_playlist(&lib, &media, id);
        let result = if inside {
            lib.remove_from_playlist(id, &media)
        } else {
            add_known(&lib, &media, path, id)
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
        let inside = in_playlist(&lib, &media, id);
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        if inside {
            self.note(strings.invoke_already_in(name.into()));
            return;
        }
        match add_known(&lib, &media, path, id) {
            Ok(()) => {
                self.note(strings.invoke_added_to(name.into()));
                self.refresh_history();
            }
            Err(e) => tracing::warn!("playlist: {e}"),
        }
    }

    /// A Home card carried onto a sidebar playlist (`row`, in the sidebar's order).
    pub fn drop_card_on_playlist(&mut self, section: Section, index: usize, row: usize) {
        let Some(path) = self.home_video(section, index) else {
            return;
        };
        let playlist = self.with_home(|h| h.playlists.get(row).map(|p| (p.id, p.name.clone())));
        if let Some((id, name)) = playlist {
            // One of several picked cards: they all go in.
            if section == Section::PageGrid && self.drop_selection_on_playlist(&path, id, &name) {
                return;
            }
            self.add_to_playlist_named(id, &name, &path);
        }
    }
}
