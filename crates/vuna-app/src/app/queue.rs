//! The play queue (D-017): what plays after the visible video, and the thumbnails its rows
//! show. Thumbnails for queued files are made one at a time on a single worker thread.

use super::App;
use crate::sync::MutexExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

impl App {
    /// "Play all" on a page: the first video now, and the page's videos in the order shown are the
    /// list the tab goes through (D-209). The queue is left as it is.
    pub fn play_all(&mut self) {
        // A playlist plays through as the tab's context (D-060), unless it is shuffled: then the
        // order shown is the one to play, and the tab keeps that as its list.
        if let crate::home::Page::Playlist(id) = self.page.clone()
            && !self.list_shuffled()
        {
            self.play_playlist(id);
            return;
        }
        let videos: Vec<PathBuf> = self
            .home
            .locked()
            .page_videos
            .iter()
            .filter(|e| e.kind == crate::photo::EntryKind::Video)
            .map(|e| e.path.clone())
            .collect();
        let name = self.page_list_name();
        self.play_list(&videos, &name);
    }

    /// Makes a thumbnail for a queued file from another folder (worker thread).
    pub(super) fn ensure_thumb(&self, path: &Path) {
        if self.sibling_thumbs.locked().contains_key(path) {
            return;
        }
        let Some(lib) = self.library.clone() else {
            return;
        };
        {
            let mut jobs = self.thumb_jobs.locked();
            if jobs.iter().any(|j| j == path) {
                return;
            }
            jobs.push_back(path.to_path_buf());
        }
        // One worker at a time, however many files are queued ("Play all" on 500 favorites
        // must not start 500 threads and players).
        if self.thumb_worker.swap(true, Ordering::AcqRel) {
            return;
        }
        let jobs = self.thumb_jobs.clone();
        let running = self.thumb_worker.clone();
        let thumbs = self.sibling_thumbs.clone();
        let ui = self.ui.clone();
        let guard = self.thumb_worker.clone();
        crate::spawn::named_guarded(&guard, "vuna-sibling-thumbs", move || {
            loop {
                let next = jobs.locked().pop_front();
                let Some(path) = next else {
                    running.store(false, Ordering::Release);
                    // A job may have arrived between the pop and the store.
                    if jobs.locked().is_empty() || running.swap(true, Ordering::AcqRel) {
                        return;
                    }
                    continue;
                };
                let mut entry = crate::home::VideoEntry::bare(&path);
                // Files the user queued are read, but not on a volume being ejected.
                crate::home::complete_entry_if(
                    &lib,
                    &mut entry,
                    !crate::volumes::is_released(&path),
                );
                thumbs.locked().insert(path, entry);
                super::notify::tick(&ui);
            }
        });
    }
    /// A click on queue entry `i`: it plays (see `play_queued`), or with a middle click or Ctrl+click
    /// it opens in a tab in the background and the queue stays as it is (D-058).
    pub fn play_queued_or_background(&mut self, i: usize) {
        if !self.background_click() {
            self.play_queued(i);
        } else if let Some(path) = self.queue.get(i).cloned() {
            self.open_in_background(&path, None);
        }
    }

    /// Plays queue entry `i` in the visible tab; the ones before it are dropped (YouTube). The
    /// list the tab was going through stays where it was: when the queued video is over, it
    /// goes on after the video the queue interrupted (D-209).
    pub fn play_queued(&mut self, i: usize) {
        if i >= self.queue.len() {
            return;
        }
        self.queue.drain(..i);
        if let Some(next) = self.take_queued() {
            if self.showing_home || !self.has_player() {
                self.open_in_new_tab(&next);
                // Started from the queue, so only the queue goes on after it (not its folder).
                self.attach_list(
                    self.active,
                    crate::tab::ListSource::Page,
                    "",
                    vec![next.clone()],
                    &next,
                );
            } else {
                self.open_from_queue(&next);
            }
        }
    }

    /// There are videos in the queue.
    pub fn queue_waits(&self) -> bool {
        !self.queue.is_empty()
    }

    /// Opens a video taken from the queue in the visible tab, keeping the tab's list.
    fn open_from_queue(&mut self, next: &Path) {
        let tab = self.tab();
        let detour = crate::upnext::detour_after_take(tab.anchor(), tab.detour.as_ref(), next);
        let context = self.tab_mut().context.take();
        self.open(next);
        let opened = crate::folder::canonical(next);
        let tab = self.tab_mut();
        tab.context = context;
        if tab.path.as_deref() == Some(opened.as_path()) {
            tab.detour = detour;
        }
    }

    /// Takes the first video of the queue that can be played. Videos on a volume that is out are
    /// skipped, and stay queued for when it is back.
    pub(super) fn take_queued(&mut self) -> Option<PathBuf> {
        let skipped = self
            .queue
            .iter()
            .take_while(|p| super::devices::is_gone_path(p))
            .count();
        let held: Vec<PathBuf> = self.queue.drain(..skipped).collect();
        let next = self.queue.pop_front();
        if next.is_none()
            && let Some(first) = held.first()
        {
            self.refuse_unopenable(first);
        }
        for p in held.into_iter().rev() {
            self.queue.push_front(p);
        }
        next
    }

    /// Several files at once (a drop, a launch with arguments): the first plays, the rest are
    /// queued after it. Subtitle files join the visible video.
    pub fn open_many(&mut self, paths: &[PathBuf]) {
        let mut videos = Vec::new();
        let mut songs = Vec::new();
        for p in paths {
            if super::has_extension(p, super::SUBTITLE_EXTENSIONS) {
                self.open(p);
            } else if crate::folder::is_audio_file(p) {
                songs.push(p.clone());
            } else {
                videos.push(p.clone());
            }
        }
        // Songs play in the music player, one after the other (D-083).
        if let Some(first) = songs.first() {
            let name = crate::folder::file_name(first.parent().unwrap_or(first));
            self.music_play_list(&songs, first, &name);
        }
        let Some((first, rest)) = videos.split_first() else {
            return;
        };
        self.open_in_new_tab(first);
        self.enqueue(rest);
    }

    /// Adds to the end of the queue (a file already queued moves there).
    pub fn enqueue(&mut self, paths: &[PathBuf]) {
        for p in paths {
            self.queue.retain(|q| q != p);
            self.queue.push_back(p.clone());
            self.ensure_thumb(p);
        }
        self.sync();
    }
}
