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
use crate::photo::glide::{Entry, Frame, Presenter};
use crate::photo::justified::Item;
use crate::photo::thumbs::{Delivery, Lru};
use crate::photo::{EntryKind, badge_label, extension_label};
use crate::sync::MutexExt;
use crate::{AppWindow, PhotoSlot, RecentItem};
use slint::Model;
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::time::{Duration, Instant};

/// How many thumbnails a window holds as pictures. Each is at most 480 by 480 by 4 bytes (about
/// a megabyte, usually 480 by 320), so this is a bound of a few hundred MB at the very most
/// and about 150 MB for ordinary photos, far above what is on screen.
pub const KEEP: usize = 256;
/// The same bound while the thumbnails are the large ones (960 on the long side, four times the
/// pixels): about the same memory, and far above what the large rows show on a screen.
pub const KEEP_LARGE: usize = 96;

/// How many pictures to hold when the thumbnails have a long side of `edge`.
/// A machine short of memory holds fewer (never below [`MIN_KEEP`]); see `budget`.
pub fn keep_for(edge: u32) -> usize {
    let full = if edge > crate::photo::thumbs::LONG_EDGE {
        KEEP_LARGE
    } else {
        KEEP
    };
    crate::budget::scaled_here(full, MIN_KEEP)
}

/// The fewest pictures a window holds: a screenful and some, so scrolling never reloads what is
/// in sight.
const MIN_KEEP: usize = 40;

/// Rows beyond the cards in view whose video cards hold their picture too, on each side.
pub const VIDEO_MARGIN: usize = 48;
/// The rows that hold their picture before the window has said what it shows.
const VIDEO_FIRST: usize = 90;

/// The rows of a page's list of `rows` files whose video cards hold their picture: the cards in
/// view and some on each side. A page of thousands of videos then holds a window's worth of
/// decoded pictures (half a megabyte each) and not all of them.
pub fn video_window(view: Option<&Range<usize>>, rows: usize) -> Range<usize> {
    match view {
        Some(v) => v.start.saturating_sub(VIDEO_MARGIN)..(v.end + VIDEO_MARGIN).min(rows),
        None => 0..VIDEO_FIRST.min(rows),
    }
}

/// The parts of `a` that `b` does not cover (at most two).
pub fn minus(a: &Range<usize>, b: &Range<usize>) -> Vec<Range<usize>> {
    if a.is_empty() {
        return Vec::new();
    }
    if b.is_empty() || b.end <= a.start || b.start >= a.end {
        return vec![a.clone()];
    }
    let mut out = Vec::new();
    if b.start > a.start {
        out.push(a.start..b.start);
    }
    if b.end < a.end {
        out.push(b.end..a.end);
    }
    out
}

/// The window moved: the video cards that came into it get their pictures and those that left it
/// give theirs up. Only the rows that changed are looked at.
pub(crate) fn sync_video_pictures(app: &App) {
    use slint::Model;
    let ui = app.ui();
    let model = ui.get_page_videos();
    let Some(vec) = model.as_any().downcast_ref::<slint::VecModel<RecentItem>>() else {
        return;
    };
    let laid_out = app.with_home(|home| home.laid_out().min(vec.row_count()));
    let (entering, leaving) = {
        let mut photos = app.view.photos.borrow_mut();
        let new = video_window(photos.range.as_ref(), laid_out);
        let old = std::mem::replace(&mut photos.video_window, new.clone());
        (minus(&new, &old), minus(&old, &new))
    };
    for row in leaving.into_iter().flatten() {
        // Video and song cards; a photo's picture is held apart (see `PhotoView`).
        if let Some(mut item) = vec.row_data(row)
            && item.kind != 1
            && item.has_thumb
        {
            item.has_thumb = false;
            item.thumb = Default::default();
            vec.set_row_data(row, item);
        }
    }
    if entering.is_empty() {
        return;
    }
    app.with_home(|home| {
        let mut images = app.view.thumb_images.borrow_mut();
        for row in entering.into_iter().flatten() {
            let Some(e) = home.page_videos.get(row) else {
                continue;
            };
            let (Some(png), Some(mut item)) = (e.thumbnail.as_deref(), vec.row_data(row)) else {
                continue;
            };
            if item.kind == 1 || item.has_thumb {
                continue;
            }
            if let Some(image) = super::cached_image(&mut images, png) {
                item.has_thumb = true;
                item.thumb = image;
                vec.set_row_data(row, item);
            }
        }
    });
}

