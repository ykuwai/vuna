//! The list beside the photo viewer (the folder button of the bar): the same panel a video tab has
//! (`ui/panel.slint`), over the viewer's own list of photos and videos. This file feeds it the rows
//! of the list, the thumbnails of the ones in sight, the header's order and shuffle, and takes
//! the clicks, the drags and the renames of its rows. Which rows to build, in what order to ask
//! for thumbnails, where an order is remembered and what the order menu offers is
//! `viewer::panel` (pure).
//!
//! The list is the viewer's session (`list` and `index`): one list for the overlay and for a photo
//! tab alike, which is the page's order for an item opened from a page until the panel puts it in
//! the order remembered for its folder (on opening it). The order is remembered the way a video
//! tab's panel does (D-060): a named sort per folder (`Prefs::panel_sorts`) and the order the user
//! dragged the rows into in the library (`folder_order`), which a video tab's panel reads too (it
//! lists the videos in it). A list that is not a whole folder's (the favorites, a search, several
//! folders) keeps an order given here for the viewer only, and a playlist is never written to.
//! Next, previous and a slideshow follow the order the list shows, which is the session's list.
//! It never touches the page behind. The window builds only the rows in sight and a few around
//! them, so a folder of thousands costs the same as one of a few. The photos' thumbnails are small
//! ones of their own, made by a `PhotoThumbs` of the panel's own so that the folder page under an
//! overlay keeps its queue, and kept in a bounded LRU; a video's come from the side panel's pictures
//! (`sibling_thumbs`).

use super::*;
use crate::codes::PanelList;
use crate::folder::{KnownLengths, canonical, file_name, stem_title};
use crate::home::{FolderSort, NotInterested, SortKey};
use crate::photo::thumbs::{Delivery, Lru, PhotoThumbs, Request};
use crate::upnext::{self, Drop as DropRow, Lineup, Place};
use crate::viewer::panel::{self, OVERSCAN, PanelOrder, Source, UpDown};
use crate::{PanelItem, PhotoInfoState, PhotoState, VideoView};
use slint::{Model, ModelRc, VecModel};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::time::SystemTime;
use vuna_core::{Clock, PlayerCommand, SeekTarget};
use vuna_library::Library;

/// The long side of a thumbnail in the list (a row shows 108 by 61 logical pixels, twice that on
/// a high resolution screen).
const EDGE_LIST: u32 = 256;
/// Pictures the list keeps (about 150 KB each at the largest).
const KEEP: usize = 400;
/// The rows in sight before the panel has said which they are, and when the item on screen is
/// brought into view (the panel puts the one before it at the top).
const SIGHT: i32 = 12;
/// How long a shuffle the user asked for may take to arrive and still be shown as a fade.
const SHUFFLE_CUE_LIFE: Duration = Duration::from_secs(3);
/// Where the random order of a list that is not a folder's is kept.
const LIST_KEY: &str = "\u{1}viewer";

/// What the list holds and what it last told the window.
pub(super) struct PanelState {
    thumbs: PhotoThumbs,
    images: Lru<Held>,
    /// What the files looked like when their thumbnails were asked for (size, mtime).
    stamps: HashMap<PathBuf, Option<(u64, SystemTime)>>,
    /// The rows in sight as the panel last reported them (the first, and the one after the last).
    rows: (i32, i32),
    /// What the thumbnails were last asked for: the list (held, so that an address freed and used
    /// again cannot pass for it), and the rows built.
    asked: Option<(Arc<Vec<PathBuf>>, Range<usize>)>,
    /// What the window's rows were last made of.
    shown: u64,
    /// The list and the place in it that the window was last told to scroll to.
    at: Option<(Arc<Vec<PathBuf>>, usize)>,
    reveal: i32,
    /// The next change of the list is the user's own drop: the list does not scroll under it.
    quiet: bool,
    /// When the user asked for a shuffle: the rows that were on show fade out from the top over
    /// the new order.
    shuffle_cue: Option<Instant>,
    /// Whether the list holds videos and photos (kept for the list it was worked out for).
    kinds: Option<(Arc<Vec<PathBuf>>, bool, bool)>,
    /// The queue the rows were last made with: it is spliced into the list (D-209).
    queue: Vec<PathBuf>,
}

struct Held {
    image: slint::Image,
    placeholder: bool,
}

