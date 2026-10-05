//! The photo viewer's list of the folder's photos (the folder button of the bar): the rows or
//! tiles of the list in the viewer's own order, the thumbnails of the ones in sight, the header's
//! choices (order, shuffle, names or tiles, tile size) and the clicks on it. Which to build, in
//! what order to ask for thumbnails, how the tiles are laid out and how the photos are ordered is
//! `viewer::panel` (pure).
//!
//! The list is the viewer's session (`list` and `index`): one list for the overlay and for a
//! photo tab alike, which is the page's order for a photo opened from a page until the panel
//! orders it otherwise. The order the panel was last given is remembered for every folder
//! (`Prefs::photo_panel`) and put on the viewer in front while the panel is open (on opening it
//! and on every change), so the arrow keys follow what the list shows. Closing the panel leaves
//! the order as it is, and a viewer opened later keeps the page's order until the panel is
//! opened on it. It never touches the page behind. The window
//! builds only the rows in sight and a few around them, so a folder of thousands costs the same
//! as one of a few. The thumbnails are small ones of their own, made by a `PhotoThumbs` of the
//! panel's own so that the folder page under an overlay keeps its queue, and kept in a bounded
//! LRU.

use super::*;
use crate::folder::{canonical, file_name};
use crate::photo::thumbs::{Delivery, Lru, PhotoThumbs, Request};
use crate::shuffle::{Rng, Shuffles};
use crate::viewer::panel::{self, Grid, PanelOrder, SortBy, UpDown};
use crate::{PhotoInfoState, PhotoRow, PhotoState};
use slint::Model;
use std::collections::HashMap;
use std::ops::Range;
use std::time::SystemTime;
use vuna_library::Library;

/// The long side of a thumbnail in the list (a row shows 72 by 48 logical pixels, twice that on
/// a high resolution screen), and in tiles (up to 160 square; 256 keeps a tile sharp on a
/// normal screen without the memory of the sharpest).
const EDGE_LIST: u32 = 192;
const EDGE_TILES: u32 = 256;
/// Pictures the list keeps (about 150 KB each at the largest).
const KEEP: usize = 400;
/// The width of the list before the window has said how wide it is.
const WIDTH_UNKNOWN: f32 = 296.0;

/// What the list holds and what it last told the window.
pub(super) struct PanelState {
    thumbs: PhotoThumbs,
    images: Lru<Held>,
    /// What the files looked like when their thumbnails were asked for (size, mtime).
    stamps: HashMap<PathBuf, Option<(u64, SystemTime)>>,
    /// The rows in sight as the window last reported them (the first, and the one after the
    /// last), and the photos they hold in the grid there is.
    rows: (i32, i32),
    seen: Range<usize>,
    /// How the photos are laid out, for the width the list has.
    grid: Grid,
    width: f32,
    tiles: bool,
    /// What the thumbnails were last asked for: the list (held, so that an address freed and used
    /// again cannot pass for it), and the rows built.
    asked: Option<(Arc<Vec<PathBuf>>, Range<usize>)>,
    /// What the window's rows are made of now: the place in the list and whether a picture is
    /// there.
    shown: Vec<(usize, bool)>,
    /// The list and the place in it that the window was last told to scroll to.
    at: Option<(Arc<Vec<PathBuf>>, usize)>,
    reveal: i32,
    /// The next bump of `reveal` puts the photo on screen in the middle even if it is in sight
    /// (the layout changed under it); `forced` is the bump that was made so.
    force: bool,
    forced: i32,
    /// The random orders of the panel, apart from the pages' (a shuffle here leaves them be).
    shuffles: Shuffles,
    rng: Rng,
}

struct Held {
    image: slint::Image,
    placeholder: bool,
}

impl PanelState {
    pub(super) fn new(ring: impl Fn() + Send + Sync + 'static) -> Self {
        let seed = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0x9E37_79B9, |d| d.as_nanos() as u64);
        PanelState {
            thumbs: PhotoThumbs::new(ring),
            images: Lru::new(KEEP),
            stamps: HashMap::new(),
            rows: (0, 0),
            seen: 0..0,
            grid: Grid::list(),
            width: WIDTH_UNKNOWN,
            tiles: false,
            asked: None,
            shown: Vec::new(),
            at: None,
            reveal: 0,
            force: false,
            forced: -1,
            shuffles: Shuffles::default(),
            rng: Rng::new(seed),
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

    /// The list is closed (or its photo is gone, or its pictures are of another size): what was
    /// asked for is forgotten.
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

    /// The grid for the width the list has and the choice of tiles or names. Returns whether the
    /// number of photos to a row (or the tiles and names) changed, so the places of all of them
    /// are others.
    fn relayout(&mut self, tiles: bool, tile: u32) -> bool {
        let grid = if tiles {
            Grid::tiles(self.width, tile as f32)
        } else {
            Grid::list()
        };
        let restructured = grid.cols != self.grid.cols || tiles != self.tiles;
        self.grid = grid;
        self.tiles = tiles;
        self.seen = grid.visible(self.rows.0, self.rows.1, usize::MAX);
        restructured
    }
}

/// Unix milliseconds of `time` (negative before 1970).
fn unix_millis(time: SystemTime) -> i64 {
    match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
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
            // The folder button asks for the list of the items, not a video's chapters.
            ui.global::<crate::OverlayVideo>().set_panel_tab(0);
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
        let panel = &mut self.photo_panel;
        panel.rows = (first, end);
        let seen = panel.grid.visible(first, end, count);
        if panel.seen != seen {
            panel.seen = seen;
            self.photo_sync();
        }
    }

