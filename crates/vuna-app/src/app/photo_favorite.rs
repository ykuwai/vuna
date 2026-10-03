//! Favorite photos (D-157): the star of the photo viewer, and what the S key, the menus and the
//! selection bar do for a photo.
//!
//! A photo is a favorite like a video is, by its content (the library's `v1` fingerprint), so the
//! star follows the file through a rename or a move. Nothing is fingerprinted to browse: the
//! state of a star is looked up by path, and the fingerprint (a few MB at most) is read only when
//! the user stars a photo, on a worker thread. Taking a star away reads nothing and never touches
//! the file.

use super::menu::MenuAction;
use super::*;
use crate::PhotoState;

/// What the viewer's star shows.
#[derive(Default)]
pub(super) struct State {
    /// The photo whose star is in the window, and whether it is lit.
    shown: Option<(PathBuf, bool)>,
    /// Something changed the favorites since the star was last read.
    stale: bool,
}

impl State {
    /// The favorites changed: the star is read again at the next sync.
    pub(super) fn mark_stale(&mut self) {
        self.stale = true;
    }
}

impl App {
    /// Whether the photo at `path` is a favorite, by path (nothing is read from the file).
    pub(in crate::app) fn is_photo_favorite(&self, path: &Path) -> bool {
        let Some(lib) = &self.library else {
            return false;
        };
        favorite_ids_at(lib, path).is_ok_and(|ids| !ids.is_empty())
    }

    /// The favorite row of a photo's menu, as the photo stands now.
    pub(in crate::app) fn photo_favorite_action(&self, path: &Path) -> MenuAction {
        if self.is_photo_favorite(path) {
            MenuAction::Unfavorite
        } else {
            MenuAction::Favorite
        }
    }

    /// `s` on a photo, and the viewer's star: flips the favorite of the photo on screen.
    pub fn toggle_photo_favorite_current(&mut self) {
        let Some(path) = self.photo_path() else {
            return;
        };
        let on = !self.is_photo_favorite(&path);
        self.set_photos_favorite(vec![path], on);
    }

    /// Stars the photos, or takes the stars away. Starring reads each photo's fingerprint on a
    /// worker and says so when it is done; unstarring is a lookup by path and is done at once.
    pub(in crate::app) fn set_photos_favorite(&mut self, paths: Vec<PathBuf>, on: bool) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        if on {
            // The star lights up now; the worker's answer settles it.
            if self.photo_path().is_some_and(|p| paths.contains(&p)) {
                self.ui().global::<PhotoState>().set_favorite(true);
            }
            self.favorite_picked(
                paths
                    .into_iter()
                    .map(|p| (p, crate::selection::Kind::Photo))
                    .collect(),
            );
            return;
        }
        let result = paths.iter().try_for_each(|path| {
            favorite_ids_at(&lib, path)?
                .iter()
                .try_for_each(|id| lib.set_favorite(id, false))
        });
        self.photo_favorite.mark_stale();
        self.finish_favorite("set_favorite", result.map(|()| false));
        self.sync_photo_favorite();
    }

    /// In `photo_sync`: writes the viewer's star when the photo changed or the favorites did.
    pub(super) fn sync_photo_favorite(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let Some(path) = self.photo_path() else {
            self.photo_favorite.shown = None;
            return;
        };
        let current = self.photo_favorite.shown.as_ref();
        if !self.photo_favorite.stale && current.is_some_and(|(p, _)| *p == path) {
            return;
        }
        self.photo_favorite.stale = false;
        let on = self.is_photo_favorite(&path);
        let state = ui.global::<PhotoState>();
        if state.get_favorite() != on {
            state.set_favorite(on);
        }
        self.photo_favorite.shown = Some((path, on));
    }
}

/// The favorites at `path`, whichever way the path is spelled (the library records canonical
/// paths).
fn favorite_ids_at(lib: &vuna_library::Library, path: &Path) -> vuna_library::Result<Vec<MediaId>> {
    let mut ids = lib.favorites_at(path)?;
    if ids.is_empty() {
        let real = crate::folder::canonical(path);
        if real != path {
            ids = lib.favorites_at(&real)?;
        }
    }
    Ok(ids)
}
