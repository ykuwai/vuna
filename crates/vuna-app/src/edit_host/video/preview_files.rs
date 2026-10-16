//! The preview's mix files (`mix-<pid>-<n>.wav` in the cache, see `sound.rs`): removed when they
//! are of no use any more, also when the player still holds one open (Windows refuses to delete
//! a file mpv has open until it has let it go: `cleanup::DeferredDeletes` tries again on later
//! syncs), and the ones a crashed or killed vuna left behind are swept at start and at quit
//! (`cleanup::sweep_preview_dir`).

use crate::sync::MutexExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use vuna_videoedit::cleanup::{DeferredDeletes, sweep_preview_dir};

/// Files that could not be removed yet, tried again on every sync of a window with an editor.
static LATER: LazyLock<Mutex<DeferredDeletes>> = LazyLock::new(Mutex::default);

/// Removes `path` now, or later when it cannot be removed yet.
pub(super) fn remove(path: PathBuf) {
    LATER.locked().remove(path);
}

/// Tries the waiting removals again (cheap when none wait).
pub(super) fn retry() {
    let mut later = LATER.locked();
    if !later.pending().is_empty() {
        later.retry();
    }
}

/// Whether `path` waits to be removed (for tests).
#[cfg(test)]
pub(super) fn waiting(path: &Path) -> bool {
    LATER.locked().is_pending(path)
}

/// Removes the mix files earlier runs left in `dir` (now, on this thread: at quit).
pub(super) fn sweep(dir: &Path) {
    match sweep_preview_dir(dir) {
        Ok(0) => {}
        Ok(n) => tracing::info!("removed {n} preview mix file(s) left by an earlier run"),
        Err(e) => tracing::warn!("preview mixes not swept: {e}"),
    }
}

/// Sweeps the preview folder on a worker thread (at start).
pub(super) fn sweep_at_start(dir: PathBuf) {
    crate::spawn::named("vuna-edit-mix-sweep", move || sweep(&dir));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_cannot_go_yet_is_tried_again_later() {
        let dir = tempfile::tempdir().unwrap();
        // A folder in the place of the file stands for one the player still holds.
        let held = dir.path().join("mix-1-1.wav");
        std::fs::create_dir(&held).unwrap();
        remove(held.clone());
        assert!(waiting(&held));
        retry();
        assert!(waiting(&held), "still held");
        // Let go: the next sync removes it.
        std::fs::remove_dir(&held).unwrap();
        std::fs::write(&held, b"RIFF").unwrap();
        retry();
        assert!(!held.exists());
        assert!(!waiting(&held));
        // A file that is there goes at once.
        let free = dir.path().join("mix-1-2.wav");
        std::fs::write(&free, b"RIFF").unwrap();
        remove(free.clone());
        assert!(!free.exists());
        assert!(!waiting(&free));
    }
}
