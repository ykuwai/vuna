//! The callbacks of play on a device (`CastState`): the list of devices, the stop buttons, the
//! question before the first send and the setting.

use crate::app::App;
use crate::{AppWindow, CastState};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;

pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let state = ui.global::<CastState>();
    state.set_enabled(app.borrow().cast_enabled());
    // The list opening and closing may be told while the window is in the middle of something
    // else; the sync sees to the search then (see `App::cast_sync`).
    let a = app.clone();
    state.on_shown_changed(move |open| {
        if let Ok(mut a) = a.try_borrow_mut() {
            a.cast_popup_changed(open);
        }
    });
    on!(app, state.on_pick, |a, id| a.cast_pick(id.as_str()));
    on!(app, state.on_stop, |a| a.cast_stop());
    on!(app, state.on_consent_agree, |a| a.cast_consent(true));
    on!(app, state.on_consent_cancel, |a| a.cast_consent(false));
    on!(app, state.on_toggle_enabled, |a| {
        let on = !a.cast_enabled();
        a.set_cast_enabled(on);
    });
}
