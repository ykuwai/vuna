//! One playback session: an mpv instance driven by [`PlayerCommand`]s, publishing [`PlayerState`].

mod props;
mod steps;

use crate::Error;
use libmpv2::events::{Event, PropertyData};
use libmpv2::{Format, Mpv};
use props::{apply_property, lang_matches};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use steps::{Step, StepQueue, back_target};
use vuna_core::command::step_speed;
use vuna_core::seek_end::{self, Landing};
use vuna_core::sync::{AbLoop, DELAY_LIMIT, SyncInfo, stepped};
use vuna_core::{PlayerCommand, PlayerState, SeekTarget, TrackKind, TrackSelection};

/// Properties mirrored into [`PlayerState`]. The index is the observe id.
const OBSERVED: &[(&str, Format)] = &[
    ("time-pos", Format::Double),
    ("duration", Format::Double),
    ("pause", Format::Flag),
    ("speed", Format::Double),
    ("volume", Format::Double),
    ("mute", Format::Flag),
    ("sub-visibility", Format::Flag),
    ("eof-reached", Format::Flag),
    ("track-list", Format::String),
    ("chapter-list", Format::String),
    ("media-title", Format::String),
    ("path", Format::String),
    ("dwidth", Format::Int64),
    ("dheight", Format::Int64),
    // Not part of `PlayerState`: see `Player::is_idle`.
    ("idle-active", Format::Flag),
    // Kept in `Shared::sync`, not in `PlayerState`.
    ("ab-loop-a", Format::String),
    ("ab-loop-b", Format::String),
    ("sub-delay", Format::Double),
    ("audio-delay", Format::Double),
];

/// How to load a file: from where, paused or playing, which tracks. Track choices are per-file
/// options, so they don't carry over to the next file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenOptions {
    /// Seconds; `None` (or 0) starts at the beginning.
    pub start: Option<f64>,
    pub paused: bool,
    /// `None`: mpv's choice; `Some(None)`: off; `Some(Some(id))`: that track.
    pub audio: Option<Option<i64>>,
    /// As `audio`.
    pub subtitle: Option<Option<i64>>,
}

pub struct Player {
    /// Async commands go through this handle, the one the event thread reads. mpv queues a reply
    /// event for every async command on the handle that sent it, and refuses further async
    /// commands (`MPV_ERROR_EVENT_QUEUE_FULL`) once about a thousand replies are unread. Sent on
    /// the main handle, whose queue nothing reads, pause/seek/volume would stop working after a
    /// while. Declared before `mpv` so it is released first, as the event thread's own handle
    /// used to be.
    commands: Arc<Mpv>,
    mpv: Arc<Mpv>,
    shared: Arc<Shared>,
    events: Option<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<PlayerState>,
    /// The `libmpv` video output can only start once a render context exists, so an `Open`
    /// that arrives earlier waits here.
    pending_open: Mutex<Option<(String, OpenOptions)>>,
    renderer_attached: AtomicBool,
    /// No file is loaded (mpv's `idle-active`).
    idle: AtomicBool,
    /// Frame steps in flight, see [`steps`].
    steps: Mutex<StepQueue>,
    shutdown: AtomicBool,
    /// A user seek ran into the end and the video waits there (see `seek_end`).
    end_hold: Mutex<Option<EndHold>>,
    /// Settings, "Stop at the end of a video": off, a seek runs into the end like any other.
    stop_at_end: AtomicBool,
    /// Counts the times a video was held at its end, so a poller notices a new one.
    end_holds: AtomicU64,
    /// A seek bar press is on: whether the video plays on when it is let go.
    scrub_resume: Mutex<Option<bool>>,
    /// How the last load went, see [`LoadFailure`].
    load: Mutex<LoadState>,
    /// The A-B repeat and the delays.
    sync: Mutex<SyncInfo>,
    on_change: Box<dyn Fn() + Send + Sync>,
}

/// mpv could not open the file it was given (its `end-file` event carried an error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadFailure {
    /// The path the load was asked for.
    pub path: String,
    /// mpv's error code (`MPV_ERROR_*`): -13 loading failed, -17 unknown format, -16 nothing to
    /// play.
    pub code: i32,
}

#[derive(Default)]
struct LoadState {
    /// The path of the load in flight or the last one.
    requested: Option<String>,
    /// Between `start-file` and `file-loaded` (or the failure).
    loading: bool,
    failure: Option<LoadFailure>,
}

/// A video stopped just before its end by a seek.
struct EndHold {
    /// It was playing before the seek: seeking back plays it on.
    was_playing: bool,
    /// The hold began.
    began: Instant,
    /// The hold began, or a forward press last arrived.
    last: Instant,
}

/// Whether a seek bar press lets the video play on when let go: it was playing, or it waited
/// at its end after playing (`held`).
fn scrub_resume_decision(paused: bool, eof: bool, held: Option<bool>) -> bool {
    held.unwrap_or(!paused && !eof)
}

impl Player {
    /// `on_change` runs on a background thread whenever the state changed; it should only
    /// schedule a UI refresh.
    pub fn new(on_change: impl Fn() + Send + Sync + 'static) -> Result<Self, Error> {
        Self::with_deinterlace(on_change, crate::AutoDeinterlace::allowed_by_env())
    }

    /// As [`Player::new`]; `deinterlace` false never deinterlaces (tests compare the two).
    fn with_deinterlace(
        on_change: impl Fn() + Send + Sync + 'static,
        deinterlace: bool,
    ) -> Result<Self, Error> {
        let mpv = Mpv::with_initializer(|init| {
            // Required: without these vuna does not work as designed.
            init.set_property("vo", "libmpv")?;
            init.set_property("keep-open", "yes")?;
            init.set_property("input-default-bindings", "no")?;
            init.set_property("osc", "no")?;
            init.set_property("ytdl", "no")?;
            init.set_property("config", "no")?;
            // Nice to have: a libmpv that rejects one of these still plays, so only warn.
            // `high-quality` is mpv 0.37's name for the deprecated `gpu-hq` alias.
            if let Err(e) = init.set_property("profile", "high-quality") {
                tracing::debug!("mpv profile high-quality unavailable ({e}), trying gpu-hq");
                set_optional(&init, "profile", "gpu-hq");
            }
            set_optional(&init, "hwdec", "auto-safe");
            set_optional(&init, "sub-auto", "fuzzy");
            set_optional(&init, "volume-max", 100);
            // Debug switch: `VUNA_MPV_LOG=<file>` makes mpv write its log there.
            if let Ok(path) = std::env::var("VUNA_MPV_LOG") {
                set_optional(&init, "log-file", path.as_str());
            }
            Ok(())
        })?;
        let mpv = Arc::new(mpv);
        let shared = Arc::new(Shared {
            state: Mutex::new(PlayerState {
                speed: 1.0,
                volume: 100.0,
                subtitle_visible: true,
                ..PlayerState::default()
            }),
            pending_open: Mutex::new(None),
            renderer_attached: AtomicBool::new(false),
            idle: AtomicBool::new(true),
            steps: Mutex::new(StepQueue::default()),
            shutdown: AtomicBool::new(false),
            end_hold: Mutex::new(None),
            stop_at_end: AtomicBool::new(true),
            end_holds: AtomicU64::new(0),
            scrub_resume: Mutex::new(None),
            load: Mutex::new(LoadState::default()),
            sync: Mutex::new(SyncInfo::default()),
            on_change: Box::new(on_change),
        });

        // A second client handle on the same core, so events can be waited for on another thread.
        // Unnamed: libmpv2 6.0 (edition 2024) frees the name's CString before mpv reads it. When
        // the freed bytes started with a NUL, mpv saw an empty name and returned no client,
        // which libmpv2 doesn't check; the next call crashed (seen in testing, now and then
        // when opening a tab).
        let events_client = Arc::new(mpv.create_client(None)?);
        for (id, (name, format)) in OBSERVED.iter().enumerate() {
            events_client.observe_property(name, *format, id as u64)?;
        }
        let events = {
            let shared = shared.clone();
            let client = events_client.clone();
            std::thread::Builder::new()
                .name("mpv-events".into())
                .spawn(move || event_loop(&client, shared, deinterlace))
                .map_err(|e| Error::Other(e.to_string()))?
        };
        Ok(Player {
            commands: events_client,
            mpv,
            shared,
            events: Some(events),
        })
    }