impl PanelState {
    pub(super) fn new(ring: impl Fn() + Send + Sync + 'static) -> Self {
        PanelState {
            thumbs: PhotoThumbs::new(ring),
            images: Lru::new(KEEP),
            stamps: HashMap::new(),
            rows: (0, SIGHT),
            asked: None,
            shown: 0,
            at: None,
            reveal: 0,
            quiet: false,
            shuffle_cue: None,
            kinds: None,
            queue: Vec::new(),
        }
    }

    /// The rows in sight, the first and the last (the chapter list's start frames follow them).
    pub(super) fn sight(&self) -> (usize, usize) {
        let first = self.rows.0.max(0) as usize;
        (first, (self.rows.1.max(1) as usize - 1).max(first))
    }

    /// Takes a finished picture. Returns whether anything changed.
    fn take(&mut self, d: Delivery) -> bool {
        // The camera's small picture never replaces the real thumbnail.
        if d.placeholder && self.images.get(&d.path).is_some_and(|h| !h.placeholder) {
            return false;
        }
        self.images.insert(
            d.path,
            Held {
                image: slint::Image::from_rgba8(d.image),
                placeholder: d.placeholder,
            },
        );
        true
    }

    /// The list is closed (or its item is gone): what was asked for is forgotten.
    fn close(&mut self) {
        if self.asked.is_some() || self.at.is_some() || self.shown != 0 {
            self.thumbs.reset();
            self.images = Lru::new(KEEP);
            self.stamps.clear();
            self.asked = None;
            self.at = None;
            self.shown = 0;
            self.kinds = None;
        }
    }

    fn stamp_of(&mut self, path: &Path) -> Option<(u64, SystemTime)> {
        *self.stamps.entry(path.to_path_buf()).or_insert_with(|| {
            let meta = std::fs::metadata(path).ok()?;
            Some((meta.len(), meta.modified().ok()?))
        })
    }

    /// Whether the list has videos, and whether it has photos.
    fn kinds_of(&mut self, list: &Arc<Vec<PathBuf>>) -> (bool, bool) {
        if let Some((l, videos, photos)) = &self.kinds
            && Arc::ptr_eq(l, list)
        {
            return (*videos, *photos);
        }
        let videos = list.iter().any(|p| crate::folder::is_video_file(p));
        let photos = list.iter().any(|p| !crate::folder::is_video_file(p));
        self.kinds = Some((list.clone(), videos, photos));
        (videos, photos)
    }

    /// The rows of `list` to build: those in sight and a few around them.
    fn built(&self, count: usize) -> Range<usize> {
        let seen = panel::visible_rows(self.rows.0, self.rows.1, count);
        panel::built_rows(&seen, count, OVERSCAN)
    }
}

/// When each of `photos` was taken, in unix seconds, as far as the library knows (a photo that
/// was not scanned, or has no date in it, is left out). The library spells paths its own way,
/// so the folders are looked up as it does.
fn taken_dates(lib: &Library, photos: &[PathBuf]) -> HashMap<PathBuf, i64> {
    let mut by_folder: HashMap<&Path, Vec<&PathBuf>> = HashMap::new();
    for p in photos {
        if let Some(dir) = p.parent() {
            by_folder.entry(dir).or_default().push(p);
        }
    }
    let mut out = HashMap::new();
    for (dir, files) in by_folder {
        let real = canonical(dir);
        let asked: Vec<PathBuf> = files.iter().map(|p| real.join(file_name(p))).collect();
        let Ok(facts) = lib.image_facts_of(&asked) else {
            continue;
        };
        let taken: HashMap<String, i64> = facts
            .into_iter()
            .filter_map(|f| Some((f.name, f.taken_unix?)))
            .collect();
        for p in files {
            if let Some(t) = taken.get(&file_name(p)) {
                out.insert(p.clone(), *t);
            }
        }
    }
    out
}

/// The media of `dir`, as a folder page lists them, with the videos marked "not interested".
fn listing_of(lib: Option<&Library>, dir: &Path) -> panel::Listing {
    let files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.path())
                .filter(|p| crate::folder::is_media_file(p, crate::folder::MediaKinds::ALL_VISUAL))
                .collect()
        })
        .unwrap_or_default();
    let hidden: HashSet<PathBuf> = match lib {
        Some(lib) => {
            let marked = NotInterested::load(lib).in_folder(dir, &files);
            files
                .iter()
                .zip(marked)
                .filter(|(_, m)| *m)
                .map(|(p, _)| p.clone())
                .collect()
        }
        None => HashSet::new(),
    };
    panel::Listing { files, hidden }
}

