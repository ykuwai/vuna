//! Re-recording a part of the video from the microphone (`vuna-record`).
//!
//! A take goes: the permission (asked once, the answer arrives on another thread), the
//! microphone opened on a worker (`Recorder::start` waits for the count-in's output), then, in
//! this order and never overlapping: the count-in of three beeps a second apart while the video
//! waits; on the beat after the last beep the video starts [`RUN_UP`] before the range (the
//! run-up, to hear the lines before one's part); the take as the video reaches the range, stopped
//! at its end (plus a short tail kept in the file) or by the user. The microphone already records
//! during the run-up; that part is trimmed off, so the finished WAV becomes a
//! [`ClipKind::Recording`] clip of the range. A range without an end (recording from
//! the playhead "until Stop") runs until the user stops it, also past the end of the video: the
//! player then waits on the last frame and [`Recording::timeline_at`] says where the take is.
//!
//! Nothing here touches the window or the player: [`Recording::pump`] says what the player must
//! do, so the whole flow runs in tests on `vuna_record::fake::FakeBackend`.
//!
//! Alignment. The take's first sample was captured at `TakeSummary::start` (input latency
//! already taken off by `vuna-record`). The video was started when the Play command went out
//! (`played`), which may be a little after the cue; the picture the user follows lags mpv's
//! clock by [`PLAYER_DELAY`]. So the sample belongs at
//! `cue.media_time_at(start) - (played - cue.at) - PLAYER_DELAY`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_record::{
    CountIn, DeviceChoice, Downmix, MicPermission, PlaybackCue, RecordError, Take, TakeRequest,
    TakeState,
};
use vuna_videoedit::{AudioClip, ClipKind, ClipMode};

use crate::sync::MutexExt;

/// How much later than mpv's clock the user sees and hears the video once it plays: the time
/// from the Play command to the first frame on screen and the audio output's buffer. A fixed
/// estimate per system (CoreAudio's output is short; WASAPI shared mode and PulseAudio or
/// PipeWire usually buffer more), to which the user's own "Audio delay for recording" is added
/// (see [`player_delay`]).
pub(super) const PLAYER_DELAY: f64 = if cfg!(target_os = "macos") {
    0.05
} else {
    0.10
};

/// The user's adjustment can move the delay this far either way, milliseconds.
pub(super) const DELAY_OFFSET_RANGE: (f64, f64) = (-300.0, 500.0);

/// The delay a take is placed with: the output's latency when the player can tell it, else the
/// system's estimate, plus the user's offset (`offset_ms`, from the microphone settings).
///
/// HOOK (measured latency): once `vuna-record` / `vuna-player` expose the output latency they
/// measure, pass it as `measured` (seconds) and it replaces [`PLAYER_DELAY`]; the user's offset
/// still applies on top.
pub(super) fn player_delay(measured: Option<f64>, offset_ms: f64) -> f64 {
    let base = measured
        .filter(|m| m.is_finite() && *m >= 0.0)
        .unwrap_or(PLAYER_DELAY);
    let offset = if offset_ms.is_finite() {
        offset_ms.clamp(DELAY_OFFSET_RANGE.0, DELAY_OFFSET_RANGE.1)
    } else {
        0.0
    };
    (base + offset / 1000.0).max(0.0)
}
/// The take keeps running this long after the range, so its end edge can be dragged out a
/// little.
pub(super) const TAIL: Duration = Duration::from_millis(250);
/// The video never starts sooner than this after the microphone opened.
const MIN_LEAD: Duration = Duration::from_millis(300);
/// The run-up: after the beeps the video plays this long before the range (less when the range
/// is nearer the start), seconds. Fixed, not a setting.
pub(super) const RUN_UP: f64 = 2.0;
/// A quiet moment before the first beep: the take's chip shows first, so the beeps do not come
/// as a surprise.
pub(super) const READY: Duration = Duration::from_millis(600);
/// A take shorter than this is no clip.
const SHORTEST: f64 = 0.02;

/// Opens a take (`Recorder::start` on the system's audio, or a fake one in tests).
pub(super) type Starter = Arc<dyn Fn(TakeRequest) -> Result<Take, RecordError> + Send + Sync>;

/// The system's microphone.
pub(super) fn system_starter() -> Starter {
    Arc::new(|req| vuna_record::Recorder::system().start(req))
}

/// Something the player must do for the take.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum PlayerStep {
    Pause,
    Seek(f64),
    Play,
    Mute(bool),
}

/// How a take ended.
#[derive(Debug)]
pub(super) enum Ended {
    /// A clip to put on the timeline. `warning`: the microphone went away during the take, or
    /// writing stopped early (the file holds what came before); `gaps`: seconds of silence put
    /// in where the microphone delivered nothing.
    Clip {
        clip: AudioClip,
        warning: Option<TakeWarning>,
        gaps: f64,
    },
    /// Stopped before the take started (no file), or too short: nothing to add.
    Nothing,
    /// Only exact zeros arrived: most likely a refused permission or a muted input. The file
    /// was removed.
    Silent,
    Failed(RecordError),
}

