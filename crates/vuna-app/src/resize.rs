//! Window resizing: frame pacing while the size changes, the X11 window manager sync, and an
//! opt-in timing trace (`VUNA_RESIZE_TRACE=1`).
//!
//! Pacing: every new size is drawn right away, in the same turn of the event loop, instead of
//! waiting for the next tick of Slint's 60 Hz redraw timer; and on X11, while a resize is going
//! on, a redraw that would only repeat the frame just drawn at the same size is postponed (the
//! next size usually draws first). Each size then costs one frame instead of two, and with
//! the X11 sync protocol ([`crate::x11_sync`]) the window manager waits for exactly that frame.
//!
//! Trace: every line goes to stderr with the time since the first size of the current resize
//! burst: when a size arrives, when a frame starts, how long mpv and the UI took to draw, when the
//! frame was handed to the window system (after the buffer swap), and the sync protocol's
//! requests and answers. A summary follows each burst. When off, each hook is one load of a flag.

use crate::{AppWindow, WindowResize};
use slint::ComponentHandle;
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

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
            let on = self.sync.borrow().is_some();
            note(|| {
                format!(
                    "window manager resize sync: {}",
                    if on { "on" } else { "off" }
                )
            });
        }
        self.collect_request();
        match event {
            E::Resized(size) => {
                on_size(size.width, size.height);
                if let Some((value, at)) = self.requested.take() {
                    self.armed.set(Some((value, at, false)));
                }
                // Draw the new size in this turn of the event loop, not on the next tick of
                // Slint's redraw timer (up to a frame later).
                window.with_winit_window(|w: &winit::window::Window| w.request_redraw());
            }
            E::RedrawRequested => {
                on_redraw_requested();
                // The catch-up redraw below always draws.
                if self.catching_up.take() {
                    return EventResult::Propagate;
                }
                if let Some(wait) = self.repeat_wait(window) {
                    note(|| "dropped a repeat redraw".into());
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
        let now = read;
        note(|| {
            format!(
                "sync request {value} (read by Xlib {:.1} ms ago)",
                ms(read.elapsed())
            )
        });
        // One request is outstanding at a time; an older one still here was never drawn.
        if let Some((old, _, _)) = self.armed.take() {
            self.answer(old, "superseded");
        }
        self.requested.set(Some((value, now)));
        let pacer = Rc::downgrade(self);
        self.fallback
            .start(slint::TimerMode::SingleShot, SYNC_FALLBACK, move || {
                if let Some(p) = pacer.upgrade() {
                    p.answer_now("without a frame");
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
                    p.answer(
                        value,
                        &format!("{:.1} ms after the request", ms(at.elapsed())),
                    );
                }
            }
        });
    }

    /// Answers whatever is outstanding (fallback).
    fn answer_now(&self, why: &str) {
        let armed = self.armed.take().map(|(v, _, _)| v);
        let requested = self.requested.take().map(|(v, _)| v);
        if let Some(value) = armed.max(requested) {
            self.answer(value, why);
        }
    }

    fn answer(&self, value: u64, why: &str) {
        if let Some(sync) = self.sync.borrow().as_ref() {
            sync.answer(value);
            sync_answered(value, why);
        }
    }
}

// ---- Trace ----

/// Whether `VUNA_RESIZE_TRACE` is set (read once).
pub fn tracing() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VUNA_RESIZE_TRACE").is_some_and(|v| v != "0"))
}

/// A burst ends this long after its last size change.
const BURST_GAP: Duration = Duration::from_millis(400);

/// How long after the last size change [`flush`] can print the summary.
pub const FLUSH_AFTER: Duration = Duration::from_millis(450);

