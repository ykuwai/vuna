//! The pictures of the photo cards on the window's side (D-112): what the card of a photo shows,
//! kept within a bound, and how a finished thumbnail reaches the card that wants it.
//!
//! The page's list is one model of every card, with a picture only on the cards whose thumbnail
//! is held here. The holder is a bounded LRU, so a folder of thousands never holds more than a
//! few hundred pictures, and a card that loses its picture goes back to the plain tile. The
//! pictures arrive from the thumbnail threads as pixels and are turned into `slint::Image`s on
//! this thread, which is cheap (the buffer is shared, not copied).

use crate::app::App;
use crate::home::VideoEntry;
use crate::photo::thumbs::{Delivery, Lru};
use crate::photo::{EntryKind, badge_label, extension_label};
use crate::{AppWindow, RecentItem};
use slint::Model;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// How many thumbnails a window holds as pictures. Each is at most 480 by 270 by 4 bytes (about
/// half a megabyte), so this is a bound of roughly 130 MB, far above what is on screen.
pub const KEEP: usize = 256;

/// A picture on a card: the real thumbnail, or the camera's small one until it arrives.
pub struct Held {
    pub image: slint::Image,
    pub placeholder: bool,
}

pub struct PhotoView {
    images: Lru<Held>,
    /// The row of each photo in the page's model, as last built.
    rows: HashMap<PathBuf, usize>,
    /// The cards in view, as the grid reported them (indices into the page's list).
    pub range: Option<Range<usize>>,
}

impl Default for PhotoView {
    fn default() -> Self {
        PhotoView {
            images: Lru::new(KEEP),
            rows: HashMap::new(),
            range: None,
        }
    }
}

/// What taking a delivery changed in the model: the row to give a picture (or take it from).
pub type RowChange = (usize, Option<slint::Image>);

impl PhotoView {
    /// The picture of `path`, counted as used.
    pub fn image_of(&mut self, path: &Path) -> Option<slint::Image> {
        self.images.get(path).map(|h| h.image.clone())
    }

    /// The model was rebuilt from `entries`: remembers where each photo is.
    pub fn set_rows<'a>(&mut self, entries: impl Iterator<Item = &'a VideoEntry>) {
        self.rows.clear();
        for (row, e) in entries.enumerate() {
            if e.kind == EntryKind::Photo {
                self.rows.insert(e.path.clone(), row);
            }
        }
    }

    /// The window holds the real thumbnail of `path` (not only the camera's small picture).
    pub fn holds(&mut self, path: &Path) -> bool {
        self.images.get(path).is_some_and(|h| !h.placeholder)
    }

    /// Keeps the pictures of these photos from being the first to go.
    pub fn touch<'a>(&mut self, paths: impl Iterator<Item = &'a Path>) {
        for p in paths {
            self.images.touch(p);
        }
    }

    /// Takes a finished picture. Returns the model rows to change: the photo's own, and those of
    /// the pictures pushed out to make room (which go back to the plain tile).
    pub fn take(&mut self, d: Delivery) -> Vec<RowChange> {
        let mut changes = Vec::new();
        // A camera's small picture never replaces the real thumbnail.
        if d.placeholder && self.images.get(&d.path).is_some_and(|h| !h.placeholder) {
            return changes;
        }
        let image = slint::Image::from_rgba8(d.image);
        let evicted = self.images.insert(
            d.path.clone(),
            Held {
                image: image.clone(),
                placeholder: d.placeholder,
            },
        );
        if let Some(row) = self.rows.get(&d.path) {
            changes.push((*row, Some(image)));
        }
        for gone in evicted {
            if let Some(row) = self.rows.get(&gone) {
                changes.push((*row, None));
            }
        }
        changes
    }

    /// The page changed to another folder: the pictures of the old one are let go.
    pub fn forget(&mut self) {
        self.images.clear();
        self.rows.clear();
        self.range = None;
    }

    /// How many pictures are held now.
    pub fn held_now(&self) -> usize {
        self.images.len()
    }

    #[cfg(test)]
    pub fn held(&self) -> usize {
        self.held_now()
    }
}

/// The card of a photo.
pub fn card(photos: &mut PhotoView, e: &VideoEntry, detail: String) -> RecentItem {
    let thumb = photos.image_of(&e.path);
    RecentItem {
        title: e.title.as_str().into(),
        detail: detail.into(),
        has_thumb: thumb.is_some(),
        thumb: thumb.unwrap_or_default(),
        dimmed: false,
        kind: 1,
        badge: badge_label(&e.path, e.photo.animated).into(),
        ext: extension_label(&e.path).into(),
        ..RecentItem::default()
    }
}

/// Takes what the thumbnail threads have finished and gives it to the cards.
pub(super) fn sync_photos(app: &App) {
    let deliveries = app.photo_thumbs.take();
    if deliveries.is_empty() {
        return;
    }
    let started = std::time::Instant::now();
    let count = deliveries.len();
    let ui = app.ui();
    let mut view = app.view.photos.borrow_mut();
    let mut changes: Vec<RowChange> = Vec::new();
    for d in deliveries {
        changes.extend(view.take(d));
    }
    let held = view.held_now();
    drop(view);
    apply(&ui, changes);
    // What the window thread spends on pictures: this is the whole of it, and it is small.
    tracing::debug!(
        count,
        held,
        us = started.elapsed().as_micros() as u64,
        queued = app.photo_thumbs.queued(),
        "photo pictures taken"
    );
}

