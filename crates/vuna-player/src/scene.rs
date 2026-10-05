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
//!   except the B-frames no other frame refers to (skipping those that others refer to makes the
//!   pictures drift until the next keyframe), comparing neighbours; a cut counts only when the
//!   frame after it looks like it and not like the picture before. Several times slower; used only when needed.
//! - **Looking closer** (keyframe mode): where two keyframes differ or one is much darker than
//!   the other, the frames between them are decoded (`analysis::refine_windows`). That places a
//!   cut on its frame instead of at the next keyframe, finds cuts the encoder gave no keyframe, and
//!   finds the fades to black that fall between keyframes. The stretches are independent, so
//!   several are decoded at once (each with an mpv of its own) and their results are applied in
//!   time order, which gives the same chapters as one at a time. This is most of a scan's time,
//!   so the progress reports it (`KEYFRAME_SHARE`, `REFINE_END`) instead of stopping at the end of
//!   the keyframe pass.
//! - **Fades to black** break chapters: a stretch of black frames (`analysis::BlackTracker`) makes
//!   a chapter start where the picture comes back. The cuts that the fade itself produces (the
//!   picture moving while it fades, the new scene settling) merge into that start; see
//!   `fade_boundaries` and `plan_cuts`.
//! - Each frame is reduced to a 32x18 luma image plus a coarse RGB histogram; see
//!   `analysis::distance`.
//! - The worker runs at a lower CPU priority on Linux (mpv's threads inherit it), and keyframe
//!   mode decodes with a single thread, so a scan keeps the machine responsive.

use std::collections::VecDeque;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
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
use analysis::{
    BlackRun, BlackTracker, DenseCuts, FoundCut, Frame, GopProbe, Key, KeyframeCuts, Mode,
    REFINE_MAX_STRETCH, REFINE_TAIL, Sample, Window,
};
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
/// Cuts (and the pictures that judge them) this close to a black stretch (seconds) belong to its
/// fade: the fade out starts moving the picture and the fade in settles it, and neither is a
/// chapter of its own.
const FADE_NEAR: f64 = 3.0;
/// A cut found frame by frame is moved back to a keyframe at most this far (seconds) before it.
const SNAP_TO_KEYFRAME: f64 = 0.4;
/// A black stretch that starts before this (seconds) is the opening fade of the video.
const OPENING: f64 = 0.5;
/// Keyframe mode: how much of the progress the pass over the keyframes takes; the rest is the
/// closer look at the stretches (which takes longer the more there is to look at) up to
/// [`REFINE_END`], and the polishing after it.
const KEYFRAME_SHARE: f32 = 0.3;
const REFINE_END: f32 = 0.95;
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
    /// Candidate cuts (time, raw score): increasing in time and spaced.
    candidates: Vec<(f64, f32)>,
    samples: Vec<Sample>,
    /// Stretches of black frames (fades to and from black, black holds).
    blacks: Vec<BlackRun>,
    /// Keyframe mode: what the keyframes looked like, for finding what to look at closer.
    keys: Vec<Key>,
    /// The stretches between keyframes that were decoded frame by frame.
    looked_at: Vec<(f64, f64)>,
    /// Duration of the file, once known.
    duration: Option<f64>,
    cuts: usize,
    /// `VUNA_SCENE_TRACE`: log what the scan saw and decided (D-100).
    trace: bool,
    /// File name (no directories) for the trace.
    name: String,
    mode: Mode,
    started: Instant,
}

impl<'a> Output<'a> {
    fn new(on_event: &'a dyn Fn(SceneEvent)) -> Self {
        Self {
            on_event,
            last_progress: 0.0,
            last_progress_at: None,
            candidates: Vec::new(),
            samples: Vec::new(),
            blacks: Vec::new(),
            keys: Vec::new(),
            looked_at: Vec::new(),
            duration: None,
            cuts: 0,
            trace: false,
            name: String::new(),
            mode: Mode::Keyframes,
            started: Instant::now(),
        }
    }

