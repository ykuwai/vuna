//! The photo viewer's list of the folder's photos (the folder button of the bar): the rows of the
//! list in the viewer's own order, the thumbnails of the rows in sight, and the clicks on it.
//! Which rows to build and in what order to ask for thumbnails is `viewer::panel` (pure).
//!
//! The list is the viewer's session (`list` and `index`): one list for the overlay and for a
//! photo tab alike, which is the page's order for a photo opened from a page. The window builds
//! only the rows in sight and a few around them, so a folder of thousands costs the same as one
//! of a few. The thumbnails are small ones of their own (a row shows 72 pixels), made by a
//! `PhotoThumbs` of the panel's own so that the folder page under an overlay keeps its queue, and
//! kept in a bounded LRU.

use super::*;
use crate::folder::file_name;
use crate::photo::thumbs::{Delivery, Lru, PhotoThumbs, Request};
use crate::viewer::panel::{self, UpDown};
use crate::{PhotoInfoState, PhotoRow, PhotoState};
use slint::Model;
use std::collections::HashMap;
use std::ops::Range;
use std::time::SystemTime;

/// The long side of a row's thumbnail: a row shows 72 by 48 logical pixels, twice that on a
/// high resolution screen.
const EDGE: u32 = 192;
/// Pictures the list keeps (each is about 192 by 128 by 4 bytes).
const KEEP: usize = 400;

/// What the list holds and what it last told the window.
pub(super) struct PanelState {
    thumbs: PhotoThumbs,
    images: Lru<Held>,
    /// What the files looked like when their thumbnails were asked for (size, mtime).
    stamps: HashMap<PathBuf, Option<(u64, SystemTime)>>,
    /// The rows in sight, as the list last reported them.
    seen: Range<usize>,
    /// What the thumbnails were last asked for: the list (held, so that an address freed and used
    /// again cannot pass for it), and the rows built.
    asked: Option<(Arc<Vec<PathBuf>>, Range<usize>)>,
    /// What the window's rows are made of now: the place in the list and whether a picture is
    /// there.
    shown: Vec<(usize, bool)>,
    /// The list and the place in it that the window was last told to scroll to.
    at: Option<(Arc<Vec<PathBuf>>, usize)>,
    reveal: i32,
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
            seen: 0..0,
            asked: None,
            shown: Vec::new(),
            at: None,
            reveal: 0,
        }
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

    /// The list is closed (or its photo is gone): what was asked for is forgotten.
    fn close(&mut self) {
        if self.asked.is_some() || self.at.is_some() || !self.shown.is_empty() {
            self.thumbs.reset();
            self.images = Lru::new(KEEP);
            self.stamps.clear();
            self.asked = None;
            self.at = None;
            self.shown.clear();
        }
    }

    fn stamp_of(&mut self, path: &Path) -> Option<(u64, SystemTime)> {
        *self.stamps.entry(path.to_path_buf()).or_insert_with(|| {
            let meta = std::fs::metadata(path).ok()?;
            Some((meta.len(), meta.modified().ok()?))
        })
    }
}

impl App {
    /// The photos the viewer in front goes through, and the place of the one on screen.
    fn viewer_list(&self) -> Option<(Arc<Vec<PathBuf>>, usize)> {
        if let Some(o) = self.live_overlay() {
            return Some((o.session.list.clone(), o.session.index));
        }
        let s = self.tabs.get(self.active)?.photo.as_ref()?;
        Some((s.list.clone(), s.index))
    }

