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
    // Back and Forward in the title bar follow the front tab's history.
    ui.set_can_back(app.can_step_history(false));
    ui.set_can_forward(app.can_step_history(true));
    let rows: Vec<TabItem> = app
        .strip_entries()
        .into_iter()
        .map(|e| TabItem {
            id: e.id as i32,
            title: e.title.into(),
            path: e
                .path
                .as_deref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
                .into(),
            active: e.active,
            closing: false,
            kind: if e.photo {
                crate::browse::PHOTO_KIND
            } else {
                crate::browse::kind_code(e.page)
            },
            closable: e.closable,
            playing: e.playing,
            muted: e.muted,
            ..TabItem::default()
        })
        .collect();
    // A tab being dragged that is gone ends the drag before its marks could be kept.
    crate::tabdrive::tabs_changed(app.window, &ui, rows.iter().map(|r| r.id));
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
    for mut row in rows {
        match live_at(row.id) {
            Some(i) if i >= at => {
                if let Some(old) = model.row_data(i) {
                    keep_marks(&old, &mut row);
                    if old != row {
                        model.set_row_data(i, row);
                    }
                }
                at = i + 1;
            }
            // Out of order (a tab was dragged to another place): move the row to its place. It
            // is moved, not opened: it doesn't grow in.
            Some(i) => {
                if let Some(old) = model.row_data(i) {
                    keep_marks(&old, &mut row);
                }
                row.settled = true;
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

/// What a row shows of a tab drag (D-090): the sync of the tabs must not wipe it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Marks {
    pub mode: i32,
    pub offset: f32,
    pub gap: f32,
    pub instant: bool,
}

/// A row that is rewritten keeps what the drag put on it.
fn keep_marks(old: &TabItem, new: &mut TabItem) {
    new.mode = old.mode;
    new.offset = old.offset;
    new.gap = old.gap;
    new.instant = old.instant;
    new.settled = old.settled;
}

/// Gives the rows that are not closing their marks: `marks` is asked for each by its place among
/// them. A row is written only if its marks changed.
pub fn set_marks(ui: &crate::AppWindow, marks: impl FnMut(usize) -> Marks) {
    use slint::Model;
    let current = ui.get_tab_items();
    if let Some(model) = current.as_any().downcast_ref::<VecModel<TabItem>>() {
        set_row_marks(model, marks);
    }
}

fn set_row_marks(model: &VecModel<TabItem>, mut marks: impl FnMut(usize) -> Marks) {
    use slint::Model;
    let mut place = 0;
    for i in 0..model.row_count() {
        let Some(mut row) = model.row_data(i) else {
            continue;
        };
        if row.closing {
            continue;
        }
        let m = marks(place);
        place += 1;
        let now = Marks {
            mode: row.mode,
            offset: row.offset,
            gap: row.gap,
            instant: row.instant,
        };
        if now != m {
            row.mode = m.mode;
            row.offset = m.offset;
            row.gap = m.gap;
            row.instant = m.instant;
            model.set_row_data(i, row);
        }
    }
}

/// The rows that are not closing, in order: (tab id, its row).
pub fn live_rows(ui: &crate::AppWindow) -> Vec<TabItem> {
    use slint::Model;
    ui.get_tab_items().iter().filter(|r| !r.closing).collect()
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
            ..TabItem::default()
        }
    }

    fn marked(model: &VecModel<TabItem>) -> Vec<(i32, i32, f32, f32)> {
        model
            .iter()
            .map(|r| (r.id, r.mode, r.offset, r.gap))
            .collect()
    }

    #[test]
    fn marks_go_to_the_rows_that_are_not_closing_by_their_place() {
        let model = VecModel::from(vec![tab(1, true), tab(2, false), tab(3, false)]);
        reconcile_tabs(&model, vec![tab(1, true), tab(3, false)]);
        // Row 2 is closing: place 1 is row 3.
        let mut asked = Vec::new();
        set_row_marks(&model, |place| {
            asked.push(place);
            Marks {
                mode: place as i32 + 1,
                offset: 10.0,
                gap: 0.0,
                instant: false,
            }
        });
        assert_eq!(asked, [0, 1]);
        assert_eq!(
            marked(&model),
            [(1, 1, 10.0, 0.0), (2, 0, 0.0, 0.0), (3, 2, 10.0, 0.0)]
        );
    }

    #[test]
    fn a_sync_keeps_the_marks_of_a_drag() {
        let model = VecModel::from(vec![tab(1, true), tab(2, false)]);
        set_row_marks(&model, |place| Marks {
            mode: if place == 0 { 1 } else { 0 },
            offset: 42.0,
            gap: 7.0,
            instant: false,
        });
        // The tabs change under the drag (a title, the active tab): the marks stay.
        reconcile_tabs(&model, vec![tab(1, false), tab(2, true)]);
        assert_eq!(marked(&model), [(1, 1, 42.0, 7.0), (2, 0, 42.0, 7.0)]);
        assert!(!model.row_data(0).unwrap().active);
        assert!(model.row_data(1).unwrap().active);
    }

    #[test]
    fn a_tab_moved_to_another_place_does_not_grow_in_again() {
        let model = VecModel::from(vec![tab(1, false), tab(2, false), tab(3, true)]);
        reconcile_tabs(&model, vec![tab(3, true), tab(1, false), tab(2, false)]);
        // The rows the move relocates are made again in their new place, grown already; the one
        // that stayed in the model is as it was.
        assert!(!model.row_data(0).unwrap().settled);
        assert!(model.row_data(1).unwrap().settled);
        assert!(model.row_data(2).unwrap().settled);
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
