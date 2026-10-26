//! Where the pointer is, asked of the system directly: winit reports files dragged in from
//! another app but not where they are dropped, and a window that holds a pressed button gets
//! pointer events with coordinates outside itself, never the window under the pointer.
//! `in_window` is X11 and Windows; `global` is X11, Windows and macOS. Elsewhere (Wayland, where
//! clients can't know) `None`, and callers work without a position.

use slint::winit_030::winit;

/// The pointer in the window's client area, in physical pixels.
pub fn in_window(window: &winit::window::Window) -> Option<(f64, f64)> {
    query(window)
}

/// The pointer in `ui`'s window, in logical points (as Slint's coordinates).
pub fn in_points(ui: &crate::AppWindow) -> Option<(f64, f64)> {
    use slint::ComponentHandle;
    use slint::winit_030::WinitWindowAccessor;
    let scale = f64::from(ui.window().scale_factor());
    ui.window()
        .with_winit_window(|w: &winit::window::Window| in_window(w))
        .flatten()
        .map(|(x, y)| (x / scale, y / scale))
}

/// The pointer on the whole screen, in physical pixels from the screen's top left corner (the
/// same space as a window's `inner_position`). `window` says which display system to ask: it
/// must be one of our own windows.
pub fn global(window: &winit::window::Window) -> Option<(f64, f64)> {
    query_global(window)
}

/// One connection to the X server for the pointer queries, kept for the next ones (opening
/// one takes longer than a frame) and opened again after a failure.
#[cfg(x11_backend)]
fn with_x11<R>(
    f: impl FnOnce(&x11rb::rust_connection::RustConnection, u32) -> Option<R>,
) -> Option<R> {
    use std::cell::RefCell;
    use x11rb::connection::Connection;
    type Link = (x11rb::rust_connection::RustConnection, u32);
    thread_local! {
        static LINK: RefCell<Option<Link>> = const { RefCell::new(None) };
    }
    LINK.with(|link| {
        let mut link = link.borrow_mut();
        if link.is_none() {
            let (conn, screen) = x11rb::connect(None).ok()?;
            let root = conn.setup().roots.get(screen)?.root;
            *link = Some((conn, root));
        }
        let (conn, root) = link.as_ref()?;
        let answer = f(conn, *root);
        if answer.is_none() {
            *link = None;
        }
        answer
    })
}

#[cfg(x11_backend)]
fn query(window: &winit::window::Window) -> Option<(f64, f64)> {
    use x11rb::protocol::xproto::ConnectionExt;
    let window = crate::x11_util::x11_window(window)?;
    with_x11(|conn, _| {
        let reply = conn.query_pointer(window).ok()?.reply().ok()?;
        Some((f64::from(reply.win_x), f64::from(reply.win_y)))
    })
}

#[cfg(x11_backend)]
fn query_global(window: &winit::window::Window) -> Option<(f64, f64)> {
    use x11rb::protocol::xproto::ConnectionExt;
    // A Wayland window has no X id: its session may still have an X server (XWayland), which
    // knows nothing about the pointer over Wayland windows.
    crate::x11_util::x11_window(window)?;
    with_x11(|conn, root| {
        let reply = conn.query_pointer(root).ok()?.reply().ok()?;
        Some((f64::from(reply.root_x), f64::from(reply.root_y)))
    })
}

/// The size of the X screen in physical pixels, for an X server that describes no monitor (a
/// remote desktop, a virtual display): its one screen is the whole root window. `None` on
/// Wayland and the other systems.
#[cfg(x11_backend)]
pub fn x11_screen_size(window: &winit::window::Window) -> Option<(u32, u32)> {
    use x11rb::protocol::xproto::ConnectionExt;
    crate::x11_util::x11_window(window)?;
    with_x11(|conn, root| {
        let reply = conn.get_geometry(root).ok()?.reply().ok()?;
        Some((u32::from(reply.width), u32::from(reply.height)))
    })
}

