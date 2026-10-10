//! What the folder page's own tools do: tiles or list, reading the folder again (Ctrl+R, F5),
//! renaming the card the keyboard is on (F2) and making a folder inside the one on show.

use super::rename::{RenameError, renamed_file_name};
use super::*;
use crate::codes::Section;
use crate::home::Page;
use crate::sync::MutexExt;
use crate::windows;
use crate::{AppWindow, FolderTools};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

/// Connects the window's folder page tools.
pub(crate) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let g = ui.global::<FolderTools>();
    g.set_list_view(app.borrow().folder_list_view());
    let a = app.clone();
    g.on_set_list_view(move |on| a.borrow_mut().set_folder_list_view(on));
    let a = app.clone();
    g.on_reload(move || {
        a.borrow_mut().reload_listing();
    });
    let a = app.clone();
    g.on_rename_row(move |path| {
        a.borrow_mut()
            .begin_inline_rename(Section::PageGrid, PathBuf::from(path.as_str()));
    });
    let a = app.clone();
    g.on_create_folder(move |name| a.borrow_mut().create_folder_here(&name));
    // The field may lose the keyboard while the app is busy, so this never waits for it.
    let weak = ui.as_weak();
    g.on_cancel_folder(move || {
        if let Some(ui) = weak.upgrade() {
            let g = ui.global::<FolderTools>();
            g.set_naming(false);
            g.set_new_error("".into());
            ui.invoke_focus_keys();
        }
    });
}

impl App {
    /// Settings of the folder pages: the files as a list instead of tiles.
    pub fn folder_list_view(&self) -> bool {
        self.prefs.borrow().folder_list_view
    }

    /// Whether the page in front is a folder shown as a list.
    pub fn list_view_showing(&self) -> bool {
        self.showing_home && matches!(self.page, Page::Folder(_)) && self.folder_list_view()
    }

    /// Tiles or list. One choice for every folder and window, kept for the next start.
    pub fn set_folder_list_view(&mut self, on: bool) {
        if self.folder_list_view() == on {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.folder_list_view = on);
        windows::each_ui(|ui| ui.global::<FolderTools>().set_list_view(on));
        // The cards are made another way (a list row has no picture, a tile has no size and
        // date), and any keyboard focus was placed by the other layout.
        self.drop_tile_focus_for_view();
        self.stop_preview();
        self.refresh_history();
        self.sync();
        windows::each_other_app(|app| app.media_filter_changed());
    }

    /// Ctrl+R and F5: lists the folder in front again from the disk, whatever vuna remembers of
    /// it. False when no page is in front to read.
    pub fn reload_listing(&mut self) -> bool {
        if !self.showing_home || self.overlay_exists() {
            return false;
        }
        crate::folder::media_tree::shared().forget_all();
        self.tree_children.locked().clear();
        *self.folder.locked() = None;
        self.refresh_history();
        self.sync();
        windows::each_other_app(|app| app.media_filter_changed());
        let strings = self.ui();
        let text = strings.global::<crate::Strings>().get_reloaded();
        self.note_requested(text);
        true
    }

    /// F2: the name of the card the keyboard is on (or the one card that is picked) turns into
    /// a field. False when there is no such card on a folder page.
    pub fn rename_focused(&mut self) -> bool {
        if !self.showing_home || self.overlay_exists() || !matches!(self.page, Page::Folder(_)) {
            return false;
        }
        let path = self
            .single_picked_path()
            .or_else(|| self.focused_tile_path());
        let Some(path) = path else {
            return false;
        };
        self.begin_inline_rename(Section::PageGrid, path);
        true
    }

    /// Makes the folder named `typed` inside the folder on show, and shows it. A refused name
    /// leaves the field open with the reason beside it.
    pub fn create_folder_here(&mut self, typed: &str) {
        let Page::Folder(dir) = self.page.clone() else {
            return;
        };
        let ui = self.ui();
        let tools = ui.global::<FolderTools>();
        match make_folder(&dir, typed, cfg!(windows)) {
            Ok(_) => {
                tools.set_naming(false);
                tools.set_new_error("".into());
                crate::folder::media_tree::shared().forget_under(&dir);
                self.tree_children.locked().clear();
                self.refresh_history();
                self.sync();
                ui.invoke_focus_keys();
            }
            Err(e) => {
                let message = self.rename_error_text(&e);
                tools.set_new_error(message.into());
            }
        }
    }
}

/// Makes the folder `typed` in `dir`. A folder that exists, or a file with that name, is never
/// touched.
pub fn make_folder(dir: &Path, typed: &str, strict: bool) -> Result<PathBuf, RenameError> {
    // The same rules as for the name of a file, taken as a name without an extension.
    let name = renamed_file_name(Path::new("name"), typed, strict)?;
    let path = dir.join(&name);
    if std::fs::symlink_metadata(&path).is_ok() {
        return Err(RenameError::Exists);
    }
    match std::fs::create_dir(&path) {
        Ok(()) => Ok(path),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(RenameError::Denied),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(RenameError::Exists),
        Err(e) => Err(RenameError::Io(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("vuna-folder-tools-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_new_folder_is_made_inside_the_folder() {
        let dir = scratch("make");
        let made = make_folder(&dir, "  Lesson 3  ", false).unwrap();
        assert_eq!(made, dir.join("Lesson 3"));
        assert!(made.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_name_that_is_taken_or_not_a_name_makes_nothing() {
        let dir = scratch("refuse");
        std::fs::write(dir.join("clip.mp4"), b"x").unwrap();
        std::fs::create_dir(dir.join("done")).unwrap();
        assert!(matches!(
            make_folder(&dir, "done", false),
            Err(RenameError::Exists)
        ));
        assert!(matches!(
            make_folder(&dir, "clip.mp4", false),
            Err(RenameError::Exists)
        ));
        assert!(matches!(
            make_folder(&dir, "", false),
            Err(RenameError::Invalid)
        ));
        assert!(matches!(
            make_folder(&dir, "a/b", false),
            Err(RenameError::Invalid)
        ));
        assert!(matches!(
            make_folder(&dir, "..", false),
            Err(RenameError::Invalid)
        ));
        assert!(matches!(
            make_folder(&dir, "CON", true),
            Err(RenameError::Reserved)
        ));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_name_with_a_dot_is_not_given_an_extension() {
        let dir = scratch("dot");
        let made = make_folder(&dir, "2026.10 recordings", false).unwrap();
        assert_eq!(made, dir.join("2026.10 recordings"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