    /// A click on a row of the list: that photo.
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

    // ---- the header's choices ----

    /// The order menu: a criterion (0: as on the page).
    pub fn photo_panel_set_sort(&mut self, code: i32) {
        let by = SortBy::from_code(code);
        crate::prefs::update(&self.prefs, |p| p.photo_panel.pick_by(by));
        self.photo_panel_changed();
    }

    /// The arrow beside the order: the other way round.
    pub fn photo_panel_flip(&mut self) {
        crate::prefs::update(&self.prefs, |p| {
            if p.photo_panel.by.is_some() {
                p.photo_panel.descending = !p.photo_panel.descending;
            }
        });
        self.photo_panel_changed();
    }

    /// The shuffle toggle. Turning it on makes a new random order.
    pub fn photo_panel_toggle_shuffle(&mut self) {
        let on = !self.prefs.borrow().photo_panel.shuffle;
        if on
            && let Some((list, _)) = self.viewer_list()
            && let Some(dir) = list.first().and_then(|p| p.parent())
        {
            self.photo_panel.shuffles.forget(dir);
        }
        crate::prefs::update(&self.prefs, |p| p.photo_panel.shuffle = on);
        self.photo_panel_changed();
    }

    /// The names toggle: tiles without names (`true`) or the list with them.
    pub fn photo_panel_set_tiles(&mut self, tiles: bool) {
        crate::prefs::update(&self.prefs, |p| p.photo_panel.tiles = tiles);
        // The thumbnails of the other mode are another size.
        self.photo_panel.close();
        self.photo_panel_changed();
    }

    pub fn photo_panel_set_tile_level(&mut self, level: i32) {
        let tile = panel::tile_of_level(level);
        crate::prefs::update(&self.prefs, |p| p.photo_panel.tile = tile);
        self.photo_panel_changed();
    }

    /// The list says how wide it is (every time that changes, as the panel is dragged).
    pub fn photo_panel_sized(&mut self, width: f32) {
        if width > 0.0 && (width - self.photo_panel.width).abs() > 0.01 {
            self.photo_panel.width = width;
            self.photo_panel_changed();
        }
    }

    /// The drag of the panel's edge ended (0: back to the default width).
    pub fn photo_panel_resized(&mut self, width: f32) {
        let kept = panel::kept_width(width);
        crate::prefs::update(&self.prefs, |p| p.photo_panel.width = kept);
    }

    /// Where the list should scroll to bring the photo on screen into view, or -1 when it is in
    /// sight and the layout did not change.
    pub fn photo_panel_reveal_target(&mut self, scrolled: f32, view: f32) -> f32 {
        let Some((list, index)) = self.viewer_list() else {
            return -1.0;
        };
        if view <= 0.0 {
            return -1.0;
        }
        let panel = &self.photo_panel;
        let scrolled = if panel.forced == panel.reveal {
            f32::INFINITY
        } else {
            scrolled
        };
        panel
            .grid
            .reveal(index, list.len(), scrolled, view)
            .unwrap_or(-1.0)
    }

    /// What the header shows follows the choices kept, and the viewer in front follows them.
    fn photo_panel_changed(&mut self) {
        self.poke();
        self.photo_sync();
    }

    /// What the window knows of the choices: the order, shuffle, names or tiles, the size.
    fn publish_panel_choices(&self, st: &PhotoState<'_>) {
        let pp = self.prefs.borrow().photo_panel;
        st.set_panel_sort_by(SortBy::code(pp.by));
        st.set_panel_descending(pp.descending);
        st.set_panel_shuffle(pp.shuffle);
        st.set_panel_tiles(pp.tiles);
        st.set_panel_tile_level(panel::tile_level(pp.tile));
        st.set_panel_tile_levels(panel::TILE_LEVELS);
    }

    /// The width the panel was dragged to, from the settings (at a window's start).
    pub fn photo_panel_publish_width(&self) {
        let ui = self.ui();
        let width = self.prefs.borrow().photo_panel.width;
        ui.global::<PhotoState>().set_panel_size(width as f32);
    }

