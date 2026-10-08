//! One connection to a device, on a thread of its own. Starting a send reads the file, copies it
//! into an mp4 when it must, connects, serves and loads, and every command waits for the device's
//! answer for up to ten seconds, so none of it may run on the thread that draws the window. The
//! window gives commands to [`Remote`] and reads [`Remote::snapshot`], which never waits.

use super::Note;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use vuna_cast::{
    CancelFlag, CastSession, Device, Ffmpeg, PlayState, PrepareError, Receiver, ReceiverEvent,
    RemoteStatus, ServeError, SessionError, SessionOptions, SessionSlot,
};

/// How often the thread looks at the device when nobody asks for anything.
const LOOP: Duration = Duration::from_millis(150);
/// A start that failed within this long is tried once more; a longer one (the file was being
/// re-encoded) is not made all over again.
const QUICK_TRY: Duration = Duration::from_secs(25);
/// The window is woken at least this often while a video plays, so the seek bar moves.
const WAKE_EVERY: Duration = Duration::from_millis(500);
/// Tries to join the session again after the connection dropped, and the wait between them.
const REJOIN_TRIES: u32 = 3;
const REJOIN_WAIT: Duration = Duration::from_millis(1500);

/// What the window starts a send with.
pub struct Job {
    pub device: Device,
    pub file: PathBuf,
    /// Seconds.
    pub start: f64,
    /// The playback speed the video has been given (1 is normal).
    pub rate: f64,
    /// The ffmpeg path of the settings, if any (see `Ffmpeg::locate`).
    pub ffmpeg: Option<PathBuf>,
    /// Asks the window for a refresh. Called from the thread, often.
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// Reading the file, copying it into an mp4, connecting. 0 to 1 while it is copied.
    Preparing(f64),
    /// The device has the video.
    Live,
    /// It did not work, or stopped working. The device keeps what it plays, if anything.
    Failed(Note),
    /// Closed from the device's side (its remote, another phone).
    Stopped,
    /// Closed from here.
    Closed,
}

/// What the window may read at any time.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub phase: Phase,
    pub status: RemoteStatus,
    /// The file the device has (or is being given).
    pub file: Option<PathBuf>,
}

enum Cmd {
    Load { file: PathBuf, start: f64 },
    Play,
    Pause,
    Replay,
    Seek(f64),
    Volume(f32),
    Mute(bool),
    Rate(f64),
    Close { stop: bool },
}

struct Shared {
    snapshot: Mutex<Snapshot>,
}

/// A send to one device. Dropping it stops the device and ends the thread (the window does not
/// wait; [`Remote::close_and_wait`] does, for quitting).
pub struct Remote {
    /// Only a Google Cast device takes a change of speed.
    can_rate: bool,
    shared: Arc<Shared>,
    tx: Sender<Cmd>,
    cancel: CancelFlag,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Remote {
    pub fn start(job: Job) -> Remote {
        let can_rate = job.device.kind == vuna_cast::ReceiverKind::Cast;
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            snapshot: Mutex::new(Snapshot {
                phase: Phase::Preparing(0.0),
                status: RemoteStatus::IDLE,
                file: Some(job.file.clone()),
            }),
        });
        let cancel = CancelFlag::new();
        let thread = std::thread::Builder::new().name("vuna-cast".into()).spawn({
            let (shared, cancel) = (shared.clone(), cancel.clone());
            move || run(job, rx, shared, cancel)
        });
        let thread = match thread {
            Ok(t) => Some(t),
            Err(e) => {
                tracing::warn!("cast thread: {e}");
                shared.set_phase(Phase::Failed(Note::Failed));
                None
            }
        };
        Remote {
            can_rate,
            shared,
            tx,
            cancel,
            thread: Mutex::new(thread),
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.snapshot.lock().unwrap().clone()
    }

    /// Sends another file to the same device, in place of the one it has.
    pub fn load(&self, file: &Path, start: f64) {
        {
            let mut s = self.shared.snapshot.lock().unwrap();
            s.phase = Phase::Preparing(0.0);
            s.file = Some(file.to_path_buf());
        }
        let _ = self.tx.send(Cmd::Load {
            file: file.to_path_buf(),
            start,
        });
    }

    pub fn play(&self) {
        let _ = self.tx.send(Cmd::Play);
    }

