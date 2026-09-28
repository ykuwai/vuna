//! A minimal XDND *source* (protocol version 5) that works next to a winit window.
//!
//! Design: winit owns its X connection and event loop, and silently drops any ClientMessage or
//! SelectionRequest it does not know. So the drag runs on a *second* X connection of our own:
//! an unmapped InputOnly window owns `XdndSelection` and is named as the source in every XDND
//! message, which makes targets send `XdndStatus`/`XdndFinished` and selection requests to *our*
//! connection. A background thread serves those.
//!
//! We do not grab the pointer. The button press that started the drag gave winit's window an
//! implicit pointer grab, so winit keeps delivering `CursorMoved` (also outside the window) and
//! the final `MouseInput::Released`. The UI thread forwards those to [`XdndSource::motion`] and
//! [`XdndSource::drop`]. Side effect we want: the toolkit (Slint) sees the release itself, so no
//! synthetic `PointerReleased` is needed on X11.
//!
//! Spec: <https://www.freedesktop.org/wiki/Specifications/XDND/>

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureWindowAux,
    ConnectionExt as _, CreateWindowAux, EventMask, PropMode, SELECTION_NOTIFY_EVENT,
    SelectionNotifyEvent, SelectionRequestEvent, StackMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::NONE;

x11rb::atom_manager! {
    pub Atoms: AtomsCookie {
        XdndAware,
        XdndProxy,
        XdndSelection,
        XdndTypeList,
        XdndActionList,
        XdndEnter,
        XdndPosition,
        XdndStatus,
        XdndLeave,
        XdndDrop,
        XdndFinished,
        XdndActionCopy,
        TARGETS,
        UTF8_STRING,
        TEXT_URI_LIST: b"text/uri-list",
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DND,
        VUNA_DRAG_TIMESTAMP,
    }
}

/// Our XDND protocol version.
const XDND_VERSION: u32 = 5;
/// Size of the feedback window that follows the pointer.
const ICON_SIZE: u16 = 48;
/// The feedback window sits this far below-right of the hotspot, so it is never the window
/// under the pointer when we look for the drop target.
const ICON_OFFSET: i16 = 14;

/// What the UI thread hears back from the background thread.
#[derive(Debug, Clone, Copy)]
pub enum Feedback {
    /// Current target (if any) and whether it accepts the drop.
    Status { target: Option<u32>, accepted: bool },
    /// The drag is over. `transferred` = the target said it took the data.
    Finished { transferred: bool },
}

#[derive(Clone, Copy, Debug)]
struct Target {
    window: Window,
    /// Where messages go (`XdndProxy`, or the window itself).
    proxy: Window,
    version: u32,
}

#[derive(Debug, PartialEq)]
enum Phase {
    Idle,
    Dragging,
    /// Button released while a position was unanswered; decide when the status arrives.
    DropPending,
    /// `XdndDrop` sent; waiting for `XdndFinished` (keep serving the selection meanwhile).
    Dropped,
}

struct State {
    phase: Phase,
    uri_list: Vec<u8>,
    target: Option<Target>,
    accepted: bool,
    waiting_status: bool,
    /// Latest pointer position not yet sent because a status was outstanding.
    pending: Option<(i16, i16)>,
    /// Bumped per drag, so a stale watchdog does nothing.
    drag_id: u64,
}

struct Inner {
    conn: RustConnection,
    atoms: Atoms,
    root: Window,
    source: Window,
    icon: Window,
    /// Server time at `clock_base`, so we can produce plausible timestamps without X events.
    server_time_base: u32,
    clock_base: Instant,
    /// Our own top-level windows: dropping onto ourselves is not a drag-out.
    ignore: Vec<Window>,
    state: Mutex<State>,
    feedback: Box<dyn Fn(Feedback) + Send + Sync>,
}

pub struct XdndSource {
    inner: Arc<Inner>,
}

