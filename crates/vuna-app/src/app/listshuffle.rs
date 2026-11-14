//! Shuffle on the pages of cards: History, a playlist, the search results, the two favorites
//! pages that list everything, and the mix lists (the folder page has its own, D-094). The
//! order is made when the user presses Shuffle and kept while the page is on screen, so a list
//! that is read again (a thumbnail, a favorite, a file that came) keeps it. It is never
//! saved, and the page forgets it when the user goes elsewhere. The data behind the page, a
//! playlist's own order included, is not touched: only the list the page shows is arranged.

use super::App;
use crate::home::Page;
use std::cell::RefCell;
use std::path::PathBuf;

#[derive(Default)]
pub struct ListShuffle {
    /// The page that is shuffled.
    on: RefCell<Option<Page>>,
    pub(super) tag_sort: RefCell<crate::home::FolderSort>,
}

/// The key a page's order is kept under (see `shuffle::arrange`), for the pages that list
/// videos; not a real path, only a name that no folder has.
pub fn key_of(page: &Page) -> Option<PathBuf> {
    match page {
        Page::History
        | Page::FavoriteVideos
        | Page::FavoriteScenes
        | Page::Playlist(_)
        | Page::MixDetail(_)
        | Page::Tag(_)
        | Page::Search(..) => Some(PathBuf::from(format!("\0vuna-list {page:?}"))),
        _ => None,
    }
}

impl App {
    /// The Shuffle button of a page of cards: a new random order, another than the one before,
    /// which stays on while the page does.
    pub fn shuffle_list(&mut self) {
        if !self.showing_home {
            return;
        }
        let page = self.page.clone();
        match key_of(&page) {
            Some(key) => crate::shuffle::reshuffle_list(&key),
            None if page == Page::Mixes => self.mix_rotation.shuffle(),
            None => return,
        }
        tracing::debug!(target: "shuffle", ?page, "list shuffle pressed");
        *self.list_shuffle.on.borrow_mut() = Some(page);
        self.view.list_cue.set(Some(std::time::Instant::now()));
        // Hover previews are keyed by position, which is about to change.
        self.stop_preview();
        self.refresh_history();
        self.sync();
    }

    /// Whether the page in front is shuffled (the chip is lit).
    pub fn list_shuffled(&self) -> bool {
        self.list_shuffle.on.borrow().as_ref() == Some(&self.page)
    }

    pub(super) fn leave_list_shuffle(&self) {
        if let Some(page) = self.list_shuffle.on.borrow_mut().take()
            && let Some(key) = key_of(&page)
        {
            crate::shuffle::drop_list(&key);
        }
    }

    /// The key to arrange the page's list by while it is shuffled. A shuffle of a page that is
    /// not in front any more ends here.
    pub(super) fn list_shuffle_key(&self) -> Option<PathBuf> {
        let mut on = self.list_shuffle.on.borrow_mut();
        let shown = on.as_ref()?;
        if *shown == self.page {
            return key_of(shown);
        }
        if let Some(key) = key_of(shown) {
            crate::shuffle::drop_list(&key);
        }
        *on = None;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_page_of_cards_keeps_its_own_order_and_other_pages_keep_none() {
        let pages = [
            Page::History,
            Page::FavoriteVideos,
            Page::FavoriteScenes,
            Page::Playlist(1),
            Page::Playlist(2),
        ];
        let keys: Vec<_> = pages.iter().map(|p| key_of(p).unwrap()).collect();
        for (i, a) in keys.iter().enumerate() {
            for b in &keys[i + 1..] {
                assert_ne!(a, b);
            }
        }
        // The same page again is the same key, so a list read again keeps its order.
        assert_eq!(key_of(&Page::Playlist(1)), key_of(&Page::Playlist(1)));
        // Not a path anywhere: no folder is named so.
        assert!(keys.iter().all(|k| k.to_string_lossy().starts_with('\0')));
        // The mix lists have their own seed, and the rest are no lists of videos.
        for page in [Page::Home, Page::Library, Page::Mixes, Page::Favorites] {
            assert!(key_of(&page).is_none());
        }
    }
}
