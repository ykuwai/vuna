//! Home and browse pages: history, the folder tree, breadcrumbs, saved folders and the dialogs that pick files and folders.

use super::*;
use crate::folder::media_tree;

/// How long one round of listing the sidebar tree may search for media (D-081).
const TREE_SCAN_TIME: Duration = Duration::from_secs(5);

/// How long a folder page may take before what is known of it without looking into its subfolders
/// is shown (see [`crate::home::HomeData::load_quick`]). A page that is ready sooner comes up at
/// once in its final form.
const QUICK_AFTER: Duration = Duration::from_millis(350);

/// How far the reading of a window's page is. A change in the folder does not start the reading
/// over while it is under way: a folder that keeps changing (a cloud folder being synchronised)
/// would never be shown.
#[derive(Default)]
pub(crate) struct PageReading {
    /// The newest refresh (`App::home_gen`) whose page was read to its end.
    done: AtomicU64,
    /// How long that took, in milliseconds.
    took_ms: AtomicU64,
}

impl PageReading {
    fn finished(&self, generation: u64, took: Duration) {
        self.took_ms
            .store(took.as_millis() as u64, Ordering::Relaxed);
        self.done.fetch_max(generation, Ordering::AcqRel);
    }

    /// The refresh `generation` is still reading.
    pub(super) fn under_way(&self, generation: u64) -> bool {
        self.done.load(Ordering::Acquire) < generation
    }

    pub(super) fn took(&self) -> Duration {
        Duration::from_millis(self.took_ms.load(Ordering::Relaxed))
    }
}

/// Shows a folder page as [`crate::home::HomeData::load_quick`] gives it when the page itself is
/// not there after [`QUICK_AFTER`]. `delivered` is set, under the lock of `slot`, once it is.
#[allow(clippy::too_many_arguments)]
fn show_quick(
    lib: std::sync::Arc<Library>,
    slot: std::sync::Arc<std::sync::Mutex<crate::home::HomeData>>,
    ui: slint::Weak<crate::AppWindow>,
    page: crate::home::Page,
    how: (
        crate::home::FolderSort,
        bool,
        crate::folder::MediaKinds,
        bool,
    ),
    delivered: std::sync::Arc<std::sync::atomic::AtomicBool>,
    latest: impl Fn() -> bool + Send + 'static,
) {
    let (sort, tidy, kinds, list) = how;
    crate::spawn::named("vuna-home-quick", move || {
        std::thread::sleep(QUICK_AFTER);
        let wanted = || latest() && !delivered.load(Ordering::Acquire);
        // A page that is up already keeps what it shows until all of it was read again.
        let up = |home: &crate::home::HomeData| home.page == page && !home.stopped;
        if !wanted() || up(&slot.locked()) {
            return;
        }
        let mut quick = crate::home::HomeData::load_quick(&lib, &page, sort, tidy, kinds);
        if list {
            quick.fill_disk_facts(&wanted);
        }
        let mut home = slot.locked();
        if !wanted() || up(&home) {
            return;
        }
        carry_home_lists(&mut quick, &home);
        quick.version = home.version + 1;
        *home = quick;
        drop(home);
        notify::tick(&ui);
    });
}

