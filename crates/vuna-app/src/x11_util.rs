//! The X11 window id of a winit window, for the modules that talk to the X server themselves.

use slint::winit_030::winit;

/// The X11 id of `window`, or `None` when it is not an X11 window (Wayland, Windows, macOS).
// (`c_ulong` is 64 bits on Linux and 32 on Windows, where the conversion is the identity.)
#[allow(clippy::useless_conversion)]
pub fn x11_window(window: &winit::window::Window) -> Option<u32> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok(),
        RawWindowHandle::Xcb(h) => Some(h.window.get()),
        _ => None,
    }
}