/// What the viewer in front has of the list, for the panel's own decisions.
struct Front {
    list: Arc<Vec<PathBuf>>,
    index: usize,
    order: PanelOrder,
    source: Option<Source>,
    sort: Option<FolderSort>,
    custom: bool,
}

impl App {
    fn front_panel(&self) -> Option<Front> {
        let s = self.front_session()?;
        Some(Front {
            list: s.list.clone(),
            index: s.index,
            order: s.panel_order,
            source: s.panel_source.clone(),
            sort: s.panel_sort,
            custom: s.panel_custom,
        })
    }

    /// The list that is shown beside the picture: 0 what comes next (the queue is part of it,
    /// D-209), 1 the chapters of a video that plays here.
    fn page_list_tab(&self) -> i32 {
        if self.viewer_on_video() {
            i32::from(
                self.ui().global::<VideoView>().get_panel_tab() == PanelList::Chapters.to_i32(),
            )
        } else {
            0
        }
    }

    /// The folder button: the list opens or closes, in the overlay and in the photo tab alike.
    pub fn photo_toggle_panel(&mut self) {
        let ui = self.ui();
        let st = ui.global::<PhotoState>();
        st.set_panel_open(!st.get_panel_open());
        if st.get_panel_open() {
            // The folder button asks for the list of the items, not a video's chapters.
            ui.global::<VideoView>().set_panel_tab(0);
            self.photo_info_yield();
        }
        self.photo_panel.at = None;
        self.poke();
        self.photo_sync();
    }

    /// The info panel or the folder list is open beside the photo.
    pub(super) fn photo_side_open(&self) -> bool {
        let ui = self.ui();
        ui.global::<PhotoState>().get_panel_open() || ui.global::<PhotoInfoState>().get_open()
    }

    /// Esc: the info panel and the folder list close.
    pub fn photo_close_side(&mut self) {
        let ui = self.ui();
        ui.global::<PhotoState>().set_panel_open(false);
        ui.global::<PhotoInfoState>().set_open(false);
        self.photo_panel.at = None;
        self.poke();
        self.photo_sync();
    }

    /// The panel reports the rows in sight (the first, and the one after the last).
    pub fn photo_panel_moved(&mut self, first: i32, end: i32) {
        if self.photo_panel.rows == (first, end) {
            return;
        }
        self.photo_panel.rows = (first, end);
        self.photo_sync();
    }

    /// A click on a row of the list: that item (a photo, or a video, which plays here).
    pub fn photo_panel_pick(&mut self, index: usize) {
        let now = Instant::now();
        let fade = self.switch_fade();
        let moved = self
            .with_photo(|s, _| {
                let was = s.index;
                s.go_by_hand(index, now, fade);
                s.index != was
            })
            .unwrap_or(false);
        self.photo_moved(moved);
    }

    /// A click on a row of one of the panel's lists (`PanelList`): an item of the viewer's list
    /// goes on screen, a chapter or a favorite scene is seeked to, a queued video plays here.
    pub fn page_panel_pick(&mut self, list: i32, index: usize) {
        match PanelList::from_i32(list) {
            Some(PanelList::Folder) => self.photo_panel_pick(index),
            Some(PanelList::Queue) => {
                if index < self.queue.len() {
                    self.queue.drain(..index);
                    self.overlay_play_queued(false);
                }
            }
            Some(PanelList::FavoriteScenes) => {
                if let Some(f) = self.video().favorite_scenes.get(index) {
                    self.video_apply(PlayerCommand::Seek(SeekTarget::Absolute(f.time)));
                }
            }
            Some(PanelList::Chapters) | None => self.overlay_video_pick_chapter(index as i32),
        }
    }

    /// Up and Down (and Left and Right: the photo viewer's keys already step with those): the
    /// previous or the next photo while the list is open and there is no zoomed picture to move
    /// around (see `panel::up_down`). Returns whether it took the key.
    pub(super) fn photo_panel_arrow(&mut self, down: bool) -> bool {
        let ui = self.ui();
        let st = ui.global::<PhotoState>();
        if panel::up_down(st.get_panel_open(), st.get_can_pan()) != UpDown::Step {
            return false;
        }
        self.photo_step(if down { 1 } else { -1 });
        true
    }

