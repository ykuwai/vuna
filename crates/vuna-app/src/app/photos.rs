//! Photos in the browse pages (D-111, D-112): which kinds of media a page shows (its scope), and
//! the one chip choice that every folder page follows. Photos are always listed; the choice only
//! narrows what a page shows.

use super::App;
use crate::folder::MediaKinds;
use crate::home::Page;
use crate::photo::justified;
use crate::windows;

/// The sidebar tree lists every folder that holds a video, a photo or a song, whatever the chip
/// says (a folder of songs opens as a page of song cards).
pub const TREE_KINDS: MediaKinds = MediaKinds::EVERYTHING;

impl App {
    /// The kinds chip the user chose last, for every folder page.
    pub fn media_filter(&self) -> MediaKinds {
        self.prefs.borrow().media_filter()
    }

    /// Settings, "Show file names under photos".
    pub fn photo_names(&self) -> bool {
        self.prefs.borrow().photo_names
    }

    /// Settings, "How photos open".
    pub fn photo_opening(&self) -> crate::viewer::opening::PhotoOpening {
        crate::viewer::opening::PhotoOpening::from_tab_pref(self.prefs.borrow().photo_in_tab)
    }

    /// Settings: true opens a photo in a tab on a plain click, false floats it over the page.
    /// Every window follows (it is a setting of the app).
    pub fn set_photo_in_tab(&mut self, in_tab: bool) {
        crate::prefs::update(&self.prefs, |p| p.photo_in_tab = in_tab);
        windows::each_ui(|ui| ui.set_photo_in_tab(in_tab));
    }

    /// How many times as high as usual the rows of a folder page are (the user's thumbnail
    /// size, one for every folder).
    pub fn thumb_scale(&self) -> f32 {
        justified::scale_of(self.prefs.borrow().thumb_step)
    }

    /// The thumbnails to ask for are as large as the rows need.
    fn thumb_edge(&self) -> u32 {
        crate::photo::thumbs::edge_for(self.thumb_scale())
    }

    /// The thumbnail size as a level of `justified::SCALES`, for the window's control.
    pub fn thumb_level(&self) -> i32 {
        justified::level_of(self.prefs.borrow().thumb_step)
    }

    /// Whether Ctrl+Plus, Ctrl+Minus and Ctrl+0 change the thumbnails instead of the whole
    /// window's size: on a folder page that shows photos.
    pub fn thumb_keys_apply(&self) -> bool {
        self.showing_home
            && matches!(self.page, Page::Folder(_) | Page::Tag(_))
            && self.active_media_kinds().has_images()
    }

    /// The zoom keys and Ctrl with the wheel: the thumbnails where they apply, else the whole
    /// window.
    pub fn zoom_or_thumbs(&mut self, dir: i32) {
        if self.thumb_keys_apply() {
            self.step_thumbs(dir);
        } else {
            self.zoom_step(dir);
        }
    }

    /// One step larger (`dir` > 0) or smaller thumbnails.
    pub fn step_thumbs(&mut self, dir: i32) {
        self.set_thumb_level(self.thumb_level() + dir.signum());
    }

    /// The usual thumbnail size again.
    pub fn reset_thumbs(&mut self) {
        self.set_thumb_level(justified::USUAL_LEVEL);
    }

    /// A level of `justified::SCALES` for the thumbnails of every folder page, in every window.
    pub fn set_thumb_level(&mut self, level: i32) {
        let step = justified::step_of_level(level);
        if self.prefs.borrow().thumb_step == step {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.thumb_step = step);
        windows::each_ui(|ui| ui.set_thumb_level(justified::level_of(step)));
        self.thumb_size_changed(true);
        windows::each_other_app(|app| app.thumb_size_changed(false));
    }

    /// The rows are laid out again at the new size, the page keeps about the same place in it,
    /// and thumbnails that are too small for the new rows are asked for again, larger.
    fn thumb_size_changed(&mut self, keep_place: bool) {
        let height = |app: &App| app.view.photos.borrow().section.total_height();
        let before = height(self);
        self.sync_thumb_scale();
        crate::view::photo_grid::push_layout(self);
        let after = height(self);
        self.request_photo_thumbs();
        // Only the window the user is in: the others are not looked at now.
        if keep_place && before > 0.0 && after > 0.0 && self.showing_home {
            let scroll = self.ui().get_home_scroll();
            self.view.pending_scroll.set(Some(scroll * after / before));
            self.sync();
        }
    }

    /// Takes the thumbnail size from the settings into the grid and the pictures it holds.
    fn sync_thumb_scale(&self) {
        let scale = self.thumb_scale();
        let mut view = self.view.photos.borrow_mut();
        view.section.set_scale(scale);
        let changes = view.set_edge(self.thumb_edge());
        drop(view);
        crate::view::photo_grid::apply(&self.ui(), changes);
    }

    /// The media kinds the page being shown is about. A folder page follows the one remembered
    /// chip, whatever its tab or history entry once held; any other page asks its browse tab
    /// (the Library page in the photos scope).
    pub fn active_media_kinds(&self) -> MediaKinds {
        self.with_home(|home| self.media_kinds_with(home))
    }

