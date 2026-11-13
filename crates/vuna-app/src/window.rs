//! One window of the app (D-062): its `AppWindow`, its `App`, and everything wired between
//! them: the video under the controls, the raw window events, the callbacks of the UI. Every
//! window, the first one too, is built here.

/// Registers a UI callback that runs `body` with the window's `App` borrowed (`on!` mutably,
/// `on_ref!` shared): `on!(app, ui.on_toggle_fullscreen, |a| a.toggle_fullscreen())`. The names
/// before the body are the callback's own arguments.
macro_rules! on {
    ($app:expr, $ui:ident . $reg:ident, |$a:ident $(, $arg:pat_param)*| $body:expr) => {{
        let app = $app.clone();
        $ui.$reg(move |$($arg),*| {
            let mut guard = app.borrow_mut();
            let $a = &mut *guard;
            $body
        })
    }};
}

/// Like `on!`, for callbacks that only read the `App`.
macro_rules! on_ref {
    ($app:expr, $ui:ident . $reg:ident, |$a:ident $(, $arg:pat_param)*| $body:expr) => {{
        let app = $app.clone();
        $ui.$reg(move |$($arg),*| {
            let guard = app.borrow();
            let $a = &*guard;
            $body
        })
    }};
}

mod appmenu;
pub(crate) mod callbacks;
mod cast;
mod events;
mod navhistory;
mod photoview;
mod pip;
mod prefs;
mod shortcuts;
mod speech;
mod video;
mod videoactions;

use crate::app::App;
use crate::windows::{Entry, Shared, WindowId};
use crate::{AppWindow, appearance, resize, zoom};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Builds window `id`, not shown yet: its UI, its `App` and all their wiring. `with_home`: it
/// starts with a Home tab (D-088).
pub fn build(
    shared: &Rc<Shared>,
    id: WindowId,
    with_home: bool,
) -> Result<Entry, slint::PlatformError> {
    let ui = AppWindow::new()?;
    crate::language::select_once(&shared.prefs.borrow().language);
    crate::edit_host::sync_features(&ui);

    // Player → UI: state changes of any tab are coalesced into one refresh (`sync-tick`).
    let dirty = Arc::new(AtomicBool::new(false));
    let app = Rc::new(RefCell::new(
        App::new(&ui, shared, id, dirty, with_home).map_err(slint::PlatformError::Other)?,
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
    photoview::wire(&ui, &app);
    pip::wire(&ui, &app);
    cast::wire(&ui, &app);
    speech::wire(&ui, &app);
    videoactions::wire(&ui, &app);
    crate::edit_host::wire_video_edit(&ui, &app);
    crate::edit_host::wire_photo_edit(&ui, &app);
    events::title_bar(&ui, id);
    prefs::mcp_setup(&ui, shared);
    prefs::wire(&ui, &app, shared);
    shortcuts::wire(&ui, &app);
    callbacks::home_pages(&ui, &app);
    crate::view::shuffle_fade::set_timing(&ui);
    callbacks::history_and_copy(&ui, &app);
    callbacks::menus(&ui, &app);
    appmenu::wire(&ui, &app);
    navhistory::wire(&ui, &app);
    crate::rail_peek::wire(&ui, &app);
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