    // ---- the header's choices and the drags ----

    /// The order menu or the shuffle button: `index` is an order of `FolderSort::ALL`, or -1 for
    /// the order of the page (what a folder's remembered order and sort are given up for). A list
    /// that is a folder's keeps the pick for the folder, as a video tab's panel does; any other
    /// list is put in the order for this viewer only.
    pub fn page_panel_sort_pick(&mut self, index: i32) {
        let Some(front) = self.front_panel() else {
            return;
        };
        let Some(source) = self.panel_source(&front) else {
            return;
        };
        let playing = self
            .front_session()
            .and_then(|s| s.path().map(Path::to_path_buf));
        let list = front.list.to_vec();
        let (sort, new) = if index < 0 {
            // The page's order, with what the page never had after it.
            let page = self
                .front_session()
                .and_then(|s| s.page_order().map(<[PathBuf]>::to_vec));
            let new = match page {
                Some(page) => crate::folder::apply_custom(list, &page),
                None => list,
            };
            (None, new)
        } else {
            let Some(&picked) = FolderSort::ALL.get(index as usize) else {
                return;
            };
            let current = if front.custom { None } else { front.sort };
            let sort = super::panel_order::sort_after_pick(current, picked);
            let key = source
                .folder()
                .map_or_else(|| PathBuf::from(LIST_KEY), Path::to_path_buf);
            // Picking Shuffle, again too, makes a new random order (and the folder page shows the
            // same choice, D-094).
            if sort == FolderSort::Shuffle {
                crate::shuffle::reshuffle_keeping_first(&key, playing.as_deref());
                self.photo_panel.shuffle_cue = Some(Instant::now());
            }
            (Some(sort), self.sort_list(list, &key, sort))
        };
        if let Source::Folder(dir) = &source {
            self.clear_folder_order(dir);
            crate::prefs::update(&self.prefs, |p| match sort {
                Some(sort) => {
                    p.choose_panel_sort(dir, sort);
                    if sort == FolderSort::Shuffle {
                        p.shuffle_on(dir);
                    }
                }
                None => p.forget_panel_sort(dir),
            });
        }
        self.set_arranged(new, Some(source), sort, false);
        self.photo_panel_changed();
    }

    /// A row of the list was dragged to a new place (`from` and `to` are places among the rows
    /// the panel shows, the queue spliced in after the item on screen). What it means is
    /// `upnext::drop_row`: a row of the list moves in the list, a queued video in the queue, and
    /// between the two a video joins or leaves the queue. The order shown becomes the folder's
    /// own for a folder's list, kept in the library so the next visit follows it; the queue is
    /// only kept for the window.
    pub fn page_panel_reorder(&mut self, _list: i32, from: usize, to: usize) {
        let Some(front) = self.front_panel() else {
            return;
        };
        let queue: Vec<PathBuf> = self.queue.iter().cloned().collect();
        let rows = upnext::layout(&Lineup {
            files: &front.list,
            anchor: Some(front.index),
            playing: front.list.get(front.index).map(PathBuf::as_path),
            queue: &queue,
            played: &[],
        });
        let Some(drop) = upnext::drop_row(&rows, from, to) else {
            return;
        };
        match drop {
            DropRow::Context { from, to } => {
                let Some(source) = self.panel_source(&front) else {
                    return;
                };
                // A list that is not a folder's and is sorted here has no order of its own to drag
                // rows in (a folder's list may be dragged out of its sort: the dragged order goes
                // over it, as in a video tab).
                if source == Source::Page
                    && front.sort.is_some()
                    && !front.custom
                    && !self.play_page_shown()
                {
                    return;
                }
                let Some(new) = panel::dragged(&front.list, from, to) else {
                    return;
                };
                if let Source::Folder(dir) = &source
                    && let Some(lib) = &self.library
                    && let Err(e) = lib.set_folder_order(dir, &new)
                {
                    tracing::warn!("set_folder_order: {e}");
                }
                self.photo_panel.quiet = true;
                self.set_arranged(new, Some(source), front.sort, true);
                self.photo_panel_changed();
            }
            queue_drop => {
                self.stop_preview();
                if self.apply_queue_drop(queue_drop, &front.list) {
                    self.photo_panel.quiet = true;
                    self.photo_panel_changed();
                }
            }
        }
    }