#[cfg(not(x11_backend))]
pub fn x11_screen_size(_window: &winit::window::Window) -> Option<(u32, u32)> {
    None
}

#[cfg(windows)]
fn query(window: &winit::window::Window) -> Option<(f64, f64)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let RawWindowHandle::Win32(h) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    let hwnd = h.hwnd.get() as *mut core::ffi::c_void;
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: plain Win32 calls on a point we own and the window's own handle.
    let ok = unsafe { GetCursorPos(&mut p) != 0 && ScreenToClient(hwnd, &mut p) != 0 };
    ok.then(|| (f64::from(p.x), f64::from(p.y)))
}

#[cfg(windows)]
fn query_global(_window: &winit::window::Window) -> Option<(f64, f64)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: a plain Win32 call on a point we own.
    let ok = unsafe { GetCursorPos(&mut p) != 0 };
    ok.then(|| (f64::from(p.x), f64::from(p.y)))
}

/// Cocoa's origin is the bottom left of the primary screen, in points; winit's window
/// positions are from its top left, in physical pixels (points times the screen's factor).
#[cfg(target_os = "macos")]
fn query_global(_window: &winit::window::Window) -> Option<(f64, f64)> {
    use objc2_app_kit::{NSEvent, NSScreen};
    use objc2_foundation::MainThreadMarker;
    let mtm = MainThreadMarker::new()?;
    let screens = NSScreen::screens(mtm);
    let primary = screens.iter().next()?;
    let scale = primary.backingScaleFactor();
    // SAFETY: a class method that only reads the pointer's position.
    let p = unsafe { NSEvent::mouseLocation() };
    Some((p.x * scale, (primary.frame().size.height - p.y) * scale))
}

#[cfg(any(target_os = "android", target_arch = "wasm32"))]
fn query_global(_window: &winit::window::Window) -> Option<(f64, f64)> {
    None
}

/// Where the last pointer move of a window was seen, in physical pixels of its client area. For
/// the systems that cannot be asked where the pointer is (macOS, Wayland-less targets): the
/// window's own events say.
static LAST_SEEN: std::sync::Mutex<Option<(f64, f64)>> = std::sync::Mutex::new(None);

/// A pointer move or leave in a window (`None`), as winit reports it.
pub fn note_moved(position: Option<(f64, f64)>) {
    if let Ok(mut last) = LAST_SEEN.lock() {
        *last = position;
    }
}

#[cfg(any(target_vendor = "apple", target_os = "android", target_arch = "wasm32"))]
fn query(_window: &winit::window::Window) -> Option<(f64, f64)> {
    None
}

/// [`in_points`], or where the window's own events last saw the pointer when the system cannot be
/// asked (macOS): good for a wheel turn, which comes from a pointer that has just moved there.
pub fn seen_in_points(ui: &crate::AppWindow) -> Option<(f64, f64)> {
    use slint::ComponentHandle;
    in_points(ui).or_else(|| {
        let (x, y) = LAST_SEEN.lock().ok().and_then(|last| *last)?;
        let scale = f64::from(ui.window().scale_factor());
        Some((x / scale, y / scale))
    })
}

/// How tall the system's mouse pointer is, in physical pixels (32 unless the user made it bigger
/// in the system settings). Only Windows keeps this where a program can read it; elsewhere 0,
/// which asks for no extra room.
#[cfg(windows)]
pub fn cursor_size() -> u32 {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let key: Vec<u16> = "Control Panel\\Cursors\0".encode_utf16().collect();
    let name: Vec<u16> = "CursorBaseSize\0".encode_utf16().collect();
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: both names are NUL-terminated; `value` has room for the `size` bytes asked for.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    if status == 0 {
        value.clamp(16, 512)
    } else {
        32
    }
}

#[cfg(not(windows))]
pub fn cursor_size() -> u32 {
    0
}