impl App {
    /// Rebuilds the Home pages' data on a worker thread, then fills in thumbnails one by one.
    pub fn refresh_history(&self) {
        self.rescope_tree();
        let Some(lib) = self.library.clone() else {
            return;
        };
        let slot = self.home.clone();
        let ui = self.ui.clone();
        let page = self.page.clone();
        // The cards of a device's own folder page may be read; nothing else on a removable
        // volume unless its folder is saved (D-084).
        let page_dir = match &page {
            crate::home::Page::Folder(dir) => Some(dir.clone()),
            _ => None,
        };
        let sort = self.folder_sort();
        let tree = self.tree_children.clone();
        let (focus, rows) = {
            let photos = self.view.photos.borrow();
            (photos.focus.clone(), photos.rows())
        };
        // The chip's choice; the load decides what the folder really shows (`MediaKinds::shown_in`).
        let kinds = match &page {
            crate::home::Page::Folder(_) => self.media_filter(),
            _ => self.active_media_kinds(),
        };
        let tidy = self.tidy_folders();
        let scan_dir = self.photo_scan_dir.clone();
        let mix_dismissed = self.prefs.borrow().mix_dismissed.clone();
        let shuffle_key = self.list_shuffle_key();
        let mix_order = self.mix_rotation.order(&page);
        let mix_shown = self.mix_rotation.shown();
        // A folder page that includes its subfolders reads the whole tree (D-132).
        let flat = matches!(&page, crate::home::Page::Folder(dir) if self.include_subfolders(dir));
        let scan_flat = self.photo_scan_flat.clone();
        scan_flat.store(flat, Ordering::Release);
        let chip = kinds;
        // Only a folder page has a scan to keep going (and only one that shows photos lists
        // any photo the library does not know).
        *scan_dir.locked() = match &page {
            crate::home::Page::Folder(dir) => Some(dir.clone()),
            _ => None,
        };
        // Only the newest refresh may write: an older one finishing late would bring back what
        // was just removed.
        let generation = self.home_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let current = self.home_gen.clone();
        let latest = move || current.load(Ordering::Acquire) == generation;
        let list = self.list_view_showing();
        let reading = self.page_reading.clone();
        let delivered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        // Something to show for a folder that takes long to read, unless its page is up already.
        if matches!(page, crate::home::Page::Folder(_)) && !flat && slot.locked().page != page {
            show_quick(
                lib.clone(),
                slot.clone(),
                ui.clone(),
                page.clone(),
                (sort, tidy, kinds, list),
                delivered.clone(),
                latest.clone(),
            );
        }
        crate::spawn::named("vuna-home-load", move || {
            let loading = Instant::now();
            // The head of a huge folder first, so the top of the page is not waited for the rest.
            // (Not when the page already holds the whole of this folder: shrinking it to its head
            // for a moment would throw away where the user has scrolled to.)
            let holds_all = {
                let held = slot.locked();
                held.page == page
                    && held.chip == kinds
                    && held.partial.is_none()
                    && held.page_videos.len() > crate::home::HEAD_ITEMS
            };
            // What the page on screen already knows of its videos, when this is the same page read
            // again: their pictures must not go missing until the background work finds them.
            let finished = {
                let held = slot.locked();
                (held.page == page).then(|| held.finished_videos())
            };
            let mut data = if !flat && !holds_all && matches!(page, crate::home::Page::Folder(_)) {
                let head = crate::home::HomeData::load_head(&lib, &page, sort, tidy, kinds);
                if head.partial.is_some() {
                    tracing::debug!(
                        entries = head.page_videos.len(),
                        ms = loading.elapsed().as_millis() as u64,
                        "page head loaded"
                    );
                    let mut head = head;
                    if let Some(finished) = &finished {
                        head.carry_finished(finished);
                    }
                    if list {
                        head.fill_disk_facts(&latest);
                    }
                    {
                        let mut home = slot.locked();
                        if !latest() {
                            return;
                        }
                        delivered.store(true, Ordering::Release);
                        carry_home_lists(&mut head, &home);
                        head.version = home.version + 1;
                        *home = head;
                    }
                    notify::tick(&ui);
                    if !latest() {
                        return;
                    }
                    crate::home::HomeData::load_with(&lib, &page, sort, tidy, kinds, false)
                } else {
                    head
                }
            } else {
                crate::home::HomeData::load_with(&lib, &page, sort, tidy, kinds, flat)
            };
            // The page moved on while this was read: nothing more is read for it.
            if !latest() {
                return;
            }
            if let Some(finished) = &finished {
                data.carry_finished(finished);
            }
            if list {
                data.fill_disk_facts(&latest);
            }
            // A suggestion's page lists the very videos its card counted, taken from the card.
            let mut mix_carried = false;
            if let crate::home::Page::MixDetail(key) = &page {
                let card = slot.locked().mixes.iter().find(|m| &m.key == key).cloned();
                if let Some(card) = card {
                    data.page_videos = crate::mixes::entries(&lib, &card);
                    mix_carried = true;
                }
            }
            if let Some(key) = &shuffle_key {
                data.shuffle_list(key);
            }
            tracing::debug!(
                entries = data.page_videos.len(),
                ms = loading.elapsed().as_millis() as u64,
                "page data loaded"
            );
            // Whether saved folders have subfolders decides their chevron in the sidebar. Only
            // listed, not searched: a folder nobody opened is not crawled.
            let opted: Vec<PathBuf> = data.saved.iter().map(|(p, _)| p.clone()).collect();
            for (dir, _) in &data.saved {
                if !tree.locked().contains_key(dir) && !crate::volumes::is_released(dir) {
                    let nodes = media_tree::raw_nodes(dir);
                    tree.locked().insert(dir.clone(), nodes);
                }
            }
            // Photos get their pictures from the photo thumbnails, and are never fingerprinted.
            // Videos without a picture, and videos with a picture whose length is not known
            // (never opened): the length badge needs a look into the file. Each knows its row
            // in the page's list, so the work can go in the order of the view.
            let (mut pictures, mut lengths) = crate::folder::background::jobs(&data, false);
            // A folder tile covered by a photo gets its picture from the photo thumbnails.
            let covers: Vec<(usize, crate::home::VideoEntry)> = data
                .page_folders
                .iter()
                .enumerate()
                .filter_map(|(i, f)| {
                    f.cover
                        .as_ref()
                        .filter(|c| c.kind == crate::photo::EntryKind::Photo)
                        .map(|c| (i, c.clone()))
                })
                .collect();
            let mut scan = (std::mem::take(&mut data.photo_todo), data.photo_dir.clone());
            let (keeps_list, totals_todo, tiles_todo) = {
                let mut home = slot.locked();
                if !latest() {
                    return;
                }
                // The order as the page reads it for what it shows (no Length without videos).
                delivered.store(true, Ordering::Release);
                let tiles_todo = match &page {
                    crate::home::Page::Folder(dir) if !flat => {
                        let limit = if crate::volumes::is_removable_path(dir) {
                            crate::home::DEVICE_TILE_LIMIT
                        } else {
                            usize::MAX
                        };
                        crate::folder::tiles::todo(&data, limit)
                    }
                    _ => Vec::new(),
                };
                data.looking = !tiles_todo.is_empty();
                crate::folder::tiles::carry(&mut data, &home);
                let totals_todo = carry_and_order(&mut data, &home, sort.within(kinds));
                let keeps_list = flat && keep_flat_list(&mut data, &mut home);
                data.version = home.version + 1;
                *home = data;
                (keeps_list, totals_todo, tiles_todo)
            };
            notify::tick(&ui);
            // The totals of the subfolder tiles (length, size on disk) are worked out on a
            // thread of their own: the walk of a big folder is not waited for.
            if let crate::home::Page::Folder(dir) = &page
                && !flat
            {
                let mut todo = totals_todo;
                if todo.is_empty() && tiles_todo.is_empty() {
                    reading.finished(generation, loading.elapsed());
                } else {
                    let (lib, slot, ui, dir, latest, reading) = (
                        lib.clone(),
                        slot.clone(),
                        ui.clone(),
                        dir.clone(),
                        latest.clone(),
                        reading.clone(),
                    );
                    crate::spawn::named("vuna-folder-totals", move || {
                        crate::folder::background::lower_priority();
                        // First the tiles the page had no time for, so that all of them say
                        // what they hold before the first one is added up.
                        if !tiles_todo.is_empty() {
                            let unknown = crate::folder::tiles::run(
                                &lib,
                                &slot,
                                tiles_todo,
                                crate::folder::tiles::View {
                                    tidy,
                                    sort: sort.within(kinds),
                                },
                                &latest,
                                &|| notify::tick(&ui),
                            );
                            if !latest() {
                                return;
                            }
                            // Those tiles come after the ones the page knew to need their
                            // totals; a tile that went away needs none.
                            let known: std::collections::HashSet<_> =
                                todo.iter().cloned().collect();
                            todo.extend(unknown.into_iter().filter(|dir| !known.contains(dir)));
                            let home = slot.locked();
                            todo.retain(|dir| home.page_folders.iter().any(|f| f.path == *dir));
                        }
                        reading.finished(generation, loading.elapsed());
                        crate::folder::totals::run(
                            &lib,
                            &slot,
                            &dir,
                            todo,
                            &latest,
                            &|| notify::tick(&ui),
                            sort.within(kinds),
                        );
                    });
                }
            }
            // The page is up; the suggestions follow, as they take a look at every known name.
            // Home reads its few, the mix list page all of them.
            if match &page {
                crate::home::Page::Home | crate::home::Page::Mixes => true,
                crate::home::Page::MixDetail(_) => !mix_carried,
                _ => false,
            } {
                let hidden = crate::home::NotInterested::load(&lib);
                let limit = if page != crate::home::Page::Home {
                    vuna_library::mixes::MAX_SUGGESTIONS
                } else {
                    crate::mixes::HOME_READ
                };
                let mixes =
                    crate::mixes::build(&lib, &hidden, &opted, &mix_dismissed, limit, &mix_order);
                if page == crate::home::Page::Home {
                    *mix_shown.locked() = mixes
                        .iter()
                        .take(crate::mixes::HOME_SHOWN)
                        .map(|m| m.key.clone())
                        .collect();
                }
                let mut home = slot.locked();
                if !latest() {
                    return;
                }
                if let crate::home::Page::MixDetail(key) = &page
                    && let Some(card) = mixes.iter().find(|m| &m.key == key)
                {
                    home.page_videos = crate::mixes::entries(&lib, card);
                    if let Some(key) = &shuffle_key {
                        home.shuffle_list(key);
                    }
                }
                home.mixes = mixes;
                home.mixes_ready = true;
                home.version += 1;
                (pictures, lengths) = crate::folder::background::jobs(&home, false);
                drop(home);
                notify::tick(&ui);
            }
            // The tree below the folder is read into the page as it is found, and what is to be
            // made of it (pictures, lengths, the photo scan) is worked out once it is in.
            if let crate::home::Page::Folder(dir) = &page
                && flat
            {
                let stream = super::flat::Stream {
                    lib: &lib,
                    slot: &slot,
                    ui: &ui,
                    dir,
                    chip,
                    sort,
                    keeps_list,
                };
                let Some(found) = super::flat::stream(&stream, &latest) else {
                    return;
                };
                reading.finished(generation, loading.elapsed());
                scan = found;
                let home = slot.locked();
                (pictures, lengths) = crate::folder::background::jobs(&home, true);
            }
            // The photos the library has no record of yet are read in the background: the page
            // is up already, and a removable volume is read only for the page the user opened.
            if let crate::home::Page::Folder(dir) = &page
                && !scan.0.is_empty()
            {
                submit_photo_scan(
                    &lib,
                    dir,
                    scan,
                    (&opted, page_dir.clone()),
                    (scan_dir.clone(), scan_flat.clone(), flat),
                    ScanLive {
                        ui: ui.clone(),
                        slot: slot.clone(),
                        focus: focus.clone(),
                        rows: rows.clone(),
                        sort,
                    },
                );
            }
            // Once per run, after Home is up (it stats every recorded path, slow on a network
            // drive): forget paths recorded for the wrong media (see `Tab::state_is_current`).
            let mut pruned = 0;
            PRUNED.call_once(|| match lib.prune_mismatched_paths() {
                Ok(n) => pruned = n,
                Err(e) => tracing::warn!("prune_mismatched_paths: {e}"),
            });
            // (A flat page keeps what the walk gave it: it has no Home data to refresh.)
            if pruned > 0 && !flat {
                tracing::info!("forgot {pruned} paths recorded for the wrong media");
                let mut again = crate::home::HomeData::load(&lib, &page, sort, tidy, kinds);
                if let Some(key) = &shuffle_key {
                    again.shuffle_list(key);
                }
                let mut home = slot.locked();
                if !latest() {
                    return;
                }
                carry_home_lists(&mut again, &home);
                again.version = home.version + 1;
                *home = again;
                drop(home);
                notify::tick(&ui);
            }
            // Thumbnails appear one by one as they are made (cached for next time), in the order
            // of what the window shows, at the lowest priority.
            let allowed =
                |p: &Path| crate::volumes::allowed_on_page(p, &opted, page_dir.as_deref());
            let tick = || notify::tick(&ui);
            crate::folder::background::run(crate::folder::background::Work {
                lib: &lib,
                slot: &slot,
                latest: &latest,
                tick: &tick,
                allowed: &allowed,
                focus: &focus,
                flat,
                whole_page: matches!(page, crate::home::Page::MixDetail(_)),
                covers,
                pictures,
                lengths,
            });
        });
    }