    /// No file is loaded: before the first open, or once a `Stop` has taken effect (the
    /// decoders are closed by then, which makes freeing the renderer quick).
    pub fn is_idle(&self) -> bool {
        self.shared.idle.load(Ordering::SeqCst)
    }

    pub fn state(&self) -> PlayerState {
        self.shared.state().clone()
    }

    /// The A-B repeat and the delays as mpv has them.
    pub fn sync(&self) -> SyncInfo {
        *self.shared.sync()
    }

    /// Why the file last handed to the player could not be opened, until the next load starts.
    pub fn load_failure(&self) -> Option<LoadFailure> {
        self.shared.load().failure.clone()
    }

    pub(crate) fn mpv(&self) -> &Arc<Mpv> {
        &self.mpv
    }

    /// Called by the renderer once mpv can draw. Starts a waiting `Open`.
    pub(crate) fn renderer_attached(&self) {
        self.shared.renderer_attached.store(true, Ordering::SeqCst);
        if let Some((path, options)) = self.shared.pending_open.lock().unwrap().take() {
            self.load(&path, &options);
        }
    }

    pub fn apply(&self, cmd: PlayerCommand) {
        let result = match cmd {
            PlayerCommand::Open { path, start } => {
                // A newly opened video plays; `pause` would otherwise carry over from the last
                // file (e.g. the tab was paused when going Home).
                self.open_with(
                    &path,
                    OpenOptions {
                        start,
                        ..OpenOptions::default()
                    },
                );
                Ok(())
            }
            PlayerCommand::Play => {
                self.shared.end_hold.lock().unwrap().take();
                self.set_flag_async("pause", false)
            }
            PlayerCommand::Pause => self.set_flag_async("pause", true),
            PlayerCommand::TogglePause => {
                self.shared.end_hold.lock().unwrap().take();
                // Like YouTube: play from the start again when the video has ended.
                if self.shared.state().eof {
                    let _ = self.command_async(&["seek", "0", "absolute"]);
                    self.set_flag_async("pause", false)
                } else {
                    self.command_async(&["cycle", "pause"])
                }
            }
            PlayerCommand::Stop => self.command_async(&["stop"]),
            PlayerCommand::Seek(target) => self.seek(target),
            PlayerCommand::FrameStep { forward } => {
                let next = self
                    .shared
                    .steps
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .press(forward, Instant::now());
                match next {
                    Some(step) => issue_step(&self.commands, &self.shared, step),
                    None => {
                        // The press waits for the event thread, which may be asleep.
                        // SAFETY: valid handle; waking is always allowed.
                        unsafe { libmpv2_sys::mpv_wakeup(self.commands.ctx.as_ptr()) };
                        Ok(())
                    }
                }
            }
            PlayerCommand::SetSpeed(s) => self.set_async("speed", s.clamp(0.1, 4.0)),
            PlayerCommand::StepSpeed { faster } => {
                let current = self.shared.state().speed;
                self.set_async("speed", step_speed(current, faster))
            }
            PlayerCommand::SetVolume(v) => self.set_async("volume", v.clamp(0.0, 100.0)),
            PlayerCommand::AdjustVolume(d) => {
                let v = (self.shared.state().volume + d).clamp(0.0, 100.0);
                let _ = self.set_flag_async("mute", false);
                self.set_async("volume", v)
            }
            PlayerCommand::SetMute(m) => self.set_flag_async("mute", m),
            PlayerCommand::ToggleMute => self.command_async(&["cycle", "mute"]),
            PlayerCommand::SetSubtitle(sel) => self.select(TrackKind::Subtitle, sel),
            PlayerCommand::SetSubtitleVisible(v) => self.set_flag_async("sub-visibility", v),
            PlayerCommand::ToggleSubtitle => self.toggle_subtitle(),
            PlayerCommand::CycleSubtitle => self.command_async(&["cycle", "sub"]),
            PlayerCommand::ScaleSubtitle(f) => {
                self.command_async(&["multiply", "sub-scale", &f.to_string()])
            }
            PlayerCommand::SetAudio(sel) => self.select(TrackKind::Audio, sel),
            PlayerCommand::CycleAudio => self.command_async(&["cycle", "audio"]),
            PlayerCommand::SetAbLoop { a, b } => self.set_ab_loop(a, b),
            PlayerCommand::AdjustSubtitleDelay(d) => self.add_delay("sub-delay", d),
            PlayerCommand::SetSubtitleDelay(d) => self.set_delay("sub-delay", d),
            PlayerCommand::AdjustAudioDelay(d) => self.add_delay("audio-delay", d),
            PlayerCommand::SetAudioDelay(d) => self.set_delay("audio-delay", d),
        };
        if let Err(e) = result {
            tracing::warn!("mpv command failed: {e}");
        }
    }

    /// Fast, approximate seek for dragging the seek bar. Follow it with an exact
    /// [`PlayerCommand::Seek`] when the drag ends. It stops short of the end, which the exact
    /// seek that follows then holds at.
    pub fn scrub(&self, seconds: f64) {
        let duration = self.shared.state().duration();
        let seconds = if duration > 0.0 && duration.is_finite() {
            seconds.min((duration - seek_end::END_MARGIN).max(0.0))
        } else {
            seconds
        };
        let _ = self.command_async(&["seek", &format!("{seconds:.3}"), "absolute+keyframes"]);
    }

