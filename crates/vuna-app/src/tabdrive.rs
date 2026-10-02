//! Drives a tab drag (D-090): turns the pointer, the keys and the windows coming and going into
//! the inputs of the state machine in `tabdrag.rs`, and does what it answers with. The tab
//! follows the pointer along its strip, or a ghost window or the window itself follows it out
//! in the open, and the strip of another window opens a gap for it. The tab itself stays where
//! it was (dimmed) until the drag is decided, so every way out can put everything back.
//!
//! The tabs run along a strip or (D-092) down a column; the drag only needs to know which way
//! (`tabdrag::Line`), so the two work alike: the carried tab follows the pointer along the line,
//! and is torn off by leaving the strip up or down, or the column to the right.
//!
//! Where the pointer's place on the screen can't be asked for (Wayland), no drag is started
//! here and the strip's own tear-off (D-062, D-089) works as before.
//!
//! One drag at a time, in a thread local: the winit hook of the window, the strip of another
//! window and the ghost all need it without borrowing any `App`. The session is taken out of
//! the thread local while it works, so nothing that happens meanwhile can reach it twice.

use crate::app::App;
use crate::tabdrag::{
    self, Candidate, Commit, DRAG_START, Drag, End, Hit, Input, Line, Motion, Phase, STRIP_TAB_H,
};
use crate::tabghost::{self, Look};
use crate::view::tabs::{self, Marks};
use crate::windows::{self, WindowId};
use crate::{AppWindow, TabDrag, TabItem, Theme, pointer};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, PhysicalPosition};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;
use vuna_core::TabId;

/// Where a tab of the column is in its row, in logical pixels from the row's left edge: rows are
/// inset from the column's side.
const ROW_INSET: f64 = 6.0;

/// The ghost is a strip's tab, 200 px wide and 30 tall; a row of the column is wider and taller,
/// so where it was taken hold of is kept within the ghost.
const GHOST_GRAB_MAX: (f64, f64) = (190.0, 26.0);

/// How long the rows keep jumping instead of easing after a reorder, so the animation of the
/// new order is not mixed with the old marks.
const SETTLE: Duration = Duration::from_millis(80);

/// A safety net after a merge: the gap in the target strip is closed by then, whatever happened.
const GAP_GRACE: Duration = Duration::from_millis(400);

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Marking {
    #[default]
    None,
    /// The tab follows the pointer along the strip and the others slide aside.
    Reorder,
    /// The tab is dimmed where it was.
    Dim,
}

/// What is on the screen for the drag, so each step changes only what changed.
#[derive(Default)]
struct Shown {
    /// The pointer shape was changed.
    cursor: bool,
    /// The ghost window is up.
    ghost: bool,
    /// What the carried tab and the others in its strip show.
    marks: Marking,
    /// The gap in another window's strip.
    dock: Option<Hit>,
    /// The window of the only tab was moved from where it was.
    window_moved: bool,
    /// Where the window of the only tab was last put.
    placed: Option<(i32, i32)>,
}

struct Session {
    drag: Drag,
    ui: slint::Weak<AppWindow>,
    app: Weak<RefCell<App>>,
    /// Where the window last saw the pointer (logical), for telling Slint after the drag.
    pointer: Rc<Cell<Option<slint::LogicalPosition>>>,
    /// The pointer on the screen when the button went down, and now (physical pixels).
    start: (f64, f64),
    last: (f64, f64),
    /// The source window's outer position when the button went down.
    window_start: (i32, i32),
    /// Its client area: where it starts and how large it is (physical pixels).
    inner: (f64, f64),
    size: (f64, f64),
    /// Where the pointer took hold of the tab, in logical pixels from its top left.
    grab: (f64, f64),
    /// The source window's scale factor (the OS's times the zoom).
    scale: f64,
    /// Where the tabs are, in logical pixels.
    line: Line,
    /// The height of the tab column's header, for where a new window's column puts its first row.
    header_h: f32,
    /// The windows a tab could go to, front first, read once the tab is really dragged (a click
    /// asks no window anything), and the same without the source (for the only tab, which
    /// carries the window itself over the others).
    all: Option<Vec<Candidate>>,
    others: Vec<Candidate>,
    /// The carried tab as the strip shows it, for the ghost.
    item: TabItem,
    look: Look,
    shown: Shown,
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    /// The left button is down (seen by the winit hook before Slint sees the press).
    static LEFT_DOWN: Cell<bool> = const { Cell::new(false) };
}

