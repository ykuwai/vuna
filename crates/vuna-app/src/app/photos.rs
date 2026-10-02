//! Photos in the browse pages (D-111, D-112): the switch "Handle photos", and which kinds of
//! media a page shows (its scope). The scope belongs to the browse tab's page (`BrowseTab::kinds`)
//! and, for a folder, is remembered per folder in the settings. Whether photos may show at all
//! is the switch; with it off every scope is the videos' and nothing about photos appears.

use super::App;
use crate::folder::{MediaKinds, effective_scope};
use crate::home::Page;
use crate::windows;

impl App {
    /// Settings, "Handle photos".
    pub fn photos_enabled(&self) -> bool {
        self.prefs.borrow().photos_enabled
    }

    /// The media kinds the page being shown is about: what the browse tab in front asked for,
    /// within what the switch allows.
    pub fn active_media_kinds(&self) -> MediaKinds {
        effective_scope(self.requested_kinds(), self.photos_enabled())
    }

    /// What the browse tab in front asked for, before the switch is applied.
    fn requested_kinds(&self) -> MediaKinds {
        self.browse
            .get(self.active_browse)
            .map_or(MediaKinds::VIDEO, |t| t.kinds())
    }

    /// The kinds a page starts with when it is opened: a folder shows what the user last chose
    /// for it (videos for a folder never seen), every other page the videos.
    pub(super) fn kinds_for_new_page(&self, page: &Page) -> MediaKinds {
        match page {
            Page::Folder(dir) => self.prefs.borrow().folder_kinds(dir),
            _ => MediaKinds::VIDEO,
        }
    }

    /// The sidebar tree lists the folders that hold media of the scope being shown (D-081,
    /// D-111), so a change of scope lists them again. The old rows stay until the new ones are
    /// in, so the tree does not blink. One search of a folder answers every kind (see
    /// `media_tree`), which makes this cheap.
    pub(super) fn rescope_tree(&self) {
        let kinds = self.active_media_kinds();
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

    /// The switch in Settings and the command palette. Every window follows (it is a setting of
    /// the app), and what was listed with the old answer is read again.
    pub fn set_photos_enabled(&mut self, on: bool) {
        if self.photos_enabled() == on {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.photos_enabled = on);
        crate::folder::set_photos_enabled(on);
        windows::each_ui(|ui| ui.set_photos_enabled(on));
        self.photos_setting_changed();
        windows::each_other_app(|app| app.photos_setting_changed());
    }

    /// The switch changed, here or in another window: listings, the sidebar tree and the
    /// folder pages are made again for the kinds now allowed.
    pub fn photos_setting_changed(&mut self) {
        // Pages that were scoped to photos fall back to videos while the switch is off; the
        // tab keeps what it asked for and takes it up again when the switch comes back.
        self.folder_setting_changed();
    }
}

/// A folder page with more cards than this is made of the grid that builds only the cards in
/// view, whatever the cards are (D-112). Below it the plain grid is kept, so a folder of a few
/// videos is exactly what it was.
const PHOTO_GRID_FROM: usize = 200;

/// `PHOTO_GRID_FROM`, or what `VUNA_PHOTO_GRID_FROM` says (a way to look at the two grids side by
/// side with the same cards).
pub fn photo_grid_from() -> usize {
    std::env::var("VUNA_PHOTO_GRID_FROM")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(PHOTO_GRID_FROM)
}

impl App {
    /// A chip of the folder page, or the Library page's: which kinds of media the page shows.
    /// A folder remembers it (D-111); the Library page only for the tab.
    pub fn set_folder_kinds(&mut self, bits: i32) {
        let Some(kinds) = u8::try_from(bits).ok().and_then(MediaKinds::from_bits) else {
            return;
        };
        if !self.photos_enabled() || self.active_media_kinds() == kinds {
            return;
        }
        if let Page::Folder(dir) = self.page.clone() {
            crate::prefs::update(&self.prefs, |p| p.set_folder_kinds(&dir, kinds));
        }
        if let Some(tab) = self.browse.get_mut(self.active_browse) {
            tab.set_kinds(kinds);
        }
        // The cards are about to be other cards: previews are keyed by position.
        self.stop_preview();
        self.refresh_history();
        self.sync();
    }

    /// The thumbnails the window wants now (see `photo::plan_requests`).
    fn photo_requests(
        &self,
        visible: std::ops::Range<usize>,
    ) -> Vec<crate::photo::thumbs::Request> {
        let page_dir = match &self.page {
            Page::Folder(dir) => Some(dir.clone()),
            _ => None,
        };
        let opted = self.saved_dirs();
        let allowed =
            |p: &std::path::Path| crate::volumes::allowed_on_page(p, &opted, page_dir.as_deref());
        let gate = crate::photo::Gate {
            allowed: &allowed,
            removable: &crate::volumes::is_removable_path,
        };
        self.with_home(|home| crate::photo::plan_requests(&home.page_videos, visible, &gate))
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
        let requests = self.photo_requests(range);
        {
            let mut view = self.view.photos.borrow_mut();
            let shown = requests.iter().filter(|r| r.show);
            view.touch(shown.map(|r| r.path.as_path()));
        }
        self.photo_thumbs.submit(requests);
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