    /// Forgets the candidates and pictures (the scan starts over in another mode).
    fn restart(&mut self) {
        self.candidates.clear();
        self.samples.clear();
        self.blacks.clear();
        self.keys.clear();
        self.looked_at.clear();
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

    /// Progress of a pass over the whole file, at `time` of `duration`; the keyframe pass of a
    /// scan that goes on to look closer only counts up to `share`.
    fn progress(&mut self, time: f64, duration: Option<f64>, share: f32) {
        self.duration = duration;
        let Some(duration) = duration else {
            return;
        };
        self.report(((time / duration) as f32).clamp(0.0, 1.0) * share);
    }

    /// Sends the progress (0 to 1) if it moved on and the last one is not too recent.
    fn report(&mut self, fraction: f32) {
        // 1.0 is reserved for `finish`.
        let fraction = fraction.clamp(0.0, 0.999);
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
        if time - self.candidates.last().map_or(0.0, |c| c.0) < MIN_CUT_SPACING {
            return;
        }
        self.candidates.push((time, score));
    }

    /// A cut the dense detector confirmed: the picture it starts is kept for judging it.
    fn cut_found(&mut self, found: FoundCut) {
        self.insert_sample(found.time, found.sig);
        self.cut(found.time, found.score);
    }

    /// A chosen candidate found to be exactly at `found`: it moves there, with its own score.
    fn move_candidate(&mut self, from: f64, found: FoundCut) {
        let Some(at) = self.candidates.iter().position(|c| c.0 == from) else {
            return;
        };
        // Not onto the previous candidate.
        if at > 0 && found.time - self.candidates[at - 1].0 < MIN_CUT_SPACING {
            return;
        }
        self.candidates[at].0 = found.time;
        self.insert_sample(found.time, found.sig);
    }

    /// Adds a picture in its place in time (unless there is one at that very time).
    fn insert_sample(&mut self, time: f64, sig: analysis::Signature) {
        let at = self.samples.partition_point(|s| s.time < time);
        if self.samples.get(at).is_none_or(|s| s.time > time) {
            self.samples.insert(at, Sample { time, sig });
        }
    }

    /// What a closer look at `start..end` found replaces what the keyframes said about it, when
    /// it found cuts; the black stretches are added in any case.
    fn apply_refined(&mut self, window: Window, found: Vec<FoundCut>, runs: Vec<BlackRun>) {
        let (start, end) = (window.start, window.end);
        self.looked_at.push((start, end));
        // Each keyframe candidate in the window is replaced by the strongest cut found frame by
        // frame before it (the frames decoded skip some frames, so a cut can show up a few frames
        // late: a keyframe the encoder put just before it is the exact moment). One with none
        // stays (a dissolve), unless the keyframes may have taken a fade for it. A cut found that
        // no keyframe was at is a candidate only if it is as strong as a cut the keyframes find.
        if !found.is_empty() || window.faded {
            let mut pool = found;
            let mut result: Vec<(f64, f32)> = Vec::new();
            let mut previous = start;
            let inside: Vec<(f64, f32)> = self
                .candidates
                .iter()
                .copied()
                .filter(|&(t, _)| t > start && t <= end)
                .collect();
            self.candidates.retain(|&(t, _)| t <= start || t > end);
            for (time, score) in inside {
                let best = pool
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.time > previous && f.time <= time + 0.05)
                    .max_by(|a, b| a.1.score.total_cmp(&b.1.score))
                    .map(|(i, _)| i);
                match best {
                    Some(i) => {
                        let f = pool.remove(i);
                        let at = if time - f.time < SNAP_TO_KEYFRAME {
                            time
                        } else {
                            f.time
                        };
                        self.insert_sample(at, f.sig);
                        result.push((at, f.score));
                    }
                    None if !window.faded => result.push((time, score)),
                    None => {}
                }
                previous = time;
            }
            for f in pool {
                if f.score >= KEYFRAME_THRESHOLD {
                    self.insert_sample(f.time, f.sig);
                    result.push((f.time, f.score));
                }
            }
            result.append(&mut self.candidates);
            result.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (time, score) in result {
                self.cut(time, score);
            }
        }
        self.blacks.extend(runs);
    }

    /// The duration to judge by: the file's, else where the last picture was.
    fn length(&self) -> f64 {
        self.duration
            .or_else(|| self.samples.last().map(|s| s.time))
            .unwrap_or(0.0)
    }

    /// Which candidates are chapter starts, with the reasoning.
    fn select(&self) -> (chapters::Selection, Plan, chapters::Policy) {
        let duration = self.length();
        let policy = chapters::Policy::for_duration(duration);
        let fades = fade_boundaries(&self.blacks, duration, policy.min_len);
        let judged = pictures_outside_fades(&self.samples, &fades);
        let times: Vec<f64> = self.candidates.iter().map(|c| c.0).collect();
        let plan = plan_cuts(&times, &fades);
        let selection =
            chapters::select_traced(&judged, &plan.cuts, &plan.forced, duration, policy);
        (selection, plan, policy)
    }