    pub fn pause(&self) {
        let _ = self.tx.send(Cmd::Pause);
    }

    pub fn replay(&self) {
        let _ = self.tx.send(Cmd::Replay);
    }

    pub fn seek(&self, seconds: f64) {
        let _ = self.tx.send(Cmd::Seek(seconds));
    }

    pub fn volume(&self, level: f32) {
        let _ = self.tx.send(Cmd::Volume(level));
    }

    pub fn mute(&self, muted: bool) {
        let _ = self.tx.send(Cmd::Mute(muted));
    }

    /// The device can play at another speed.
    pub fn can_rate(&self) -> bool {
        self.can_rate
    }

    /// The playback speed of the device.
    pub fn rate(&self, rate: f64) {
        let _ = self.tx.send(Cmd::Rate(rate));
    }

    /// Ends the send. With `stop` the device's own screen is closed too, as pressing Stop does;
    /// without, whatever it shows stays (a send that failed, a switch to another device).
    pub fn close(&self, stop: bool) {
        self.cancel.cancel();
        let _ = self.tx.send(Cmd::Close { stop });
    }

    /// [`Remote::close`], then waits for the thread for a moment at most (the window is quitting).
    pub fn close_and_wait(&self, stop: bool, wait: Duration) {
        self.close(stop);
        let Some(thread) = self.thread.lock().unwrap().take() else {
            return;
        };
        let until = Instant::now() + wait;
        while !thread.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        if thread.is_finished() {
            let _ = thread.join();
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.close(true);
    }
}

impl Shared {
    fn set_phase(&self, phase: Phase) {
        self.snapshot.lock().unwrap().phase = phase;
    }

