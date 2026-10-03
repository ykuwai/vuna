//! Back and Forward in the title bar: a click steps through the pages of the browse tab, and a
//! long press or a right click lists the pages on that side to jump to.

use crate::AppMenuRow;
use crate::AppWindow;
use crate::app::App;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

fn row(title: &str) -> AppMenuRow {
    AppMenuRow {
        label: title.into(),
        hint: "".into(),
        enabled: true,
        checked: false,
        separator: false,
        submenu: false,
    }
}

pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    // The history indices the rows on show stand for.
    let shown = Rc::new(RefCell::new(Vec::<usize>::new()));

    on!(app, ui.on_history_step, |a, forward| {
        a.history_step(forward);
    });

    let (weak, a, s) = (ui.as_weak(), app.clone(), shown.clone());
    ui.on_history_list(move |forward| {
        let Some(ui) = weak.upgrade() else { return };
        let Ok(app) = a.try_borrow() else { return };
        let trail = app.history_trail(forward);
        let rows: Vec<AppMenuRow> = trail.iter().map(|(_, title)| row(title)).collect();
        *s.borrow_mut() = trail.into_iter().map(|(i, _)| i).collect();
        ui.set_history_rows(ModelRc::new(VecModel::from(rows)));
    });

    let a = app.clone();
    ui.on_history_pick(move |row| {
        let Some(index) = usize::try_from(row)
            .ok()
            .and_then(|r| shown.borrow().get(r).copied())
        else {
            return;
        };
        if let Ok(mut app) = a.try_borrow_mut() {
            app.history_jump(index);
        }
    });
}