pub type Error = Box<dyn std::error::Error + Send + Sync>;

impl XdndSource {
    /// `ignore`: X window ids of our own windows (e.g. the winit window).
    pub fn new(
        ignore: Vec<Window>,
        feedback: impl Fn(Feedback) + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        let (conn, screen_num) = RustConnection::connect(None)?;
        let atoms = Atoms::new(&conn)?.reply()?;
        let screen = &conn.setup().roots[screen_num];
        let root = screen.root;

        // The selection owner / message source: never mapped.
        let source = conn.generate_id()?;
        conn.create_window(
            0,
            source,
            root,
            -10,
            -10,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            source,
            atoms.XdndTypeList,
            AtomEnum::ATOM,
            &[atoms.TEXT_URI_LIST],
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            source,
            atoms.XdndActionList,
            AtomEnum::ATOM,
            &[atoms.XdndActionCopy],
        )?;

        // A small override-redirect window as drag feedback. vuna would put the thumbnail here
        // (ARGB visual + shaped/rounded); the spike just paints a colour.
        let icon = conn.generate_id()?;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            icon,
            root,
            0,
            0,
            ICON_SIZE,
            ICON_SIZE,
            1,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new()
                .override_redirect(1)
                .background_pixel(0x3b82f6)
                .border_pixel(screen.white_pixel),
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            icon,
            atoms._NET_WM_WINDOW_TYPE,
            AtomEnum::ATOM,
            &[atoms._NET_WM_WINDOW_TYPE_DND],
        )?;

        // Learn the current server time: a zero-length property append yields a PropertyNotify.
        conn.change_property8(
            PropMode::APPEND,
            source,
            atoms.VUNA_DRAG_TIMESTAMP,
            AtomEnum::STRING,
            &[],
        )?;
        conn.flush()?;
        let server_time_base = loop {
            if let Event::PropertyNotify(ev) = conn.wait_for_event()? {
                break ev.time;
            }
        };