    /// Sidebar tree: expand or collapse the folder at `row` (its chevron).
    pub fn toggle_tree(&mut self, row: usize) {
        let Some(dir) = self.view.tree_rows.borrow().get(row).cloned() else {
            return;
        };
        let expand = !self.tree_expanded.contains(&dir);
        self.set_tree_expanded(&dir, expand);
    }

    /// Expands (listing its subfolders on a worker thread) or collapses a sidebar folder.
    pub fn set_tree_expanded(&mut self, dir: &Path, expand: bool) {
        if !expand {
            self.tree_expanded.remove(dir);
        } else if self.tree_expanded.insert(dir.to_path_buf()) {
            self.fill_tree(vec![dir.to_path_buf()]);
        }
        self.sync();
    }

    /// Lists the children of the folders `dirs` for the sidebar tree on a worker thread. The
    /// rows appear at once as they are on disk; the folders without media drop out, and chains
    /// are joined, when the search has answered (D-081).
    pub(super) fn fill_tree(&self, dirs: Vec<PathBuf>) {
        let children = self.tree_children.clone();
        let ui = self.ui.clone();
        let (tidy, kinds) = (self.tidy_folders(), super::TREE_KINDS);
        crate::spawn::named("vuna-tree-children", move || {
            let deadline = Instant::now() + TREE_SCAN_TIME;
            for dir in dirs {
                if tidy {
                    // Rows already listed stay while the search runs, so they do not jump.
                    let raw = media_tree::raw_nodes(&dir);
                    children.locked().entry(dir.clone()).or_insert(raw);
                    notify::tick(&ui);
                }
                let nodes = media_tree::tree_nodes(&dir, tidy, kinds, deadline);
                children.locked().insert(dir, nodes);
                notify::tick(&ui);
            }
        });
    }

