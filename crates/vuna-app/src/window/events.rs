//! Raw window events, the auto-hiding controls, and the title bar's move, resize and close.

use crate::app::{self, App};
use crate::codes::ResizeEdge;
use crate::sync::MutexExt;
use crate::windows::WindowId;
use crate::{
    AppWindow, WindowResize, appearance, dragout, pinch, refocus, resize, tabdrag, tabdrive,
    windows, zoom,
};
use slint::ComponentHandle;
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The window counts as being resized until this long after its last size change.
const RESIZE_SETTLE: Duration = Duration::from_millis(150);

/// The least time between two zoom steps of the Ctrl wheel.
const ZOOM_STEP_GAP: std::time::Duration = std::time::Duration::from_millis(160);

/// After we hand a move/resize to the window manager, it owns the pointer and our window never
/// sees the button release. Slint would keep the title bar's touch area "pressed" and route every
/// later click to it (the window then felt stuck in drag mode). Tell Slint the button went up,
/// outside the window so it doesn't count as a click.
fn release_pointer_after_wm_grab(weak: &slint::Weak<AppWindow>) {
    let weak = weak.clone();
    slint::Timer::single_shot(Duration::ZERO, move || {
        if let Some(ui) = weak.upgrade() {
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerReleased {
                    position: slint::LogicalPosition::new(-100.0, -100.0),
                    button: slint::platform::PointerEventButton::Left,
                });
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerExited);
        }
    });
}

/// The pointer went outside the window's client area (or winit says it left).
fn pointer_left_window(window: &slint::Window, event: &winit::event::WindowEvent) -> bool {
    use winit::event::WindowEvent as E;
    match event {
        E::CursorLeft { .. } => true,
        E::CursorMoved { position, .. } => {
            let size = window.size();
            position.x < 0.0
                || position.y < 0.0
                || position.x >= f64::from(size.width)
                || position.y >= f64::from(size.height)
        }
        _ => false,
    }
}

/// What a drag out of the window (dragout.rs) does to the pointer while it runs: the drop
/// target's answer, as a cursor. May be called from any thread.
fn drag_out_cursor(weak: slint::Weak<AppWindow>) -> dragout::CursorSink {
    let weak = Mutex::new(weak);
    Arc::new(move |icon| {
        let weak = weak.locked().clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                ui.window()
                    .with_winit_window(|w: &winit::window::Window| w.set_cursor(icon));
            }
        });
    })
}

/// The direction a title bar resize handle (`window-resize`) grabs. Anything but the numbers
/// 0 to 6 is the west edge.
fn resize_direction(handle: i32) -> winit::window::ResizeDirection {
    use winit::window::ResizeDirection as D;
    match ResizeEdge::from_i32(handle).unwrap_or(ResizeEdge::West) {
        ResizeEdge::East => D::East,
        ResizeEdge::North => D::North,
        ResizeEdge::NorthEast => D::NorthEast,
        ResizeEdge::NorthWest => D::NorthWest,
        ResizeEdge::South => D::South,
        ResizeEdge::SouthEast => D::SouthEast,
        ResizeEdge::SouthWest => D::SouthWest,
        ResizeEdge::West => D::West,
    }
}

