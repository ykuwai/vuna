//! X11 drag source: XDND version 5, built from the spike in `spikes/drag-out`.
//!
//! winit owns its X connection and event loop, and silently drops any ClientMessage or
//! SelectionRequest it does not know. So the drag runs on a *second* X connection of our own:
//! an unmapped InputOnly window owns `XdndSelection` and is named as the source in every XDND
//! message, which makes targets send `XdndStatus`/`XdndFinished` and selection requests to *our*
//! connection. A background thread serves those.
//!
//! We never grab the pointer. The button press that started the card's drag gave winit's window
//! an implicit grab, so winit keeps delivering `CursorMoved` (also outside the window) and the
//! final `MouseInput::Released`, which `window_event` forwards. That grab ends by itself with
//! the button, on every path. Escape is grabbed on the root window for the length of the drag,
//! so it cancels wherever the keyboard focus is, and the grab is released on every path out of
//! the drag. Should the release never reach us, a watchdog thread polls the button state on our
//! own connection and ends the drag.
//!
//! Spec: <https://www.freedesktop.org/wiki/Specifications/XDND/>

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use slint::winit_030::winit;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::keyboard::{Key, NamedKey};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::CursorIcon;
use x11rb::NONE;
use x11rb::connection::Connection;
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, CreateGCAux,
    CreateWindowAux, EventMask, GrabMode, ImageFormat, ImageOrder, KeyButMask, ModMask, PropMode,
    SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, StackMode, Window,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::{CursorSink, Outcome};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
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
        TEXT_URI_LIST: b"text/uri-list",
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DND,
        VUNA_DRAG_TIMESTAMP,
    }
}

type Error = Box<dyn std::error::Error + Send + Sync>;

/// Our XDND protocol version.
const XDND_VERSION: u32 = 5;
/// The drag image follows the pointer this far below-right of the hotspot, so it is never the
/// window under the pointer when we look for the drop target.
const ICON_OFFSET: i16 = 14;
/// Widest drag image, and the size of the plain box shown when there is no thumbnail.
const ICON_WIDTH: u32 = 128;
const ICON_PLAIN: u16 = 48;
/// The watchdog looks at the button and Escape this often.
const POLL: Duration = Duration::from_millis(25);
/// No answer to the last position this long after the release: leave.
const STATUS_TIMEOUT: Duration = Duration::from_secs(2);
/// No `XdndFinished` this long after the drop: consider the drag over.
const FINISH_TIMEOUT: Duration = Duration::from_secs(10);

/// What the background thread reports.
#[derive(Debug, Clone, Copy)]
enum Feedback {
    /// Current target (if any) and whether it accepts the drop.
    Status { accepted: bool },
    /// The drag is over, whichever way.
    Finished,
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
    root_depth: u8,
    /// The server's image byte order, and whether the root depth is stored as 32 bit pixels
    /// (always in practice; otherwise the drag image is a plain box).
    lsb_first: bool,
    can_image: bool,
    source: Window,
    icon: Window,
    esc_keycode: Option<u8>,
    /// Server time at `clock_base`, so we can produce plausible timestamps without X events.
    server_time_base: u32,
    clock_base: Instant,
    /// The window the drag started from: dropping back onto it is not a drag-out. Set per
    /// drag, as vuna may have several windows (D-062).
    ignore: Mutex<Window>,
    state: Mutex<State>,
    /// Where the drop target's answer goes: the pointer of the window the drag started from.
    cursor: Mutex<CursorSink>,
}

static SOURCE: OnceLock<Arc<Inner>> = OnceLock::new();
/// The last drag is still ours to feed with window events.
static DRAGGING: AtomicBool = AtomicBool::new(false);

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn start(
    window: &winit::window::Window,
    paths: &[PathBuf],
    thumbnail: Option<&Path>,
    cursor: &CursorSink,
) -> Result<Outcome, Error> {
    let own = match window.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Xlib(h)) => u32::try_from(h.window)?,
        Ok(RawWindowHandle::Xcb(h)) => h.window.get(),
        // Wayland (and anything else): not supported yet, the card stays in the app.
        _ => return Ok(Outcome::Unsupported),
    };
    let inner = match SOURCE.get() {
        Some(i) => i.clone(),
        None => {
            let made = Inner::new(own, cursor.clone())?;
            SOURCE.get_or_init(|| made).clone()
        }
    };
    *inner.ignore.lock().unwrap_or_else(PoisonError::into_inner) = own;
    *inner.cursor.lock().unwrap_or_else(PoisonError::into_inner) = cursor.clone();
    if let Err(e) = inner.begin(paths, thumbnail) {
        inner.abort();
        return Err(e);
    }
    DRAGGING.store(true, Ordering::Release);
    let id = lock(&inner.state).drag_id;
    let bg = inner.clone();
    std::thread::Builder::new()
        .name("xdnd-poll".into())
        .spawn(move || bg.poll(id))?;
    Ok(Outcome::Running)
}

