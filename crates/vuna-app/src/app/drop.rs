//! Files and folders dragged onto the window. Videos play (the first in a new tab, the rest of
//! the same drop join the queue) or, on a playlist's page, join that playlist; subtitles join
//! the visible video, folders join the sidebar.
//!
//! winit tells us what is being dragged (`HoveredFile`, one event per path) but not where the
//! pointer is, so the whole window is one drop target; the feedback says what will happen.

use super::{App, SUBTITLE_EXTENSIONS, has_extension};
use crate::home::Page;
use crate::{Icons, Strings};
use slint::ComponentHandle;
use slint::winit_030::WinitWindowAccessor;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// winit reports a multi-file drop one file at a time; files this close together are one drop.
const SAME_DROP: Duration = Duration::from_millis(300);

/// A window event about dragged files.
pub enum DropEvent {
    Hovered(PathBuf),
    Cancelled,
    Dropped(PathBuf),
}

#[derive(Default)]
pub struct DropState {
    /// What is being dragged over the window right now.
    hovering: Vec<PathBuf>,
    /// When the last file of the current drop arrived.
    last: Option<Instant>,
    /// Whether this drop already opened a video (the next ones are queued) or showed a folder.
    opened_video: bool,
    showed_folder: bool,
    /// Videos dropped over the sidebar, waiting for its playlist rows to say which one (if any)
    /// is under the pointer (see `settle_sidebar_drop`).
    over_sidebar: Option<Vec<PathBuf>>,
}

/// `VideoDrag.section` for files from another app: no card to draw under the pointer.
pub const FROM_OUTSIDE: i32 = -99;

/// How long the sidebar rows get to notice a drop position before it's read back.
const SETTLE: Duration = Duration::from_millis(80);

/// What to do with one dropped path.
#[derive(Debug, PartialEq, Eq)]
pub enum DropAction {
    /// Keep the folder in the sidebar; `show` opens its page (the first folder of a drop).
    SaveFolder { show: bool },
    /// Open in a new tab (or, for a subtitle, add it to the visible video).
    Open,
    /// Later videos of the same drop.
    Enqueue,
}

/// `opened_video` / `showed_folder`: what earlier paths of the same drop already did.
pub fn drop_action(
    is_dir: bool,
    subtitle: bool,
    opened_video: bool,
    showed_folder: bool,
) -> DropAction {
    if is_dir {
        DropAction::SaveFolder {
            show: !showed_folder && !opened_video,
        }
    } else if opened_video && !subtitle {
        DropAction::Enqueue
    } else {
        DropAction::Open
    }
}

impl App {
    pub fn drop_event(&mut self, event: DropEvent) {
        match event {
            DropEvent::Hovered(path) => {
                if !self.drop.hovering.contains(&path) {
                    self.drop.hovering.push(path);
                }
                self.show_drop_hover();
            }
            DropEvent::Cancelled => {
                self.drop.hovering.clear();
                self.show_drop_hover();
            }
            DropEvent::Dropped(path) => {
                self.drop.hovering.clear();
                self.show_drop_hover();
                let now = Instant::now();
                if self.drop.last.is_none_or(|t| now - t >= SAME_DROP) {
                    self.drop.opened_video = false;
                    self.drop.showed_folder = false;
                }
                self.drop.last = Some(now);
                if self.drop_over_sidebar(&path) {
                    return;
                }
                self.drop_path(path);
            }
        }
    }

