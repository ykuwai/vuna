//! Home and browse pages: history, the folder tree, breadcrumbs, saved folders and the dialogs that pick files and folders.

use super::*;

impl App {
    /// Rebuilds the Home pages' data on a worker thread, then fills in thumbnails one by one.
    pub fn refresh_history(&self) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let slot = self.home.clone();
        let ui = self.ui.clone();
        let page = self.page.clone();
        let sort = self.folder_sort();
        let tree = self.tree_children.clone();
        // Only the newest refresh may write: an older one finishing late would bring back what
        // was just removed.
        let generation = self.home_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let current = self.home_gen.clone();
        let latest = move || current.load(Ordering::Acquire) == generation;
        crate::spawn::named("vuna-home-load", move || {
            let mut data = crate::home::HomeData::load(&lib, &page, sort);
            // Whether saved folders have subfolders decides their chevron in the sidebar.
            for (dir, _) in &data.saved {
                if !tree.locked().contains_key(dir) {
                    let subs = crate::folder::subfolders(dir);
                    tree.locked().insert(dir.clone(), subs);
                }
            }
            let pending: Vec<crate::home::VideoEntry> = data
                .all_entries_mut()
                .filter(|e| e.thumbnail.is_none())
                .map(|e| e.clone())
                .collect();
            {
                let mut home = slot.locked();
                if !latest() {
                    return;
                }
                data.version = home.version + 1;
                *home = data;
            }
            notify::tick(&ui);
            // Once per run, after Home is up (it stats every recorded path, slow on a network
            // drive): forget paths recorded for the wrong media (see `Tab::state_is_current`).
            let mut pruned = 0;
            PRUNED.call_once(|| match lib.prune_mismatched_paths() {
                Ok(n) => pruned = n,
                Err(e) => tracing::warn!("prune_mismatched_paths: {e}"),
            });
            if pruned > 0 {
                tracing::info!("forgot {pruned} paths recorded for the wrong media");
                let mut again = crate::home::HomeData::load(&lib, &page, sort);
                let mut home = slot.locked();
                if !latest() {
                    return;
                }
                again.version = home.version + 1;
                *home = again;
                drop(home);
                notify::tick(&ui);
            }
            // Thumbnails appear one by one as they are made (cached for next time).
            for mut entry in pending {
                crate::home::complete_entry(&lib, &mut entry);
                {
                    let mut home = slot.locked();
                    if !latest() {
                        return; // another refresh took over
                    }
                    for e in home.all_entries_mut().filter(|e| e.path == entry.path) {
                        *e = entry.clone();
                    }
                    home.version += 1;
                }
                notify::tick(&ui);
            }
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
            // Listed on every expand (cheap), so the tree follows changes on disk.
            let children = self.tree_children.clone();
            let ui = self.ui.clone();
            let dir = dir.to_path_buf();
            crate::spawn::named("vuna-tree-children", move || {
                // One level further too, so leaf folders show no chevron.
                let subs = crate::folder::subfolders(&dir);
                let grand: Vec<_> = subs
                    .iter()
                    .map(|s| (s.clone(), crate::folder::subfolders(s)))
                    .collect();
                let mut map = children.locked();
                for (sub, list) in grand {
                    map.insert(sub, list);
                }
                map.insert(dir, subs);
                drop(map);
                notify::tick(&ui);
            });
        }
        self.sync();
    }

    /// The breadcrumb of the folder page being shown (empty on other pages).
    pub fn crumbs(&self) -> Vec<PathBuf> {
        let crate::home::Page::Folder(dir) = &self.page else {
            return Vec::new();
        };
        crate::home::breadcrumb(dir, &self.saved_dirs())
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

    /// A subfolder tile on the folder page.
    pub fn open_subfolder(&mut self, index: usize) {
        let dir = self.with_home(|h| h.page_folders.get(index).map(|f| f.path.clone()));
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
        self.stop_preview();
        self.preview_left_at.clear();
        if !matches!(page, crate::home::Page::Search(..)) {
            self.leave_search();
        }
        self.navigate_front(page);
        if !self.showing_home {
            self.go_home();
        } else {
            self.refresh_history();
        }
    }

    /// The video behind a Home click (`section` as in [`App::home_entry`]).
    pub fn home_video(&self, section: Section, index: usize) -> Option<PathBuf> {
        self.home_entry(section, index).map(|e| e.path)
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
            .add_filter(strings.get_video_files().as_str(), crate::VIDEO_EXTENSIONS)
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
    fn pick<T, F>(
        &self,
        dialog: rfd::AsyncFileDialog,
        ask: impl FnOnce(rfd::AsyncFileDialog) -> F,
        deliver: impl FnOnce(T) + Send + 'static,
        wake: fn(&AppWindow),
    ) where
        T: Send + 'static,
        F: std::future::Future<Output = Option<T>> + Send + 'static,
    {
        let (dialog, parent) = crate::dialog::parented(&self.ui(), dialog);
        let future = ask(dialog);
        crate::dialog::raise_when_shown(parent);
        let weak = self.ui.clone();
        crate::spawn::named("vuna-file-dialog", move || {
            if let Some(choice) = pollster::block_on(future) {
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
            if let Err(e) = lib.remove_from_history(&media) {
                tracing::warn!("remove_from_history: {e}");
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
        if let Some(lib) = &self.library
            && let Err(e) = lib.save_folder(dir)
        {
            tracing::warn!("save_folder: {e}");
        }
    }

    /// The folder chosen in `add_folder_dialog` (or "Add to sidebar" on a folder page).
    pub fn save_folder(&mut self, dir: &Path) {
        self.remember_folder(dir);
        self.show_page(crate::home::Page::Folder(dir.to_path_buf()));
    }
}