/// A picture on a card: the real thumbnail, or the camera's small one until it arrives.
pub struct Held {
    pub image: slint::Image,
    pub placeholder: bool,
    /// The long side it was made for (0 for the camera's small picture).
    pub edge: u32,
}

/// Where each photo of the page's list is in it (by [`PhotoKey`]). Shared with the photo scan,
/// which reads the photos the window shows first.
pub type Rows = std::sync::Arc<std::sync::Mutex<HashMap<PhotoKey, usize>>>;

pub struct PhotoView {
    images: Lru<Held>,
    /// The row of each photo in the page's model, as last built.
    rows: Rows,
    /// The cards in view, as the grid reported them (indices into the page's list).
    pub range: Option<Range<usize>>,
    /// Where the cards of the folder page stand.
    pub section: Section,
    /// The rows of the page's list whose video cards hold their picture (see `video_window`).
    pub video_window: Range<usize>,
    /// The cards in view, for the background work of the page (what to make pictures for first).
    pub focus: std::sync::Arc<crate::folder::background::Focus>,
    /// Moves the tiles frame by frame while they glide, and only then.
    pub timer: slint::Timer,
}

impl Default for PhotoView {
    fn default() -> Self {
        PhotoView {
            images: Lru::new(keep_for(crate::photo::thumbs::LONG_EDGE)),
            rows: Rows::default(),
            range: None,
            section: {
                let mut section = Section::default();
                section.set_stall(crate::photo::glide::STALL);
                section
            },
            focus: Default::default(),
            video_window: 0..0,
            timer: slint::Timer::default(),
        }
    }
}

/// The justified rows of the folder page being shown (see `photo/glide.rs`): its cards keyed by
/// their files, laid out for the width the grid has, and moved from one layout to the next when
/// the list changes. Pure bookkeeping; the window is told through [`Frame`].
pub type Section = Presenter<PhotoKey>;

/// What a card is known by in the layout: a hash of its file's path. A key of eight bytes
/// instead of a copy of the path, because the layout keeps several lists and maps of them, which
/// for a folder of a hundred thousand files was most of its memory. A clash of two paths (about
/// one in 10^9 at that size) only makes two cards share a move.
pub type PhotoKey = u64;

/// The key of the card of `path`.
pub fn key_of(path: &Path) -> PhotoKey {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    path.hash(&mut h);
    h.finish()
}

/// How often the tiles are moved while they glide.
const FRAME: Duration = Duration::from_millis(16);

/// Whether the cards of a folder page carry their names under the picture, for the setting and
/// the kinds its folder holds. The setting governs videos and photos alike. A folder
/// without photos has none to be alike, and a folder of videos has always shown the titles.
pub fn names_under(setting: bool, present: crate::folder::MediaKinds) -> bool {
    setting || !present.has_images()
}

/// The cards of a folder page's list as the layout sees them: the picture's shape, and what hangs
/// under it. `shown` is how many of the list's first cards are in the grid (the ones marked
/// not interested are folded away after them). A card is ready once its picture's shape is known
/// (a photo's size, a video's thumbnail), so a new card does not move the others twice.
pub fn layout_items(entries: &[VideoEntry], shown: usize, names: bool) -> Vec<Entry<PhotoKey>> {
    entries
        .iter()
        .take(shown)
        .enumerate()
        .map(|(model, e)| {
            let (item, ready) = match e.kind {
                EntryKind::Photo => (
                    Item::photo(e.photo.width, e.photo.height, names),
                    e.photo.width > 0 && e.photo.height > 0,
                ),
                EntryKind::Video => (Item::video_with(e.aspect, names), e.aspect.is_some()),
                // A song's card is square (its cover, or a tile with an icon) from the start.
                // Its title is always under it: a cover says less than a photo does.
                EntryKind::Audio => (Item::video_with(Some(1.0), true), true),
            };
            Entry {
                key: key_of(&e.path),
                item,
                model,
                ready,
            }
        })
        .collect()
}

