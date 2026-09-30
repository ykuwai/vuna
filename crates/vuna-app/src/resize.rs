//! Window resizing: frame pacing while the size changes, the X11 window manager sync, and an
//! opt-in timing trace (`VUNA_RESIZE_TRACE=1`, see [`trace`]).
//!
//! Pacing: every new size is drawn right away, in the same turn of the event loop, instead of
//! waiting for the next tick of Slint's 60 Hz redraw timer; and on X11, while a resize is going
//! on, a redraw that would only repeat the frame just drawn at the same size is postponed (the
//! next size usually draws first). Each size then costs one frame instead of two, and with
//! the X11 sync protocol ([`crate::x11_sync`]) the window manager waits for exactly that frame.
//!
//! Trace: when a size arrives, when a frame starts, how long mpv and the UI took to draw, when
//! the frame was handed to the window system (after the buffer swap), and the sync protocol's
//! requests and answers, with a summary after each resize burst.

mod trace;

pub use trace::{FLUSH_AFTER, flush, frame_begin, presented, ui_done, video_done};
// Until window.rs calls it by this name, only the alias below is used.
#[allow(unused_imports)]
pub use trace::trace_enabled;
/// The old name of [`trace_enabled`], for callers not switched yet.
pub use trace::trace_enabled as tracing;

use crate::{AppWindow, WindowResize};
use slint::ComponentHandle;
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use trace::Answer;

#[cfg(not(any(
    target_os = "windows",
    target_vendor = "apple",
    target_os = "android",
    target_arch = "wasm32"
)))]
use crate::x11_sync::WindowSync;

/// Other systems have no such protocol (Windows and macOS resize in step with the app's own
/// drawing; Wayland compositors use the app's frame callbacks and buffer sizes).
#[cfg(any(
    target_os = "windows",
    target_vendor = "apple",
    target_os = "android",
    target_arch = "wasm32"
))]
struct WindowSync;

#[cfg(any(
    target_os = "windows",
    target_vendor = "apple",
    target_os = "android",
    target_arch = "wasm32"
))]
impl WindowSync {
    fn attach(_: &winit::window::Window) -> Option<Self> {
        None
    }
    fn take_request(&self) -> Option<(u64, Instant)> {
        None
    }
    fn answer(&self, _: u64) {}
}

/// While resizing, a redraw this soon after the end of a frame of the same size is dropped.
/// Counted from the end, so that the window manager's next size (which it sends a few ms after
/// the sync answer) finds the renderer idle instead of busy repeating the last size, e.g. for a
/// new video frame; the video frame is drawn with the next size anyway.
const MIN_REPEAT: Duration = Duration::from_millis(16);
/// A sync request is answered at the latest this long after it arrived, drawn or not (e.g. the
/// frame was skipped): a window manager that waits too long gives up on the protocol.
const SYNC_FALLBACK: Duration = Duration::from_millis(100);

/// Frame pacing and window manager sync for one window. All on the UI thread.
pub struct Pacer {
    ui: slint::Weak<AppWindow>,
    sync: RefCell<Option<WindowSync>>,
    attached: Cell<bool>,
    /// A sync request not yet tied to a size change: (value, when it arrived).
    requested: Cell<Option<(u64, Instant)>>,
    /// A sync request whose size change arrived: (value, when it arrived, a frame has begun
    /// since). Answered once that frame has been swapped.
    armed: Cell<Option<(u64, Instant, bool)>>,
    answer_queued: Cell<bool>,
    fallback: slint::Timer,
    /// Redraws after a dropped repeat, if no frame came in the meantime.
    catch_up: slint::Timer,
    catching_up: Cell<bool>,
    /// End and size of the last frame (its start while it is being drawn).
    last_frame: Cell<Option<(Instant, (u32, u32))>>,
}

impl Pacer {
    pub fn new(ui: slint::Weak<AppWindow>) -> Rc<Self> {
        Rc::new(Pacer {
            ui,
            sync: RefCell::default(),
            attached: Cell::new(false),
            requested: Cell::new(None),
            armed: Cell::new(None),
            answer_queued: Cell::new(false),
            fallback: slint::Timer::default(),
            catch_up: slint::Timer::default(),
            catching_up: Cell::new(false),
            last_frame: Cell::new(None),
        })
    }

