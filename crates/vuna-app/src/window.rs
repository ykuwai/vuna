//! One window of the app (D-062): its `AppWindow`, its `App`, and everything wired between
//! them: the video under the controls, the raw window events, the callbacks of the UI. Every
//! window, the first one too, is built here.

mod callbacks;
mod events;
mod prefs;
mod video;

use crate::app::App;
use crate::windows::{Entry, Shared, WindowId};
use crate::{AppWindow, appearance, resize, zoom};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Builds window `id`, not shown yet: its UI, its `App` and all their wiring.
pub fn build(shared: &Rc<Shared>, id: WindowId) -> Result<Entry, slint::PlatformError> {
    let ui = AppWindow::new()?;

    // Player → UI: state changes of any tab are coalesced into one refresh (`sync-tick`).
    let dirty = Arc::new(AtomicBool::new(false));
    let app = Rc::new(RefCell::new(
        App::new(&ui, shared, id, dirty).map_err(slint::PlatformError::Other)?,
    ));
    // Light or dark and the zoom of the other windows, before the window first shows.
    appearance::add_window(&ui);
    zoom::add_window(id, &ui);
    video::sync_tick(&ui, &app);
    let pacer = resize::Pacer::new(ui.as_weak());
    video::wire(&ui, &app, id, &pacer)?;
    events::wire(&ui, &app, id, pacer);
    let controls_timer = events::controls_timer(&app);
    callbacks::wire(&ui, &app);
    events::title_bar(&ui, id);
    prefs::mcp_setup(&ui, shared);
    prefs::wire(&ui, &app, shared);
    callbacks::home_pages(&ui, &app);
    callbacks::history_and_copy(&ui, &app);
    callbacks::menus(&ui, &app);
    app.borrow().refresh_history();
    callbacks::open_queue(&ui, &app);

    Ok(Entry {
        id,
        ui,
        app,
        timers: vec![controls_timer],
    })
}

/// The window has just been shown: its title bar (Windows) and native menus (macOS) follow the
/// theme, the OS's own setting and scale factor are read from it, and the zoom applies.
pub fn ready(entry: &Entry) {
    let (id, weak) = (entry.id, entry.ui.as_weak());
    slint::Timer::single_shot(Duration::ZERO, move || {
        if let Some(ui) = weak.upgrade() {
            appearance::window_ready(&ui);
            zoom::window_ready(id);
        }
    });
}