/// Why a take that was kept is not all there.
#[derive(Debug)]
pub(super) enum TakeWarning {
    /// The microphone stopped (unplugged): the take ends where it did.
    Device(RecordError),
    /// Writing stopped early (a full disk, the size a WAV file can hold).
    Short(RecordError),
}

#[allow(clippy::large_enum_variant)]
enum Phase {
    /// Waiting for the answer to the system's permission prompt.
    Asking(Arc<Mutex<Option<bool>>>),
    /// The microphone is being opened on a worker.
    Opening(Arc<Mutex<Option<Result<Take, RecordError>>>>),
    /// The count-in, then the take.
    Running {
        take: Take,
        cue: PlaybackCue,
        played: Option<Instant>,
        /// `None` for a range without an end: only the user stops it.
        stop_at: Option<Instant>,
    },
    Over,
}

/// One take in progress.
pub(super) struct Recording {
    pub range: (f64, f64),
    pub mode: ClipMode,
    /// The WAV file (absolute) and the path the clip keeps (relative to the video's folder).
    pub dest: PathBuf,
    pub rel: PathBuf,
    /// The run-up of this take, seconds ([`RUN_UP`], shorter near the start of the video).
    pub pre_roll: f64,
    /// The video's own sound plays during the take.
    pub hear_video: bool,
    /// Where the player was and whether it played when the take was asked for: a take stopped
    /// before it started (during the count-in) puts that back.
    pub restore: Option<(f64, bool)>,
    /// Whether the player was muted before, to put back.
    pub was_muted: bool,
    /// The take muted the player (its "hear the video" is off): every way the take ends puts
    /// `was_muted` back, also a take stopped or failed before it started.
    muted: bool,
    /// How much later than mpv's clock the user sees and hears the video (see [`PLAYER_DELAY`]):
    /// the system's estimate plus the user's offset until the take's output tells its latency.
    pub player_delay: f64,
    /// The user's "Audio delay for recording", milliseconds (kept for when the output's
    /// latency is known).
    pub delay_offset_ms: f64,
    /// How the microphone's channels become the take's one.
    pub downmix: Downmix,
    pub count_in: CountIn,
    device: DeviceChoice,
    starter: Starter,
    wake: Arc<dyn Fn() + Send + Sync>,
    phase: Phase,
}

/// Where a take of `video` is written: a new name in its takes folder, and that path relative to
/// the video's folder (what the clip keeps).
pub(super) fn take_path(video: &Path, stamp: &str) -> (PathBuf, PathBuf) {
    let dir = vuna_videoedit::sidecar::takes_dir(video);
    let rel_dir = dir
        .strip_prefix(video.parent().unwrap_or(Path::new("")))
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| dir.clone());
    let mut n = 1;
    loop {
        let name = if n == 1 {
            format!("take-{stamp}.wav")
        } else {
            format!("take-{stamp}-{n}.wav")
        };
        let path = dir.join(&name);
        if path.symlink_metadata().is_err() {
            return (path, rel_dir.join(name));
        }
        n += 1;
    }
}

/// The permission prompt's answer so far.
fn answer_of(slot: &Mutex<Option<bool>>) -> Option<bool> {
    *slot.locked()
}

/// `b - a` in seconds, negative when `b` is earlier.
fn secs_between(a: Instant, b: Instant) -> f64 {
    match b.checked_duration_since(a) {
        Some(d) => d.as_secs_f64(),
        None => -a.duration_since(b).as_secs_f64(),
    }
}

/// `count_in` with the quiet [`READY`] moment before its first beep.
pub(super) fn ready(mut count_in: CountIn) -> CountIn {
    count_in.lead += READY;
    count_in
}

/// Where the take's first sample belongs on the timeline (see the module's notes).
pub(super) fn placed_at(
    cue: &PlaybackCue,
    start: Instant,
    played: Option<Instant>,
    player_delay: f64,
) -> f64 {
    let late = played.map_or(0.0, |p| secs_between(cue.at, p));
    cue.media_time_at(start) - late - player_delay
}

/// The clip of a take whose first sample belongs at `at`, trimmed to `range` (the file keeps
/// the rest). `None` when nothing of it falls in the range.
pub(super) fn take_clip(
    rel: PathBuf,
    file_secs: f64,
    at: f64,
    range: (f64, f64),
    mode: ClipMode,
) -> Option<AudioClip> {
    let mut c = AudioClip::new(rel, file_secs, at, ClipKind::Recording);
    c.mode = mode;
    if c.at < range.0 {
        c.source_in = (range.0 - c.at).min(file_secs);
        c.at = range.0;
    }
    let end = c.at + c.len();
    if end > range.1 {
        c.source_out = (c.source_out - (end - range.1)).max(c.source_in);
    }
    (c.len() >= SHORTEST).then_some(c)
}

