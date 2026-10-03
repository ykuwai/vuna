//! Videos in the photo viewer's sequence: the overlay goes through the page's photos and videos
//! in the page's order, and a video on screen is its poster (the page's picture of it, large,
//! with a play button). This file finds the poster, shown until the overlay's player has a
//! picture (see `overlay_video.rs`).

use super::*;
use crate::viewer::session::Session;
use vuna_core::Clock;

impl App {
    /// The viewer in front shows a video as its poster: zoom, copy, edit, info and the slideshow
    /// do not apply to it.
    pub fn viewer_on_video(&self) -> bool {
        self.front_session().is_some_and(Session::on_video)
    }

    /// In every photo sync: a video on screen without its poster looks for the page's picture of
    /// it (and has the picture made when the page has none yet).
    pub(super) fn fill_poster(&mut self) {
        let now = Instant::now();
        let Some(path) = self
            .with_photo(|s, _| {
                if s.wants_poster(now) {
                    s.path().map(Path::to_path_buf)
                } else {
                    None
                }
            })
            .flatten()
        else {
            return;
        };
        let entry = self
            .with_home(|h| h.page_videos.iter().find(|e| e.path == path).cloned())
            .or_else(|| self.sibling_thumbs.locked().get(&path).cloned());
        let Some(entry) = entry else {
            self.ensure_thumb(&path);
            return;
        };
        let image = entry.thumbnail.as_deref().and_then(|png| {
            crate::view::cached_image(&mut self.view.thumb_images.borrow_mut(), png)
        });
        let Some(image) = image else {
            self.ensure_thumb(&path);
            return;
        };
        let duration = entry
            .duration
            .map(|d| Clock(d).to_string())
            .unwrap_or_default();
        self.with_photo(|s, _| s.set_poster(&path, image, duration));
    }
}