    /// Call first thing for every winit event of the window; its result says whether Slint may
    /// handle the event.
    pub fn on_window_event(
        self: &Rc<Self>,
        window: &slint::Window,
        event: &winit::event::WindowEvent,
    ) -> EventResult {
        use winit::event::WindowEvent as E;
        if !self.attached.replace(true) {
            // `VUNA_RESIZE_SYNC=0` leaves the protocol off (for comparing, or a misbehaving WM).
            if std::env::var_os("VUNA_RESIZE_SYNC").is_none_or(|v| v != "0") {
                window.with_winit_window(|w: &winit::window::Window| {
                    *self.sync.borrow_mut() = WindowSync::attach(w);
                });
            }
            trace::sync_state(self.sync.borrow().is_some());
        }
        self.collect_request();
        match event {
            E::Resized(size) => {
                trace::on_size(size.width, size.height);
                if let Some((value, at)) = self.requested.take() {
                    self.armed.set(Some((value, at, false)));
                }
                // Draw the new size in this turn of the event loop, not on the next tick of
                // Slint's redraw timer (up to a frame later).
                window.with_winit_window(|w: &winit::window::Window| w.request_redraw());
            }
            E::RedrawRequested => {
                trace::on_redraw_requested();
                // The catch-up redraw below always draws.
                if self.catching_up.take() {
                    return EventResult::Propagate;
                }
                if let Some(wait) = self.repeat_wait(window) {
                    trace::dropped_repeat();
                    // Whatever changed still gets drawn: ask again once the wait is over,
                    // unless a frame comes first (the next size).
                    if !self.catch_up.running() {
                        let frame = self.last_frame.get().map(|(at, _)| at);
                        let pacer = Rc::downgrade(self);
                        self.catch_up
                            .start(slint::TimerMode::SingleShot, wait, move || {
                                let Some(p) = pacer.upgrade() else { return };
                                if p.last_frame.get().map(|(at, _)| at) != frame {
                                    return;
                                }
                                if let Some(ui) = p.ui.upgrade() {
                                    p.catching_up.set(true);
                                    ui.window().with_winit_window(|w: &winit::window::Window| {
                                        w.request_redraw()
                                    });
                                }
                            });
                    }
                    return EventResult::PreventDefault;
                }
            }
            _ => {}
        }
        EventResult::Propagate
    }

    /// Whether a redraw now would only draw the frame just drawn again, mid-resize.
    /// If so, how long until it may draw.
    ///
    /// Only with the X11 sync protocol: there, X's Expose events and Slint's 60 Hz redraw timer
    /// both ask for frames, and a repeat frame delays the WM's next size. Wayland paces redraws
    /// with frame callbacks, and Windows and macOS drive live resizing themselves.
    fn repeat_wait(&self, window: &slint::Window) -> Option<Duration> {
        if self.sync.borrow().is_none() {
            return None;
        }
        let ui = self.ui.upgrade()?;
        if !ui.global::<WindowResize>().get_active() {
            return None;
        }
        // A size change waiting for its frame always draws.
        if self.armed.get().is_some_and(|(_, _, drawn)| !drawn) {
            return None;
        }
        let size = window.size();
        let (at, drawn) = self.last_frame.get()?;
        let since = at.elapsed();
        (drawn == (size.width, size.height) && since < MIN_REPEAT).then(|| MIN_REPEAT - since)
    }

    /// Moves a request noted by the Xlib hook over to us.
    fn collect_request(self: &Rc<Self>) {
        let Some((value, read)) = self
            .sync
            .borrow()
            .as_ref()
            .and_then(WindowSync::take_request)
        else {
            return;
        };
        trace::sync_request(value, read);
        // One request is outstanding at a time; an older one still here was never drawn.
        if let Some((old, _, _)) = self.armed.take() {
            self.answer(old, Answer::Superseded);
        }
        self.requested.set(Some((value, read)));
        let pacer = Rc::downgrade(self);
        self.fallback
            .start(slint::TimerMode::SingleShot, SYNC_FALLBACK, move || {
                if let Some(p) = pacer.upgrade() {
                    p.answer_now();
                }
            });
    }

    /// The renderer starts a frame of `size` (physical pixels).
    pub fn frame_begin(&self, size: (u32, u32)) {
        self.last_frame.set(Some((Instant::now(), size)));
        if let Some((value, at, false)) = self.armed.get() {
            self.armed.set(Some((value, at, true)));
        }
    }

    /// The renderer finished a frame; it is swapped right after this returns.
    pub fn frame_end(self: &Rc<Self>) {
        if let Some((_, size)) = self.last_frame.get() {
            self.last_frame.set(Some((Instant::now(), size)));
        }
        if !self.armed.get().is_some_and(|(_, _, drawn)| drawn) || self.answer_queued.replace(true)
        {
            return;
        }
        // Next turn of the event loop: after the buffer swap.
        let pacer = Rc::downgrade(self);
        slint::Timer::single_shot(Duration::ZERO, move || {
            if let Some(p) = pacer.upgrade() {
                p.answer_queued.set(false);
                if let Some((value, at, true)) = p.armed.get() {
                    p.armed.set(None);
                    p.fallback.stop();
                    p.answer(value, Answer::Drawn(at.elapsed()));
                }
            }
        });
    }

    /// Answers whatever is outstanding (fallback).
    fn answer_now(&self) {
        let armed = self.armed.take().map(|(v, _, _)| v);
        let requested = self.requested.take().map(|(v, _)| v);
        if let Some(value) = armed.max(requested) {
            self.answer(value, Answer::WithoutFrame);
        }
    }

    fn answer(&self, value: u64, why: Answer) {
        if let Some(sync) = self.sync.borrow().as_ref() {
            sync.answer(value);
            trace::sync_answered(value, &why);
        }
    }
}
