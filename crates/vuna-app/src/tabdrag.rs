//! A tab dragged out of the strip (D-089): where it was let go (over another window's tab strip,
//! it joins that window), where it goes in that strip, and the pointer shape while it is
//! carried. Everything here is plain data in physical screen pixels, so it can be tested
//! without a window.
//!
//! The tabs are in a horizontal strip along the top, or (D-092) a vertical column down the left
//! edge. Both are a line of equal places, so the same code serves them: a window says which
//! way its tabs run (`vertical`), where the first one begins along that line and how far apart
//! they are, and the pointer's place along the line gives the place in the order.

use crate::AppWindow;
use crate::windows::WindowId;
use slint::ComponentHandle;
use slint::winit_030::{WinitWindowAccessor, winit};
use std::cell::{Cell, RefCell};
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
    /// The tab strip, without the window buttons, or the tab column with its header. Empty when
    /// the window has none (full screen).
    pub strip: Rect,
    /// The tabs run down a column, not along a strip.
    pub vertical: bool,
    /// Where the first tab begins along the line of tabs, from the window's left edge (a strip) or
    /// its top edge (a column, with its scrolling taken into account).
    pub tabs_start: f64,
    /// The width of one tab slot, or the height of one row of the column.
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
    let along = if front.vertical {
        point.1 - front.outer.y
    } else {
        point.0 - front.outer.x
    };
    Some(Hit {
        window: front.id,
        index: insertion_index(along - front.tabs_start, front.slot, front.tabs),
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

/// The place in a strip of `tabs` tabs of width `slot` that a tab whose leading edge is at `edge`
/// (the first tab's at `start`) takes: the nearest slot, within the strip. For a column the
/// edges are tops.
pub fn reorder_target(edge: f64, start: f64, slot: f64, tabs: usize) -> usize {
    if slot <= 0.0 || tabs == 0 {
        return 0;
    }
    (((edge - start) / slot).round().max(0.0) as usize).min(tabs - 1)
}

/// Where the tabs of the window a tab is dragged from are, in logical pixels, for telling when
/// the tab has left them.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Line {
    pub vertical: bool,
    /// Where the first tab begins along the line, from the client area's left (a strip) or top
    /// (a column, scrolling included).
    pub start: f64,
    /// The width of a tab slot, or the height of a row.
    pub pitch: f64,
    /// The height of the strip's row (the strip is its bottom 30 px), or of the title bar above
    /// a column.
    pub strip_h: f64,
    /// The width of the column.
    pub column_w: f64,
}

/// The height of a tab in the strip (logical pixels; the strip's own layout, `titlebar.slint`).
pub const STRIP_TAB_H: f64 = 30.0;

impl Line {
    /// The coordinate of a point (logical pixels, in the client area) along the line.
    pub fn along(&self, (x, y): (f64, f64)) -> f64 {
        if self.vertical { y } else { x }
    }

    /// Whether the pointer at `p` (logical pixels in the client area of a window `win` large) is
    /// far enough from the tabs that letting go tears the tab off: more than `TEAR_DISTANCE`
    /// above or below a strip, or to the right of a column, or outside the window.
    pub fn is_outside(&self, p: (f64, f64), win: (f64, f64)) -> bool {
        let (x, y) = p;
        if self.vertical {
            x > self.column_w + TEAR_DISTANCE
                || x < 0.0
                || y < self.strip_h - TEAR_DISTANCE
                || y > win.1 + TEAR_DISTANCE
        } else {
            y < self.strip_h - STRIP_TAB_H - TEAR_DISTANCE
                || y > self.strip_h + TEAR_DISTANCE
                || x < 0.0
                || x >= win.0
        }
    }

    /// The place the carried tab takes when its leading edge is at `edge` along the line.
    pub fn target(&self, edge: f64, tabs: usize) -> usize {
        reorder_target(edge, self.start, self.pitch, tabs)
    }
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

/// Whether the carried tab is drawn dimmed in its strip. The tab that is torn off or docked
/// stays behind, dimmed, until the drag is decided; the only tab of a window moves the window
/// itself, which needs no mark, and dimming it would only fade back in at the release.
pub fn dims_source(only_tab: bool) -> bool {
    !only_tab
}

/// Whether the drag is far enough along that the windows are locked (resize borders gone, the
/// drag's pointer shape everywhere): from the first move that is no click, until it ends.
pub fn wants_lock(phase: Phase) -> bool {
    matches!(
        phase,
        Phase::Reordering { .. } | Phase::Floating | Phase::Docking(_)
    )
}

/// Whether the windows' resize borders are out of play: while a tab is dragged, no window shows a
/// resize pointer or starts a resize, wherever the pointer passes. Every call is safe to repeat,
/// so every way out of a drag (and a release anywhere) can clear it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ResizeLock {
    on: bool,
}

impl ResizeLock {
    /// Sets the lock. Returns whether it changed, so the windows are touched only then.
    pub fn set(&mut self, on: bool) -> bool {
        let changed = self.on != on;
        self.on = on;
        changed
    }

    pub fn on(self) -> bool {
        self.on
    }
}

thread_local! {
    static RESIZE_LOCK: Cell<ResizeLock> = const { Cell::new(ResizeLock { on: false }) };
}

/// Sets the process-wide lock. Returns whether it changed.
pub fn set_resize_locked(on: bool) -> bool {
    RESIZE_LOCK.with(|l| {
        let mut lock = l.get();
        let changed = lock.set(on);
        l.set(lock);
        changed
    })
}

/// Whether the resize borders are out of play (see `ResizeLock`).
pub fn resize_locked() -> bool {
    RESIZE_LOCK.with(|l| l.get().on())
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
            vertical: false,
            tabs_start: 6.0 * scale,
            slot: 120.0 * scale,
            tabs,
        }
    }

    /// The same window with its tabs in a column: a 40 px title bar, then a 220 px column whose
    /// header is 44 px and whose rows are 36 px, scrolled up by `scroll`.
    fn column(id: WindowId, x: f64, y: f64, tabs: usize, scale: f64, scroll: f64) -> Candidate {
        Candidate {
            id,
            outer: Rect::new(x, y, 1000.0 * scale, 600.0 * scale),
            strip: Rect::new(x, y + 40.0 * scale, 220.0 * scale, 560.0 * scale),
            vertical: true,
            tabs_start: (40.0 + 44.0 - scroll) * scale,
            slot: 36.0 * scale,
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
    fn every_way_a_drag_ends_leaves_no_lock_wanted() {
        let hit = Hit {
            window: 2,
            index: 0,
        };
        let live = [
            Phase::Reordering { target: 0 },
            Phase::Floating,
            Phase::Docking(hit),
        ];
        let ends = [
            Input::Release,
            Input::Escape,
            Input::FocusLost,
            Input::WindowClosed(1),
            Input::TabGone(7),
        ];
        for phase in live {
            assert!(wants_lock(phase));
            for end in ends {
                let mut d = Drag::new(1, 7, 0, 3);
                d.phase = phase;
                let ended = d.apply(end);
                assert!(ended.is_some(), "{phase:?} {end:?} must end the drag");
                assert!(!wants_lock(d.phase), "{phase:?} {end:?} left the lock on");
            }
        }
        // A press that has not moved far enough is still a click: nothing is locked.
        assert!(!wants_lock(Phase::Pressed));
        assert!(!wants_lock(Phase::Idle));
        assert!(!wants_lock(Phase::Cancelled));
    }

    #[test]
    fn the_resize_lock_reports_only_real_changes() {
        let mut lock = ResizeLock::default();
        assert!(!lock.on());
        assert!(lock.set(true));
        assert!(lock.on());
        // Repeating either way touches no window again.
        assert!(!lock.set(true));
        assert!(lock.set(false));
        assert!(!lock.set(false));
        assert!(!lock.on());
    }

    #[test]
    fn the_process_wide_resize_lock_is_set_and_cleared() {
        assert!(!resize_locked());
        assert!(set_resize_locked(true));
        assert!(resize_locked());
        assert!(!set_resize_locked(true));
        assert!(set_resize_locked(false));
        assert!(!resize_locked());
        // Clearing a lock that is not set (a release anywhere, a window closing) is harmless.
        assert!(!set_resize_locked(false));
    }

    #[test]
    fn the_carried_tab_is_dimmed_only_when_it_stays_behind() {
        // Torn off or docked, a tab of several waits dimmed where it was.
        assert!(dims_source(Drag::new(1, 7, 0, 2).only_tab()));
        // The only tab moves its window: nothing is dimmed, so nothing fades back at the release.
        assert!(!dims_source(Drag::new(1, 7, 0, 1).only_tab()));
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

    #[test]
    fn over_a_tab_column_the_place_comes_from_the_height() {
        // Window 2 at (1200, 100): its column is 220 px wide below the 40 px title bar; the first
        // row starts at y 100 + 84, rows 36 px tall.
        let windows = [column(2, 1200.0, 100.0, 4, 1.0, 0.0)];
        let at = |x: f64, y: f64| hit_test((x, y), &windows, 1).map(|h| h.index);
        assert_eq!(at(1300.0, 100.0 + 84.0 + 10.0), Some(0));
        assert_eq!(at(1300.0, 100.0 + 84.0 + 17.0), Some(0));
        assert_eq!(at(1300.0, 100.0 + 84.0 + 19.0), Some(1));
        assert_eq!(at(1300.0, 100.0 + 84.0 + 3.0 * 36.0 + 30.0), Some(4));
        // Over the header (the "+" and the fold button) the tab goes first.
        assert_eq!(at(1300.0, 100.0 + 60.0), Some(0));
        // The title bar above, and the page to the right of the column, are no strip.
        assert_eq!(at(1300.0, 100.0 + 20.0), None);
        assert_eq!(at(1200.0 + 220.0, 100.0 + 200.0), None);
        assert_eq!(at(1200.0 + 600.0, 100.0 + 200.0), None);
    }

    #[test]
    fn a_scrolled_column_counts_from_the_row_at_its_top() {
        // 30 rows, scrolled up by 360 px: ten rows are above the visible ones.
        let windows = [column(2, 0.0, 0.0, 30, 1.0, 360.0)];
        let at = |y: f64| hit_test((50.0, y), &windows, 1).map(|h| h.index);
        // The first visible row (index 10) starts at the top of the list, y 84.
        assert_eq!(at(84.0 + 5.0), Some(10));
        assert_eq!(at(84.0 + 40.0), Some(11));
        // Under the header, above the first visible row, is still a place in the list.
        assert_eq!(at(60.0), Some(9));
    }

    #[test]
    fn a_column_is_found_at_any_scale() {
        // 150 percent overall: the column is 330 px wide, rows 54 px, the first at y 126.
        let windows = [column(2, 0.0, 0.0, 3, 1.5, 0.0)];
        assert!(hit_test((300.0, 200.0), &windows, 1).is_some());
        assert_eq!(hit_test((340.0, 200.0), &windows, 1), None);
        let at = |y: f64| hit_test((100.0, y), &windows, 1).map(|h| h.index);
        assert_eq!(at(126.0 + 20.0), Some(0));
        assert_eq!(at(126.0 + 30.0), Some(1));
        assert_eq!(at(126.0 + 140.0), Some(3));
    }

    #[test]
    fn each_window_is_measured_by_its_own_layout() {
        // A window with a column in front of a window with a strip, and the reverse.
        let strip = window(2, 0.0, 0.0, 3, 1.0);
        let col = column(3, 1100.0, 0.0, 3, 1.0, 0.0);
        let both = [col.clone(), strip.clone()];
        // Over the strip window's strip, the x counts.
        assert_eq!(
            hit_test((130.0, 10.0), &both, 1),
            Some(Hit {
                window: 2,
                index: 1
            })
        );
        // Over the column window's column, the y counts: the pointer is at the same x as the
        // second slot would be in a strip, but only the height says where it goes.
        assert_eq!(
            hit_test((1130.0, 84.0 + 40.0), &both, 1),
            Some(Hit {
                window: 3,
                index: 1
            })
        );
        // The strip of a window is no hit where a column window covers it.
        let covering = column(4, 0.0, 0.0, 2, 1.0, 0.0);
        assert_eq!(hit_test((300.0, 10.0), &[covering, strip], 1), None);
    }

    #[test]
    fn a_column_window_can_be_the_source_of_a_strip_merge() {
        // The machine doesn't know the layouts: a drag from a column docks on a strip.
        let mut d = Drag::new(1, 7, 2, 5);
        let strip = [window(2, 1200.0, 0.0, 3, 1.0)];
        let hit = hit_test((1300.0, 10.0), &strip, 1);
        assert_eq!(
            hit,
            Some(Hit {
                window: 2,
                index: 1
            })
        );
        d.apply(motion(300.0, true, hit, 2));
        assert_eq!(d.phase, Phase::Docking(hit.unwrap()));
        assert_eq!(
            d.apply(Input::Release),
            Some(End::Commit(Commit::Merge(hit.unwrap())))
        );
    }

    fn column_line() -> Line {
        Line {
            vertical: true,
            start: 84.0,
            pitch: 36.0,
            strip_h: 40.0,
            column_w: 220.0,
        }
    }

    fn strip_line() -> Line {
        Line {
            vertical: false,
            start: 6.0,
            pitch: 120.0,
            strip_h: 36.0,
            column_w: 0.0,
        }
    }

    #[test]
    fn a_tab_leaves_a_column_sideways() {
        let win = (1000.0, 600.0);
        let line = column_line();
        // Inside the column, and up to 40 px past its right edge, it is still carried along.
        assert!(!line.is_outside((100.0, 300.0), win));
        assert!(!line.is_outside((260.0, 300.0), win));
        assert!(line.is_outside((261.0, 300.0), win));
        // Beside the window, above it, or far below it.
        assert!(line.is_outside((-1.0, 300.0), win));
        assert!(line.is_outside((100.0, -1.0), win));
        assert!(!line.is_outside((100.0, 0.0), win));
        assert!(line.is_outside((100.0, 641.0), win));
        // Going down the whole column, or past its last row, is no tear.
        assert!(!line.is_outside((100.0, 600.0), win));
    }

    #[test]
    fn a_tab_leaves_a_strip_up_or_down() {
        let win = (1000.0, 600.0);
        let line = strip_line();
        assert!(!line.is_outside((300.0, 20.0), win));
        // The strip's tabs are its bottom 30 px: 40 px above the top of the tab, 40 below the strip.
        assert!(!line.is_outside((300.0, -34.0), win));
        assert!(line.is_outside((300.0, -35.0), win));
        assert!(!line.is_outside((300.0, 76.0), win));
        assert!(line.is_outside((300.0, 77.0), win));
        assert!(line.is_outside((-1.0, 20.0), win));
        assert!(line.is_outside((1000.0, 20.0), win));
    }

    #[test]
    fn the_carried_tab_is_placed_by_its_leading_edge_along_the_line() {
        let col = column_line();
        assert_eq!(col.along((10.0, 200.0)), 200.0);
        assert_eq!(col.target(84.0, 5), 0);
        assert_eq!(col.target(84.0 + 36.0 * 2.0 + 10.0, 5), 2);
        assert_eq!(col.target(84.0 + 36.0 * 2.0 + 20.0, 5), 3);
        assert_eq!(col.target(5000.0, 5), 4);
        assert_eq!(col.target(-30.0, 5), 0);
        let strip = strip_line();
        assert_eq!(strip.along((10.0, 200.0)), 10.0);
        assert_eq!(strip.target(6.0 + 120.0, 4), 1);
    }

    #[test]
    fn a_column_drag_reorders_floats_and_comes_back() {
        // Tab 7 is the third row of five; it is carried down two rows, out to the right, and back.
        let col = column_line();
        let mut d = Drag::new(1, 7, 2, 5);
        let at = |y: f64| col.target(y, 5);
        d.apply(motion(80.0, false, None, at(84.0 + 4.0 * 36.0)));
        assert_eq!(d.phase, Phase::Reordering { target: 4 });
        let outside = col.is_outside((400.0, 300.0), (1000.0, 600.0));
        d.apply(motion(200.0, outside, None, at(300.0)));
        assert_eq!(d.phase, Phase::Floating);
        d.apply(motion(100.0, false, None, at(84.0 + 36.0)));
        assert_eq!(d.phase, Phase::Reordering { target: 1 });
        assert_eq!(
            d.apply(Input::Release),
            Some(End::Commit(Commit::Reorder { to: 1 }))
        );
    }
}