/// The page's cards are these. The tiles of the cards that went away stay on screen, fading,
/// from copies taken here, so this must run before the page's model changes.
pub(crate) fn set_items(app: &App, ui: &AppWindow, entries: Vec<Entry<PhotoKey>>) {
    let (departed, carried) = {
        let mut photos = app.view.photos.borrow_mut();
        let departed = photos.section.set_entries(entries, Instant::now());
        (departed, photos.section.carried().to_vec())
    };
    if departed.is_empty() {
        return;
    }
    let model = ui.get_page_videos();
    // The tiles of a fade that another one cut short keep fading, from their own copies.
    let before = ui.get_photo_ghosts();
    let mut cards: Vec<RecentItem> = departed
        .iter()
        .map(|&row| model.row_data(row).unwrap_or_default())
        .collect();
    cards.extend(
        carried
            .iter()
            .map(|&row| before.row_data(row).unwrap_or_default()),
    );
    ui.set_photo_ghosts(slint::ModelRc::new(slint::VecModel::from(cards)));
}

/// Gives the window the tiles it should hold now, if that changed, and tells the thumbnail
/// requests which cards are in view. Runs the frame timer while tiles are moving.
pub(crate) fn push_layout(app: &App) {
    let (frame, ticking) = {
        let mut view = app.view.photos.borrow_mut();
        // A tile's picture is in once its card in the page's model holds it.
        let model = app.ui().get_page_videos();
        let frame = view.section.update_when(Instant::now(), |t| {
            model.row_data(t.model).is_some_and(|r| r.has_thumb)
        });
        (frame, view.section.wants_ticks())
    };
    if let Some(frame) = frame {
        let applying = Instant::now();
        apply_frame(&app.ui(), &frame);
        if ticking {
            tracing::debug!(
                target: "shuffle",
                lanes = frame.lanes.len(),
                apply_us = applying.elapsed().as_micros() as u64,
                "frame applied"
            );
        }
        app.photo_visible(frame.visible.start, frame.visible.end);
    }
    let view = app.view.photos.borrow();
    match (ticking, view.timer.running()) {
        (true, false) => {
            let weak = app.ui.clone();
            view.timer
                .start(slint::TimerMode::Repeated, FRAME, move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.invoke_photo_anim();
                    }
                });
        }
        (false, true) => {
            view.timer.stop();
            // The card that glided away from under the pointer lets go of its hover (its name,
            // its preview), and the one that came under it takes it.
            super::replay_pointer(app);
        }
        _ => {}
    }
    drop(view);
    super::return_focus::apply(app);
}

