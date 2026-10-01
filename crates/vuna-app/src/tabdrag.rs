//! A tab dragged out of the strip (D-089): where it was let go (over another window's tab strip,
//! it joins that window), where it goes in that strip, and the pointer shape while it is
//! carried. Everything here is plain data in physical screen pixels, so it can be tested
//! without a window.

use crate::AppWindow;
use crate::windows::WindowId;
use slint::ComponentHandle;
use slint::winit_030::{WinitWindowAccessor, winit};
use std::cell::RefCell;
use std::collections::HashMap;
use winit::window::CursorIcon;

/// A rectangle in physical screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Rect { x, y, w, h }
    }

    /// Whether the point is inside (the right and bottom edges are outside).
    pub fn contains(&self, (px, py): (f64, f64)) -> bool {
        self.w > 0.0
            && self.h > 0.0
            && px >= self.x
            && px < self.x + self.w
            && py >= self.y
            && py < self.y + self.h
    }
}

/// A window that a tab could be let go over.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub id: WindowId,
    /// The whole client area: a window in front of another hides its strip.
    pub outer: Rect,
    /// The tab strip, without the window buttons. Empty when the window has none (full screen).
    pub strip: Rect,
    /// Where the first tab begins, from the window's left edge.
    pub tabs_left: f64,
    /// The width of one tab slot.
    pub slot: f64,
    pub tabs: usize,
}

/// The strip of window `window` that the tab joins, at position `index` among its tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    pub window: WindowId,
    pub index: usize,
}

/// Which strip the pointer at `point` is over. `windows` are the open windows from the front
/// one to the back one (minimized ones left out). The front-most window under the pointer
/// decides: its strip is a hit unless it is `source` (the window the tab comes from), and a
/// window in front covers the strip of one behind it.
pub fn hit_test(point: (f64, f64), windows: &[Candidate], source: WindowId) -> Option<Hit> {
    let front = windows.iter().find(|w| w.outer.contains(point))?;
    if front.id == source || !front.strip.contains(point) {
        return None;
    }
    Some(Hit {
        window: front.id,
        index: insertion_index(
            point.0 - front.outer.x - front.tabs_left,
            front.slot,
            front.tabs,
        ),
    })
}

/// The place among `tabs` tabs of `slot` width that the pointer, `x` from the first tab's left
/// edge, is nearest to: 0 before the first, `tabs` after the last.
pub fn insertion_index(x: f64, slot: f64, tabs: usize) -> usize {
    if slot <= 0.0 || x <= 0.0 {
        return 0;
    }
    (((x / slot) + 0.5).floor() as usize).min(tabs)
}

/// The strip number a tab inserted at position `at` gets, given the numbers of the other tabs
/// in strip order and `next`, the number that goes past the last one. The caller adds one to
/// every number that is the result or above it, so the order of the others is kept.
pub fn seq_for_insert(others: &[u64], at: usize, next: u64) -> u64 {
    others.get(at).copied().unwrap_or(next)
}

/// Whether a tab may leave its window for a new one: not the only tab, which would only clone
/// it (and closing it first would end the app before the new window opened, D-088). Over
/// another window's strip the only tab may still go: the window closes, the app stays.
pub fn can_open_new_window(tabs_in_window: usize) -> bool {
    tabs_in_window >= 2
}

/// What the pointer shape should become.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorChange {
    Grabbing,
    Default,
}

impl CursorChange {
    pub fn icon(self) -> CursorIcon {
        match self {
            CursorChange::Grabbing => CursorIcon::Grabbing,
            CursorChange::Default => CursorIcon::Default,
        }
    }
}

/// Whether a tab is being carried past the point where letting go takes it elsewhere. The
/// pointer shape follows it, set by us and not by Slint's `mouse-cursor` (which Slint only
/// recomputes on pointer events, so it stuck once the pointer was over another window).
/// Every call is safe to repeat, so the several ways out of a drag (release, the tab coming
/// back, the window losing the pointer, the tab going away) can all reset it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TearCursor {
    #[default]
    Idle,
    Dragging,
}

impl TearCursor {
    /// The drag is past the threshold (`true`) or not (`false`). Returns the change to make,
    /// if any.
    pub fn set(&mut self, dragging: bool) -> Option<CursorChange> {
        match (*self, dragging) {
            (TearCursor::Idle, true) => {
                *self = TearCursor::Dragging;
                Some(CursorChange::Grabbing)
            }
            (TearCursor::Dragging, false) => {
                *self = TearCursor::Idle;
                Some(CursorChange::Default)
            }
            _ => None,
        }
    }
}

