//! A folder page that includes its subfolders (D-132): the choice, and the reading of the tree
//! into the page while the page is up.

use super::App;
use crate::folder::flat::{self, Limits};
use crate::folder::flat_page::FlatPage;
use crate::folder::{MediaKinds, canonical};
use crate::home::{FlatState, FolderSort, HomeData, NotInterested, Page};
use crate::photo::scan::PhotoFile;
use crate::sync::MutexExt;
use crate::windows;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_library::Library;

/// How often the page is given what the walk found so far, at least; it grows with the list,
/// because every update rebuilds the cards of the whole list.
const PUBLISH_EVERY: Duration = Duration::from_millis(250);
/// The longest wait between two updates.
const PUBLISH_MAX: Duration = Duration::from_millis(1500);
/// How long a page that keeps its old listing waits for the walk to end before it shows what
/// has been found so far (a tree that takes longer is read into the page as it comes).
const KEEP_LIST_FOR: Duration = Duration::from_millis(1500);
/// What the walk is given.
pub(super) struct Stream<'a> {
    pub lib: &'a Arc<Library>,
    pub slot: &'a Arc<Mutex<HomeData>>,
    pub ui: &'a slint::Weak<crate::AppWindow>,
    pub dir: &'a Path,
    /// The kinds chip, as it is stored (`shown_in` decides what is shown).
    pub chip: MediaKinds,
    pub sort: FolderSort,
    /// The page already shows a listing of this tree (it was kept, see `keep_flat_list`): what
    /// the walk finds first is not put in until it is whole or [`KEEP_LIST_FOR`] is up.
    pub keeps_list: bool,
}

/// The time to wait before the next update when `found` files are listed.
fn publish_interval(found: usize) -> Duration {
    (PUBLISH_EVERY + Duration::from_millis((found / 80) as u64)).min(PUBLISH_MAX)
}

/// Reads the tree below `s.dir` and gives the page its files as they are found, in the order the
/// page asks for. `latest` says whether this refresh is still the newest: a newer one (the
/// toggle was switched off, another folder was opened) ends the walk at the next folder.
/// Returns the photos that the library has no record of and the folder as the library spells
/// it, or `None` when another refresh took over.
pub(super) fn stream(
    s: &Stream<'_>,
    latest: &dyn Fn() -> bool,
) -> Option<(Vec<PhotoFile>, PathBuf)> {
    let hidden = NotInterested::load(s.lib);
    let mut page = FlatPage::new(s.lib, &hidden, s.dir);
    let limits = Limits::for_root(s.dir);
    let started = Instant::now();
    let mut last = started - PUBLISH_MAX;
    let gone = std::cell::Cell::new(false);
    let deep = std::cell::Cell::new(false);
    let publish = |page: &mut FlatPage<'_>, reading: bool, capped: bool, dirs: usize| -> bool {
        let snap = page.snapshot(s.chip, s.sort);
        let mut home = s.slot.locked();
        if !latest() {
            return false;
        }
        home.page_videos = snap.entries;
        home.present = snap.present;
        home.flat = Some(FlatState {
            reading,
            found: page.len(),
            capped,
            limit: limits.max_items,
            subfolders: if deep.get() {
                Some(true)
            } else {
                (!reading).then_some(dirs > 1)
            },
        });
        home.version += 1;
        drop(home);
        super::notify::tick(s.ui);
        true
    };
    // Songs too: a folder page lists them beside the videos and photos (D-083).
    let outcome = flat::walk(
        s.dir,
        MediaKinds::ALL_VISUAL.union(MediaKinds::AUDIO),
        &limits,
        || latest() && !gone.get(),
        |found| {
            deep.set(deep.get() || !found.rel.is_empty());
            page.add_dir(found);
            let holding = s.keeps_list && started.elapsed() < KEEP_LIST_FOR;
            if !holding && last.elapsed() >= publish_interval(page.len()) {
                last = Instant::now();
                if !publish(&mut page, true, false, 0) {
                    gone.set(true);
                }
            }
        },
    );
    if gone.get() || outcome.cancelled || !latest() {
        tracing::debug!(
            files = outcome.items,
            dirs = outcome.dirs,
            "reading the subfolders of {} ended early: the page moved on",
            s.dir.display()
        );
        return None;
    }
    if !publish(&mut page, false, outcome.capped, outcome.dirs) {
        return None;
    }
    tracing::debug!(
        files = outcome.items,
        dirs = outcome.dirs,
        capped = outcome.capped,
        "subfolders read for {}",
        s.dir.display()
    );
    let todo = page.take_todo();
    Some((todo, page.real_root().to_path_buf()))
}

impl App {
    /// Whether the folder page of `dir` lists everything below it too (remembered per folder).
    pub fn include_subfolders(&self, dir: &Path) -> bool {
        self.prefs.borrow().include_subfolders(dir)
    }

    /// The page being shown is a folder page that includes its subfolders.
    pub fn on_flat_page(&self) -> bool {
        matches!(&self.page, Page::Folder(dir) if self.include_subfolders(dir))
    }

    /// The listing shown is the flat one (its data is in, and says so).
    pub(crate) fn flat_listing(&self) -> bool {
        self.with_home(|h| h.page == self.page && h.flat.is_some())
    }

    /// The toggle of the folder page: the choice is remembered for this folder, and the page
    /// reads again (the walk of a tree that was being read ends when the next refresh starts).
    pub fn set_include_subfolders(&mut self, on: bool) {
        let Page::Folder(dir) = self.page.clone() else {
            return;
        };
        if self.include_subfolders(&dir) == on {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.set_include_subfolders(&dir, on));
        // Other cards are other content: the page starts from its top, and previews (keyed by
        // position) are over.
        self.stop_preview();
        self.view.pending_scroll.set(Some(0.0));
        self.refresh_history();
        self.sync();
        windows::each_other_app(|app| app.flat_choice_changed(&dir));
    }

    /// Another window changed the choice for `dir`: a window showing it reads it again.
    pub fn flat_choice_changed(&mut self, dir: &Path) {
        if matches!(&self.page, Page::Folder(d) if canonical(d) == canonical(dir)) {
            self.stop_preview();
            self.refresh_history();
            self.sync();
        }
    }
}