/// The window's model of tiles made to be `frame`'s lanes, changing as few rows as it can so the
/// tiles that stay keep their instances.
pub fn apply_frame(ui: &AppWindow, frame: &Frame<PhotoKey>) {
    use slint::Model;
    let want: Vec<PhotoSlot> = frame
        .lanes
        .iter()
        .map(|lane| match lane {
            Some(t) => PhotoSlot {
                idx: t.model as i32,
                x: t.rect.x,
                y: t.rect.y,
                w: t.rect.w,
                h: t.rect.h,
                below: t.rect.below,
                video: t.video,
                ghost: t.gone,
                alpha: t.alpha,
                scale: t.scale,
            },
            None => PhotoSlot {
                idx: -1,
                ..PhotoSlot::default()
            },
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
    if ui.get_photo_section_height() != frame.height {
        ui.set_photo_section_height(frame.height);
    }
    // The first card in view stays where it was: the page is scrolled by as much as what came
    // in above it.
    if frame.shift != 0.0 {
        ui.set_home_scroll(ui.get_home_scroll() - frame.shift);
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
        let mut rows = self.rows.locked();
        rows.clear();
        for (row, e) in entries.enumerate() {
            if e.kind == EntryKind::Photo {
                rows.insert(key_of(&e.path), row);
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
        let rows = self.rows.locked();
        gone.into_iter()
            .filter_map(|p| rows.get(&key_of(&p)).map(|row| (*row, None)))
            .collect()
    }

    /// The photos' rows, for the scan that reads what the window shows first.
    pub fn rows(&self) -> Rows {
        self.rows.clone()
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
        let rows = self.rows.locked();
        if let Some(row) = rows.get(&key_of(&d.path)) {
            changes.push((*row, Some(image)));
        }
        for gone in evicted {
            if let Some(row) = rows.get(&key_of(&gone)) {
                changes.push((*row, None));
            }
        }
        changes
    }

    /// The page changed to another folder: the pictures of the old one are let go.
    pub fn forget(&mut self) {
        self.images.clear();
        self.rows.locked().clear();
        self.range = None;
        self.video_window = 0..0;
        self.focus.clear();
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
    use std::path::PathBuf;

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
    fn the_window_of_video_pictures_follows_the_view_and_stays_inside_the_list() {
        assert_eq!(video_window(None, 10), 0..10);
        assert_eq!(video_window(None, 5000), 0..VIDEO_FIRST);
        assert_eq!(video_window(Some(&(0..9)), 5000), 0..9 + VIDEO_MARGIN);
        assert_eq!(
            video_window(Some(&(1000..1012)), 5000),
            1000 - VIDEO_MARGIN..1012 + VIDEO_MARGIN
        );
        assert_eq!(video_window(Some(&(4990..5000)), 5000).end, 5000);
        // The window never holds more rows than a screenful and its margins.
        assert!(video_window(Some(&(500..515)), 100_000).len() <= 15 + 2 * VIDEO_MARGIN);
    }

    #[test]
    fn what_a_window_gains_and_loses_is_the_difference_of_ranges() {
        assert_eq!(minus(&(10..20), &(0..5)), vec![10..20]);
        assert_eq!(minus(&(10..20), &(15..30)), vec![10..15]);
        assert_eq!(minus(&(10..20), &(5..15)), vec![15..20]);
        assert_eq!(minus(&(10..20), &(12..14)), vec![10..12, 14..20]);
        assert!(minus(&(10..20), &(0..100)).is_empty());
        assert!(minus(&(10..10), &(0..5)).is_empty());
        assert_eq!(minus(&(10..20), &(0..0)), vec![10..20]);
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
        section.set_entries(photo_items(60), Instant::now());
        section.set_view(1000.0, 0.0, 600.0);
        let usual = section.update(Instant::now()).unwrap();
        assert!(section.update(Instant::now()).is_none());
        section.set_scale(2.0);
        let big = section.update(Instant::now()).expect("the rows changed");
        assert!(big.height > usual.height);
        let tall = |f: &Frame<PhotoKey>| f.lanes.iter().flatten().next().unwrap().rect.h;
        assert!(tall(&big) > tall(&usual));
        // The same size again changes nothing.
        section.set_scale(2.0);
        assert!(section.update(Instant::now()).is_none());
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

    fn photo_items(n: usize) -> Vec<Entry<PhotoKey>> {
        (0..n)
            .map(|i| Entry {
                key: key_of(Path::new(&format!("/p/{i:04}.jpg"))),
                item: Item::photo(300, 200, false),
                model: i,
                ready: true,
            })
            .collect()
    }

    #[test]
    fn the_section_gives_nothing_until_it_knows_its_width() {
        let mut s = Section::default();
        s.set_entries(photo_items(50), Instant::now());
        assert!(s.update(Instant::now()).is_none());
        s.set_view(1000.0, 0.0, 600.0);
        let first = s
            .update(Instant::now())
            .expect("a width makes the first tiles");
        assert!(!first.lanes.is_empty() && first.height > 600.0);
        // Nothing changed: nothing to give again.
        assert!(s.update(Instant::now()).is_none());
    }

    #[test]
    fn scrolling_within_the_held_rows_changes_nothing_and_past_them_moves_the_tiles() {
        let mut s = Section::default();
        s.set_entries(photo_items(400), Instant::now());
        s.set_view(1000.0, 0.0, 600.0);
        let first = s.update(Instant::now()).unwrap();
        // A few pixels down: the same rows are held.
        s.set_view(1000.0, 8.0, 600.0);
        assert!(s.update(Instant::now()).is_none());
        // Far down: other tiles, and the cards in view are further on.
        s.set_view(1000.0, 4000.0, 600.0);
        let later = s.update(Instant::now()).unwrap();
        assert!(later.visible.start > first.visible.start);
        assert!(later.lanes.iter().flatten().all(|t| t.rect.y > 2000.0));
        assert_eq!(later.height, first.height);
    }

    #[test]
    fn another_width_or_other_cards_are_laid_out_again() {
        let mut s = Section::default();
        s.set_entries(photo_items(100), Instant::now());
        s.set_view(1000.0, 0.0, 600.0);
        let wide = s.update(Instant::now()).unwrap();
        s.set_view(500.0, 0.0, 600.0);
        let narrow = s.update(Instant::now()).unwrap();
        assert!(narrow.height > wide.height);
        // The same cards again are no news; other cards are.
        s.set_entries(photo_items(100), Instant::now());
        assert!(s.update(Instant::now()).is_none());
        s.set_entries(photo_items(60), Instant::now());
        assert!(s.update(Instant::now()).is_some());
    }

    #[test]
    fn a_page_with_no_cards_empties_the_window_once() {
        let mut s = Section::default();
        s.set_entries(photo_items(40), Instant::now());
        s.set_view(1000.0, 0.0, 600.0);
        assert!(s.update(Instant::now()).is_some());
        s.set_entries(Vec::new(), Instant::now());
        let empty = s
            .update(Instant::now())
            .expect("the window still holds the old tiles");
        assert!(empty.lanes.is_empty() && empty.height == 0.0 && empty.visible.is_empty());
        assert!(s.update(Instant::now()).is_none());
    }

    #[test]
    fn a_window_below_the_end_of_the_cards_holds_none() {
        // The page was scrolled far down and then got shorter: nothing to draw, no panic.
        let mut s = Section::default();
        s.set_entries(photo_items(10), Instant::now());
        s.set_view(1000.0, 90_000.0, 600.0);
        let update = s.update(Instant::now()).unwrap();
        assert!(update.lanes.is_empty() && update.visible.is_empty());
    }

    #[test]
    fn video_cards_use_their_thumbnail_shape_and_photos_their_size() {
        let mut video = entry("v.mp4", EntryKind::Video);
        assert_eq!(
            layout_items(&[video.clone()], 1, false)[0].item.aspect,
            16.0 / 9.0
        );
        video.aspect = Some(9.0 / 16.0);
        let mut photo = entry("p.jpg", EntryKind::Photo);
        photo.photo.width = 3000;
        photo.photo.height = 4000;
        let items = layout_items(&[video, photo.clone(), photo], 2, true);
        // Only the first two cards are in the grid (the rest are folded away).
        assert_eq!(items.len(), 2);
        assert!((items[0].item.aspect - 0.5625).abs() < 1e-6 && items[0].item.video);
        assert!((items[1].item.aspect - 0.75).abs() < 1e-6 && !items[1].item.video);
        assert!(items[1].item.below > 0.0, "names on: room for the name");
    }

    #[test]
    fn names_follow_one_rule_for_videos_and_photos() {
        use crate::folder::MediaKinds;
        let video = entry("v.mp4", EntryKind::Video);
        let mut photo = entry("p.jpg", EntryKind::Photo);
        photo.photo.width = 300;
        photo.photo.height = 200;
        let cards = [video, photo];
        let mixed = MediaKinds::ALL_VISUAL;
        // Off, in a folder with both: neither kind has anything under its picture.
        let off = layout_items(&cards, 2, names_under(false, mixed));
        assert_eq!((off[0].item.below, off[1].item.below), (0.0, 0.0));
        // On: both have room for the name.
        let on = layout_items(&cards, 2, names_under(true, mixed));
        assert!(on[0].item.below > 0.0 && on[1].item.below > 0.0);
        // A folder of videos alone shows the titles, whatever the setting says.
        assert!(names_under(false, MediaKinds::VIDEO));
        assert!(!names_under(false, MediaKinds::IMAGE));
        assert!(names_under(true, MediaKinds::IMAGE));
        // Before the folder was read nothing is listed, and nothing is decided by it.
        assert!(names_under(false, MediaKinds::NONE));
    }

    #[test]
    fn a_card_is_ready_once_its_shape_is_known() {
        let mut video = entry("v.mp4", EntryKind::Video);
        let mut photo = entry("p.jpg", EntryKind::Photo);
        let cards = layout_items(&[video.clone(), photo.clone()], 2, false);
        assert!(!cards[0].ready && !cards[1].ready);
        assert_eq!(cards[1].key, key_of(Path::new("/p/p.jpg")));
        assert_eq!((cards[0].model, cards[1].model), (0, 1));
        video.aspect = Some(1.5);
        photo.photo.width = 40;
        photo.photo.height = 30;
        let cards = layout_items(&[video, photo], 2, false);
        assert!(cards[0].ready && cards[1].ready);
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
