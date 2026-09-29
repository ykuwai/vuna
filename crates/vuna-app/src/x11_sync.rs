//! `_NET_WM_SYNC_REQUEST` for X11 window managers (EWMH "sync request" protocol).
//!
//! Without it, a compositing window manager (mutter, KWin, ...) resizes the window as fast as the
//! pointer moves and shows whatever is in the window at that moment: the old picture at the new
//! size, or an empty strip along the edge that moved, until the app catches up. With it, the WM
//! asks before each size change and waits until the app says (through an XSync counter) that it
//! has drawn that size, so the edge and the contents move together, one finished frame at a time.
//!
//! winit 0.30 doesn't implement the protocol, and it drops the WM's `ClientMessage` without
//! telling us. The message is only ever sent to the connection that created the window (winit's),
//! so we read it on its way in: an Xlib wire-to-event hook for `ClientMessage` on winit's display,
//! chained to the previous converter, records the requested value. The counter itself lives on a
//! connection of our own (any client may set a counter), kept open as long as the window.

use slint::winit_030::winit;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use x11_dl::xlib;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::sync::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{self, ConnectionExt as _};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// The latest sync request per window, `(window, value, when Xlib read it)`, written by the
/// Xlib hook.
static REQUESTS: Mutex<Vec<(u32, u64, Instant)>> = Mutex::new(Vec::new());
/// What the hook needs: the atoms it matches and the converter it wraps.
static HOOK: OnceLock<Hook> = OnceLock::new();

struct Hook {
    wm_protocols: std::ffi::c_ulong,
    sync_request: u64,
    previous: unsafe extern "C" fn(*mut xlib::Display, *mut xlib::XEvent, *mut xlib::xEvent) -> i32,
    /// Keeps libX11 loaded for the function pointers (winit has it open as well).
    _xlib: xlib::Xlib,
}

/// Xlib's wire-to-event converter for `ClientMessage`, wrapped. Runs inside Xlib with the display
/// locked: no Xlib calls here, only the previous converter and a note of the request.
unsafe extern "C" fn on_client_message(
    display: *mut xlib::Display,
    event: *mut xlib::XEvent,
    wire: *mut xlib::xEvent,
) -> i32 {
    let Some(hook) = HOOK.get() else {
        return 0;
    };
    // SAFETY: the arguments are Xlib's own, passed through unchanged.
    let converted = unsafe { (hook.previous)(display, event, wire) };
    if converted != 0 {
        // SAFETY: Xlib just filled `event` in; for this event number it is a client message.
        let message: &xlib::XClientMessageEvent = unsafe { (*event).as_ref() };
        if message.type_ == xlib::ClientMessage
            && message.message_type == hook.wm_protocols
            && message.format == 32
            && message.data.get_long(0) as u64 & 0xffff_ffff == hook.sync_request
        {
            let lo = message.data.get_long(2) as u64 & 0xffff_ffff;
            let hi = message.data.get_long(3) as u64 & 0xffff_ffff;
            let window = message.window as u32;
            if let Ok(mut requests) = REQUESTS.lock() {
                requests.retain(|(w, _, _)| *w != window);
                requests.push((window, hi << 32 | lo, Instant::now()));
            }
        }
    }
    converted
}

/// The sync counter of one window.
pub struct WindowSync {
    conn: RustConnection,
    window: u32,
    counter: sync::Counter,
}

