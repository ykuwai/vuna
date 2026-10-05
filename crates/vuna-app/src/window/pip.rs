//! The picture in picture callbacks of the UI (`PipState`): the bar's button asks for the small
//! window, and its two buttons give the window back.

use crate::app::App;
use crate::{AppWindow, PipState};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;

pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let state = ui.global::<PipState>();
    on!(app, state.on_toggle, |a| a.toggle_pip());
    on!(app, state.on_leave, |a, pause| a.leave_pip(pause));
}
