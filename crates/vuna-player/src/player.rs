//! One playback session: an mpv instance driven by [`PlayerCommand`]s, publishing [`PlayerState`].

mod composite;
mod hwhold;
mod latest;
mod props;
mod steps;
mod vf;

pub use composite::Composite;
pub use vf::VideoFilterStatus;

use crate::mpv::{Event, PropertyData};
use crate::mpv::{Format, Mpv};
use crate::{Error, lock};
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
    ("container-fps", Format::Double),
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
    // Kept in `Shared::level`, see `Player::audio_level_text`. It changes with every window of
    // sound, so it wakes nobody.
    (LEVEL_PROPERTY, Format::String),
];

/// The label of the filter that measures the loudness of an audio tab (D-083).
const LEVEL_LABEL: &str = "vunalevel";
/// Where mpv reports what that filter measured.
const LEVEL_PROPERTY: &str = "af-metadata/vunalevel";
/// A reading older than this is no reading (paused, seeking, or the filter is gone).
const LEVEL_FRESH: Duration = Duration::from_millis(600);

/// The audio filter of an audio tab: the sound's statistics, from scratch every window of
/// sound, written into the filter's metadata (read back through [`LEVEL_PROPERTY`]; the app
/// takes `lavfi.astats.Overall.RMS_level` from it).
///
/// Only the two options every FFmpeg mpv runs on has (`measure_perchannel` and
/// `measure_overall`, which would keep the metadata small, need FFmpeg 4.4): an option the
/// libavfilter does not know fails the filter, and mpv then plays the file without sound. Should
/// the filter fail all the same, the file is loaded again without it (see [`MeterRetry`]).
fn level_filter() -> String {
    format!("@{LEVEL_LABEL}:lavfi=[astats=metadata=1:reset=1]")
}

/// The `af` chain to set when the app asks for `filters` (the video editor's): with the level
/// meter last while the files are an audio view, so the editor's filters do not stop it and it
/// measures what is heard.
fn audio_filter_chain(filters: &str, audio_view: bool) -> String {
    match (filters.trim().is_empty(), audio_view) {
        (_, false) => filters.to_owned(),
        (true, true) => level_filter(),
        (false, true) => format!("{filters},{}", level_filter()),
    }
}

/// A load with the level meter, kept until mpv says how it went: should the meter's filter fail
/// (mpv then turns the sound off, or ends a file that has nothing else), the file is loaded
/// again the same way without it. Taken by the first answer, so it is tried once.
#[derive(Debug, Clone, PartialEq)]
struct MeterRetry {
    /// The file, as given to `loadfile`.
    path: String,
    /// The per-file options of the load, without the meter.
    options: String,
    /// The load did not ask for the sound to be off.
    wants_audio: bool,
}

/// Whether the meter's filter took the sound of a file that loaded: mpv deselected the audio
/// (`aid` is `no`) of a file that has an audio track, and the load had not asked for that.
fn meter_broke_audio(aid: &str, track_list: &str, wants_audio: bool) -> bool {
    wants_audio
        && matches!(aid.trim(), "no" | "false")
        && track_list.replace(' ', "").contains("\"type\":\"audio\"")
}

/// `value` as one of mpv's per-file options, whatever characters it holds: mpv's `%len%`
/// quoting (a length in bytes, then exactly that many bytes).
fn quoted_option(name: &str, value: &str) -> String {
    format!("{name}=%{}%{value}", value.len())
}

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
    /// Applies the video editor's composites (`composite.rs`), started with the first one.
    compositor: Mutex<Option<composite::Compositor>>,
    /// Applies the video editor's video filters (`vf.rs`), started with the first one.
    vf: Mutex<Option<vf::VfWorker>>,
    /// Copy-back hardware decoding while a composite or a video filter is set (`hwhold.rs`).
    hwdec_hold: hwhold::SharedHold,
    /// The hold of filters set by [`Player::try_set_video_filter`].
    vf_sync_hold: Mutex<hwhold::Holder>,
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
    /// The files loaded from now on are audio shown by the app's own view (D-083): mpv draws no
    /// cover art, and the loudness is measured. See [`Player::set_audio_view`].
    audio_view: AtomicBool,
    /// The last loudness reading (the filter's metadata as text) and when it came.
    level: Mutex<Option<(String, Instant)>>,
    /// The load in flight has the level meter: how to load it again without, see [`MeterRetry`].
    meter_retry: Mutex<Option<MeterRetry>>,
    /// Tests: the meter's filter to use instead of [`level_filter`] (one that fails).
    #[cfg(test)]
    test_meter: Mutex<Option<String>>,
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
    /// Counts the loads asked for; `started` is the count when the last `start-file` came, and
    /// `settled` when the last file loaded or failed. The composite waits for `settled` to
    /// reach `asked` before it looks at the tracks (those of the old file are gone then).
    asked: u64,
    started: u64,
    settled: u64,
    /// Playback has restarted after the current file loaded.
    frame_ready: bool,
}