    /// The pointer went down on the seek bar. Like YouTube the video is held paused where the
    /// pointer is (one exact seek) until [`Player::scrub_end`], and plays on then if it was
    /// playing before. A video waiting at its end counts as playing if it was before the hold.
    pub fn scrub_begin(&self, seconds: f64) {
        let held = self.shared.end_hold.lock().unwrap().take();
        let resume = {
            let st = self.shared.state();
            scrub_resume_decision(st.paused, st.eof, held.map(|h| h.was_playing))
        };
        *self.shared.scrub_resume.lock().unwrap() = Some(resume);
        let _ = self.set_flag_async("pause", true);
        if let Err(e) = self.seek(SeekTarget::Absolute(seconds)) {
            tracing::warn!("mpv command failed: {e}");
        }
    }

    /// The pointer was let go. `exact` is where, when it moved since the press (the press
    /// already seeked there once). Plays on if the video was playing at the press, unless the
    /// seek ran into the end, which holds it (the hold remembers to play on when sought back).
    /// Without a press before it, it does nothing.
    pub fn scrub_end(&self, exact: Option<f64>) {
        let Some(resume) = *self.shared.scrub_resume.lock().unwrap() else {
            return;
        };
        // Still marked as a gesture while seeking, so a hold made here remembers `resume`.
        if let Some(t) = exact
            && let Err(e) = self.seek(SeekTarget::Absolute(t))
        {
            tracing::warn!("mpv command failed: {e}");
        }
        self.shared.scrub_resume.lock().unwrap().take();
        if resume && self.shared.end_hold.lock().unwrap().is_none() {
            let _ = self.set_flag_async("pause", false);
        }
        (self.shared.on_change)();
    }

    /// The video is held paused by a seek bar press that will play it on when let go.
    pub fn scrubbing_while_playing(&self) -> bool {
        *self.shared.scrub_resume.lock().unwrap() == Some(true)
    }

    /// A seek by the user, a key or an assistant. One that would reach the end stops just before
    /// it and pauses there (mpv would end the file, and autoplay would move on); a seek that
    /// lands inside leaves the hold and plays on if the video was playing before it.
    fn seek(&self, target: SeekTarget) -> libmpv2::Result<()> {
        let landing = {
            let st = self.shared.state();
            let starts: Vec<f64> = st.chapters.iter().map(|c| c.time).collect();
            let stop = self.shared.stop_at_end.load(Ordering::SeqCst);
            seek_end::land(target, st.position, st.duration(), &starts, stop)
        };
        match landing {
            Landing::Nowhere => Ok(()),
            Landing::Seek(t) => {
                let held = self.shared.end_hold.lock().unwrap().take();
                let result = self.command_async(&["seek", &format!("{t:.3}"), "absolute+exact"]);
                let dragging = self.shared.scrub_resume.lock().unwrap().is_some();
                if !dragging && held.is_some_and(|h| h.was_playing) {
                    let _ = self.set_flag_async("pause", false);
                }
                result
            }
            Landing::End(t) => {
                let new_hold = {
                    let mut hold = self.shared.end_hold.lock().unwrap();
                    match hold.as_mut() {
                        Some(h) => {
                            h.last = Instant::now();
                            false
                        }
                        None => {
                            let st = self.shared.state();
                            let now = Instant::now();
                            let dragging = *self.shared.scrub_resume.lock().unwrap();
                            *hold = Some(EndHold {
                                was_playing: dragging.unwrap_or(!st.paused && !st.eof),
                                began: now,
                                last: now,
                            });
                            true
                        }
                    }
                };
                if !new_hold {
                    return Ok(());
                }
                self.shared.end_holds.fetch_add(1, Ordering::SeqCst);
                // Paused first, so nothing can play the last moments out before the pause lands.
                let _ = self.set_flag_async("pause", true);
                let result = self.command_async(&["seek", &format!("{t:.3}"), "absolute+exact"]);
                (self.shared.on_change)();
                result
            }
        }
    }

    /// Whether a seek to the end stops there (the default) or runs into it.
    pub fn set_stop_at_end(&self, stop: bool) {
        self.shared.stop_at_end.store(stop, Ordering::SeqCst);
        if !stop {
            self.clear_end_hold();
        }
    }

    /// If a seek holds the video at its end: how long ago the hold began and how long ago the
    /// last forward press arrived (the hold's own start when none did).
    pub fn end_hold_times(&self) -> Option<(Duration, Duration)> {
        let hold = self.shared.end_hold.lock().unwrap();
        hold.as_ref().map(|h| (h.began.elapsed(), h.last.elapsed()))
    }

    /// A held video that mpv ran off the end of anyway (a container length that is longer than
    /// the last frame, say) goes back to a moment it can show and stays paused there, keeping
    /// the hold: the app must not take the end for a natural one and move on.
    pub fn recover_end_hold(&self) {
        let duration = self.shared.state().duration();
        if duration > 0.0 && duration.is_finite() && self.end_hold_times().is_some() {
            let t = (duration - seek_end::RECOVER_MARGIN).max(0.0);
            let _ = self.set_flag_async("pause", true);
            let _ = self.command_async(&["seek", &format!("{t:.3}"), "absolute+exact"]);
        }
    }

    /// A forward press arrived while the video waits at its end: the quiet time starts over.
    pub fn touch_end_hold(&self) {
        if let Some(h) = self.shared.end_hold.lock().unwrap().as_mut() {
            h.last = Instant::now();
        }
    }

    /// Lets go of the end hold without playing (the app moves on to another video).
    pub fn clear_end_hold(&self) {
        self.shared.end_hold.lock().unwrap().take();
    }

    /// Goes up each time a seek holds the video at its end.
    pub fn end_holds(&self) -> u64 {
        self.shared.end_holds.load(Ordering::SeqCst)
    }

    /// Keeps subtitles clear of controls covering the bottom `fraction` (0..1) of the video,
    /// like YouTube lifting captions while its controls are shown.
    pub fn set_bottom_inset(&self, fraction: f64) {
        // sub-margin-y is in script pixels of a 720-line canvas; 22 is mpv's default.
        let margin = 22.0 + fraction.clamp(0.0, 0.5) * 720.0;
        let _ = self.set_async("sub-margin-y", margin.round() as i64);
    }

    /// Plays every file over and over (`loop-file`), for previews: they never run out.
    pub fn set_looping(&self, on: bool) {
        let _ = self.set_async("loop-file", if on { "inf" } else { "no" });
    }

    /// mpv takes `no` for an end that is not set.
    fn set_ab_loop(&self, a: Option<f64>, b: Option<f64>) -> libmpv2::Result<()> {
        let point = |t: Option<f64>| t.map_or_else(|| "no".to_owned(), |t| format!("{t:.3}"));
        // Known at once, so a second press before mpv answers sees it.
        self.shared.sync().ab = AbLoop { a, b };
        self.set_async("ab-loop-a", point(a))?;
        self.set_async("ab-loop-b", point(b))
    }

    /// Moves a delay (`sub-delay`, `audio-delay`) by `by` seconds, inside the limit. A key held
    /// down sends presses faster than mpv answers, so the delay is worked out here, from the last
    /// value known, and set absolutely.
    fn add_delay(&self, name: &str, by: f64) -> libmpv2::Result<()> {
        let wanted = {
            let mut sync = self.shared.sync();
            let slot = if name == "sub-delay" {
                &mut sync.delays.subtitle
            } else {
                &mut sync.delays.audio
            };
            let wanted = stepped(*slot, by);
            if (wanted - *slot).abs() < 1e-9 {
                return Ok(());
            }
            *slot = wanted;
            wanted
        };
        // Set to the stepped value (on the 0.1 s grid), so many presses never drift.
        self.set_async(name, format!("{wanted:.3}"))
    }