fn take(id: WindowId) -> Option<Session> {
    SESSION.with(|s| {
        let mut s = s.borrow_mut();
        if s.as_ref().is_some_and(|s| s.drag.source == id) {
            s.take()
        } else {
            None
        }
    })
}

fn put(session: Session) {
    SESSION.with(|s| *s.borrow_mut() = Some(session));
}

fn global(window: &slint::Window) -> Option<(f64, f64)> {
    window
        .with_winit_window(|w: &winit::window::Window| pointer::global(w))
        .flatten()
}

/// A tab of window `window` was pressed (`grab` the pointer's place in it, logical pixels).
pub fn begin(
    ui: &AppWindow,
    app: &Rc<RefCell<App>>,
    window: WindowId,
    tab: TabId,
    grab: (f64, f64),
) {
    if !LEFT_DOWN.with(Cell::get) {
        return;
    }
    // A drag that lost its end (the release went elsewhere) is over now.
    if let Some(mut old) = SESSION.with(|s| s.borrow_mut().take())
        && let Some(end) = old.drag.apply(Input::FocusLost)
    {
        let old_ui = old.ui.upgrade();
        end_visuals(&mut old, old_ui.as_ref(), end);
    }
    let rows = tabs::live_rows(ui);
    let Some(from) = rows.iter().position(|r| r.id as TabId == tab) else {
        return;
    };
    let Some(start) = global(ui.window()) else {
        return;
    };
    // From here the strip must not work out the tear-off itself.
    ui.global::<TabDrag>().set_native(true);
    let (inner, size) = windows::client_area(ui);
    let theme = ui.global::<Theme>();
    let line = line_of(ui);
    // The ghost is a strip's tab: a grab in a row of the column is brought into it.
    let grab = if line.vertical {
        (grab.0.min(GHOST_GRAB_MAX.0), grab.1.min(GHOST_GRAB_MAX.1))
    } else {
        grab
    };
    let pos = ui.window().position();
    put(Session {
        drag: Drag::new(window, tab, from, rows.len()),
        ui: ui.as_weak(),
        app: Rc::downgrade(app),
        pointer: app.borrow().pointer.clone(),
        start,
        last: start,
        window_start: (pos.x, pos.y),
        inner: (f64::from(inner.0), f64::from(inner.1)),
        size: (f64::from(size.0), f64::from(size.1)),
        grab,
        scale: f64::from(ui.window().scale_factor()),
        line,
        header_h: ui.global::<TabDrag>().get_col_header_h(),
        all: None,
        others: Vec::new(),
        item: rows[from].clone(),
        look: Look {
            dark: theme.get_dark(),
            accent: theme.get_accent(),
            accent_on_light: theme.get_accent_on_light(),
        },
        shown: Shown::default(),
    });
}

/// Where the tabs of `ui` are: along the strip, or down the column with its scrolling.
pub fn line_of(ui: &AppWindow) -> Line {
    let vertical = ui.get_tabs_left();
    let drag = ui.global::<TabDrag>();
    if vertical {
        Line {
            vertical,
            start: f64::from(ui.get_top_inset()) + f64::from(drag.get_col_header_h())
                - f64::from(drag.get_col_scroll()),
            pitch: f64::from(drag.get_row_h()),
            strip_h: f64::from(ui.get_strip_h()),
            column_w: f64::from(ui.get_tab_col_shown()),
        }
    } else {
        Line {
            vertical,
            start: f64::from(ui.get_strip_left()),
            pitch: f64::from(ui.get_tab_slot()),
            strip_h: f64::from(ui.get_strip_h()),
            column_w: 0.0,
        }
    }
}