    /// `active_media_kinds` for a caller that already holds the page's data. A folder page
    /// shows the kinds its folder holds when that is one kind (the chip only decides in a mixed
    /// folder), once the folder was read.
    pub fn media_kinds_with(&self, home: &crate::home::HomeData) -> MediaKinds {
        match &self.page {
            Page::Folder(_) if home.page == self.page => self
                .media_filter()
                .effective(home.present, home.present_complete),
            Page::Folder(_) => self.media_filter(),
            // What the favorites hold decides what the chip really shows (D-157).
            Page::Favorites | Page::FavoriteVideos | Page::FavoriteScenes | Page::Tag(_)
                if home.page == self.page =>
            {
                self.requested_kinds().effective(home.favorite_kinds, true)
            }
            _ => self.requested_kinds(),
        }
    }

    /// The kinds the folder page holds directly, which decides which chips are offered (none
    /// until it was read).
    pub fn folder_present(&self, home: &crate::home::HomeData) -> MediaKinds {
        match &self.page {
            Page::Folder(_) if home.page == self.page => home.present,
            // The favorites page offers its chips by the same number.
            Page::Favorites | Page::FavoriteVideos | Page::FavoriteScenes | Page::Tag(_)
                if home.page == self.page =>
            {
                home.favorite_kinds
            }
            _ => MediaKinds::NONE,
        }
    }

    /// What the browse tab in front asked for.
    pub(super) fn requested_kinds(&self) -> MediaKinds {
        self.browse
            .get(self.active_browse)
            .map_or(MediaKinds::VIDEO, |t| t.kinds())
    }

    /// The kinds a page starts with when it is opened: a folder shows what the user last chose
    /// (everything at first), every other page the videos.
    pub(super) fn kinds_for_new_page(&self, page: &Page) -> MediaKinds {
        match page {
            Page::Folder(_) => self.media_filter(),
            // A tag page shows all its files, songs too (the All chip).
            Page::Favorites | Page::FavoriteVideos | Page::Tag(_) => MediaKinds::ALL_VISUAL,
            _ => MediaKinds::VIDEO,
        }
    }

    /// The sidebar tree lists the folders that hold media of the scope being shown (D-081,
    /// D-111), so a change of scope lists them again. The old rows stay until the new ones are
    /// in, so the tree does not blink. One search of a folder answers every kind (see
    /// `media_tree`), which makes this cheap.
    pub(super) fn rescope_tree(&self) {
        let kinds = TREE_KINDS;
        if self.tree_kinds.replace(kinds) == kinds {
            return;
        }
        let mut dirs = self.saved_dirs();
        for dir in &self.tree_expanded {
            if !dirs.contains(dir) {
                dirs.push(dir.clone());
            }
        }
        dirs.sort_by_key(|d| d.components().count());
        self.fill_tree(dirs);
    }

    /// Settings and the folder page's names toggle: whether photo cards carry their file names.
    /// Every window follows (it is a setting of the app).
    pub fn set_photo_names(&mut self, on: bool) {
        if self.photo_names() == on {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.photo_names = on);
        windows::each_ui(|ui| ui.set_photo_names(on));
        self.relayout_photos();
        windows::each_other_app(|app| app.relayout_photos());
    }

    /// The chip choice changed in another window: the page is read again for the kinds now shown.
    pub fn media_filter_changed(&mut self) {
        self.stop_preview();
        self.refresh_history();
        self.sync();
    }
}

impl App {
    /// A chip of the folder page: which kinds of media folder pages show. The choice is one for
    /// all folders and is kept, so the next folder opens with it (a folder that has only one kind
    /// does not change it).
    pub fn set_folder_kinds(&mut self, bits: i32) {
        let Some(kinds) = u8::try_from(bits).ok().and_then(MediaKinds::from_bits) else {
            return;
        };
        // The chip lit already, and kept: nothing changes (the page is not read again).
        let lit = self.with_home(|home| self.media_kinds_with(home).chip_number());
        let local = self.page.lists_favorites() || matches!(self.page, Page::Tag(_));
        if lit == kinds.bits() && (local || self.media_filter() == kinds) {
            return;
        }
        // The favorites page keeps its own choice, on its tab (D-157).
        if local {
            if let Some(tab) = self.browse.get_mut(self.active_browse) {
                tab.set_kinds(kinds);
            }
            self.view.pending_scroll.set(Some(0.0));
            self.stop_preview();
            self.refresh_history();
            self.sync();
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.media_filter = kinds.bits());
        if let Some(tab) = self.browse.get_mut(self.active_browse) {
            tab.set_kinds(kinds);
        }
        windows::each_other_app(|app| app.media_filter_changed());
        // Other cards are other content: the page starts from its top.
        self.view.pending_scroll.set(Some(0.0));
        // The cards are about to be other cards: previews are keyed by position.
        self.stop_preview();
        self.refresh_history();
        self.sync();
    }