/// Gives each row its picture (or takes it away). A row changes only if its card is still the
/// one the change was made for.
fn apply(ui: &AppWindow, changes: Vec<RowChange>) {
    let model = ui.get_page_videos();
    let Some(vec) = model.as_any().downcast_ref::<slint::VecModel<RecentItem>>() else {
        return;
    };
    for (row, image) in changes {
        let Some(mut item) = vec.row_data(row) else {
            continue;
        };
        if item.kind != 1 {
            continue;
        }
        item.has_thumb = image.is_some();
        item.thumb = image.unwrap_or_default();
        vec.set_row_data(row, item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: EntryKind) -> VideoEntry {
        VideoEntry {
            kind,
            ..VideoEntry::bare(Path::new(&format!("/p/{name}")))
        }
    }

    fn delivery(name: &str, placeholder: bool) -> Delivery {
        Delivery {
            path: PathBuf::from(format!("/p/{name}")),
            image: slint::SharedPixelBuffer::new(4, 3),
            placeholder,
        }
    }

    #[test]
    fn a_picture_goes_to_the_row_of_its_photo() {
        let mut view = PhotoView::default();
        let entries = [
            entry("v.mp4", EntryKind::Video),
            entry("a.jpg", EntryKind::Photo),
            entry("b.jpg", EntryKind::Photo),
        ];
        view.set_rows(entries.iter());
        let changes = view.take(delivery("b.jpg", false));
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].0, 2);
        assert!(changes[0].1.is_some());
        assert!(view.image_of(Path::new("/p/b.jpg")).is_some());
        assert!(view.image_of(Path::new("/p/a.jpg")).is_none());
        // A picture for a photo that is not in the list any more is kept, and changes no row.
        assert!(view.take(delivery("gone.jpg", false)).is_empty());
        assert!(view.image_of(Path::new("/p/gone.jpg")).is_some());
    }

    #[test]
    fn the_real_thumbnail_replaces_the_cameras_and_never_the_other_way() {
        let mut view = PhotoView::default();
        view.set_rows([entry("a.jpg", EntryKind::Photo)].iter());
        assert_eq!(view.take(delivery("a.jpg", true)).len(), 1);
        assert_eq!(view.take(delivery("a.jpg", false)).len(), 1);
        // A late placeholder is ignored.
        assert!(view.take(delivery("a.jpg", true)).is_empty());
        assert_eq!(view.held(), 1);
    }

    #[test]
    fn what_is_held_stays_within_the_bound_and_the_loser_goes_back_to_the_plain_tile() {
        let mut view = PhotoView::default();
        let entries: Vec<VideoEntry> = (0..KEEP + 10)
            .map(|i| entry(&format!("{i:04}.jpg"), EntryKind::Photo))
            .collect();
        view.set_rows(entries.iter());
        let mut cleared = Vec::new();
        for i in 0..KEEP + 10 {
            for (row, image) in view.take(delivery(&format!("{i:04}.jpg"), false)) {
                if image.is_none() {
                    cleared.push(row);
                }
            }
        }
        assert_eq!(view.held(), KEEP);
        // The ten oldest were pushed out, and each of their rows was told.
        cleared.sort_unstable();
        assert_eq!(cleared, (0..10).collect::<Vec<_>>());
    }

    #[test]
    fn touching_keeps_the_pictures_in_view_from_going_first() {
        let mut view = PhotoView::default();
        let entries: Vec<VideoEntry> = (0..KEEP)
            .map(|i| entry(&format!("{i:04}.jpg"), EntryKind::Photo))
            .collect();
        view.set_rows(entries.iter());
        for i in 0..KEEP {
            view.take(delivery(&format!("{i:04}.jpg"), false));
        }
        // The first one is in view: it is used again, so the second is the oldest.
        view.touch([Path::new("/p/0000.jpg")].into_iter());
        let changes = view.take(delivery("new.jpg", false));
        assert!(view.image_of(Path::new("/p/0000.jpg")).is_some());
        assert!(view.image_of(Path::new("/p/0001.jpg")).is_none());
        assert!(
            changes
                .iter()
                .any(|(row, image)| *row == 1 && image.is_none())
        );
    }

    #[test]
    fn the_card_of_a_photo_says_what_it_is_and_has_no_video_things() {
        let mut view = PhotoView::default();
        let mut e = entry("trip.gif", EntryKind::Photo);
        e.title = "trip".into();
        let card = card(&mut view, &e, String::new());
        assert_eq!(card.kind, 1);
        assert_eq!(card.badge.as_str(), "GIF");
        assert_eq!(card.ext.as_str(), "GIF");
        assert!(!card.has_thumb);
        assert_eq!(card.progress, 0.0);
        assert_eq!(card.duration.as_str(), "");
        assert_eq!(card.copies, 0);
        // A plain JPEG has no badge.
        let jpg = entry("a.jpg", EntryKind::Photo);
        assert_eq!(
            super::card(&mut view, &jpg, String::new()).badge.as_str(),
            ""
        );
    }

    #[test]
    fn a_new_folder_lets_the_old_pictures_go() {
        let mut view = PhotoView::default();
        view.set_rows([entry("a.jpg", EntryKind::Photo)].iter());
        view.take(delivery("a.jpg", false));
        view.range = Some(0..3);
        view.forget();
        assert_eq!(view.held(), 0);
        assert!(view.range.is_none());
    }
}