/// Raw window events: pointer enter/leave/move for the controls, and file drops.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>, id: WindowId, pacer: Rc<resize::Pacer>) {
    let app = app.clone();
    let weak = ui.as_weak();
    let resize_done = slint::Timer::default();
    let cursor = drag_out_cursor(ui.as_weak());
    let zoom_modifier = Cell::new(false);
    // The wheel turns that has not made a zoom step yet, and when the last step was made: a
    // mouse that sends many turns for one notch makes one step, not a jump to 300 %.
    let wheel_turns = Cell::new(0.0f64);
    let wheel_step_at: Cell<Option<std::time::Instant>> = Cell::new(None);
    let pinch = std::cell::RefCell::new(pinch::Detector::default());
    ui.window().on_winit_window_event(move |window, event| {
        use winit::event::WindowEvent as E;
        if let EventResult::PreventDefault = pacer.on_window_event(window, event) {
            return EventResult::PreventDefault;
        }
        // A card carried out of the window is dragged on into other apps (D-046). Only the
        // window it started from feeds the drag.
        if dragout::running() {
            if windows::drag_source() == Some(id) {
                dragout::window_event(event);
            }
        } else if pointer_left_window(window, event) {
            let carried = app.try_borrow().ok().and_then(|a| a.carried_files());
            if let Some(carried) = carried {
                let outcome = window
                    .with_winit_window(|w: &winit::window::Window| {
                        dragout::start(w, &carried.paths, carried.thumbnail.as_deref(), &cursor)
                    })
                    .unwrap_or(dragout::Outcome::Unsupported);
                if outcome != dragout::Outcome::Unsupported {
                    windows::set_drag_source(Some(id));
                    if let Ok(app) = app.try_borrow() {
                        app.end_carry();
                    }
                    release_pointer_after_wm_grab(&weak);
                }
            }
        }
        // A dragged tab (D-090): the pointer, the button, Escape and the focus. The Escape that
        // cancels a drag is not for the window.
        if let EventResult::PreventDefault = tabdrive::window_event(window, event, id, &weak) {
            return EventResult::PreventDefault;
        }
        // A carried tab (D-089) is let go, or the window loses its pointer: the grabbing hand
        // goes, whatever else happens to the tab.
        if matches!(
            event,
            E::MouseInput {
                state: winit::event::ElementState::Released,
                button: winit::event::MouseButton::Left,
                ..
            } | E::Focused(false)
        ) {
            tabdrag::apply_cursor(window, tabdrag::set_dragging(id, false));
        }
        if let E::ThemeChanged(theme) = event {
            appearance::winit_theme_changed(*theme);
        }
        // The OS's scale factor changed: Slint's is that times the zoom (zoom.rs).
        if let E::ScaleFactorChanged { scale_factor, .. } = event
            && zoom::os_scale_changed(id, *scale_factor)
        {
            return EventResult::PreventDefault;
        }
        if let E::Focused(focused) = event {
            refocus::focus_changed(id, *focused);
            if *focused {
                // The window used last gets later launches' files and MCP commands without a
                // tab (D-062). Coming from another window of the app, its Home catches up with
                // what was changed there meanwhile (favorites, playlists, history). Looking at
                // the volumes again is cheap, and covers a plug or unplug whose notice the OS
                // did not send (D-084).
                let app = app.try_borrow().ok();
                if let Some(app) = &app {
                    app.note_window_activated();
                }
                crate::volumes::rescan();
                if let Some(app) = &app {
                    app.live_recheck_on_focus();
                }
                // Asked even when the app is busy: it also records this window as the last used.
                let from_other = windows::activated(id);
                if from_other && let Some(app) = &app {
                    app.refresh_history();
                }
            } else {
                // Menus and dropdowns do not outlast the window's focus: they would be waiting,
                // open, when the user comes back.
                weak.upgrade().inspect(|ui| ui.invoke_dismiss_popups());
                // A held `.` or `,` ends with the focus: its key-up goes to the other window.
                if let Ok(mut app) = app.try_borrow_mut() {
                    app.video_edit_key_up();
                    app.hold_play_end();
                }
            }
        }
        // Ctrl (⌘) + wheel zooms, like a browser (the thumbnails, on a folder page that shows
        // photos). Slint would scroll the page instead.
        match event {
            E::CursorMoved { position, .. } => {
                crate::pointer::note_moved(Some((position.x, position.y)))
            }
            E::CursorLeft { .. } => crate::pointer::note_moved(None),
            _ => {}
        }
        match event {
            E::ModifiersChanged(m) => {
                zoom_modifier.set(m.state().control_key() || m.state().super_key());
                pinch
                    .borrow_mut()
                    .control(m.state().control_key(), std::time::Instant::now());
            }
            E::MouseWheel { delta, .. } if zoom_modifier.get() => {
                // Over the video editor's strip the wheel zooms the strip (its own handler),
                // not the window.
                if app
                    .try_borrow()
                    .is_ok_and(|a| a.video_edit_pointer_on_band())
                {
                    return EventResult::Propagate;
                }
                // A notch is a turn of 1 (a line); pixels are 40 to the line.
                let y = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => *y as f64,
                    winit::event::MouseScrollDelta::PixelDelta(p) => p.y / 40.0,
                };
                // Windows sends a touchpad's pinch as this too. Over a video or a photo it makes
                // the picture larger, and a pinch never changes the size of the whole window.
                if cfg!(windows) {
                    let focused = window
                        .with_winit_window(|w: &winit::window::Window| w.has_focus())
                        .unwrap_or(true);
                    let pinched = pinch
                        .borrow_mut()
                        .wheel(y, focused, std::time::Instant::now());
                    let at = app.try_borrow().ok().and_then(|a| a.pointer.get());
                    if at.is_some_and(|at| pinch::over_picture(window, at, y)) {
                        wheel_turns.set(0.0);
                        return EventResult::PreventDefault;
                    }
                    if pinched && !app.try_borrow().is_ok_and(|a| a.thumb_keys_apply()) {
                        return EventResult::PreventDefault;
                    }
                }
                // Turns the other way start again; a step needs a whole turn, and the steps
                // are at least [`ZOOM_STEP_GAP`] apart.
                if y * wheel_turns.get() < 0.0 {
                    wheel_turns.set(0.0);
                }
                wheel_turns.set(wheel_turns.get() + y);
                let ready = wheel_step_at
                    .get()
                    .is_none_or(|at| at.elapsed() >= ZOOM_STEP_GAP);
                if wheel_turns.get().abs() >= 1.0
                    && ready
                    && let Ok(mut app) = app.try_borrow_mut()
                {
                    app.zoom_or_thumbs(if wheel_turns.get() > 0.0 { 1 } else { -1 });
                    wheel_turns.set(0.0);
                    wheel_step_at.set(Some(std::time::Instant::now()));
                }
                return EventResult::PreventDefault;
            }
            _ => {}
        }
        // While the window is being resized, layout that follows its size jumps straight to
        // the new place instead of easing there (it would trail behind the pointer).
        if let E::Resized(_) = event
            && let Some(ui) = weak.upgrade()
        {
            ui.global::<WindowResize>().set_active(true);
            let weak = weak.clone();
            resize_done.start(slint::TimerMode::SingleShot, RESIZE_SETTLE, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.global::<WindowResize>().set_active(false);
                }
            });
        }
        // What moves the keyboard next, for the texts that can be selected (`KeyFocus`).
        let by_pointer = match event {
            E::MouseInput { .. } | E::Touch(_) => Some(true),
            E::KeyboardInput { .. } => Some(false),
            _ => None,
        };
        if let Some(by_pointer) = by_pointer
            && let Some(ui) = weak.upgrade()
        {
            ui.global::<crate::KeyFocus>().set_by_pointer(by_pointer);
        }
        let Ok(mut app) = app.try_borrow_mut() else {
            return EventResult::Propagate;
        };
        // A click or the wheel is the pointer too: a paused video's bar comes back (D-097).
        if matches!(event, E::MouseInput { .. } | E::MouseWheel { .. }) {
            app.last_input = crate::feedback::Input::Pointer;
            app.pointer_woke_up(None);
        }
        // A press of the pointer: the search box lets go of the keyboard when it is outside it.
        if let E::MouseInput {
            state: winit::event::ElementState::Pressed,
            ..
        } = event
            && let Some(at) = app.pointer.get()
        {
            app.ui().invoke_pointer_pressed(at.x, at.y);
        }
        match event {
            E::CursorMoved { position, .. } => {
                app.pointer_inside = true;
                let scale = app.ui().window().scale_factor();
                let at = slint::LogicalPosition::new(
                    position.x as f32 / scale,
                    position.y as f32 / scale,
                );
                let moved = app.pointer.get() != Some(at);
                app.pointer.set(Some(at));
                app.pointer_woke_up(Some(at));
                app.pointer_activity(moved);
            }
            E::CursorEntered { .. } => {
                app.pointer_inside = true;
                app.pointer_anchor = None;
                app.pointer_activity(true);
            }
            E::CursorLeft { .. } => {
                app.pointer_inside = false;
                app.pointer.set(None);
            }
            // The mouse's back and forward buttons walk the browse tab's history (D-056).
            E::MouseInput {
                state: winit::event::ElementState::Pressed,
                button:
                    button @ (winit::event::MouseButton::Back | winit::event::MouseButton::Forward),
                ..
            } => {
                if app.history_step(*button == winit::event::MouseButton::Forward) {
                    return EventResult::PreventDefault;
                }
            }
            E::HoveredFile(path) => app.drop_event(app::DropEvent::Hovered(path.clone())),
            E::HoveredFileCancelled => app.drop_event(app::DropEvent::Cancelled),
            E::DroppedFile(path) => app.drop_event(app::DropEvent::Dropped(path.clone())),
            _ => {}
        }
        EventResult::Propagate
    });
}