    /// The thumbnails the window wants now (see `photo::plan_requests`).
    fn photo_requests(&self, visible: std::ops::Range<usize>) -> crate::photo::Plan {
        let page_dir = match &self.page {
            Page::Folder(dir) => Some(dir.clone()),
            _ => None,
        };
        let opted = self.saved_dirs();
        let allowed =
            |p: &std::path::Path| crate::volumes::allowed_on_page(p, &opted, page_dir.as_deref());
        let edge = self.thumb_edge();
        let held = |p: &std::path::Path| self.view.photos.borrow_mut().holds(p, edge);
        let gate = crate::photo::Gate {
            allowed: &allowed,
            removable: &crate::volumes::is_removable_path,
            held: &held,
            edge,
        };
        self.with_home(|home| {
            // A list that is still being read (the subfolders, D-132) is not warmed: it changes
            // under the plan, and what is to be scrolled to is not there yet.
            let warm = if home.flat.is_some_and(|f| f.reading) {
                0
            } else {
                crate::photo::WARM_CAP
            };
            crate::photo::plan_requests_warming(&home.page_videos, visible, &gate, warm)
        })
    }

    /// The folder page's grid is `width` wide and the window's top edge is `above` below its top
    /// edge: the tiles for what is near the window are given to it.
    pub fn place_grid(&self, width: f32, above: f32, height: f32) {
        self.sync_thumb_scale();
        self.view
            .photos
            .borrow_mut()
            .section
            .set_view(width, above, height);
        crate::view::photo_grid::push_layout(self);
    }

    /// Whether the cards of a folder page whose folder holds `present` carry their names under
    /// the picture. One rule for videos and photos: the setting says so, or else the
    /// folder has no photos to be alike (a folder of videos has always shown them). When not,
    /// each card shows its name over its picture while it is pointed at.
    pub fn names_under(&self, present: MediaKinds) -> bool {
        crate::view::photo_grid::names_under(self.photo_names(), present)
    }

    /// The names under the cards were switched: the rows are laid out again.
    fn relayout_photos(&self) {
        let items = self.with_home(|home| {
            let hidden = home.page_videos.iter().filter(|e| e.not_interested).count();
            let shown = home.laid_out() - hidden;
            let names = self.names_under(self.folder_present(home));
            crate::view::photo_grid::layout_items(&home.page_videos, shown, names)
        });
        self.sync_thumb_scale();
        crate::view::photo_grid::set_items(self, &self.ui(), items);
        crate::view::photo_grid::push_layout(self);
    }

    /// The folder page shown as a list reports the rows in view: their photos get pictures just
    /// as the grid's tiles do.
    pub fn list_visible(&self, first: usize, end: usize) {
        self.sync_thumb_scale();
        self.photo_visible(first, end);
    }

    /// The grid reports the cards in view (`first`, and the one after the last).
    pub fn photo_visible(&self, first: usize, end: usize) {
        let range = first..end.max(first);
        {
            let mut view = self.view.photos.borrow_mut();
            if view.range.as_ref() == Some(&range) {
                return;
            }
            view.focus.set(&range);
            view.range = Some(range);
        }
        crate::view::photo_grid::sync_video_pictures(self);
        self.request_photo_thumbs();
    }

    /// Asks for the thumbnails the window wants now, replacing what was asked for before, and
    /// keeps the pictures in view from being the first to be let go. Called when the grid
    /// reports a new window and when the page's cards were rebuilt.
    pub(crate) fn request_photo_thumbs(&self) {
        // The Library page's favorites strip is a row of cards, not the grid: all of it is in view.
        let strip = self.strip_photos();
        // Only a page that shows photos has any (a long list of videos is made of the same grid).
        if !self.active_media_kinds().has_images() && strip.is_none() {
            return;
        }
        let range = match strip {
            Some(cards) => Some(0..cards),
            None => self.view.photos.borrow().range.clone(),
        };
        let Some(range) = range else {
            return;
        };
        let plan = self.photo_requests(range);
        self.view
            .photos
            .borrow_mut()
            .touch(plan.keep.iter().map(|p| p.as_path()));
        self.photo_thumbs.submit(plan.requests);
    }

    /// The Library page's favorites strip holds photos (D-157): how many cards it has.
    pub(crate) fn strip_photos(&self) -> Option<usize> {
        if !matches!(
            self.page,
            Page::Library | Page::Favorites | Page::Search(..)
        ) {
            return None;
        }
        self.with_home(|h| {
            (h.page == self.page
                && h.page_videos
                    .iter()
                    .any(|e| e.kind == crate::photo::EntryKind::Photo))
            .then_some(h.page_videos.len())
        })
    }

    /// The page is not a photo page any more (another folder, or the photos were switched
    /// off): its pictures and requests are let go.
    pub(crate) fn drop_photo_pictures(&self) {
        self.view.photos.borrow_mut().forget();
        self.photo_thumbs.reset();
    }

    /// A scan of `dir` wrote records: the folder page of it reads again, so the order by date
    /// taken and the sizes are the real ones.
    pub fn photo_scan_done(&mut self, dir: &std::path::Path) {
        if matches!(&self.page, Page::Folder(d) if d == dir) && self.showing_home {
            self.refresh_history();
        }
    }
}
