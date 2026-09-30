//! The app's view of removable volumes (D-082): one `vuna_volumes::Monitor` for the process.
//!
//! Every query here is lexical or a pointer copy and safe to call from the UI thread. The worker
//! behind it tells the windows (a sync tick on each) and queues the events for `App` to act on.

#![allow(dead_code)] // The sidebar and the tab behaviour start using this in D-082's follow-up.

use crate::sync::MutexExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use vuna_volumes::{EjectError, Monitor, VolumeEvent, VolumeId, VolumeInfo};

struct State {
    monitor: Monitor,
    /// Events the worker reported that no window has handled yet.
    events: Arc<Mutex<Vec<VolumeEvent>>>,
}

static STATE: OnceLock<State> = OnceLock::new();

/// Starts watching. Call once, on the UI thread, before the first window shows.
pub fn init() {
    STATE.get_or_init(|| {
        let events: Arc<Mutex<Vec<VolumeEvent>>> = Arc::default();
        let queue = Arc::clone(&events);
        let monitor = Monitor::start(vuna_volumes::platform_source(), move |batch| {
            queue.locked().extend(batch);
            let _ = slint::invoke_from_event_loop(|| {
                crate::windows::each_ui(|ui| ui.invoke_sync_tick());
            });
        });
        State { monitor, events }
    });
}

/// The volumes connected now, as of the last report.
pub fn list() -> Arc<Vec<VolumeInfo>> {
    STATE.get().map(|s| s.monitor.volumes()).unwrap_or_default()
}

/// Grows whenever the list was reported; compare with the value a view was built for.
pub fn generation() -> u64 {
    STATE.get().map_or(0, |s| s.monitor.generation())
}

/// The volume `path` is on (lexical, never touches the disk).
pub fn volume_of(path: &Path) -> Option<VolumeInfo> {
    STATE.get()?.monitor.volume_of(path)
}

/// Whether `path` is on a listed removable volume (lexical).
pub fn is_removable_path(path: &Path) -> bool {
    STATE
        .get()
        .is_some_and(|s| s.monitor.is_removable_path(path))
}

/// Whether something that runs without the user asking (search, duplicate detection, Home rows,
/// hover previews, next-up) may read `path`. A removable volume is read only when the user
/// added a folder on it to the sidebar (`saved_roots`); opening a page on it does not count.
pub fn auto_scan_allowed(path: &Path, saved_roots: &[PathBuf]) -> bool {
    !is_removable_path(path) || saved_roots.iter().any(|root| path.starts_with(root))
}

/// Takes the events reported since the last call.
pub fn take_events() -> Vec<VolumeEvent> {
    STATE
        .get()
        .map(|s| std::mem::take(&mut *s.events.locked()))
        .unwrap_or_default()
}

/// Nudges the worker to look now (a window gained focus).
pub fn rescan() {
    if let Some(s) = STATE.get() {
        s.monitor.rescan();
    }
}

/// Asks the OS to eject `id`; `on_done` runs once, on another thread. Release every file the
/// app holds on the volume first (`App::release_volume`).
pub fn eject(id: VolumeId, on_done: impl FnOnce(Result<(), EjectError>) + Send + 'static) {
    match STATE.get() {
        Some(s) => s.monitor.eject(id, on_done),
        None => on_done(Err(EjectError::Unsupported("volumes not started".into()))),
    }
}
