//! Coming back to a folder page from the video that was opened from it: the page is
//! shown calmly, the card that was playing gets a quiet ring, and the page scrolls by as little
//! as it takes to bring that card into view (never to the top). The ring fades by itself after
//! a few seconds, or on the first pointer on a card or click (see `ui/justifiedgrid.slint`).

use super::photo_grid::key_of;
use crate::app::App;
use crate::photo::glide::reveal;
use crate::sync::MutexExt;
use crate::{AppWindow, ListFocus};
use slint::ComponentHandle;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Room kept around the card when it is scrolled to.
const MARGIN: f32 = 16.0;
/// What the grid's window position is rounded down to (see `above-step` in the grid), which the
/// card must stay clear of to be surely in view.
const GRID_STEP: f32 = 24.0;
/// The page puts its saved scroll position back a moment after it is shown (see `restore` in
/// `ui/start.slint`); the card is looked for only after that.
const AFTER_RESTORE: Duration = Duration::from_millis(140);
/// How long a page just shown again keeps its cards still, whatever its list does.
pub const CALM: Duration = Duration::from_millis(1500);

/// The video tab in front is about to give way to a page: its file is the card to mark when the
/// page comes back, and the page's cards stay still for a while.
pub(crate) fn remember(app: &App, playing: Option<PathBuf>) {
    // A tab with no file (it was just emptied) does not take back what was remembered for it.
    if playing.is_some() {
        *app.view.return_focus.borrow_mut() = playing;
        app.view.return_focus_at.set(None);
    }
    app.view
        .photos
        .borrow_mut()
        .section
        .hold_still(Instant::now() + CALM);
}

/// Gives up the card to mark (the page came back some other way).
pub(crate) fn forget(app: &App) {
    *app.view.return_focus.borrow_mut() = None;
    app.view.return_focus_at.set(None);
}

/// Marks the card once the page's list and layout are there. Runs on every sync and layout; costs
/// nothing when there is nothing to mark.
pub(crate) fn apply(app: &App) {
    let Some(path) = app.view.return_focus.borrow().clone() else {
        return;
    };
    if !app.showing_home || app.view.pending_scroll.get().is_some() {
        return;
    }
    if !matches!(&app.page, crate::home::Page::Folder(_)) {
        forget(app);
        return;
    }
    let loaded = app.home.locked().page == app.page
        && app.view.home_applied_page.borrow().as_ref() == Some(&app.page);
    // The grid has told its width and window, so the cards have places.
    let placed = app
        .view
        .photos
        .borrow()
        .section
        .place_of(&key_of(&path))
        .is_some();
    if !loaded || !placed {
        return;
    }
    let now = Instant::now();
    match app.view.return_focus_at.get() {
        None => {
            app.view.return_focus_at.set(Some(now + AFTER_RESTORE));
            let weak = app.ui.clone();
            slint::Timer::single_shot(AFTER_RESTORE + Duration::from_millis(10), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_sync_tick();
                }
            });
        }
        Some(at) if now >= at => {
            forget(app);
            show(app, &app.ui(), &path);
        }
        Some(_) => {}
    }
}

/// The card of `path` gets the ring, and the page scrolls to it if it is out of view.
fn show(app: &App, ui: &AppWindow, path: &std::path::Path) {
    if !app.showing_home {
        return;
    }
    let row = {
        let home = app.home.locked();
        if home.page != app.page {
            return;
        }
        let hidden = home.page_videos.iter().filter(|e| e.not_interested).count();
        let shown = home.page_videos.len() - hidden;
        home.page_videos
            .iter()
            .take(shown)
            .position(|e| e.path == path)
    };
    let Some(row) = row else { return };
    let place = app.view.photos.borrow().section.place_of(&key_of(path));
    let Some((rect, above, height)) = place else {
        return;
    };
    let by = reveal(
        rect.y,
        rect.y + rect.h + rect.below,
        above + GRID_STEP,
        (height - GRID_STEP).max(0.0),
        MARGIN,
    );
    if by != 0.0 {
        ui.set_home_scroll(ui.get_home_scroll() - by);
    }
    let focus = ui.global::<ListFocus>();
    focus.set_index(row as i32);
    focus.set_on(true);
}