    fn set_delay(&self, name: &str, seconds: f64) -> libmpv2::Result<()> {
        let seconds = seconds.clamp(-DELAY_LIMIT, DELAY_LIMIT);
        {
            let mut sync = self.shared.sync();
            if name == "sub-delay" {
                sync.delays.subtitle = seconds;
            } else {
                sync.delays.audio = seconds;
            }
        }
        self.set_async(name, format!("{seconds:.3}"))
    }

    /// `set <name> <value>` without waiting for mpv.
    fn set_async(&self, name: &str, value: impl std::fmt::Display) -> libmpv2::Result<()> {
        let value = value.to_string();
        self.command_async(&["set", name, &value])
    }

    /// Takes the frame now on screen at full source resolution (subtitles on it, no OSD) on a
    /// background thread and hands it to `done` there. Never blocks the caller, and playback
    /// carries on meanwhile.
    pub fn grab_frame(&self, done: impl FnOnce(Result<crate::Frame, Error>) + Send + 'static) {
        self.grab_frame_with(true, done);
    }

    /// As [`Player::grab_frame`], with the subtitles on the picture or left off it.
    pub fn grab_frame_with(
        &self,
        subtitles: bool,
        done: impl FnOnce(Result<crate::Frame, Error>) + Send + 'static,
    ) {
        let mpv = self.mpv.clone();
        let spawned = std::thread::Builder::new()
            .name("vuna-frame-grab".into())
            .spawn(move || done(crate::frame::grab(&mpv, subtitles)));
        if let Err(e) = spawned {
            tracing::warn!("frame grab not started: {e}");
        }
    }

    /// Boolean properties take `yes` / `no`.
    fn set_flag_async(&self, name: &str, value: bool) -> libmpv2::Result<()> {
        self.command_async(&["set", name, if value { "yes" } else { "no" }])
    }

    /// Queues a command without waiting for mpv to run it. The UI thread must never block on the
    /// mpv core, which can be busy decoding (e.g. while seeking repeatedly during a drag).
    fn command_async(&self, args: &[&str]) -> libmpv2::Result<()> {
        send_async(&self.commands, args)
    }

    /// Loads an external subtitle file for the current video and shows it.
    pub fn add_subtitle(&self, path: &Path) {
        let path = path.to_string_lossy();
        if let Err(e) = self.command_async(&["sub-add", &path, "select"]) {
            tracing::warn!("sub-add failed: {e}");
        }
        let _ = self.set_flag_async("sub-visibility", true);
    }

    /// Loads an external subtitle file into the current video again (selected or not), leaving
    /// subtitle visibility as it is.
    pub fn restore_subtitle(&self, path: &Path, select: bool) {
        let path = path.to_string_lossy();
        let flag = if select { "select" } else { "auto" };
        if let Err(e) = self.command_async(&["sub-add", &path, flag]) {
            tracing::warn!("sub-add failed: {e}");
        }
    }

    /// Loads `path` like [`PlayerCommand::Open`], with more say: paused or playing, and which
    /// audio and subtitle tracks. Used to bring back a video whose player was closed.
    pub fn open_with(&self, path: &Path, options: OpenOptions) {
        let path = path.to_string_lossy().into_owned();
        if self.shared.renderer_attached.load(Ordering::SeqCst) {
            self.load(&path, &options);
        } else {
            *self.shared.pending_open.lock().unwrap() = Some((path, options));
        }
    }

    fn load(&self, path: &str, how: &OpenOptions) {
        self.shared.end_hold.lock().unwrap().take();
        {
            let mut load = self.shared.load();
            load.requested = Some(path.to_owned());
            load.failure = None;
        }
        // Where a video is looped and how it is lined up belong to the video: the next file
        // starts plain.
        let _ = self.set_ab_loop(None, None);
        let _ = self.set_delay("sub-delay", 0.0);
        let _ = self.set_delay("audio-delay", 0.0);
        let _ = self.set_flag_async("pause", how.paused);
        // Start and tracks are passed as per-file options: mpv restores them when that file
        // ends, however it ends. (Setting the global options instead leaks them into the next
        // file when a load fails.) Named arguments, because mpv 0.38 inserted an `index`
        // argument before `options`, so positional arguments cannot serve both 0.37 and newer.
        let track = |t: Option<i64>| t.map_or_else(|| "no".to_owned(), |id| id.to_string());
        let mut options = Vec::new();
        if let Some(s) = how.start.filter(|s| s.is_finite() && *s > 0.0) {
            options.push(format!("start={s:.3}"));
        }
        if let Some(a) = how.audio {
            options.push(format!("aid={}", track(a)));
        }
        if let Some(s) = how.subtitle {
            options.push(format!("sid={}", track(s)));
        }
        if !options.is_empty() {
            let options = options.join(",");
            match self.command_named_async(&[
                ("name", "loadfile"),
                ("url", path),
                ("flags", "replace"),
                ("options", &options),
            ]) {
                Ok(()) => return,
                Err(e) => tracing::warn!("loadfile with {options} failed ({e}); from 0"),
            }
        }
        if let Err(e) = self.command_async(&["loadfile", path, "replace"]) {
            tracing::warn!("loadfile failed: {e}");
        }
    }

    /// Queues a command given as named arguments (`name` is the command), without waiting for
    /// mpv to run it. Unlike [`Player::command_async`], a command mpv cannot parse (an unknown
    /// argument name, say) is an error.
    fn command_named_async(&self, args: &[(&str, &str)]) -> Result<(), String> {
        let mut map = crate::ffi::StrNodeList::map(args)?;
        // SAFETY: valid handle; the node and everything it points to live until the call
        // returns, and mpv parses it into its own command before returning (it neither keeps nor
        // frees our memory).
        let err = unsafe {
            libmpv2_sys::mpv_command_node_async(self.commands.ctx.as_ptr(), 0, map.as_mut_ptr())
        };
        if err < 0 {
            return Err(format!("{} ({err})", libmpv2_sys::mpv_error_str(err)));
        }
        Ok(())
    }

    fn select(&self, kind: TrackKind, sel: TrackSelection) -> libmpv2::Result<()> {
        let prop = kind.mpv_property();
        match sel {
            TrackSelection::Off => self.set_async(prop, "no"),
            TrackSelection::Id(id) => self.set_async(prop, id),
            TrackSelection::Language(lang) => {
                let id = self
                    .shared
                    .state()
                    .tracks_of(kind)
                    .find(|t| {
                        t.language
                            .as_deref()
                            .is_some_and(|l| lang_matches(l, &lang))
                    })
                    .map(|t| t.id);
                match id {
                    Some(id) => {
                        if kind == TrackKind::Subtitle {
                            let _ = self.set_flag_async("sub-visibility", true);
                        }
                        self.set_async(prop, id)
                    }
                    None => Ok(()),
                }
            }
        }
    }

