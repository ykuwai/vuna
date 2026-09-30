//! The opt-in timing trace of a resize (`VUNA_RESIZE_TRACE=1`): every line goes to stderr with
//! the time since the first size of the current burst, and a summary follows each burst.
//! When off, each hook is one load of a flag.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Whether `VUNA_RESIZE_TRACE` is set (read once).
pub fn trace_enabled() -> bool {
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
pub fn on_size(width: u32, height: u32) {
    if !trace_enabled() {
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
pub fn on_redraw_requested() {
    if !trace_enabled() {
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
    if !trace_enabled() {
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
    if !trace_enabled() {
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
    if !trace_enabled() {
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
    if !trace_enabled() {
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

/// Why the window manager was told its frame is done.
pub enum Answer {
    /// A newer request arrived before this one was drawn.
    Superseded,
    /// The time ran out with no frame drawn.
    WithoutFrame,
    /// The frame was drawn and swapped this long after the request.
    Drawn(Duration),
}

impl Answer {
    fn describe(&self) -> String {
        match self {
            Answer::Superseded => "superseded".into(),
            Answer::WithoutFrame => "without a frame".into(),
            Answer::Drawn(after) => format!("{:.1} ms after the request", ms(*after)),
        }
    }
}

/// We told the window manager the frame for its request is done (X11 sync counter).
pub fn sync_answered(value: u64, why: &Answer) {
    if !trace_enabled() {
        return;
    }
    let now = Instant::now();
    with(|b| {
        b.sync_answered += 1;
        if matches!(why, Answer::WithoutFrame) {
            b.sync_forced += 1;
        }
        b.last_answer = Some(now);
        eprintln!(
            "[resize] {:8.1} sync answer {value} ({})",
            stamp(b, now),
            why.describe()
        );
    });
}

/// Whether the window manager resize sync got set up for the window.
pub fn sync_state(on: bool) {
    note(|| {
        format!(
            "window manager resize sync: {}",
            if on { "on" } else { "off" }
        )
    });
}

/// A sync request of the window manager arrived (`read` is when Xlib read it).
pub fn sync_request(value: u64, read: Instant) {
    if !trace_enabled() {
        return;
    }
    let now = Instant::now();
    with(|b| {
        b.sync_requests += 1;
        eprintln!(
            "[resize] {:8.1} sync request {value} (read by Xlib {:.1} ms ago)",
            stamp(b, now),
            ms(read.elapsed())
        );
    });
}

/// A redraw was dropped because it would only have repeated the frame just drawn.
pub fn dropped_repeat() {
    if !trace_enabled() {
        return;
    }
    let now = Instant::now();
    with(|b| {
        b.dropped += 1;
        eprintln!("[resize] {:8.1} dropped a repeat redraw", stamp(b, now));
    });
}

/// A line of free-form trace output, stamped like the others.
fn note(text: impl FnOnce() -> String) {
    if !trace_enabled() {
        return;
    }
    let now = Instant::now();
    with(|b| {
        let text = text();
        eprintln!("[resize] {:8.1} {text}", stamp(b, now));
    });
}

/// Prints the summary of a burst that has ended (call a little after the last size change).
pub fn flush() {
    if !trace_enabled() {
        return;
    }
    with(|b| close_if_quiet(b, Instant::now()));
}