    /// Puts the viewer in front in order `list` and notes how that came about.
    fn set_arranged(
        &mut self,
        list: Vec<PathBuf>,
        source: Option<Source>,
        sort: Option<FolderSort>,
        custom: bool,
    ) {
        let changed = self
            .with_photo(|s, _| {
                s.panel_source = source;
                s.panel_sort = sort;
                s.panel_custom = custom;
                if *s.list == list {
                    s.panel_order = PanelOrder::Arranged;
                    false
                } else {
                    s.reorder(list, PanelOrder::Arranged);
                    true
                }
            })
            .unwrap_or(false);
        if changed {
            self.slideshow_list_reordered();
            self.photo_panel.at = None;
        }
    }

    /// Where the order of the list in front is remembered, worked out once for a list.
    fn panel_source(&mut self, front: &Front) -> Option<Source> {
        if let Some(source) = &front.source {
            return Some(source.clone());
        }
        let lib = self.library.clone();
        let readable = front
            .list
            .first()
            .is_some_and(|p| !crate::volumes::is_released(p));
        let source = if readable {
            panel::source_of(&front.list, |dir| listing_of(lib.as_deref(), dir))
        } else {
            Source::Page
        };
        self.with_photo(|s, _| s.panel_source = Some(source.clone()));
        Some(source)
    }

    /// `list` in the order of `sort`, with what is known of the lengths of the videos and of when
    /// the photos were taken.
    pub(super) fn sort_list(
        &self,
        list: Vec<PathBuf>,
        key: &Path,
        sort: FolderSort,
    ) -> Vec<PathBuf> {
        let lib = self.library.as_deref();
        let lengths = (sort.key() == SortKey::Length)
            .then(|| {
                let dir = list.first().and_then(|p| p.parent())?;
                Some(KnownLengths::load(lib?, dir))
            })
            .flatten();
        let taken = (sort.key() == SortKey::Taken)
            .then(|| lib.map(|lib| taken_dates(lib, &list)))
            .flatten();
        panel::sorted(
            list,
            key,
            sort,
            |p| lengths.as_ref().and_then(|l| l.get(p)),
            |p| taken.as_ref().and_then(|t| t.get(p).copied()),
        )
    }

    /// The width the list was dragged to ended (0: back to the default width). It is the width a
    /// video tab's panel has too.
    pub fn photo_panel_resized(&mut self, width: f32) {
        let kept = panel::kept_width(width);
        crate::prefs::update(&self.prefs, |p| {
            p.panel_width = (kept > 0).then_some(kept as f32);
        });
    }

    /// The width the panel was dragged to, from the settings (at a window's start).
    pub fn photo_panel_publish_width(&self) {
        let ui = self.ui();
        let width = self.prefs.borrow().panel_width.unwrap_or(0.0);
        ui.global::<PhotoState>().set_panel_size(width);
    }

    /// What the header shows follows the choices kept, and the viewer in front follows them.
    pub fn photo_panel_changed(&mut self) {
        self.poke();
        self.photo_sync();
    }

    // ---- the rows of the list that are not the viewer's items ----

    /// A row of the list was renamed: a file (of the viewer's list), a chapter or a favorite scene.
    pub fn page_panel_rename(&mut self, list: i32, id: &str, name: &str) {
        match PanelList::from_i32(list) {
            Some(PanelList::Folder) => {
                let path = PathBuf::from(id);
                if self.front_session().is_some_and(|s| s.list.contains(&path)) {
                    self.rename_file_or_explain(&path, name);
                }
            }
            Some(PanelList::FavoriteScenes) => {
                if let Ok(scene) = id.parse::<i64>() {
                    self.rename_favorite_scene(scene, name);
                }
            }
            _ => self.rename_chapter(id, name),
        }
    }

    /// A chapter or a favorite scene was deleted, or a video taken off the queue.
    pub fn page_panel_remove(&mut self, list: i32, id: &str) {
        match PanelList::from_i32(list) {
            Some(PanelList::Chapters) => {
                if let Ok(bookmark) = id.parse::<i64>() {
                    self.remove_bookmark(bookmark);
                }
            }
            Some(PanelList::FavoriteScenes) => {
                if let Ok(scene) = id.parse::<i64>() {
                    self.remove_favorite_scene(scene);
                }
            }
            Some(PanelList::Queue) => {
                self.take_off_queue(id);
                self.sync();
            }
            Some(PanelList::Folder) | None => {}
        }
    }

