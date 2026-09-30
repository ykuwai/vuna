//! Managing playlists (D-023): the Library page's tiles, and the order of a playlist's videos.
//! Every change here is to database rows only; the videos themselves are never touched.
//!
//! Moves update the lists on screen at once (the UI has already shown the drop), then the
//! database, then a refresh confirms it.

use super::App;
use crate::home::Page;
use std::path::PathBuf;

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

    /// Plays playlist `id` from the start (the Library's "Play all"). The tab keeps the
    /// playlist as its context: the side panel lists it and autoplay goes through it (D-060).
    pub fn play_playlist(&mut self, id: i64) {
        let paths = self.playlist_paths(id);
        let Some(first) = paths.first() else {
            return;
        };
        self.queue.clear();
        self.open_in_new_tab(first);
        self.attach_playlist(id);
    }

    /// Makes playlist `id` the visible tab's context (the tab shows one of its videos).
    pub(super) fn attach_playlist(&mut self, id: i64) {
        let paths = self.playlist_paths(id);
        let name = {
            let home = self.home.lock().unwrap();
            home.playlists
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.name.clone())
        };
        for p in &paths {
            self.ensure_thumb(p);
        }
        self.tab_mut().context = Some(crate::tab::PlaylistContext {
            id,
            name: name.unwrap_or_default(),
            paths,
        });
    }

    /// The id of the playlist at `index` in the sidebar / Library order.
    pub fn playlist_at(&self, index: usize) -> Option<i64> {
        self.home.lock().unwrap().playlists.get(index).map(|p| p.id)
    }

    /// Moves the playlist at `from` to `to` (indices in the Library order).
    pub fn move_playlist(&mut self, from: usize, to: usize) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let id = {
            let mut home = self.home.lock().unwrap();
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
            let mut home = self.home.lock().unwrap();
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
}