    // ---- the order of the photos ----

    /// Puts the viewer in front in the order the panel was given, if it is not in it already.
    /// The photo on screen stays the photo on screen.
    fn photo_panel_apply_order(&mut self) {
        let want = self.prefs.borrow().photo_panel.order();
        let Some((list, applied, page)) = self.front_session().map(|s| {
            (
                s.list.clone(),
                s.panel_order,
                s.page_order().map(<[PathBuf]>::to_vec),
            )
        }) else {
            return;
        };
        if applied == want {
            return;
        }
        let new = match want {
            PanelOrder::Page => match page {
                // What the page had first, then what it never had.
                Some(page) => crate::folder::apply_custom(list.to_vec(), &page),
                None => list.to_vec(),
            },
            PanelOrder::Sorted(by, descending) => self.sorted_photos(&list, by, descending),
            PanelOrder::Shuffle => self.shuffled_photos(&list),
        };
        let Some(()) = self.with_photo(|s, _| s.reorder(new, want)) else {
            return;
        };
        self.slideshow_list_reordered();
        self.photo_panel.at = None;
        self.poke();
    }

    fn sorted_photos(&self, list: &[PathBuf], by: SortBy, descending: bool) -> Vec<PathBuf> {
        let modified = |p: &Path| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .map(unix_millis)
        };
        match by {
            SortBy::Name => panel::sort_photos(list, by, descending, |_| None),
            SortBy::Date => panel::sort_photos(list, by, descending, modified),
            SortBy::Size => panel::sort_photos(list, by, descending, |p| {
                std::fs::metadata(p).ok().map(|m| m.len() as i64)
            }),
            // The date in the file where it has one, else the file's time, like the page.
            SortBy::Taken => {
                let taken = self
                    .library
                    .as_deref()
                    .map(|lib| taken_dates(lib, list))
                    .unwrap_or_default();
                panel::sort_photos(list, by, descending, |p| {
                    taken
                        .get(p)
                        .map(|t| t.saturating_mul(1000))
                        .or_else(|| modified(p))
                })
            }
        }
    }

    fn shuffled_photos(&mut self, list: &[PathBuf]) -> Vec<PathBuf> {
        let dir = list
            .first()
            .and_then(|p| p.parent())
            .unwrap_or_else(|| Path::new(""));
        let panel = &mut self.photo_panel;
        panel
            .shuffles
            .arrange(dir, list, &mut panel.rng)
            .into_iter()
            .map(|i| list[i].clone())
            .collect()
    }

    /// In `photo_sync`: puts the viewer in the panel's order, takes the pictures that were made,
    /// asks for the ones the rows in sight lack and writes the rows into the window.
    pub(super) fn sync_photo_panel(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let st = ui.global::<PhotoState>();
        if !st.get_panel_open() {
            self.photo_panel.close();
            return;
        }
        self.photo_panel_apply_order();
        let Some((list, index)) = self.viewer_list() else {
            return;
        };
        self.publish_panel_choices(&st);
        let choices = self.prefs.borrow().photo_panel;
        let count = list.len();
        let page_dir = list
            .get(index)
            .and_then(|p| p.parent())
            .map(Path::to_path_buf);
        let opted = self.saved_dirs();
        let panel = &mut self.photo_panel;

        // Tiles or names, and how many tiles fit in a row, for the width the list has.
        if panel.relayout(choices.tiles, choices.tile_size()) {
            panel.at = None;
            panel.force = true;
        }
        let grid = panel.grid;
        if st.get_panel_cols() != grid.cols as i32 {
            st.set_panel_cols(grid.cols as i32);
        }
        st.set_panel_cell(grid.cell);
        st.set_panel_pitch(grid.pitch());
        let edge = if choices.tiles { EDGE_TILES } else { EDGE_LIST };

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
            if std::mem::take(&mut panel.force) {
                panel.forced = panel.reveal;
            }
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
        let built = panel::built_rows(&visible, count, grid.overscan());

        // Thumbnails of the built rows that have no real picture yet, the ones in sight first.
        let asked = panel
            .asked
            .as_ref()
            .is_some_and(|(l, b)| Arc::ptr_eq(l, &list) && *b == built);
        if !asked {
            panel.asked = Some((list.clone(), built.clone()));
            let mut requests = Vec::new();
            for row in panel::fetch_order(&visible, &built, grid.overscan()) {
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
                    edge,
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
    fn the_time_of_a_file_is_in_milliseconds_either_side_of_1970() {
        let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(1_234_567);
        assert_eq!(unix_millis(t), 1_234_567);
        let before = SystemTime::UNIX_EPOCH - std::time::Duration::from_millis(1_500);
        assert_eq!(unix_millis(before), -1_500);
    }
}