/// The raw events of window `id`: the pointer moving, the button coming up, Escape and the
/// focus going. `EventResult::PreventDefault` for the Escape that cancels a drag, so nothing
/// else in the window reacts to it.
pub fn window_event(
    window: &slint::Window,
    event: &winit::event::WindowEvent,
    id: WindowId,
    weak: &slint::Weak<AppWindow>,
) -> EventResult {
    use winit::event::{ElementState, MouseButton, WindowEvent as E};
    use winit::keyboard::{Key, NamedKey};
    match event {
        E::MouseInput {
            state,
            button: MouseButton::Left,
            ..
        } => {
            LEFT_DOWN.with(|d| d.set(*state == ElementState::Pressed));
            if *state == ElementState::Released {
                feed(id, weak, Input::Release);
                settle_lock();
            }
        }
        // Another button pressed: whatever it starts on a tab is no drag.
        E::MouseInput {
            state: ElementState::Pressed,
            ..
        } => LEFT_DOWN.with(|d| d.set(false)),
        E::CursorMoved { .. } => {
            if running(id)
                && let Some(g) = global(window)
            {
                with_session(id, weak, |s, ui| moved(s, ui, g));
            }
        }
        E::KeyboardInput { event: key, .. }
            if key.state == ElementState::Pressed
                && matches!(key.logical_key, Key::Named(NamedKey::Escape))
                && feed(id, weak, Input::Escape) =>
        {
            return EventResult::PreventDefault;
        }
        E::Focused(false) => {
            LEFT_DOWN.with(|d| d.set(false));
            feed(id, weak, Input::FocusLost);
        }
        _ => {}
    }
    EventResult::Propagate
}

/// Whether window `id` has a drag that is not over.
fn running(id: WindowId) -> bool {
    SESSION.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|s| s.drag.source == id && s.drag.running())
    })
}

/// Runs `f` on window `id`'s drag, if there is one that is live, then keeps it unless it ended.
/// Returns whether there was one.
fn with_session(
    id: WindowId,
    weak: &slint::Weak<AppWindow>,
    f: impl FnOnce(&mut Session, &AppWindow),
) -> bool {
    let Some(mut s) = take(id) else { return false };
    let Some(ui) = weak.upgrade() else {
        settle_lock();
        return false;
    };
    f(&mut s, &ui);
    if s.drag.live() {
        put(s);
    }
    true
}

/// Feeds the machine of window `id` one input. Returns whether a drag that is running took it
/// (a drag already cancelled, waiting for the button, doesn't count: the key goes on to the
/// window).
fn feed(id: WindowId, weak: &slint::Weak<AppWindow>, input: Input) -> bool {
    let took = running(id);
    with_session(id, weak, |s, ui| {
        if let Some(end) = s.drag.apply(input) {
            end_visuals(s, Some(ui), end);
        }
    });
    took
}

/// Window `id` is gone (closed, or emptied by a tab that moved away).
pub fn window_closed(id: WindowId) {
    let Some(mut s) = SESSION.with(|s| s.borrow_mut().take()) else {
        settle_lock();
        return;
    };
    if let Some(all) = &mut s.all {
        all.retain(|c| c.id != id);
    }
    s.others.retain(|c| c.id != id);
    if s.shown.dock.is_some_and(|h| h.window == id) {
        s.shown.dock = None;
    }
    let end = s.drag.apply(Input::WindowClosed(id));
    if let Some(end) = end {
        let ui = s.ui.upgrade();
        end_visuals(&mut s, ui.as_ref(), end);
    }
    if s.drag.live() {
        put(s);
    }
    settle_lock();
}

/// The tabs of window `window` (by id) have changed. A tab being dragged that is gone ends the
/// drag; the others' places are read again.
pub fn tabs_changed(window: WindowId, ui: &AppWindow, ids: impl Iterator<Item = i32>) {
    if !SESSION.with(|s| s.borrow().as_ref().is_some_and(|s| s.drag.source == window)) {
        return;
    }
    let ids: Vec<i32> = ids.collect();
    let Some(mut s) = take(window) else { return };
    match ids.iter().position(|&i| i as TabId == s.drag.tab) {
        Some(from) => {
            s.drag.from = from;
            s.drag.tabs = ids.len();
        }
        None => {
            // The marks are rows' own: clear them before the rows are rewritten.
            if let Some(end) = s.drag.apply(Input::TabGone(s.drag.tab)) {
                end_visuals(&mut s, Some(ui), end);
            }
        }
    }
    if s.drag.live() {
        put(s);
    }
}

