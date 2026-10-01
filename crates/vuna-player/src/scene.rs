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
use std::path::Path;
use std::ptr;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use libmpv2::Mpv;
use libmpv2::events::{Event, PropertyData};
use libmpv2_sys as sys;
use tracing::{debug, info, trace, warn};

mod analysis;
mod chapters;
mod engine;

use crate::Error;
use crate::sw_core::{Exit, SW_ALIGN, SwCore};
use analysis::{DenseCuts, Frame, GopProbe, KeyframeCuts, Mode, Sample};
use engine::Engine;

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
const STRIDE: usize = (THUMB_W * 4).next_multiple_of(SW_ALIGN);

/// Median keyframe gap (seconds) above which keyframes cannot mark cuts: switch to dense mode.
/// Well above x264/x265's default maximum (250 frames: 10.4 s at 24 fps), which a static opening
/// of a film can hit several times in a row.
const LONG_GOP: f64 = 15.0;
/// Keyframe gaps to look at before deciding between keyframe and dense mode.
const GOP_PROBE_GAPS: usize = 8;
/// Two candidate cuts are at least this far apart (seconds); flashes and flicker don't spam.
const MIN_CUT_SPACING: f64 = 2.0;
/// The pictures kept for judging the cuts are at least this far apart (seconds), the frames at
/// cuts excepted.
const SAMPLE_SPACING: f64 = 0.5;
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
const NICE: std::ffi::c_int = 10;

