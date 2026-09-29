//! Which files leave the window when a carried card is taken out of it (D-046).

use std::path::PathBuf;

use super::App;
use crate::VideoDrag;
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
        if !drag.get_active() || drag.get_section() == super::drop::FROM_OUTSIDE {
            return None;
        }
        let index = usize::try_from(drag.get_index()).ok()?;
        let entry = self.home_entry(drag.get_section(), index)?;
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