pub fn running() -> bool {
    DRAGGING.load(Ordering::Acquire)
}

/// Forwards the events that drive the drag: motion, the release and Escape.
pub fn window_event(event: &WindowEvent) {
    let Some(inner) = SOURCE.get() else { return };
    let result = match event {
        WindowEvent::CursorMoved { .. } => inner.pointer().and_then(|p| inner.motion(p.x, p.y)),
        WindowEvent::MouseInput {
            state: ElementState::Released,
            button: MouseButton::Left,
            ..
        } => inner.release(),
        WindowEvent::KeyboardInput { event, .. }
            if event.state == ElementState::Pressed
                && event.logical_key == Key::Named(NamedKey::Escape) =>
        {
            inner.cancel()
        }
        WindowEvent::CloseRequested | WindowEvent::Destroyed => inner.cancel(),
        _ => Ok(()),
    };
    if let Err(e) = result {
        tracing::warn!("drag out: {e}");
        inner.abort();
    }
}

struct Pointer {
    x: i16,
    y: i16,
    left_down: bool,
}

/// A decoded thumbnail, scaled to drag image size, as 32 bit pixels in the server's order.
struct Icon {
    width: u16,
    height: u16,
    data: Vec<u8>,
}

impl Inner {
    fn new(ignore: Window, cursor: CursorSink) -> Result<Arc<Self>, Error> {
        let (conn, screen_num) = RustConnection::connect(None)?;
        let atoms = Atoms::new(&conn)?.reply()?;
        let setup = conn.setup();
        let screen = &setup.roots[screen_num];
        let root = screen.root;
        let root_depth = screen.root_depth;
        let can_image = setup
            .pixmap_formats
            .iter()
            .any(|f| f.depth == root_depth && f.bits_per_pixel == 32);
        let lsb_first = setup.image_byte_order == ImageOrder::LSB_FIRST;
        let (min_key, max_key) = (setup.min_keycode, setup.max_keycode);
        let white = screen.white_pixel;

        // The selection owner and message source: never mapped.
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

        // The drag image: a small override-redirect window that follows the pointer. Its
        // background pixmap is the thumbnail, set per drag.
        let icon = conn.generate_id()?;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            icon,
            root,
            0,
            0,
            ICON_PLAIN,
            ICON_PLAIN,
            1,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new()
                .override_redirect(1)
                .background_pixel(0x3a3a3a)
                .border_pixel(white),
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            icon,
            atoms._NET_WM_WINDOW_TYPE,
            AtomEnum::ATOM,
            &[atoms._NET_WM_WINDOW_TYPE_DND],
        )?;

        // Which key is Escape, to see it in the global key state.
        let esc_keycode = conn
            .get_keyboard_mapping(min_key, max_key - min_key + 1)?
            .reply()
            .ok()
            .and_then(|m| {
                let per = usize::from(m.keysyms_per_keycode).max(1);
                m.keysyms
                    .chunks(per)
                    .position(|syms| syms.contains(&0xff1b))
                    .and_then(|i| u8::try_from(usize::from(min_key) + i).ok())
            });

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