#[derive(Default)]
struct Burst {
    start: Option<Instant>,
    last_size_at: Option<Instant>,
    steps: u32,
    frames: u32,
    redraw_requests: u32,
    dropped: u32,
    /// When the newest not-yet-drawn size arrived.
    undrawn_since: Option<Instant>,
    /// Size arrival → that size on screen, per size that got drawn.
    latencies: Vec<Duration>,
    /// Phases of the frame in flight.
    frame_start: Option<Instant>,
    before_ui: Option<Instant>,
    after_ui: Option<Instant>,
    /// Per frame: whole frame (video + UI), swap, and video alone on new-size and same-size
    /// frames.
    frame_costs: Vec<Duration>,
    swaps: Vec<Duration>,
    video_new: Vec<Duration>,
    video_same: Vec<Duration>,
    sync_requests: u32,
    sync_answered: u32,
    sync_forced: u32,
    /// Answer → next size from the window manager.
    last_answer: Option<Instant>,
    wm_round_trips: Vec<Duration>,
}

thread_local! {
    static BURST: RefCell<Burst> = RefCell::default();
}

fn with<R>(f: impl FnOnce(&mut Burst) -> R) -> R {
    BURST.with(|b| f(&mut b.borrow_mut()))
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn stamp(b: &Burst, now: Instant) -> f64 {
    b.start.map_or(0.0, |s| ms(now - s))
}

fn avg(v: &[Duration]) -> f64 {
    if v.is_empty() {
        0.0
    } else {
        ms(v.iter().sum::<Duration>()) / v.len() as f64
    }
}

fn max(v: &[Duration]) -> f64 {
    v.iter().max().copied().map_or(0.0, ms)
}

/// Closes a burst that has gone quiet, printing its summary.
fn close_if_quiet(b: &mut Burst, now: Instant) {
    let Some(last) = b.last_size_at else { return };
    if now - last < BURST_GAP {
        return;
    }
    let mut lat = std::mem::take(&mut b.latencies);
    lat.sort();
    let pct = |p: usize| {
        lat.get((lat.len() * p / 100).min(lat.len().saturating_sub(1)))
            .copied()
            .map_or(0.0, ms)
    };
    let span = ms(last - b.start.unwrap_or(last));
    eprintln!(
        "[resize] burst summary: {} sizes in {:.0} ms ({:.0} sizes/s), {} frames, {} redraw \
         requests ({} dropped as repeats)\n\
         [resize]   size arrives → on screen: median {:.1} ms, p90 {:.1} ms, max {:.1} ms \
         ({} sizes drawn)\n\
         [resize]   frame (video + ui): avg {:.1} ms, max {:.1} ms; swap: avg {:.1} ms, max {:.1} ms\n\
         [resize]   mpv on a new size: avg {:.1} ms, max {:.1} ms ({} frames); on the same size: \
         avg {:.1} ms, max {:.1} ms ({} frames)\n\
         [resize]   WM sync: {} requests, {} answered ({} without a frame); answer → next size \
         avg {:.1} ms, max {:.1} ms",
        b.steps,
        span,
        if span > 0.0 {
            f64::from(b.steps) * 1000.0 / span
        } else {
            0.0
        },
        b.frames,
        b.redraw_requests,
        b.dropped,
        pct(50),
        pct(90),
        lat.last().copied().map_or(0.0, ms),
        lat.len(),
        avg(&b.frame_costs),
        max(&b.frame_costs),
        avg(&b.swaps),
        max(&b.swaps),
        avg(&b.video_new),
        max(&b.video_new),
        b.video_new.len(),
        avg(&b.video_same),
        max(&b.video_same),
        b.video_same.len(),
        b.sync_requests,
        b.sync_answered,
        b.sync_forced,
        avg(&b.wm_round_trips),
        max(&b.wm_round_trips),
    );
    *b = Burst::default();
}

/// A new window size arrived (winit `Resized`).
fn on_size(width: u32, height: u32) {
    if !tracing() {
        return;
    }
    let now = Instant::now();
    with(|b| {
        close_if_quiet(b, now);
        b.start.get_or_insert(now);
        b.last_size_at = Some(now);
        b.steps += 1;
        b.undrawn_since.get_or_insert(now);
        if let Some(answered) = b.last_answer.take() {
            b.wm_round_trips.push(now - answered);
        }
        eprintln!("[resize] {:8.1} size {width}x{height}", stamp(b, now));
    });
}

/// winit asked for a redraw (`RedrawRequested`), from whatever source.
fn on_redraw_requested() {
    if !tracing() {
        return;
    }
    let now = Instant::now();
    with(|b| {
        if b.start.is_some() {
            b.redraw_requests += 1;
            eprintln!("[resize] {:8.1} redraw requested", stamp(b, now));
        }
    });
}

/// The renderer is about to draw (Slint `BeforeRendering`, before mpv draws).
pub fn frame_begin() {
    if !tracing() {
        return;
    }
    with(|b| {
        let now = Instant::now();
        close_if_quiet(b, now);
        if b.start.is_some() {
            b.frame_start = Some(now);
        }
    });
}

/// mpv (and the other GL work vuna does before Slint) finished; Slint draws the UI next.
pub fn video_done() {
    if !tracing() {
        return;
    }
    with(|b| {
        if b.frame_start.is_some() {
            b.before_ui = Some(Instant::now());
        }
    });
}

/// Slint finished drawing (`AfterRendering`); the buffer swap comes next.
pub fn ui_done() {
    if !tracing() {
        return;
    }
    with(|b| {
        if b.frame_start.is_some() {
            b.after_ui = Some(Instant::now());
        }
    });
}

/// The frame's buffer swap returned (first thing on the event loop after the frame).
pub fn presented(size: (u32, u32)) {
    if !tracing() {
        return;
    }
    let now = Instant::now();
    with(|b| {
        let Some(start) = b.frame_start.take() else {
            return;
        };
        let before_ui = b.before_ui.take().unwrap_or(start);
        let after_ui = b.after_ui.take().unwrap_or(before_ui);
        b.frames += 1;
        b.frame_costs.push(after_ui - start);
        b.swaps.push(now - after_ui);
        let latency = b.undrawn_since.take().map(|t| now - t);
        let video = before_ui - start;
        match latency {
            Some(l) => {
                b.latencies.push(l);
                b.video_new.push(video);
            }
            None => b.video_same.push(video),
        }
        eprintln!(
            "[resize] {:8.1} frame {}x{}: video {:.1} ms, ui {:.1} ms, swap {:.1} ms{}",
            stamp(b, now),
            size.0,
            size.1,
            ms(video),
            ms(after_ui - before_ui),
            ms(now - after_ui),
            latency.map_or(String::from(" (same size again)"), |l| format!(
                ", new size on screen {:.1} ms after it arrived",
                ms(l)
            )),
        );
    });
}

/// We told the window manager the frame for its request is done (X11 sync counter).
fn sync_answered(value: u64, why: &str) {
    if !tracing() {
        return;
    }
    let now = Instant::now();
    with(|b| {
        b.sync_answered += 1;
        if why == "without a frame" {
            b.sync_forced += 1;
        }
        b.last_answer = Some(now);
        eprintln!("[resize] {:8.1} sync answer {value} ({why})", stamp(b, now));
    });
}

/// A line of free-form trace output, stamped like the others.
fn note(text: impl FnOnce() -> String) {
    if !tracing() {
        return;
    }
    let now = Instant::now();
    with(|b| {
        let text = text();
        if text.starts_with("sync request") {
            b.sync_requests += 1;
        } else if text.starts_with("dropped") {
            b.dropped += 1;
        }
        eprintln!("[resize] {:8.1} {text}", stamp(b, now));
    });
}

/// Prints the summary of a burst that has ended (call a little after the last size change).
pub fn flush() {
    if !tracing() {
        return;
    }
    with(|b| close_if_quiet(b, Instant::now()));
}
