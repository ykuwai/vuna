//! A tab dragged out of the strip (D-089): where it was let go (over another window's tab strip,
//! it joins that window), where it goes in that strip, and the pointer shape while it is
//! carried. Everything here is plain data in physical screen pixels, so it can be tested
//! without a window.

// Until the drag is wired to the windows (the next commits).
#![allow(dead_code)]

use crate::AppWindow;
use crate::windows::WindowId;
use slint::ComponentHandle;
use slint::winit_030::{WinitWindowAccessor, winit};
use std::cell::RefCell;
use std::collections::HashMap;
use vuna_core::TabId;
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

/// How far (logical pixels) the pointer must move after the press before the tab is dragged at
/// all: a click that wobbles stays a click.
pub const DRAG_START: f64 = 4.0;

/// How far above or below the strip (logical pixels) a tab is carried before it leaves its
/// strip for good (D-062).
pub const TEAR_DISTANCE: f64 = 40.0;

/// Where a tab drag is. Every transition is in `Drag::apply`, which holds no window, timer or
/// pointer: the code that drives the windows only feeds it what happened and does what it
/// answers with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// No drag is running (it ended, or was never started).
    Idle,
    /// The button is down on the tab but the pointer has not moved far enough yet.
    Pressed,
    /// Inside its own strip: the tab follows the pointer sideways and the others make room.
    /// `target` is the place it takes if let go now.
    Reordering { target: usize },
    /// Out of every strip: a ghost window (or, for the only tab of a window, the window itself)
    /// follows the pointer, the tab stays dimmed where it was.
    Floating,
    /// Over another window's strip: that strip opens a gap at `Hit::index`.
    Docking(Hit),
    /// Escape or a lost focus ended the drag while the button is still down: nothing else
    /// happens until it comes up.
    Cancelled,
}

/// What the pointer did, in the terms the machine needs. The caller works these out from the
/// screen position of the pointer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    /// The farthest the pointer is from where it was pressed, along either axis.
    pub moved: f64,
    /// Beyond `TEAR_DISTANCE` from the source strip, or beside the source window.
    pub outside: bool,
    /// The strip of another window it is over.
    pub hit: Option<Hit>,
    /// The place in the source strip the carried tab would take (`reorder_target`).
    pub target: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input {
    Move(Motion),
    /// The button came up.
    Release,
    Escape,
    /// The source window lost the keyboard focus.
    FocusLost,
    /// A window of the app is gone (closed, or its last tab moved away).
    WindowClosed(WindowId),
    /// A tab is gone from its window (closed, moved by a menu or by an MCP command).
    TabGone(TabId),
}

/// What letting go does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Commit {
    /// Nothing moved far enough, or the tab came back to its place: an ordinary click.
    Nothing,
    /// The tab takes place `to` in its strip.
    Reorder { to: usize },
    /// The tab becomes a window of its own, where it was let go.
    NewWindow,
    /// The tab joins another window's strip.
    Merge(Hit),
    /// The only tab was carried with its window, which stays where it was let go.
    WindowStays,
}

/// How a drag ends. Whoever drives it takes the ghost and the dimmed tab away on every one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Commit(Commit),
    /// Escape or a lost focus: everything goes back to where it was.
    Cancel,
    /// The tab or its window is gone: there is nothing to put back.
    Abort,
}

/// One tab drag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drag {
    pub source: WindowId,
    pub tab: TabId,
    /// Its place in the source strip when it was pressed.
    pub from: usize,
    /// How many tabs the source strip has.
    pub tabs: usize,
    pub phase: Phase,
}

impl Drag {
    pub fn new(source: WindowId, tab: TabId, from: usize, tabs: usize) -> Self {
        Drag {
            source,
            tab,
            from,
            tabs,
            phase: Phase::Pressed,
        }
    }

    /// The only tab of its window: it moves the window instead of leaving it (D-090).
    pub fn only_tab(&self) -> bool {
        self.tabs <= 1
    }