/// Controls auto-hide.
pub(super) fn controls_timer(app: &Rc<RefCell<App>>) -> slint::Timer {
    let controls_timer = slint::Timer::default();
    let app = app.clone();
    controls_timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(100),
        move || {
            if let Ok(mut app) = app.try_borrow_mut()
                && !app.window_gone()
            {
                app.update_controls();
                app.save_position(false);
            }
        },
    );
    controls_timer
}

/// Our own title bar: move, resize, minimize, maximize, close.
pub(super) fn title_bar(ui: &AppWindow, id: WindowId) {
    let weak = ui.as_weak();
    ui.on_window_drag(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().with_winit_window(|w: &winit::window::Window| {
                let _ = w.drag_window();
            });
            release_pointer_after_wm_grab(&weak);
        }
    });
    let weak = ui.as_weak();
    ui.on_window_resize(move |direction| {
        // A tab is being dragged: no window starts a resize from a stray press (D-113).
        if tabdrag::resize_locked() {
            return;
        }
        let direction = resize_direction(direction);
        if let Some(ui) = weak.upgrade() {
            release_pointer_after_wm_grab(&weak);
            ui.window().with_winit_window(|w: &winit::window::Window| {
                let _ = w.drag_resize_window(direction);
            });
        }
    });
    let weak = ui.as_weak();
    ui.on_window_minimize(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().set_minimized(true);
        }
    });
    let weak = ui.as_weak();
    ui.on_window_toggle_maximize(move || {
        if let Some(ui) = weak.upgrade() {
            let maximized = !ui.window().is_maximized();
            ui.window().set_maximized(maximized);
            ui.set_is_maximized(maximized);
            refocus::state_change_requested(id, &ui);
        }
    });
    // This window only (D-062): the last one quits the app.
    ui.on_window_close(move || windows::request_close(id));
    // The system's close (Alt+F4, the taskbar's menu) goes the same way.
    ui.window().on_close_requested(move || {
        windows::request_close(id);
        slint::CloseRequestResponse::KeepWindowShown
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::window::ResizeDirection as D;

    #[test]
    fn resize_handles_keep_their_numbers() {
        let expected = [
            D::East,
            D::North,
            D::NorthEast,
            D::NorthWest,
            D::South,
            D::SouthEast,
            D::SouthWest,
            D::West,
        ];
        for (n, want) in expected.into_iter().enumerate() {
            assert_eq!(resize_direction(n as i32), want);
        }
        // Not a handle: the west edge, as before.
        assert_eq!(resize_direction(8), D::West);
        assert_eq!(resize_direction(-1), D::West);
    }
}