        let inner = Arc::new(Inner {
            conn,
            atoms,
            root,
            source,
            icon,
            server_time_base,
            clock_base: Instant::now(),
            ignore,
            state: Mutex::new(State {
                phase: Phase::Idle,
                uri_list: Vec::new(),
                target: None,
                accepted: false,
                waiting_status: false,
                pending: None,
                drag_id: 0,
            }),
            feedback: Box::new(feedback),
        });
        let bg = inner.clone();
        std::thread::Builder::new()
            .name("xdnd-source".into())
            .spawn(move || bg.event_loop())?;
        Ok(Self { inner })
    }

    /// Current pointer position in root coordinates (on our own connection; works during
    /// winit's implicit grab).
    pub fn pointer(&self) -> Result<(i16, i16), Error> {
        let r = self.inner.conn.query_pointer(self.inner.root)?.reply()?;
        Ok((r.root_x, r.root_y))
    }

    /// Start dragging `paths`. Call once the pointer moved past the drag threshold while the
    /// button is held.
    pub fn start(&self, paths: &[PathBuf]) -> Result<(), Error> {
        let i = &*self.inner;
        {
            let mut s = i.state.lock().unwrap();
            s.phase = Phase::Dragging;
            s.drag_id += 1;
            s.uri_list = uri_list(paths);
            s.target = None;
            s.accepted = false;
            s.waiting_status = false;
            s.pending = None;
        }
        i.conn
            .set_selection_owner(i.source, i.atoms.XdndSelection, i.now())?;
        let (x, y) = self.pointer()?;
        i.conn.configure_window(
            i.icon,
            &ConfigureWindowAux::new()
                .x(i32::from(x + ICON_OFFSET))
                .y(i32::from(y + ICON_OFFSET))
                .stack_mode(StackMode::ABOVE),
        )?;
        i.conn.map_window(i.icon)?;
        i.conn.flush()?;
        self.motion(x, y)
    }

    /// Pointer moved to root position (x, y) during the drag.
    pub fn motion(&self, x: i16, y: i16) -> Result<(), Error> {
        let i = &*self.inner;
        i.conn.configure_window(
            i.icon,
            &ConfigureWindowAux::new()
                .x(i32::from(x + ICON_OFFSET))
                .y(i32::from(y + ICON_OFFSET))
                .stack_mode(StackMode::ABOVE),
        )?;
        // Round trips: do them before taking the lock.
        let found = i.find_target(x, y)?;
        let mut s = i.state.lock().unwrap();
        if s.phase != Phase::Dragging {
            return Ok(());
        }
        if found.map(|t| t.window) != s.target.map(|t| t.window) {
            if let Some(old) = s.target.take() {
                i.send(&old, i.atoms.XdndLeave, [i.source, 0, 0, 0, 0])?;
            }
            s.accepted = false;
            s.waiting_status = false;
            s.pending = None;
            if let Some(new) = found {
                let version = new.version.min(XDND_VERSION);
                // Only one type, so everything fits in the message (bit 0 = "more than 3").
                i.send(
                    &new,
                    i.atoms.XdndEnter,
                    [i.source, version << 24, i.atoms.TEXT_URI_LIST, 0, 0],
                )?;
                s.target = Some(new);
            }
            (i.feedback)(Feedback::Status {
                target: s.target.map(|t| t.window),
                accepted: false,
            });
        }
        if let Some(t) = s.target {
            if s.waiting_status {
                s.pending = Some((x, y));
            } else {
                i.send_position(&t, x, y)?;
                s.waiting_status = true;
            }
        }
        i.conn.flush()?;
        Ok(())
    }

    /// Button released.
    pub fn drop(&self) -> Result<(), Error> {
        let i = &*self.inner;
        let mut s = i.state.lock().unwrap();
        if s.phase != Phase::Dragging {
            return Ok(());
        }
        i.conn.unmap_window(i.icon)?;
        if s.waiting_status {
            s.phase = Phase::DropPending;
        } else {
            i.finish_drop(&mut s)?;
        }
        i.conn.flush()?;
        if s.phase != Phase::Idle {
            // A hung or crashed target must not leave us in the drag forever.
            let (inner, id) = (self.inner.clone(), s.drag_id);
            std::thread::spawn(move || inner.watchdog(id));
        }
        Ok(())
    }

    /// Escape pressed, or the window lost the pointer.
    pub fn cancel(&self) -> Result<(), Error> {
        let i = &*self.inner;
        let mut s = i.state.lock().unwrap();
        if s.phase == Phase::Idle {
            return Ok(());
        }
        i.conn.unmap_window(i.icon)?;
        if let Some(t) = s.target.take() {
            i.send(&t, i.atoms.XdndLeave, [i.source, 0, 0, 0, 0])?;
        }
        s.phase = Phase::Idle;
        i.conn.flush()?;
        (i.feedback)(Feedback::Finished { transferred: false });
        Ok(())
    }
}

impl Inner {
    /// Estimated X server time (ms since server start, wrapping).
    fn now(&self) -> u32 {
        self.server_time_base
            .wrapping_add(self.clock_base.elapsed().as_millis() as u32)
    }

    /// Walk down from the root to the deepest window under (x, y); the first one carrying
    /// `XdndAware` (on a reparenting WM that is the client window inside the frame) is the target.
    fn find_target(&self, x: i16, y: i16) -> Result<Option<Target>, ReplyOrIdError> {
        let mut win = self.root;
        loop {
            let child = self
                .conn
                .translate_coordinates(self.root, win, x, y)?
                .reply()?
                .child;
            if child == NONE || child == self.icon {
                return Ok(None);
            }
            win = child;
            if self.ignore.contains(&win) {
                return Ok(None);
            }
            let aware = self
                .conn
                .get_property(false, win, self.atoms.XdndAware, AtomEnum::ATOM, 0, 1)?
                .reply()?;
            let Some(version) = aware.value32().and_then(|mut v| v.next()) else {
                continue;
            };
            if version < 3 {
                return Ok(None);
            }
            let proxy = self
                .conn
                .get_property(false, win, self.atoms.XdndProxy, AtomEnum::WINDOW, 0, 1)?
                .reply()?
                .value32()
                .and_then(|mut v| v.next())
                .unwrap_or(win);
            return Ok(Some(Target {
                window: win,
                proxy,
                version,
            }));
        }
    }

