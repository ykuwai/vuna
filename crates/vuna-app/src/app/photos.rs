//! Photos in the browse pages (D-111, D-112): which kinds of media a page shows (its scope), and
//! the one chip choice that every folder page follows. Photos are always listed; the choice only
//! narrows what a page shows.

use super::App;
use crate::folder::MediaKinds;
use crate::home::Page;
use crate::windows;

/// The sidebar tree lists every folder that holds a video or a photo, whatever the chip says.
pub const TREE_KINDS: MediaKinds = MediaKinds::ALL_VISUAL;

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

    /// The media kinds the page being shown is about. A folder page follows the one remembered
    /// chip, whatever its tab or history entry once held; any other page asks its browse tab
    /// (the Library page in the photos scope).
    pub fn active_media_kinds(&self) -> MediaKinds {
        match self.page {
            Page::Folder(_) => self.media_filter(),
            _ => self.requested_kinds(),
        }
    }

    /// What the browse tab in front asked for.
    fn requested_kinds(&self) -> MediaKinds {
        self.browse
            .get(self.active_browse)
            .map_or(MediaKinds::VIDEO, |t| t.kinds())
    }

    /// The kinds a page starts with when it is opened: a folder shows what the user last chose
    /// (everything at first), every other page the videos.
    pub(super) fn kinds_for_new_page(&self, page: &Page) -> MediaKinds {
        match page {
            Page::Folder(_) => self.media_filter(),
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
        if self.active_media_kinds() == kinds {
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
        let held = |p: &std::path::Path| self.view.photos.borrow_mut().holds(p);
        let gate = crate::photo::Gate {
            allowed: &allowed,
            removable: &crate::volumes::is_removable_path,
            held: &held,
        };
        self.with_home(|home| crate::photo::plan_requests(&home.page_videos, visible, &gate))
    }

    /// The folder page's grid is `width` wide and the window's top edge is `above` below its top
    /// edge: the tiles for what is near the window are given to it.
    pub fn place_grid(&self, width: f32, above: f32, height: f32) {
        self.view
            .photos
            .borrow_mut()
            .section
            .set_view(width, above, height);
        crate::view::photo_grid::push_layout(self);
    }

    /// The names under the photos were switched: the rows are laid out again.
    fn relayout_photos(&self) {
        let items = self.with_home(|home| {
            let hidden = home.page_videos.iter().filter(|e| e.not_interested).count();
            let shown = home.page_videos.len() - hidden;
            crate::view::photo_grid::layout_items(&home.page_videos, shown, self.photo_names())
        });
        self.view.photos.borrow_mut().section.set_items(items);
        crate::view::photo_grid::push_layout(self);
    }

    /// The grid reports the cards in view (`first`, and the one after the last).
    pub fn photo_visible(&self, first: usize, end: usize) {
        let range = first..end.max(first);
        {
            let mut view = self.view.photos.borrow_mut();
            if view.range.as_ref() == Some(&range) {
                return;
            }
            view.range = Some(range);
        }
        self.request_photo_thumbs();
    }

    /// Asks for the thumbnails the window wants now, replacing what was asked for before, and
    /// keeps the pictures in view from being the first to be let go. Called when the grid
    /// reports a new window and when the page's cards were rebuilt.
    pub(crate) fn request_photo_thumbs(&self) {
        // Only a page that shows photos has any (a long list of videos is made of the same grid).
        if !self.active_media_kinds().has_images() {
            return;
        }
        let Some(range) = self.view.photos.borrow().range.clone() else {
            return;
        };
        let plan = self.photo_requests(range);
        self.view
            .photos
            .borrow_mut()
            .touch(plan.keep.iter().map(|p| p.as_path()));
        self.photo_thumbs.submit(plan.requests);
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
