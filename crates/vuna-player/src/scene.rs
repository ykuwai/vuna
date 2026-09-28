//! Automatic scene-cut detection ("create chapters" for videos without chapters).
//! Runs on its own thread with its own silent mpv; results stream in as they are found.
//!
//! Design:
//! - A dedicated libmpv core (like the [`crate::Thumbnailer`]) plays the file as fast as it can
//!   decode (`untimed`), without audio or subtitles. A video filter shrinks every decoded frame to
//!   32x18 and writes the frame's timestamp into two extra pixel rows below it (see
//!   [`time_stamp_filter`]); the frame is then rendered through the software render API into CPU
//!   memory. Nothing touches the GPU.
//! - The timestamp travels inside the image because `time-pos` is not reliable for the rendered
//!   frame: the player may already have queued the next frame, which with keyframe-only decoding
//!   can be seconds later. (Stepping with `frame-step` has the same problem; stepping by seeking is
//!   exact but about twice as slow and depends on the demuxer's index.)
//! - **Keyframe mode** (normal): the decoder skips everything but keyframes
//!   (`vd-lavc-skipframe=nonkey`). Encoders such as x264/x265/libvpx put keyframes on scene cuts,
//!   so comparing consecutive keyframes finds the cuts at a small fraction of the cost of a full
//!   decode. Periodic keyframes inside one continuous shot differ from their predecessor only a
//!   little, so they are not reported. Cuts the encoder did not mark with a keyframe (typically a
//!   cut to a very simple picture, like a plain colour) are missed, and one that falls between two
//!   periodic keyframes is reported at the later keyframe.
//! - **Dense mode** (fallback): if keyframes are rare (median gap above [`LONG_GOP`], e.g.
//!   `-g 600 -sc_threshold 0`), they cannot mark cuts, so the scan restarts and decodes all frames
//!   except B-frames, comparing neighbours. Several times slower; used only when needed.
//! - Each frame is reduced to a 32x18 luma image plus a coarse RGB histogram; see [`score`].
//! - The worker runs at a lower CPU priority on Linux (mpv's threads inherit it), and keyframe
//!   mode decodes with a single thread, so a scan keeps the machine responsive.

