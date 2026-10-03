//! The menu of a photo, on a tile of a listing and on the viewer (D-119, D-121), and what its
//! rows do that the video menus have no counterpart for: the copy as an image, the facts of
//! the file and the move to the trash.

use super::target::{after_line, field, file_stem, hinted, item};
use super::{Input, MenuAction, Target};
use crate::ContextItem;
use crate::app::App;
use crate::dupes::format_size;
use crate::sync::MutexExt;
use crate::viewer::info::{camera_name, format_name};
use slint::ComponentHandle;
use std::path::Path;

/// Where a photo's menu was opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Surface {
    /// A tile of a listing.
    Tile,
    /// The viewer of a photo tab.
    Tab,
    /// The viewer floating over a page.
    Overlay,
}

/// What a photo's menu offers of the editor: 編集 (with its key) on the viewer, and saving at
/// another size anywhere.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Editing {
    pub edit: Option<String>,
    pub resize: bool,
    /// The favorite row to offer (add or remove, as the photo stands), with the key it has.
    pub star: Option<(MenuAction, String)>,
}

/// The rows of a photo's menu. The item that would open the photo is left out where it is
/// already open.
pub(super) fn photo_items(
    surface: Surface,
    copy_hint: &str,
    editing: &Editing,
) -> Vec<ContextItem> {
    let mut items = match surface {
        Surface::Tile => vec![item(MenuAction::OpenPhoto), item(MenuAction::PlayNewTab)],
        Surface::Overlay => vec![item(MenuAction::PlayNewTab)],
        Surface::Tab => Vec::new(),
    };
    // The editor, first after opening: one group of its own.
    let mut tools = Vec::new();
    if let Some(key) = editing.edit.as_deref().filter(|_| surface != Surface::Tile) {
        tools.push(hinted(MenuAction::EditPhoto, key));
    }
    if editing.resize {
        tools.push(item(MenuAction::ResizePhoto));
    }
    if let Some(first) = tools.first_mut() {
        first.separator = !items.is_empty();
    }
    items.extend(tools);
    let mut rows = Vec::new();
    if let Some((action, key)) = &editing.star {
        rows.push(hinted(*action, key));
        rows.push(after_line(MenuAction::RenameFile));
    } else {
        rows.push(item(MenuAction::RenameFile));
    }
    rows.extend([
        hinted(MenuAction::CopyImage, copy_hint),
        item(MenuAction::CopyName),
        item(MenuAction::CopyPath),
        item(MenuAction::Reveal),
    ]);
    // The first group of a menu has no divider above it.
    rows[0].separator = !items.is_empty();
    items.extend(rows);
    items.push(after_line(MenuAction::PhotoInfo));
    items.push(item(MenuAction::Trash));
    items
}

/// The facts the info rows show, as plain text. GPS is never among them: where a photo was
/// taken is personal data, and the menu is no place for it (D-119).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Facts {
    pub format: Option<String>,
    pub size: Option<String>,
    pub dimensions: Option<String>,
    pub taken: Option<String>,
    pub camera: Option<String>,
}

impl Facts {
    /// The rows with something to say, in the order they are shown.
    pub(super) fn rows(&self) -> Vec<(MenuAction, &str)> {
        [
            (MenuAction::InfoFormat, &self.format),
            (MenuAction::InfoSize, &self.size),
            (MenuAction::InfoDimensions, &self.dimensions),
            (MenuAction::InfoTaken, &self.taken),
            (MenuAction::InfoCamera, &self.camera),
        ]
        .into_iter()
        .filter_map(|(action, text)| Some((action, text.as_deref()?)))
        .collect()
    }
}

/// What the file says about the picture, upright. Size, pixel count, date taken and camera
/// only: no position, whatever the file holds.
pub(super) fn facts_of(info: &vuna_image::ImageInfo) -> Facts {
    let dimensions = (info.width > 0 && info.height > 0).then(|| {
        let (w, h) = info.orientation.display_size(info.width, info.height);
        format!("{w} × {h}")
    });
    Facts {
        format: Some(format_name(info.format).to_owned()),
        size: Some(format_size(info.file_size)),
        dimensions,
        taken: info.taken.map(|t| {
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}",
                t.year, t.month, t.day, t.hour, t.minute
            )
        }),
        camera: camera_name(info.make.as_deref(), info.model.as_deref()),
    }
}