    /// Whether the drag is running: a ghost or a gap may be showing.
    pub fn running(&self) -> bool {
        !matches!(self.phase, Phase::Idle | Phase::Cancelled)
    }

    /// Whether it should still hear about the button coming up.
    pub fn live(&self) -> bool {
        self.phase != Phase::Idle
    }

    fn place(&self, m: &Motion) -> Phase {
        if let Some(hit) = m.hit {
            Phase::Docking(hit)
        } else if self.only_tab() || m.outside {
            Phase::Floating
        } else {
            Phase::Reordering {
                target: m.target.min(self.tabs.saturating_sub(1)),
            }
        }
    }

    fn end(&mut self, end: End) -> Option<End> {
        self.phase = if end == End::Cancel {
            Phase::Cancelled
        } else {
            Phase::Idle
        };
        Some(end)
    }

    /// The machine's one step. Returns how the drag ended, if this ended it; otherwise
    /// `self.phase` says where it is now.
    pub fn apply(&mut self, input: Input) -> Option<End> {
        match (self.phase, input) {
            (Phase::Idle, _) => None,
            (Phase::Cancelled, Input::Release) => {
                self.phase = Phase::Idle;
                None
            }
            (Phase::Cancelled, Input::WindowClosed(w)) if w == self.source => {
                self.phase = Phase::Idle;
                None
            }
            (Phase::Cancelled, Input::TabGone(t)) if t == self.tab => {
                self.phase = Phase::Idle;
                None
            }
            (Phase::Cancelled, _) => None,
            (_, Input::WindowClosed(w)) if w == self.source => self.end(End::Abort),
            (_, Input::TabGone(t)) if t == self.tab => self.end(End::Abort),
            // The strip it was over is gone: it is out in the open until the next move says
            // otherwise.
            (Phase::Docking(hit), Input::WindowClosed(w)) if w == hit.window => {
                self.phase = Phase::Floating;
                None
            }
            (_, Input::WindowClosed(_) | Input::TabGone(_)) => None,
            (_, Input::Escape | Input::FocusLost) => self.end(End::Cancel),
            (Phase::Pressed, Input::Move(m)) => {
                if m.moved >= DRAG_START {
                    self.phase = self.place(&m);
                }
                None
            }
            (_, Input::Move(m)) => {
                self.phase = self.place(&m);
                None
            }
            (phase, Input::Release) => {
                let commit = match phase {
                    Phase::Reordering { target } if target != self.from => {
                        Commit::Reorder { to: target }
                    }
                    Phase::Floating if self.only_tab() => Commit::WindowStays,
                    Phase::Floating => Commit::NewWindow,
                    Phase::Docking(hit) => Commit::Merge(hit),
                    _ => Commit::Nothing,
                };
                self.end(End::Commit(commit))
            }
        }
    }
}

/// The place in a strip of `tabs` tabs of width `slot` that a tab whose left edge is at `left`
/// (the first tab's left edge at `tabs_left`) takes: the nearest slot, within the strip.
pub fn reorder_target(left: f64, tabs_left: f64, slot: f64, tabs: usize) -> usize {
    if slot <= 0.0 || tabs == 0 {
        return 0;
    }
    (((left - tabs_left) / slot).round().max(0.0) as usize).min(tabs - 1)
}