use std::collections::VecDeque;
use std::ffi::{c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use libmpv2::Mpv;
use libmpv2::events::{Event, PropertyData};
use libmpv2_sys as sys;
use tracing::{debug, trace, warn};

use crate::Error;

/// Size of the analysed image. Tiny on purpose: cuts are big changes, and this ignores noise.
const THUMB_W: usize = 32;
const THUMB_H: usize = 18;
const THUMB_PIXELS: usize = THUMB_W * THUMB_H;
/// Rows below the image that carry the frame's timestamp (see [`time_stamp_filter`]).
const STAMP_ROWS: usize = 2;
/// Height of the rendered image: the picture plus the timestamp rows.
const FULL_H: usize = THUMB_H + STAMP_ROWS;
/// Histogram bins per RGB channel.
const HIST_BINS: usize = 8;
/// Pixel format requested from the software renderer (4 bytes per pixel, R first).
const SW_FORMAT: &std::ffi::CStr = c"rgb0";
/// Alignment recommended by `render.h` for the SW pointer and stride.
const SW_ALIGN: usize = 64;
const STRIDE: usize = (THUMB_W * 4).next_multiple_of(SW_ALIGN);

/// Median keyframe gap (seconds) above which keyframes cannot mark cuts: switch to dense mode.
/// Well above x264/x265's default maximum (250 frames: 10.4 s at 24 fps), which a static opening
/// of a film can hit several times in a row.
const LONG_GOP: f64 = 15.0;
/// Keyframe gaps to look at before deciding between keyframe and dense mode.
const GOP_PROBE_GAPS: usize = 8;
/// Two reported cuts are at least this far apart (seconds); flashes and flicker don't spam.
const MIN_CUT_SPACING: f64 = 2.0;
/// Keyframe mode: minimum [`score`] between consecutive keyframes for a cut. On the synthetic
/// test clip, keyframes inside one shot score up to 0.16 and real cuts from 0.39.
const KEYFRAME_THRESHOLD: f32 = 0.25;
/// Dense mode: minimum [`score`] between neighbouring frames for a cut ...
const DENSE_THRESHOLD: f32 = 0.15;
/// ... and how much larger than the recent typical frame-to-frame score it must be, so that fast
/// motion is not a cut.
const DENSE_RELATIVE: f32 = 4.0;
/// Dense mode: number of recent scores the typical (median) score is taken from.
const DENSE_WINDOW: usize = 31;
/// `Progress` events are sent at most this often.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
/// Give up if mpv neither produces a frame nor ends the file within this time.
const STALL_TIMEOUT: Duration = Duration::from_secs(15);
/// `reply_userdata` of the asynchronous `stop` command and `vo-configured` query.
const STOP_REPLY: u64 = 1;
const VO_REPLY: u64 = 2;
/// `reply_userdata` of the asynchronous `duration` query.
const DURATION_REPLY: u64 = 3;
/// When stopping early: how long to wait for mpv to unload the file.
const QUIESCE_MAX: Duration = Duration::from_millis(100);
/// Linux nice value of the scan threads (0 = normal, 19 = lowest).
#[cfg(target_os = "linux")]
const NICE: c_int = 10;

#[derive(Debug, Clone, PartialEq)]
pub enum SceneEvent {
    /// A scene starts at this time (seconds). Emitted in increasing time order, at least 2 s
    /// apart and at least 2 s after the start of the file (0 s is never sent).
    Cut(f64),
    /// Fraction of the file scanned, 0..1. Never decreases, at most ~5 per second; 1.0 is sent
    /// right before `Done` when the scan completed.
    Progress(f32),
    /// Scan finished (also sent after an error, once). Not sent when the scan is cancelled by
    /// dropping the [`SceneDetector`].
    Done,
}

/// Scans a file for scene cuts. Dropping it cancels the scan (and waits for the thread, which
/// takes a few milliseconds).
pub struct SceneDetector {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl SceneDetector {
    /// Starts scanning immediately on a background thread; `on_event` runs on that thread.
    ///
    /// Only an invalid path or a failure to spawn the thread is an error here; problems with the
    /// file itself (unreadable, no video) end the scan with just `Done`.
    pub fn start(
        path: &Path,
        on_event: impl Fn(SceneEvent) + Send + 'static,
    ) -> Result<Self, Error> {
        let path = path
            .to_str()
            .ok_or_else(|| Error::Other(format!("path is not valid UTF-8: {}", path.display())))?
            .to_owned();
        let shared = Arc::new(Shared::default());
        let worker_shared = Arc::clone(&shared);
        let on_event: Box<dyn Fn(SceneEvent) + Send> = Box::new(on_event);
        let thread = std::thread::Builder::new()
            .name("vuna-scene".into())
            .spawn(move || run(&worker_shared, &path, &*on_event))
            .map_err(|e| Error::Other(format!("cannot spawn scene detection thread: {e}")))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }
}

impl Drop for SceneDetector {
    fn drop(&mut self) {
        self.shared.signal(|s| s.shutdown = true);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            warn!("scene detection thread panicked");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// State shared between the owner, the worker and mpv's callbacks.

#[derive(Default)]
struct State {
    shutdown: bool,
    /// Set by mpv's wakeup callback: there may be new events in the queue.
    mpv_wakeup: bool,
    /// Set by the render update callback: `mpv_render_context_update` should be called.
    render_update: bool,
}

/// One mutex + condvar for every kind of wakeup, so the worker can sleep on all of them at once.
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    cond: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // Also runs inside mpv's C callbacks, which must not panic; the state is plain flags.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn signal(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.lock());
        self.cond.notify_all();
    }
}

unsafe extern "C" fn on_mpv_wakeup(ctx: *mut c_void) {
    // SAFETY: `ctx` is `Arc::as_ptr` of the worker's `Shared`, which outlives the mpv handle.
    let shared = unsafe { &*(ctx as *const Shared) };
    shared.signal(|s| s.mpv_wakeup = true);
}

unsafe extern "C" fn on_render_update(ctx: *mut c_void) {
    // SAFETY: as above; the render context is freed before the `Shared` reference is dropped.
    let shared = unsafe { &*(ctx as *const Shared) };
    shared.signal(|s| s.render_update = true);
}

// ---------------------------------------------------------------------------------------------
// Worker thread.

/// Why a scan stops early.
enum Exit {
    Shutdown,
    Failed(String),
}

fn run(shared: &Arc<Shared>, path: &str, on_event: &dyn Fn(SceneEvent)) {
    lower_thread_priority();
    let started = Instant::now();
    let mut out = Output::new(on_event);
    match scan(shared, path, &mut out) {
        Ok(()) => {
            debug!(
                "scene detection: {path} scanned in {:?}, {} cuts",
                started.elapsed(),
                out.cuts
            );
            out.finish();
        }
        Err(Exit::Shutdown) => debug!("scene detection: {path} cancelled"),
        Err(Exit::Failed(e)) => {
            debug!("scene detection: {path} failed: {e}");
            on_event(SceneEvent::Done);
        }
    }
}

/// Lowers the CPU priority of this thread; threads it creates later (mpv's core, demuxer and
/// decoder threads) inherit it. Linux only: elsewhere the call would affect the whole process.
fn lower_thread_priority() {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: plain syscalls without pointers. On Linux, PRIO_PROCESS with a thread id
        // changes only that thread's nice value.
        let failed = unsafe {
            let tid = libc::gettid();
            libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, NICE) != 0
        };
        if failed {
            debug!("scene detection: cannot lower the thread priority");
        }
    }
}