impl WindowSync {
    /// Sets up the protocol for `window` if it is an X11 window; `None` elsewhere (Wayland) or if
    /// the server lacks the XSync extension.
    pub fn attach(window: &winit::window::Window) -> Option<Self> {
        use winit::raw_window_handle::{
            HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
        };
        let RawDisplayHandle::Xlib(display) = window.display_handle().ok()?.as_raw() else {
            return None;
        };
        let xid = match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok()?,
            RawWindowHandle::Xcb(h) => h.window.get(),
            _ => return None,
        };
        let display = display.display?.as_ptr() as *mut xlib::Display;
        match Self::set_up(display, xid) {
            Ok(sync) => Some(sync),
            Err(e) => {
                tracing::warn!("X11 resize sync not available: {e}");
                None
            }
        }
    }

    fn set_up(
        display: *mut xlib::Display,
        window: u32,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let x = xlib::Xlib::open()?;
        // Our own connection, to the same server as winit's display.
        // SAFETY: `display` is winit's live Xlib display; XDisplayString only reads its name.
        let name = unsafe {
            let s = (x.XDisplayString)(display);
            (!s.is_null())
                .then(|| std::ffi::CStr::from_ptr(s).to_str().ok().map(String::from))
                .flatten()
        };
        let (conn, _) = x11rb::connect(name.as_deref())?;
        conn.extension_information(sync::X11_EXTENSION_NAME)?
            .ok_or("no XSync extension")?;
        conn.sync_initialize(3, 1)?.reply()?;
        let atom = |name: &[u8]| -> Result<u32, Box<dyn std::error::Error>> {
            Ok(conn.intern_atom(false, name)?.reply()?.atom)
        };
        let wm_protocols = atom(b"WM_PROTOCOLS")?;
        let sync_request = atom(b"_NET_WM_SYNC_REQUEST")?;
        let counter_atom = atom(b"_NET_WM_SYNC_REQUEST_COUNTER")?;

        // The hook goes in first, so that no request can slip past once the WM knows.
        if HOOK.get().is_none() {
            // SAFETY: installs a converter for ClientMessage on winit's display; ours chains to
            // the one it replaces. Called on the UI thread, which owns the display.
            let previous = unsafe {
                (x.XESetWireToEvent)(display, xlib::ClientMessage, Some(on_client_message))
            };
            let Some(previous) = previous else {
                // SAFETY: as above; put back Xlib's default converter.
                unsafe { (x.XESetWireToEvent)(display, xlib::ClientMessage, None) };
                return Err("no previous ClientMessage converter".into());
            };
            let _ = HOOK.set(Hook {
                wm_protocols: wm_protocols.into(),
                sync_request: u64::from(sync_request),
                previous,
                _xlib: x,
            });
        }

        let counter = conn.generate_id()?;
        conn.sync_create_counter(counter, sync::Int64 { hi: 0, lo: 0 })?
            .check()?;
        conn.change_property32(
            xproto::PropMode::REPLACE,
            window,
            counter_atom,
            xproto::AtomEnum::CARDINAL,
            &[counter],
        )?;
        // Add the protocol to the ones winit declared (WM_DELETE_WINDOW, _NET_WM_PING).
        let mut protocols: Vec<u32> = conn
            .get_property(false, window, wm_protocols, xproto::AtomEnum::ATOM, 0, 64)?
            .reply()?
            .value32()
            .map(Iterator::collect)
            .unwrap_or_default();
        if !protocols.contains(&sync_request) {
            protocols.push(sync_request);
            conn.change_property32(
                xproto::PropMode::REPLACE,
                window,
                wm_protocols,
                xproto::AtomEnum::ATOM,
                &protocols,
            )?;
        }
        // Keep the top-left of the old picture on a size change instead of discarding all of
        // it (X's default "forget" gravity also sends an Expose, i.e. an extra redraw, each time).
        conn.change_window_attributes(
            window,
            &xproto::ChangeWindowAttributesAux::new().bit_gravity(xproto::Gravity::NORTH_WEST),
        )?;
        conn.flush()?;
        Ok(WindowSync {
            conn,
            window,
            counter,
        })
    }

    /// The value of the window manager's latest unanswered request and when Xlib read it.
    pub fn take_request(&self) -> Option<(u64, Instant)> {
        let mut requests = REQUESTS.lock().ok()?;
        let at = requests.iter().position(|(w, _, _)| *w == self.window)?;
        let (_, value, read) = requests.swap_remove(at);
        Some((value, read))
    }

    /// Tells the window manager the frame for request `value` is on screen.
    pub fn answer(&self, value: u64) {
        let value = sync::Int64 {
            hi: (value >> 32) as i32,
            lo: value as u32,
        };
        if self.conn.sync_set_counter(self.counter, value).is_ok() {
            let _ = self.conn.flush();
        }
    }
}

impl Drop for WindowSync {
    fn drop(&mut self) {
        let _ = self.conn.sync_destroy_counter(self.counter);
        let _ = self.conn.flush();
    }
}