    /// A chapter or a favorite scene is added where the video is now (list 1 chapters, 3 favorite
    /// scenes), with its row ready to be named.
    pub fn page_panel_add(&mut self, list: i32) {
        if PanelList::from_i32(list) == Some(PanelList::FavoriteScenes) {
            let time = self.video_state().position;
            if let Some(row) = self.add_favorite_scene_at(time) {
                self.edit_panel_row(PanelList::FavoriteScenes, row);
            }
        } else {
            self.add_chapter_here();
        }
    }

    // ---- the order of the items ----

    /// On opening the list on a viewer, once: puts the viewer in the order remembered for its
    /// folder (the named sort picked there, with the order the user dragged it into over it), as
    /// the video tab's panel is. A list of another kind keeps the page's order. The item on screen
    /// stays the item on screen.
    fn photo_panel_arrange(&mut self) {
        let Some(front) = self.front_panel() else {
            return;
        };
        if front.order == PanelOrder::Arranged {
            return;
        }
        let Some(source) = self.panel_source(&front) else {
            return;
        };
        let list = front.list.to_vec();
        let (new, sort, custom) = match &source {
            Source::Folder(dir) => {
                let sort = self.prefs.borrow().panel_sort_chosen(dir);
                let dragged = self
                    .library
                    .as_ref()
                    .and_then(|lib| lib.folder_order(dir).ok())
                    .unwrap_or_default();
                let sorted = sort.map(|sort| self.sort_list(list.clone(), dir, sort));
                let custom = !dragged.is_empty();
                (panel::remembered(list, sorted, &dragged), sort, custom)
            }
            Source::Page => (list, None, false),
        };
        self.set_arranged(new, Some(source), sort, custom);
        self.poke();
    }