    /// The setting for hiding and combining folders changed (in this window or another):
    /// what was listed is forgotten and listed again for the folders on screen.
    pub fn folder_setting_changed(&mut self) {
        media_tree::shared().forget_all();
        self.tree_children.locked().clear();
        let mut dirs = self.saved_dirs();
        for dir in &self.tree_expanded {
            if !dirs.contains(dir) {
                dirs.push(dir.clone());
            }
        }
        // Parents first, so a child's rows are not looked for before its parent's.
        dirs.sort_by_key(|d| d.components().count());
        self.fill_tree(dirs);
        self.refresh_history();
        self.sync();
    }

    /// The switch in Settings.
    pub fn set_tidy_folders(&mut self, on: bool) {
        if self.tidy_folders() == on {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.tidy_folders_off = !on);
        crate::windows::each_ui(|ui| ui.set_tidy_folders(on));
        self.folder_setting_changed();
        crate::windows::each_other_app(|app| app.folder_setting_changed());
    }

    /// The breadcrumb of the folder page being shown (empty on other pages). A removable volume
    /// is a root like a sidebar folder, so the way up ends at the volume.
    pub fn crumbs(&self) -> Vec<PathBuf> {
        let crate::home::Page::Folder(dir) = &self.page else {
            return Vec::new();
        };
        let mut roots = self.saved_dirs();
        roots.extend(crate::volumes::volume_of(dir).map(|v| v.mount_path));
        roots.extend(crate::view::devices::remembered_mounts());
        crate::home::breadcrumb(dir, &roots)
    }

    /// The volume in row `index` of the sidebar's Devices section.
    pub fn device_at(&self, index: usize) -> Option<vuna_volumes::VolumeInfo> {
        let id = self.view.device_rows.borrow().get(index)?.clone();
        crate::volumes::list().iter().find(|v| v.id == id).cloned()
    }

    /// Where the window is looking: the folder page in front, or the video being played.
    pub fn front_location(&self) -> Option<PathBuf> {
        if self.showing_home {
            match &self.page {
                crate::home::Page::Folder(dir) => Some(dir.clone()),
                _ => None,
            }
        } else {
            self.current_path()
        }
    }