/// How many slots tab `i` slides sideways while the tab at `from` is carried to place `to`: the
/// tabs the carried one passes close the hole it left.
pub fn shift_for(i: usize, from: usize, to: usize) -> i32 {
    if i == from {
        0
    } else if from < to && i > from && i <= to {
        -1
    } else if to < from && i >= to && i < from {
        1
    } else {
        0
    }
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

    fn motion(moved: f64, outside: bool, hit: Option<Hit>, target: usize) -> Input {
        Input::Move(Motion {
            moved,
            outside,
            hit,
            target,
        })
    }

    fn hit(window: WindowId, index: usize) -> Hit {
        Hit { window, index }
    }

    /// Tab 7 pressed at place 1 of a 4 tab strip of window 1.
    fn drag() -> Drag {
        Drag::new(1, 7, 1, 4)
    }

    #[test]
    fn a_wobble_is_still_a_click() {
        let mut d = drag();
        assert_eq!(d.apply(motion(3.9, false, None, 1)), None);
        assert_eq!(d.phase, Phase::Pressed);
        assert_eq!(d.apply(Input::Release), Some(End::Commit(Commit::Nothing)));
        assert_eq!(d.phase, Phase::Idle);
    }

    #[test]
    fn moving_past_four_pixels_reorders() {
        let mut d = drag();
        assert_eq!(d.apply(motion(4.0, false, None, 1)), None);
        assert_eq!(d.phase, Phase::Reordering { target: 1 });
        d.apply(motion(300.0, false, None, 3));
        assert_eq!(d.phase, Phase::Reordering { target: 3 });
        assert_eq!(
            d.apply(Input::Release),
            Some(End::Commit(Commit::Reorder { to: 3 }))
        );
        assert!(!d.live());
    }

    #[test]
    fn coming_back_to_the_start_place_changes_nothing() {
        let mut d = drag();
        d.apply(motion(300.0, false, None, 3));
        d.apply(motion(10.0, false, None, 1));
        assert_eq!(d.apply(Input::Release), Some(End::Commit(Commit::Nothing)));
    }

    #[test]
    fn a_target_past_the_last_tab_is_held_in_the_strip() {
        let mut d = drag();
        d.apply(motion(900.0, false, None, 40));
        assert_eq!(d.phase, Phase::Reordering { target: 3 });
    }

    #[test]
    fn leaving_the_strip_floats_and_coming_back_reorders_again() {
        let mut d = drag();
        d.apply(motion(10.0, false, None, 2));
        d.apply(motion(60.0, true, None, 2));
        assert_eq!(d.phase, Phase::Floating);
        assert!(d.running());
        d.apply(motion(20.0, false, None, 0));
        assert_eq!(d.phase, Phase::Reordering { target: 0 });
        d.apply(motion(60.0, true, None, 0));
        assert_eq!(
            d.apply(Input::Release),
            Some(End::Commit(Commit::NewWindow))
        );
    }

    #[test]
    fn a_press_pulled_straight_out_floats_at_once() {
        let mut d = drag();
        d.apply(motion(50.0, true, None, 1));
        assert_eq!(d.phase, Phase::Floating);
    }

    #[test]
    fn over_another_strip_docks_and_leaving_it_floats() {
        let mut d = drag();
        d.apply(motion(60.0, true, None, 1));
        d.apply(motion(900.0, true, Some(hit(2, 1)), 1));
        assert_eq!(d.phase, Phase::Docking(hit(2, 1)));
        // The gap follows the pointer along the strip.
        d.apply(motion(950.0, true, Some(hit(2, 2)), 1));
        assert_eq!(d.phase, Phase::Docking(hit(2, 2)));
        d.apply(motion(990.0, true, None, 1));
        assert_eq!(d.phase, Phase::Floating);
        d.apply(motion(990.0, true, Some(hit(2, 0)), 1));
        assert_eq!(
            d.apply(Input::Release),
            Some(End::Commit(Commit::Merge(hit(2, 0))))
        );
    }

    #[test]
    fn a_strip_beside_the_source_docks_without_the_vertical_distance() {
        // Two windows side by side: the pointer slides from one strip into the other.
        let mut d = drag();
        d.apply(motion(30.0, false, None, 2));
        d.apply(motion(700.0, false, Some(hit(2, 0)), 3));
        assert_eq!(d.phase, Phase::Docking(hit(2, 0)));
    }

    #[test]
    fn the_only_tab_moves_its_window() {
        let mut d = Drag::new(1, 7, 0, 1);
        assert!(d.only_tab());
        assert_eq!(d.apply(motion(2.0, false, None, 0)), None);
        assert_eq!(d.phase, Phase::Pressed);
        d.apply(motion(5.0, false, None, 0));
        assert_eq!(d.phase, Phase::Floating);
        assert_eq!(
            d.apply(Input::Release),
            Some(End::Commit(Commit::WindowStays))
        );
    }

    #[test]
    fn the_only_tab_over_a_strip_merges_and_leaves_it_when_the_pointer_does() {
        let mut d = Drag::new(1, 7, 0, 1);
        d.apply(motion(50.0, false, Some(hit(3, 2)), 0));
        assert_eq!(d.phase, Phase::Docking(hit(3, 2)));
        d.apply(motion(80.0, false, None, 0));
        assert_eq!(d.phase, Phase::Floating);
        d.apply(motion(50.0, false, Some(hit(3, 2)), 0));
        assert_eq!(
            d.apply(Input::Release),
            Some(End::Commit(Commit::Merge(hit(3, 2))))
        );
    }

    #[test]
    fn escape_cancels_from_every_running_phase_and_waits_for_the_button() {
        let phases = [
            Phase::Pressed,
            Phase::Reordering { target: 2 },
            Phase::Floating,
            Phase::Docking(hit(2, 1)),
        ];
        for phase in phases {
            let mut d = drag();
            d.phase = phase;
            assert_eq!(d.apply(Input::Escape), Some(End::Cancel), "{phase:?}");
            assert_eq!(d.phase, Phase::Cancelled);
            assert!(!d.running());
            assert!(d.live());
            // More moves, even out over another strip, do nothing.
            assert_eq!(d.apply(motion(500.0, true, Some(hit(2, 1)), 3)), None);
            assert_eq!(d.phase, Phase::Cancelled);
            // Neither does a second Escape, and the release ends it quietly.
            assert_eq!(d.apply(Input::Escape), None);
            assert_eq!(d.apply(Input::Release), None);
            assert_eq!(d.phase, Phase::Idle);
        }
    }

    #[test]
    fn a_lost_focus_cancels_like_escape() {
        let mut d = drag();
        d.apply(motion(60.0, true, None, 1));
        assert_eq!(d.apply(Input::FocusLost), Some(End::Cancel));
        assert_eq!(d.phase, Phase::Cancelled);
        assert_eq!(d.apply(Input::FocusLost), None);
    }

    #[test]
    fn an_idle_machine_ignores_everything() {
        let mut d = drag();
        d.phase = Phase::Idle;
        let inputs = [
            motion(100.0, true, None, 0),
            Input::Release,
            Input::Escape,
            Input::FocusLost,
            Input::WindowClosed(1),
            Input::TabGone(7),
        ];
        for input in inputs {
            assert_eq!(d.apply(input), None);
            assert_eq!(d.phase, Phase::Idle);
        }
    }

    #[test]
    fn the_source_window_closing_aborts_from_every_running_phase() {
        let phases = [
            Phase::Pressed,
            Phase::Reordering { target: 0 },
            Phase::Floating,
            Phase::Docking(hit(2, 1)),
        ];
        for phase in phases {
            let mut d = drag();
            d.phase = phase;
            assert_eq!(d.apply(Input::WindowClosed(1)), Some(End::Abort));
            assert_eq!(d.phase, Phase::Idle);
        }
    }

    #[test]
    fn the_carried_tab_going_away_aborts() {
        let mut d = drag();
        d.apply(motion(60.0, true, None, 1));
        assert_eq!(d.apply(Input::TabGone(7)), Some(End::Abort));
        assert_eq!(d.phase, Phase::Idle);
        // Another tab going away is none of its business.
        let mut d = drag();
        d.apply(motion(60.0, true, None, 1));
        assert_eq!(d.apply(Input::TabGone(8)), None);
        assert_eq!(d.phase, Phase::Floating);
    }

    #[test]
    fn the_target_window_closing_leaves_the_tab_floating() {
        let mut d = drag();
        d.apply(motion(900.0, true, Some(hit(2, 1)), 1));
        assert_eq!(d.apply(Input::WindowClosed(2)), None);
        assert_eq!(d.phase, Phase::Floating);
        // A window it is not over does not matter.
        let mut d = drag();
        d.apply(motion(900.0, true, Some(hit(2, 1)), 1));
        assert_eq!(d.apply(Input::WindowClosed(5)), None);
        assert_eq!(d.phase, Phase::Docking(hit(2, 1)));
    }

    #[test]
    fn a_cancelled_drag_ends_quietly_when_its_window_or_tab_goes() {
        let mut d = drag();
        d.apply(Input::Escape);
        assert_eq!(d.apply(Input::WindowClosed(1)), None);
        assert_eq!(d.phase, Phase::Idle);
        let mut d = drag();
        d.apply(Input::Escape);
        assert_eq!(d.apply(Input::TabGone(7)), None);
        assert_eq!(d.phase, Phase::Idle);
    }

    #[test]
    fn a_drag_ends_once() {
        let mut d = drag();
        d.apply(motion(60.0, true, None, 1));
        assert!(d.apply(Input::Release).is_some());
        assert_eq!(d.apply(Input::Release), None);
        assert_eq!(d.apply(Input::Escape), None);
    }

    #[test]
    fn the_reorder_target_is_the_nearest_slot() {
        // Slots 100 wide from 6.
        assert_eq!(reorder_target(6.0, 6.0, 100.0, 4), 0);
        assert_eq!(reorder_target(-80.0, 6.0, 100.0, 4), 0);
        assert_eq!(reorder_target(55.0, 6.0, 100.0, 4), 0);
        assert_eq!(reorder_target(57.0, 6.0, 100.0, 4), 1);
        assert_eq!(reorder_target(250.0, 6.0, 100.0, 4), 2);
        assert_eq!(reorder_target(9000.0, 6.0, 100.0, 4), 3);
        assert_eq!(reorder_target(100.0, 0.0, 100.0, 0), 0);
        assert_eq!(reorder_target(100.0, 0.0, 0.0, 4), 0);
    }

    #[test]
    fn tabs_passed_by_the_carried_one_slide_into_its_hole() {
        // Tab 1 carried to place 3 of 5: tabs 2 and 3 slide left.
        let to_right: Vec<i32> = (0..5).map(|i| shift_for(i, 1, 3)).collect();
        assert_eq!(to_right, [0, 0, -1, -1, 0]);
        // Tab 3 carried to place 0: tabs 0 to 2 slide right.
        let to_left: Vec<i32> = (0..5).map(|i| shift_for(i, 3, 0)).collect();
        assert_eq!(to_left, [1, 1, 1, 0, 0]);
        // Not moved at all.
        assert!((0..5).all(|i| shift_for(i, 2, 2) == 0));
    }

    #[test]
    fn the_shifts_and_the_final_order_agree() {
        // Sliding the others by `shift_for` lands every tab where removing the carried one
        // and inserting it at `to` would put it.
        for tabs in 1..6usize {
            for from in 0..tabs {
                for to in 0..tabs {
                    let mut order: Vec<usize> = (0..tabs).collect();
                    let tab = order.remove(from);
                    order.insert(to, tab);
                    for i in (0..tabs).filter(|&i| i != from) {
                        let place = i as i32 + shift_for(i, from, to);
                        assert_eq!(order[place as usize], i, "{tabs} {from} {to} {i}");
                    }
                    assert_eq!(order[to], from);
                }
            }
        }
    }

    #[test]
    fn the_source_window_does_not_block_a_strip_behind_it_when_it_carries_itself() {
        // The window of the only tab moves with the pointer, so it is always under it: it
        // is left out of the candidates, and the one behind answers.
        let source = window(1, 0.0, 0.0, 1, 1.0);
        let behind = window(2, 0.0, 0.0, 3, 1.0);
        let both = [source, behind];
        assert_eq!(hit_test((300.0, 10.0), &both, 1), None);
        let others: Vec<Candidate> = both.into_iter().filter(|c| c.id != 1).collect();
        assert_eq!(
            hit_test((300.0, 10.0), &others, 1).map(|h| h.window),
            Some(2)
        );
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