/// The facts of a file whose header could not be read: its size, and the format its name says.
fn plain_facts(path: &Path) -> Facts {
    Facts {
        format: path.extension().map(|e| e.to_string_lossy().to_uppercase()),
        size: std::fs::metadata(path).ok().map(|m| format_size(m.len())),
        ..Facts::default()
    }
}

impl App {
    /// The photo a menu click is on for `Target::Photo`: what the viewer shows now.
    pub(super) fn viewer_target(&self) -> Option<Target> {
        let path = self.photo_path()?;
        Some(Target::Photo {
            path,
            overlay: self.overlay_open(),
        })
    }

    /// The rows of the menu opened on a photo.
    pub(super) fn photo_menu_items(
        &self,
        surface: Surface,
        path: Option<&Path>,
    ) -> Vec<ContextItem> {
        // A video playing in the overlay: opening it in a tab and the facts about the file; the
        // photo's own rows do not apply.
        if surface == Surface::Overlay && self.viewer_on_video() {
            let mut rows = vec![
                item(MenuAction::PlayNewTab),
                after_line(MenuAction::CopyName),
                item(MenuAction::CopyPath),
                item(MenuAction::Reveal),
            ];
            rows[0].separator = false;
            return rows;
        }
        // The key is only for the viewer: a listing has no such shortcut.
        let hint = if surface == Surface::Tile {
            String::new()
        } else {
            crate::keymap::key_label_compact(crate::keymap::Action::PhotoCopy)
        };
        let editing = Editing {
            edit: (crate::edit_host::photo_edit_available()
                && surface != Surface::Tile
                && self.editable_photo().is_some())
            .then(|| crate::keymap::key_label_compact(crate::keymap::Action::PhotoEdit)),
            resize: crate::edit_host::photo_export_available(),
            star: path.map(|path| {
                // The key is the viewer's; a listing has none.
                let key = if surface == Surface::Tile {
                    String::new()
                } else {
                    crate::keymap::key_label_compact(crate::keymap::Action::PhotoFavorite)
                };
                (self.photo_favorite_action(path), key)
            }),
        };
        photo_items(surface, &hint, &editing)
    }

    /// The second step of "Info": the facts of the file, read now (a few small reads, only for
    /// a row the user chose).
    pub(super) fn info_items(&self, path: &Path) -> Vec<ContextItem> {
        let facts = {
            let _reading = crate::volumes::read_guard(path);
            match vuna_image::read_info(path) {
                Ok(info) => facts_of(&info),
                Err(e) => {
                    tracing::debug!("info {}: {e}", path.display());
                    plain_facts(path)
                }
            }
        };
        let name = ContextItem {
            kind: 3,
            text: crate::folder::file_name(path).into(),
            ..Default::default()
        };
        let mut items = vec![name];
        items.extend(facts.rows().into_iter().map(|(action, text)| ContextItem {
            kind: 4,
            hint: text.into(),
            ..item(action)
        }));
        items
    }

    /// The name field of the menu's "Rename", for the photo on screen, opened at `(x, y)` in
    /// window coordinates (the info panel's rename button): the same field, checks and errors.
    pub(in crate::app) fn open_photo_rename(&mut self, x: f32, y: f32) {
        let Some(target) = self.viewer_target() else {
            return;
        };
        let Some(path) = self.target_path(&target) else {
            return;
        };
        self.end_inline_rename();
        let stem = file_stem(&path);
        self.menu_input = Some(Input::RenameFile(path));
        let ui = self.ui();
        ui.set_menu_x(x);
        ui.set_menu_y(y);
        self.reopen_menu(target, vec![field(MenuAction::NameFile, &stem)]);
    }

    /// The second step of "Move to the trash": the question, with "Cancel" first so that a
    /// double click on the row that asked cannot answer it.
    pub(super) fn trash_question(&self) -> Vec<ContextItem> {
        vec![
            super::target::heading(MenuAction::AskTrash),
            item(MenuAction::Cancel),
            after_line(MenuAction::TrashConfirm),
        ]
    }