    /// The volume "Eject a device" applies to: the one the window is looking at, else the only
    /// one connected.
    pub fn device_to_eject(&self) -> Option<vuna_volumes::VolumeInfo> {
        if let Some(v) = self
            .front_location()
            .and_then(|p| crate::volumes::volume_of(&p))
        {
            return Some(v);
        }
        match crate::volumes::list().as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        }
    }

    /// What a volume without a label is called.
    pub fn unnamed_drive(&self) -> String {
        self.ui()
            .global::<crate::Strings>()
            .get_unnamed_drive()
            .to_string()
    }

    /// An eject of the volume `id` is under way.
    pub fn is_ejecting(&self, id: &str) -> bool {
        super::devices::is_ejecting(id)
    }

    /// "Stop" on a folder page that is being read: what was found stays, and nothing more is read
    /// for it until the user asks (or opens it again).
    pub fn stop_reading_page(&mut self) {
        // Whatever is reading for the page sees that it is not the newest any more.
        let generation = self.home_gen.fetch_add(1, Ordering::AcqRel) + 1;
        self.page_reading
            .finished(generation, self.page_reading.took());
        // The photo scan goes by the folder on show.
        *self.photo_scan_dir.locked() = None;
        {
            let mut home = self.home.locked();
            if home.page != self.page {
                // Nothing of it was there yet: an empty page that says so.
                home.page = self.page.clone();
                home.page_videos.clear();
                home.page_folders.clear();
                home.flat = None;
                home.partial = None;
                home.photo_hint = 0;
                home.hidden_tiles = 0;
                home.present = crate::folder::MediaKinds::NONE;
            }
            home.stopped = true;
            home.looking = false;
            if let Some(flat) = home.flat.as_mut() {
                flat.reading = false;
            }
            home.version += 1;
        }
        self.sync();
    }

    /// The page on show was stopped while it was read.
    pub(super) fn reading_stopped(&self) -> bool {
        self.with_home(|h| h.stopped && h.page == self.page)
    }

    /// The page is being read, or was a moment ago: no change on the disk starts it over before
    /// this much time has passed since the last start.
    pub(super) fn live_refresh_gap(&self, usual: Duration) -> Duration {
        let generation = self.home_gen.load(Ordering::Acquire);
        refresh_gap(
            usual,
            self.page_reading.under_way(generation),
            self.page_reading.took(),
        )
    }

    /// Reads the page again (the button of a page whose drive was out).
    pub fn reload_page(&mut self) {
        self.refresh_history();
        self.sync();
    }

    /// A breadcrumb step on the folder page.
    pub fn open_crumb(&mut self, index: usize) {
        if let Some(dir) = self.crumbs().get(index).cloned() {
            self.show_page(crate::home::Page::Folder(dir));
        }
    }

    /// Alt+Up on a folder page: the folder above, as long as it's inside a sidebar folder.
    pub fn folder_up(&mut self) -> bool {
        let crumbs = self.crumbs();
        if !self.showing_home || crumbs.len() < 2 {
            return false;
        }
        self.show_page(crate::home::Page::Folder(crumbs[crumbs.len() - 2].clone()));
        true
    }

    /// Whether `folder_up` has a folder to go to.
    pub fn can_folder_up(&self) -> bool {
        self.showing_home && self.crumbs().len() >= 2
    }

    /// A subfolder tile on the folder page.
    pub fn open_subfolder(&mut self, index: usize) {
        let dir = self.view.tile_paths.borrow().get(index).cloned();
        if let Some(dir) = dir {
            self.show_page(crate::home::Page::Folder(dir));
        }
    }

    /// Opens the folder at sidebar tree `row` (a folder page on Home).
    pub fn open_tree_row(&mut self, row: usize) {
        let dir = self.view.tree_rows.borrow().get(row).cloned();
        if let Some(dir) = dir {
            self.show_page(crate::home::Page::Folder(dir));
        }
    }

    /// Navigates the browse tab in front to `page` (sidebar, "See all"), like a link in a
    /// browser. While a video tab shows, the browse tab seen last is navigated and brought
    /// forward.
    pub fn show_page(&mut self, page: crate::home::Page) {
        let kinds = self.kinds_for_new_page(&page);
        // A folder opened from the photos scope of the Library stays in it: the chip is photos,
        // not the videos (or everything) it was last left on.
        if matches!(page, crate::home::Page::Folder(_))
            && matches!(self.page, crate::home::Page::Library)
            && self.requested_kinds() == crate::folder::MediaKinds::IMAGE
        {
            crate::prefs::update(&self.prefs, |p| {
                p.media_filter = crate::folder::MediaKinds::IMAGE.bits()
            });
            crate::windows::each_other_app(|app| app.media_filter_changed());
            self.show_page_with(page, crate::folder::MediaKinds::IMAGE);
            return;
        }
        self.show_page_with(page, kinds);
    }

    /// The sidebar entry `nav`: a page, and for the photos entry the Library in the photos scope
    /// (D-111).
    pub fn show_nav(&mut self, nav: i32) {
        let kinds = crate::home::Page::kinds_of_nav(nav);
        self.show_page_with(crate::home::Page::from_nav(nav), kinds);
    }

    /// `show_page`, for a page that shows the kinds `kinds` (D-111).
    pub fn show_page_with(&mut self, page: crate::home::Page, kinds: crate::folder::MediaKinds) {
        self.stop_preview();
        self.preview_left_at.clear();
        if !matches!(page, crate::home::Page::Search(..)) {
            self.leave_search();
        }
        // A folder may take long to list: show its page at once, in its loading state, instead of
        // leaving the old page up until the listing arrives (D-085).
        let slow = matches!(&page, crate::home::Page::Folder(_));
        self.navigate_front_with(page, kinds);
        self.page_shown_at = Some(Instant::now());
        if !self.showing_home {
            self.go_home();
        } else {
            self.refresh_history();
            if slow {
                self.sync();
            }
        }
    }

    /// The video behind a Home click (`section` as in [`App::home_entry`]). A photo is not a
    /// video: playing, renaming, queueing and the card's menu all go through this, so none of
    /// them ever sees one (D-112).
    pub fn home_video(&self, section: Section, index: usize) -> Option<PathBuf> {
        // A song's card plays like a video's (in the music player); a photo's opens the viewer.
        self.home_entry(section, index)
            .filter(|e| e.kind != crate::photo::EntryKind::Photo)
            .map(|e| e.path)
    }

    /// A card on Home (its recent row, the page's grid, the Library page's queue strip, "next
    /// episodes" or a folder section). The side panel's rows count too: the videos in the same
    /// folder and the queue.
    pub fn home_entry(&self, section: Section, index: usize) -> Option<crate::home::VideoEntry> {
        let path = match section {
            Section::PanelFolder => self.siblings().0.get(index).cloned()?,
            Section::Queue | Section::PanelQueue => self.queue.get(index).cloned()?,
            Section::Recent | Section::PageGrid | Section::NextUp | Section::Folder(_) => {
                return self.with_home(|home| {
                    let list = match section {
                        Section::Recent => &home.recent,
                        Section::PageGrid => &home.page_videos,
                        Section::NextUp => &home.next_up,
                        Section::Folder(n) => &home.folders.get(n)?.videos,
                        _ => return None,
                    };
                    list.get(index).cloned()
                });
            }
            Section::Outside => return None,
        };
        Some(
            self.sibling_thumbs
                .locked()
                .get(&path)
                .cloned()
                .unwrap_or_else(|| crate::home::VideoEntry::bare(&path)),
        )
    }

    /// Shows the file dialog without blocking the UI: the choice arrives through `open_queue`
    /// (opened as a new tab while a video is playing, D-012). A modal dialog that ends up behind
    /// the window would otherwise freeze vuna completely.
    pub fn open_dialog(&self) {
        let ui = self.ui();
        let strings = ui.global::<crate::Strings>();
        let dialog = rfd::AsyncFileDialog::new()
            .add_filter(
                strings.get_video_files().as_str(),
                &crate::folder::MediaKinds::VIDEO.extensions(),
            )
            .add_filter(strings.get_all_files().as_str(), &["*"]);
        let queue = self.open_queue.clone();
        self.pick(
            dialog,
            rfd::AsyncFileDialog::pick_file,
            move |file| queue.locked().push(file.path().to_path_buf()),
            |ui| ui.invoke_open_queue_ready(),
        );
    }

    /// Shows `dialog` (made by `ask`, e.g. `pick_file`) parented to the window and raised when
    /// it shows (see `dialog`), and waits for the answer on a worker thread. `deliver` stores
    /// the choice, then `wake` runs on the UI thread to tell the window.
    /// In the App Sandbox the choice is kept for later launches (`access`).
    pub(crate) fn pick<T, F>(
        &self,
        dialog: rfd::AsyncFileDialog,
        ask: impl FnOnce(rfd::AsyncFileDialog) -> F,
        deliver: impl FnOnce(T) + Send + 'static,
        wake: fn(&AppWindow),
    ) where
        T: crate::dialog::Picked + Send + 'static,
        F: std::future::Future<Output = Option<T>> + Send + 'static,
    {
        let (dialog, parent) = crate::dialog::parented(&self.ui(), dialog);
        let future = ask(dialog);
        crate::dialog::raise_when_shown(parent);
        let weak = self.ui.clone();
        crate::spawn::named("vuna-file-dialog", move || {
            if let Some(choice) = pollster::block_on(future) {
                crate::access::keep_all(choice.paths());
                deliver(choice);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        wake(&ui);
                    }
                });
            }
        });
    }

    /// Forget a video from the watch history (x on its card): from the page's grid, or else from
    /// the recent row.
    pub fn remove_recent(&mut self, section: Section, index: usize) {
        // Previews are named by card index, and the cards after this one move up: a running
        // preview would otherwise carry on under the next card's title.
        self.stop_preview();
        let media = self.with_home(|home| {
            let list = if section == Section::PageGrid {
                &home.page_videos
            } else {
                &home.recent
            };
            list.get(index).and_then(|e| e.media.clone())
        });
        if let (Some(media), Some(lib)) = (media, self.library.clone()) {
            // The same removal as `remove_from_history` (the entry and the resume position go;
            // favorites, bookmarks, playlists and files stay), kept for "undo".
            match lib.remove_many_from_history(std::slice::from_ref(&media)) {
                Ok(removed) if !removed.is_empty() => self.offer_undo(removed),
                Ok(_) => {}
                Err(e) => tracing::warn!("remove_many_from_history: {e}"),
            }
            {
                let mut home = self.home.locked();
                home.recent.retain(|r| r.media.as_ref() != Some(&media));
                home.page_videos
                    .retain(|r| r.media.as_ref() != Some(&media));
                home.version += 1;
            }
            // Remove just that row, so the other cards keep their instances and slide into the
            // gap (replacing the whole model would rebuild them in place).
            let ui = self.ui();
            let model = if section == Section::PageGrid {
                ui.get_page_videos()
            } else {
                ui.get_recent_items()
            };
            if let Some(vec) = model
                .as_any()
                .downcast_ref::<slint::VecModel<crate::RecentItem>>()
                && index < vec.row_count()
            {
                vec.remove(index);
            }
            self.sync();
            self.refresh_history();
        }
    }

    /// History page: forget every watched video (bookmarks and favorites stay).
    pub fn clear_history(&mut self) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        if let Err(e) = lib.clear_history() {
            tracing::warn!("clear_history: {e}");
        }
        self.forget_searches();
        self.refresh_history();
    }

    /// x on a folder section: stop suggesting it on Home.
    pub fn hide_home_folder(&mut self, section: usize) {
        let dir = self.with_home(|h| h.folders.get(section).map(|f| f.path.clone()));
        if let (Some(dir), Some(lib)) = (dir, self.library.clone()) {
            if let Err(e) = lib.hide_folder(&dir) {
                tracing::warn!("hide_folder: {e}");
            }
            {
                let mut home = self.home.locked();
                home.folders.retain(|f| f.path != dir);
                home.version += 1;
            }
            self.sync();
        }
    }

    /// "Open folder": pick a folder, keep it in the sidebar, show it.
    pub fn add_folder_dialog(&self) {
        let queue = self.folder_queue.clone();
        self.pick(
            rfd::AsyncFileDialog::new(),
            rfd::AsyncFileDialog::pick_folder,
            move |dir| *queue.locked() = Some(dir.path().to_path_buf()),
            |ui| ui.invoke_folder_picked(),
        );
    }

    /// Keeps `dir` in the sidebar (the library's list of saved folders).
    pub(super) fn remember_folder(&self, dir: &Path) {
        let Some(lib) = &self.library else { return };
        match lib.save_folder(dir) {
            // Its songs are read into the library in the background (D-083).
            Ok(_) => crate::music::scan::request(lib.clone()),
            Err(e) => tracing::warn!("save_folder: {e}"),
        }
    }

    /// The folder chosen in `add_folder_dialog` (or "Add to sidebar" on a folder page).
    pub fn save_folder(&mut self, dir: &Path) {
        self.remember_folder(dir);
        self.show_page(crate::home::Page::Folder(dir.to_path_buf()));
    }
}