    fn finish(&mut self) {
        let duration = self.length();
        let (selection, plan, policy) = self.select();
        debug!(
            "scene detection: {} candidate cuts, {} fade boundaries, {} chapter starts ({policy:?})",
            self.candidates.len(),
            plan.forced.len(),
            selection.cuts.len()
        );
        if self.trace {
            self.log_trace(duration, policy, &selection, &plan);
        }
        for time in selection.cuts {
            self.cuts += 1;
            (self.on_event)(SceneEvent::Cut(time));
        }
        (self.on_event)(SceneEvent::Progress(1.0));
        (self.on_event)(SceneEvent::Done);
    }
}

/// The black stretches that are chapter breaks, each with the chapter start it makes: the first
/// picture after the black, where the next scene (or its fade in) begins. The opening fade from
/// black is not one (the video begins there anyway), nor is a fade at the very end (credits, the
/// end of the film).
fn fade_boundaries(runs: &[BlackRun], duration: f64, min_len: f64) -> Vec<BlackRun> {
    let mut sorted: Vec<BlackRun> = runs.to_vec();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut fades: Vec<BlackRun> = Vec::new();
    for run in sorted {
        let opening = run.start < OPENING;
        let closing = duration > 0.0 && duration - run.start < min_len;
        if opening || closing {
            continue;
        }
        // Black stretches closer than the minimum spacing are one fade.
        match fades.last_mut() {
            Some(last) if run.start - last.end < MIN_CUT_SPACING => {
                last.end = last.end.max(run.end);
            }
            _ => fades.push(run),
        }
    }
    fades
}

/// The pictures that judge cuts, without those of the fades: fading pictures are neither of the
/// scene they leave nor of the one they enter.
fn pictures_outside_fades(samples: &[Sample], fades: &[BlackRun]) -> Vec<Sample> {
    samples
        .iter()
        .filter(|s| {
            !fades
                .iter()
                .any(|f| s.time >= f.start - 1.0 && s.time < f.end + 1.5)
        })
        .cloned()
        .collect()
}

/// The cut candidates after the fades have taken their share.
#[derive(Debug, Default, PartialEq)]
struct Plan {
    /// Candidates and fade starts, increasing.
    cuts: Vec<f64>,
    /// The fade starts among `cuts`.
    forced: Vec<f64>,
    /// Candidates that were part of a fade: (time, the chapter start that took its place).
    absorbed: Vec<(f64, f64)>,
}

/// Cuts near a black stretch are the fade, so they merge into its chapter start.
fn plan_cuts(candidates: &[f64], fades: &[BlackRun]) -> Plan {
    let mut plan = Plan::default();
    for &time in candidates {
        match fades
            .iter()
            .find(|f| time >= f.start - FADE_NEAR && time <= f.end + FADE_NEAR)
        {
            Some(fade) => plan.absorbed.push((time, fade.end)),
            None => plan.cuts.push(time),
        }
    }
    for fade in fades {
        plan.forced.push(fade.end);
        plan.cuts.push(fade.end);
    }
    plan.cuts.sort_by(f64::total_cmp);
    plan
}

