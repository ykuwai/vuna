//! Waking the UI thread from worker threads and from mpv's callbacks.

mod video;

pub(crate) use video::VideoRedraw;

use crate::AppWindow;
use std::sync::atomic::{AtomicBool, Ordering};

/// Asks the window for a refresh (`sync-tick`) from a worker thread.
pub(crate) fn tick(ui: &slint::Weak<AppWindow>) {
    let ui = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui.upgrade() {
            ui.invoke_sync_tick();
        }
    });
}

/// Like [`tick`], but only the first call since the flag was last cleared (by `App::sync`)
/// schedules a refresh, however many changes come in.
pub(crate) fn tick_if_clean(dirty: &AtomicBool, ui: &slint::Weak<AppWindow>) {
    if !dirty.swap(true, Ordering::AcqRel) {
        tick(ui);
    }
}