/// See [`App::live_refresh_gap`]: a page that takes long to read is read again less often, so that
/// the disk is not kept busy by a folder that keeps changing.
fn refresh_gap(usual: Duration, under_way: bool, took: Duration) -> Duration {
    const LONGEST: Duration = Duration::from_secs(60);
    if under_way {
        LONGEST
    } else {
        (took * 5).clamp(usual, LONGEST)
    }
}

/// What a photo scan needs of the window to go in the order of what it shows and to tell the
/// page what it found as it goes.
struct ScanLive {
    ui: slint::Weak<crate::AppWindow>,
    slot: std::sync::Arc<std::sync::Mutex<crate::home::HomeData>>,
    focus: std::sync::Arc<crate::folder::background::Focus>,
    rows: crate::view::photo_grid::Rows,
    sort: crate::home::FolderSort,
}

/// How often the page is given what a scan found so far, at least; it grows with the list.
const SCAN_TELL: Duration = Duration::from_millis(600);

/// Hands the photos of `dir` that the library has no record of to the scan thread.
fn submit_photo_scan(
    lib: &std::sync::Arc<Library>,
    dir: &Path,
    scan: (Vec<crate::photo::scan::PhotoFile>, PathBuf),
    gate: (&[PathBuf], Option<PathBuf>),
    current: (
        std::sync::Arc<std::sync::Mutex<Option<PathBuf>>>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        bool,
    ),
    live: ScanLive,
) {
    // `flat`: the files lie anywhere below the folder, and the scan goes on only while the page
    // still lists the folder that way (and a scan of the folder alone, only while it does not).
    let (current_dir, page_flat, flat) = current;
    let (files, real) = scan;
    let (opted, page_dir) = (gate.0.to_vec(), gate.1);
    let (dir_now, dir_done) = (dir.to_path_buf(), dir.to_path_buf());
    let ScanLive {
        ui,
        slot,
        focus,
        rows,
        sort,
    } = live;
    // The photos the window shows are read first, and each batch is given to the page as it is
    // written, so their sizes are known without the page being read again. Only a page in the
    // order of the date taken has to be read again at the end: the order is made of what the
    // scan finds.
    let rank = {
        let rows = rows.clone();
        let focus = focus.clone();
        move |path: &Path| -> usize {
            let row = rows
                .locked()
                .get(&crate::view::photo_grid::key_of(path))
                .copied();
            row.map_or(usize::MAX / 2, |row| {
                crate::folder::background::distance(row, focus.get().as_ref())
            })
        }
    };
    let waiting: std::sync::Arc<std::sync::Mutex<Vec<crate::photo::scan::Scanned>>> =
        Default::default();
    // Gives the page what a scan found: the sizes of the photos, and their places laid out again.
    let tell: std::sync::Arc<dyn Fn(Vec<crate::photo::scan::Scanned>) + Send + Sync> = {
        let (ui, slot, rows) = (ui.clone(), slot.clone(), rows.clone());
        std::sync::Arc::new(move |scanned: Vec<crate::photo::scan::Scanned>| {
            let changed = {
                let mut home = slot.locked();
                let rows = rows.locked();
                let changed = home.apply_scanned(&scanned, |p| {
                    rows.get(&crate::view::photo_grid::key_of(p)).copied()
                });
                if !changed.is_empty() {
                    home.bump_rows_relayout(changed.clone());
                }
                changed
            };
            if !changed.is_empty() {
                notify::tick(&ui);
            }
        })
    };
    let progress = {
        let (slot, waiting, tell) = (slot.clone(), waiting.clone(), tell.clone());
        let mut told = Instant::now();
        move |found: Vec<crate::photo::scan::Scanned>| {
            waiting.locked().extend(found);
            let cards = slot.locked().page_videos.len();
            let gap = SCAN_TELL.max(crate::folder::background::tick_gap(cards) / 2);
            if told.elapsed() >= gap {
                told = Instant::now();
                tell(std::mem::take(&mut *waiting.locked()));
            }
        }
    };
    let reread = sort.key() == crate::home::SortKey::Taken;
    let job = crate::photo::scan::Job {
        lib: lib.clone(),
        dir: real,
        files,
        tree: flat.then(|| dir.to_path_buf()),
        allowed: Box::new(move |p| crate::volumes::allowed_on_page(p, &opted, page_dir.as_deref())),
        current: Box::new(move || {
            current_dir.locked().as_deref() == Some(dir_now.as_path())
                && page_flat.load(std::sync::atomic::Ordering::Acquire) == flat
        }),
        rank: Some(Box::new(rank)),
        progress: Some(Box::new(progress)),
        done: Box::new(move |written| {
            // What was found since the page was last told.
            tell(std::mem::take(&mut *waiting.locked()));
            if written == 0 || !reread {
                return;
            }
            let dir = dir_done.to_string_lossy().into_owned();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui.upgrade() {
                    ui.invoke_photo_scan_done(dir.into());
                }
            });
        }),
    };
    crate::photo::scan::submit(job);
}

