//! The title bar's tabs.

use crate::app::App;
use crate::{TabItem, Theme};
use slint::ComponentHandle;
use slint::{ModelRc, VecModel};
use std::time::Duration;

/// Extra time a closed tab's row stays after its animation, so it is gone for sure (a row
/// removed while still a pixel wide would make its neighbours jump).
const TAB_REMOVE_SLACK: Duration = Duration::from_millis(60);

/// The title bar's tabs. Rows are matched by tab id rather than position: a closed tab keeps
/// its row (`closing`) while it shrinks away and its neighbours slide into the gap, and only
/// then is the row removed. `set_model` would instead relabel the rows after it and drop the
/// last one, animating the wrong tab.
pub(super) fn sync_tabs(app: &App) {
    use slint::Model;
    let ui = app.ui();
    let rows: Vec<TabItem> = app
        .strip_entries()
        .into_iter()
        .map(|e| TabItem {
            id: e.id as i32,
            title: e.title.into(),
            active: e.active,
            closing: false,
            kind: crate::browse::kind_code(e.page),
            closable: e.closable,
            playing: e.playing,
            muted: e.muted,
        })
        .collect();
    let count = rows.len() as i32;
    let current = ui.get_tab_items();
    let Some(model) = current.as_any().downcast_ref::<VecModel<TabItem>>() else {
        ui.set_tab_items(ModelRc::new(VecModel::from(rows)));
        ui.set_tab_count(count);
        return;
    };
    let closed = reconcile_tabs(model, rows);
    if ui.get_tab_count() != count {
        ui.set_tab_count(count);
    }
    let active_row = model
        .iter()
        .position(|r| r.active && !r.closing)
        .map_or(-1, |i| i as i32);
    if ui.get_tab_active_row() != active_row {
        ui.set_tab_active_row(active_row);
    }
    if closed.is_empty() {
        return;
    }
    let motion = Duration::from_millis(ui.global::<Theme>().get_tab_motion().max(0) as u64);
    let weak = ui.as_weak();
    let pointer = app.pointer.clone();
    slint::Timer::single_shot(motion + TAB_REMOVE_SLACK, move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let current = ui.get_tab_items();
        if let Some(model) = current.as_any().downcast_ref::<VecModel<TabItem>>() {
            for id in closed {
                remove_closed_tab(model, id);
            }
        }
        // The tabs slid under a pointer that didn't move; Slint only updates hover on pointer
        // events. Replay the pointer's position so the tab now under it shows its close button
        // (closing tabs in a row with the pointer, like in Chrome).
        if let Some(position) = pointer.get() {
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
        }
    });
}

/// Brings the strip's rows up to `rows` (the open tabs, in order). Rows whose tab is gone are
/// marked `closing` in place; the ids of newly closing rows are returned so the caller can
/// remove them once they have shrunk away. New tabs are inserted where they belong.
fn reconcile_tabs(model: &VecModel<TabItem>, rows: Vec<TabItem>) -> Vec<i32> {
    use slint::Model;
    let mut closed = Vec::new();
    for i in 0..model.row_count() {
        let Some(mut row) = model.row_data(i) else {
            continue;
        };
        if !row.closing && !rows.iter().any(|r| r.id == row.id) {
            row.closing = true;
            closed.push(row.id);
            model.set_row_data(i, row);
        }
    }
    // Live rows (never the closing ones: an emptied tab can be reused under the same id while
    // its old row is still shrinking) are updated in place, in order.
    let live_at = |id: i32| {
        (0..model.row_count())
            .find(|&i| model.row_data(i).is_some_and(|r| !r.closing && r.id == id))
    };
    let mut at = 0;
    for row in rows {
        match live_at(row.id) {
            Some(i) if i >= at => {
                if model.row_data(i).as_ref() != Some(&row) {
                    model.set_row_data(i, row);
                }
                at = i + 1;
            }
            // Out of order (tabs don't move today): move the row to its place.
            Some(i) => {
                model.remove(i);
                model.insert(at - 1, row);
            }
            None => {
                model.insert(at, row);
                at += 1;
            }
        }
    }
    closed
}

/// Drops a closed tab's row once it has finished shrinking.
fn remove_closed_tab(model: &VecModel<TabItem>, id: i32) {
    use slint::Model;
    if let Some(i) =
        (0..model.row_count()).find(|&i| model.row_data(i).is_some_and(|r| r.closing && r.id == id))
    {
        model.remove(i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;

    fn tab(id: i32, active: bool) -> TabItem {
        TabItem {
            id,
            title: format!("tab {id}").into(),
            active,
            closing: false,
            kind: 0,
            closable: true,
            playing: false,
            muted: false,
        }
    }

    fn rows(model: &VecModel<TabItem>) -> Vec<(i32, bool)> {
        model.iter().map(|r| (r.id, r.closing)).collect()
    }

    #[test]
    fn closing_a_middle_tab_marks_that_row() {
        let model = VecModel::from(vec![tab(1, false), tab(2, true), tab(3, false)]);
        let closed = reconcile_tabs(&model, vec![tab(1, false), tab(3, true)]);
        assert_eq!(closed, vec![2]);
        assert_eq!(rows(&model), vec![(1, false), (2, true), (3, false)]);
        assert!(model.row_data(2).unwrap().active);
        // Syncing again changes nothing and closes nothing new.
        let closed = reconcile_tabs(&model, vec![tab(1, false), tab(3, true)]);
        assert!(closed.is_empty());
        assert_eq!(rows(&model), vec![(1, false), (2, true), (3, false)]);
        remove_closed_tab(&model, 2);
        assert_eq!(rows(&model), vec![(1, false), (3, false)]);
    }

    #[test]
    fn new_tabs_are_inserted_in_order() {
        let model = VecModel::from(vec![tab(1, true)]);
        reconcile_tabs(&model, vec![tab(1, false), tab(4, true)]);
        reconcile_tabs(&model, vec![tab(5, true), tab(1, false), tab(4, false)]);
        assert_eq!(rows(&model), vec![(5, false), (1, false), (4, false)]);
    }

    #[test]
    fn a_reused_id_gets_a_new_row_while_the_old_one_shrinks() {
        // The last tab is closed (its row shrinks away) and, before the row is gone, a video
        // opens in the same, emptied tab.
        let model = VecModel::from(vec![tab(1, true)]);
        assert_eq!(reconcile_tabs(&model, vec![]), vec![1]);
        assert!(reconcile_tabs(&model, vec![tab(1, true)]).is_empty());
        assert_eq!(rows(&model), vec![(1, false), (1, true)]);
        remove_closed_tab(&model, 1);
        assert_eq!(rows(&model), vec![(1, false)]);
    }

    #[test]
    fn rows_out_of_order_are_moved() {
        let model = VecModel::from(vec![tab(1, false), tab(2, false), tab(3, true)]);
        reconcile_tabs(&model, vec![tab(3, true), tab(1, false), tab(2, false)]);
        assert_eq!(rows(&model), vec![(3, false), (1, false), (2, false)]);
    }
}
