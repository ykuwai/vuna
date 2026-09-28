//! Seek-bar hover previews: a second, silent libmpv instance that decodes single frames on demand
//! and renders them into CPU memory with the software render API.
//!
//! Design (thumbfast-style):
//! - One libmpv core per file, created, used and destroyed on a single background thread. It runs
//!   paused, without audio or subtitles, and only ever seeks to keyframes.
//! - Frames are pulled through `MPV_RENDER_API_TYPE_SW` straight into a small RGB buffer, so the
//!   scale-down happens inside mpv's renderer and nothing touches the GPU.
//! - Requests are "latest wins": [`Thumbnailer::request`] only overwrites one slot and wakes the
//!   worker, so it can be called on every mouse move from the UI thread.
//! - A small cache keyed by the requested time (0.5 s buckets) makes repeated hovers instant.

use std::collections::VecDeque;
use std::ffi::{c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use libmpv2::Mpv;
use libmpv2::events::Event;
use libmpv2_sys as sys;
use tracing::{debug, warn};

/// How long to wait for mpv to finish a seek (decode the keyframe) before giving up.
const SEEK_TIMEOUT: Duration = Duration::from_secs(3);
/// After the seek finished, how long to wait for the frame to reach the renderer.
const FRAME_TIMEOUT: Duration = Duration::from_millis(500);
/// Number of cached request buckets (each holds one shared frame, ~230 KB at 320x180).
const CACHE_CAPACITY: usize = 64;
/// Cache granularity: requests are bucketed to 1 / `CACHE_BUCKETS_PER_SECOND` seconds.
const CACHE_BUCKETS_PER_SECOND: f64 = 2.0;
/// Pixel format requested from the software renderer: 4 bytes per pixel, R at the lowest address,
/// the 4th byte is undefined (we force it to 255).
const SW_FORMAT: &std::ffi::CStr = c"rgb0";
/// Alignment recommended by `render.h` for the SW pointer and stride.
const SW_ALIGN: usize = 64;

/// One decoded preview frame, tightly packed RGBA8 (alpha = 255).
#[derive(Debug, Clone)]
pub struct Thumbnail {
    /// The position that was requested, in seconds.
    pub requested: f64,
    /// The position of the frame actually decoded (nearest keyframe), in seconds.
    pub actual: f64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Decodes preview frames of one file on a background thread.
///
/// Dropping it stops and joins the thread (and destroys its mpv instance).
pub struct Thumbnailer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Thumbnailer {
    /// `width` is the output width in pixels; height follows the video's aspect ratio.
    /// `on_ready` is called on the background thread for every finished frame.
    ///
    /// This does not block: the file is opened on the background thread. Errors found there
    /// (unreadable file, no video track, mpv failure) are logged and simply produce no frames.
    pub fn new(
        path: &Path,
        width: u32,
        on_ready: impl Fn(Thumbnail) + Send + 'static,
    ) -> Result<Self, crate::Error> {
        if !(2..=8192).contains(&width) {
            return Err(crate::Error::Other(format!(
                "thumbnail width {width} is out of range (2..=8192)"
            )));
        }
        let path = path
            .to_str()
            .ok_or_else(|| {
                crate::Error::Other(format!("path is not valid UTF-8: {}", path.display()))
            })?
            .to_owned();

        let shared = Arc::new(Shared::default());
        let worker_shared = Arc::clone(&shared);
        let on_ready: Box<dyn Fn(Thumbnail) + Send> = Box::new(on_ready);
        let thread = std::thread::Builder::new()
            .name("vuna-thumbnail".into())
            .spawn(move || run(worker_shared, &path, width, on_ready))
            .map_err(|e| crate::Error::Other(format!("cannot spawn thumbnail thread: {e}")))?;

        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Asks for the frame at `time` seconds. Only the latest request matters: older pending
    /// requests are dropped, so calling this on every mouse move is fine.
    pub fn request(&self, time: f64) {
        if !time.is_finite() {
            return;
        }
        self.shared.signal(|s| s.pending = Some(time));
    }

    /// Duration of the file in seconds, once the background thread has opened it.
    pub fn duration(&self) -> Option<f64> {
        self.shared.lock().duration
    }
}

impl Drop for Thumbnailer {
    fn drop(&mut self) {
        self.shared.signal(|s| s.shutdown = true);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            warn!("thumbnail thread panicked");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// State shared between the UI thread, the worker and mpv's callbacks.

#[derive(Default)]
struct State {
    /// Latest wanted position; overwritten by every request.
    pending: Option<f64>,
    shutdown: bool,
    /// Set by mpv's wakeup callback: there may be new events in the queue.
    mpv_wakeup: bool,
    /// Set by the render update callback: `mpv_render_context_update` should be called.
    render_update: bool,
    duration: Option<f64>,
}

/// One mutex + condvar for every kind of wakeup, so the worker can sleep on all of them at once.
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    cond: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // Poisoning can only come from a panic while holding this short lock; the state stays
        // consistent, so keep going (this also runs inside mpv's C callbacks, which must not panic).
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

/// Why the worker stops.
enum Exit {
    Shutdown,
    Failed(String),
}

fn run(shared: Arc<Shared>, path: &str, width: u32, on_ready: Box<dyn Fn(Thumbnail) + Send>) {
    let started = Instant::now();
    let mut engine = match Engine::new(Arc::clone(&shared), width) {
        Ok(engine) => engine,
        Err(e) => {
            warn!("thumbnailer: cannot create mpv instance: {e}");
            return;
        }
    };
    let result = engine
        .open(path)
        .inspect(|()| debug!("thumbnailer: opened {path} in {:?}", started.elapsed()))
        .and_then(|()| engine.serve(&*on_ready));
    match result {
        Ok(()) | Err(Exit::Shutdown) => {}
        Err(Exit::Failed(e)) => debug!("thumbnailer: no previews for {path}: {e}"),
    }
    // `engine` drops here: render context first, then the mpv core.
}

/// A decoded frame as stored in the cache.
struct Frame {
    actual: f64,
    rgba: Vec<u8>,
}

/// LRU of request buckets. Buckets that land on the same keyframe share one `Frame`.
struct Cache {
    entries: VecDeque<(i64, Arc<Frame>)>,
}

impl Cache {
    fn bucket(time: f64) -> i64 {
        (time * CACHE_BUCKETS_PER_SECOND).round() as i64
    }

    fn get(&mut self, bucket: i64) -> Option<Arc<Frame>> {
        let i = self.entries.iter().position(|(b, _)| *b == bucket)?;
        let entry = self.entries.remove(i)?;
        let frame = Arc::clone(&entry.1);
        self.entries.push_back(entry);
        Some(frame)
    }

    fn insert(&mut self, bucket: i64, actual: f64, rgba: Vec<u8>) -> Arc<Frame> {
        let frame = self
            .entries
            .iter()
            .find(|(_, f)| (f.actual - actual).abs() < 1e-3)
            .map(|(_, f)| Arc::clone(f))
            .unwrap_or_else(|| Arc::new(Frame { actual, rgba }));
        self.entries.retain(|(b, _)| *b != bucket);
        if self.entries.len() >= CACHE_CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back((bucket, Arc::clone(&frame)));
        frame
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

/// The mpv core, its software render context and the frame buffer. Lives on the worker only.
struct Engine {
    // Drop order matters: `Drop::drop` frees `render` first, then the fields drop in order, so
    // the mpv core is destroyed before the `Shared` its callbacks point to.
    render: *mut sys::mpv_render_context,
    mpv: Mpv,
    shared: Arc<Shared>,
    width: u32,
    height: u32,
    /// Stride-padded rgb0 target, over-allocated so it can start at a 64-byte boundary.
    buffer: Vec<u8>,
    stride: usize,
    duration: Option<f64>,
    cache: Cache,
}

impl Drop for Engine {
    fn drop(&mut self) {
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
    fn new(shared: Arc<Shared>, width: u32) -> Result<Self, String> {
        let mpv = Mpv::with_initializer(|init| {
            // Required: without these the instance would play, make noise or show a window.
            for (name, value) in [
                ("vo", "libmpv"),
                ("pause", "yes"),
                ("aid", "no"),
                ("sid", "no"),
                ("keep-open", "always"),
                ("config", "no"),
                ("terminal", "no"),
            ] {
                init.set_option(name, value.to_owned())?;
            }
            // Speed and isolation tweaks; some depend on how libmpv was built, so failures are
            // only logged.
            for (name, value) in [
                ("audio-display", "no"),
                ("ao", "null"),
                ("sub-auto", "no"),
                ("audio-file-auto", "no"),
                ("hwdec", "no"),
                ("hr-seek", "no"),
                ("hr-seek-framedrop", "yes"),
                ("vd-lavc-skiploopfilter", "all"),
                ("vd-lavc-fast", "yes"),
                ("sw-fast", "yes"),
                ("video-timing-offset", "0"),
                ("cache", "no"),
                ("demuxer-readahead-secs", "0"),
                ("demuxer-max-bytes", "128KiB"),
                ("demuxer-max-back-bytes", "0"),
                ("ytdl", "no"),
                ("load-scripts", "no"),
                ("osc", "no"),
                ("osd-level", "0"),
                ("input-default-bindings", "no"),
                ("input-vo-keyboard", "no"),
                ("msg-level", "all=error"),
            ] {
                if let Err(e) = init.set_option(name, value.to_owned()) {
                    debug!("thumbnailer: option {name}={value} not supported: {e}");
                }
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;

        let shared_ptr = Arc::as_ptr(&shared) as *mut c_void;
        // SAFETY: the handle is valid; `shared` outlives it (see `Engine`'s drop order).
        unsafe { sys::mpv_set_wakeup_callback(mpv.ctx.as_ptr(), Some(on_mpv_wakeup), shared_ptr) };

        let mut engine = Self {
            render: ptr::null_mut(),
            mpv,
            shared,
            width,
            height: 0,
            buffer: Vec::new(),
            stride: 0,
            duration: None,
            cache: Cache {
                entries: VecDeque::with_capacity(CACHE_CAPACITY),
            },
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
            return Err(format!(
                "mpv_render_context_create(sw) failed: {}",
                sys::mpv_error_str(err)
            ));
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

    /// Loads the file and waits until its first frame is shown, which also tells us the size.
    fn open(&mut self, path: &str) -> Result<(), Exit> {
        self.mpv
            .command("loadfile", &[path])
            .map_err(|e| Exit::Failed(format!("loadfile: {e}")))?;

        loop {
            self.clear_wakeups();
            while let Some(event) = self.next_event() {
                match event? {
                    MpvEvent::FileLoaded => return self.after_load(),
                    MpvEvent::EndFile => {
                        return Err(Exit::Failed("mpv could not open the file".into()));
                    }
                    MpvEvent::PlaybackRestart | MpvEvent::Other => {}
                }
            }
            self.sleep(None, false)?;
        }
    }

    fn after_load(&mut self) -> Result<(), Exit> {
        let is_image = self
            .mpv
            .get_property::<bool>("current-tracks/video/image")
            .unwrap_or(false);
        let (Ok(w), Ok(h)) = (
            self.mpv.get_property::<i64>("current-tracks/video/demux-w"),
            self.mpv.get_property::<i64>("current-tracks/video/demux-h"),
        ) else {
            return Err(Exit::Failed("no video track".into()));
        };
        if is_image {
            return Err(Exit::Failed("the only video track is a still image".into()));
        }
        self.duration = self
            .mpv
            .get_property::<f64>("duration")
            .ok()
            .filter(|d| d.is_finite() && *d > 0.0);
        let duration = self.duration;
        self.shared.lock().duration = duration;

        // Provisional size from the container; refined below with the display size, which
        // includes the pixel aspect ratio and rotation but is only known after decoding.
        self.resize(w, h);
        if !self.settle()? {
            return Err(Exit::Failed("the first frame never arrived".into()));
        }
        if let (Ok(dw), Ok(dh)) = (
            self.mpv.get_property::<i64>("dwidth"),
            self.mpv.get_property::<i64>("dheight"),
        ) && self.resize(dw, dh)
        {
            // The first frame was rendered with the wrong aspect; don't cache it.
            return Ok(());
        }
        let actual = self.mpv.get_property::<f64>("time-pos").unwrap_or(0.0);
        let rgba = self.take_rgba();
        self.cache.insert(Cache::bucket(actual), actual, rgba);
        Ok(())
    }

    /// Sets the output size for a video of `w`x`h` display pixels. Returns true if it changed.
    fn resize(&mut self, w: i64, h: i64) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        let height =
            ((f64::from(self.width) * h as f64 / w as f64 / 2.0).round() as u32 * 2).clamp(2, 8192);
        if height == self.height {
            return false;
        }
        self.height = height;
        self.stride = (self.width as usize * 4).next_multiple_of(SW_ALIGN);
        self.buffer = vec![0; self.stride * height as usize + SW_ALIGN];
        self.cache.clear();
        true
    }

    /// Main loop: serves the latest request until shutdown.
    fn serve(&mut self, on_ready: &dyn Fn(Thumbnail)) -> Result<(), Exit> {
        loop {
            self.clear_wakeups();
            while let Some(event) = self.next_event() {
                // Nothing to do between requests, but keep the queue drained.
                event?;
            }
            let pending = {
                let mut state = self.shared.lock();
                if state.shutdown {
                    return Err(Exit::Shutdown);
                }
                state.pending.take()
            };
            match pending {
                Some(time) => {
                    if let Some(thumbnail) = self.thumbnail(time)? {
                        on_ready(thumbnail);
                    }
                }
                None => self.sleep(None, true)?,
            }
        }
    }

    /// Serves one request from the cache or by seeking. Only shutdown is an error; a failed
    /// frame is logged and skipped.
    fn thumbnail(&mut self, requested: f64) -> Result<Option<Thumbnail>, Exit> {
        let started = Instant::now();
        let target = requested.clamp(0.0, self.duration.unwrap_or(f64::MAX));
        let bucket = Cache::bucket(target);
        let frame = match self.cache.get(bucket) {
            Some(frame) => frame,
            None => match self.decode(target) {
                Ok(Some((actual, rgba))) => self.cache.insert(bucket, actual, rgba),
                Ok(None) => return Ok(None),
                Err(Exit::Shutdown) => return Err(Exit::Shutdown),
                Err(Exit::Failed(e)) => {
                    warn!("thumbnailer: frame at {target:.3}s failed: {e}");
                    return Ok(None);
                }
            },
        };
        debug!(
            "thumbnailer: {requested:.3}s -> {:.3}s in {:?}",
            frame.actual,
            started.elapsed()
        );
        Ok(Some(Thumbnail {
            requested,
            actual: frame.actual,
            width: self.width,
            height: self.height,
            rgba: frame.rgba.clone(),
        }))
    }

    /// Seeks to the keyframe near `target` and renders it. `Ok(None)` means mpv timed out.
    fn decode(&mut self, target: f64) -> Result<Option<(f64, Vec<u8>)>, Exit> {
        self.mpv
            .command("seek", &[&format!("{target:.3}"), "absolute+keyframes"])
            .map_err(|e| Exit::Failed(format!("seek: {e}")))?;
        if !self.settle()? {
            return Ok(None);
        }
        let actual = self.mpv.get_property::<f64>("time-pos").unwrap_or(target);
        Ok(Some((actual, self.take_rgba())))
    }

    /// After a load or seek: waits for `PLAYBACK_RESTART` and a frame rendered after it started.
    ///
    /// Both are handled in one loop because their order is not fixed, and the VO thread stalls
    /// (up to 200 ms) until a queued frame is rendered, so frames must be rendered as soon as they
    /// are announced. Returns false if the seek did not finish in time.
    fn settle(&mut self) -> Result<bool, Exit> {
        let seek_deadline = Instant::now() + SEEK_TIMEOUT;
        let mut restarted_at: Option<Instant> = None;
        let mut rendered = false;
        loop {
            self.clear_wakeups();
            while let Some(event) = self.next_event() {
                match event? {
                    MpvEvent::PlaybackRestart => {
                        restarted_at.get_or_insert_with(Instant::now);
                    }
                    MpvEvent::EndFile => return Err(Exit::Failed("playback ended".into())),
                    MpvEvent::FileLoaded | MpvEvent::Other => {}
                }
            }
            // SAFETY: valid render context, called from the only thread that renders.
            let flags = unsafe { sys::mpv_render_context_update(self.render) };
            if flags & u64::from(sys::mpv_render_update_flag_MPV_RENDER_UPDATE_FRAME) != 0 {
                self.render()?;
                rendered = true;
            }
            let deadline = match restarted_at {
                Some(_) if rendered => return Ok(true),
                Some(at) => (at + FRAME_TIMEOUT).min(seek_deadline),
                None => seek_deadline,
            };
            if Instant::now() >= deadline {
                if restarted_at.is_none() {
                    warn!("thumbnailer: seek did not finish within {SEEK_TIMEOUT:?}");
                    return Ok(false);
                }
                // The VO gave up waiting for us and moved the frame to "current"; rendering
                // without a new frame redraws exactly that one.
                debug!("thumbnailer: no frame announced after seek, redrawing the current one");
                self.render()?;
                return Ok(true);
            }
            self.sleep(Some(deadline), false)?;
        }
    }

    /// Renders the current video frame into `buffer`.
    fn render(&mut self) -> Result<(), Exit> {
        let offset = self.buffer.as_ptr().align_offset(SW_ALIGN);
        let target = self.buffer[offset..].as_mut_ptr();
        let mut size: [c_int; 2] = [self.width as c_int, self.height as c_int];
        let mut stride: usize = self.stride;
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
        // SAFETY: `target` points to at least `stride * height` writable bytes aligned to 64,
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

    /// Copies the rendered rgb0 buffer into tightly packed RGBA with opaque alpha.
    fn take_rgba(&self) -> Vec<u8> {
        let offset = self.buffer.as_ptr().align_offset(SW_ALIGN);
        let row_bytes = self.width as usize * 4;
        let mut rgba = Vec::with_capacity(row_bytes * self.height as usize);
        for row in self.buffer[offset..]
            .chunks(self.stride)
            .take(self.height as usize)
        {
            rgba.extend(
                row[..row_bytes]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|&[r, g, b, _]| [r, g, b, 255]),
            );
        }
        rgba
    }

    fn clear_wakeups(&self) {
        let mut state = self.shared.lock();
        state.mpv_wakeup = false;
        state.render_update = false;
    }

    /// Blocks until something happened since `clear_wakeups` (an mpv event, a render update, a
    /// request if `for_request`), shutdown, or `deadline`.
    fn sleep(&self, deadline: Option<Instant>, for_request: bool) -> Result<(), Exit> {
        let mut state = self.shared.lock();
        loop {
            if state.shutdown {
                return Err(Exit::Shutdown);
            }
            if state.mpv_wakeup || state.render_update || (for_request && state.pending.is_some()) {
                return Ok(());
            }
            state = match deadline {
                None => self
                    .shared
                    .cond
                    .wait(state)
                    .unwrap_or_else(|e| e.into_inner()),
                Some(deadline) => {
                    let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                        return Ok(());
                    };
                    self.shared
                        .cond
                        .wait_timeout(state, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                }
            };
        }
    }

    /// Takes one event from mpv's queue without blocking.
    fn next_event(&self) -> Option<Result<MpvEvent, Exit>> {
        Some(match self.mpv.wait_event(0.0)? {
            Ok(Event::FileLoaded) => Ok(MpvEvent::FileLoaded),
            Ok(Event::PlaybackRestart) => Ok(MpvEvent::PlaybackRestart),
            Ok(Event::EndFile(_)) => Ok(MpvEvent::EndFile),
            Ok(Event::Shutdown) => Err(Exit::Shutdown),
            Ok(_) => Ok(MpvEvent::Other),
            // libmpv2 turns an END_FILE carrying an error into `Err`.
            Err(e) => Err(Exit::Failed(e.to_string())),
        })
    }
}

/// The mpv events the worker cares about.
enum MpvEvent {
    FileLoaded,
    PlaybackRestart,
    EndFile,
    Other,
}
