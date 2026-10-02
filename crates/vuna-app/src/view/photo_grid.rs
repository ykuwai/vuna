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
use crate::photo::justified::{Item, Layout, Slot};
use crate::photo::thumbs::{Delivery, Lru};
use crate::photo::{EntryKind, badge_label, extension_label};
use crate::{AppWindow, PhotoSlot, RecentItem};
use slint::Model;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// How many thumbnails a window holds as pictures. Each is at most 480 by 480 by 4 bytes (about
/// a megabyte, usually 480 by 320), so this is a bound of a few hundred MB at the very most
/// and about 150 MB for ordinary photos, far above what is on screen.
pub const KEEP: usize = 256;
/// The same bound while the thumbnails are the large ones (960 on the long side, four times the
/// pixels): about the same memory, and far above what the large rows show on a screen.
pub const KEEP_LARGE: usize = 96;

/// How many pictures to hold when the thumbnails have a long side of `edge`.
pub fn keep_for(edge: u32) -> usize {
    if edge > crate::photo::thumbs::LONG_EDGE {
        KEEP_LARGE
    } else {
        KEEP
    }
}

/// A picture on a card: the real thumbnail, or the camera's small one until it arrives.
pub struct Held {
    pub image: slint::Image,
    pub placeholder: bool,
    /// The long side it was made for (0 for the camera's small picture).
    pub edge: u32,
}

pub struct PhotoView {
    images: Lru<Held>,
    /// The row of each photo in the page's model, as last built.
    rows: HashMap<PathBuf, usize>,
    /// The cards in view, as the grid reported them (indices into the page's list).
    pub range: Option<Range<usize>>,
    /// Where the cards of the folder page stand.
    pub section: Section,
}

impl Default for PhotoView {
    fn default() -> Self {
        PhotoView {
            images: Lru::new(KEEP),
            rows: HashMap::new(),
            range: None,
            section: Section::default(),
        }
    }
}

/// Rows of cards built above and below the ones in view.
const BUFFER_ROWS: usize = 2;

/// The justified rows of the folder page being shown: the cards to lay out, the layout for the
/// width the grid has, and which rows the window currently holds as tiles (see
/// `ui/justifiedgrid.slint`). Pure bookkeeping; the window is told through [`Update`].
pub struct Section {
    items: Vec<Item>,
    layout: Layout,
    /// How many times as high as usual the rows are (the user's thumbnail size).
    scale: f32,
    /// What the grid last said about itself: its width, how far the window's top edge is below
    /// its top edge, and the window's height.
    width: f32,
    above: f32,
    height: f32,
    /// The rows the window holds as tiles now.
    held: Range<usize>,
    /// The cards or the width changed: the window is told again whatever the rows are.
    dirty: bool,
}

impl Default for Section {
    fn default() -> Self {
        Section {
            items: Vec::new(),
            layout: Layout::default(),
            scale: 1.0,
            width: 0.0,
            above: 0.0,
            height: 0.0,
            held: 0..0,
            dirty: false,
        }
    }
}

/// What the window is to be given: the tiles to draw, how tall the whole section is, and which
/// cards are in view (indices into the page's list, for the thumbnails).
pub struct Update {
    pub slots: Vec<Slot>,
    pub height: f32,
    pub visible: Range<usize>,
}

impl Section {
    /// The page's cards are other cards.
    pub fn set_items(&mut self, items: Vec<Item>) {
        if self.items != items {
            self.items = items;
            self.layout = Layout::default();
            self.dirty = true;
        }
    }

    /// The rows are `scale` times as high as usual (the user picked another size).
    pub fn set_scale(&mut self, scale: f32) {
        if (self.scale - scale).abs() > f32::EPSILON {
            self.scale = scale;
            self.layout = Layout::default();
            self.dirty = true;
        }
    }

    /// How tall the whole section is at the size it is laid out for now.
    pub fn total_height(&self) -> f32 {
        self.layout.height
    }

    /// The grid is `width` wide and the window's top edge is `above` below its top edge.
    pub fn set_view(&mut self, width: f32, above: f32, height: f32) {
        self.width = width;
        self.above = above;
        self.height = height;
    }