impl Recording {
    /// Starts a take of `range`. With the permission refused it fails at once; never asked, it
    /// waits for [`Recording::answer`] (the caller shows the system prompt); otherwise the
    /// microphone opens now, on a worker. `wake` is called from other threads when there is news.
    #[allow(clippy::too_many_arguments)]
    pub fn begin(
        range: (f64, f64),
        mode: ClipMode,
        (dest, rel): (PathBuf, PathBuf),
        device: DeviceChoice,
        permission: MicPermission,
        starter: Starter,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Recording, RecordError> {
        if permission.is_refused() {
            return Err(RecordError::PermissionDenied);
        }
        let pre_roll = RUN_UP.min(range.0.max(0.0));
        let mut r = Recording {
            range,
            mode,
            dest,
            rel,
            pre_roll,
            hear_video: true,
            restore: None,
            was_muted: false,
            muted: false,
            player_delay: PLAYER_DELAY,
            delay_offset_ms: 0.0,
            downmix: Downmix::Average,
            // The video starts as the take does (the run-up is recorded and trimmed off).
            count_in: ready(CountIn::default().lead_for_pre_roll(Duration::ZERO, MIN_LEAD)),
            device,
            starter,
            wake,
            phase: Phase::Over,
        };
        if permission == MicPermission::NotDetermined {
            r.phase = Phase::Asking(Arc::default());
        } else {
            r.open();
        }
        Ok(r)
    }

    /// Where the answer to the permission prompt goes (`None` once asked).
    pub fn answer(&self) -> Option<Arc<Mutex<Option<bool>>>> {
        match &self.phase {
            Phase::Asking(a) => Some(a.clone()),
            _ => None,
        }
    }

    fn open(&mut self) {
        let slot: Arc<Mutex<Option<Result<Take, RecordError>>>> = Arc::default();
        self.phase = Phase::Opening(slot.clone());
        if let Some(dir) = self.dest.parent() {
            if let Err(e) = std::fs::create_dir_all(dir) {
                *slot.locked() = Some(Err(RecordError::io(
                    format!("cannot create {}", dir.display()),
                    e,
                )));
                return;
            }
            // The video's own folder (`.<video>.vuna-edit`) is hidden in Explorer too.
            if let Some(files) = dir.parent() {
                let _ = vuna_videoedit::sidecar::hide_dir(files);
            }
        }
        let req = TakeRequest {
            device: self.device.clone(),
            count_in: self.count_in,
            downmix: self.downmix,
            ..TakeRequest::new(self.dest.clone())
        };
        let (starter, wake) = (self.starter.clone(), self.wake.clone());
        crate::spawn::named("vuna-record-open", move || {
            let result = starter(req);
            *slot.locked() = Some(result);
            wake();
        });
    }

    /// How long the video plays before the range.
    fn run_up(&self) -> Duration {
        Duration::from_secs_f64(self.pre_roll.max(0.0))
    }

    /// When the take reaches the range: the end of the run-up.
    fn range_start_at(&self) -> Option<Instant> {
        match &self.phase {
            Phase::Running { take, .. } => Some(take.timeline().record_start + self.run_up()),
            _ => None,
        }
    }

    /// 0 waiting for the permission or the microphone, 1 counting in (the beeps, then the
    /// run-up), 2 recording the range.
    pub fn stage(&self, now: Instant) -> u8 {
        match self.range_start_at() {
            Some(at) if now >= at => 2,
            Some(_) => 1,
            None => 0,
        }
    }

    /// The beeps still to come (3, 2, 1 during the count-in; 0 after).
    pub fn beats_left(&self, now: Instant) -> usize {
        match &self.phase {
            Phase::Running { take, .. } => {
                take.timeline().beats.iter().filter(|&&b| b > now).count()
            }
            _ => 0,
        }
    }

    /// The level since the last call, 0 to 1.
    pub fn level(&self) -> f32 {
        match &self.phase {
            Phase::Running { take, .. } => take.level().take_peak().clamp(0.0, 1.0),
            _ => 0.0,
        }
    }

    /// Moves the take along at `now`. Returns what the player must do, and how the take ended
    /// once it did.
    pub fn pump(&mut self, now: Instant) -> (Vec<PlayerStep>, Option<Ended>) {
        let mut steps = Vec::new();
        match &mut self.phase {
            Phase::Asking(answer) => match answer_of(answer) {
                Some(true) => {}
                Some(false) => {
                    self.phase = Phase::Over;
                    steps.extend(self.unmute());
                    return (steps, Some(Ended::Failed(RecordError::PermissionDenied)));
                }
                None => return (steps, None),
            },
            Phase::Opening(slot) => {
                let Some(result) = slot.locked().take() else {
                    return (steps, None);
                };
                match result {
                    Err(e) => {
                        self.phase = Phase::Over;
                        steps.extend(self.unmute());
                        return (steps, Some(Ended::Failed(e)));
                    }
                    Ok(take) => {
                        // The output the beeps went through is the one the video's sound
                        // leaves through: its latency, when the device tells it, replaces the
                        // estimate.
                        if let Some(latency) = take.timeline().output_latency {
                            self.player_delay =
                                player_delay(Some(latency.as_secs_f64()), self.delay_offset_ms);
                        }
                        // The video starts on the beat after the last beep, the run-up before
                        // the range, as the take starts.
                        let cue = PlaybackCue {
                            at: take.timeline().record_start,
                            media_pos: self.range.0.max(0.0) - self.pre_roll,
                        };
                        let length = self.range.1 - self.range.0;
                        let run_up = self.run_up();
                        let stop_at = (length.is_finite() && length < 1e7).then(|| {
                            take.timeline().record_start
                                + run_up
                                + Duration::from_secs_f64(length.max(0.0))
                                + TAIL
                        });
                        steps.push(PlayerStep::Pause);
                        steps.push(PlayerStep::Seek(cue.media_pos));
                        if !self.hear_video && !self.muted {
                            self.muted = true;
                            steps.push(PlayerStep::Mute(true));
                        }
                        self.phase = Phase::Running {
                            take,
                            cue,
                            played: None,
                            stop_at,
                        };
                        return (steps, None);
                    }
                }
            }
            Phase::Running {
                take,
                cue,
                played,
                stop_at,
            } => {
                if played.is_none() && now >= cue.at {
                    *played = Some(now);
                    steps.push(PlayerStep::Play);
                }
                if stop_at.is_some_and(|at| now >= at) || take.state() == TakeState::Failed {
                    let (more, ended) = self.stop();
                    steps.extend(more);
                    return (steps, Some(ended));
                }
                return (steps, None);
            }
            Phase::Over => return (steps, None),
        }
        // The permission was given.
        self.open();
        (steps, None)
    }

    /// Where the take is on the timeline at `now` (media seconds, as the user sees the video):
    /// it goes on past the end of the video, where the player has stopped. `None` until the
    /// video was started on cue.
    pub fn timeline_at(&self, now: Instant) -> Option<f64> {
        match &self.phase {
            Phase::Running {
                cue,
                played: Some(p),
                ..
            } => Some(cue.media_time_at(now) - secs_between(cue.at, *p).max(0.0)),
            _ => None,
        }
    }

    /// Ends the take now (Esc, the stop button, the end of the range).
    pub fn stop(&mut self) -> (Vec<PlayerStep>, Ended) {
        let phase = std::mem::replace(&mut self.phase, Phase::Over);
        let Phase::Running {
            take, cue, played, ..
        } = phase
        else {
            // Nothing was recorded yet; a microphone still opening is closed when it arrives.
            if let Phase::Opening(slot) = phase {
                self.let_go_when_opened(slot);
            }
            let mut steps = self.unmute();
            steps.extend(self.put_back());
            return (steps, Ended::Nothing);
        };
        let mut steps = vec![PlayerStep::Pause];
        steps.extend(self.unmute());
        // Stopped during the run-up: nothing of the range was recorded, as during the beeps.
        let before_range = Instant::now() < take.timeline().record_start + self.run_up();
        if before_range {
            take.cancel();
            steps.extend(self.put_back());
            return (steps, Ended::Nothing);
        }
        let ended = match take.stop() {
            Err(RecordError::StoppedBeforeStart) => {
                // Stopped during the count-in: the player goes back to where it was.
                steps.extend(self.put_back());
                Ended::Nothing
            }
            Err(e) => Ended::Failed(e),
            Ok(summary) if summary.silent => {
                let _ = std::fs::remove_file(&summary.path);
                Ended::Silent
            }
            Ok(summary) => {
                let at = placed_at(&cue, summary.start, played, self.player_delay);
                tracing::info!(
                    "take {}: {:.3} s from {:.3} s (input latency {:?}{}, played {:+.3} s after the cue)",
                    summary.path.display(),
                    summary.duration.as_secs_f64(),
                    at,
                    summary.input_latency,
                    if summary.latency_estimated {
                        ", estimated"
                    } else {
                        ""
                    },
                    played.map_or(0.0, |p| secs_between(cue.at, p)),
                );
                // The file may have been published under the next free name.
                let rel = match (self.rel.parent(), summary.path.file_name()) {
                    (Some(dir), Some(name)) => dir.join(name),
                    _ => self.rel.clone(),
                };
                let warning = summary
                    .device_error
                    .map(TakeWarning::Device)
                    .or(summary.warning.map(TakeWarning::Short));
                let gaps = summary.gap_frames as f64 / f64::from(summary.sample_rate.max(1));
                match take_clip(
                    rel,
                    summary.duration.as_secs_f64(),
                    at,
                    self.range,
                    self.mode,
                ) {
                    Some(clip) => Ended::Clip {
                        clip,
                        warning,
                        gaps,
                    },
                    None => Ended::Nothing,
                }
            }
        };
        (steps, ended)
    }

    /// Throws the take away (the edit is being discarded): nothing is written or published, the
    /// file being recorded is removed, and the player gets back what the take changed.
    pub fn cancel(&mut self) -> Vec<PlayerStep> {
        let phase = std::mem::replace(&mut self.phase, Phase::Over);
        let mut steps = Vec::new();
        match phase {
            Phase::Running { take, .. } => {
                steps.push(PlayerStep::Pause);
                take.cancel();
            }
            Phase::Opening(slot) => self.let_go_when_opened(slot),
            Phase::Asking(_) | Phase::Over => {}
        }
        steps.extend(self.unmute());
        steps
    }

    /// "Hear the video" switched during the take: the mute the player gets now, if any (the
    /// player's own mute `muted_now` is what comes back after).
    pub fn set_hear_video(&mut self, on: bool, muted_now: bool) -> Option<bool> {
        if self.hear_video == on {
            return None;
        }
        self.hear_video = on;
        if on {
            if self.muted {
                self.muted = false;
                return Some(self.was_muted);
            }
            None
        } else {
            if !self.muted {
                self.was_muted = muted_now;
                self.muted = true;
            }
            Some(true)
        }
    }

    /// The player's own mute while the take has muted it (`None` when the take has not).
    pub fn muted_for_take(&self) -> Option<bool> {
        self.muted.then_some(self.was_muted)
    }

    /// Where the player was before the take, and its play (a take that never started).
    fn put_back(&mut self) -> Vec<PlayerStep> {
        match self.restore.take() {
            Some((at, playing)) => {
                let mut steps = vec![PlayerStep::Seek(at)];
                if playing {
                    steps.push(PlayerStep::Play);
                }
                steps
            }
            None => Vec::new(),
        }
    }

    /// The player's mute as it was, when the take muted it.
    fn unmute(&mut self) -> Vec<PlayerStep> {
        if std::mem::take(&mut self.muted) {
            vec![PlayerStep::Mute(self.was_muted)]
        } else {
            Vec::new()
        }
    }

    /// A microphone still opening is closed when it arrives (dropping the take removes its file).
    fn let_go_when_opened(&self, slot: Arc<Mutex<Option<Result<Take, RecordError>>>>) {
        let wake = self.wake.clone();
        crate::spawn::named("vuna-record-cancel", move || {
            // Wait for the worker, then let the take go.
            for _ in 0..200 {
                if let Some(result) = slot.locked().take() {
                    if let Ok(take) = result {
                        take.cancel();
                    }
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            wake();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_record::fake::{FakeBackend, FakeInput};
    use vuna_record::{Beep, Recorder};

    fn quick() -> CountIn {
        CountIn {
            beats: 3,
            interval: Duration::from_millis(40),
            lead: Duration::from_millis(150),
            beep: Beep {
                duration: Duration::from_millis(10),
                ..Beep::default()
            },
            last_beep_hz: None,
        }
    }

    fn fake(backend: FakeBackend) -> Starter {
        let rec = Arc::new(Recorder::new(backend));
        Arc::new(move |req| rec.start(req))
    }

    fn noop() -> Arc<dyn Fn() + Send + Sync> {
        Arc::new(|| {})
    }

    /// Pumps until the take ends, as the window's ticks would.
    fn run(r: &mut Recording) -> (Vec<PlayerStep>, Ended) {
        let mut all = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (steps, ended) = r.pump(Instant::now());
            all.extend(steps);
            if let Some(e) = ended {
                return (all, e);
            }
            assert!(Instant::now() < deadline, "the take never ended");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn begin(
        dir: &Path,
        range: (f64, f64),
        permission: MicPermission,
        b: FakeBackend,
    ) -> Recording {
        let video = dir.join("clip.mp4");
        let mut r = Recording::begin(
            range,
            ClipMode::Replace,
            take_path(&video, "20261015-120000"),
            DeviceChoice::Default,
            permission,
            fake(b),
            noop(),
        )
        .unwrap();
        // Short beeps and a run-up of a second for a quick test.
        r.count_in = quick().lead_for_pre_roll(Duration::ZERO, MIN_LEAD);
        r.pre_roll = r.pre_roll.min(1.0);
        r
    }

    #[test]
    fn a_whole_take_on_the_fake_microphone_becomes_a_clip_of_the_range() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = begin(
            dir.path(),
            (10.0, 10.4),
            MicPermission::NotDetermined,
            FakeBackend::default(),
        );
        // The permission prompt: nothing happens until it is answered.
        let answer = r.answer().expect("asks first");
        assert_eq!(r.pump(Instant::now()).0, vec![]);
        *answer.locked() = Some(true);
        let (steps, ended) = run(&mut r);
        // The video waited at the pre-roll, then played on cue; then it paused.
        assert_eq!(
            steps,
            vec![
                PlayerStep::Pause,
                PlayerStep::Seek(9.0),
                PlayerStep::Play,
                PlayerStep::Pause
            ]
        );
        let Ended::Clip { clip, warning, .. } = ended else {
            panic!("{ended:?}");
        };
        assert!(warning.is_none());
        assert_eq!(clip.kind, ClipKind::Recording);
        assert_eq!(clip.mode, ClipMode::Replace);
        // In the hidden takes folder next to the video, kept relative to it.
        assert_eq!(
            clip.file,
            PathBuf::from(".clip.mp4.vuna-edit/takes/take-20261015-120000.wav")
        );
        assert!(dir.path().join(&clip.file).exists());
        // Placed on the range (the fake's latency, the player's delay and the moment Play went
        // out move it by a few tens of milliseconds at most), trimmed to it, the tail kept in
        // the file.
        assert!(clip.at >= 10.0 && clip.at < 10.1, "{}", clip.at);
        assert!(clip.end() <= 10.4 + 1e-9, "{}", clip.end());
        assert!(clip.end() > 10.3, "{}", clip.end());
        assert!(clip.file_secs > 0.5, "{}", clip.file_secs);
    }

    #[test]
    fn the_beeps_come_first_then_the_run_up_then_the_take() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = begin(
            dir.path(),
            (10.0, 10.3),
            MicPermission::Granted,
            FakeBackend::default(),
        );
        // The run-up is two seconds, shorter only near the start of the video.
        let video = dir.path().join("clip.mp4");
        let near = |start: f64| {
            Recording::begin(
                (start, start + 1.0),
                ClipMode::Replace,
                take_path(&video, "y"),
                DeviceChoice::Default,
                MicPermission::NotDetermined,
                fake(FakeBackend::default()),
                noop(),
            )
            .unwrap()
            .pre_roll
        };
        assert_eq!((near(10.0), near(0.5), near(0.0)), (RUN_UP, 0.5, 0.0));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut seen = Vec::new();
        loop {
            let now = Instant::now();
            let (steps, ended) = r.pump(now);
            if steps.contains(&PlayerStep::Play) {
                // The video starts after the last beep, never during the beeps.
                assert_eq!(r.beats_left(now), 0);
            }
            let phase = match (r.stage(now), r.beats_left(now)) {
                (1, n) if n > 0 => "beeps",
                (1, _) => "run-up",
                (2, _) => "take",
                _ => "opening",
            };
            if ended.is_none() && seen.last() != Some(&phase) {
                seen.push(phase);
            }
            if let Some(ended) = ended {
                let Ended::Clip { clip, .. } = ended else {
                    panic!("{ended:?}");
                };
                // The run-up recorded with it is trimmed off: the clip starts at the range.
                assert!(clip.at >= 10.0 && clip.at < 10.1, "{}", clip.at);
                assert!(clip.source_in > 0.8, "{}", clip.source_in);
                break;
            }
            assert!(now < deadline, "the take never ended");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(seen, ["opening", "beeps", "run-up", "take"]);
    }

    #[test]
    fn a_refused_permission_fails_at_once_or_after_the_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        let r = Recording::begin(
            (1.0, 2.0),
            ClipMode::Mix,
            take_path(&video, "x"),
            DeviceChoice::Default,
            MicPermission::Denied,
            fake(FakeBackend::default()),
            noop(),
        );
        assert!(matches!(r, Err(RecordError::PermissionDenied)));
        let mut r = begin(
            dir.path(),
            (1.0, 2.0),
            MicPermission::NotDetermined,
            FakeBackend::default(),
        );
        *r.answer().unwrap().locked() = Some(false);
        let (_, ended) = run(&mut r);
        assert!(matches!(
            ended,
            Ended::Failed(RecordError::PermissionDenied)
        ));
        // Nothing was written.
        assert!(!vuna_videoedit::sidecar::files_dir(&video).exists());
    }

    #[test]
    fn no_microphone_and_a_silent_one_add_no_clip() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = begin(
            dir.path(),
            (1.0, 1.3),
            MicPermission::Granted,
            FakeBackend {
                devices: Vec::new(),
                ..FakeBackend::default()
            },
        );
        let (_, ended) = run(&mut r);
        assert!(
            matches!(ended, Ended::Failed(RecordError::NoInputDevice)),
            "{ended:?}"
        );

        let mut r = begin(
            dir.path(),
            (1.0, 1.6),
            MicPermission::NotApplicable,
            FakeBackend {
                input: FakeInput {
                    amplitude: 0.0,
                    ..FakeInput::default()
                },
                ..FakeBackend::default()
            },
        );
        let (_, ended) = run(&mut r);
        assert!(matches!(ended, Ended::Silent), "{ended:?}");
        assert!(!r.dest.exists(), "the silent file is removed");
    }

    #[test]
    fn stopping_during_the_count_in_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = begin(
            dir.path(),
            (5.0, 8.0),
            MicPermission::Granted,
            FakeBackend::default(),
        );
        // Wait for the microphone, then stop before the take starts.
        let deadline = Instant::now() + Duration::from_secs(5);
        while r.stage(Instant::now()) == 0 {
            let _ = r.pump(Instant::now());
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(r.stage(Instant::now()), 1);
        assert_eq!(r.beats_left(Instant::now()), 3);
        let (steps, ended) = r.stop();
        assert_eq!(steps, vec![PlayerStep::Pause]);
        assert!(matches!(ended, Ended::Nothing));
        assert!(!r.dest.exists());
    }

    #[test]
    fn a_take_cancelled_before_it_starts_puts_the_player_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = begin(
            dir.path(),
            (5.0, 8.0),
            MicPermission::Granted,
            FakeBackend::default(),
        );
        // It was asked for at 12 s while the video played.
        r.restore = Some((12.0, true));
        let deadline = Instant::now() + Duration::from_secs(5);
        while r.stage(Instant::now()) == 0 {
            let _ = r.pump(Instant::now());
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        // The microphone pressed again during the count-in.
        let (steps, ended) = r.stop();
        assert!(matches!(ended, Ended::Nothing));
        assert_eq!(
            steps,
            vec![PlayerStep::Pause, PlayerStep::Seek(12.0), PlayerStep::Play]
        );
        // Stopped while the microphone still opens: the same.
        let mut early = begin(
            dir.path(),
            (5.0, 8.0),
            MicPermission::NotDetermined,
            FakeBackend::default(),
        );
        early.restore = Some((3.0, false));
        let (steps, ended) = early.stop();
        assert!(matches!(ended, Ended::Nothing));
        assert_eq!(steps, vec![PlayerStep::Seek(3.0)]);
    }

    #[test]
    fn the_first_beep_comes_after_a_quiet_moment_for_the_chip() {
        let r = Recording::begin(
            (5.0, 8.0),
            ClipMode::Replace,
            take_path(Path::new("/nowhere/clip.mp4"), "x"),
            DeviceChoice::Default,
            MicPermission::NotDetermined,
            fake(FakeBackend::default()),
            noop(),
        )
        .unwrap();
        let plain = CountIn::default().lead_for_pre_roll(Duration::ZERO, MIN_LEAD);
        assert_eq!(r.count_in.lead, plain.lead + READY);
        assert!(r.count_in.lead >= Duration::from_millis(600));
    }

    #[test]
    fn muting_the_video_for_the_take_is_undone_after() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = begin(
            dir.path(),
            (3.0, 3.2),
            MicPermission::Granted,
            FakeBackend::default(),
        );
        r.hear_video = false;
        r.was_muted = false;
        let (steps, _) = run(&mut r);
        assert_eq!(
            steps
                .iter()
                .filter(|s| **s == PlayerStep::Mute(true))
                .count(),
            1
        );
        assert_eq!(steps.last(), Some(&PlayerStep::Mute(false)));
    }

    #[test]
    fn the_video_muted_for_a_take_comes_back_however_the_take_ends() {
        let dir = tempfile::tempdir().unwrap();
        // Muted while asking for the permission, then refused.
        let mut r = begin(
            dir.path(),
            (1.0, 2.0),
            MicPermission::NotDetermined,
            FakeBackend::default(),
        );
        assert_eq!(r.set_hear_video(false, false), Some(true));
        *r.answer().unwrap().locked() = Some(false);
        let (steps, ended) = run(&mut r);
        assert!(matches!(ended, Ended::Failed(_)));
        assert_eq!(steps, vec![PlayerStep::Mute(false)]);

        // Muted while the microphone opens, then stopped before the take started.
        let mut r = begin(
            dir.path(),
            (1.0, 2.0),
            MicPermission::Granted,
            FakeBackend::default(),
        );
        assert_eq!(r.set_hear_video(false, true), Some(true));
        let (steps, ended) = r.stop();
        assert!(matches!(ended, Ended::Nothing));
        assert_eq!(steps, vec![PlayerStep::Mute(true)], "back to muted");

        // The microphone cannot be opened.
        let mut r = begin(
            dir.path(),
            (1.0, 2.0),
            MicPermission::Granted,
            FakeBackend {
                devices: Vec::new(),
                ..FakeBackend::default()
            },
        );
        r.set_hear_video(false, false);
        let (steps, _) = run(&mut r);
        assert_eq!(steps, vec![PlayerStep::Mute(false)]);

        // Switched off and on again: nothing is left muted, and nothing more is done after.
        let mut r = begin(
            dir.path(),
            (1.0, 2.0),
            MicPermission::Granted,
            FakeBackend::default(),
        );
        assert_eq!(r.set_hear_video(false, false), Some(true));
        assert_eq!(r.set_hear_video(false, false), None);
        assert_eq!(r.set_hear_video(true, true), Some(false));
        assert_eq!(r.stop().0, vec![]);
    }

    #[test]
    fn a_cancelled_take_leaves_no_file_and_gives_the_sound_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = begin(
            dir.path(),
            (5.0, 60.0),
            MicPermission::Granted,
            FakeBackend::default(),
        );
        r.hear_video = false;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut all = Vec::new();
        while r.stage(Instant::now()) < 2 {
            all.extend(r.pump(Instant::now()).0);
            assert!(Instant::now() < deadline, "the take never started");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(all.contains(&PlayerStep::Mute(true)));
        std::thread::sleep(Duration::from_millis(100));
        let steps = r.cancel();
        assert_eq!(steps, vec![PlayerStep::Pause, PlayerStep::Mute(false)]);
        assert!(!r.dest.exists(), "nothing was published");
        let takes = vuna_videoedit::sidecar::takes_dir(&dir.path().join("clip.mp4"));
        let left: Vec<_> = std::fs::read_dir(&takes)
            .map(|d| d.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "{left:?}");
        // Over: pumping or stopping again does nothing.
        assert!(r.pump(Instant::now()).1.is_none());
        assert!(matches!(r.stop().1, Ended::Nothing));
    }

    #[test]
    fn the_delay_a_take_is_placed_with_is_the_systems_plus_the_users() {
        assert_eq!(player_delay(None, 0.0), PLAYER_DELAY);
        assert!((player_delay(None, 120.0) - (PLAYER_DELAY + 0.12)).abs() < 1e-12);
        // A measured latency replaces the estimate; the offset still counts.
        assert!((player_delay(Some(0.2), 50.0) - 0.25).abs() < 1e-12);
        // Never below nothing, never past the range, never NaN.
        assert_eq!(player_delay(Some(0.0), -300.0), 0.0);
        assert!((player_delay(None, 9999.0) - (PLAYER_DELAY + 0.5)).abs() < 1e-12);
        assert_eq!(player_delay(Some(f64::NAN), f64::NAN), PLAYER_DELAY);
    }

    #[test]
    fn a_take_without_an_end_runs_until_stopped_and_past_the_end_of_the_video() {
        let dir = tempfile::tempdir().unwrap();
        // From 9.5 s of a 10 s video, until Stop.
        let mut r = begin(
            dir.path(),
            (9.5, f64::INFINITY),
            MicPermission::Granted,
            FakeBackend::default(),
        );
        r.pre_roll = 0.0;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut last = None;
        // Recording, then 1.2 s on: it never stops by itself.
        let mut started = None;
        loop {
            let now = Instant::now();
            let (_, ended) = r.pump(now);
            assert!(ended.is_none(), "a take without an end stopped by itself");
            if r.stage(now) == 2 {
                let s = *started.get_or_insert(now);
                if now.duration_since(s) > Duration::from_millis(1200) {
                    break;
                }
            }
            if let Some(t) = r.timeline_at(now) {
                assert!(last.is_none_or(|l| t >= l), "the take's time goes forward");
                last = Some(t);
            }
            assert!(now < deadline, "the take never started");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Past the end of the video now.
        let at = r.timeline_at(Instant::now()).unwrap();
        assert!(at > 10.5, "{at}");
        let (_, ended) = r.stop();
        let Ended::Clip { clip, .. } = ended else {
            panic!("{ended:?}");
        };
        assert!(clip.at >= 9.4 && clip.at < 9.7, "{}", clip.at);
        assert!(
            clip.end() > 10.5,
            "the clip runs past the end: {}",
            clip.end()
        );
        assert!(r.timeline_at(Instant::now()).is_none());
    }

    #[test]
    fn placing_a_take_counts_a_late_play_and_the_players_delay() {
        let origin = Instant::now();
        let cue = PlaybackCue {
            at: origin + Duration::from_secs(1),
            media_pos: 8.0,
        };
        let start = origin + Duration::from_secs(3);
        // On time: the take's first sample is 2 s after the cue.
        let on_time = placed_at(&cue, start, Some(cue.at), PLAYER_DELAY);
        assert!((on_time - (10.0 - PLAYER_DELAY)).abs() < 1e-9);
        // Play went out 20 ms late: the video was 20 ms behind when the take started.
        let late = placed_at(
            &cue,
            start,
            Some(cue.at + Duration::from_millis(20)),
            PLAYER_DELAY,
        );
        assert!((late - (10.0 - 0.02 - PLAYER_DELAY)).abs() < 1e-9);
    }

    #[test]
    fn a_take_is_trimmed_to_its_range() {
        let rel = PathBuf::from("t.wav");
        // Early by 30 ms and 0.5 s longer than the range: both ends trimmed.
        let c = take_clip(rel.clone(), 2.5, 9.97, (10.0, 12.0), ClipMode::Replace).unwrap();
        assert!((c.at - 10.0).abs() < 1e-9);
        assert!((c.source_in - 0.03).abs() < 1e-9);
        assert!((c.end() - 12.0).abs() < 1e-9);
        assert_eq!(c.file_secs, 2.5);
        // Late: it starts where it was placed.
        let c = take_clip(rel.clone(), 1.0, 10.2, (10.0, 12.0), ClipMode::Mix).unwrap();
        assert_eq!((c.at, c.source_in, c.source_out), (10.2, 0.0, 1.0));
        assert_eq!(c.mode, ClipMode::Mix);
        assert!(take_clip(rel, 0.5, 13.0, (10.0, 12.0), ClipMode::Replace).is_none());
    }

    #[test]
    fn a_new_take_never_takes_an_existing_name() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("a b.mov");
        let (first, rel) = take_path(&video, "s");
        assert_eq!(rel, PathBuf::from(".a b.mov.vuna-edit/takes/take-s.wav"));
        std::fs::create_dir_all(first.parent().unwrap()).unwrap();
        std::fs::write(&first, b"x").unwrap();
        let (second, rel) = take_path(&video, "s");
        assert_ne!(first, second);
        assert_eq!(rel, PathBuf::from(".a b.mov.vuna-edit/takes/take-s-2.wav"));
    }
}
