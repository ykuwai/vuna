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