    /// YouTube's `c`: turn captions on (picking the first track if none is selected) or off.
    fn toggle_subtitle(&self) -> libmpv2::Result<()> {
        let st = self.shared.state().clone();
        match st.selected(TrackKind::Subtitle) {
            Some(_) => self.set_flag_async("sub-visibility", !st.subtitle_visible),
            None => match st.tracks_of(TrackKind::Subtitle).next() {
                Some(first) => {
                    self.set_async("sid", first.id)?;
                    self.set_flag_async("sub-visibility", true)
                }
                None => Ok(()),
            },
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        // Wakes the event thread's wait_event.
        let _ = self.mpv.command("quit", &[]);
        if let Some(handle) = self.events.take() {
            let _ = handle.join();
        }
    }
}

impl Shared {
    fn load(&self) -> MutexGuard<'_, LoadState> {
        self.load
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn sync(&self) -> MutexGuard<'_, SyncInfo> {
        self.sync
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn state(&self) -> MutexGuard<'_, PlayerState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Sets an option vuna can do without; failure is only logged.
fn set_optional<T: libmpv2::SetData>(init: &libmpv2::MpvInitializer, name: &str, value: T) {
    if let Err(e) = init.set_property(name, value) {
        tracing::warn!("mpv option {name} not applied: {e}");
    }
}

/// See [`Player::command_async`].
fn send_async(mpv: &Mpv, args: &[&str]) -> libmpv2::Result<()> {
    let owned: Vec<std::ffi::CString> = args
        .iter()
        .map(|a| std::ffi::CString::new(*a))
        .collect::<Result<_, _>>()
        .map_err(|_| libmpv2::Error::Null)?;
    let mut ptrs: Vec<*const std::ffi::c_char> = owned.iter().map(|c| c.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    // SAFETY: valid handle; mpv copies the arguments before returning.
    let err = unsafe { libmpv2_sys::mpv_command_async(mpv.ctx.as_ptr(), 0, ptrs.as_mut_ptr()) };
    if err < 0 {
        return Err(libmpv2::Error::Raw(err));
    }
    Ok(())
}

/// Sends a frame step to mpv. A combined backward step is a paused exact seek computed from the
/// position and frame rate (mpv has no count for `frame-back-step`); without them it falls back
/// to single steps.
fn issue_step(mpv: &Mpv, shared: &Shared, step: Step) -> libmpv2::Result<()> {
    let result = match step {
        Step::Forward(n) => (0..n).try_for_each(|_| send_async(mpv, &["frame-step"])),
        Step::Back(1) => send_async(mpv, &["frame-back-step"]),
        Step::Back(n) => {
            let fps = ["container-fps", "estimated-vf-fps"]
                .into_iter()
                .filter_map(|name| mpv.get_property::<f64>(name).ok())
                .find(|f| (1.0..=1000.0).contains(f));
            match (mpv.get_property::<f64>("time-pos"), fps) {
                (Ok(pos), Some(fps)) => {
                    let target = back_target(pos, fps, n);
                    send_async(mpv, &["set", "pause", "yes"]).and_then(|()| {
                        send_async(mpv, &["seek", &format!("{target:.4}"), "absolute+exact"])
                    })
                }
                _ => {
                    shared
                        .steps
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .defer_back(n - 1);
                    send_async(mpv, &["frame-back-step"])
                }
            }
        }
    };
    if result.is_err() && matches!(step, Step::Back(_)) {
        // Nothing will report this one finished.
        shared
            .steps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reset();
    }
    result
}

/// Runs `f` on the step queue and sends what it returns.
fn run_steps(mpv: &Mpv, shared: &Shared, f: impl FnOnce(&mut StepQueue, Instant) -> Option<Step>) {
    let next = f(
        &mut shared
            .steps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        Instant::now(),
    );
    if let Some(step) = next
        && let Err(e) = issue_step(mpv, shared, step)
    {
        tracing::warn!("frame step failed: {e}");
    }
}

/// A change of the A-B repeat or a delay, into what the app reads.
fn apply_sync_property(sync: &mut SyncInfo, name: &str, change: &PropertyData<'_>) {
    match (name, change) {
        ("ab-loop-a", PropertyData::Str(t)) => sync.ab.a = AbLoop::parse_point(t),
        ("ab-loop-b", PropertyData::Str(t)) => sync.ab.b = AbLoop::parse_point(t),
        ("sub-delay", PropertyData::Double(d)) => sync.delays.subtitle = *d,
        ("audio-delay", PropertyData::Double(d)) => sync.delays.audio = *d,
        _ => {}
    }
}

fn event_loop(client: &Mpv, shared: Arc<Shared>, deinterlace: bool) {
    let mut deinterlace = crate::AutoDeinterlace::new(deinterlace);
    while !shared.shutdown.load(Ordering::SeqCst) {
        run_steps(client, &shared, StepQueue::tick);
        // Frame steps that wait for a moment need waking up in time (`Player::apply` nudges us).
        let wait = shared
            .steps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_deadline()
            .map_or(0.5, |d| {
                d.saturating_duration_since(Instant::now())
                    .as_secs_f64()
                    .clamp(0.001, 0.5)
            });
        let Some(event) = client.wait_event(wait) else {
            continue;
        };
        let changed = match event {
            Ok(Event::Shutdown) => break,
            Ok(Event::PropertyChange {
                name: "idle-active",
                change,
                ..
            }) => {
                let idle = matches!(change, PropertyData::Flag(true));
                shared.idle.store(idle, Ordering::SeqCst);
                false
            }
            Ok(Event::PropertyChange {
                name: name @ ("ab-loop-a" | "ab-loop-b" | "sub-delay" | "audio-delay"),
                change,
                ..
            }) => {
                apply_sync_property(&mut shared.sync(), name, &change);
                true
            }
            Ok(Event::PropertyChange { name, change, .. }) => {
                apply_property(&mut shared.state(), name, change);
                true
            }
            Ok(Event::StartFile) => {
                shared.load().loading = true;
                shared
                    .steps
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .reset();
                deinterlace.file_started(client);
                false
            }
            Ok(Event::VideoReconfig) => {
                deinterlace.frame_shown(client);
                false
            }
            Ok(Event::PlaybackRestart) => {
                deinterlace.frame_shown(client);
                run_steps(client, &shared, StepQueue::restarted);
                false
            }
            Ok(Event::FileLoaded) => {
                shared.load().loading = false;
                shared.end_hold.lock().unwrap().take();
                shared.state().eof = false;
                true
            }
            Ok(_) => false,
            Err(e) => {
                tracing::debug!("mpv event error: {e}");
                // The only error event that comes between a file starting and loading is the
                // end of a file that could not be opened.
                let mut load = shared.load();
                match (e, load.loading) {
                    (libmpv2::Error::Raw(code), true) => {
                        load.loading = false;
                        let path = load.requested.clone().unwrap_or_default();
                        tracing::debug!("load failed ({code}): {path}");
                        load.failure = Some(LoadFailure { path, code });
                        true
                    }
                    _ => false,
                }
            }
        };
        if changed {
            (shared.on_change)();
        }
    }
}

#[cfg(test)]
mod camcorder_tests;

#[cfg(test)]
mod rotation_tests;

#[cfg(test)]
mod step_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// A generated clip (FFmpeg's lavfi), so the test needs no media files.
    const CLIP: &str = "av://lavfi:testsrc=duration=30:size=160x120:rate=10";

    /// A player that loads right away and draws nowhere.
    fn headless_player() -> Player {
        let player = Player::new(|| {}).expect("create player");
        player.mpv().set_property("vo", "null").expect("vo=null");
        // Silent, and the same everywhere: without a device mpv would drop the audio track.
        player.mpv().set_property("ao", "null").expect("ao=null");
        player.renderer_attached();
        player
    }

    fn open(player: &Player, path: &str, start: Option<f64>) {
        player.apply(PlayerCommand::Open {
            path: path.into(),
            start,
        });
    }

    /// Waits until `check` holds for the player's state; false on timeout.
    fn wait_for(player: &Player, check: impl Fn(&PlayerState) -> bool) -> bool {
        wait_until(|| check(&player.state()))
    }

    fn wait_until(check: impl Fn() -> bool) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if check() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    }

