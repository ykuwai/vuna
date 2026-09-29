//! Native file dialogs, parented to the vuna window and brought to the front.
//!
//! rfd talks to the XDG desktop portal on Linux, so the dialog is a window of another process.
//! Handing it our window as the parent (`x11:<xid>` or an xdg-foreign handle on Wayland) makes it
//! transient for vuna, but some X11 window managers (mutter's focus-stealing prevention) can still
//! map that foreign window behind ours, because it carries no user timestamp. Then the user sees
//! nothing and vuna looks stuck. On X11 we therefore also ask the window manager, the way a pager
//! would, to activate the dialog as soon as it shows up (see `front`).

use crate::AppWindow;
use slint::ComponentHandle as _;
use slint::winit_030::{WinitWindowAccessor, winit};

/// Gives `dialog` the vuna window as its parent. The second value is the window's X11 id when
/// running on X11, to be handed to [`raise_when_shown`].
pub fn parented(
    ui: &AppWindow,
    dialog: rfd::AsyncFileDialog,
) -> (rfd::AsyncFileDialog, Option<u32>) {
    let parented = ui
        .window()
        .with_winit_window(|w: &winit::window::Window| (dialog.clone().set_parent(w), x11_id(w)));
    match parented {
        Some((dialog, xid)) => {
            tracing::debug!("file dialog parent: X11 id {xid:?}");
            (dialog, xid)
        }
        None => {
            tracing::warn!("file dialog without a parent window: no winit window");
            (dialog, None)
        }
    }
}

fn x11_id(window: &winit::window::Window) -> Option<u32> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok(),
        RawWindowHandle::Xcb(h) => Some(h.window.get()),
        _ => None,
    }
}

/// Call right after the dialog was requested. On X11 this watches for the dialog's window and
/// activates it; on other platforms the parent handle is enough and this does nothing.
pub fn raise_when_shown(parent: Option<u32>) {
    #[cfg(not(any(
        target_os = "windows",
        target_vendor = "apple",
        target_os = "android",
        target_arch = "wasm32"
    )))]
    if let Some(parent) = parent {
        front::watch(parent);
    }
    #[cfg(any(
        target_os = "windows",
        target_vendor = "apple",
        target_os = "android",
        target_arch = "wasm32"
    ))]
    let _ = parent;
}

#[cfg(not(any(
    target_os = "windows",
    target_vendor = "apple",
    target_os = "android",
    target_arch = "wasm32"
)))]
mod front {
    use std::collections::HashSet;
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, Window,
    };
    use x11rb::rust_connection::RustConnection;

    /// How long to wait for the portal to show its dialog (a cold start can take a few seconds).
    const PATIENCE: Duration = Duration::from_secs(10);

    pub fn watch(parent: u32) {
        let spawned = std::thread::Builder::new()
            .name("vuna-dialog-front".into())
            .spawn(move || {
                if let Err(e) = run(parent) {
                    tracing::debug!("file dialog raise: {e}");
                }
            });
        if let Err(e) = spawned {
            tracing::debug!("file dialog raise: {e}");
        }
    }

    fn run(parent: u32) -> Result<(), Box<dyn std::error::Error>> {
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn.setup().roots[screen].root;
        let atom = |name: &[u8]| -> Result<u32, Box<dyn std::error::Error>> {
            Ok(conn.intern_atom(false, name)?.reply()?.atom)
        };
        let client_list = atom(b"_NET_CLIENT_LIST")?;
        let active = atom(b"_NET_ACTIVE_WINDOW")?;
        // Windows that were there before the dialog are never candidates.
        let mut seen: HashSet<Window> = clients(&conn, root, client_list)?.into_iter().collect();
        let start = Instant::now();
        while start.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(100));
            for window in clients(&conn, root, client_list)? {
                if !seen.insert(window) || !is_dialog(&conn, window, parent)? {
                    continue;
                }
                // Source 2 is "pager": window managers do not apply focus-stealing prevention.
                let event = ClientMessageEvent::new(32, window, active, [2, 0, 0, 0, 0]);
                conn.send_event(
                    false,
                    root,
                    EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                    event,
                )?;
                conn.flush()?;
                tracing::debug!("file dialog {window:#x} activated");
                return Ok(());
            }
        }
        Ok(())
    }

    fn clients(
        conn: &RustConnection,
        root: Window,
        client_list: u32,
    ) -> Result<Vec<Window>, Box<dyn std::error::Error>> {
        let reply = conn
            .get_property(false, root, client_list, AtomEnum::ANY, 0, 4096)?
            .reply()?;
        Ok(reply.value32().map(Iterator::collect).unwrap_or_default())
    }

    /// The portal's dialog: transient for vuna, or a window of one of the portal backends.
    fn is_dialog(
        conn: &RustConnection,
        window: Window,
        parent: u32,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let transient = conn
            .get_property(
                false,
                window,
                AtomEnum::WM_TRANSIENT_FOR,
                AtomEnum::WINDOW,
                0,
                1,
            )?
            .reply()?;
        if transient.value32().and_then(|mut v| v.next()) == Some(parent) {
            return Ok(true);
        }
        let class = conn
            .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)?
            .reply()?;
        // rfd falls back to zenity or kdialog when the portal is not reachable; those get no
        // parent from us at all.
        let class = String::from_utf8_lossy(&class.value).to_ascii_lowercase();
        Ok(["xdg-desktop-portal", "zenity", "kdialog"]
            .iter()
            .any(|name| class.contains(name)))
    }
}
