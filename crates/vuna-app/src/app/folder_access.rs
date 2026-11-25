//! The App Sandbox: a file opened on its own (from the Finder, a dialog, a drop, the history) is
//! all vuna may touch, not its folder. Then the subtitles beside it, the other videos of the
//! folder in the side list, and what vuna writes beside a file (an edit, made subtitles, song
//! tags) do not work. vuna offers to open the folder too (`FolderAccess`, ui/folder_access.slint):
//! "Allow…" shows the folder dialog on that folder, and what the user picks is kept for later
//! launches (`crate::access`). Outside the sandbox nothing of this shows.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;

use slint::ComponentHandle as _;

use super::App;
use crate::sync::MutexExt as _;
use crate::{AppWindow, FolderAccess};

thread_local! {
    /// The folder offered now, and the ones not to ask about again until vuna starts again.
    static OFFER: RefCell<Offer> = RefCell::new(Offer::default());
}

/// The folder the dialog answered with, waiting for the UI thread.
static PICKED: Mutex<Option<PathBuf>> = Mutex::new(None);

#[derive(Default)]
struct Offer {
    shown: Option<PathBuf>,
    asked: HashSet<PathBuf>,
}

pub(crate) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let g = ui.global::<FolderAccess>();
    let a = app.clone();
    g.on_allow(move || a.borrow().ask_for_folder());
    let weak = ui.as_weak();
    g.on_dismiss(move || {
        OFFER.with_borrow_mut(|o| o.shown = None);
        if let Some(ui) = weak.upgrade() {
            ui.global::<FolderAccess>().set_open(false);
        }
    });
    let a = app.clone();
    g.on_picked(move || a.borrow_mut().folder_picked());
}

/// Whether vuna may list `dir` now.
fn readable(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok()
}

impl App {
    /// A file is opening: in the App Sandbox, offers to open its folder when vuna may not.
    pub(super) fn offer_folder_access(&self, file: &Path) {
        if !vuna_core::sandbox::sandboxed() {
            return;
        }
        let Some(dir) = file.parent().filter(|d| !d.as_os_str().is_empty()) else {
            return;
        };
        if readable(dir) {
            return;
        }
        let fresh = OFFER.with_borrow_mut(|o| {
            if o.asked.contains(dir) {
                return false;
            }
            o.asked.insert(dir.to_path_buf());
            o.shown = Some(dir.to_path_buf());
            true
        });
        if !fresh {
            return;
        }
        tracing::info!("folder access: offering {}", dir.display());
        let ui = self.ui();
        let g = ui.global::<FolderAccess>();
        g.set_folder(crate::folder::file_name(dir).into());
        g.set_open(true);
    }

    /// "Allow…": the folder dialog, opened on the folder offered.
    fn ask_for_folder(&self) {
        let Some(dir) = OFFER.with_borrow(|o| o.shown.clone()) else {
            return;
        };
        self.ui().global::<FolderAccess>().set_open(false);
        let dialog = rfd::AsyncFileDialog::new().set_directory(&dir).set_title(
            self.ui()
                .global::<crate::Strings>()
                .get_folder_access_title()
                .as_str(),
        );
        self.pick(
            dialog,
            rfd::AsyncFileDialog::pick_folder,
            // `pick` has already kept it (crate::access).
            |picked: rfd::FileHandle| {
                *PICKED.locked() = Some(picked.path().to_path_buf());
            },
            |ui| ui.global::<FolderAccess>().invoke_picked(),
        );
    }

    /// The folder dialog was answered: what was waiting on the folder looks again.
    fn folder_picked(&mut self) {
        let Some(dir) = PICKED.locked().take() else {
            return;
        };
        OFFER.with_borrow_mut(|o| {
            o.shown = None;
            // A folder above the one offered opens it too.
            o.asked.retain(|d| !d.starts_with(&dir));
        });
        tracing::info!("folder access: {} allowed", dir.display());
        // The side list lists the folder again, and the players beside it look for subtitles.
        *self.folder.locked() = None;
        for tab in &self.tabs {
            if tab.path.as_deref().is_some_and(|p| p.starts_with(&dir))
                && let Some(player) = tab.player()
            {
                player.rescan_external_files();
            }
        }
        self.sync();
    }
}