/// The app is closing.
pub fn shutdown() {
    SESSION.with(|s| s.borrow_mut().take());
    unlock_windows();
    tabghost::shutdown();
}

/// The pointer is at `g` on the screen.
fn moved(s: &mut Session, ui: &AppWindow, g: (f64, f64)) {
    if g == s.last {
        return;
    }
    s.last = g;
    let scale = s.scale;
    let moved = (g.0 - s.start.0).abs().max((g.1 - s.start.1).abs()) / scale;
    // Where the pointer is in the source window, logical pixels.
    let (lx, ly) = ((g.0 - s.inner.0) / scale, (g.1 - s.inner.1) / scale);
    let carries_window = s.drag.only_tab();
    let outside = !carries_window
        && s.line
            .is_outside((lx, ly), (s.size.0 / scale, s.size.1 / scale));
    let hit = if moved < DRAG_START && s.drag.phase == Phase::Pressed {
        None
    } else {
        if s.all.is_none() {
            let all = windows::drop_candidates();
            s.others = all
                .iter()
                .filter(|c| c.id != s.drag.source)
                .cloned()
                .collect();
            s.all = Some(all);
        }
        let candidates = if carries_window {
            &s.others
        } else {
            s.all.as_deref().unwrap_or_default()
        };
        tabdrag::hit_test(g, candidates, s.drag.source)
    };
    let along = s.line.along((lx - s.grab.0, ly - s.grab.1));
    let target = s.line.target(along, s.drag.tabs);
    s.drag.apply(Input::Move(Motion {
        moved,
        outside,
        hit,
        target,
    }));
    show(s, ui, g);
}

/// Puts on the screen what the machine's phase says.
fn show(s: &mut Session, ui: &AppWindow, g: (f64, f64)) {
    let phase = s.drag.phase;
    if tabdrag::wants_lock(phase) && !s.shown.cursor {
        s.shown.cursor = true;
        tabdrag::apply_cursor(ui.window(), tabdrag::set_dragging(s.drag.source, true));
        lock_windows();
    }
    match phase {
        Phase::Reordering { target } => {
            hide_ghost(s);
            set_dock(s, None);
            s.shown.marks = Marking::Reorder;
            let (from, slot) = (s.drag.from, s.line.pitch);
            let at = (
                (g.0 - s.inner.0) / s.scale - s.grab.0,
                (g.1 - s.inner.1) / s.scale - s.grab.1,
            );
            let edge = s.line.along(at);
            let home = s.line.start + from as f64 * slot;
            let reach = (s.drag.tabs.saturating_sub(1 + from)) as f64 * slot;
            let offset = (edge - home).clamp(-(from as f64) * slot, reach);
            tabs::set_marks(ui, |place| {
                if place == from {
                    Marks {
                        mode: 1,
                        offset: offset as f32,
                        ..Marks::default()
                    }
                } else {
                    Marks {
                        offset: tabdrag::shift_for(place, from, target) as f32 * slot as f32,
                        ..Marks::default()
                    }
                }
            });
        }
        Phase::Floating | Phase::Docking(_) => {
            if tabdrag::dims_source(s.drag.only_tab()) {
                dim(s, ui);
            }
            let hit = match phase {
                Phase::Docking(hit) => Some(hit),
                _ => None,
            };
            set_dock(s, hit);
            float(s, ui, g, hit);
        }
        Phase::Idle | Phase::Pressed | Phase::Cancelled => {}
    }
}

/// The carried tab stays in its strip, dimmed, and the others in their places.
fn dim(s: &mut Session, ui: &AppWindow) {
    if s.shown.marks == Marking::Dim {
        return;
    }
    let from = s.drag.from;
    s.shown.marks = Marking::Dim;
    tabs::set_marks(ui, |place| Marks {
        mode: i32::from(place == from) * 2,
        ..Marks::default()
    });
}