    fn send(&self, t: &Target, kind: u32, data: [u32; 5]) -> Result<(), ReplyOrIdError> {
        let ev = ClientMessageEvent::new(32, t.window, kind, data);
        self.conn
            .send_event(false, t.proxy, EventMask::NO_EVENT, ev)?;
        Ok(())
    }

    fn send_position(&self, t: &Target, x: i16, y: i16) -> Result<(), ReplyOrIdError> {
        let pos = (u32::from(x as u16) << 16) | u32::from(y as u16);
        self.send(
            t,
            self.atoms.XdndPosition,
            [self.source, 0, pos, self.now(), self.atoms.XdndActionCopy],
        )
    }

    /// No answer to the last position within 2 s: give up (leave). No `XdndFinished` within
    /// 10 s of the drop: consider the drag over (the data may still have been taken).
    fn watchdog(&self, id: u64) {
        std::thread::sleep(Duration::from_secs(2));
        {
            let mut s = self.state.lock().unwrap();
            if s.drag_id == id && s.phase == Phase::DropPending {
                eprintln!("xdnd: no status after release; leaving");
                s.accepted = false;
                let _ = self.finish_drop(&mut s);
                let _ = self.conn.flush();
            }
        }
        std::thread::sleep(Duration::from_secs(8));
        let mut s = self.state.lock().unwrap();
        if s.drag_id == id && s.phase == Phase::Dropped {
            eprintln!("xdnd: no XdndFinished; giving up");
            s.phase = Phase::Idle;
            s.target = None;
            (self.feedback)(Feedback::Finished { transferred: false });
        }
    }

    /// Release happened and the last status is known: drop or leave.
    fn finish_drop(&self, s: &mut State) -> Result<(), ReplyOrIdError> {
        match s.target {
            Some(t) if s.accepted => {
                self.send(&t, self.atoms.XdndDrop, [self.source, 0, self.now(), 0, 0])?;
                s.phase = Phase::Dropped;
            }
            other => {
                if let Some(t) = other {
                    self.send(&t, self.atoms.XdndLeave, [self.source, 0, 0, 0, 0])?;
                }
                s.target = None;
                s.phase = Phase::Idle;
                (self.feedback)(Feedback::Finished { transferred: false });
            }
        }
        Ok(())
    }