    /// The folder button: the list opens or closes, in the overlay and in the photo tab alike.
    pub fn photo_toggle_panel(&mut self) {
        let ui = self.ui();
        let st = ui.global::<PhotoState>();
        st.set_panel_open(!st.get_panel_open());
        if st.get_panel_open() {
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

    /// The list reports the rows in sight (the first, and the one after the last).
    pub fn photo_panel_moved(&mut self, first: i32, end: i32) {
        let count = self.viewer_list().map_or(0, |(l, _)| l.len());
        let seen = panel::visible_rows(first, end, count);
        if self.photo_panel.seen != seen {
            self.photo_panel.seen = seen;
            self.photo_sync();
        }
    }

    /// A click on a row of the list: that photo.
    pub fn photo_panel_pick(&mut self, index: usize) {
        let now = Instant::now();
        let moved = self
            .with_photo(|s, _| {
                let was = s.index;
                s.go(index, now);
                s.index != was
            })
            .unwrap_or(false);
        self.photo_moved(moved);
    }

    /// Up and Down: the previous or the next photo while the list is open and there is no zoomed
    /// picture to move around (see `panel::up_down`). Returns whether it took the key.
    pub(super) fn photo_panel_arrow(&mut self, down: bool) -> bool {
        let ui = self.ui();
        let st = ui.global::<PhotoState>();
        if panel::up_down(st.get_panel_open(), st.get_can_pan()) != UpDown::Step {
            return false;
        }
        self.photo_step(if down { 1 } else { -1 });
        true
    }

    /// In `photo_sync`: takes the pictures that were made, asks for the ones the rows in sight
    /// lack and writes the rows into the window.
    pub(super) fn sync_photo_panel(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let st = ui.global::<PhotoState>();
        if !st.get_panel_open() {
            self.photo_panel.close();
            return;
        }
        let Some((list, index)) = self.viewer_list() else {
            return;
        };
        let count = list.len();
        let page_dir = list
            .get(index)
            .and_then(|p| p.parent())
            .map(Path::to_path_buf);
        let opted = self.saved_dirs();
        let panel = &mut self.photo_panel;

        let mut changed = false;
        for d in panel.thumbs.take() {
            changed |= panel.take(d);
        }

        let same_list = panel
            .at
            .as_ref()
            .is_some_and(|(l, _)| Arc::ptr_eq(l, &list));
        if !same_list {
            // Another list: nothing of the rows or the requests belongs to it.
            panel.asked = None;
            panel.shown.clear();
        }
        if !same_list || panel.at.as_ref().map(|(_, i)| *i) != Some(index) {
            panel.at = Some((list.clone(), index));
            panel.reveal = panel.reveal.wrapping_add(1);
            st.set_panel_reveal(panel.reveal);
            let folder = page_dir
                .as_deref()
                .map(file_name)
                .filter(|n| !n.is_empty())
                .or_else(|| page_dir.as_ref().map(|d| d.display().to_string()))
                .unwrap_or_default();
            st.set_panel_folder(folder.into());
        }
        st.set_panel_count(count as i32);
        st.set_panel_current(index as i32);

        let visible = panel.seen.start.min(count)..panel.seen.end.min(count);
        let built = panel::built_rows(&visible, count);

        // Thumbnails of the built rows that have no real picture yet, the ones in sight first.
        let asked = panel
            .asked
            .as_ref()
            .is_some_and(|(l, b)| Arc::ptr_eq(l, &list) && *b == built);
        if !asked {
            panel.asked = Some((list.clone(), built.clone()));
            let mut requests = Vec::new();
            for row in panel::fetch_order(&visible, &built) {
                let path = &list[row];
                // A video is a plain tile: nothing is decoded for it.
                if crate::viewer::is_video(path)
                    || panel.images.get(path).is_some_and(|h| !h.placeholder)
                {
                    continue;
                }
                if !crate::volumes::allowed_on_page(path, &opted, page_dir.as_deref()) {
                    continue;
                }
                let Some((size, mtime)) = panel.stamp_of(path) else {
                    continue;
                };
                requests.push(Request {
                    path: path.clone(),
                    size,
                    mtime,
                    edge: EDGE,
                    show: true,
                });
            }
            panel.thumbs.submit(requests);
        }

        // The rows themselves: only what differs from what the window holds is written.
        let want: Vec<(usize, bool)> = built
            .clone()
            .map(|row| {
                let held = panel.images.get(&list[row]).is_some();
                (row, held)
            })
            .collect();
        if want != panel.shown || changed {
            let rows: Vec<PhotoRow> = want
                .iter()
                .map(|&(row, held)| {
                    let path = &list[row];
                    let image = held
                        .then(|| panel.images.get(path).map(|h| h.image.clone()))
                        .flatten();
                    PhotoRow {
                        index: row as i32,
                        title: file_name(path).into(),
                        has_thumb: image.is_some(),
                        thumb: image.unwrap_or_default(),
                        video: crate::viewer::is_video(path),
                    }
                })
                .collect();
            let model = st.get_panel_rows();
            match model.as_any().downcast_ref::<slint::VecModel<PhotoRow>>() {
                Some(vec) => {
                    for (i, row) in rows.into_iter().enumerate() {
                        if i < vec.row_count() {
                            vec.set_row_data(i, row);
                        } else {
                            vec.push(row);
                        }
                    }
                    while vec.row_count() > want.len() {
                        vec.remove(vec.row_count() - 1);
                    }
                }
                None => st.set_panel_rows(slint::ModelRc::new(slint::VecModel::from(rows))),
            }
            panel.shown = want;
        }
    }
}