/// A flat page read again (a shuffle, a sort, a change in the folder) starts from the list it
/// showed, so the cards do not vanish while the tree is walked again and then appear at once:
/// the walk puts the new list in when it is whole, and the page fades to it. Only for the same
/// page with a listing already up. Returns whether the old list was kept.
fn keep_flat_list(new: &mut crate::home::HomeData, old: &mut crate::home::HomeData) -> bool {
    if new.page != old.page
        || new.flat.is_none()
        || old.flat.is_none()
        || old.page_videos.is_empty()
    {
        return false;
    }
    new.page_videos = std::mem::take(&mut old.page_videos);
    new.present = old.present;
    new.flat = old.flat;
    true
}

/// Carries the old page's lists into the new one (`carry_home_lists`) and puts the tiles in
/// `sort`'s order. Returns the tiles whose totals must be walked: those the new page did not
/// know fresh, taken before the old totals are carried over to show meanwhile (a carried total
/// may be stale, and the walk's last step puts the tiles in their Size or Length order).
fn carry_and_order(
    new: &mut crate::home::HomeData,
    old: &crate::home::HomeData,
    sort: crate::home::FolderSort,
) -> Vec<PathBuf> {
    let todo = crate::folder::totals::todo(new);
    carry_home_lists(new, old);
    // The carried totals order the tiles at once, not by name until the walk ends.
    new.order_folders(sort);
    todo
}

/// A folder page and the mix list page do not read Home's cards, so going back to Home shows what
/// Home last had instead of nothing until it is read again (and the mix list page shows the
/// suggestions it had until the new ones are worked out).
fn carry_home_lists(new: &mut crate::home::HomeData, old: &crate::home::HomeData) {
    if matches!(
        new.page,
        crate::home::Page::Folder(_) | crate::home::Page::Mixes | crate::home::Page::MixDetail(_)
    ) {
        new.recent = old.recent.clone();
        new.mixes = old.mixes.clone();
        new.mixes_ready = old.mixes_ready;
        new.folders = old.folders.clone();
    }
    // Home read again (its Home button pressed, a file played) keeps the suggestions it showed
    // until the new ones are worked out, a moment after the rest. Without them their row went
    // away for that moment, and the shelves under it jumped up and back: the folders' cards
    // (a "From the start", a name with its `.mp4`) flashed where the suggestions had been.
    // Only from Home itself: coming from another page Home is entered anew and picks another
    // set (`mix_rotation`), and the mix list page holds all of them. What Home showed counts
    // even before it was worked out again (two reloads in a row carry it on).
    if new.page == crate::home::Page::Home
        && old.page == crate::home::Page::Home
        && !new.mixes_ready
        && !old.mixes.is_empty()
    {
        new.mixes = old.mixes.clone();
    }
    // A folder page read again shows the totals it had until the new ones are in.
    if new.page == old.page {
        for f in new.page_folders.iter_mut().filter(|f| f.totals.is_none()) {
            f.totals = old
                .page_folders
                .iter()
                .find(|o| o.path == f.path)
                .and_then(|o| o.totals);
        }
    }
}

#[cfg(test)]
mod carry_tests {
    use super::{PageReading, refresh_gap};
    use super::{carry_and_order, carry_home_lists, keep_flat_list};
    use crate::home::{FlatState, HomeData, Page, VideoEntry};

    fn flat_page(dir: &str, files: usize) -> HomeData {
        HomeData {
            page: Page::Folder(dir.into()),
            flat: Some(FlatState::default()),
            page_videos: (0..files)
                .map(|i| VideoEntry::bare(std::path::Path::new(&format!("{dir}/{i}.mp4"))))
                .collect(),
            ..Default::default()
        }
    }

    /// Regression: every change in the folder started its reading over, so a big folder that kept
    /// changing (OneDrive downloading into it) was never shown.
    #[test]
    fn a_page_being_read_is_not_started_over_by_changes() {
        use std::time::Duration;
        let s = Duration::from_secs;
        assert_eq!(refresh_gap(s(2), false, s(0)), s(2));
        assert_eq!(refresh_gap(s(2), false, s(4)), s(20));
        assert_eq!(refresh_gap(s(2), false, s(500)), s(60));
        assert_eq!(refresh_gap(s(2), true, s(0)), s(60));
        let reading = PageReading::default();
        assert!(!reading.under_way(0));
        assert!(reading.under_way(3));
        reading.finished(3, s(1));
        assert!(!reading.under_way(3));
        // An older refresh that ends late says nothing of the newest.
        reading.finished(2, s(1));
        assert!(!reading.under_way(3));
        assert!(reading.under_way(4));
    }