    fn event_loop(&self) {
        loop {
            let event = match self.conn.wait_for_event() {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("xdnd: connection lost: {e}");
                    return;
                }
            };
            if let Err(e) = self.handle(event) {
                eprintln!("xdnd: {e}");
            }
        }
    }

    fn handle(&self, event: Event) -> Result<(), ReplyOrIdError> {
        match event {
            Event::SelectionRequest(req) if req.selection == self.atoms.XdndSelection => {
                self.serve(req)?;
            }
            Event::ClientMessage(ev) if ev.type_ == self.atoms.XdndStatus => {
                let d = ev.data.as_data32();
                let mut s = self.state.lock().unwrap();
                let Some(t) = s.target else { return Ok(()) };
                if d[0] != t.window {
                    return Ok(());
                }
                s.accepted = d[1] & 1 == 1;
                s.waiting_status = false;
                eprintln!(
                    "xdnd: status from {:#x}: accept={} action={}",
                    t.window,
                    s.accepted,
                    self.atom_name(d[4])
                );
                match s.phase {
                    Phase::Dragging => {
                        if let Some((x, y)) = s.pending.take() {
                            self.send_position(&t, x, y)?;
                            s.waiting_status = true;
                        }
                    }
                    Phase::DropPending => {
                        // Answer to the last position before the release: decide now. A
                        // position newer than it was never sent, so this status is current.
                        if let Some((x, y)) = s.pending.take() {
                            self.send_position(&t, x, y)?;
                            s.waiting_status = true;
                        } else {
                            self.finish_drop(&mut s)?;
                        }
                    }
                    _ => {}
                }
                (self.feedback)(Feedback::Status {
                    target: Some(t.window),
                    accepted: s.accepted,
                });
                self.conn.flush()?;
            }
            Event::ClientMessage(ev) if ev.type_ == self.atoms.XdndFinished => {
                let d = ev.data.as_data32();
                let mut s = self.state.lock().unwrap();
                if s.phase == Phase::Dropped && s.target.is_some_and(|t| t.window == d[0]) {
                    // v5: bit 0 of l[1] = target accepted the drop.
                    let transferred = d[1] & 1 == 1;
                    eprintln!(
                        "xdnd: finished by {:#x}: accepted={} action={}",
                        d[0],
                        transferred,
                        self.atom_name(d[2])
                    );
                    s.phase = Phase::Idle;
                    s.target = None;
                    (self.feedback)(Feedback::Finished { transferred });
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Answer a `ConvertSelection` on `XdndSelection`.
    fn serve(&self, req: SelectionRequestEvent) -> Result<(), ReplyOrIdError> {
        // Obsolete clients pass property None: use the target as property name (ICCCM).
        let property = if req.property == NONE {
            req.target
        } else {
            req.property
        };
        let uri_list = self.state.lock().unwrap().uri_list.clone();
        let ok = if req.target == self.atoms.TARGETS {
            self.conn.change_property32(
                PropMode::REPLACE,
                req.requestor,
                property,
                AtomEnum::ATOM,
                &[self.atoms.TARGETS, self.atoms.TEXT_URI_LIST],
            )?;
            true
        } else if req.target == self.atoms.TEXT_URI_LIST {
            self.conn.change_property8(
                PropMode::REPLACE,
                req.requestor,
                property,
                self.atoms.TEXT_URI_LIST,
                &uri_list,
            )?;
            true
        } else {
            false
        };
        eprintln!(
            "xdnd: selection request from {:#x} for {} -> {}",
            req.requestor,
            self.atom_name(req.target),
            if ok { "served" } else { "refused" }
        );
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: req.time,
            requestor: req.requestor,
            selection: req.selection,
            target: req.target,
            property: if ok { property } else { NONE },
        };
        self.conn
            .send_event(false, req.requestor, EventMask::NO_EVENT, notify)?;
        self.conn.flush()?;
        Ok(())
    }

    fn atom_name(&self, atom: u32) -> String {
        if atom == NONE {
            return "None".into();
        }
        self.conn
            .get_atom_name(atom)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| String::from_utf8_lossy(&r.name).into_owned())
            .unwrap_or_else(|| format!("#{atom}"))
    }
}

impl Drop for XdndSource {
    fn drop(&mut self) {
        let i = &*self.inner;
        let _ = i.conn.destroy_window(i.icon);
        let _ = i.conn.destroy_window(i.source);
        let _ = i.conn.flush();
    }
}

/// `text/uri-list` body: one `file://` URI per line, CRLF-terminated (RFC 2483).
fn uri_list(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = Vec::new();
    for p in paths {
        out.extend_from_slice(file_uri(p).as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out
}

fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut s = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_uri() {
        assert_eq!(
            file_uri(Path::new("/tmp/a b/動画.mp4")),
            "file:///tmp/a%20b/%E5%8B%95%E7%94%BB.mp4"
        );
    }
}
