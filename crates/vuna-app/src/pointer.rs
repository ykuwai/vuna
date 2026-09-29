//! Where the pointer is over the window, asked of the system directly: winit reports files
//! dragged in from another app but not where they are dropped. X11 and Windows; elsewhere
//! (Wayland, macOS for now) `None`, and a drop is handled without a position.

use slint::winit_030::winit;

/// The pointer in the window's client area, in physical pixels.
pub fn in_window(window: &winit::window::Window) -> Option<(f64, f64)> {
    use winit::raw_window_handle::HasWindowHandle;
    let raw = window.window_handle().ok()?.as_raw();
    query(raw)
}

#[cfg(not(any(
    target_os = "windows",
    target_vendor = "apple",
    target_os = "android",
    target_arch = "wasm32"
)))]
fn query(raw: winit::raw_window_handle::RawWindowHandle) -> Option<(f64, f64)> {
    use winit::raw_window_handle::RawWindowHandle;
    use x11rb::protocol::xproto::ConnectionExt;
    let window = match raw {
        RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok()?,
        RawWindowHandle::Xcb(h) => h.window.get(),
        _ => return None,
    };
    let (conn, _) = x11rb::connect(None).ok()?;
    let reply = conn.query_pointer(window).ok()?.reply().ok()?;
    Some((f64::from(reply.win_x), f64::from(reply.win_y)))
}

#[cfg(windows)]
fn query(raw: winit::raw_window_handle::RawWindowHandle) -> Option<(f64, f64)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    use winit::raw_window_handle::RawWindowHandle;
    let RawWindowHandle::Win32(h) = raw else {
        return None;
    };
    let hwnd = h.hwnd.get() as *mut core::ffi::c_void;
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: plain Win32 calls on a point we own and the window's own handle.
    let ok = unsafe { GetCursorPos(&mut p) != 0 && ScreenToClient(hwnd, &mut p) != 0 };
    ok.then(|| (f64::from(p.x), f64::from(p.y)))
}

#[cfg(any(target_vendor = "apple", target_os = "android", target_arch = "wasm32"))]
fn query(_raw: winit::raw_window_handle::RawWindowHandle) -> Option<(f64, f64)> {
    None
}