thread_local! {
    static CURSORS: RefCell<HashMap<WindowId, TearCursor>> = RefCell::default();
}

/// Updates window `id`'s state; the change to make to its pointer shape, if any.
pub fn set_dragging(id: WindowId, dragging: bool) -> Option<CursorChange> {
    CURSORS.with(|c| c.borrow_mut().entry(id).or_default().set(dragging))
}

/// The window is gone.
pub fn forget(id: WindowId) {
    CURSORS.with(|c| c.borrow_mut().remove(&id));
}

/// Sets the pointer shape of `window` if `change` asks for it.
pub fn apply_cursor(window: &slint::Window, change: Option<CursorChange>) {
    if let Some(change) = change {
        window.with_winit_window(|w: &winit::window::Window| w.set_cursor(change.icon()));
    }
}

/// The drag is over (let go, cancelled, the tab gone): the pointer shape goes back at once, and
/// on the next turn of the event loop Slint is told where the pointer is, since the window may
/// have seen no pointer event for a while (while the tab was carried over another window).
/// `pointer` is where it was last, in logical pixels, if it was inside.
pub fn finish(ui: &AppWindow, id: WindowId, pointer: Option<slint::LogicalPosition>) {
    apply_cursor(ui.window(), set_dragging(id, false));
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        let Some(ui) = weak.upgrade() else { return };
        let event = match pointer {
            Some(position) => slint::platform::WindowEvent::PointerMoved { position },
            None => slint::platform::WindowEvent::PointerExited,
        };
        ui.window().dispatch_event(event);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1000 x 600 window at (x, y) with a 36 px strip that stops 100 px short of the right
    /// edge (the window buttons), tabs starting 6 px in, 120 px wide.
    fn window(id: WindowId, x: f64, y: f64, tabs: usize, scale: f64) -> Candidate {
        Candidate {
            id,
            outer: Rect::new(x, y, 1000.0 * scale, 600.0 * scale),
            strip: Rect::new(x, y, 900.0 * scale, 36.0 * scale),
            tabs_left: 6.0 * scale,
            slot: 120.0 * scale,
            tabs,
        }
    }

    #[test]
    fn over_another_windows_strip_joins_it() {
        let windows = [
            window(1, 0.0, 0.0, 3, 1.0),
            window(2, 1200.0, 100.0, 3, 1.0),
        ];
        let hit = hit_test((1300.0, 110.0), &windows, 1);
        assert_eq!(
            hit,
            Some(Hit {
                window: 2,
                index: 1
            })
        );
    }

    #[test]
    fn the_source_window_is_never_a_target() {
        let windows = [
            window(1, 0.0, 0.0, 3, 1.0),
            window(2, 1200.0, 100.0, 3, 1.0),
        ];
        assert_eq!(hit_test((300.0, 10.0), &windows, 1), None);
    }

    #[test]
    fn outside_every_window_or_below_the_strip_is_no_hit() {
        let windows = [
            window(1, 0.0, 0.0, 3, 1.0),
            window(2, 1200.0, 100.0, 3, 1.0),
        ];
        assert_eq!(hit_test((1100.0, 300.0), &windows, 1), None);
        // Over window 2 but below its strip.
        assert_eq!(hit_test((1500.0, 200.0), &windows, 1), None);
        assert_eq!(hit_test((3000.0, 3000.0), &windows, 1), None);
        assert_eq!(hit_test((0.0, 0.0), &[], 1), None);
    }

    #[test]
    fn the_window_buttons_are_not_the_strip() {
        let windows = [window(2, 1200.0, 100.0, 3, 1.0)];
        // x 1200 + 900 = 2100 is where the buttons begin.
        assert!(hit_test((2099.0, 110.0), &windows, 1).is_some());
        assert_eq!(hit_test((2100.0, 110.0), &windows, 1), None);
        assert_eq!(hit_test((2150.0, 110.0), &windows, 1), None);
    }

    #[test]
    fn negative_coordinates_work() {
        // A window left of the main screen.
        let windows = [window(2, -1100.0, -50.0, 2, 1.0)];
        let hit = hit_test((-1000.0, -40.0), &windows, 1);
        assert_eq!(
            hit,
            Some(Hit {
                window: 2,
                index: 1
            })
        );
        assert_eq!(hit_test((-1101.0, -40.0), &windows, 1), None);
    }

    #[test]
    fn the_window_in_front_wins() {
        // Two windows on top of each other; `windows` lists the front one first.
        let front = window(3, 100.0, 0.0, 1, 1.0);
        let back = window(2, 0.0, 0.0, 5, 1.0);
        let hit = hit_test((200.0, 10.0), &[front.clone(), back.clone()], 1);
        assert_eq!(
            hit,
            Some(Hit {
                window: 3,
                index: 1
            })
        );
        // The other way round, the other window.
        let hit = hit_test((200.0, 10.0), &[back, front], 1);
        assert_eq!(hit.map(|h| h.window), Some(2));
    }

    #[test]
    fn a_window_in_front_covers_the_strip_behind_it() {
        // A full screen window (no strip) in front of another window's strip.
        let front = Candidate {
            strip: Rect::default(),
            ..window(3, 0.0, 0.0, 1, 1.0)
        };
        let back = window(2, 0.0, 0.0, 5, 1.0);
        assert_eq!(hit_test((300.0, 10.0), &[front, back], 1), None);
    }

    #[test]
    fn the_source_in_front_covers_a_strip_behind_it() {
        let source = window(1, 0.0, 20.0, 2, 1.0);
        let back = window(2, 0.0, 0.0, 5, 1.0);
        assert_eq!(hit_test((300.0, 25.0), &[source, back], 1), None);
    }

    #[test]
    fn zoom_and_scale_widen_the_strip() {
        // 150 percent overall (OS scale times zoom): the strip is 54 px tall.
        let windows = [window(2, 0.0, 0.0, 3, 1.5)];
        assert!(hit_test((100.0, 50.0), &windows, 1).is_some());
        assert_eq!(hit_test((100.0, 54.0), &windows, 1), None);
        // Slots are 180 px wide, the first starting 9 px in: x 9 + 180 is the first boundary,
        // x 9 + 90 the middle of the first slot.
        let at = |x: f64| hit_test((x, 10.0), &windows, 1).map(|h| h.index);
        assert_eq!(at(9.0 + 80.0), Some(0));
        assert_eq!(at(9.0 + 100.0), Some(1));
        assert_eq!(at(9.0 + 270.0), Some(2));
    }

    #[test]
    fn the_index_is_the_nearest_gap_between_tabs() {
        assert_eq!(insertion_index(-50.0, 100.0, 3), 0);
        assert_eq!(insertion_index(0.0, 100.0, 3), 0);
        assert_eq!(insertion_index(49.0, 100.0, 3), 0);
        assert_eq!(insertion_index(50.0, 100.0, 3), 1);
        assert_eq!(insertion_index(149.0, 100.0, 3), 1);
        assert_eq!(insertion_index(250.0, 100.0, 3), 3);
        // Past the last tab and an empty strip.
        assert_eq!(insertion_index(5000.0, 100.0, 3), 3);
        assert_eq!(insertion_index(100.0, 100.0, 0), 0);
        assert_eq!(insertion_index(100.0, 0.0, 3), 0);
    }

    #[test]
    fn an_inserted_tab_takes_the_number_of_the_tab_it_pushes_right() {
        let others = [1, 2, 5, 6];
        assert_eq!(seq_for_insert(&others, 0, 7), 1);
        assert_eq!(seq_for_insert(&others, 2, 7), 5);
        assert_eq!(seq_for_insert(&others, 4, 7), 7);
        assert_eq!(seq_for_insert(&others, 99, 7), 7);
        assert_eq!(seq_for_insert(&[], 0, 1), 1);
    }

    #[test]
    fn the_only_tab_never_makes_a_new_window() {
        assert!(!can_open_new_window(0));
        assert!(!can_open_new_window(1));
        assert!(can_open_new_window(2));
        assert!(can_open_new_window(9));
    }

    #[test]
    fn the_cursor_follows_the_drag_and_resets_once() {
        let mut c = TearCursor::default();
        assert_eq!(c.set(false), None);
        assert_eq!(c.set(true), Some(CursorChange::Grabbing));
        assert_eq!(c.set(true), None);
        assert_eq!(c.set(false), Some(CursorChange::Default));
        // Every way out of the drag may ask again.
        assert_eq!(c.set(false), None);
        // The drag can start over.
        assert_eq!(c.set(true), Some(CursorChange::Grabbing));
    }

    #[test]
    fn each_window_has_its_own_cursor_state() {
        assert_eq!(set_dragging(901, true), Some(CursorChange::Grabbing));
        assert_eq!(set_dragging(902, false), None);
        assert_eq!(set_dragging(901, false), Some(CursorChange::Default));
        forget(901);
        forget(902);
    }
}