        let inner = Arc::new(Self {
            conn,
            atoms,
            root,
            root_depth,
            lsb_first,
            can_image,
            source,
            icon,
            esc_keycode,
            server_time_base,
            clock_base: Instant::now(),
            ignore: Mutex::new(ignore),
            state: Mutex::new(State {
                phase: Phase::Idle,
                uri_list: Vec::new(),
                target: None,
                accepted: false,
                waiting_status: false,
                pending: None,
                drag_id: 0,
            }),
            cursor: Mutex::new(cursor),
        });
        let bg = inner.clone();
        std::thread::Builder::new()
            .name("xdnd-source".into())
            .spawn(move || bg.event_loop())?;
        Ok(inner)
    }

    fn feedback(&self, f: Feedback) {
        let cursor = self
            .cursor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match f {
            Feedback::Status { accepted } => cursor(if accepted {
                CursorIcon::Copy
            } else {
                CursorIcon::NoDrop
            }),
            Feedback::Finished => {
                DRAGGING.store(false, Ordering::Release);
                cursor(CursorIcon::Default);
            }
        }
    }

    /// Estimated X server time (ms since server start, wrapping).
    fn now(&self) -> u32 {
        self.server_time_base
            .wrapping_add(self.clock_base.elapsed().as_millis() as u32)
    }

    /// The pointer in root coordinates, on our own connection: it works during winit's
    /// implicit grab.
    fn pointer(&self) -> Result<Pointer, Error> {
        let r = self.conn.query_pointer(self.root)?.reply()?;
        Ok(Pointer {
            x: r.root_x,
            y: r.root_y,
            left_down: r.mask.contains(KeyButMask::BUTTON1),
        })
    }

    fn escape_down(&self) -> bool {
        let Some(code) = self.esc_keycode else {
            return false;
        };
        self.conn
            .query_keymap()
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.keys[usize::from(code / 8)] & (1 << (code % 8)) != 0)
    }

    fn begin(&self, paths: &[PathBuf], thumbnail: Option<&Path>) -> Result<(), Error> {
        let icon = thumbnail.and_then(|p| self.load_icon(p));
        {
            let mut s = lock(&self.state);
            s.phase = Phase::Dragging;
            s.drag_id += 1;
            s.uri_list = uri_list(paths);
            s.target = None;
            s.accepted = false;
            s.waiting_status = false;
            s.pending = None;
        }
        self.conn
            .set_selection_owner(self.source, self.atoms.XdndSelection, self.now())?;
        self.grab_escape()?;
        if let Some(icon) = &icon {
            self.set_icon(icon)?;
        } else {
            self.conn.configure_window(
                self.icon,
                &ConfigureWindowAux::new()
                    .width(u32::from(ICON_PLAIN))
                    .height(u32::from(ICON_PLAIN)),
            )?;
            self.conn.change_window_attributes(
                self.icon,
                &x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
                    .background_pixmap(NONE)
                    .background_pixel(0x3a3a3a),
            )?;
        }
        let p = self.pointer()?;
        self.place_icon(p.x, p.y)?;
        self.conn.map_window(self.icon)?;
        self.conn.flush()?;
        self.motion(p.x, p.y)
    }

    /// Escape cancels wherever the keyboard focus is.
    fn grab_escape(&self) -> Result<(), Error> {
        if let Some(code) = self.esc_keycode {
            self.conn.grab_key(
                true,
                self.root,
                ModMask::ANY,
                code,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            )?;
            self.conn.flush()?;
        }
        Ok(())
    }

    /// Every way out of the drag ends up here.
    fn ungrab_escape(&self) {
        if let Some(code) = self.esc_keycode {
            let _ = self.conn.ungrab_key(code, self.root, ModMask::ANY);
            let _ = self.conn.flush();
        }
    }

    fn place_icon(&self, x: i16, y: i16) -> Result<(), Error> {
        self.conn.configure_window(
            self.icon,
            &ConfigureWindowAux::new()
                .x(i32::from(x) + i32::from(ICON_OFFSET))
                .y(i32::from(y) + i32::from(ICON_OFFSET))
                .stack_mode(StackMode::ABOVE),
        )?;
        Ok(())
    }

    /// Decodes a PNG thumbnail and scales it down to drag image size.
    fn load_icon(&self, path: &Path) -> Option<Icon> {
        if !self.can_image {
            return None;
        }
        let file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
        let mut decoder = png::Decoder::new(file);
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().ok()?;
        let mut buf = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut buf).ok()?;
        let channels = match info.color_type {
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            png::ColorType::Grayscale => 1,
            png::ColorType::GrayscaleAlpha => 2,
            png::ColorType::Indexed => return None,
        };
        let (sw, sh) = (info.width as usize, info.height as usize);
        if sw == 0 || sh == 0 {
            return None;
        }
        let dw = (ICON_WIDTH as usize).min(sw);
        let dh = (sh * dw / sw).clamp(1, 96);
        let mut data = vec![0u8; dw * dh * 4];
        for dy in 0..dh {
            let (y0, y1) = (dy * sh / dh, ((dy + 1) * sh / dh).max(dy * sh / dh + 1));
            for dx in 0..dw {
                let (x0, x1) = (dx * sw / dw, ((dx + 1) * sw / dw).max(dx * sw / dw + 1));
                let mut sum = [0u32; 3];
                let mut n = 0u32;
                for y in y0..y1.min(sh) {
                    for x in x0..x1.min(sw) {
                        let px = &buf[(y * sw + x) * channels..][..channels];
                        let rgb = if channels < 3 {
                            [px[0]; 3]
                        } else {
                            [px[0], px[1], px[2]]
                        };
                        for (s, v) in sum.iter_mut().zip(rgb) {
                            *s += u32::from(v);
                        }
                        n += 1;
                    }
                }
                let n = n.max(1);
                let (r, g, b) = ((sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8);
                let out = &mut data[(dy * dw + dx) * 4..][..4];
                if self.lsb_first {
                    out.copy_from_slice(&[b, g, r, 0]);
                } else {
                    out.copy_from_slice(&[0, r, g, b]);
                }
            }
        }
        Some(Icon {
            width: u16::try_from(dw).ok()?,
            height: u16::try_from(dh).ok()?,
            data,
        })
    }

    fn set_icon(&self, icon: &Icon) -> Result<(), Error> {
        let pixmap = self.conn.generate_id()?;
        let gc = self.conn.generate_id()?;
        self.conn
            .create_pixmap(self.root_depth, pixmap, self.root, icon.width, icon.height)?;
        self.conn.create_gc(gc, pixmap, &CreateGCAux::new())?;
        self.conn.put_image(
            ImageFormat::Z_PIXMAP,
            pixmap,
            gc,
            icon.width,
            icon.height,
            0,
            0,
            0,
            self.root_depth,
            &icon.data,
        )?;
        self.conn.configure_window(
            self.icon,
            &ConfigureWindowAux::new()
                .width(u32::from(icon.width))
                .height(u32::from(icon.height)),
        )?;
        self.conn.change_window_attributes(
            self.icon,
            &x11rb::protocol::xproto::ChangeWindowAttributesAux::new().background_pixmap(pixmap),
        )?;
        // The window keeps its own reference to the pixmap.
        self.conn.free_pixmap(pixmap)?;
        self.conn.free_gc(gc)?;
        Ok(())
    }

    /// Pointer moved to root position (x, y) during the drag.
    fn motion(&self, x: i16, y: i16) -> Result<(), Error> {
        if lock(&self.state).phase != Phase::Dragging {
            return Ok(());
        }
        self.place_icon(x, y)?;
        // Round trips: do them before taking the lock.
        let found = self.find_target(x, y)?;
        let mut s = lock(&self.state);
        if s.phase != Phase::Dragging {
            return Ok(());
        }
        if found.map(|t| t.window) != s.target.map(|t| t.window) {
            if let Some(old) = s.target.take() {
                self.send(&old, self.atoms.XdndLeave, [self.source, 0, 0, 0, 0])?;
            }
            s.accepted = false;
            s.waiting_status = false;
            s.pending = None;
            if let Some(new) = found {
                let version = new.version.min(XDND_VERSION);
                // Only one type, so everything fits in the message (bit 0 = "more than 3").
                self.send(
                    &new,
                    self.atoms.XdndEnter,
                    [self.source, version << 24, self.atoms.TEXT_URI_LIST, 0, 0],
                )?;
                s.target = Some(new);
            }
            self.feedback(Feedback::Status { accepted: false });
        }
        if let Some(t) = s.target {
            if s.waiting_status {
                s.pending = Some((x, y));
            } else {
                self.send_position(&t, x, y)?;
                s.waiting_status = true;
            }
        }
        self.conn.flush()?;
        Ok(())
    }

    /// Button released: drop on the target if it accepts, else leave.
    fn release(&self) -> Result<(), Error> {
        let mut s = lock(&self.state);
        if s.phase != Phase::Dragging {
            return Ok(());
        }
        DRAGGING.store(false, Ordering::Release);
        self.ungrab_escape();
        self.conn.unmap_window(self.icon)?;
        if s.waiting_status {
            s.phase = Phase::DropPending;
        } else {
            self.finish_drop(&mut s)?;
        }
        self.conn.flush()?;
        if s.phase != Phase::Idle {
            // A hung or crashed target must not leave us in the drag forever.
            let (inner, id) = (SOURCE.get().cloned(), s.drag_id);
            if let Some(inner) = inner {
                std::thread::spawn(move || inner.watchdog(id));
            }
        }
        Ok(())
    }

    /// Escape pressed, or the window is going away: leave the target, nothing is dropped.
    fn cancel(&self) -> Result<(), Error> {
        let mut s = lock(&self.state);
        if s.phase == Phase::Idle {
            return Ok(());
        }
        DRAGGING.store(false, Ordering::Release);
        self.ungrab_escape();
        self.conn.unmap_window(self.icon)?;
        if let Some(t) = s.target.take() {
            self.send(&t, self.atoms.XdndLeave, [self.source, 0, 0, 0, 0])?;
        }
        s.phase = Phase::Idle;
        self.conn.flush()?;
        self.feedback(Feedback::Finished);
        Ok(())
    }

    /// Something went wrong: end the drag whatever state it is in, ignoring further errors.
    fn abort(&self) {
        let mut s = lock(&self.state);
        s.phase = Phase::Idle;
        s.target = None;
        self.ungrab_escape();
        let _ = self.conn.unmap_window(self.icon);
        let _ = self.conn.flush();
        drop(s);
        self.feedback(Feedback::Finished);
    }

    /// While the button is down: the safety net. The release normally arrives through winit;
    /// if it never does, or Escape is pressed while the window doesn't have the keyboard, the
    /// state of the button and the key on our own connection end the drag.
    fn poll(&self, id: u64) {
        loop {
            std::thread::sleep(POLL);
            {
                let s = lock(&self.state);
                if s.drag_id != id || s.phase != Phase::Dragging {
                    return;
                }
            }
            if self.escape_down() {
                if let Err(e) = self.cancel() {
                    tracing::warn!("drag out: {e}");
                    self.abort();
                }
                return;
            }
            match self.pointer() {
                Ok(p) if !p.left_down => {
                    // Give winit's own release a moment to arrive first.
                    std::thread::sleep(POLL);
                    if let Err(e) = self.release() {
                        tracing::warn!("drag out: {e}");
                        self.abort();
                    }
                    return;
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!("drag out: {e}");
                    self.abort();
                    return;
                }
            }
        }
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
            if *self.ignore.lock().unwrap_or_else(PoisonError::into_inner) == win {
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

    /// After the release: no answer to the last position within 2 s means leave; no
    /// `XdndFinished` within 10 s of the drop means the drag is over (the data may still have
    /// been taken).
    fn watchdog(&self, id: u64) {
        std::thread::sleep(STATUS_TIMEOUT);
        {
            let mut s = lock(&self.state);
            if s.drag_id == id && s.phase == Phase::DropPending {
                tracing::warn!("drag out: no status after the release; leaving");
                s.accepted = false;
                let _ = self.finish_drop(&mut s);
                let _ = self.conn.flush();
            }
        }
        std::thread::sleep(FINISH_TIMEOUT - STATUS_TIMEOUT);
        let mut s = lock(&self.state);
        if s.drag_id == id && s.phase == Phase::Dropped {
            tracing::warn!("drag out: no XdndFinished; giving up");
            s.phase = Phase::Idle;
            s.target = None;
            drop(s);
            self.feedback(Feedback::Finished);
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
                self.feedback(Feedback::Finished);
            }
        }
        Ok(())
    }

    fn event_loop(&self) {
        loop {
            let event = match self.conn.wait_for_event() {
                Ok(e) => e,
                Err(e) => {
                    tracing::warn!("drag out: connection lost: {e}");
                    // Never leave the app waiting for a drag that can't finish.
                    lock(&self.state).phase = Phase::Idle;
                    self.feedback(Feedback::Finished);
                    return;
                }
            };
            if let Err(e) = self.handle(event) {
                tracing::warn!("drag out: {e}");
            }
        }
    }

    fn handle(&self, event: Event) -> Result<(), ReplyOrIdError> {
        match event {
            Event::SelectionRequest(req) if req.selection == self.atoms.XdndSelection => {
                self.serve(req)?;
            }
            Event::KeyPress(ev) if Some(ev.detail) == self.esc_keycode => {
                if self.cancel().is_err() {
                    self.abort();
                }
            }
            Event::ClientMessage(ev) if ev.type_ == self.atoms.XdndStatus => {
                let d = ev.data.as_data32();
                let mut s = lock(&self.state);
                let Some(t) = s.target else { return Ok(()) };
                if d[0] != t.window {
                    return Ok(());
                }
                s.accepted = d[1] & 1 == 1;
                s.waiting_status = false;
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
                if s.phase == Phase::Dragging {
                    self.feedback(Feedback::Status {
                        accepted: s.accepted,
                    });
                }
                self.conn.flush()?;
            }
            Event::ClientMessage(ev) if ev.type_ == self.atoms.XdndFinished => {
                let d = ev.data.as_data32();
                let mut s = lock(&self.state);
                if s.phase == Phase::Dropped && s.target.is_some_and(|t| t.window == d[0]) {
                    tracing::debug!("drag out: finished, accepted={}", d[1] & 1 == 1);
                    s.phase = Phase::Idle;
                    s.target = None;
                    drop(s);
                    self.feedback(Feedback::Finished);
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
        let uri_list = lock(&self.state).uri_list.clone();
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

    #[test]
    fn uri_list_is_crlf_terminated() {
        let list = uri_list(&[PathBuf::from("/a"), PathBuf::from("/b c")]);
        assert_eq!(list, b"file:///a\r\nfile:///b%20c\r\n");
    }
}
