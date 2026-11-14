//! What the folder page's own tools do: tiles or list, reading the folder again (Ctrl+R, F5),
//! renaming the card the keyboard is on (F2) and making a folder inside the one on show.

use super::menu::MenuKind;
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
    // A click on a heading sorts by the column; the box in it picks everything or nothing.
    let a = app.clone();
    g.on_sort_by(move |column| a.borrow_mut().sort_by_column(column));
    let a = app.clone();
    g.on_toggle_all(move |all| {
        let mut app = a.borrow_mut();
        if all {
            app.select_all();
        } else {
            app.clear_selection();
        }
    });
    // The widths of the columns, and their end of a drag.
    let c = app.borrow().prefs.borrow().list_columns.sane();
    g.set_col_name(c.name);
    g.set_col_date(c.date);
    g.set_col_size(c.size);
    g.set_col_length(c.length);
    g.set_col_type(c.kind);
    let a = app.clone();
    let weak = ui.as_weak();
    g.on_columns_changed(move || {
        let (Some(ui), Ok(app)) = (weak.upgrade(), a.try_borrow()) else {
            return;
        };
        let g = ui.global::<FolderTools>();
        let columns = crate::prefs::ListColumns {
            name: g.get_col_name(),
            date: g.get_col_date(),
            size: g.get_col_size(),
            length: g.get_col_length(),
            kind: g.get_col_type(),
        }
        .sane();
        crate::prefs::update(&app.prefs, |p| p.list_columns = columns);
    });
    // The pane at the right opens a row, or asks for its menu.
    let a = app.clone();
    g.on_open_row(move |i| a.borrow_mut().open_card(Section::PageGrid, i as usize));
    let a = app.clone();
    g.on_row_menu(move |i, x, y| {
        a.borrow_mut()
            .open_menu(MenuKind::Item, Section::PageGrid.to_i32(), i, x, y);
    });
    // The page's new folder button, and the empty part of the page: menus.
    let a = app.clone();
    g.on_new_folder_at(move |x, y| {
        a.borrow_mut().open_menu(MenuKind::NewFolder, 0, 0, x, y);
    });
    let a = app.clone();
    g.on_page_menu(move |x, y| {
        a.borrow_mut().open_menu(MenuKind::FolderPage, 0, 0, x, y);
    });
}

impl App {
    /// Settings of the folder pages: the files as a list instead of tiles.
    pub fn folder_list_view(&self) -> bool {
        self.prefs.borrow().folder_list_view
    }

    /// Whether the page in front is a folder shown as a list.
    pub fn list_view_showing(&self) -> bool {
        self.showing_home
            && matches!(self.page, Page::Folder(_) | Page::Tag(_))
            && self.folder_list_view()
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
        self.note_requested_for(text, 2000);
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

    /// Tells the pane at the right of the list what to show: the one card that is picked or, with
    /// nothing picked, has the keyboard; or what several picked cards add up to.
    pub(super) fn update_panel(&self) {
        let ui = self.ui();
        let tools = ui.global::<FolderTools>();
        let (mut index, mut count) = (-1, 0);
        let (mut length, mut size) = (String::new(), String::new());
        if self.list_view_showing() {
            let picked = self.picked_in_order();
            let focused = if picked.is_empty() {
                self.focused_tile_path()
            } else {
                None
            };
            let home = self.home.locked();
            let row_of = |p: &Path| home.page_videos.iter().position(|e| e.path == p);
            match picked.len() {
                0 => {
                    index = focused.and_then(|p| row_of(&p)).map_or(-1, |r| r as i32);
                }
                1 => index = row_of(&picked[0].0).map_or(-1, |r| r as i32),
                n => {
                    count = n as i32;
                    let bytes: u64 = picked
                        .iter()
                        .filter_map(|(p, _)| std::fs::metadata(p).ok())
                        .map(|m| m.len())
                        .sum();
                    let secs: f64 = picked
                        .iter()
                        .filter_map(|(p, _)| row_of(p))
                        .filter_map(|r| home.page_videos[r].duration)
                        .sum();
                    size = crate::dupes::format_size(bytes);
                    length = if secs > 0.0 {
                        vuna_core::Clock(secs).to_string()
                    } else {
                        String::new()
                    };
                }
            }
        }
        if tools.get_panel_index() != index {
            tools.set_panel_index(index);
        }
        if tools.get_panel_count() != count {
            tools.set_panel_count(count);
        }
        tools.set_panel_length(length.into());
        tools.set_panel_size(size.into());
    }

    /// A click on the heading of a column of the list: that order, and the other way round on the
    /// next click (names A to Z first, everything else the biggest, longest or newest first).
    pub fn sort_by_column(&mut self, column: i32) {
        use crate::home::{FolderSort, SortKey};
        let key = match column {
            0 => SortKey::Name,
            1 => SortKey::Date,
            2 => SortKey::Size,
            3 => SortKey::Length,
            _ => return,
        };
        let shown = self.with_home(|home| self.folder_base_sort_with(home));
        let to = if shown.key() == key {
            shown.flipped()
        } else {
            FolderSort::from_parts(key, key.first_direction())
        };
        if let Some(index) = FolderSort::ALL.iter().position(|s| *s == to) {
            self.set_folder_sort(index);
        }
    }

    /// What the name field of "New folder" starts with.
    pub fn new_folder_name(&self) -> String {
        self.ui()
            .global::<crate::Strings>()
            .get_new_folder_name()
            .to_string()
    }

    /// A folder was made in `dir`: the page lists it.
    pub(super) fn folder_made(&mut self, dir: &Path) {
        crate::folder::media_tree::shared().forget_under(dir);
        self.tree_children.locked().clear();
        self.refresh_history();
        self.sync();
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