    /// Waits until `CLIP` plays and returns its first position past 0.05 s; `None` on timeout.
    fn first_position(player: &Player) -> Option<f64> {
        let position = std::cell::Cell::new(None);
        wait_for(player, |st| {
            let playing = st
                .media
                .as_ref()
                .is_some_and(|m| m.path.to_string_lossy().starts_with("av://lavfi"));
            if playing && st.position > 0.05 {
                position.set(Some(st.position));
            }
            position.get().is_some()
        });
        position.get()
    }

    /// Whether this libmpv plays `CLIP` at all (a plain open, on a throwaway player). The tests
    /// below skip only then; after that, a clip that does not play is a failure.
    fn lavfi_plays() -> bool {
        let player = headless_player();
        open(&player, CLIP, None);
        let plays = first_position(&player).is_some();
        if !plays {
            eprintln!("skipping: {CLIP} did not play (no lavfi in this libmpv?)");
        }
        plays
    }

    #[test]
    fn open_starts_at_the_given_time() {
        if !lavfi_plays() {
            return;
        }
        let player = headless_player();
        open(&player, CLIP, Some(4.0));
        let pos = first_position(&player).expect("the clip plays from its start time");
        assert!((3.5..6.0).contains(&pos), "started at {pos}");
    }

    #[test]
    fn a_failed_open_does_not_leak_its_start_time() {
        if !lavfi_plays() {
            return;
        }
        let player = headless_player();
        open(&player, "/nonexistent/vuna-test/missing.mkv", Some(5.0));
        // Give the failed load time to end before the next one replaces it.
        std::thread::sleep(std::time::Duration::from_millis(300));
        open(&player, CLIP, None);
        let pos = first_position(&player).expect("the next file plays");
        assert!(pos < 3.0, "the next file started at {pos}");
    }

    /// A directory of files that cannot be played, made for one test.
    struct BrokenFiles(std::path::PathBuf);

    impl BrokenFiles {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("vuna-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }

        fn file(&self, name: &str, bytes: &[u8]) -> String {
            let path = self.0.join(name);
            std::fs::write(&path, bytes).expect("write");
            path.to_string_lossy().into_owned()
        }
    }

    impl Drop for BrokenFiles {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Opens `path` and waits for the failure mpv reports; `None` if none came.
    fn failure_of(player: &Player, path: &str) -> Option<LoadFailure> {
        open(player, path, None);
        wait_until(|| player.load_failure().is_some());
        player.load_failure()
    }