    /// Sends the photo to the OS trash, from where it can be put back, and tidies up after it.
    pub(super) fn trash_photo(&mut self, path: &Path) {
        use vuna_library::Trasher;
        let result = if path.exists() {
            crate::dupes::TrashCan.send_to_trash(path)
        } else {
            Err("the file is gone".to_owned())
        };
        let (done, failed) = {
            let ui = self.ui();
            let strings = ui.global::<crate::Strings>();
            (
                strings.get_photo_trashed(),
                strings.get_photo_trash_failed(),
            )
        };
        match result {
            Ok(()) => {
                self.photo_gone(path);
                self.note(done);
            }
            Err(e) => {
                tracing::warn!("trash {}: {e}", path.display());
                self.note_error(failed);
            }
        }
    }

    /// The file is not where it was: the viewers step past it, the lists and the caches forget
    /// it.
    fn photo_gone(&mut self, path: &Path) {
        self.forget_photo_in_viewers(path);
        crate::dupes::get().remove(&[path.to_path_buf()]);
        *self.folder.locked() = None;
        self.refresh_history();
        self.sync();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actions(items: &[ContextItem]) -> Vec<String> {
        items.iter().map(|i| i.action.to_string()).collect()
    }

    #[test]
    fn a_tile_offers_to_open_and_the_overlay_only_a_tab() {
        let tile = actions(&photo_items(Surface::Tile, "Ctrl+C", &Editing::default()));
        assert_eq!(&tile[..2], ["open-photo", "play-new-tab"]);
        let overlay = actions(&photo_items(
            Surface::Overlay,
            "Ctrl+C",
            &Editing::default(),
        ));
        assert_eq!(overlay[0], "play-new-tab");
        assert!(!overlay.contains(&"open-photo".to_owned()));
        let tab = actions(&photo_items(Surface::Tab, "Ctrl+C", &Editing::default()));
        assert_eq!(tab[0], "rename-file");
        assert!(!tab.contains(&"play-new-tab".to_owned()));
    }

    #[test]
    fn every_surface_can_copy_rename_reveal_inform_and_trash() {
        for surface in [Surface::Tile, Surface::Tab, Surface::Overlay] {
            let a = actions(&photo_items(surface, "", &Editing::default()));
            for want in [
                "rename-file",
                "copy-image",
                "copy-name",
                "copy-path",
                "reveal",
                "photo-info",
                "trash",
            ] {
                assert!(a.contains(&want.to_owned()), "{surface:?} lacks {want}");
            }
            // Nothing that deletes for good, and nothing for videos.
            assert!(!a.iter().any(|x| x.contains("delete") || x == "play"));
        }
    }

    #[test]
    fn the_trash_comes_last_and_the_first_row_has_no_divider() {
        for surface in [Surface::Tile, Surface::Tab, Surface::Overlay] {
            let items = photo_items(surface, "", &Editing::default());
            assert!(!items[0].separator);
            assert_eq!(items.last().unwrap().action, "trash");
        }
    }

    #[test]
    fn the_editor_comes_first_on_the_viewer_and_resizing_everywhere() {
        let editing = Editing {
            edit: Some("E".into()),
            resize: true,
            star: None,
        };
        let tab = photo_items(Surface::Tab, "", &editing);
        assert_eq!(actions(&tab)[..2], ["edit-photo", "resize-photo"]);
        assert_eq!(tab[0].hint, "E");
        assert!(!tab[0].separator && tab[2].separator);
        let overlay = photo_items(Surface::Overlay, "", &editing);
        assert_eq!(
            actions(&overlay)[..3],
            ["play-new-tab", "edit-photo", "resize-photo"]
        );
        assert!(overlay[1].separator);
        // A tile is resized without opening, never edited from the listing.
        let tile = actions(&photo_items(Surface::Tile, "", &editing));
        assert!(!tile.contains(&"edit-photo".to_owned()));
        assert!(tile.contains(&"resize-photo".to_owned()));
        // Switched off: neither row.
        let off = actions(&photo_items(Surface::Tab, "", &Editing::default()));
        assert!(!off.iter().any(|a| a == "edit-photo" || a == "resize-photo"));
    }

    #[test]
    fn the_favorite_row_starts_the_file_group_and_says_which_way_it_goes() {
        let star = |action| Editing {
            star: Some((action, "S".into())),
            ..Editing::default()
        };
        let tab = photo_items(Surface::Tab, "", &star(MenuAction::Favorite));
        assert_eq!(actions(&tab)[..2], ["favorite", "rename-file"]);
        assert_eq!(tab[0].hint, "S");
        assert!(!tab[0].separator && tab[1].separator);
        let tile = photo_items(Surface::Tile, "", &star(MenuAction::Unfavorite));
        assert_eq!(
            actions(&tile)[..4],
            ["open-photo", "play-new-tab", "unfavorite", "rename-file"]
        );
        assert!(tile[2].separator);
        // Without a star (no library) the menu is what it was.
        let none = actions(&photo_items(Surface::Tab, "", &Editing::default()));
        assert!(!none.contains(&"favorite".to_owned()));
    }

    #[test]
    fn the_copy_row_shows_the_key() {
        let items = photo_items(Surface::Tab, "Ctrl+C", &Editing::default());
        let copy = items.iter().find(|i| i.action == "copy-image").unwrap();
        assert_eq!(copy.hint, "Ctrl+C");
    }

    fn info() -> vuna_image::ImageInfo {
        let mut info = vuna_image::ImageInfo::new(vuna_image::Format::Jpeg, 2_400_000);
        (info.width, info.height) = (4000, 3000);
        info.orientation = vuna_image::Orientation::Rotate90;
        info.taken = Some(vuna_image::Taken {
            year: 2024,
            month: 5,
            day: 3,
            hour: 14,
            minute: 22,
            second: 9,
            offset_minutes: None,
        });
        info.make = Some("Canon".into());
        info.model = Some("Canon EOS R6".into());
        info.gps = Some(vuna_image::Gps {
            latitude: 35.123456,
            longitude: 139.654321,
            altitude: Some(12.0),
        });
        info
    }

    #[test]
    fn facts_are_upright_and_never_say_where() {
        let facts = facts_of(&info());
        assert_eq!(facts.format.as_deref(), Some("JPEG"));
        assert_eq!(facts.size.as_deref(), Some("2.4 MB"));
        // Rotate90 trades the stored width and height.
        assert_eq!(facts.dimensions.as_deref(), Some("3000 × 4000"));
        assert_eq!(facts.taken.as_deref(), Some("2024-05-03 14:22"));
        assert_eq!(facts.camera.as_deref(), Some("Canon EOS R6"));
        let all: String = facts
            .rows()
            .iter()
            .map(|(_, t)| *t)
            .collect::<Vec<_>>()
            .join("|");
        assert!(!all.contains("35.1") && !all.contains("139.6"));
        assert!(
            facts
                .rows()
                .iter()
                .all(|(a, _)| !a.as_str().contains("gps") && !a.as_str().contains("position"))
        );
    }

    #[test]
    fn a_header_without_a_size_leaves_the_row_out() {
        let mut raw = info();
        raw.width = 0;
        raw.taken = None;
        raw.make = None;
        raw.model = None;
        let facts = facts_of(&raw);
        let rows = facts.rows();
        let names: Vec<_> = rows.iter().map(|(a, _)| a.as_str()).collect();
        assert_eq!(names, ["info-format", "info-size"]);
    }

    #[test]
    fn the_make_is_not_said_twice() {
        assert_eq!(
            camera_name(Some("Canon"), Some("Canon EOS")).unwrap(),
            "Canon EOS"
        );
        assert_eq!(
            camera_name(Some("SONY"), Some("ILCE-7M4")).unwrap(),
            "SONY ILCE-7M4"
        );
        assert_eq!(camera_name(None, Some("Pixel 8")).unwrap(), "Pixel 8");
        assert_eq!(camera_name(Some(" "), None), None);
    }
}
