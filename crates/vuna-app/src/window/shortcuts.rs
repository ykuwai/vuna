//! The shortcut sheet's callbacks (D-102): each one forwards to a method of `App`.

use crate::app::App;
use crate::codes::idx;
use crate::{AppWindow, ShortcutState};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;

pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<ShortcutState>();
    on!(app, st.on_filter_edited, |a, _text| a.refresh_shortcuts());
    on!(app, st.on_editing_changed, |a, _editing| a
        .shortcut_cancel());
    on!(app, st.on_add_key, |a, id| a.shortcut_begin(&id, None));
    on!(app, st.on_change_key, |a, id, slot| a
        .shortcut_begin(&id, idx(slot)));
    on!(app, st.on_remove_key, |a, id, slot| {
        if let Some(slot) = idx(slot) {
            a.shortcut_remove(&id, slot);
        }
    });
    on!(app, st.on_reset_row, |a, id| a.shortcut_reset(&id));
    on!(app, st.on_reset_all, |a| a.shortcut_reset_all());
    on!(app, st.on_cancel_capture, |a| a.shortcut_cancel());
    on!(app, st.on_swap, |a| a.shortcut_swap());
    on!(app, st.on_closed, |a| a.shortcut_closed());
    app.borrow().refresh_shortcuts();
}