impl LoadState {
    /// A restart from an older file must not uncover the next file's texture.
    fn frame_restarted(&mut self) -> bool {
        if self.frame_ready
            || self.asked == 0
            || self.started != self.asked
            || self.settled != self.asked
        {
            return false;
        }
        self.frame_ready = true;
        true
    }
}

/// A video stopped just before its end by a seek.
struct EndHold {
    /// It was playing before the seek: seeking back plays it on.
    was_playing: bool,
    /// The hold began.
    began: Instant,
    /// The hold began, or a forward press last arrived.
    last: Instant,
    /// How many forward presses arrived since the hold began (each one starts the wait over).
    presses: u64,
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
    pub(crate) fn with_deinterlace(
        on_change: impl Fn() + Send + Sync + 'static,
        deinterlace: bool,
    ) -> Result<Self, Error> {
        let mpv = Mpv::with_initializer(|init| {
            // Required: without these vuna does not work as designed.
            init.set_property("vo", "libmpv")?;
            init.set_property("keep-open", "yes")?;
            init.set_property("input-default-bindings", "no")?;
            init.set_property("config", "no")?;
            // No scripts: none of the user's mpv folder, and not mpv's own on-screen controller
            // or youtube-dl hook. A libmpv built without Lua (vuna's LGPL builds) has none of
            // these options, and nothing to turn off.
            set_optional(&init, "load-scripts", "no");
            set_optional(&init, "osc", "no");
            set_optional(&init, "ytdl", "no");
            // Nice to have: a libmpv that rejects one of these still plays, so only warn.
            // `high-quality` is mpv 0.37's name for the deprecated `gpu-hq` alias.
            if let Err(e) = init.set_property("profile", "high-quality") {
                tracing::debug!("mpv profile high-quality unavailable ({e}), trying gpu-hq");
                set_optional(&init, "profile", "gpu-hq");
            }
            set_optional(&init, "hwdec", "auto-safe");
            set_optional(&init, "sub-auto", "fuzzy");
            set_optional(&init, "volume-max", 100);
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
            audio_view: AtomicBool::new(false),
            level: Mutex::new(None),
            meter_retry: Mutex::new(None),
            #[cfg(test)]
            test_meter: Mutex::new(None),
            on_change: Box::new(on_change),
        });

        // A second client handle on the same core, so events can be waited for on another thread.
        // Unnamed: mpv picks a name that no other client of the core has.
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
        let hwdec_hold = hwhold::SharedHold::default();
        Ok(Player {
            commands: events_client,
            vf_sync_hold: Mutex::new(hwhold::Holder::new(mpv.clone(), hwdec_hold.clone())),
            mpv,
            shared,
            events: Some(events),
            compositor: Mutex::new(None),
            vf: Mutex::new(None),
            hwdec_hold,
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

    /// The position (seconds) and whether it moves (not paused, not at the end), without a copy
    /// of the whole state: for something that asks many times a second.
    pub fn clock(&self) -> (f64, bool) {
        let st = self.shared.state();
        (st.position, !st.paused && !st.eof)
    }

    /// The A-B repeat as mpv has it, and the delays as they were last set.
    pub fn sync(&self) -> SyncInfo {
        *self.shared.sync()
    }

    /// Why the file last handed to the player could not be opened, until the next load starts.
    pub fn load_failure(&self) -> Option<LoadFailure> {
        self.shared.load().failure.clone()
    }

    /// mpv has restarted playback after loading the current file.
    pub fn first_frame_ready(&self) -> bool {
        self.shared.load().frame_ready
    }

    pub(crate) fn mpv(&self) -> &Arc<Mpv> {
        &self.mpv
    }

    /// Called by the renderer once mpv can draw. Starts a waiting `Open`.
    pub(crate) fn renderer_attached(&self) {
        self.shared.renderer_attached.store(true, Ordering::SeqCst);
        if let Some((path, options)) = lock(&self.shared.pending_open).take() {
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
                lock(&self.shared.end_hold).take();
                self.set_flag_async("pause", false)
            }
            PlayerCommand::Pause => self.set_flag_async("pause", true),
            PlayerCommand::TogglePause => {
                lock(&self.shared.end_hold).take();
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
                let next = lock(&self.shared.steps).press(forward, Instant::now());
                match next {
                    Some(step) => issue_step(&self.commands, &self.shared, step),
                    None => {
                        // The press waits for the event thread, which may be asleep.
                        // SAFETY: valid handle; waking is always allowed.
                        unsafe { crate::mpv::sys::mpv_wakeup(self.commands.ctx()) };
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
            PlayerCommand::SetLoop(on) => self.set_loop(on),
            PlayerCommand::AdjustSubtitleDelay(d) => self.add_delay("sub-delay", d),
            PlayerCommand::SetSubtitleDelay(d) => self.set_delay("sub-delay", d),
            PlayerCommand::AdjustAudioDelay(d) => self.add_delay("audio-delay", d),
            PlayerCommand::SetAudioDelay(d) => self.set_delay("audio-delay", d),
            PlayerCommand::SetViewZoom { zoom, pan_x, pan_y } => {
                // mpv counts the zoom in powers of two.
                let log2 = zoom.clamp(1.0, 16.0).log2();
                self.set_async("video-zoom", log2)
                    .and_then(|()| self.set_async("video-pan-x", pan_x.clamp(-4.0, 4.0)))
                    .and_then(|()| self.set_async("video-pan-y", pan_y.clamp(-4.0, 4.0)))
            }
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
        let held = lock(&self.shared.end_hold).take();
        let resume = {
            let st = self.shared.state();
            scrub_resume_decision(st.paused, st.eof, held.map(|h| h.was_playing))
        };
        *lock(&self.shared.scrub_resume) = Some(resume);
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
        let Some(resume) = *lock(&self.shared.scrub_resume) else {
            return;
        };
        // Still marked as a gesture while seeking, so a hold made here remembers `resume`.
        if let Some(t) = exact
            && let Err(e) = self.seek(SeekTarget::Absolute(t))
        {
            tracing::warn!("mpv command failed: {e}");
        }
        lock(&self.shared.scrub_resume).take();
        if resume && lock(&self.shared.end_hold).is_none() {
            let _ = self.set_flag_async("pause", false);
        }
        (self.shared.on_change)();
    }

    /// The video is held paused by a seek bar press that will play it on when let go.
    pub fn scrubbing_while_playing(&self) -> bool {
        *lock(&self.shared.scrub_resume) == Some(true)
    }

    /// A seek by the user, a key or an assistant. One that would reach the end stops just before
    /// it and pauses there (mpv would end the file, and autoplay would move on); a seek that
    /// lands inside leaves the hold and plays on if the video was playing before it.
    fn seek(&self, target: SeekTarget) -> crate::mpv::Result<()> {
        let landing = {
            let st = self.shared.state();
            let starts: Vec<f64> = st.chapters.iter().map(|c| c.time).collect();
            let stop = self.shared.stop_at_end.load(Ordering::SeqCst);
            seek_end::land(target, st.position, st.duration(), &starts, stop)
        };
        match landing {
            Landing::Nowhere => Ok(()),
            Landing::Seek(t) => {
                let held = lock(&self.shared.end_hold).take();
                let result = self.command_async(&["seek", &format!("{t:.3}"), "absolute+exact"]);
                let dragging = lock(&self.shared.scrub_resume).is_some();
                if !dragging && held.is_some_and(|h| h.was_playing) {
                    let _ = self.set_flag_async("pause", false);
                }
                result
            }
            Landing::End(t) => {
                let new_hold = {
                    let mut hold = lock(&self.shared.end_hold);
                    match hold.as_mut() {
                        Some(h) => {
                            h.last = Instant::now();
                            h.presses += 1;
                            false
                        }
                        None => {
                            let st = self.shared.state();
                            let now = Instant::now();
                            let dragging = *lock(&self.shared.scrub_resume);
                            *hold = Some(EndHold {
                                was_playing: dragging.unwrap_or(!st.paused && !st.eof),
                                began: now,
                                last: now,
                                presses: 0,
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

    /// Whether the files loaded from now on are music or spoken audio that the app shows in its
    /// own view (D-083). Then each load gets two per-file options, which mpv takes back when
    /// the file ends: `audio-display=no` (mpv would show the embedded cover as the picture) and
    /// a labelled `astats` filter whose readings [`Player::audio_level_text`] gives. A video
    /// loaded after it plays with neither.
    pub fn set_audio_view(&self, on: bool) {
        self.shared.audio_view.store(on, Ordering::SeqCst);
        if !on {
            lock(&self.shared.level).take();
        }
    }

    /// The loudness of the audio playing, as mpv reports the measuring filter's metadata (see
    /// `vuna_audio::level::parse_rms_dbfs`). `None` when there is no fresh reading: not an audio
    /// view, paused, or the filter could not be made. Never waits for mpv.
    pub fn audio_level_text(&self) -> Option<String> {
        lock(&self.shared.level)
            .as_ref()
            .filter(|(_, at)| at.elapsed() < LEVEL_FRESH)
            .map(|(text, _)| text.clone())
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
        let hold = lock(&self.shared.end_hold);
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
        if let Some(h) = lock(&self.shared.end_hold).as_mut() {
            h.last = Instant::now();
            h.presses += 1;
        }
    }

    /// How many forward presses the hold has taken so far (0 without a hold). It goes up with
    /// every press that starts the wait over.
    pub fn end_hold_presses(&self) -> u64 {
        self.shared
            .end_hold
            .lock()
            .unwrap()
            .as_ref()
            .map_or(0, |h| h.presses)
    }

    /// Lets go of the end hold without playing (the app moves on to another video).
    pub fn clear_end_hold(&self) {
        lock(&self.shared.end_hold).take();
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

    /// The video filters (mpv's `vf`, in mpv's option syntax), as the video editor's masks use
    /// them to show what the export will draw. An empty string removes them. Applied on a thread
    /// of its own (the latest call wins), with hardware decoding switched to its copy-back kind
    /// while a filter is set (frames on the GPU are refused by the filters, see
    /// `player/hwhold.rs`). A filter mpv refuses is not left half applied: no filter is set and
    /// [`Player::video_filter_status`] says why. Clearing lets go of the copy-back decoding of a
    /// filter set by [`Player::try_set_video_filter`] too.
    pub fn set_video_filter(&self, filters: &str) {
        if filters.is_empty() {
            lock(&self.vf_sync_hold).set(false);
        }
        let mut slot = lock(&self.vf);
        if slot.is_none() {
            if filters.is_empty() && !self.has_video_filter() {
                return;
            }
            *slot = vf::VfWorker::start(self.holder());
        }
        match slot.as_ref() {
            Some(w) => w.set(filters),
            None => {
                if let Err(e) = self.try_set_video_filter(filters) {
                    tracing::warn!("video filter not set: {e}");
                }
            }
        }
    }

    /// How the last [`Player::set_video_filter`] went: whether mpv draws what was asked, or why
    /// not. The editor polls it to tell the user that the preview shows no masks.
    pub fn video_filter_status(&self) -> VideoFilterStatus {
        lock(&self.vf)
            .as_ref()
            .map(vf::VfWorker::status)
            .unwrap_or_default()
    }

    /// [`Player::set_video_filter`] on the caller's thread, waiting for mpv: `Err` with mpv's
    /// reason when it refuses the filters (none are set then).
    pub fn try_set_video_filter(&self, filters: &str) -> Result<(), Error> {
        // A filter set this way holds copy-back decoding until it is cleared either way.
        let result = vf::apply(&mut lock(&self.vf_sync_hold), filters).map_err(Error::Other);
        // Cleared: the worker's filter (and its hold) goes too, and nothing it still has to
        // apply comes back after this.
        if filters.is_empty()
            && let Some(w) = lock(&self.vf).as_ref()
        {
            w.set("");
        }
        result
    }

    /// A new part of the hold of copy-back decoding.
    fn holder(&self) -> hwhold::Holder {
        hwhold::Holder::new(self.mpv.clone(), self.hwdec_hold.clone())
    }

    fn has_video_filter(&self) -> bool {
        self.mpv
            .get_property::<String>("vf")
            .is_ok_and(|v| !v.is_empty())
    }

    /// Draws the picture from the main video and extra video tracks through a graph (mpv's
    /// `lavfi-complex`), for the video editor's videos placed over the picture; `None` takes it
    /// off and selects the main video again. Applied on a thread of its own, the latest call
    /// winning. See `player/composite.rs`.
    pub fn set_composite(&self, composite: Option<Composite>) {
        let mut slot = lock(&self.compositor);
        if slot.is_none() {
            if composite.is_none() {
                return;
            }
            let shared = Arc::downgrade(&self.shared);
            let settled = move || {
                shared.upgrade().is_none_or(|s| {
                    let l = s.load();
                    l.settled >= l.asked
                })
            };
            *slot = composite::Compositor::start(self.holder(), Box::new(settled));
        }
        if let Some(c) = slot.as_ref() {
            c.set(composite);
        }
    }

    /// Plays every file over and over (`loop-file`), for previews: they never run out.
    pub fn set_looping(&self, on: bool) {
        let _ = self.set_async("loop-file", if on { "inf" } else { "no" });
    }

    /// mpv takes `no` for an end that is not set.
    fn set_ab_loop(&self, a: Option<f64>, b: Option<f64>) -> crate::mpv::Result<()> {
        let point = |t: Option<f64>| t.map_or_else(|| "no".to_owned(), |t| format!("{t:.3}"));
        // Known at once, so a second press before mpv answers sees it.
        self.shared.sync().ab = AbLoop { a, b };
        self.set_async("ab-loop-a", point(a))?;
        self.set_async("ab-loop-b", point(b))
    }

    /// Loops the whole file (`loop-file`). Known at once, like the A-B repeat.
    fn set_loop(&self, on: bool) -> crate::mpv::Result<()> {
        self.shared.sync().looping = on;
        self.set_async("loop-file", if on { "inf" } else { "no" })
    }

    /// Moves a delay (`sub-delay`, `audio-delay`) by `by` seconds, inside the limit. A key held
    /// down sends presses faster than mpv answers, so the delay is worked out here, from the last
    /// value set, and set absolutely.
    fn add_delay(&self, name: &str, by: f64) -> crate::mpv::Result<()> {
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

    fn set_delay(&self, name: &str, seconds: f64) -> crate::mpv::Result<()> {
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
    fn set_async(&self, name: &str, value: impl std::fmt::Display) -> crate::mpv::Result<()> {
        let value = value.to_string();
        self.command_async(&["set", name, &value])
    }

    /// Takes the frame now on screen at full source resolution (no OSD; the subtitles on it
    /// when `subtitles`) on a background thread and hands it to `done` there. Never blocks the
    /// caller, and playback carries on meanwhile.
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
    fn set_flag_async(&self, name: &str, value: bool) -> crate::mpv::Result<()> {
        self.command_async(&["set", name, if value { "yes" } else { "no" }])
    }

    /// Queues a command without waiting for mpv to run it. The UI thread must never block on the
    /// mpv core, which can be busy decoding (e.g. while seeking repeatedly during a drag).
    fn command_async(&self, args: &[&str]) -> crate::mpv::Result<()> {
        send_async(&self.commands, args)
    }

    /// Looks again for the subtitle and audio files beside the current video (`sub-auto`): the
    /// folder could not be read when it opened (the App Sandbox, before the user opened it).
    pub fn rescan_external_files(&self) {
        if let Err(e) = self.command_async(&["rescan-external-files", "keep-selection"]) {
            tracing::warn!("rescan-external-files failed: {e}");
        }
    }

    /// Loads an external subtitle file for the current video and shows it.
    pub fn add_subtitle(&self, path: &Path) {
        let path = path.to_string_lossy();
        if let Err(e) = self.command_async(&["sub-add", &path, "select"]) {
            tracing::warn!("sub-add failed: {e}");
        }
        let _ = self.set_flag_async("sub-visibility", true);
    }

    /// As [`Player::add_subtitle`], for a file whose language is known (a code such as `ja`):
    /// the track is named by it, as a file found next to the video would be.
    pub fn add_subtitle_in(&self, path: &Path, language: &str) {
        let path = path.to_string_lossy();
        if let Err(e) = self.command_async(&["sub-add", &path, "select", "", language]) {
            tracing::warn!("sub-add failed: {e}");
        }
        let _ = self.set_flag_async("sub-visibility", true);
    }

    /// Plays the sound of `path` instead of the video's own (`audio-add ... select`): the file
    /// is lined up with the video's timeline from 0, as an external track. `None` takes the
    /// external track that plays away again (`audio-remove`) and selects `restore` (or lets mpv
    /// choose). For the video editor, which renders its edited sound to a file.
    pub fn play_external_audio(&self, path: Option<&Path>, restore: Option<i64>) {
        match path {
            Some(path) => {
                let path = path.to_string_lossy();
                if let Err(e) = self.command_async(&["audio-add", &path, "select"]) {
                    tracing::warn!("audio-add failed: {e}");
                }
            }
            None => {
                if let Err(e) = self.command_async(&["audio-remove"]) {
                    tracing::warn!("audio-remove failed: {e}");
                }
                let aid = restore.map_or_else(|| "auto".to_string(), |id| id.to_string());
                let _ = self.set_async("aid", aid);
            }
        }
    }

    /// Sets mpv's audio filter chain (`af`), in mpv's own syntax; empty takes it off. For the
    /// video editor, which turns a part of the edited sound up or down while its volume slider
    /// moves, before the sound is made again.
    ///
    /// While the files are an audio view (D-083) the level meter stays at the end of the chain,
    /// so the editor opened on a song does not stop the picture following the sound. Set during
    /// the file, `af` is put back as the file found it when it ends, like the per-file meter.
    pub fn set_audio_filter(&self, filters: &str) {
        let chain = audio_filter_chain(filters, self.shared.audio_view.load(Ordering::SeqCst));
        if let Err(e) = self.set_async("af", chain) {
            tracing::warn!("audio filter not set: {e}");
        }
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
        self.shared.load().frame_ready = false;
        // A video waits for the renderer (mpv's video output needs it), but music and spoken
        // audio in the app's own view draw nothing through mpv (`audio-display=no`): they start
        // at once, so a song opened in a tab whose window has not drawn yet (hidden, minimised,
        // display asleep) still plays.
        if self.shared.renderer_attached.load(Ordering::SeqCst)
            || self.shared.audio_view.load(Ordering::SeqCst)
        {
            lock(&self.shared.pending_open).take();
            self.load(&path, &options);
        } else {
            *lock(&self.shared.pending_open) = Some((path, options));
        }
    }

    fn load(&self, path: &str, how: &OpenOptions) {
        lock(&self.shared.end_hold).take();
        {
            let mut load = self.shared.load();
            load.asked += 1;
            load.frame_ready = false;
        }
        // A composite belongs to the file it was made for (`lavfi-complex` would outlive it).
        if let Some(c) = lock(&self.compositor).as_ref() {
            let _ = self.command_async(&["set", "lavfi-complex", ""]);
            c.forget();
        }
        {
            let mut load = self.shared.load();
            load.requested = Some(path.to_owned());
            load.failure = None;
        }
        // Where a video is looped and how it is lined up belong to the video: the next file
        // starts plain.
        let _ = self.set_ab_loop(None, None);
        let _ = self.set_loop(false);
        let _ = self.set_delay("sub-delay", 0.0);
        let _ = self.set_delay("audio-delay", 0.0);
        // So is the zoom of the picture.
        let _ = self.set_async("video-zoom", 0.0);
        let _ = self.set_async("video-pan-x", 0.0);
        let _ = self.set_async("video-pan-y", 0.0);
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
        let mut retry = None;
        if self.shared.audio_view.load(Ordering::SeqCst) {
            options.push("audio-display=no".to_owned());
            retry = Some(MeterRetry {
                path: path.to_owned(),
                options: options.join(","),
                wants_audio: how.audio != Some(None),
            });
            options.push(quoted_option("af", &self.meter_filter()));
        }
        *lock(&self.shared.meter_retry) = retry;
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
            // No file starts: nothing for a composite to wait for.
            let mut load = self.shared.load();
            load.settled = load.asked;
        }
    }

    /// Queues a command given as named arguments (`name` is the command), without waiting for
    /// mpv to run it. Unlike [`Player::command_async`], a command mpv cannot parse (an unknown
    /// argument name, say) is an error.
    fn command_named_async(&self, args: &[(&str, &str)]) -> Result<(), String> {
        send_named_async(&self.commands, args)
    }

    /// Tests: the loads from now on put `filter` on as the level meter.
    #[cfg(test)]
    pub(crate) fn set_test_meter(&self, filter: &str) {
        *lock(&self.shared.test_meter) = Some(filter.to_owned());
    }

    /// The level meter's filter, as loads put it on an audio view.
    fn meter_filter(&self) -> String {
        #[cfg(test)]
        if let Some(broken) = lock(&self.shared.test_meter).clone() {
            return broken;
        }
        level_filter()
    }

    fn select(&self, kind: TrackKind, sel: TrackSelection) -> crate::mpv::Result<()> {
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
    fn toggle_subtitle(&self) -> crate::mpv::Result<()> {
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
        // The composite and filter threads stop first (they wait for mpv, which is about to
        // quit).
        drop(lock(&self.compositor).take());
        drop(lock(&self.vf).take());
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
        lock(&self.load)
    }

    fn sync(&self) -> MutexGuard<'_, SyncInfo> {
        lock(&self.sync)
    }

    fn state(&self) -> MutexGuard<'_, PlayerState> {
        lock(&self.state)
    }
}

/// Sets an option vuna can do without; failure is only logged.
fn set_optional<T: crate::mpv::SetData>(
    init: &crate::mpv::MpvInitializer<'_>,
    name: &str,
    value: T,
) {
    match init.set_property(name, value) {
        Ok(()) => {}
        // Expected: this libmpv was built without it.
        Err(e) if e.is_not_found() => tracing::debug!("mpv option {name}: not in this libmpv"),
        Err(e) => tracing::warn!("mpv option {name} not applied: {e}"),
    }
}

/// See [`Player::command_async`].
fn send_async(mpv: &Mpv, args: &[&str]) -> crate::mpv::Result<()> {
    let owned: Vec<std::ffi::CString> = args
        .iter()
        .map(|a| std::ffi::CString::new(*a))
        .collect::<Result<_, _>>()
        .map_err(|_| crate::mpv::Error::Null)?;
    let mut ptrs: Vec<*const std::ffi::c_char> = owned.iter().map(|c| c.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    // SAFETY: valid handle; mpv copies the arguments before returning.
    let err = unsafe { crate::mpv::sys::mpv_command_async(mpv.ctx(), 0, ptrs.as_mut_ptr()) };
    if err < 0 {
        return Err(crate::mpv::Error::Raw(err));
    }
    Ok(())
}

/// Sends a frame step to mpv. A combined backward step is a paused exact seek computed from the
/// position and frame rate (mpv has no count for `frame-back-step`); without them it falls back
/// to single steps.
fn issue_step(mpv: &Mpv, shared: &Shared, step: Step) -> crate::mpv::Result<()> {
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
                    lock(&shared.steps).defer_back(n - 1);
                    send_async(mpv, &["frame-back-step"])
                }
            }
        }
    };
    if result.is_err() && matches!(step, Step::Back(_)) {
        // Nothing will report this one finished.
        lock(&shared.steps).reset();
    }
    result
}

/// [`Player::command_named_async`] on any handle of the core.
fn send_named_async(mpv: &Mpv, args: &[(&str, &str)]) -> Result<(), String> {
    let mut map = crate::ffi::StrNodeList::map(args)?;
    // SAFETY: valid handle; the node and everything it points to live until the call returns,
    // and mpv parses it into its own command before returning (it neither keeps nor frees our
    // memory).
    let err = unsafe { crate::mpv::sys::mpv_command_node_async(mpv.ctx(), 0, map.as_mut_ptr()) };
    if err < 0 {
        return Err(format!("{} ({err})", crate::mpv::error_str(err)));
    }
    Ok(())
}

/// Loads the file of `retry` again without the level meter (see [`MeterRetry`]).
fn load_without_meter(mpv: &Mpv, retry: &MeterRetry) -> bool {
    tracing::warn!(
        "the level meter of {} failed; loading it again without",
        retry.path
    );
    let mut args = vec![
        ("name", "loadfile"),
        ("url", retry.path.as_str()),
        ("flags", "replace"),
    ];
    if !retry.options.is_empty() {
        args.push(("options", retry.options.as_str()));
    }
    match send_named_async(mpv, &args) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("loadfile without the meter failed: {e}");
            false
        }
    }
}

/// Runs `f` on the step queue and sends what it returns.
fn run_steps(mpv: &Mpv, shared: &Shared, f: impl FnOnce(&mut StepQueue, Instant) -> Option<Step>) {
    let next = f(&mut lock(&shared.steps), Instant::now());
    if let Some(step) = next
        && let Err(e) = issue_step(mpv, shared, step)
    {
        tracing::warn!("frame step failed: {e}");
    }
}

/// A change of the A-B repeat, into what the app reads.
fn apply_sync_property(sync: &mut SyncInfo, name: &str, change: &PropertyData<'_>) {
    match (name, change) {
        ("ab-loop-a", PropertyData::Str(t)) => sync.ab.a = AbLoop::parse_point(t),
        ("ab-loop-b", PropertyData::Str(t)) => sync.ab.b = AbLoop::parse_point(t),
        _ => {}
    }
}

fn event_loop(client: &Mpv, shared: Arc<Shared>, deinterlace: bool) {
    let mut deinterlace = crate::AutoDeinterlace::new(deinterlace);
    while !shared.shutdown.load(Ordering::SeqCst) {
        run_steps(client, &shared, StepQueue::tick);
        // Frame steps that wait for a moment need waking up in time (`Player::apply` nudges us).
        let wait = lock(&shared.steps).next_deadline().map_or(0.5, |d| {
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
                name: LEVEL_PROPERTY,
                change,
                ..
            }) => {
                *lock(&shared.level) = match change {
                    PropertyData::Str(text) => Some((text.to_owned(), Instant::now())),
                    _ => None,
                };
                false
            }
            Ok(Event::PropertyChange {
                name: name @ ("ab-loop-a" | "ab-loop-b"),
                change,
                ..
            }) => {
                apply_sync_property(&mut shared.sync(), name, &change);
                true
            }
            // Only the player sets the delays, and it wrote down the newest one as it did
            // (`Player::set_delay`). mpv may still be telling of one before that: taken as the
            // delay, the next press would count from it, and a press would be lost.
            Ok(Event::PropertyChange {
                name: "sub-delay" | "audio-delay",
                ..
            }) => true,
            Ok(Event::PropertyChange { name, change, .. }) => {
                apply_property(&mut shared.state(), name, change);
                true
            }
            Ok(Event::StartFile) => {
                // A reading of the file before is not one of this file.
                lock(&shared.level).take();
                {
                    let mut load = shared.load();
                    load.loading = true;
                    load.started = load.asked;
                }
                lock(&shared.steps).reset();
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
                shared.load().frame_restarted()
            }
            Ok(Event::FileLoaded) => {
                // The meter's filter failed and mpv went on without the sound: again without it.
                let retry = lock(&shared.meter_retry).take();
                if let Some(retry) = retry {
                    let aid = client.get_property::<String>("aid").unwrap_or_default();
                    let tracks = client
                        .get_property::<String>("track-list")
                        .unwrap_or_default();
                    if meter_broke_audio(&aid, &tracks, retry.wants_audio)
                        && load_without_meter(client, &retry)
                    {
                        continue;
                    }
                }
                {
                    let mut load = shared.load();
                    load.loading = false;
                    load.settled = load.started;
                }
                lock(&shared.end_hold).take();
                shared.state().eof = false;
                true
            }
            Ok(_) => false,
            Err(e) => {
                tracing::debug!("mpv event error: {e}");
                // The only error event that comes between a file starting and loading is the
                // end of a file that could not be opened.
                // A file with nothing but the sound ends at once when the meter's filter fails:
                // again without it, and no failure to report.
                if matches!(e, crate::mpv::Error::Raw(_)) && shared.load().loading {
                    let retry = lock(&shared.meter_retry).take();
                    if let Some(retry) = retry
                        && load_without_meter(client, &retry)
                    {
                        continue;
                    }
                }
                let mut load = shared.load();
                match (e, load.loading) {
                    (crate::mpv::Error::Raw(code), true) => {
                        load.loading = false;
                        load.settled = load.started;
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
mod composite_tests;
#[cfg(test)]
mod vf_tests;

#[cfg(test)]
mod rotation_tests;

#[cfg(test)]
mod step_tests;

#[cfg(test)]
mod tests;
