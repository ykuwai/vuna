//! Keeping the keyboard with the player across window state changes.
//!
//! Going full screen or maximizing makes some window managers (mutter on GNOME) re-map the
//! window and hand the focus to the app used before, so the arrow keys land in another program
//! until the window is clicked. After such a change vuna asks for its focus back, but only when
//! it had the focus when the change was requested and the user has not gone elsewhere since.
//! Slint's own focus is then given to the player's key scope unless a text field is in use.

use crate::AppWindow;
use crate::windows::WindowId;
use slint::ComponentHandle;
use slint::winit_030::{WinitWindowAccessor, winit};
use std::cell::RefCell;
use std::time::{Duration, Instant};

/// Checks after a state change, from the next turn of the event loop to a bit after the
/// window manager has settled.
const CHECKS: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_millis(150),
    Duration::from_millis(400),
];

/// A focus loss later than this after the request is the user's doing, not the window manager's.
const GRACE: Duration = Duration::from_millis(700);

/// Whether the window should ask the system for its focus back after a state change it asked for.
pub fn should_refocus_window(
    had_focus_at_request: bool,
    now_focused: bool,
    elapsed: Duration,
    user_moved_away: bool,
) -> bool {
    had_focus_at_request && !now_focused && !user_moved_away && elapsed <= GRACE
}

/// What one window knows about the focus since its last state change request.
#[derive(Clone, Copy, Default)]
struct Watch {
    focused: bool,
    /// The last request: whether the window had the focus then, and its number.
    request: Option<(bool, u32)>,
    /// The focus came back after the request and then went away again: the user's own doing.
    regained: bool,
    moved_away: bool,
    serial: u32,
}

thread_local! {
    static WATCHES: RefCell<Vec<(WindowId, Watch)>> = const { RefCell::new(Vec::new()) };
}

fn with_watch<R>(id: WindowId, f: impl FnOnce(&mut Watch) -> R) -> R {
    WATCHES.with(|w| {
        let mut w = w.borrow_mut();
        let at = match w.iter().position(|(i, _)| *i == id) {
            Some(at) => at,
            None => {
                w.push((id, Watch::default()));
                w.len() - 1
            }
        };
        f(&mut w[at].1)
    })
}

/// The window got or lost the system's keyboard focus (winit's `Focused`).
pub fn focus_changed(id: WindowId, focused: bool) {
    tracing::debug!("window {id} focus {focused}");
    with_watch(id, |w| {
        w.focused = focused;
        if w.request.is_some() {
            if focused {
                w.regained = true;
            } else if w.regained {
                w.moved_away = true;
            }
        }
    });
}

/// The window is going full screen, maximized or back, which may move the focus away from it.
pub fn state_change_requested(id: WindowId, ui: &AppWindow) {
    let serial = with_watch(id, |w| {
        w.serial = w.serial.wrapping_add(1);
        w.request = Some((w.focused, w.serial));
        w.regained = false;
        w.moved_away = false;
        w.serial
    });
    let at = Instant::now();
    for after in CHECKS {
        let weak = ui.as_weak();
        slint::Timer::single_shot(after, move || {
            if let Some(ui) = weak.upgrade() {
                check(id, &ui, serial, at);
            }
        });
    }
}

fn check(id: WindowId, ui: &AppWindow, serial: u32, at: Instant) {
    let (had_focus, focused, moved_away) = with_watch(id, |w| match w.request {
        Some((had, s)) if s == serial => (Some(had), w.focused, w.moved_away),
        _ => (None, w.focused, w.moved_away),
    });
    let Some(had_focus) = had_focus else {
        return;
    };
    if should_refocus_window(had_focus, focused, at.elapsed(), moved_away) {
        tracing::debug!("window {id} lost focus after a state change: asking for it back");
        ui.window()
            .with_winit_window(|w: &winit::window::Window| w.focus_window());
    }
    if had_focus && !moved_away {
        ui.invoke_refocus_keys();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOON: Duration = Duration::from_millis(100);

    #[test]
    fn asks_back_when_the_window_manager_took_the_focus() {
        assert!(should_refocus_window(true, false, SOON, false));
    }

    #[test]
    fn leaves_a_window_that_still_has_the_focus() {
        assert!(!should_refocus_window(true, true, SOON, false));
    }

    #[test]
    fn never_steals_from_a_window_that_was_not_in_use() {
        assert!(!should_refocus_window(false, false, SOON, false));
    }

    #[test]
    fn respects_the_user_going_elsewhere() {
        assert!(!should_refocus_window(true, false, SOON, true));
        assert!(!should_refocus_window(true, false, GRACE * 2, false));
    }

    #[test]
    fn a_focus_loss_after_regaining_it_is_the_users() {
        let id = 9_000_001;
        focus_changed(id, true);
        with_watch(id, |w| w.request = Some((true, 1)));
        focus_changed(id, false);
        assert!(!with_watch(id, |w| w.moved_away));
        focus_changed(id, true);
        focus_changed(id, false);
        assert!(with_watch(id, |w| w.moved_away));
    }
}