    /// What the window must be given now, if anything changed since it was last given.
    pub fn update(&mut self) -> Option<Update> {
        if self.items.is_empty() {
            let had = self.dirty || !self.held.is_empty() || self.layout.height > 0.0;
            self.layout = Layout::default();
            self.held = 0..0;
            self.dirty = false;
            return had.then(|| Update {
                slots: Vec::new(),
                height: 0.0,
                visible: 0..0,
            });
        }
        if self.width < 1.0 {
            return None;
        }
        if self.layout.width != self.width || self.layout.rows.is_empty() {
            self.layout = Layout::scaled(&self.items, self.width, self.scale);
            self.dirty = true;
        }
        let (top, bottom) = (self.above, self.above + self.height.max(0.0));
        let rows = self.layout.rows_near(top, bottom, BUFFER_ROWS);
        if !self.dirty && rows == self.held {
            return None;
        }
        self.dirty = false;
        self.held = rows.clone();
        Some(Update {
            slots: self.layout.slots(&self.items, rows),
            height: self.layout.height,
            visible: self.layout.items_in(top, bottom),
        })
    }
}

/// The cards of a folder page's list as the layout sees them: the picture's shape, and what hangs
/// under it. `shown` is how many of the list's first cards are in the grid (the ones marked
/// not interested are folded away after them).
pub fn layout_items(entries: &[VideoEntry], shown: usize, names: bool) -> Vec<Item> {
    entries
        .iter()
        .take(shown)
        .map(|e| match e.kind {
            EntryKind::Photo => Item::photo(e.photo.width, e.photo.height, names),
            EntryKind::Video => Item::video(e.aspect),
        })
        .collect()
}

/// Gives the window the tiles it should hold now, if that changed, and tells the thumbnail
/// requests which cards are in view.
pub(crate) fn push_layout(app: &App) {
    let update = app.view.photos.borrow_mut().section.update();
    let Some(update) = update else { return };
    apply_slots(&app.ui(), &update.slots, update.height);
    app.photo_visible(update.visible.start, update.visible.end);
}

/// The window's model of tiles made to be `slots`, changing as few rows as it can so the tiles
/// that stay keep their instances.
pub fn apply_slots(ui: &AppWindow, slots: &[Slot], height: f32) {
    use slint::Model;
    let want: Vec<PhotoSlot> = slots
        .iter()
        .map(|s| PhotoSlot {
            idx: s.index as i32,
            x: s.x,
            y: s.y,
            w: s.w,
            h: s.h,
            below: s.below,
            video: s.video,
        })
        .collect();
    let model = ui.get_photo_slots();
    match model.as_any().downcast_ref::<slint::VecModel<PhotoSlot>>() {
        Some(vec) => {
            let have = vec.row_count();
            for (i, slot) in want.iter().enumerate() {
                if i < have {
                    if vec.row_data(i).as_ref() != Some(slot) {
                        vec.set_row_data(i, slot.clone());
                    }
                } else {
                    vec.push(slot.clone());
                }
            }
            while vec.row_count() > want.len() {
                vec.remove(vec.row_count() - 1);
            }
        }
        None => ui.set_photo_slots(slint::ModelRc::new(slint::VecModel::from(want))),
    }
    if ui.get_photo_section_height() != height {
        ui.set_photo_section_height(height);
    }
}

/// What taking a delivery changed in the model: the row to give a picture (or take it from).
pub type RowChange = (usize, Option<slint::Image>);

impl PhotoView {
    /// The picture of `path`, counted as used.
    pub fn image_of(&mut self, path: &Path) -> Option<slint::Image> {
        self.images.get(path).map(|h| h.image.clone())
    }

