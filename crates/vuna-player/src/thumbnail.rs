//! Seek-bar hover previews: a second, silent libmpv instance that decodes single frames on demand
//! and renders them into CPU memory with the software render API.
//!
//! Design (thumbfast-style):
//! - One libmpv core per file, created, used and destroyed on a single background thread. It runs
//!   paused, without audio or subtitles, and seeks to keyframes; only when the keyframe is more
//!   than [`MAX_KEYFRAME_DISTANCE`] away from the wanted time is the frame there decoded.
//! - Frames are pulled through `MPV_RENDER_API_TYPE_SW` straight into a small RGB buffer, so the
//!   scale-down happens inside mpv's renderer and nothing touches the GPU.
//! - Requests are "latest wins": [`Thumbnailer::request`] only overwrites one slot and wakes the
//!   worker, so it can be called on every mouse move from the UI thread.
//! - A small cache keyed by the requested time (0.5 s buckets) makes repeated hovers instant.

mod cache;

use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::mpv::Event;
use crate::mpv::Mpv;
use tracing::{debug, warn};

use crate::orientation::Orientation;
use crate::sw_core::{Exit, SwCore};
use cache::Cache;

/// How long to wait for mpv to finish a seek (decode the keyframe) before giving up.
const SEEK_TIMEOUT: Duration = Duration::from_secs(3);
/// After the seek finished, how long to wait for the frame to reach the renderer.
const FRAME_TIMEOUT: Duration = Duration::from_millis(500);
/// A keyframe further than this from the wanted time does not stand in for it: the frame at that
/// time is decoded instead. In a file whose keyframes are far apart (a screen recording, a long
/// GOP export) the keyframe before would otherwise be the picture for every place up to the next
/// one, and the preview would differ from where a click on the bar goes.
const MAX_KEYFRAME_DISTANCE: f64 = 2.0;
/// One decoded preview frame, tightly packed RGBA8 (alpha = 255).
#[derive(Debug, Clone)]
pub struct Thumbnail {
    /// The position that was requested, in seconds.
    pub requested: f64,
    /// The position of the frame actually decoded (the nearest keyframe, or the requested time
    /// when that keyframe is far from it), in seconds.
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
        self.ask(time, false);
    }

    /// Like [`Thumbnailer::request`], but the frame is the one at `time`, not the keyframe before
    /// it: slower, and never taken from or put in the cache. For a frame that has to show the
    /// moment itself (a keyframe may lie in the shot before it).
    pub fn request_exact(&self, time: f64) {
        self.ask(time, true);
    }

    fn ask(&self, time: f64, exact: bool) {
        if !time.is_finite() {
            return;
        }
        self.shared
            .signal(|s| s.user.pending = Some(Pending { time, exact }));
    }

    /// Duration of the file in seconds, once the background thread has opened it.
    pub fn duration(&self) -> Option<f64> {
        self.shared.lock().user.duration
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

/// What the owner and the worker exchange besides the common wakeup flags.
#[derive(Default)]
struct Requests {
    /// Latest wanted position; overwritten by every request.
    pending: Option<Pending>,
    duration: Option<f64>,
}

#[derive(Clone, Copy)]
struct Pending {
    time: f64,
    exact: bool,
}

type Shared = crate::sw_core::Shared<Requests>;

// ---------------------------------------------------------------------------------------------
// Worker thread.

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

/// The silent mpv core and its software renderer, plus the cache of decoded frames.
struct Engine {
    core: SwCore<Requests>,
    /// Width of the pictures handed out; the render target's own size depends on `orientation`.
    width: u32,
    /// The file's rotation, which mpv is told to leave alone (see `Engine::new`): the frames are
    /// rendered as decoded and turned upright in `take_rgba`.
    orientation: Orientation,
    duration: Option<f64>,
    cache: Cache,
    deinterlace: crate::AutoDeinterlace,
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
                // libmpv 0.37's software renderer aborts the process on a frame rotated by 90 or
                // 270 degrees (D-103), so the rotation is applied here instead.
                ("video-rotate", "no"),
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

        let core = SwCore::new(mpv, shared, width, 0)?;
        Ok(Self {
            core,
            width,
            orientation: Orientation::default(),
            duration: None,
            cache: Cache::new(),
            deinterlace: crate::AutoDeinterlace::new(crate::AutoDeinterlace::allowed_by_env()),
        })
    }

    /// Loads the file and waits until its first frame is shown, which also tells us the size.
    fn open(&mut self, path: &str) -> Result<(), Exit> {
        // Footage flagged interlaced is loaded a second time, now deinterlaced (`after_load`).
        if self.load(path, false)? {
            self.load(path, true)?;
        }
        Ok(())
    }

    /// One `loadfile`; true if the file has to be loaded again (see `after_load`). `replacing`:
    /// the file being replaced ends first, which is not a failure.
    fn load(&mut self, path: &str, replacing: bool) -> Result<bool, Exit> {
        let mut ignore_end = replacing;
        self.core
            .mpv
            .command("loadfile", &[path])
            .map_err(|e| Exit::Failed(format!("loadfile: {e}")))?;

        loop {
            self.core.clear_wakeups();
            while let Some(event) = self.next_event() {
                match event? {
                    MpvEvent::FileLoaded => return self.after_load(),
                    MpvEvent::EndFile if ignore_end => ignore_end = false,
                    MpvEvent::EndFile => {
                        return Err(Exit::Failed("mpv could not open the file".into()));
                    }
                    MpvEvent::PlaybackRestart | MpvEvent::Other => {}
                }
            }
            self.core.sleep(None, |_| false)?;
        }
    }

    /// Returns true when the frames turned out to be interlaced and the deinterlacer was just
    /// switched on: the fast decode flag (`vd-lavc-fast`) keeps the deinterlacer from working, and
    /// a decoder only reads it when it starts, so the caller loads the file again.
    fn after_load(&mut self) -> Result<bool, Exit> {
        let is_image = self
            .core
            .mpv
            .get_property::<bool>("current-tracks/video/image")
            .unwrap_or(false);
        let (Ok(w), Ok(h)) = (
            self.core
                .mpv
                .get_property::<i64>("current-tracks/video/demux-w"),
            self.core
                .mpv
                .get_property::<i64>("current-tracks/video/demux-h"),
        ) else {
            return Err(Exit::Failed("no video track".into()));
        };
        if is_image {
            return Err(Exit::Failed("the only video track is a still image".into()));
        }
        self.duration = self
            .core
            .mpv
            .get_property::<f64>("duration")
            .ok()
            .filter(|d| d.is_finite() && *d > 0.0);
        let duration = self.duration;
        self.core.shared().lock().user.duration = duration;

        // Provisional size from the container; refined below with the display size, which
        // includes the pixel aspect ratio but is only known after decoding.
        self.orientation = Orientation::default();
        self.resize(w, h);
        if !self.settle()? {
            return Err(Exit::Failed("the first frame never arrived".into()));
        }
        let switched_on = self.deinterlace.frame_shown(&self.core.mpv);
        if switched_on && let Err(e) = self.core.mpv.set_property("vd-lavc-fast", "no") {
            debug!("thumbnailer: vd-lavc-fast not switched off: {e}");
        }
        self.orientation = Orientation::of_video_track(&self.core.mpv);
        if let (Ok(dw), Ok(dh)) = (
            self.core.mpv.get_property::<i64>("dwidth"),
            self.core.mpv.get_property::<i64>("dheight"),
        ) && self.resize(dw, dh)
        {
            // The first frame was rendered with the wrong aspect; don't cache it.
            return Ok(switched_on);
        }
        if switched_on {
            // The first frame was decoded combed.
            return Ok(true);
        }
        let actual = self.core.mpv.get_property::<f64>("time-pos").unwrap_or(0.0);
        let rgba = self.take_rgba();
        self.cache.insert(Cache::bucket(actual), actual, rgba);
        Ok(false)
    }

    /// Sets the output size for a video of `w`x`h` pixels as decoded, with the pixel aspect ratio
    /// applied but not the rotation. Returns true if it changed.
    fn resize(&mut self, w: i64, h: i64) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        let (shown_w, shown_h) = self.orientation.size(w as u32, h as u32);
        let height = ((f64::from(self.width) * f64::from(shown_h) / f64::from(shown_w) / 2.0)
            .round() as u32
            * 2)
        .clamp(2, 8192);
        // The render target is the picture before it is turned.
        let (target_w, target_h) = self.orientation.size(self.width, height);
        if (target_w, target_h) == (self.core.width(), self.core.height()) {
            return false;
        }
        self.core.resize(target_w, target_h);
        self.cache.clear();
        true
    }

    /// The size of the pictures handed out.
    fn output_size(&self) -> (u32, u32) {
        self.orientation.size(self.core.width(), self.core.height())
    }

    /// Main loop: serves the latest request until shutdown.
    fn serve(&mut self, on_ready: &dyn Fn(Thumbnail)) -> Result<(), Exit> {
        loop {
            self.core.clear_wakeups();
            while let Some(event) = self.next_event() {
                // Nothing to do between requests, but keep the queue drained.
                event?;
            }
            let pending = {
                let mut state = self.core.shared().lock();
                if state.shutdown {
                    return Err(Exit::Shutdown);
                }
                state.user.pending.take()
            };
            match pending {
                Some(Pending { time, exact }) => {
                    if let Some(thumbnail) = self.thumbnail(time, exact)? {
                        on_ready(thumbnail);
                    }
                }
                None => self.core.sleep(None, |s| s.user.pending.is_some())?,
            }
        }
    }

    /// Serves one request from the cache or by seeking. Only shutdown is an error; a failed
    /// frame is logged and skipped.
    fn thumbnail(&mut self, requested: f64, exact: bool) -> Result<Option<Thumbnail>, Exit> {
        let started = Instant::now();
        let target = requested.clamp(0.0, self.last_time());
        let bucket = Cache::bucket(target);
        let cached = if exact { None } else { self.cache.get(bucket) };
        let frame = match cached {
            Some(frame) => frame,
            None => match self.decode(target, exact) {
                Ok(Some((actual, rgba))) if exact => Arc::new(cache::Frame { actual, rgba }),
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
        let (width, height) = self.output_size();
        Ok(Some(Thumbnail {
            requested,
            actual: frame.actual,
            width,
            height,
            rgba: frame.rgba.clone(),
        }))
    }

    /// The latest time a picture is taken from: the end of the file, or with the deinterlacer on,
    /// a tenth of a second before it (two frames or more at the rates of interlaced video). mpv
    /// shows the last frame of a file as it was decoded, both fields woven, since the
    /// deinterlacer has no field after it to work with (D-080). A fixed time, because the frame
    /// rate is not to be had here: a DV file's container says 60000 and the filter's output is
    /// twice the source.
    fn last_time(&self) -> f64 {
        match self.duration {
            Some(duration) if self.deinterlace.is_on() => (duration - 0.1).max(0.0),
            Some(duration) => duration,
            None => f64::MAX,
        }
    }

    /// Seeks to the keyframe near `target` and renders it, or to `target` itself when `exact` or
    /// when that keyframe is too far away. `Ok(None)` means mpv timed out.
    fn decode(&mut self, target: f64, exact: bool) -> Result<Option<(f64, Vec<u8>)>, Exit> {
        let flags = if exact {
            "absolute+exact"
        } else {
            "absolute+keyframes"
        };
        self.core
            .mpv
            .command("seek", &[&format!("{target:.3}"), flags])
            .map_err(|e| Exit::Failed(format!("seek: {e}")))?;
        if !self.settle()? {
            return Ok(None);
        }
        let actual = self
            .core
            .mpv
            .get_property::<f64>("time-pos")
            .unwrap_or(target);
        let keyframe = (actual, self.take_rgba());
        if exact || (actual - target).abs() <= MAX_KEYFRAME_DISTANCE {
            return Ok(Some(keyframe));
        }
        // The keyframe is from another moment: decode on to the wanted one. Should that fail,
        // the keyframe is still better than no picture.
        match self.decode(target, true) {
            Ok(Some(frame)) => Ok(Some(frame)),
            Err(Exit::Shutdown) => Err(Exit::Shutdown),
            Ok(None) | Err(Exit::Failed(_)) => Ok(Some(keyframe)),
        }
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
            self.core.clear_wakeups();
            while let Some(event) = self.next_event() {
                match event? {
                    MpvEvent::PlaybackRestart => {
                        restarted_at.get_or_insert_with(Instant::now);
                    }
                    MpvEvent::EndFile => return Err(Exit::Failed("playback ended".into())),
                    MpvEvent::FileLoaded | MpvEvent::Other => {}
                }
            }
            if self.core.frame_ready() {
                self.core.render()?;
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
                self.core.render()?;
                return Ok(true);
            }
            self.core.sleep(Some(deadline), |_| false)?;
        }
    }

    /// Copies the rendered rgb0 buffer into tightly packed RGBA with opaque alpha.
    fn take_rgba(&self) -> Vec<u8> {
        let row_bytes = self.core.width() as usize * 4;
        let mut rgba = Vec::with_capacity(row_bytes * self.core.height() as usize);
        for row in self
            .core
            .image()
            .chunks(self.core.stride())
            .take(self.core.height() as usize)
        {
            rgba.extend(
                row[..row_bytes]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|&[r, g, b, _]| [r, g, b, 255]),
            );
        }
        if self.orientation.is_identity() {
            return rgba;
        }
        self.orientation
            .apply(&rgba, self.core.width(), self.core.height())
            .0
    }

    /// Takes one event from mpv's queue without blocking.
    fn next_event(&self) -> Option<Result<MpvEvent, Exit>> {
        Some(match self.core.mpv.wait_event(0.0)? {
            Ok(Event::FileLoaded) => Ok(MpvEvent::FileLoaded),
            Ok(Event::PlaybackRestart) => Ok(MpvEvent::PlaybackRestart),
            Ok(Event::EndFile(_)) => Ok(MpvEvent::EndFile),
            Ok(Event::Shutdown) => Err(Exit::Shutdown),
            Ok(_) => Ok(MpvEvent::Other),
            // `wait_event` turns an END_FILE carrying an error into `Err`.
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