#[derive(Debug, Clone, PartialEq)]
pub enum SceneEvent {
    /// A scene (chapter) starts at this time (seconds). Emitted in increasing time order, at
    /// least 3 s apart and at least 3 s after the start of the file (0 s is never sent). They all
    /// arrive after the scan has read the whole file, right before `Progress(1.0)`: which cuts
    /// are chapters depends on the whole video (see `chapters`).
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

/// The owner only needs the shutdown flag.
type Shared = crate::sw_core::Shared<()>;

// ---------------------------------------------------------------------------------------------
// Worker thread.

fn run(shared: &Arc<Shared>, path: &str, on_event: &dyn Fn(SceneEvent)) {
    lower_thread_priority();
    let started = Instant::now();
    let mut out = Output::new(on_event);
    out.trace = std::env::var_os("VUNA_SCENE_TRACE").is_some_and(|v| v != "0");
    out.name = Path::new(path)
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    match scan(shared, path, &mut out) {
        Ok(()) => {
            out.finish();
            debug!(
                "scene detection: {path} scanned in {:?}, {} cuts",
                started.elapsed(),
                out.cuts
            );
        }
        Err(Exit::Shutdown) => debug!("scene detection: {path} cancelled"),
        Err(Exit::Failed(e)) => {
            debug!("scene detection: {path} failed: {e}");
            if out.trace {
                info!(
                    "scene trace: {} FAILED after {:?}: {e} (no chapters are sent, the video is not marked as scanned)",
                    out.name,
                    started.elapsed()
                );
            }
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

/// Collects what the scan sees and sends events to the owner: throttles progress, and at the end
/// turns the candidate cuts into chapters.
struct Output<'a> {
    on_event: &'a dyn Fn(SceneEvent),
    last_progress: f32,
    last_progress_at: Option<Instant>,
    /// Candidate cuts: increasing and spaced.
    candidates: Vec<f64>,
    /// The raw score of each candidate (for the trace).
    scores: Vec<f32>,
    samples: Vec<Sample>,
    /// Duration of the file, once known.
    duration: Option<f64>,
    cuts: usize,
    /// `VUNA_SCENE_TRACE`: log what the scan saw and decided (D-100).
    trace: bool,
    /// File name (no directories) for the trace.
    name: String,
    mode: Mode,
}

impl<'a> Output<'a> {
    fn new(on_event: &'a dyn Fn(SceneEvent)) -> Self {
        Self {
            on_event,
            last_progress: 0.0,
            last_progress_at: None,
            candidates: Vec::new(),
            scores: Vec::new(),
            samples: Vec::new(),
            duration: None,
            cuts: 0,
            trace: false,
            name: String::new(),
            mode: Mode::Keyframes,
        }
    }

    /// Forgets the candidates and pictures (the scan starts over in another mode).
    fn restart(&mut self) {
        self.candidates.clear();
        self.scores.clear();
        self.samples.clear();
    }

    /// Keeps the picture of a frame for judging the cuts; always at a cut.
    fn sample(&mut self, frame: &Frame, cut: bool) {
        if cut
            || self
                .samples
                .last()
                .is_none_or(|last| frame.time - last.time >= SAMPLE_SPACING)
        {
            self.samples.push(Sample {
                time: frame.time,
                sig: frame.sig.clone(),
            });
        }
    }

    fn progress(&mut self, time: f64, duration: Option<f64>) {
        self.duration = duration;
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

    fn cut(&mut self, time: f64, score: f32) {
        if time - self.candidates.last().copied().unwrap_or(0.0) < MIN_CUT_SPACING {
            return;
        }
        self.candidates.push(time);
        self.scores.push(score);
    }

    fn finish(&mut self) {
        let duration = self
            .duration
            .or_else(|| self.samples.last().map(|s| s.time))
            .unwrap_or(0.0);
        let policy = chapters::Policy::for_duration(duration);
        let selection = chapters::select_traced(&self.samples, &self.candidates, duration, policy);
        debug!(
            "scene detection: {} candidate cuts, {} chapter starts ({policy:?})",
            self.candidates.len(),
            selection.cuts.len()
        );
        if self.trace {
            self.log_trace(duration, policy, &selection);
        }
        for time in selection.cuts {
            self.cuts += 1;
            (self.on_event)(SceneEvent::Cut(time));
        }
        (self.on_event)(SceneEvent::Progress(1.0));
        (self.on_event)(SceneEvent::Done);
    }
}

impl Output<'_> {
    /// Everything the scan decided, for `VUNA_SCENE_TRACE`.
    fn log_trace(&self, duration: f64, policy: chapters::Policy, selection: &chapters::Selection) {
        let name = &self.name;
        info!(
            "scene trace: {name} duration {duration:.1} s, mode {:?}, {} pictures kept, {} candidates, {policy:?}",
            self.mode,
            self.samples.len(),
            self.candidates.len()
        );
        for (&score, &(time, significance)) in self.scores.iter().zip(&selection.candidates) {
            info!(
                "scene trace: {name} candidate {time:9.3} s raw score {score:.3} significance {significance:.3}"
            );
        }
        if let Some(floor) = selection.outstanding {
            info!(
                "scene trace: {name} more candidates than the budget, outstanding floor {floor:.3}"
            );
        }
        for step in &selection.steps {
            info!(
                "scene trace: {name} [{}] dropped {:9.3} s significance {:.3} ({})",
                step.pass,
                step.time,
                step.significance,
                step.reason.describe()
            );
        }
        let times: Vec<String> = selection.cuts.iter().map(|t| format!("{t:.3}")).collect();
        info!(
            "scene trace: {name} result of the {} pass, {} chapter starts after 0: [{}]",
            selection.pass,
            selection.cuts.len(),
            times.join(", ")
        );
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
        out.sample(&frame, cut.is_some());
        out.duration = engine.duration;
        if confirmed {
            out.progress(frame.time, engine.duration);
            cut.into_iter()
                .for_each(|(time, score)| out.cut(time, score));
            continue;
        }
        held.extend(cut);
        match probe.push(frame.time) {
            Some(Mode::Keyframes) => {
                confirmed = true;
                held.drain(..)
                    .for_each(|(time, score)| out.cut(time, score));
            }
            Some(Mode::Dense) => return scan_dense(engine, path, out),
            None => {}
        }
    }
    if !confirmed && probe.finish(engine.duration) == Mode::Dense {
        return scan_dense(engine, path, out);
    }
    held.into_iter()
        .for_each(|(time, score)| out.cut(time, score));
    Ok(())
}

fn scan_dense(keyframe_engine: Engine, path: &str, out: &mut Output) -> Result<(), Exit> {
    debug!("scene detection: keyframes are sparse, decoding all frames of {path}");
    let shared = Arc::clone(keyframe_engine.core.shared());
    drop(keyframe_engine);
    out.restart();
    out.mode = Mode::Dense;
    let mut engine = Engine::new(shared, Mode::Dense)?;
    engine.open(path)?;
    let mut cuts = DenseCuts::default();
    while let Some(frame) = engine.next_frame()? {
        out.progress(frame.time, engine.duration);
        let cut = cuts.push(&frame);
        out.sample(&frame, cut.is_some());
        if let Some((time, score)) = cut {
            out.cut(time, score);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::analysis::read_stamp;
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
            out.cut(t, 0.5);
        }
        assert_eq!(out.candidates, [3.0, 6.0]);
        out.progress(10.0, Some(100.0));
        out.progress(20.0, Some(100.0)); // throttled
        out.progress(5.0, None);
        // Candidates with no picture to judge them by are not chapters.
        out.finish();
        assert_eq!(
            events.into_inner(),
            vec![
                SceneEvent::Progress(0.1),
                SceneEvent::Progress(1.0),
                SceneEvent::Done,
            ]
        );
    }
}