/// Sends events to the owner: throttles progress, keeps cuts increasing and spaced.
struct Output<'a> {
    on_event: &'a dyn Fn(SceneEvent),
    last_progress: f32,
    last_progress_at: Option<Instant>,
    last_cut: f64,
    cuts: usize,
}

impl<'a> Output<'a> {
    fn new(on_event: &'a dyn Fn(SceneEvent)) -> Self {
        Self {
            on_event,
            last_progress: 0.0,
            last_progress_at: None,
            last_cut: 0.0,
            cuts: 0,
        }
    }

    fn progress(&mut self, time: f64, duration: Option<f64>) {
        let Some(duration) = duration else {
            return;
        };
        // 1.0 is reserved for `finish`.
        let fraction = ((time / duration) as f32).clamp(0.0, 0.999);
        let now = Instant::now();
        if fraction <= self.last_progress
            || self
                .last_progress_at
                .is_some_and(|at| now.duration_since(at) < PROGRESS_INTERVAL)
        {
            return;
        }
        self.last_progress = fraction;
        self.last_progress_at = Some(now);
        (self.on_event)(SceneEvent::Progress(fraction));
    }

    fn cut(&mut self, time: f64) {
        if time - self.last_cut < MIN_CUT_SPACING {
            return;
        }
        self.last_cut = time;
        self.cuts += 1;
        (self.on_event)(SceneEvent::Cut(time));
    }

    fn finish(&mut self) {
        (self.on_event)(SceneEvent::Progress(1.0));
        (self.on_event)(SceneEvent::Done);
    }
}

fn scan(shared: &Arc<Shared>, path: &str, out: &mut Output) -> Result<(), Exit> {
    let mut engine = Engine::new(Arc::clone(shared), Mode::Keyframes)?;
    engine.open(path)?;
    let mut probe = GopProbe::default();
    let mut cuts = KeyframeCuts::default();
    // Until the keyframe structure is known, cuts are held back and no progress is reported
    // (a switch to dense mode starts over). This takes a few keyframes, i.e. milliseconds.
    let mut held = Vec::new();
    let mut confirmed = false;
    while let Some(frame) = engine.next_frame()? {
        let cut = cuts.push(&frame);
        if confirmed {
            out.progress(frame.time, engine.duration);
            cut.into_iter().for_each(|cut| out.cut(cut));
            continue;
        }
        held.extend(cut);
        match probe.push(frame.time) {
            Some(Mode::Keyframes) => {
                confirmed = true;
                held.drain(..).for_each(|cut| out.cut(cut));
            }
            Some(Mode::Dense) => return scan_dense(engine, path, out),
            None => {}
        }
    }
    if !confirmed && probe.finish(engine.duration) == Mode::Dense {
        return scan_dense(engine, path, out);
    }
    held.into_iter().for_each(|cut| out.cut(cut));
    Ok(())
}

