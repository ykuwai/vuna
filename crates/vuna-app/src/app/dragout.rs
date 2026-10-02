//! Which files leave the window when a carried card is taken out of it (D-046).

use std::path::PathBuf;

use super::App;
use crate::VideoDrag;
use crate::codes::Section;
use slint::ComponentHandle;

/// What the OS drag takes along.
pub struct Carried {
    pub paths: Vec<PathBuf>,
    /// The card's thumbnail (a PNG file), used as the drag image.
    pub thumbnail: Option<PathBuf>,
}

impl App {
    /// The card that is being carried in the app (`VideoDrag`) as a file to drag out, if it is
    /// a video card of ours: files dropped in from another app have no card, and a video that
    /// is gone from disk has nothing to hand over.
    pub fn carried_files(&self) -> Option<Carried> {
        let ui = self.ui();
        let drag = ui.global::<VideoDrag>();
        if !drag.get_active() {
            return None;
        }
        let index = usize::try_from(drag.get_index()).ok()?;
        let section = Section::from_i32(drag.get_section())?;
        let entry = self.home_entry(section, index)?;
        // One of several picked cards: all the picked files go along.
        if section == Section::PageGrid
            && let Some(paths) = self.carried_selection(&entry.path)
            && !paths.is_empty()
        {
            return Some(Carried {
                thumbnail: entry.thumbnail.clone().filter(|p| p.is_file()),
                paths,
            });
        }
        entry.path.is_file().then(|| Carried {
            thumbnail: entry.thumbnail.clone().filter(|p| p.is_file()),
            paths: vec![entry.path],
        })
    }

    /// The card is no longer carried in the app (the OS drag took over): nothing plays and
    /// nothing is added anywhere.
    pub fn end_carry(&self) {
        let ui = self.ui();
        let drag = ui.global::<VideoDrag>();
        drag.set_active(false);
        drag.set_target(-1);
    }
}
