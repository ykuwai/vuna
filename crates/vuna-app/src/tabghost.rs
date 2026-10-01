//! The window that follows the pointer while a tab is pulled out of its strip (D-090).
//!
//! It is a lightweight stand-in, not the tab: a borderless strip with one tab that shows its
//! title and icon. A real window with the video in it would have to open the video again (an
//! mpv render context draws only into the GL context of its own window) and again on every
//! cancel; the stand-in costs one small window that is made once and shown and hidden after.
//! Where it is dropped, the tab becomes a window through the same path as before.
//!
//! It is not in the window registry (`windows.rs`): it is no vuna window, has no tabs and
//! doesn't count for closing the app.

use crate::{TabGhost, TabItem, Theme};
use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{ComponentHandle, PhysicalPosition, PhysicalSize};
use std::cell::{Cell, RefCell};

/// Logical size of the ghost: the tab and a little strip around it.
const SIZE: (f32, f32) = (204.0, 36.0);

/// Where the tab is inside the ghost, in logical pixels from its top left.
pub const TAB_AT: (f32, f32) = (4.0, 6.0);

thread_local! {
    static GHOST: RefCell<Option<TabGhost>> = const { RefCell::new(None) };
    static CREATING: Cell<bool> = const { Cell::new(false) };
    static HITTEST_DONE: Cell<bool> = const { Cell::new(false) };
}

/// The theme the ghost wears: the one of the window the tab comes from.
pub struct Look {
    pub dark: bool,
    pub accent: slint::Color,
    pub accent_on_light: slint::Color,
}

/// Whether the window being made is the ghost: the backend's window attributes are one hook for
/// every window (`main.rs`), which asks.
pub fn creating() -> bool {
    CREATING.with(Cell::get)
}

/// What sets the ghost apart as a window: no frame, above the others, never the one with the
/// keyboard focus (that would take it from the window the tab is dragged from, which then
/// believes the drag is cancelled), and on X11 outside the window manager's reach, which would
/// otherwise focus, decorate and place it.
pub fn attributes(attributes: winit::window::WindowAttributes) -> winit::window::WindowAttributes {
    use winit::window::WindowLevel;
    let attributes = attributes
        .with_decorations(false)
        .with_resizable(false)
        .with_active(false)
        .with_window_level(WindowLevel::AlwaysOnTop);
    #[cfg(x11_backend)]
    let attributes =
        winit::platform::x11::WindowAttributesExtX11::with_override_redirect(attributes, true);
    #[cfg(windows)]
    let attributes =
        winit::platform::windows::WindowAttributesExtWindows::with_skip_taskbar(attributes, true);
    attributes
}

fn with_ghost<R>(f: impl FnOnce(&TabGhost) -> R) -> Option<R> {
    GHOST.with(|g| g.borrow().as_ref().map(f))
}

fn make() -> Result<TabGhost, slint::PlatformError> {
    CREATING.with(|c| c.set(true));
    let made = TabGhost::new();
    CREATING.with(|c| c.set(false));
    let ghost = made?;
    ghost
        .window()
        .on_close_requested(|| slint::CloseRequestResponse::KeepWindowShown);
    Ok(ghost)
}

/// Shows the ghost carrying `item` with its top left corner at `at` (physical pixels), `scale`
/// the factor of the window the tab comes from, so it is as large as the tab was there.
pub fn show(item: TabItem, look: &Look, scale: f32, at: (i32, i32)) {
    let have = GHOST.with(|g| g.borrow().is_some());
    if !have {
        let began = std::time::Instant::now();
        match make() {
            Ok(ghost) => {
                tracing::debug!("tab ghost made in {:?}", began.elapsed());
                GHOST.with(|g| *g.borrow_mut() = Some(ghost));
            }
            Err(e) => {
                tracing::warn!("tab ghost: {e}");
                return;
            }
        }
    }
    with_ghost(|ghost| {
        let theme = ghost.global::<Theme>();
        theme.set_dark(look.dark);
        theme.set_accent(look.accent);
        theme.set_accent_on_light(look.accent_on_light);
        let window = ghost.window();
        let mut item = item;
        item.active = true;
        item.closing = false;
        item.settled = true;
        item.mode = 0;
        item.offset = 0.0;
        item.gap = 0.0;
        ghost.set_item(item);
        window.set_position(PhysicalPosition::new(at.0, at.1));
        if (window.scale_factor() - scale).abs() > f32::EPSILON {
            window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
        }
        window.set_size(PhysicalSize::new(
            (SIZE.0 * scale).round() as u32,
            (SIZE.1 * scale).round() as u32,
        ));
        let began = std::time::Instant::now();
        // The window itself is made here, in the hook that makes it a ghost.
        CREATING.with(|c| c.set(true));
        let shown = ghost.show();
        CREATING.with(|c| c.set(false));
        if let Err(e) = shown {
            tracing::warn!("tab ghost: {e}");
            return;
        }
        tracing::debug!("tab ghost shown in {:?}", began.elapsed());
        HITTEST_DONE.with(|d| d.set(false));
        pass_pointer_through(ghost);
    });
}

/// The pointer must reach the windows below the ghost. The winit window may not exist yet right
/// after `show`, so this is tried again on every move until it has been set.
fn pass_pointer_through(ghost: &TabGhost) {
    if HITTEST_DONE.with(Cell::get) {
        return;
    }
    let done = ghost
        .window()
        .with_winit_window(|w: &winit::window::Window| {
            let _ = w.set_cursor_hittest(false);
        });
    if done.is_some() {
        HITTEST_DONE.with(|d| d.set(true));
    }
}

/// Moves the ghost (it is showing).
pub fn move_to(at: (i32, i32)) {
    with_ghost(|ghost| {
        ghost
            .window()
            .set_position(PhysicalPosition::new(at.0, at.1));
        pass_pointer_through(ghost);
    });
}

/// Takes the ghost off the screen. Safe to call whenever.
pub fn hide() {
    with_ghost(|ghost| {
        let _ = ghost.hide();
    });
}

/// The ghost's top left corner for a pointer at `pointer` (physical pixels) that is `grab`
/// (logical pixels) from the top left of the tab it carries: the pointer stays where it
/// took hold of the tab.
pub fn origin(pointer: (f64, f64), grab: (f64, f64), scale: f64) -> (i32, i32) {
    (
        (pointer.0 - (f64::from(TAB_AT.0) + grab.0) * scale).round() as i32,
        (pointer.1 - (f64::from(TAB_AT.1) + grab.1) * scale).round() as i32,
    )
}

/// The app is closing: the ghost goes before the event loop does.
pub fn shutdown() {
    GHOST.with(|g| g.borrow_mut().take());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_stays_over_the_tab_it_took_hold_of() {
        // Took hold 30 px in and 10 px down in the tab, at 100 percent: the ghost's tab starts
        // there at (4, 6), so the ghost sits 34 px left of and 16 px above the pointer.
        assert_eq!(origin((500.0, 300.0), (30.0, 10.0), 1.0), (466, 284));
        // Doubled, the distances double.
        assert_eq!(origin((500.0, 300.0), (30.0, 10.0), 2.0), (432, 268));
        // Left of the screen's edge is fine.
        assert_eq!(origin((10.0, 5.0), (30.0, 10.0), 1.0), (-24, -11));
    }
}