fn scan_dense(keyframe_engine: Engine, path: &str, out: &mut Output) -> Result<(), Exit> {
    debug!("scene detection: keyframes are sparse, decoding all frames of {path}");
    let shared = Arc::clone(&keyframe_engine.shared);
    drop(keyframe_engine);
    let mut engine = Engine::new(shared, Mode::Dense)?;
    engine.open(path)?;
    let mut cuts = DenseCuts::default();
    while let Some(frame) = engine.next_frame()? {
        out.progress(frame.time, engine.duration);
        if let Some(cut) = cuts.push(&frame) {
            out.cut(cut);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Analysis.

/// The video filter that shrinks every frame to the analysed size and writes its timestamp below
/// it, so that a rendered image carries its own time.
///
/// Rows `THUMB_H..FULL_H` hold the frame time in milliseconds, bit `x` in column `x` as black or
/// white (32 bits: 49 days). The picture is converted to 4:4:4 first so that no chroma of the
/// picture bleeds into those rows. The graph is tiny, so it runs without extra threads.
fn time_stamp_filter() -> String {
    let (w, h, full_h) = (THUMB_W, THUMB_H, FULL_H);
    format!(
        "lavfi=graph=[scale={w}:{h}:flags=area,setsar=1,format=yuv444p,pad={w}:{full_h}:0:0:black,\
         geq=lum='if(lt(Y,{h}),lum(X,Y),255*mod(floor(floor(max(T,0)*1000+0.5)/pow(2,X)),2))'\
         :cb='if(lt(Y,{h}),cb(X,Y),128)':cr='if(lt(Y,{h}),cr(X,Y),128)']:o=[threads=1]"
    )
}

fn luma(r: u8, g: u8, b: u8) -> u8 {
    // BT.601 weights in 1/256.
    ((u32::from(r) * 77 + u32::from(g) * 150 + u32::from(b) * 29) >> 8) as u8
}

/// Reads the timestamp written by [`time_stamp_filter`] from a rendered rgb0 image. `None` unless
/// all stamp rows show the same clean black/white bit pattern.
fn read_stamp(image: &[u8], stride: usize) -> Option<f64> {
    let mut value = None;
    for row in image.chunks(stride).skip(THUMB_H).take(STAMP_ROWS) {
        let mut bits = 0u64;
        for (x, &[r, g, b, _]) in row[..THUMB_W * 4].as_chunks::<4>().0.iter().enumerate() {
            match luma(r, g, b) {
                0..=63 => {}
                192.. => bits |= 1 << x,
                _ => return None,
            }
        }
        if value.is_some_and(|v| v != bits) {
            return None;
        }
        value = Some(bits);
    }
    value.map(|ms| ms as f64 / 1000.0)
}

/// What the detector keeps of one frame.
#[derive(Clone)]
struct Frame {
    time: f64,
    luma: [u8; THUMB_PIXELS],
    /// `HIST_BINS` bins for R, then G, then B.
    hist: [u16; 3 * HIST_BINS],
}

impl Frame {
    /// From the picture part of a stride-padded rgb0 image.
    fn from_rgb0(time: f64, image: &[u8], stride: usize) -> Self {
        let mut luma_px = [0; THUMB_PIXELS];
        let mut hist = [0; 3 * HIST_BINS];
        let shift = 8 - HIST_BINS.trailing_zeros();
        for (y, row) in image.chunks(stride).take(THUMB_H).enumerate() {
            for (x, &[r, g, b, _]) in row[..THUMB_W * 4].as_chunks::<4>().0.iter().enumerate() {
                luma_px[y * THUMB_W + x] = luma(r, g, b);
                hist[usize::from(r >> shift)] += 1;
                hist[HIST_BINS + usize::from(g >> shift)] += 1;
                hist[2 * HIST_BINS + usize::from(b >> shift)] += 1;
            }
        }
        Self {
            time,
            luma: luma_px,
            hist,
        }
    }
}

fn score_parts(a: &Frame, b: &Frame) -> (f32, f32) {
    let mad: u32 = a
        .luma
        .iter()
        .zip(&b.luma)
        .map(|(&x, &y)| u32::from(x.abs_diff(y)))
        .sum();
    let hist: u32 = a
        .hist
        .iter()
        .zip(&b.hist)
        .map(|(&x, &y)| u32::from(x.abs_diff(y)))
        .sum();
    (
        mad as f32 / (THUMB_PIXELS as f32 * 255.0),
        // Each channel's L1 distance is at most 2 * pixels.
        hist as f32 / (3.0 * 2.0 * THUMB_PIXELS as f32),
    )
}

/// How different `frame` looks from `previous`, 0 (identical) ..= 1, or `None` if it is not
/// later (a timestamp glitch).
///
/// The mean of two views: the mean absolute luma difference of the tiny images (a new layout,
/// even in the same colours) and the histogram distance (new colours; insensitive to movement
/// within the shot). A pan or zoom moves mostly the first, a cut usually both.
fn score(previous: &Frame, frame: &Frame, kind: &str) -> Option<f32> {
    if frame.time <= previous.time {
        return None;
    }
    let (mad, hist) = score_parts(previous, frame);
    trace!(
        "scene {kind} {:9.3} (gap {:6.3}) mad {mad:.3} hist {hist:.3}",
        frame.time,
        frame.time - previous.time
    );
    Some((mad + hist) / 2.0)
}

/// Keyframe mode: a cut where a keyframe clearly differs from the previous keyframe.
#[derive(Default)]
struct KeyframeCuts {
    previous: Option<Frame>,
}

impl KeyframeCuts {
    fn push(&mut self, frame: &Frame) -> Option<f64> {
        let previous = self.previous.replace(frame.clone())?;
        let s = score(&previous, frame, "key")?;
        (s >= KEYFRAME_THRESHOLD).then_some(frame.time)
    }
}

/// Dense mode: a cut where one frame-to-frame change is large, both absolutely and compared with
/// the typical change of the recent frames.
#[derive(Default)]
struct DenseCuts {
    previous: Option<Frame>,
    recent: VecDeque<f32>,
}

impl DenseCuts {
    fn push(&mut self, frame: &Frame) -> Option<f64> {
        let previous = self.previous.replace(frame.clone())?;
        let s = score(&previous, frame, "dense")?;
        let typical = median(&self.recent);
        if self.recent.len() == DENSE_WINDOW {
            self.recent.pop_front();
        }
        self.recent.push_back(s);
        (s >= DENSE_THRESHOLD && s >= typical * DENSE_RELATIVE).then_some(frame.time)
    }
}

fn median(values: &VecDeque<f32>) -> f32 {
    let mut sorted: Vec<f32> = values.iter().copied().collect();
    sorted.sort_by(f32::total_cmp);
    sorted.get(sorted.len() / 2).copied().unwrap_or(0.0)
}

/// Decides from the first keyframe gaps whether keyframes are dense enough to mark cuts.
#[derive(Default)]
struct GopProbe {
    last: Option<f64>,
    gaps: Vec<f64>,
}

impl GopProbe {
    fn push(&mut self, time: f64) -> Option<Mode> {
        if let Some(last) = self.last.replace(time)
            && time > last
        {
            self.gaps.push(time - last);
        }
        (self.gaps.len() >= GOP_PROBE_GAPS).then(|| self.verdict())
    }

    /// At the end of the file: also counts the stretch after the last keyframe.
    fn finish(&mut self, duration: Option<f64>) -> Mode {
        if let (Some(last), Some(duration)) = (self.last, duration)
            && duration > last
        {
            self.gaps.push(duration - last);
        }
        self.verdict()
    }

    fn verdict(&self) -> Mode {
        let mut gaps = self.gaps.clone();
        gaps.sort_by(f64::total_cmp);
        match gaps.get(gaps.len() / 2) {
            Some(&median) if median > LONG_GOP => Mode::Dense,
            _ => Mode::Keyframes,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The mpv instance.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Decode keyframes only.
    Keyframes,
    /// Decode everything but B-frames.
    Dense,
}

/// The mpv core, its software render context and the frame buffer. Lives on the worker only.
struct Engine {
    // Drop order matters: `Drop::drop` frees `render` first, then the fields drop in order, so
    // the mpv core is destroyed before the `Shared` its callbacks point to.
    render: *mut sys::mpv_render_context,
    mpv: Mpv,
    shared: Arc<Shared>,
    /// Stride-padded rgb0 target, over-allocated so it can start at a 64-byte boundary.
    buffer: Vec<u8>,
    /// Frames whose timestamp could not be read (should stay 0).
    unstamped: usize,
    /// Duration of the file in seconds, once mpv answered.
    duration: Option<f64>,
    /// `loadfile` was sent.
    load_requested: bool,
    /// The file ended (END_FILE was seen).
    ended: bool,
}

impl Drop for Engine {
    fn drop(&mut self) {
        if self.unstamped > 0 {
            warn!(
                "scene detection: {} frames without a readable timestamp",
                self.unstamped
            );
        }
        if !self.render.is_null() {
            self.quiesce();
        }
        // SAFETY: `render` was created for `mpv`, is freed exactly once, and before `mpv` is
        // destroyed, as render.h requires.
        unsafe {
            if !self.render.is_null() {
                sys::mpv_render_context_free(self.render);
            }
            sys::mpv_set_wakeup_callback(self.mpv.ctx.as_ptr(), None, ptr::null_mut());
        }
    }
}

impl Engine {
    fn new(shared: Arc<Shared>, mode: Mode) -> Result<Self, Exit> {
        // Measured on 1080p/4K H.264: with keyframes only, more decoder threads only add
        // latency (one thread is fastest); decoding all P-frames profits from a few.
        let (skip_frames, threads) = match mode {
            Mode::Keyframes => ("nonkey", "1"),
            Mode::Dense => ("bidir", "4"),
        };
        let filter = time_stamp_filter();
        let mpv = Mpv::with_initializer(|init| {
            // Required: without these the instance would play sound, show a window or not
            // deliver the frames the detector expects.
            for (name, value) in [
                ("vo", "libmpv"),
                ("vf", filter.as_str()),
                ("vd-lavc-skipframe", skip_frames),
                ("aid", "no"),
                ("sid", "no"),
                ("keep-open", "no"),
                ("untimed", "yes"),
                // Rotation would move the timestamp rows; orientation does not matter here.
                ("video-rotate", "no"),
                ("framedrop", "no"),
                ("config", "no"),
                ("terminal", "no"),
            ] {
                init.set_option(name, value.to_owned())?;
            }
            // Speed and isolation tweaks; some depend on how libmpv was built, so failures are
            // only logged.
            for (name, value) in [
                ("audio", "no"),
                ("ao", "null"),
                ("audio-display", "no"),
                ("sub-auto", "no"),
                ("audio-file-auto", "no"),
                ("hwdec", "no"),
                ("vd-lavc-threads", threads),
                ("vd-lavc-skiploopfilter", "all"),
                ("vd-lavc-fast", "yes"),
                ("sw-fast", "yes"),
                ("cache", "no"),
                ("ytdl", "no"),
                ("load-scripts", "no"),
                ("load-stats-overlay", "no"),
                ("load-osd-console", "no"),
                ("load-auto-profiles", "no"),
                ("osc", "no"),
                ("osd-level", "0"),
                ("input-default-bindings", "no"),
                ("input-vo-keyboard", "no"),
                ("msg-level", "all=error"),
            ] {
                if let Err(e) = init.set_option(name, value.to_owned()) {
                    debug!("scene detection: option {name}={value} not supported: {e}");
                }
            }
            Ok(())
        })
        .map_err(|e| Exit::Failed(format!("cannot create mpv instance: {e}")))?;

        let shared_ptr = Arc::as_ptr(&shared) as *mut c_void;
        // SAFETY: the handle is valid; `shared` outlives it (see `Engine`'s drop order).
        unsafe { sys::mpv_set_wakeup_callback(mpv.ctx.as_ptr(), Some(on_mpv_wakeup), shared_ptr) };

        let mut engine = Self {
            render: ptr::null_mut(),
            mpv,
            shared,
            buffer: vec![0; STRIDE * FULL_H + SW_ALIGN],
            unstamped: 0,
            duration: None,
            load_requested: false,
            ended: false,
        };

        let mut params = [
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_API_TYPE,
                data: c"sw".as_ptr() as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        // SAFETY: valid handle, params terminated by INVALID and alive for the call. The render
        // context must exist before a file is loaded so that `vo=libmpv` can attach to it.
        let err = unsafe {
            sys::mpv_render_context_create(
                &mut engine.render,
                engine.mpv.ctx.as_ptr(),
                params.as_mut_ptr(),
            )
        };
        if err < 0 || engine.render.is_null() {
            engine.render = ptr::null_mut();
            return Err(Exit::Failed(format!(
                "mpv_render_context_create(sw) failed: {}",
                sys::mpv_error_str(err)
            )));
        }
        // SAFETY: valid render context; `shared_ptr` outlives it.
        unsafe {
            sys::mpv_render_context_set_update_callback(
                engine.render,
                Some(on_render_update),
                shared_ptr,
            )
        };
        Ok(engine)
    }

    /// Loads the file and waits until it is open. Files without video simply end without frames.
    ///
    /// Everything after `loadfile` talks to mpv asynchronously: right after loading, the core
    /// waits until its first frame has been rendered, so a synchronous property read here would
    /// stall until the VO gives up on us (200 ms).
    fn open(&mut self, path: &str) -> Result<(), Exit> {
        self.mpv
            .command("loadfile", &[path])
            .map_err(|e| Exit::Failed(format!("loadfile: {e}")))?;
        self.load_requested = true;
        let deadline = Instant::now() + STALL_TIMEOUT;
        loop {
            self.clear_wakeups();
            while let Some(event) = self.next_event() {
                match event? {
                    MpvEvent::FileLoaded => {
                        // SAFETY: valid handle and a NUL-terminated name; the reply arrives as
                        // an event and is handled in `next_event`.
                        unsafe {
                            sys::mpv_get_property_async(
                                self.mpv.ctx.as_ptr(),
                                DURATION_REPLY,
                                c"duration".as_ptr(),
                                sys::mpv_format_MPV_FORMAT_DOUBLE,
                            )
                        };
                        return Ok(());
                    }
                    MpvEvent::EndFile => {
                        return Err(Exit::Failed("mpv could not open the file".into()));
                    }
                    MpvEvent::Other => {}
                }
            }
            // Keep the VO from waiting on a frame nobody renders.
            self.poll_frame()?;
            if Instant::now() >= deadline {
                return Err(Exit::Failed("timed out opening the file".into()));
            }
            self.sleep(deadline)?;
        }
    }

    /// Renders the next decoded frame, or returns `None` at the end of the file.
    fn next_frame(&mut self) -> Result<Option<Frame>, Exit> {
        let deadline = Instant::now() + STALL_TIMEOUT;
        loop {
            self.clear_wakeups();
            while let Some(event) = self.next_event() {
                if let MpvEvent::EndFile = event? {
                    return Ok(None);
                }
            }
            if self.poll_frame()? {
                let offset = self.buffer.as_ptr().align_offset(SW_ALIGN);
                let image = &self.buffer[offset..];
                let time = match read_stamp(image, STRIDE) {
                    Some(time) => time,
                    None => {
                        // Should not happen; `time-pos` is at most one frame off.
                        self.unstamped += 1;
                        self.mpv
                            .get_property::<f64>("time-pos")
                            .map_err(|e| Exit::Failed(format!("time-pos: {e}")))?
                    }
                };
                return Ok(Some(Frame::from_rgb0(time, image, STRIDE)));
            }
            if Instant::now() >= deadline {
                return Err(Exit::Failed("mpv stalled".into()));
            }
            self.sleep(deadline)?;
        }
    }

    /// Stops playback without leaving the VO waiting for a render.
    ///
    /// While a frame (or a redraw) is pending, mpv's VO thread waits up to 200 ms for it to be
    /// rendered, and both destroying the VO (which an idle player does after the file ended) and
    /// freeing the render context wait for the VO thread. So unload the file (asynchronously: the
    /// core itself may be waiting for a render) and keep rendering until the core, asked after
    /// the stop, reports that no VO exists.
    fn quiesce(&mut self) {
        if !self.load_requested {
            return;
        }
        if !self.ended {
            let mut args = [c"stop".as_ptr(), ptr::null()];
            // SAFETY: valid handle; a NULL-terminated array of C strings that mpv copies.
            unsafe { sys::mpv_command_async(self.mpv.ctx.as_ptr(), STOP_REPLY, args.as_mut_ptr()) };
        }
        let mut stopped = self.ended;
        let mut asked = false;
        let started = Instant::now();
        while started.elapsed() < QUIESCE_MAX {
            // SAFETY: valid render context, called from the only thread that renders.
            let flags = unsafe { sys::mpv_render_context_update(self.render) };
            if flags & u64::from(sys::mpv_render_update_flag_MPV_RENDER_UPDATE_FRAME) != 0 {
                let _ = self.render();
            }
            if stopped && !asked {
                // SAFETY: valid handle and a NUL-terminated name; the reply arrives as an event.
                unsafe {
                    sys::mpv_get_property_async(
                        self.mpv.ctx.as_ptr(),
                        VO_REPLY,
                        c"vo-configured".as_ptr(),
                        sys::mpv_format_MPV_FORMAT_FLAG,
                    )
                };
                asked = true;
            }
            while let Some(event) = self.mpv.wait_event(0.0) {
                match event {
                    Ok(Event::EndFile(_) | Event::CommandReply(STOP_REPLY)) | Err(_) => {
                        stopped = true;
                    }
                    Ok(Event::GetPropertyReply {
                        reply_userdata: VO_REPLY,
                        result,
                        ..
                    }) => {
                        if matches!(result, PropertyData::Flag(false)) {
                            return;
                        }
                        asked = false;
                    }
                    Ok(_) => {}
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        debug!("scene detection: mpv did not release the VO in time");
    }

    /// Renders a pending frame. Returns true if it was a new video frame (not a redraw).
    fn poll_frame(&mut self) -> Result<bool, Exit> {
        // SAFETY: valid render context, called from the only thread that renders.
        let flags = unsafe { sys::mpv_render_context_update(self.render) };
        if flags & u64::from(sys::mpv_render_update_flag_MPV_RENDER_UPDATE_FRAME) == 0 {
            return Ok(false);
        }
        let mut info = sys::mpv_render_frame_info {
            flags: 0,
            target_time: 0,
        };
        let param = sys::mpv_render_param {
            type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_NEXT_FRAME_INFO,
            data: &mut info as *mut sys::mpv_render_frame_info as *mut c_void,
        };
        // SAFETY: valid render context; `param.data` points to a live `mpv_render_frame_info`.
        let err = unsafe { sys::mpv_render_context_get_info(self.render, param) };
        let present =
            u64::from(sys::mpv_render_frame_info_flag_MPV_RENDER_FRAME_INFO_PRESENT) & info.flags;
        let redraw =
            u64::from(sys::mpv_render_frame_info_flag_MPV_RENDER_FRAME_INFO_REDRAW) & info.flags;
        // Render in any case: the VO waits for it before it takes the next frame.
        self.render()?;
        Ok(err >= 0 && present != 0 && redraw == 0)
    }

    /// Renders the current video frame into `buffer`.
    fn render(&mut self) -> Result<(), Exit> {
        let offset = self.buffer.as_ptr().align_offset(SW_ALIGN);
        let target = self.buffer[offset..].as_mut_ptr();
        let mut size: [c_int; 2] = [THUMB_W as c_int, FULL_H as c_int];
        let mut stride: usize = STRIDE;
        let mut block: c_int = 0;
        let mut params = [
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_SW_SIZE,
                data: size.as_mut_ptr() as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_SW_FORMAT,
                data: SW_FORMAT.as_ptr() as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_SW_STRIDE,
                data: &mut stride as *mut usize as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_SW_POINTER,
                data: target as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: &mut block as *mut c_int as *mut c_void,
            },
            sys::mpv_render_param {
                type_: sys::mpv_render_param_type_MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        // SAFETY: `target` points to at least `STRIDE * FULL_H` writable bytes aligned to 64,
        // and every param points to a live local of the documented type.
        let err = unsafe { sys::mpv_render_context_render(self.render, params.as_mut_ptr()) };
        if err < 0 {
            return Err(Exit::Failed(format!(
                "mpv_render_context_render failed: {}",
                sys::mpv_error_str(err)
            )));
        }
        Ok(())
    }

    fn clear_wakeups(&self) {
        let mut state = self.shared.lock();
        state.mpv_wakeup = false;
        state.render_update = false;
    }

    /// Blocks until something happened since `clear_wakeups` (an mpv event or a render update),
    /// shutdown, or `deadline`.
    fn sleep(&self, deadline: Instant) -> Result<(), Exit> {
        let mut state = self.shared.lock();
        loop {
            if state.shutdown {
                return Err(Exit::Shutdown);
            }
            if state.mpv_wakeup || state.render_update {
                return Ok(());
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(());
            };
            state = self
                .shared
                .cond
                .wait_timeout(state, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Takes one event from mpv's queue without blocking. Also reports a pending shutdown, so
    /// busy loops that never sleep still stop promptly.
    fn next_event(&mut self) -> Option<Result<MpvEvent, Exit>> {
        if self.shared.lock().shutdown {
            return Some(Err(Exit::Shutdown));
        }
        Some(match self.mpv.wait_event(0.0)? {
            Ok(Event::FileLoaded) => Ok(MpvEvent::FileLoaded),
            Ok(Event::EndFile(_)) => {
                self.ended = true;
                Ok(MpvEvent::EndFile)
            }
            Ok(Event::Shutdown) => Err(Exit::Shutdown),
            Ok(Event::GetPropertyReply {
                reply_userdata: DURATION_REPLY,
                result: PropertyData::Double(duration),
                ..
            }) => {
                self.duration = Some(duration).filter(|d| d.is_finite() && *d > 0.0);
                Ok(MpvEvent::Other)
            }
            Ok(_) => Ok(MpvEvent::Other),
            // libmpv2 turns an END_FILE carrying an error into `Err`.
            Err(e) => {
                self.ended = true;
                Err(Exit::Failed(e.to_string()))
            }
        })
    }
}

/// The mpv events the worker cares about.
enum MpvEvent {
    FileLoaded,
    EndFile,
    Other,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp_image(ms: u64) -> Vec<u8> {
        let mut image = vec![0u8; STRIDE * FULL_H];
        for row in image.chunks_mut(STRIDE).skip(THUMB_H) {
            for x in 0..THUMB_W {
                if ms >> x & 1 == 1 {
                    row[x * 4..x * 4 + 3].fill(250);
                }
            }
        }
        image
    }

    #[test]
    fn stamp_round_trip() {
        for ms in [0, 1, 6000, 15_767, 3_599_967, (1 << 32) - 1] {
            assert_eq!(
                read_stamp(&stamp_image(ms), STRIDE),
                Some(ms as f64 / 1000.0)
            );
        }
        let mut blurred = stamp_image(6000);
        blurred[STRIDE * THUMB_H + 4 * 4] = 128;
        blurred[STRIDE * THUMB_H + 4 * 4 + 1] = 128;
        assert_eq!(read_stamp(&blurred, STRIDE), None);
        let mut mismatched = stamp_image(6000);
        mismatched[STRIDE * (FULL_H - 1)..STRIDE * (FULL_H - 1) + 3].fill(255);
        assert_eq!(read_stamp(&mismatched, STRIDE), None);
    }

    #[test]
    fn probe_picks_dense_for_long_gops() {
        let mut probe = GopProbe::default();
        assert_eq!(probe.push(0.0), None);
        assert_eq!(probe.push(20.0), None);
        assert_eq!(probe.push(40.0), None);
        assert_eq!(probe.finish(Some(60.0)), Mode::Dense);

        let mut probe = GopProbe::default();
        let verdicts: Vec<_> = [0.0, 6.0, 11.0, 15.8, 18.0, 22.0, 30.0, 35.0, 37.9]
            .into_iter()
            .map(|t| probe.push(t))
            .collect();
        assert_eq!(verdicts.last(), Some(&Some(Mode::Keyframes)));
        assert!(verdicts[..8].iter().all(Option::is_none));

        // A static film opening with x264's default keyint (250 frames at 23.976 fps).
        let mut probe = GopProbe::default();
        let verdict = (0..=8)
            .map(|i| probe.push(f64::from(i) * 250.0 / 23.976))
            .last()
            .flatten();
        assert_eq!(verdict, Some(Mode::Keyframes));
    }

    #[test]
    fn output_spaces_cuts_and_throttles_progress() {
        let events = std::cell::RefCell::new(Vec::new());
        let sink = |e| events.borrow_mut().push(e);
        let mut out = Output::new(&sink);
        for t in [0.5, 3.0, 4.0, 6.0] {
            out.cut(t);
        }
        out.progress(10.0, Some(100.0));
        out.progress(20.0, Some(100.0)); // throttled
        out.progress(5.0, None);
        out.finish();
        assert_eq!(
            events.into_inner(),
            vec![
                SceneEvent::Cut(3.0),
                SceneEvent::Cut(6.0),
                SceneEvent::Progress(0.1),
                SceneEvent::Progress(1.0),
                SceneEvent::Done,
            ]
        );
    }
}