impl Output<'_> {
    /// Everything the scan decided, for `VUNA_SCENE_TRACE`.
    fn log_trace(
        &self,
        duration: f64,
        policy: chapters::Policy,
        selection: &chapters::Selection,
        plan: &Plan,
    ) {
        let name = &self.name;
        info!(
            "scene trace: {name} duration {duration:.1} s, mode {:?}, {} pictures kept, {} candidates, {} black stretches, {policy:?}",
            self.mode,
            self.samples.len(),
            self.candidates.len(),
            self.blacks.len()
        );
        for run in &self.blacks {
            info!(
                "scene trace: {name} black {:9.3} s to {:9.3} s",
                run.start, run.end
            );
        }
        for &(time, start) in &plan.absorbed {
            info!(
                "scene trace: {name} candidate {time:9.3} s is part of the fade, merged into {start:.3} s"
            );
        }
        for &(time, significance) in &selection.candidates {
            if plan.forced.contains(&time) {
                info!(
                    "scene trace: {name} fade boundary {time:9.3} s significance {significance:.3}"
                );
                continue;
            }
            let score = self
                .candidates
                .iter()
                .find(|c| c.0 == time)
                .map_or(0.0, |c| c.1);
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
        out.keys.push(Key {
            time: frame.time,
            mean: frame.mean,
            black: frame.black,
            score: cuts.last_score,
        });
        out.duration = engine.duration;
        if confirmed {
            out.progress(frame.time, engine.duration, KEYFRAME_SHARE);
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
    let duration = engine.duration;
    let shared = Arc::clone(engine.core.shared());
    drop(engine);
    debug!(
        "scene timing: keyframe pass done at {:?}",
        out.started.elapsed()
    );
    refine(&shared, path, duration, out)
}

/// Keyframe mode sees only the keyframes. Where they differ or darken, the frames in between are
/// decoded: that places a cut exactly and finds the fade to black the keyframes jumped over.
/// A stretch that cannot be read is left as the keyframes saw it.
fn refine(
    shared: &Arc<Shared>,
    path: &str,
    duration: Option<f64>,
    out: &mut Output,
) -> Result<(), Exit> {
    let duration = duration
        .or_else(|| out.keys.last().map(|k| k.time))
        .unwrap_or(0.0);
    let windows = analysis::refine_windows(&out.keys, duration);
    debug!(
        "scene detection: {} stretches to decode closer ({:.0} s)",
        windows.len(),
        windows.iter().map(|w| w.end - w.start).sum::<f64>()
    );
    let jobs: Vec<(f64, f64)> = windows.iter().map(|w| (w.start, w.end)).collect();
    let total: f64 = jobs.iter().map(|j| j.1 - j.0).sum();
    // Decoding is most of the time spent here; progress follows the seconds decoded.
    let mut decoded = 0.0;
    let stretches = decode_stretches(shared, path, &jobs, |_, seconds| {
        decoded += seconds;
        out.report(KEYFRAME_SHARE + (REFINE_END - KEYFRAME_SHARE) * (decoded / total) as f32);
    })?;
    // Applied in time order, whichever finished first.
    for (window, stretch) in windows.into_iter().zip(stretches) {
        if let Some((found, runs)) = stretch {
            out.apply_refined(window, found, runs);
        }
    }
    debug!("scene timing: refine done at {:?}", out.started.elapsed());
    let polished = polish(shared, path, out);
    debug!("scene timing: polish done at {:?}", out.started.elapsed());
    polished
}

/// What decoding one stretch found: the cuts and the black stretches.
type Stretch = (Vec<FoundCut>, Vec<BlackRun>);

/// Decodes the stretches `jobs` (start and end, seconds) of the file on several threads, each with
/// an mpv of its own, and returns what each found in the order of `jobs`; a stretch that cannot be
/// read gives `None`. `progressed` is told which stretch is done and its length.
fn decode_stretches(
    shared: &Arc<Shared>,
    path: &str,
    jobs: &[(f64, f64)],
    mut progressed: impl FnMut(usize, f64),
) -> Result<Vec<Option<Stretch>>, Exit> {
    let mut results: Vec<Option<Stretch>> = jobs.iter().map(|_| None).collect();
    let workers = stretch_workers().min(jobs.len());
    if workers == 0 {
        return Ok(results);
    }
    let own: Vec<Arc<Shared>> = (0..workers).map(|_| Arc::default()).collect();
    let next = AtomicUsize::new(0);
    let (next, stop) = (&next, &AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let mut outcome = Ok(());
    std::thread::scope(|scope| {
        for worker in &own {
            let tx = tx.clone();
            scope.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&(start, end)) = jobs.get(i) else {
                        break;
                    };
                    let result = decode_stretch(worker, path, start, end);
                    let failed = result.is_err();
                    if tx.send((i, result)).is_err() || failed {
                        break;
                    }
                }
            });
        }
        drop(tx);
        let mut waiting = jobs.len();
        while waiting > 0 && outcome.is_ok() {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok((i, result)) => {
                    waiting -= 1;
                    let (start, end) = jobs[i];
                    progressed(i, end - start);
                    match result {
                        Ok(stretch) => results[i] = Some(stretch),
                        Err(Exit::Shutdown) => outcome = Err(Exit::Shutdown),
                        Err(Exit::Failed(e)) => {
                            debug!("scene detection: stretch {start:.1}..{end:.1} s not read: {e}");
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if shared.lock().shutdown {
                outcome = Err(Exit::Shutdown);
            }
        }
        stop.store(true, Ordering::Relaxed);
        for worker in &own {
            worker.signal(|s| s.shutdown = true);
        }
    });
    outcome.map(|()| results)
}

/// How many stretches are decoded at once. Each decode uses a few threads of its own, and the
/// scan runs at a lower priority, so a handful of workers keep the machine responsive.
fn stretch_workers() -> usize {
    if let Some(n) = std::env::var("VUNA_SCENE_WORKERS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return n;
    }
    std::thread::available_parallelism().map_or(1, |n| (n.get() / 4).clamp(1, 4))
}

/// The chapter starts that were chosen but are only where a keyframe is (the stretches decoded
/// first had a budget): their stretches are decoded too, so that the chapter starts on the frame
/// of the cut and not at the next keyframe, which can be several seconds later. Only the time of
/// the chosen start moves; what else is a candidate stays, so the choice itself is not changed.
fn polish(shared: &Arc<Shared>, path: &str, out: &mut Output) -> Result<(), Exit> {
    let (selection, plan, _) = out.select();
    // (the chosen cut, the stretch before it)
    let mut jobs: Vec<(f64, (f64, f64))> = Vec::new();
    for &cut in &selection.cuts {
        let decoded = out.looked_at.iter().any(|&(s, e)| cut > s && cut <= e);
        if decoded || plan.forced.contains(&cut) {
            continue;
        }
        let Some(i) = out.keys.iter().position(|k| k.time == cut) else {
            continue;
        };
        let Some(before) = i.checked_sub(1).map(|j| out.keys[j].time) else {
            continue;
        };
        jobs.push((
            cut,
            (before.max(cut - REFINE_MAX_STRETCH), cut + REFINE_TAIL),
        ));
    }
    let stretches: Vec<(f64, f64)> = jobs.iter().map(|j| j.1).collect();
    let total: f64 = stretches.iter().map(|j| j.1 - j.0).sum();
    let mut decoded = 0.0;
    let found = decode_stretches(shared, path, &stretches, |_, seconds| {
        decoded += seconds;
        out.report(REFINE_END + (1.0 - REFINE_END) * (decoded / total) as f32);
    })?;
    for ((cut, (start, _)), stretch) in jobs.into_iter().zip(found) {
        // The strongest cut before the keyframe (at it or up to a stretch earlier).
        let best = stretch.and_then(|(found, _)| {
            found
                .into_iter()
                .filter(|f| f.time > start && f.time <= cut + 0.05)
                .max_by(|a, b| a.score.total_cmp(&b.score))
        });
        if let Some(best) = best {
            out.move_candidate(cut, best);
        }
    }
    Ok(())
}

/// Decodes `start..end` frame by frame (all but B-frames): the cuts and black stretches in it.
fn decode_stretch(
    shared: &Arc<Shared>,
    path: &str,
    start: f64,
    end: f64,
) -> Result<(Vec<FoundCut>, Vec<BlackRun>), Exit> {
    let mut engine = Engine::new(Arc::clone(shared), Mode::Dense)?;
    engine.open_range(path, Some((start, end)))?;
    let mut cuts = DenseCuts::default();
    let mut blacks = BlackTracker::default();
    let mut found = Vec::new();
    while let Some(frame) = engine.next_frame()? {
        blacks.push(frame.time, frame.black);
        found.extend(cuts.push(&frame));
    }
    Ok((found, blacks.finish()))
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
    let mut blacks = BlackTracker::default();
    while let Some(frame) = engine.next_frame()? {
        out.progress(frame.time, engine.duration, 1.0);
        blacks.push(frame.time, frame.black);
        out.sample(&frame, false);
        if let Some(found) = cuts.push(&frame) {
            out.cut_found(found);
        }
    }
    out.blacks = blacks.finish();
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

    fn run(start: f64, end: f64) -> BlackRun {
        BlackRun { start, end }
    }

    #[test]
    fn black_stretches_that_break_chapters() {
        let runs = [
            run(0.0, 1.0),     // the opening fade in
            run(100.0, 102.0), // a fade, a hold, a fade in
            run(103.0, 103.5), // another black stretch right after: the same fade
            run(300.0, 301.0),
            run(590.0, 592.0), // the closing fade: no chapter of a few seconds
        ];
        let fades = fade_boundaries(&runs, 600.0, 25.0);
        assert_eq!(fades, [run(100.0, 103.5), run(300.0, 301.0)]);
    }

    #[test]
    fn cuts_in_a_fade_merge_into_its_chapter_start() {
        let fades = [run(100.0, 102.0)];
        // The fade out moves the picture (98), the fade in settles it (104.5), then ordinary cuts.
        let plan = plan_cuts(&[50.0, 98.0, 104.5, 130.0], &fades);
        assert_eq!(plan.cuts, [50.0, 102.0, 130.0]);
        assert_eq!(plan.forced, [102.0]);
        assert_eq!(plan.absorbed, [(98.0, 102.0), (104.5, 102.0)]);
    }

    #[test]
    fn the_pictures_of_a_fade_do_not_judge_the_cuts() {
        let sample = |time: f64| Sample {
            time,
            sig: analysis::Signature::synthetic(0, 0.3),
        };
        let samples: Vec<Sample> = (95..110).map(|t| sample(f64::from(t))).collect();
        let kept = pictures_outside_fades(&samples, &[run(100.0, 102.0)]);
        let times: Vec<f64> = kept.iter().map(|s| s.time).collect();
        assert_eq!(
            times,
            [
                95.0, 96.0, 97.0, 98.0, 104.0, 105.0, 106.0, 107.0, 108.0, 109.0
            ]
        );
    }

    fn found(time: f64) -> FoundCut {
        FoundCut {
            time,
            score: 0.5,
            sig: analysis::Signature::synthetic(0, 0.3),
        }
    }

    fn output(candidates: &[f64]) -> Output<'static> {
        static SINK: fn(SceneEvent) = |_| {};
        let mut out = Output::new(&SINK);
        for &t in candidates {
            out.cut(t, 0.4);
        }
        out
    }

    fn times(out: &Output) -> Vec<f64> {
        out.candidates.iter().map(|c| c.0).collect()
    }

    #[test]
    fn a_closer_look_replaces_the_keyframe_cut_it_places_and_snaps_to_a_keyframe() {
        // The keyframe at 30 is a cut of its own; the look at 20..30.5 finds the one at 27.1
        // (the encoder had no keyframe there) and the one at 30.03 (a frame after the keyframe).
        let mut out = output(&[12.0, 30.0]);
        let window = Window {
            start: 20.0,
            end: 30.5,
            faded: false,
        };
        out.apply_refined(window, vec![found(27.1), found(30.03)], Vec::new());
        assert_eq!(times(&out), [12.0, 27.1, 30.0]);
        // Nothing found, no fade: the keyframes' word stands (a dissolve).
        let mut out = output(&[12.0, 30.0]);
        out.apply_refined(window, Vec::new(), Vec::new());
        assert_eq!(times(&out), [12.0, 30.0]);
    }

    #[test]
    fn a_fade_the_keyframes_took_for_a_cut_is_no_cut() {
        let mut out = output(&[10.4, 40.0]);
        let window = Window {
            start: 0.0,
            end: 10.9,
            faded: true,
        };
        out.apply_refined(window, Vec::new(), vec![run(0.0, 0.25)]);
        assert_eq!(times(&out), [40.0]);
        assert_eq!(out.blacks, [run(0.0, 0.25)]);
    }

    #[test]
    fn keyframe_pass_leaves_room_for_the_closer_look() {
        let events = std::cell::RefCell::new(Vec::new());
        let sink = |e| events.borrow_mut().push(e);
        let mut out = Output::new(&sink);
        out.progress(100.0, Some(100.0), KEYFRAME_SHARE);
        std::thread::sleep(PROGRESS_INTERVAL);
        out.report(REFINE_END);
        std::thread::sleep(PROGRESS_INTERVAL);
        // Never 1.0 before `finish`, and never back.
        out.report(5.0);
        out.report(0.1);
        assert_eq!(
            events.into_inner(),
            vec![
                SceneEvent::Progress(KEYFRAME_SHARE),
                SceneEvent::Progress(REFINE_END),
                SceneEvent::Progress(0.999),
            ]
        );
    }

    #[test]
    fn output_spaces_cuts_and_throttles_progress() {
        let events = std::cell::RefCell::new(Vec::new());
        let sink = |e| events.borrow_mut().push(e);
        let mut out = Output::new(&sink);
        for t in [0.5, 3.0, 4.0, 6.0] {
            out.cut(t, 0.5);
        }
        assert_eq!(out.candidates, [(3.0, 0.5), (6.0, 0.5)]);
        out.progress(10.0, Some(100.0), 1.0);
        out.progress(20.0, Some(100.0), 1.0); // throttled
        out.progress(5.0, None, 1.0);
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
