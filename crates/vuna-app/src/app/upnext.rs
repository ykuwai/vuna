//! The list a video goes on through, as the side panel's "Up next" shows it (D-209): where it
//! was opened from decides it. A list that a page or a row of Home showed is kept by the tab as
//! it stood (`PlaylistContext`), so the panel, Shift+N and autoplay follow that list and not the
//! folder of the video.

use super::App;
use crate::Strings;
use crate::codes::Section;
use crate::home::Page;
use crate::tab::{ListSource, PlaylistContext};
use crate::upnext;
use slint::ComponentHandle;
use std::path::{Path, PathBuf};

impl App {
    /// What the page in front is called as a list (its tab's name).
    pub(super) fn page_list_name(&self) -> String {
        let kinds = self
            .browse
            .get(self.active_browse)
            .map(|t| t.kinds())
            .unwrap_or_default();
        self.browse_title(&self.page, kinds)
    }

    /// Makes `paths` (videos, in the order shown) the list tab `index` goes through, when the tab
    /// opened `opened`. The tab knows the file by its canonical path, and the list says the same.
    pub(super) fn attach_list(
        &mut self,
        index: usize,
        source: ListSource,
        name: &str,
        paths: Vec<PathBuf>,
        opened: &Path,
    ) {
        let opened_canonical = crate::folder::canonical(opened);
        if self.tabs.get(index).and_then(|t| t.path.as_deref()) != Some(opened_canonical.as_path())
        {
            return;
        }
        let paths: Vec<PathBuf> = paths
            .into_iter()
            .map(|p| {
                if p == opened {
                    opened_canonical.clone()
                } else {
                    p
                }
            })
            .collect();
        if !paths.contains(&opened_canonical) {
            return;
        }
        for p in &paths {
            self.ensure_thumb(p);
        }
        self.tabs[index].context = Some(PlaylistContext::of_snapshot(source, name, paths));
    }

    /// A video of a card was opened into tab `index`: the list the card was in becomes the tab's
    /// list. A playlist's page keeps the playlist (its drags are saved to it), the other pages
    /// and the rows of Home are snapshots, and a folder (a page or a row of Home) is the video's
    /// own folder, which the panel lists anyway.
    pub(super) fn attach_card_list(&mut self, index: usize, section: Section, path: &Path) {
        match section {
            Section::PageGrid => match self.page.clone() {
                Page::Playlist(id) => self.attach_playlist_at(index, id),
                _ => self.attach_search(index, path),
            },
            Section::Recent | Section::NextUp => {
                let name = self.section_list_name(section);
                let videos = self.section_videos(section);
                self.attach_list(index, ListSource::Page, &name, videos, path);
            }
            _ => {}
        }
    }

    /// What the list a card was in is called in the side panel: the row of Home, or the page.
    /// Empty where the list names itself (a folder).
    pub(super) fn section_list_name(&self, section: Section) -> String {
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        match section {
            Section::Recent => strings.get_list_recent().to_string(),
            Section::NextUp => strings.get_list_next_episodes().to_string(),
            Section::PageGrid => match &self.page {
                Page::Search(query, _) => strings
                    .invoke_search_results_of(query.as_str().into())
                    .to_string(),
                Page::Folder(_) | Page::Home | Page::Library | Page::Duplicates | Page::Mixes => {
                    String::new()
                }
                _ => self.page_list_name(),
            },
            _ => String::new(),
        }
    }

    /// The videos of a row of Home, in the row's order.
    fn section_videos(&self, section: Section) -> Vec<PathBuf> {
        self.section_media_list(section)
            .iter()
            .filter(|p| !super::photo_view::is_photo(p))
            .cloned()
            .collect()
    }

    /// Plays the first of `videos` in a tab; the list is what the tab goes through (a mix list
    /// suggestion, "Play all" on the favorites). The queue is left as it is.
    pub(super) fn play_list(&mut self, videos: &[PathBuf], name: &str) {
        let Some(first) = videos.first() else {
            return;
        };
        self.open_in_new_tab(first);
        self.attach_list(self.active, ListSource::Page, name, videos.to_vec(), first);
    }

    /// Takes the video `id` (a path) off the queue; an empty `id` empties the queue.
    pub fn take_off_queue(&mut self, id: &str) {
        if id.is_empty() {
            self.queue.clear();
        } else {
            let path = PathBuf::from(id);
            self.queue.retain(|q| *q != path);
        }
    }

    /// Does a drag that changes the queue: a queued video moves in it, a file of `files` joins it
    /// (videos only) or a queued video leaves. False when nothing changed.
    pub(super) fn apply_queue_drop(&mut self, drop: upnext::Drop, files: &[PathBuf]) -> bool {
        match drop {
            upnext::Drop::Queue { from, to } => upnext::move_in_queue(&mut self.queue, from, to),
            upnext::Drop::Enqueue { file, at } => {
                let Some(path) = files.get(file).filter(|p| !super::photo_view::is_photo(p)) else {
                    return false;
                };
                self.ensure_thumb(path);
                upnext::insert_in_queue(&mut self.queue, path.clone(), at);
                true
            }
            upnext::Drop::Dequeue { queued } => self.queue.remove(queued).is_some(),
            upnext::Drop::Context { .. } => false,
        }
    }
}