    /// Regression: a page read again after its totals expired (20 s) or a change below it
    /// showed the carried totals but walked nothing, so a Size order fell back to A to Z.
    #[test]
    fn a_page_read_again_walks_its_carried_totals_and_keeps_their_order() {
        use crate::folder::media_tree::Totals;
        use crate::home::{FolderSort, SubfolderEntry};
        let tile = |name: &str, rank: usize, bytes: Option<u64>| SubfolderEntry {
            path: format!("/v/{name}").into(),
            name: name.into(),
            videos: 1,
            folders: 0,
            photos: 0,
            songs: 0,
            cover: None,
            below: None,
            totals: bytes.map(|bytes| Totals {
                videos: 1,
                bytes,
                seconds: 1.0,
                unknown: 0,
            }),
            modified: None,
            rank,
            counted: true,
        };
        let page = Page::Folder("/v".into());
        let old = HomeData {
            page: page.clone(),
            page_folders: vec![tile("b", 1, Some(900)), tile("a", 0, Some(10))],
            ..Default::default()
        };
        let mut new = HomeData {
            page,
            page_folders: vec![tile("a", 0, None), tile("b", 1, None)],
            ..Default::default()
        };
        let todo = carry_and_order(&mut new, &old, FolderSort::Size);
        assert_eq!(todo.len(), 2, "both are walked again");
        let names: Vec<_> = new.page_folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["b", "a"], "largest first meanwhile");
        // The walk finds a changed: it grew. Its last step orders the tiles again.
        assert!(new.set_totals(
            std::path::Path::new("/v/a"),
            Totals {
                videos: 1,
                bytes: 5000,
                seconds: 1.0,
                unknown: 0,
            }
        ));
        new.order_folders(FolderSort::Size);
        let names: Vec<_> = new.page_folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
        // Z to A is the name order reversed, the same however often it is applied.
        new.order_folders(FolderSort::NameDesc);
        new.order_folders(FolderSort::NameDesc);
        let names: Vec<_> = new.page_folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["b", "a"]);
        new.order_folders(FolderSort::Name);
        let names: Vec<_> = new.page_folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
    }

    #[test]
    fn a_flat_page_read_again_keeps_its_cards_until_the_new_list_is_in() {
        let mut old = flat_page("/v", 5);
        let mut new = flat_page("/v", 0);
        new.flat = Some(FlatState {
            reading: true,
            ..FlatState::default()
        });
        assert!(keep_flat_list(&mut new, &mut old));
        assert_eq!(new.page_videos.len(), 5);
        assert_eq!(
            new.flat,
            Some(FlatState::default()),
            "the old state is kept too"
        );
        assert!(
            old.page_videos.is_empty(),
            "the list moved, it was not copied"
        );
    }

    #[test]
    fn another_page_or_a_page_without_cards_keeps_nothing() {
        let mut new = flat_page("/v", 0);
        assert!(!keep_flat_list(&mut new, &mut flat_page("/w", 5)));
        assert!(!keep_flat_list(&mut new, &mut flat_page("/v", 0)));
        // The listing that is not flat is the first of its kind: nothing to keep.
        let mut plain = flat_page("/v", 5);
        plain.flat = None;
        assert!(!keep_flat_list(&mut new, &mut plain));
        assert!(new.page_videos.is_empty());
        assert_eq!(plain.page_videos.len(), 5);
    }

    #[test]
    fn folder_page_keeps_the_home_lists_it_does_not_read() {
        let mut old = HomeData::default();
        old.recent.push(Default::default());
        old.folders.push(crate::home::FolderSection {
            path: "/v".into(),
            name: "v".into(),
            videos: Vec::new(),
            total: 0,
        });
        let mut folder = HomeData {
            page: Page::Folder("/a".into()),
            ..Default::default()
        };
        carry_home_lists(&mut folder, &old);
        assert_eq!(folder.recent.len(), 1);
        assert_eq!(folder.folders.len(), 1);
        let mut home = HomeData::default();
        carry_home_lists(&mut home, &old);
        assert!(home.recent.is_empty());
    }

    /// Regression: pressing Home on Home read it again, and its suggestions (worked out after
    /// the rest) were empty meanwhile, so their row went away and came back: the shelves under
    /// it flashed up into its place.
    #[test]
    fn home_read_again_keeps_its_suggestions_until_the_new_ones() {
        let mix = crate::mixes::MixSuggestion {
            key: "trip".into(),
            label: "Trip".into(),
            videos: vec!["/v/trip 1.mp4".into(), "/v/trip 2.mp4".into()],
            known: vec![None, None],
            samples: Vec::new(),
        };
        let old = HomeData {
            mixes: vec![mix],
            mixes_ready: true,
            ..Default::default()
        };
        assert_eq!(old.page, Page::Home);
        let mut again = HomeData::default();
        carry_and_order(&mut again, &old, crate::home::FolderSort::Name);
        assert_eq!(
            again.mixes.len(),
            1,
            "the row stays while the new ones are worked out"
        );
        assert!(!again.mixes_ready, "they are still to be worked out");
        // A second reload before they were worked out carries them on.
        let mut third = HomeData::default();
        carry_home_lists(&mut third, &again);
        assert_eq!(third.mixes.len(), 1, "two reloads in a row keep the row");
        // Nothing to keep: nothing carried.
        let mut first = HomeData::default();
        carry_home_lists(&mut first, &HomeData::default());
        assert!(first.mixes.is_empty());
        // Coming from another page (which may hold Home's suggestions, or the mix list page's
        // whole list), Home picks its own set: nothing is carried.
        for page in [
            Page::Folder("/v".into()),
            Page::Mixes,
            Page::MixDetail("trip".into()),
        ] {
            let elsewhere = HomeData {
                page,
                ..old.clone()
            };
            let mut back = HomeData::default();
            carry_home_lists(&mut back, &elsewhere);
            assert!(back.mixes.is_empty(), "{:?}", elsewhere.page);
        }
    }
}