    fn set_progress(&self, p: f64) {
        let mut s = self.snapshot.lock().unwrap();
        if matches!(s.phase, Phase::Preparing(_)) {
            s.phase = Phase::Preparing(p.clamp(0.0, 1.0));
        }
    }
}

/// The commands that really need to be run, in order, out of everything that piled up while the
/// device answered the last one: a drag on the seek bar or the volume slider gives dozens, and
/// only the last of each matters. Nothing after a `Close` or a `Load` is kept.
fn coalesce(batch: Vec<Cmd>) -> Vec<Cmd> {
    let mut out: Vec<Cmd> = Vec::new();
    for cmd in batch {
        match cmd {
            Cmd::Seek(_) => out.retain(|c| !matches!(c, Cmd::Seek(_))),
            Cmd::Volume(_) => out.retain(|c| !matches!(c, Cmd::Volume(_))),
            Cmd::Rate(_) => out.retain(|c| !matches!(c, Cmd::Rate(_))),
            _ => {}
        }
        let last = matches!(cmd, Cmd::Close { .. } | Cmd::Load { .. });
        out.push(cmd);
        if last {
            break;
        }
    }
    out
}

/// A failed start that a second try may cure: the device did not answer in time, its app did
/// not start, or it refused the load of a file that is not a gamble (a still-loading app).
fn worth_a_second_try(e: &SessionError) -> bool {
    use vuna_cast::CastError as C;
    matches!(
        e,
        SessionError::Cast(C::Timeout | C::Launch(_) | C::Media(_))
    )
}

/// How a send that did not start is put.
pub(super) fn classify(e: &SessionError) -> Note {
    use vuna_cast::CastError as C;
    match e {
        SessionError::Prepare(PrepareError::NoFfmpeg) => Note::NoFfmpeg,
        SessionError::Prepare(PrepareError::NeedsReencode(_)) => Note::CannotConvert,
        SessionError::Prepare(_) => Note::Failed,
        SessionError::Serve(ServeError::Busy) => Note::Busy,
        SessionError::Serve(_) => Note::Failed,
        SessionError::GambleFailed(_) => Note::MayNotPlay,
        SessionError::Cast(C::Connect(_) | C::Timeout | C::Disconnected | C::Launch(_)) => {
            Note::Unreachable
        }
        SessionError::Cast(C::Media(_)) => Note::MayNotPlay,
        SessionError::Cast(_) => Note::Failed,
    }
}

fn run(job: Job, rx: mpsc::Receiver<Cmd>, shared: Arc<Shared>, cancel: CancelFlag) {
    let wake = job.wake.clone();
    let end = |phase: Phase| {
        shared.set_phase(phase);
        wake();
    };
    let ffmpeg = match Ffmpeg::locate(job.ffmpeg.as_deref()) {
        Ok(f) => f,
        Err(e) => {
            tracing::info!("cast: ffmpeg: {e}");
            end(Phase::Failed(Note::NoFfmpeg));
            return;
        }
    };
    let slot = SessionSlot::global();
    let mut session: Option<CastSession> = None;
    let mut load = Some((job.file.clone(), job.start));
    let mut was_gamble = false;
    // The file was re-encoded because the device refused it as it was: the second time is final.
    let mut forced = false;
    // The speed asked for, put on every file the device is sent (it starts each at 1).
    let mut rate = job.rate;
    let mut playing: Option<PathBuf> = None;
    let mut last_wake = Instant::now();
    let mut last_seen = RemoteStatus::IDLE;
    loop {
        if let Some((file, start)) = load.take() {
            // The connection of the send that runs stays for the next file (no new launch of
            // the app on the TV between two videos); the slot is free again when the old
            // server is let go of inside `start_after`.
            let previous = session.take();
            shared.set_phase(Phase::Preparing(0.0));
            wake();
            // What the device cannot play is re-encoded to H.264 and AAC (the whole file is made
            // before it is sent, and the bar shows how far it is).
            let options = SessionOptions {
                cancel: cancel.clone(),
                transcoding: if forced {
                    vuna_cast::Transcoding::Always
                } else {
                    vuna_cast::Transcoding::Needed
                },
                ..SessionOptions::default()
            };
            let mut progress = {
                let (shared, wake) = (shared.clone(), wake.clone());
                move |p: f64| {
                    shared.set_progress(p);
                    wake();
                }
            };
            let tried_at = Instant::now();
            let mut started = CastSession::start_after(
                previous,
                &slot,
                &job.device,
                &file,
                start,
                &ffmpeg,
                &options,
                &mut progress,
            );
            // The first send to a device whose app was not running often fails while the
            // second, to the app that stayed up, works: one more try, at once.
            // (Not after a long preparation: a film that was re-encoded for minutes is not made
            // all over again for a second try.)
            if started.as_ref().is_err_and(worth_a_second_try)
                && !cancel.is_cancelled()
                && tried_at.elapsed() < QUICK_TRY
            {
                tracing::info!("cast: first try failed, trying once more");
                started = CastSession::start(
                    &slot,
                    &job.device,
                    &file,
                    start,
                    &ffmpeg,
                    &options,
                    &mut progress,
                );
            }
            // A file tried as it was (HEVC, VP9, a high level) and refused by the device is
            // re-encoded and sent again.
            if matches!(started, Err(SessionError::GambleFailed(_))) && !cancel.is_cancelled() {
                tracing::info!("cast: the device refused it as it is, re-encoding");
                let options = SessionOptions {
                    transcoding: vuna_cast::Transcoding::Always,
                    ..options
                };
                started = CastSession::start_after(
                    None,
                    &slot,
                    &job.device,
                    &file,
                    start,
                    &ffmpeg,
                    &options,
                    &mut progress,
                );
            }
            match started {
                Ok(s) => {
                    was_gamble = s.decision().is_a_gamble();
                    playing = Some(file.clone());
                    let mut s = s;
                    if (rate - 1.0).abs() > 1e-6 {
                        let _ = s.receiver().set_rate(rate);
                    }
                    session = Some(s);
                    let mut snap = shared.snapshot.lock().unwrap();
                    snap.phase = Phase::Live;
                    snap.file = Some(file);
                    drop(snap);
                    wake();
                }
                Err(SessionError::Prepare(PrepareError::Cancelled)) => {
                    end(Phase::Closed);
                    return;
                }
                Err(e) => {
                    tracing::info!("cast: could not start: {e}");
                    end(Phase::Failed(classify(&e)));
                    return;
                }
            }
        }

        let first = match rx.recv_timeout(LOOP) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => None,
            // The window let go of us without a word: stop what is playing.
            Err(RecvTimeoutError::Disconnected) => Some(Cmd::Close { stop: true }),
        };
        if let Some(first) = first {
            let mut batch = vec![first];
            while let Ok(c) = rx.try_recv() {
                batch.push(c);
            }
            for cmd in coalesce(batch) {
                match cmd {
                    Cmd::Close { stop } => {
                        if let (true, Some(s)) = (stop, session.as_mut()) {
                            let _ = s.receiver().stop();
                        }
                        drop(session.take());
                        end(Phase::Closed);
                        return;
                    }
                    Cmd::Load { file, start } => {
                        forced = false;
                        load = Some((file, start));
                    }
                    cmd => {
                        if let Cmd::Rate(r) = cmd {
                            rate = r;
                        }
                        if let Some(s) = session.as_mut() {
                            command(s, cmd);
                        }
                    }
                }
            }
            if load.is_some() {
                continue;
            }
        }

        let Some(s) = session.as_mut() else { continue };
        for event in s.take_events() {
            match event {
                ReceiverEvent::Stopped => {
                    end(Phase::Stopped);
                    return;
                }
                ReceiverEvent::Failed(e) => {
                    // Tried as it was and refused after the load: once more, re-encoded, from
                    // where it stopped.
                    if was_gamble
                        && !forced
                        && e.is_media_problem()
                        && let Some(file) = playing.clone()
                    {
                        tracing::info!(
                            "cast: the device gave up on it as it is ({e}), re-encoding"
                        );
                        forced = true;
                        load = Some((file, last_seen.position));
                        break;
                    }
                    tracing::info!("cast: the device gave up: {e}");
                    end(Phase::Failed(if was_gamble || e.is_media_problem() {
                        Note::MayNotPlay
                    } else {
                        Note::Failed
                    }));
                    return;
                }
                ReceiverEvent::Disconnected => {
                    if !rejoin(s, &rx) {
                        end(Phase::Failed(Note::Lost));
                        return;
                    }
                }
                ReceiverEvent::Loaded | ReceiverEvent::Finished | ReceiverEvent::Reconnected => {}
            }
        }
        if load.is_some() {
            continue;
        }
        let status = s.receiver().status();
        if status.state == PlayState::Disconnected && !rejoin(s, &rx) {
            end(Phase::Failed(Note::Lost));
            return;
        }
        let changed = status.state != last_seen.state
            || status.muted != last_seen.muted
            || (status.volume - last_seen.volume).abs() > f32::EPSILON
            || status.duration != last_seen.duration;
        shared.snapshot.lock().unwrap().status = status;
        last_seen = status;
        if changed || last_wake.elapsed() >= WAKE_EVERY {
            last_wake = Instant::now();
            wake();
        }
    }
}