/// What follows the pointer out in the open: the ghost, or for the only tab the window itself.
/// Over another window's strip it gets out of the way: the ghost is hidden, the window sits
/// just below the strip so the gap stays in view.
fn float(s: &mut Session, ui: &AppWindow, g: (f64, f64), hit: Option<Hit>) {
    if s.drag.only_tab() {
        let follow = (
            f64::from(s.window_start.0) + g.0 - s.start.0,
            f64::from(s.window_start.1) + g.1 - s.start.1,
        );
        // Over a strip the window sits just below it; beside a column, just to its right.
        let at = match hit.and_then(|h| s.others.iter().find(|c| c.id == h.window)) {
            Some(target) if target.vertical => {
                (target.outer.x + target.strip.w + 4.0 * s.scale, follow.1)
            }
            Some(target) => (follow.0, target.outer.y + target.strip.h + 4.0 * s.scale),
            None => follow,
        };
        let at = (at.0.round() as i32, at.1.round() as i32);
        if s.shown.placed != Some(at) {
            s.shown.placed = Some(at);
            s.shown.window_moved = true;
            ui.window().set_position(PhysicalPosition::new(at.0, at.1));
        }
    } else if hit.is_some() {
        hide_ghost(s);
    } else {
        let at = tabghost::origin(g, s.grab, s.scale);
        if s.shown.ghost {
            tabghost::move_to(at);
        } else {
            tabghost::show(s.item.clone(), &s.look, s.scale as f32, at);
            s.shown.ghost = true;
        }
    }
}

fn hide_ghost(s: &mut Session) {
    if s.shown.ghost {
        s.shown.ghost = false;
        tabghost::hide();
    }
}

/// Opens a gap in the strip of the window `hit` names (closing the one that was open).
fn set_dock(s: &mut Session, hit: Option<Hit>) {
    if s.shown.dock == hit {
        return;
    }
    if let Some(old) = s.shown.dock.take() {
        set_gap(old.window, None);
    }
    if let Some(hit) = hit {
        set_gap(hit.window, Some(hit.index));
        s.shown.dock = Some(hit);
    }
}

/// Window `window`'s strip makes room for a tab at place `index`, or (None) closes the gap.
pub fn set_gap(window: WindowId, index: Option<usize>) {
    let Some(ui) = windows::ui(window) else {
        return;
    };
    let slot = line_of(&ui).pitch as f32;
    let tail = index.is_some_and(|i| i >= usize::try_from(ui.get_tab_count()).unwrap_or(0));
    tabs::set_marks(&ui, |place| Marks {
        gap: if !tail && index == Some(place) {
            slot
        } else {
            0.0
        },
        ..Marks::default()
    });
    ui.global::<TabDrag>()
        .set_tail_gap(if tail { slot } else { 0.0 });
}

/// While a tab is dragged no window has resize edges: the window that holds the drag keeps
/// getting the pointer outside itself, where the backend would show a resize arrow for the side
/// it left by, and the borders of the others must not answer a stray press either.
fn lock_windows() {
    if tabdrag::set_resize_locked(true) {
        i_slint_backend_winit::set_resize_edges_suspended(true);
        windows::each_ui(|ui| ui.global::<TabDrag>().set_resize_locked(true));
    }
}

/// Gives the windows their resize edges back. Safe to repeat, and to call when no drag was on.
fn unlock_windows() {
    if tabdrag::set_resize_locked(false) {
        i_slint_backend_winit::set_resize_edges_suspended(false);
        windows::each_ui(|ui| ui.global::<TabDrag>().set_resize_locked(false));
    }
}

/// The safety net for the lock: with no drag running (it ended some way that did not say so, a
/// window went away, a button came up) the windows are unlocked.
fn settle_lock() {
    let running = SESSION.with(|s| s.borrow().as_ref().is_some_and(|s| s.drag.running()));
    if !running {
        unlock_windows();
    }
}

