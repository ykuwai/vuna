//! What the editor's tests share: an editor on a video that is not there, and one on a
//! temporary video whose edit is remembered next to it.

use super::{EDITS_FILE, Editor, Load};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vuna_videoedit::{CancelFlag, EditStore};

/// An editor on `path`, `duration` seconds long, whose index is still being read.
pub(super) fn editor_on(path: impl Into<PathBuf>, duration: f64) -> Editor {
    let load = (Arc::new(Mutex::new(Load::Reading)), CancelFlag::new());
    Editor::with_load(1, path.into(), duration, None, load)
}

/// An editor on a minute of a video that is not there.
pub(super) fn editor() -> Editor {
    editor_on("/nowhere/clip.mp4", 60.0)
}

/// An editor on a real (temporary) video in `dir`, `duration` seconds long, whose edit is
/// remembered in `dir` (saved at once by `flush`, never by the debounce).
pub(super) fn remembering_for(dir: &Path, duration: f64) -> (Editor, PathBuf) {
    let video = dir.join("clip.mp4");
    std::fs::write(&video, b"video").unwrap();
    let store: &'static EditStore = Box::leak(Box::new(EditStore::with_debounce(
        dir.join("data").join(EDITS_FILE),
        Duration::from_secs(3600),
    )));
    let mut e = editor_on(video.clone(), duration);
    e.store = Some(store);
    (e, video)
}

/// [`remembering_for`] a minute long.
pub(super) fn remembering(dir: &Path) -> (Editor, PathBuf) {
    remembering_for(dir, 60.0)
}