    #[test]
    fn files_that_cannot_be_opened_are_reported_with_their_path() {
        let files = BrokenFiles::new("broken");
        // The start of an mp4 (an ftyp box), then nothing a demuxer can use.
        let mut truncated = vec![0, 0, 0, 24];
        truncated.extend_from_slice(b"ftypisom\0\0\x02\0isomiso2");
        truncated.extend_from_slice(&[0, 0, 0x10, 0]);
        truncated.extend_from_slice(b"mdat");
        truncated.extend(std::iter::repeat_n(0x5a, 4000));
        let garbage: Vec<u8> = (0..5000u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let missing = files.0.join("missing.mp4").to_string_lossy().into_owned();
        let cases = [
            ("zero", files.file("zero.mp4", b"")),
            ("garbage", files.file("garbage.mp4", &garbage)),
            ("truncated", files.file("truncated.mp4", &truncated)),
            ("missing", missing),
            ("directory", files.0.to_string_lossy().into_owned()),
        ];
        let player = headless_player();
        for (name, path) in cases {
            let failure =
                failure_of(&player, &path).unwrap_or_else(|| panic!("{name}: no failure reported"));
            eprintln!("{name}: code {}", failure.code);
            assert_eq!(failure.path, path, "{name}");
            assert!(failure.code < 0, "{name}");
        }
    }

    #[test]
    fn the_ab_repeat_loops_between_its_ends_and_the_next_file_starts_plain() {
        if !lavfi_plays() {
            return;
        }
        let player = headless_player();
        open(&player, CLIP, None);
        assert!(first_position(&player).is_some());
        player.apply(PlayerCommand::SetAbLoop {
            a: Some(1.0),
            b: Some(2.5),
        });
        // Known at once, and mpv says the same.
        assert_eq!(player.sync().ab.a, Some(1.0));
        assert!(wait_until(|| {
            let ab = player.sync().ab;
            ab.a == Some(1.0) && ab.b == Some(2.5)
        }));
        // Playing on for a while, the position never gets past the end of the loop for long
        // and goes back to its start at least once.
        let mut wrapped = false;
        let mut last = 0.0;
        let until = Instant::now() + Duration::from_secs(6);
        while Instant::now() < until {
            let pos = player.state().position;
            assert!(pos < 3.2, "ran past the loop to {pos}");
            wrapped |= pos + 0.5 < last;
            last = pos;
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(wrapped, "the position never went back to the start");
        // Clearing it lets the video run on.
        player.apply(PlayerCommand::SetAbLoop { a: None, b: None });
        assert!(wait_for(&player, |st| st.position > 3.5));
        assert!(player.sync().ab.is_empty());
        // The next file starts without it.
        player.apply(PlayerCommand::SetAbLoop {
            a: Some(1.0),
            b: Some(2.0),
        });
        open(&player, CLIP, None);
        assert!(wait_until(|| player.sync().ab.is_empty()));
    }

    #[test]
    fn the_delays_step_stay_in_range_and_reset_when_the_next_file_opens() {
        if !lavfi_plays() {
            return;
        }
        let player = headless_player();
        open(&player, CLIP, None);
        assert!(first_position(&player).is_some());
        for _ in 0..3 {
            player.apply(PlayerCommand::AdjustSubtitleDelay(0.1));
        }
        player.apply(PlayerCommand::AdjustAudioDelay(-0.1));
        assert!(wait_until(|| {
            let d = player.sync().delays;
            (d.subtitle - 0.3).abs() < 1e-6 && (d.audio + 0.1).abs() < 1e-6
        }));
        // The property mpv reports is the same.
        assert!(
            wait_until(|| {
                let d: f64 = player.mpv().get_property("sub-delay").unwrap_or(0.0);
                (d - 0.3).abs() < 1e-3
            }),
            "mpv has {:?}",
            player.mpv().get_property::<f64>("sub-delay")
        );
        player.apply(PlayerCommand::SetSubtitleDelay(0.0));
        assert!(wait_until(|| player.sync().delays.subtitle == 0.0));
        // A limit.
        player.apply(PlayerCommand::SetAudioDelay(1000.0));
        assert!(wait_until(|| player.sync().delays.audio == 30.0));
        player.apply(PlayerCommand::AdjustAudioDelay(0.1));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(player.sync().delays.audio, 30.0);
        open(&player, CLIP, None);
        assert!(wait_until(|| player.sync().delays.audio == 0.0));
    }

    #[test]
    fn a_failure_is_forgotten_when_the_next_file_is_asked_for() {
        if !lavfi_plays() {
            return;
        }
        let files = BrokenFiles::new("forget");
        let zero = files.file("zero.mp4", b"");
        let player = headless_player();
        assert!(failure_of(&player, &zero).is_some());
        open(&player, CLIP, None);
        assert!(
            player.load_failure().is_none(),
            "cleared at once by the new load"
        );
        assert!(first_position(&player).is_some(), "the next file plays");
        assert!(player.load_failure().is_none());
    }

    #[test]
    fn open_with_can_start_paused() {
        if !lavfi_plays() {
            return;
        }
        let player = headless_player();
        let how = OpenOptions {
            start: Some(12.0),
            paused: true,
            ..OpenOptions::default()
        };
        player.open_with(Path::new(CLIP), how);
        assert!(wait_for(&player, |st| st
            .media
            .as_ref()
            .is_some_and(|m| m.duration.is_some())
            && st.position > 11.0));
        std::thread::sleep(std::time::Duration::from_millis(300));
        let st = player.state();
        assert!(st.paused, "paused");
        assert!((11.5..12.5).contains(&st.position), "at {}", st.position);
    }

    /// Loaded paused at its end, a file stops on the last frame without reaching eof; loaded
    /// playing, it reaches eof at once and stays there (keep-open pauses).
    #[test]
    fn opening_at_the_end_ends() {
        if !lavfi_plays() {
            return;
        }
        let player = headless_player();
        let how = OpenOptions {
            start: Some(30.0),
            ..OpenOptions::default()
        };
        player.open_with(Path::new(CLIP), how);
        assert!(
            wait_for(&player, |st| st.eof && st.paused),
            "eof never reached: {:?}",
            player.state()
        );
    }

    #[test]
    fn track_choices_do_not_carry_over_to_the_next_file() {
        if !lavfi_plays() {
            return;
        }
        // Video plus two sine tones: two audio tracks (played to the null output).
        let clip = "av://lavfi:testsrc=duration=30:size=160x120:rate=10[out0];\
            sine=f=440:duration=30[out1];sine=f=660:duration=30[out2]";
        let player = headless_player();
        let audio = |st: &PlayerState| st.selected(TrackKind::Audio).map(|t| t.id);
        let loaded = |st: &PlayerState| st.tracks_of(TrackKind::Audio).count() == 2;
        let second = OpenOptions {
            audio: Some(Some(2)),
            ..OpenOptions::default()
        };
        player.open_with(Path::new(clip), second);
        assert!(wait_for(&player, |st| loaded(st) && audio(st) == Some(2)));
        let off = OpenOptions {
            audio: Some(None),
            ..OpenOptions::default()
        };
        player.open_with(Path::new(clip), off);
        assert!(wait_for(&player, |st| loaded(st) && st.position > 0.3));
        assert_eq!(audio(&player.state()), None, "audio off as asked");
        open(&player, clip, None);
        assert!(
            wait_for(&player, |st| audio(st) == Some(1)),
            "the next file picks its audio again: {:?}",
            player.state().tracks
        );
    }

    #[test]
    fn idle_until_open_and_again_after_stop() {
        if !lavfi_plays() {
            return;
        }
        let player = headless_player();
        open(&player, CLIP, None);
        assert!(first_position(&player).is_some());
        assert!(!player.is_idle(), "playing");
        player.apply(PlayerCommand::Stop);
        assert!(wait_until(|| player.is_idle()), "idle after stop");
    }

    /// mpv answers every async command with a reply event on the handle that sent it. Those
    /// replies must not pile up unread until mpv's event queue is full, or later commands fail.
    #[test]
    fn async_commands_keep_working_after_thousands_of_them() {
        if !lavfi_plays() {
            return;
        }
        let player = headless_player();
        open(&player, CLIP, None);
        assert!(first_position(&player).is_some());
        let mut failed = 0;
        for i in 0..3000 {
            let value = if i % 2 == 0 { "1.0" } else { "1.01" };
            if player.command_async(&["set", "sub-scale", value]).is_err() {
                failed += 1;
            }
            // Paced like a busy UI (a seek-bar drag), not a tight loop.
            if i % 20 == 0 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        assert_eq!(failed, 0, "async commands rejected");
        player.apply(PlayerCommand::SetVolume(37.0));
        assert!(
            wait_for(&player, |st| (st.volume - 37.0).abs() < 0.01),
            "volume did not follow: {:?}",
            player.state().volume
        );
        player.apply(PlayerCommand::Pause);
        assert!(wait_for(&player, |st| st.paused), "pause did not follow");
        player.apply(PlayerCommand::Play);
        assert!(wait_for(&player, |st| !st.paused), "play did not follow");
    }

    #[test]
    fn toggle_subtitle_flips_visibility_and_selects_a_track() {
        let srt = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/clip-4k.srt");
        if !lavfi_plays() || !srt.exists() {
            eprintln!("skipping: lavfi or {} missing", srt.display());
            return;
        }
        let player = headless_player();
        open(&player, CLIP, None);
        assert!(first_position(&player).is_some());
        player.add_subtitle(&srt);
        let sub = |st: &PlayerState| st.selected(TrackKind::Subtitle).is_some();
        assert!(wait_for(&player, |st| sub(st) && st.subtitle_visible));
        player.apply(PlayerCommand::ToggleSubtitle);
        assert!(wait_for(&player, |st| !st.subtitle_visible), "hidden");
        player.apply(PlayerCommand::ToggleSubtitle);
        assert!(wait_for(&player, |st| st.subtitle_visible), "shown again");
        // Deselected: toggling picks the first track and shows it.
        player.apply(PlayerCommand::SetSubtitle(TrackSelection::Off));
        assert!(wait_for(&player, |st| !sub(st)));
        player.apply(PlayerCommand::SetSubtitleVisible(false));
        assert!(wait_for(&player, |st| !st.subtitle_visible));
        player.apply(PlayerCommand::ToggleSubtitle);
        assert!(wait_for(&player, |st| sub(st) && st.subtitle_visible));
    }

    /// A player playing a 20 s file of the synthetic test data (`lavfi` sources report a
    /// guessed duration); `None` when the data or playback is missing.
    fn end_clip_player() -> Option<Player> {
        let clip = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/rotated/base.mp4");
        if !clip.exists() || !lavfi_plays() {
            eprintln!("skipping: {} or lavfi missing", clip.display());
            return None;
        }
        let player = headless_player();
        open(&player, &clip.to_string_lossy(), None);
        let ready = |st: &PlayerState| st.duration() > 19.0 && st.position > 0.05;
        assert!(wait_for(&player, ready), "clip did not play");
        Some(player)
    }

    /// A seek that would run off the end stops 0.1 s before it, paused and not at eof (so
    /// nothing moves on by itself); a seek back leaves the hold and plays on again.
    #[test]
    fn a_seek_past_the_end_holds_before_it_and_a_seek_back_plays_on() {
        let Some(player) = end_clip_player() else {
            return;
        };
        player.apply(PlayerCommand::Seek(SeekTarget::Relative(100.0)));
        assert!(wait_for(&player, |st| st.paused && st.position > 19.8));
        std::thread::sleep(std::time::Duration::from_millis(400));
        let st = player.state();
        assert!(!st.eof, "reached eof at {}", st.position);
        assert!((19.8..20.0).contains(&st.position), "at {}", st.position);
        assert_eq!(player.end_holds(), 1);
        assert!(player.end_hold_times().is_some());
        // Mashing on changes nothing and does not count as a new hold.
        player.apply(PlayerCommand::Seek(SeekTarget::Relative(10.0)));
        player.apply(PlayerCommand::Seek(SeekTarget::Percent(100.0)));
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(player.end_holds(), 1);
        assert!(!player.state().eof);
        // Back: it was playing before the hold, so it plays again.
        player.apply(PlayerCommand::Seek(SeekTarget::Relative(-10.0)));
        assert!(wait_for(&player, |st| !st.paused && st.position < 15.0));
        assert!(player.end_hold_times().is_none());
    }

    /// With the stop switched off a seek to the end is an ordinary seek: nothing is held.
    #[test]
    fn with_the_stop_off_a_seek_to_the_end_holds_nothing() {
        let Some(player) = end_clip_player() else {
            return;
        };
        player.set_stop_at_end(false);
        player.apply(PlayerCommand::Seek(SeekTarget::Relative(100.0)));
        std::thread::sleep(std::time::Duration::from_millis(600));
        assert_eq!(player.end_holds(), 0);
        assert!(player.end_hold_times().is_none());
    }

    /// A video paused by the user stays paused through the hold and the seek back.
    #[test]
    fn a_paused_video_stays_paused_through_the_end_hold() {
        let Some(player) = end_clip_player() else {
            return;
        };
        player.apply(PlayerCommand::Pause);
        assert!(wait_for(&player, |st| st.paused));
        player.apply(PlayerCommand::Seek(SeekTarget::Absolute(20.0)));
        assert!(wait_for(&player, |st| st.position > 19.8));
        player.apply(PlayerCommand::Seek(SeekTarget::Relative(-5.0)));
        assert!(wait_for(&player, |st| st.position < 16.0));
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(player.state().paused);
    }

    /// A press holds the video paused at the spot and a plain click plays it on from there
    /// without a second seek; a drag ends with one exact seek.
    #[test]
    fn a_seek_bar_press_holds_paused_and_the_release_plays_on() {
        let Some(player) = end_clip_player() else {
            return;
        };
        player.scrub_begin(10.0);
        assert!(player.scrubbing_while_playing());
        assert!(wait_for(&player, |st| st.paused && st.position > 9.9));
        player.scrub(12.0);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(player.state().paused, "playing during the drag");
        player.scrub_end(Some(12.5));
        assert!(!player.scrubbing_while_playing());
        assert!(wait_for(&player, |st| !st.paused && st.position > 12.4));
    }

    #[test]
    fn a_seek_bar_press_on_a_paused_video_leaves_it_paused() {
        let Some(player) = end_clip_player() else {
            return;
        };
        player.apply(PlayerCommand::Pause);
        assert!(wait_for(&player, |st| st.paused));
        player.scrub_begin(5.0);
        assert!(!player.scrubbing_while_playing());
        player.scrub_end(None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let st = player.state();
        assert!(
            st.paused && st.position > 4.9 && st.position < 5.5,
            "at {}",
            st.position
        );
    }

    /// Letting go at the very end holds the video there; seeking back plays on.
    #[test]
    fn a_seek_bar_release_at_the_end_holds_and_remembers_to_play_on() {
        let Some(player) = end_clip_player() else {
            return;
        };
        player.scrub_begin(5.0);
        player.scrub_end(Some(20.0));
        assert!(wait_for(&player, |st| st.paused && st.position > 19.8));
        assert!(player.end_hold_times().is_some());
        player.apply(PlayerCommand::Seek(SeekTarget::Relative(-10.0)));
        assert!(wait_for(&player, |st| !st.paused && st.position < 15.0));
    }

    #[test]
    fn the_press_decision_follows_the_state_before_it() {
        assert!(scrub_resume_decision(false, false, None));
        assert!(!scrub_resume_decision(true, false, None));
        assert!(!scrub_resume_decision(false, true, None));
        assert!(scrub_resume_decision(true, false, Some(true)));
        assert!(!scrub_resume_decision(true, false, Some(false)));
    }

    /// Playing to the end by itself still reaches eof, and a hold is gone once playing resumes.
    #[test]
    fn natural_play_reaches_eof_and_play_leaves_the_hold() {
        let Some(player) = end_clip_player() else {
            return;
        };
        player.apply(PlayerCommand::Seek(SeekTarget::Absolute(20.0)));
        assert!(wait_for(&player, |st| st.paused && st.position > 19.8));
        assert!(player.end_hold_times().is_some());
        player.apply(PlayerCommand::Play);
        assert!(player.end_hold_times().is_none());
        assert!(wait_for(&player, |st| st.eof), "no eof after playing on");
    }

    /// A held video that mpv ran off the end of is put back a little before it, still paused and
    /// still held, so nothing takes it for a natural end.
    #[test]
    fn a_hold_that_ran_off_the_end_is_put_back_and_kept() {
        let Some(player) = end_clip_player() else {
            return;
        };
        player.apply(PlayerCommand::Seek(SeekTarget::Relative(100.0)));
        assert!(wait_for(&player, |st| st.paused && st.position > 19.8));
        player.recover_end_hold();
        assert!(wait_for(&player, |st| (19.3..19.7).contains(&st.position)));
        let st = player.state();
        assert!(st.paused && !st.eof);
        assert!(player.end_hold_times().is_some());
        assert_eq!(player.end_holds(), 1);
    }
}