/// Takes what the drag put on the screen away, for the way it ended.
fn end_visuals(s: &mut Session, ui: Option<&AppWindow>, end: End) {
    teardown_with(s, ui, end);
    unlock_windows();
    // The pointer shape goes back, and Slint is told where the pointer is.
    if s.shown.cursor {
        s.shown.cursor = false;
        if let Some(ui) = ui {
            tabdrag::finish(ui, s.drag.source, s.pointer.get());
        } else {
            tabdrag::forget(s.drag.source);
        }
    }
    if let End::Commit(commit) = end {
        act(s, commit);
    }
}

fn teardown_with(s: &mut Session, ui: Option<&AppWindow>, end: End) {
    hide_ghost(s);
    // The gap stays until the tab is in (`windows::merge` closes it).
    if matches!(end, End::Commit(Commit::Merge(_))) {
        s.shown.dock = None;
    } else {
        set_dock(s, None);
    }
    // A reorder clears the marks together with the new order (`act`).
    if s.shown.marks != Marking::None && !matches!(end, End::Commit(Commit::Reorder { .. })) {
        s.shown.marks = Marking::None;
        if let Some(ui) = ui {
            tabs::set_marks(ui, |_| Marks::default());
        }
    }
    if end == End::Cancel
        && s.shown.window_moved
        && let Some(ui) = ui
    {
        s.shown.window_moved = false;
        ui.window()
            .set_position(PhysicalPosition::new(s.window_start.0, s.window_start.1));
    }
}

/// What letting go does to the tabs, on the next turn of the event loop (this runs inside the
/// window's event handler, and moving a tab borrows the window's `App`).
fn act(s: &Session, commit: Commit) {
    let tab = s.drag.tab;
    let app = s.app.clone();
    match commit {
        Commit::Nothing | Commit::WindowStays => {}
        Commit::Reorder { to } => {
            let weak = s.ui.clone();
            slint::Timer::single_shot(Duration::ZERO, move || {
                // The new order and the end of the marks arrive together, and the rows jump
                // to it: the layout has moved by exactly what they were shifted.
                if let Some(ui) = weak.upgrade() {
                    tabs::set_marks(&ui, |_| Marks {
                        instant: true,
                        ..Marks::default()
                    });
                }
                if let Some(app) = app.upgrade()
                    && let Ok(mut app) = app.try_borrow_mut()
                {
                    app.reorder_tab(tab, to);
                }
                let weak = weak.clone();
                slint::Timer::single_shot(SETTLE, move || {
                    if let Some(ui) = weak.upgrade() {
                        tabs::set_marks(&ui, |_| Marks::default());
                    }
                });
            });
        }
        Commit::NewWindow => {
            // The new window's tab comes under the pointer where it took hold of it.
            let at = if s.line.vertical {
                // The new window has the column too, its first row under the title bar and header.
                let header = f64::from(s.header_h);
                (
                    (s.last.0 - (ROW_INSET + s.grab.0) * s.scale).round() as i32,
                    (s.last.1 - (s.line.strip_h + header + s.grab.1) * s.scale).round() as i32,
                )
            } else {
                (
                    (s.last.0 - (s.line.start + s.grab.0) * s.scale).round() as i32,
                    (s.last.1 - (s.line.strip_h - STRIP_TAB_H + s.grab.1) * s.scale).round() as i32,
                )
            };
            slint::Timer::single_shot(Duration::ZERO, move || {
                if let Some(app) = app.upgrade()
                    && let Ok(mut app) = app.try_borrow_mut()
                {
                    app.move_tab_to_new_window(tab, Some(at));
                }
            });
        }
        Commit::Merge(hit) => {
            slint::Timer::single_shot(Duration::ZERO, move || {
                if let Some(app) = app.upgrade()
                    && let Ok(mut app) = app.try_borrow_mut()
                {
                    app.move_tab_to_window(tab, hit.window, Some(hit.index));
                }
                // Normally the target closed its gap as the tab came in.
                slint::Timer::single_shot(GAP_GRACE, move || set_gap(hit.window, None));
            });
        }
    }
}