    /// In `photo_sync`: puts the viewer in the order remembered, takes the pictures that were
    /// made, asks for the ones the rows in sight lack and writes the rows into the window.
    pub(super) fn sync_photo_panel(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let st = ui.global::<PhotoState>();
        if !st.get_panel_open() {
            self.photo_panel.close();
            return;
        }
        self.photo_panel_arrange();
        let Some(front) = self.front_panel() else {
            return;
        };
        let (list, index) = (front.list.clone(), front.index);
        // The queue comes right after the item on screen (D-209).
        let queue: Vec<PathBuf> = self.queue.iter().cloned().collect();
        let places: Option<Vec<Place>> = (!queue.is_empty()).then(|| {
            upnext::layout(&Lineup {
                files: &list,
                anchor: Some(index),
                playing: list.get(index).map(PathBuf::as_path),
                queue: &queue,
                played: &[],
            })
        });
        let place_at = |row: usize| places.as_ref().map_or(Place::Context(row), |p| p[row]);
        let count = places.as_ref().map_or(list.len(), Vec::len);
        let current_row = places
            .as_ref()
            .and_then(|p| p.iter().position(|x| *x == Place::Context(index)))
            .unwrap_or(index);
        // What the window holds now, before it is told what it holds next.
        let old_offset = st.get_panel_offset();
        let page_dir = list
            .get(index)
            .and_then(|p| p.parent())
            .map(Path::to_path_buf);
        // On the play page the list is in the page's column, which says itself what is in sight.
        let on_page = self.video_layer_open();
        let opted = self.saved_dirs();
        let shown = panel::order_shown(front.sort, front.custom);
        let source = front.source.as_ref().map_or(0, Source::code);
        let panel = &mut self.photo_panel;
        let (videos, photos) = panel.kinds_of(&list);
        st.set_panel_sort(shown.sort);
        st.set_panel_page_order(shown.page_order);
        st.set_panel_source(source);
        st.set_panel_mixed(photos);
        let keys = panel::sort_keys(videos, photos);
        if st.get_panel_sort_keys().iter().ne(keys.iter().copied()) {
            st.set_panel_sort_keys(ModelRc::new(VecModel::from(keys)));
        }

        let mut changed = false;
        for d in panel.thumbs.take() {
            changed |= panel.take(d);
        }

        let same_list = panel
            .at
            .as_ref()
            .is_some_and(|(l, _)| Arc::ptr_eq(l, &list));
        if !same_list || panel.queue != queue {
            // Another list, or rows that moved: nothing of the requests belongs to them.
            panel.asked = None;
            panel.queue.clone_from(&queue);
        }
        if !same_list || panel.at.as_ref().map(|(_, i)| *i) != Some(index) {
            panel.at = Some((list.clone(), index));
            if !std::mem::take(&mut panel.quiet) && !on_page {
                // The item on screen is brought into view, and its rows are the ones built.
                panel.reveal = panel.reveal.wrapping_add(1);
                panel.rows = (
                    current_row.saturating_sub(1) as i32,
                    current_row as i32 + SIGHT,
                );
                st.set_panel_reveal(panel.reveal);
            }
            // A folder's list is named for the folder, even while a video from the queue (of
            // another folder) is on screen.
            let named = front
                .source
                .as_ref()
                .and_then(Source::folder)
                .map(Path::to_path_buf);
            let listed = self
                .photo_overlay
                .as_ref()
                .map(|o| o.list_name.clone())
                .filter(|n| named.is_none() && !n.is_empty());
            let named = named.or_else(|| page_dir.clone());
            let folder = listed
                .or_else(|| named.as_deref().map(file_name).filter(|n| !n.is_empty()))
                .or_else(|| named.as_ref().map(|d| d.display().to_string()))
                .unwrap_or_default();
            st.set_panel_folder(folder.into());
        }
        st.set_panel_total(count as i32);
        st.set_panel_current(current_row as i32);

        let built = panel.built(count);
        st.set_panel_offset(built.start as i32);

        // The pictures of the built rows that are not there yet, the ones in sight first. A video's
        // comes from the pictures of the side panel, which a worker makes.
        let visible = panel::visible_rows(panel.rows.0, panel.rows.1, count);
        let asked = panel
            .asked
            .as_ref()
            .is_some_and(|(l, b)| Arc::ptr_eq(l, &list) && *b == built);
        let mut videos_wanted: Vec<PathBuf> = Vec::new();
        if !asked {
            panel.asked = Some((list.clone(), built.clone()));
            let edge = EDGE_LIST;
            let mut requests = Vec::new();
            for row in panel::fetch_order(&visible, &built, OVERSCAN) {
                let path = match place_at(row) {
                    Place::Context(i) => &list[i],
                    Place::Queued(q) => &queue[q],
                    Place::Playing => continue,
                };
                if !crate::volumes::allowed_on_page(path, &opted, page_dir.as_deref()) {
                    continue;
                }
                if crate::folder::is_video_file(path) {
                    videos_wanted.push(path.clone());
                    continue;
                }
                if panel.images.get(path).is_some_and(|h| !h.placeholder) {
                    continue;
                }
                let Some((size, mtime)) = panel.stamp_of(path) else {
                    continue;
                };
                requests.push(Request {
                    path: path.clone(),
                    size,
                    mtime,
                    edge,
                    show: true,
                });
            }
            panel.thumbs.submit(requests);
        }
        for path in &videos_wanted {
            self.ensure_thumb(path);
        }

        // The rows themselves, made again when what they are made of changed.
        let infos = self.sibling_thumbs.locked();
        let mut sig = std::collections::hash_map::DefaultHasher::new();
        (
            Arc::as_ptr(&list) as usize,
            built.start,
            built.end,
            current_row,
        )
            .hash(&mut sig);
        queue.hash(&mut sig);
        let panel = &mut self.photo_panel;
        let mut images = self.view.thumb_images.borrow_mut();
        let rows: Vec<PanelItem> = built
            .clone()
            .map(|row| {
                let place = place_at(row);
                let path = match place {
                    Place::Context(i) => &list[i],
                    Place::Queued(q) => &queue[q],
                    Place::Playing => &list[index],
                };
                let current = place == Place::Context(index);
                let queued = matches!(place, Place::Queued(_));
                let video = crate::folder::is_video_file(path);
                let (thumb, detail, progress) = if video {
                    let info = infos.get(path);
                    let thumb = info
                        .and_then(|e| e.thumbnail.as_deref())
                        .and_then(|png| crate::view::cached_image(&mut images, png));
                    let detail = info
                        .and_then(|e| e.duration)
                        .map(|d| Clock(d).to_string())
                        .unwrap_or_default();
                    (thumb, detail, info.map_or(0.0, |e| e.progress))
                } else {
                    let thumb = panel.images.get(path).map(|h| h.image.clone());
                    (thumb, crate::photo::extension_label(path), 0.0)
                };
                (path, thumb.is_some(), &detail, progress.to_bits()).hash(&mut sig);
                let (list_code, source) = match place {
                    Place::Context(i) => (PanelList::Folder, i),
                    Place::Queued(q) => (PanelList::Queue, q),
                    Place::Playing => (PanelList::Folder, usize::MAX),
                };
                PanelItem {
                    id: path.to_string_lossy().into_owned().into(),
                    title: stem_title(path).into(),
                    detail: detail.into(),
                    current,
                    editable: !queued,
                    removable: queued,
                    queued,
                    has_thumb: true,
                    thumb: thumb.unwrap_or_default(),
                    progress,
                    photo: !video,
                    list: list_code.to_i32(),
                    source: source as i32,
                    ..PanelItem::default()
                }
            })
            .collect();
        drop(images);
        drop(infos);
        let sig = sig.finish();
        if sig != panel.shown || changed {
            panel.shown = sig;
            let cue = panel.shuffle_cue.take();
            let list_shown = self.page_list_tab() == PanelList::Folder.to_i32();
            // A shuffle: the rows that were on show fade out from the top over the new ones.
            if let Some(asked) = cue
                && asked.elapsed() < SHUFFLE_CUE_LIFE
                && list_shown
            {
                let old: Vec<PanelItem> = st.get_panel_files().iter().collect();
                if !old.is_empty() {
                    st.set_panel_ghost_offset(old_offset);
                    st.set_panel_ghost(ModelRc::new(VecModel::from(old)));
                    st.set_panel_ghost_gen(st.get_panel_ghost_gen().wrapping_add(1));
                }
            } else if let Some(asked) = cue
                && asked.elapsed() < SHUFFLE_CUE_LIFE
            {
                // Not on show yet: the cue waits for the list.
                self.photo_panel.shuffle_cue = Some(asked);
            }
            crate::view::set_rows(st.get_panel_files(), rows, |m| st.set_panel_files(m));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_library::{ImageEntry, ImageMeta};

    fn row(path: &Path, taken: Option<i64>) -> ImageEntry {
        ImageEntry {
            path: path.to_path_buf(),
            size: 10,
            mtime_ns: 1_000_000_000,
            meta: ImageMeta {
                taken_unix: taken,
                ..ImageMeta::default()
            },
            sort_key: 0,
        }
    }

    #[test]
    fn the_date_taken_comes_from_the_library_and_the_rest_is_left_out() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = canonical(tmp.path());
        let lib = Library::open(&dir.join("library.sqlite3")).unwrap();
        lib.upsert_image_scans(&[
            row(&dir.join("a.jpg"), Some(1_700_000_000)),
            row(&dir.join("b.jpg"), None),
            row(&dir.join("c.jpg"), Some(1_600_000_000)),
        ])
        .unwrap();
        // Asked for by the path as the folder spells it, and one the library never saw.
        let photos = vec![
            dir.join("a.jpg"),
            dir.join("b.jpg"),
            dir.join("c.jpg"),
            dir.join("new.jpg"),
        ];
        let taken = taken_dates(&lib, &photos);
        assert_eq!(taken.len(), 2);
        assert_eq!(taken[&dir.join("a.jpg")], 1_700_000_000);
        assert_eq!(taken[&dir.join("c.jpg")], 1_600_000_000);
        // No photos, no folders: nothing asked.
        assert!(taken_dates(&lib, &[]).is_empty());
    }

    #[test]
    fn a_folder_is_listed_with_its_media_and_the_videos_marked_not_interested() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = canonical(tmp.path());
        for name in ["a.jpg", "b.mp4", "c.mp4", "notes.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        std::fs::create_dir(dir.join("sub")).unwrap();
        let mut files = listing_of(None, &dir).files;
        files.sort();
        assert_eq!(
            files,
            [dir.join("a.jpg"), dir.join("b.mp4"), dir.join("c.mp4")]
        );
        assert!(listing_of(None, &dir).hidden.is_empty());
        // The whole folder, in any order, is the folder's list; a part of it is not.
        let whole = vec![dir.join("c.mp4"), dir.join("a.jpg"), dir.join("b.mp4")];
        assert_eq!(
            panel::source_of(&whole, |d| listing_of(None, d)),
            Source::Folder(dir.clone())
        );
        assert_eq!(
            panel::source_of(&whole[..2], |d| listing_of(None, d)),
            Source::Page
        );
    }
}