    /// Videos dropped on the sidebar may be meant for one of its playlists. winit doesn't say
    /// where a drop lands, so the pointer is asked of the system, handed to the playlist rows
    /// (the same hit test as a card carried in the app, `VideoDrag`), and read back a moment
    /// later. True when `path` waits for that.
    fn drop_over_sidebar(&mut self, path: &Path) -> bool {
        if path.is_dir() || !has_extension(path, crate::VIDEO_EXTENSIONS) {
            return false;
        }
        if let Some(waiting) = &mut self.drop.over_sidebar {
            waiting.push(path.to_path_buf());
            return true;
        }
        let ui = self.ui();
        if ui.get_playlist_count() == 0 {
            return false;
        }
        let scale = f64::from(ui.window().scale_factor());
        let Some((x, y)) = ui
            .window()
            .with_winit_window(|w: &slint::winit_030::winit::window::Window| {
                crate::pointer::in_window(w)
            })
            .flatten()
            .map(|(x, y)| (x / scale, y / scale))
        else {
            return false;
        };
        if x >= f64::from(ui.get_left_inset()) {
            return false;
        }
        self.drop.over_sidebar = Some(vec![path.to_path_buf()]);
        let drag = ui.global::<crate::VideoDrag>();
        drag.set_section(FROM_OUTSIDE);
        drag.set_target(-1);
        drag.set_x(x as f32);
        drag.set_y(y as f32);
        drag.set_active(true);
        let weak = ui.as_weak();
        slint::Timer::single_shot(SETTLE, move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_drop_settled();
            }
        });
        true
    }

    /// The sidebar rows have seen the drop position: into the playlist under it, or, if none,
    /// what a drop anywhere else would do.
    pub fn settle_sidebar_drop(&mut self) {
        let Some(paths) = self.drop.over_sidebar.take() else {
            return;
        };
        let ui = self.ui();
        let drag = ui.global::<crate::VideoDrag>();
        let row = drag.get_target();
        drag.set_active(false);
        drag.set_target(-1);
        let playlist = usize::try_from(row).ok().and_then(|row| {
            self.home
                .lock()
                .unwrap()
                .playlists
                .get(row)
                .map(|p| (p.id, p.name.clone()))
        });
        for path in paths {
            match &playlist {
                Some((id, name)) => self.add_to_playlist_named(*id, name, &path),
                None => self.drop_path(path),
            }
        }
    }

    /// One dropped path, handled as part of the current drop.
    fn drop_path(&mut self, path: PathBuf) {
        let action = drop_action(
            path.is_dir(),
            has_extension(&path, SUBTITLE_EXTENSIONS),
            self.drop.opened_video,
            self.drop.showed_folder,
        );
        // On a playlist's page, dropped videos join that playlist instead of playing.
        if !path.is_dir()
            && has_extension(&path, crate::VIDEO_EXTENSIONS)
            && let Some((id, name)) = self.shown_playlist()
        {
            self.add_to_playlist_named(id, &name, &path);
            return;
        }
        match action {
            DropAction::SaveFolder { show } => {
                self.drop.showed_folder |= show;
                self.drop_folder(&path, show);
            }
            DropAction::Open => {
                if !has_extension(&path, SUBTITLE_EXTENSIONS) {
                    self.drop.opened_video = true;
                }
                self.open_in_new_tab(&path);
            }
            DropAction::Enqueue => self.enqueue(std::slice::from_ref(&path)),
        }
    }

    /// A folder dropped on the window joins the sidebar. On Home the first one's page opens;
    /// over a video (or for the other folders of the drop) a short note confirms it and the
    /// video keeps playing.
    fn drop_folder(&mut self, dir: &Path, show: bool) {
        if let Some(lib) = &self.library
            && let Err(e) = lib.save_folder(dir)
        {
            tracing::warn!("save_folder: {e}");
        }
        if show && self.showing_home {
            self.show_page(Page::Folder(dir.to_path_buf()));
            return;
        }
        let ui = self.ui();
        let text = ui.global::<Strings>().get_folder_added();
        self.flash(ui.global::<Icons>().get_folder(), text);
        self.refresh_history();
    }

    /// The playlist whose page is showing (id, name), if any.
    fn shown_playlist(&self) -> Option<(i64, String)> {
        let Page::Playlist(id) = self.page else {
            return None;
        };
        if !self.showing_home {
            return None;
        }
        let name = self
            .home
            .lock()
            .unwrap()
            .playlists
            .iter()
            .find(|p| p.id == id)?
            .name
            .clone();
        Some((id, name))
    }

    /// The drop overlay: what dropping now would do, and the folders about to join the sidebar.
    fn show_drop_hover(&self) {
        let ui = self.ui();
        let saved: Vec<PathBuf> = self
            .home
            .lock()
            .unwrap()
            .saved
            .iter()
            .map(|(p, _)| p.clone())
            .collect();
        let folders: Vec<&PathBuf> = self.drop.hovering.iter().filter(|p| p.is_dir()).collect();
        let incoming: Vec<slint::SharedString> = folders
            .iter()
            .filter(|p| !saved.contains(p))
            .map(|p| crate::folder::file_name(p).into())
            .collect();
        // 0 play, 1 add folders to the sidebar, 2 open a folder that is already there,
        // 3 add the videos to the playlist on screen.
        let playlist = self.shown_playlist();
        let mode = if !incoming.is_empty() {
            1
        } else if !folders.is_empty() {
            2
        } else if playlist.is_some() {
            3
        } else {
            0
        };
        ui.set_drop_playlist(playlist.map(|(_, n)| n).unwrap_or_default().into());
        ui.set_drop_mode(mode);
        ui.set_drop_folders(slint::ModelRc::new(slint::VecModel::from(incoming)));
        ui.set_drop_hover(!self.drop.hovering.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_video_opens_and_the_rest_queue() {
        assert_eq!(drop_action(false, false, false, false), DropAction::Open);
        assert_eq!(drop_action(false, false, true, false), DropAction::Enqueue);
        // A subtitle always goes to the visible video.
        assert_eq!(drop_action(false, true, true, false), DropAction::Open);
    }

    #[test]
    fn folders_join_the_sidebar_and_the_first_one_opens() {
        assert_eq!(
            drop_action(true, false, false, false),
            DropAction::SaveFolder { show: true }
        );
        assert_eq!(
            drop_action(true, false, false, true),
            DropAction::SaveFolder { show: false }
        );
        // A video of the same drop plays: the folder is only saved.
        assert_eq!(
            drop_action(true, false, true, false),
            DropAction::SaveFolder { show: false }
        );
    }

    #[test]
    fn a_video_after_a_folder_still_opens() {
        // The folder came first in the drop; the video must not go to an empty queue.
        assert_eq!(drop_action(false, false, false, true), DropAction::Open);
    }
}