fn command(s: &mut CastSession, cmd: Cmd) {
    let r = s.receiver();
    let result = match cmd {
        Cmd::Play => r.play(),
        Cmd::Pause => r.pause(),
        Cmd::Replay => r.seek(0.0).and_then(|()| r.play()),
        Cmd::Seek(t) => r.seek(t),
        Cmd::Volume(v) => r.set_volume(v),
        Cmd::Mute(m) => r.set_mute(m),
        Cmd::Rate(v) => r.set_rate(v),
        Cmd::Load { .. } | Cmd::Close { .. } => return,
    };
    if let Err(e) = result {
        tracing::info!("cast: a command was not answered: {e}");
    }
}

/// Joins the session again after the connection dropped. False when it did not come back (or
/// the window ended the send meanwhile).
fn rejoin(s: &mut CastSession, rx: &mpsc::Receiver<Cmd>) -> bool {
    for _ in 0..REJOIN_TRIES {
        if s.receiver().reconnect().is_ok() {
            return true;
        }
        match rx.recv_timeout(REJOIN_WAIT) {
            Err(RecvTimeoutError::Timeout) => {}
            // Somebody wants out: do not hold them up.
            _ => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_cast::CastError;

    #[test]
    fn a_drag_keeps_only_its_last_seek_and_volume() {
        let batch = vec![
            Cmd::Seek(1.0),
            Cmd::Volume(0.1),
            Cmd::Seek(2.0),
            Cmd::Pause,
            Cmd::Seek(3.0),
            Cmd::Volume(0.9),
        ];
        let kept: Vec<String> = coalesce(batch)
            .into_iter()
            .map(|c| match c {
                Cmd::Seek(t) => format!("seek {t}"),
                Cmd::Volume(v) => format!("volume {v}"),
                Cmd::Pause => "pause".into(),
                _ => "other".into(),
            })
            .collect();
        assert_eq!(kept, ["pause", "seek 3", "volume 0.9"]);
    }

    #[test]
    fn nothing_after_a_close_or_a_load_is_run() {
        let kept = coalesce(vec![Cmd::Pause, Cmd::Close { stop: true }, Cmd::Play]);
        assert_eq!(kept.len(), 2);
        let kept = coalesce(vec![
            Cmd::Load {
                file: "a".into(),
                start: 0.0,
            },
            Cmd::Seek(5.0),
        ]);
        assert_eq!(kept.len(), 1);
    }

    #[test]
    fn a_failed_send_is_put_in_words() {
        let note = |e: SessionError| classify(&e);
        assert_eq!(
            note(SessionError::Prepare(PrepareError::NoFfmpeg)),
            Note::NoFfmpeg
        );
        assert_eq!(
            note(SessionError::Prepare(PrepareError::NeedsReencode(vec![]))),
            Note::CannotConvert
        );
        assert_eq!(note(SessionError::Serve(ServeError::Busy)), Note::Busy);
        assert_eq!(
            note(SessionError::GambleFailed(CastError::Media("x".into()))),
            Note::MayNotPlay
        );
        assert_eq!(
            note(SessionError::Cast(CastError::Timeout)),
            Note::Unreachable
        );
        assert_eq!(
            note(SessionError::Cast(CastError::Connect("x".into()))),
            Note::Unreachable
        );
        assert_eq!(
            note(SessionError::Cast(CastError::Protocol("x".into()))),
            Note::Failed
        );
    }
}

/// The whole thread against the pretend Cast device on loopback (run with `--features cast-fake`;
/// it needs ffmpeg and skips itself without it).
#[cfg(all(test, feature = "cast-fake"))]
mod with_a_device {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};
    use vuna_cast::ReceiverKind;
    use vuna_cast::fake::{FakeCast, FakeEvent};

    fn clip(dir: &Path) -> Option<PathBuf> {
        Ffmpeg::locate(None).ok()?;
        let out = dir.join("clip.mp4");
        let ok = std::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i"])
            .arg("testsrc2=size=320x180:rate=15")
            .args(["-f", "lavfi", "-i", "sine=frequency=440", "-t", "3"])
            .args([
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&out)
            .status()
            .is_ok_and(|s| s.success());
        ok.then_some(out)
    }

    fn job(fake: &FakeCast, file: PathBuf) -> Job {
        Job {
            device: Device {
                id: "fake".into(),
                name: "Fake".into(),
                kind: ReceiverKind::Cast,
                model: Some("Chromecast".into()),
                addrs: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
                port: fake.addr().port(),
            },
            file,
            start: 0.0,
            ffmpeg: None,
            wake: Arc::new(|| {}),
        }
    }

    fn until(remote: &Remote, what: impl Fn(&super::Snapshot) -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if what(&remote.snapshot()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn a_send_plays_answers_commands_and_stops_the_device() {
        let dir = tempfile::tempdir().unwrap();
        let Some(file) = clip(dir.path()) else { return };
        let fake = FakeCast::start();
        let remote = Remote::start(job(&fake, file.clone()));
        assert!(until(&remote, |s| s.phase == Phase::Live));
        assert_eq!(remote.snapshot().file.as_deref(), Some(file.as_path()));
        assert!(until(&remote, |s| s.status.state == PlayState::Playing));

        remote.pause();
        assert!(until(&remote, |s| s.status.state == PlayState::Paused));
        remote.seek(1.5);
        remote.volume(0.4);
        remote.mute(true);
        assert!(until(&remote, |s| s.status.muted
            && (s.status.volume - 0.4).abs() < 0.01));
        assert!(
            fake.wait_for(Duration::from_secs(5), |e| {
                matches!(e, FakeEvent::Seek(t) if (*t - 1.5).abs() < 0.01).then_some(())
            })
            .is_some()
        );
        remote.play();
        assert!(until(&remote, |s| s.status.state == PlayState::Playing));

        remote.close(true);
        assert!(
            fake.wait_for(Duration::from_secs(5), |e| matches!(e, FakeEvent::StopApp)
                .then_some(()))
                .is_some()
        );
        assert!(until(&remote, |s| s.phase == Phase::Closed));
        // The slot is free again for the next send.
        assert!(!SessionSlot::global().is_busy());
    }
}