    /// The photo at `old` was renamed: its picture in memory follows to `new`.
    pub fn renamed(&mut self, old: &Path, new: &Path) {
        if let Some(held) = self.images.remove(old) {
            self.images.insert(new.to_path_buf(), held);
        }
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

    /// The window holds the real thumbnail of `path` (not only the camera's small picture), at
    /// least `edge` on the long side.
    pub fn holds(&mut self, path: &Path, edge: u32) -> bool {
        self.images
            .get(path)
            .is_some_and(|h| !h.placeholder && h.edge >= edge)
    }

    /// The thumbnails being asked for have a long side of `edge` now: the bound on what is held
    /// follows. Returns the model rows of the pictures pushed out (they go back to the plain
    /// tile until their new ones arrive).
    pub fn set_edge(&mut self, edge: u32) -> Vec<RowChange> {
        let gone = self.images.set_cap(keep_for(edge));
        gone.into_iter()
            .filter_map(|p| self.rows.get(&p).map(|row| (*row, None)))
            .collect()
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
        // A camera's small picture never replaces the real thumbnail, nor does a late small one
        // replace the large one that was asked for after it.
        if self
            .images
            .get(&d.path)
            .is_some_and(|h| !h.placeholder && (d.placeholder || h.edge > d.edge))
        {
            return changes;
        }
        let image = slint::Image::from_rgba8(d.image);
        let evicted = self.images.insert(
            d.path.clone(),
            Held {
                image: image.clone(),
                placeholder: d.placeholder,
                edge: d.edge,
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
        path: e.path.to_string_lossy().as_ref().into(),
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
pub(crate) fn apply(ui: &AppWindow, changes: Vec<RowChange>) {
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
    use slint::ComponentHandle;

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
            edge: if placeholder {
                0
            } else {
                crate::photo::thumbs::LONG_EDGE
            },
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

    fn large(name: &str) -> Delivery {
        Delivery {
            edge: crate::photo::thumbs::LONG_EDGE_LARGE,
            ..delivery(name, false)
        }
    }

    #[test]
    fn a_picture_that_is_too_small_for_larger_rows_is_asked_for_again_and_replaced() {
        use crate::photo::thumbs::{LONG_EDGE, LONG_EDGE_LARGE};
        let mut view = PhotoView::default();
        let entries = [entry("a.jpg", EntryKind::Photo)];
        view.set_rows(entries.iter());
        view.take(delivery("a.jpg", false));
        let path = Path::new("/p/a.jpg");
        assert!(view.holds(path, LONG_EDGE));
        // Larger rows need larger thumbnails: the small one does not count as held.
        assert!(!view.holds(path, LONG_EDGE_LARGE));
        assert_eq!(view.take(large("a.jpg")).len(), 1);
        assert!(view.holds(path, LONG_EDGE_LARGE));
        // Back at the usual size the large one still serves, and a late small one does not
        // take its place.
        assert!(view.holds(path, LONG_EDGE));
        assert!(view.take(delivery("a.jpg", false)).is_empty());
        assert!(view.holds(path, LONG_EDGE_LARGE));
    }

    #[test]
    fn larger_thumbnails_hold_fewer_pictures_and_the_losers_go_back_to_the_plain_tile() {
        use crate::photo::thumbs::{LONG_EDGE, LONG_EDGE_LARGE};
        let mut view = PhotoView::default();
        let entries: Vec<VideoEntry> = (0..KEEP_LARGE + 5)
            .map(|i| entry(&format!("{i:03}.jpg"), EntryKind::Photo))
            .collect();
        view.set_rows(entries.iter());
        for i in 0..KEEP_LARGE + 5 {
            view.take(delivery(&format!("{i:03}.jpg"), false));
        }
        assert_eq!(view.held(), KEEP_LARGE + 5);
        let gone = view.set_edge(LONG_EDGE_LARGE);
        assert_eq!(gone.len(), 5);
        assert!(gone.iter().all(|(_, image)| image.is_none()));
        assert_eq!(view.held(), KEEP_LARGE);
        // The usual size gives the room back.
        assert!(view.set_edge(LONG_EDGE).is_empty());
        assert_eq!(keep_for(LONG_EDGE), KEEP);
    }

    #[test]
    fn a_new_size_lays_the_rows_out_again_and_keeps_the_cards() {
        let mut section = Section::default();
        section.set_items(photo_items(60));
        section.set_view(1000.0, 0.0, 600.0);
        let usual = section.update().unwrap();
        assert!(section.update().is_none());
        section.set_scale(2.0);
        let big = section.update().expect("the rows changed");
        assert!(big.height > usual.height);
        assert!(big.slots[0].h > usual.slots[0].h);
        // The same size again changes nothing.
        section.set_scale(2.0);
        assert!(section.update().is_none());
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

    fn photo_items(n: usize) -> Vec<Item> {
        (0..n).map(|_| Item::photo(300, 200, false)).collect()
    }

    #[test]
    fn the_section_gives_nothing_until_it_knows_its_width() {
        let mut s = Section::default();
        s.set_items(photo_items(50));
        assert!(s.update().is_none());
        s.set_view(1000.0, 0.0, 600.0);
        let first = s.update().expect("a width makes the first tiles");
        assert!(!first.slots.is_empty() && first.height > 600.0);
        // Nothing changed: nothing to give again.
        assert!(s.update().is_none());
    }

    #[test]
    fn scrolling_within_the_held_rows_changes_nothing_and_past_them_moves_the_tiles() {
        let mut s = Section::default();
        s.set_items(photo_items(400));
        s.set_view(1000.0, 0.0, 600.0);
        let first = s.update().unwrap();
        // A few pixels down: the same rows are held.
        s.set_view(1000.0, 8.0, 600.0);
        assert!(s.update().is_none());
        // Far down: other tiles, and the cards in view are further on.
        s.set_view(1000.0, 4000.0, 600.0);
        let later = s.update().unwrap();
        assert!(later.visible.start > first.visible.start);
        assert!(later.slots.iter().all(|t| t.y > 2000.0));
        assert_eq!(later.height, first.height);
    }

    #[test]
    fn another_width_or_other_cards_are_laid_out_again() {
        let mut s = Section::default();
        s.set_items(photo_items(100));
        s.set_view(1000.0, 0.0, 600.0);
        let wide = s.update().unwrap();
        s.set_view(500.0, 0.0, 600.0);
        let narrow = s.update().unwrap();
        assert!(narrow.height > wide.height);
        // The same cards again are no news; other cards are.
        s.set_items(photo_items(100));
        assert!(s.update().is_none());
        s.set_items(photo_items(60));
        assert!(s.update().is_some());
    }

    #[test]
    fn a_page_with_no_cards_empties_the_window_once() {
        let mut s = Section::default();
        s.set_items(photo_items(40));
        s.set_view(1000.0, 0.0, 600.0);
        assert!(s.update().is_some());
        s.set_items(Vec::new());
        let empty = s.update().expect("the window still holds the old tiles");
        assert!(empty.slots.is_empty() && empty.height == 0.0 && empty.visible.is_empty());
        assert!(s.update().is_none());
    }

    #[test]
    fn a_window_below_the_end_of_the_cards_holds_none() {
        // The page was scrolled far down and then got shorter: nothing to draw, no panic.
        let mut s = Section::default();
        s.set_items(photo_items(10));
        s.set_view(1000.0, 90_000.0, 600.0);
        let update = s.update().unwrap();
        assert!(update.slots.is_empty() && update.visible.is_empty());
    }

    #[test]
    fn video_cards_use_their_thumbnail_shape_and_photos_their_size() {
        let mut video = entry("v.mp4", EntryKind::Video);
        assert_eq!(
            layout_items(&[video.clone()], 1, false)[0].aspect,
            16.0 / 9.0
        );
        video.aspect = Some(9.0 / 16.0);
        let mut photo = entry("p.jpg", EntryKind::Photo);
        photo.photo.width = 3000;
        photo.photo.height = 4000;
        let items = layout_items(&[video, photo.clone(), photo], 2, true);
        // Only the first two cards are in the grid (the rest are folded away).
        assert_eq!(items.len(), 2);
        assert!((items[0].aspect - 0.5625).abs() < 1e-6 && items[0].video);
        assert!((items[1].aspect - 0.75).abs() < 1e-6 && !items[1].video);
        assert!(items[1].below > 0.0, "names on: room for the name");
    }

    /// A page scrolled far down that then gets much shorter (a chip shows fewer cards, the
    /// window grows) must be pulled back: the scroll area does not do it, and a page left
    /// scrolled past its end shows nothing at all.
    #[test]
    fn a_scrolled_page_that_gets_shorter_is_pulled_back_into_view() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        ui.window().set_size(slint::PhysicalSize::new(1280, 720));
        ui.show().unwrap();
        ui.set_home_page(2);
        let cards =
            |n: usize| slint::ModelRc::new(slint::VecModel::from(vec![RecentItem::default(); n]));
        // What a frame does: the handlers of changed properties run, and the layout is made.
        let frame = |ui: &AppWindow| {
            slint::platform::update_timers_and_animations();
            // Looking for what is under the pointer is what makes the layout (and with it the
            // size of the scroll area) come out, as drawing does in a window.
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerMoved {
                    position: slint::LogicalPosition::new(700.0, 300.0),
                });
            slint::platform::update_timers_and_animations();
        };
        ui.set_page_videos(cards(3));
        ui.set_photo_section_height(9000.0);
        frame(&ui);
        ui.set_home_scroll(-6000.0);
        frame(&ui);
        assert!(
            ui.get_home_scroll() < -1000.0,
            "the page is long and scrolled"
        );
        // Another chip: no cards, no grid.
        ui.set_page_videos(cards(0));
        ui.set_photo_section_height(0.0);
        frame(&ui);
        assert_eq!(ui.get_home_scroll(), 0.0);
    }
}
