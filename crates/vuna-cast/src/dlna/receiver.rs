//! A DLNA renderer as a [`Receiver`]: `SetAVTransportURI` with DIDL-Lite, `Play`, `Pause`,
//! `Stop`, `Seek`, and the volume of RenderingControl, plus a thread that asks the device
//! for its state once a second.
//!
//! DLNA has no "start at this position" and no pushed events, so:
//! - `load` sends the URI and `Play`, and the poll thread sends `Seek` to the start position as
//!   soon as the device reports that it plays (a renderer refuses a seek before that).
//! - What the device is doing is read with `GetTransportInfo` and `GetPositionInfo`. A device
//!   that goes `STOPPED` ends the playback in one of three ways: vuna asked for it (idle), the
//!   position was within a few seconds of the end (finished), or neither (stopped from the TV
//!   remote). A device that goes `STOPPED` without ever playing, or says `ERROR_OCCURRED`,
//!   could not play the media.
//! - Several failed polls in a row mean the device is gone ([`PlayState::Disconnected`]).
//!   [`Receiver::reconnect`] checks again; nothing is loaded a second time.

use super::desc::{DlnaInfo, ServiceInfo};
use super::didl::{self, DidlItem, DidlSubtitle};
use super::profile::DlnaProfile;
use super::soap::{self, SoapError, format_time, parse_time};
use crate::receiver::{
    CastError, MediaSpec, PlayState, Receiver, ReceiverEvent, ReceiverKind, RemoteStatus,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A stop this close to the end of the media is the end of the playback.
const END_SLACK: f64 = 3.0;
/// A start position under this is not worth a seek.
const MIN_START_SEEK: f64 = 1.0;

/// Intervals and limits. The defaults are for a real device; tests shorten them.
#[derive(Clone, Copy, Debug)]
pub struct DlnaTiming {
    /// How often the device is asked for its state.
    pub poll: Duration,
    /// Longest wait for the answer to a command.
    pub request_timeout: Duration,
    /// Longest wait for the answer to a poll (shorter, so a command is not kept waiting).
    pub poll_timeout: Duration,
    /// Failed polls in a row before the device counts as gone.
    pub failures_to_disconnect: u32,
    /// A device that stays stopped this long after `Play` never started.
    pub start_grace: Duration,
    /// How long the start position is retried after `Play`.
    pub seek_window: Duration,
}

impl Default for DlnaTiming {
    fn default() -> DlnaTiming {
        DlnaTiming {
            poll: Duration::from_secs(1),
            request_timeout: crate::receiver::REQUEST_TIMEOUT,
            poll_timeout: Duration::from_secs(4),
            failures_to_disconnect: 3,
            start_grace: Duration::from_secs(8),
            seek_window: Duration::from_secs(20),
        }
    }
}

/// What the sender knows about the media and the device may like to hear, set before
/// [`Receiver::load`] (the [`MediaSpec`] has no room for it).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DlnaHints {
    /// `DLNA.ORG_PN`, used only when the device's profile says to send it.
    pub profile_name: Option<String>,
    pub size: Option<u64>,
    /// Seconds. Also what a device that does not report a length is measured against.
    pub duration: Option<f64>,
    pub resolution: Option<(u32, u32)>,
    /// The external subtitle as SRT.
    pub subtitle_srt_url: Option<String>,
}

/// One reading of the device.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Sample {
    /// `CurrentTransportState`.
    pub transport: String,
    /// `CurrentTransportStatus`.
    pub status: String,
    pub position: Option<f64>,
    pub duration: Option<f64>,
}

#[derive(Debug)]
pub(crate) struct State {
    player: PlayState,
    position: f64,
    position_at: Instant,
    duration: Option<f64>,
    volume: f32,
    muted: bool,
    events: Vec<ReceiverEvent>,
    /// Something was loaded through this receiver and has neither ended nor been stopped.
    loaded: bool,
    ever_played: bool,
    announced: bool,
    play_started_at: Option<Instant>,
    /// The last position seen while the device was playing or paused, which survives the
    /// device resetting its position when it stops.
    last_position: f64,
    pending_seek: Option<(f64, Instant)>,
    failures: u32,
    disconnected: bool,
    hint_duration: Option<f64>,
}

impl State {
    pub(crate) fn new() -> State {
        State {
            player: PlayState::Idle,
            position: 0.0,
            position_at: Instant::now(),
            duration: None,
            volume: 1.0,
            muted: false,
            events: Vec::new(),
            loaded: false,
            ever_played: false,
            announced: false,
            play_started_at: None,
            last_position: 0.0,
            pending_seek: None,
            failures: 0,
            disconnected: false,
            hint_duration: None,
        }
    }

    fn set_position(&mut self, secs: f64, now: Instant) {
        self.position = secs;
        self.position_at = now;
    }

    fn current(&self, now: Instant) -> f64 {
        let p = if self.player == PlayState::Playing {
            self.position
                + now
                    .saturating_duration_since(self.position_at)
                    .as_secs_f64()
        } else {
            self.position
        };
        match self.duration {
            Some(d) => p.min(d),
            None => p,
        }
    }

    /// The start of a load.
    fn begin(&mut self, start: f64, hint_duration: Option<f64>, now: Instant) {
        self.player = PlayState::Buffering;
        self.loaded = true;
        self.ever_played = false;
        self.announced = false;
        self.play_started_at = Some(now);
        self.last_position = 0.0;
        self.duration = hint_duration;
        self.hint_duration = hint_duration;
        self.set_position(start, now);
        self.pending_seek = None;
    }

    fn fail(&mut self, why: &str) {
        if self.player != PlayState::Failed {
            self.player = PlayState::Failed;
            self.loaded = false;
            self.events
                .push(ReceiverEvent::Failed(CastError::Media(why.into())));
        }
    }

    fn announce(&mut self) {
        if !self.announced {
            self.announced = true;
            self.events.push(ReceiverEvent::Loaded);
        }
    }
}

/// Folds one reading of the device into the state. No I/O: this is the state machine.
pub(crate) fn apply_sample(st: &mut State, s: &Sample, now: Instant, timing: &DlnaTiming) {
    st.failures = 0;
    if let Some(d) = s.duration.filter(|d| *d > 0.0) {
        st.duration = Some(d);
    }
    let transport = s.transport.as_str();
    if s.status == "ERROR_OCCURRED" || transport == "ERROR_OCCURRED" {
        if st.loaded {
            st.fail("the device reported an error");
        }
        return;
    }
    match transport {
        "PLAYING" => {
            if !st.loaded {
                // Playing something that vuna did not load (the TV remote, another controller).
                return;
            }
            st.player = PlayState::Playing;
            st.ever_played = true;
            st.announce();
            if let Some(p) = s.position {
                st.set_position(p, now);
                if p > 0.0 {
                    st.last_position = p;
                }
            }
        }
        "PAUSED_PLAYBACK" | "PAUSED_RECORDING" => {
            if !st.loaded {
                return;
            }
            st.player = PlayState::Paused;
            st.ever_played = true;
            st.announce();
            if let Some(p) = s.position {
                st.set_position(p, now);
                if p > 0.0 {
                    st.last_position = p;
                }
            }
        }
        "TRANSITIONING" => {
            if st.loaded && st.player != PlayState::Failed {
                st.player = PlayState::Buffering;
            }
        }
        "STOPPED" | "NO_MEDIA_PRESENT" => {
            if !st.loaded {
                return;
            }
            if st.ever_played {
                let near_end = st
                    .duration
                    .or(st.hint_duration)
                    .is_some_and(|d| d - st.last_position <= END_SLACK);
                st.loaded = false;
                if near_end {
                    st.player = PlayState::Ended;
                    let end = st.duration.unwrap_or(st.last_position);
                    st.set_position(end, now);
                    st.events.push(ReceiverEvent::Finished);
                } else {
                    st.player = PlayState::Idle;
                    st.events.push(ReceiverEvent::Stopped);
                }
            } else if st
                .play_started_at
                .is_some_and(|t| now.saturating_duration_since(t) > timing.start_grace)
            {
                st.fail("the device stopped before it started playing");
            }
        }
        _ => {}
    }
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The device and how to talk to it, shared with the poll thread. One SOAP call at a time:
/// many renderers handle a second request badly.
struct Link {
    info: DlnaInfo,
    profile: DlnaProfile,
    timing: DlnaTiming,
    io: Mutex<()>,
}

impl Link {
    fn call(
        &self,
        service: &ServiceInfo,
        action: &str,
        args: &[(&str, &str)],
        timeout: Duration,
    ) -> Result<soap::Reply, SoapError> {
        let _one_at_a_time = self.io.lock().unwrap_or_else(|e| e.into_inner());
        soap::call(service, action, args, timeout)
    }

    fn av(&self, action: &str, args: &[(&str, &str)]) -> Result<soap::Reply, SoapError> {
        self.call(
            &self.info.av_transport,
            action,
            args,
            self.timing.request_timeout,
        )
    }

    fn rc(&self, action: &str, args: &[(&str, &str)]) -> Result<soap::Reply, CastError> {
        let svc = self
            .info
            .rendering_control
            .as_ref()
            .ok_or_else(|| CastError::Other("the device has no volume control".into()))?;
        self.call(svc, action, args, self.timing.request_timeout)
            .map_err(|e| e.to_cast_error())
    }

    fn sample(&self) -> Result<Sample, SoapError> {
        let t = self.call(
            &self.info.av_transport,
            "GetTransportInfo",
            &[("InstanceID", "0")],
            self.timing.poll_timeout,
        )?;
        let transport = t.get("CurrentTransportState").unwrap_or("").to_string();
        let status = t.get("CurrentTransportStatus").unwrap_or("").to_string();
        // The position is best effort: a device between two media may refuse.
        let (position, duration) = match self.call(
            &self.info.av_transport,
            "GetPositionInfo",
            &[("InstanceID", "0")],
            self.timing.poll_timeout,
        ) {
            Ok(p) => (
                p.get("RelTime")
                    .and_then(parse_time)
                    .or_else(|| p.get("AbsTime").and_then(parse_time)),
                p.get("TrackDuration").and_then(parse_time),
            ),
            Err(e @ SoapError::Io(..)) => return Err(e),
            Err(_) => (None, None),
        };
        Ok(Sample {
            transport,
            status,
            position,
            duration,
        })
    }

    fn read_volume(&self, shared: &Shared) {
        if self.info.rendering_control.is_none() {
            return;
        }
        let vol = self.rc("GetVolume", &[("InstanceID", "0"), ("Channel", "Master")]);
        let mute = self.rc("GetMute", &[("InstanceID", "0"), ("Channel", "Master")]);
        let mut st = shared.lock();
        if let Ok(v) = vol
            && let Some(n) = v
                .get("CurrentVolume")
                .and_then(|t| t.trim().parse::<f32>().ok())
        {
            st.volume = (n / self.profile.volume_max as f32).clamp(0.0, 1.0);
        }
        if let Ok(m) = mute
            && let Some(t) = m.get("CurrentMute")
        {
            st.muted = matches!(t.trim(), "1" | "true" | "True" | "TRUE");
        }
    }
}

/// One DLNA renderer. Make it with [`DlnaReceiver::connect`].
pub struct DlnaReceiver {
    link: Arc<Link>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    poller: Option<JoinHandle<()>>,
    hints: DlnaHints,
    closed: bool,
}

impl DlnaReceiver {
    /// Checks that the device answers and starts watching it. Blocks for the answer of one
    /// request. The profile comes from [`DlnaProfile::for_device`].
    pub fn connect(info: &DlnaInfo) -> Result<DlnaReceiver, CastError> {
        DlnaReceiver::connect_with(info, DlnaProfile::for_device(info), DlnaTiming::default())
    }

    pub fn connect_with(
        info: &DlnaInfo,
        profile: DlnaProfile,
        timing: DlnaTiming,
    ) -> Result<DlnaReceiver, CastError> {
        let link = Arc::new(Link {
            info: info.clone(),
            profile,
            timing,
            io: Mutex::new(()),
        });
        link.call(
            &link.info.av_transport,
            "GetTransportInfo",
            &[("InstanceID", "0")],
            timing.request_timeout,
        )
        .map_err(|e| match e.to_cast_error() {
            CastError::Disconnected | CastError::Timeout => CastError::Connect(e.to_string()),
            other => other,
        })?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State::new()),
            wake: Condvar::new(),
        });
        link.read_volume(&shared);
        let stop = Arc::new(AtomicBool::new(false));
        let poller = std::thread::Builder::new()
            .name("vuna-cast-dlna".into())
            .spawn({
                let (link, shared, stop) = (link.clone(), shared.clone(), stop.clone());
                move || poll_loop(&link, &shared, &stop)
            })
            .map_err(|e| CastError::Other(format!("cannot start the poll thread: {e}")))?;
        Ok(DlnaReceiver {
            link,
            shared,
            stop,
            poller: Some(poller),
            hints: DlnaHints::default(),
            closed: false,
        })
    }

    /// What to tell the device about the next [`Receiver::load`].
    pub fn set_hints(&mut self, hints: DlnaHints) {
        self.hints = hints;
    }

    pub fn info(&self) -> &DlnaInfo {
        &self.link.info
    }

    pub fn profile(&self) -> &DlnaProfile {
        &self.link.profile
    }

    fn didl(&self, media: &MediaSpec) -> String {
        let h = &self.hints;
        let subtitle = h
            .subtitle_srt_url
            .as_ref()
            .map(|url| DidlSubtitle {
                url: url.clone(),
                kind: "srt".into(),
            })
            .or_else(|| {
                media.subtitle.as_ref().map(|s| DidlSubtitle {
                    url: s.url.clone(),
                    kind: "vtt".into(),
                })
            });
        didl::build(
            &DidlItem {
                title: media.title.clone().unwrap_or_else(|| "vuna".into()),
                url: media.url.clone(),
                mime: media.content_type.clone(),
                size: h.size,
                duration: h.duration,
                resolution: h.resolution,
                profile_name: h
                    .profile_name
                    .clone()
                    .filter(|_| self.link.profile.send_profile_name),
                subtitle,
            },
            &self.link.profile,
        )
    }

    /// Forgets the media before a `Stop` that vuna sends itself, so that the poll thread does not
    /// take the stop it sees next for the TV remote's, or for the end of the media.
    fn quiesce(&self) {
        let mut st = self.shared.lock();
        st.loaded = false;
        st.pending_seek = None;
    }

    fn av_cast(&self, action: &str, args: &[(&str, &str)]) -> Result<soap::Reply, CastError> {
        self.link.av(action, args).map_err(|e| e.to_cast_error())
    }
}

fn poll_loop(link: &Link, shared: &Shared, stop: &AtomicBool) {
    let mut round = 0u32;
    loop {
        {
            let guard = shared.lock();
            let (_guard, _) = shared
                .wake
                .wait_timeout(guard, link.timing.poll)
                .unwrap_or_else(|e| e.into_inner());
        }
        if stop.load(Ordering::SeqCst) {
            return;
        }
        round += 1;
        match link.sample() {
            Ok(sample) => {
                let seek = {
                    let mut st = shared.lock();
                    if st.disconnected {
                        // Waits for `reconnect`.
                        continue;
                    }
                    apply_sample(&mut st, &sample, Instant::now(), &link.timing);
                    take_due_seek(&mut st, Instant::now())
                };
                if let Some(pos) = seek {
                    let r = link.av(
                        "Seek",
                        &[
                            ("InstanceID", "0"),
                            ("Unit", "REL_TIME"),
                            ("Target", &format_time(pos)),
                        ],
                    );
                    let mut st = shared.lock();
                    match r {
                        Ok(_) => {
                            st.set_position(pos, Instant::now());
                            st.last_position = pos;
                        }
                        Err(e) => tracing::debug!("dlna: the start seek failed: {e}"),
                    }
                }
                if round.is_multiple_of(4) {
                    link.read_volume(shared);
                }
            }
            Err(e) => {
                let mut st = shared.lock();
                st.failures += 1;
                tracing::debug!("dlna: a poll failed ({}): {e}", st.failures);
                if st.failures >= link.timing.failures_to_disconnect && !st.disconnected {
                    st.disconnected = true;
                    st.player = PlayState::Disconnected;
                    st.events.push(ReceiverEvent::Disconnected);
                }
            }
        }
    }
}

/// The start seek, once the device plays (or pauses) and the window has not run out.
fn take_due_seek(st: &mut State, now: Instant) -> Option<f64> {
    let (pos, deadline) = st.pending_seek?;
    if now > deadline {
        st.pending_seek = None;
        return None;
    }
    matches!(st.player, PlayState::Playing | PlayState::Paused).then(|| {
        st.pending_seek = None;
        pos
    })
}

impl Receiver for DlnaReceiver {
    fn id(&self) -> &str {
        &self.link.info.udn
    }

    fn name(&self) -> &str {
        &self.link.info.friendly_name
    }

    fn kind(&self) -> ReceiverKind {
        ReceiverKind::Dlna
    }

    fn load(&mut self, media: &MediaSpec, start: f64) -> Result<(), CastError> {
        if self.shared.lock().disconnected {
            return Err(CastError::Disconnected);
        }
        if self.link.profile.stop_before_load {
            let busy = matches!(
                self.shared.lock().player,
                PlayState::Playing | PlayState::Paused | PlayState::Buffering
            );
            if busy {
                self.quiesce();
                let _ = self.link.av("Stop", &[("InstanceID", "0")]);
            }
        }
        let didl = self.didl(media);
        let set = |meta: &str| {
            self.link.av(
                "SetAVTransportURI",
                &[
                    ("InstanceID", "0"),
                    ("CurrentURI", &media.url),
                    ("CurrentURIMetaData", meta),
                ],
            )
        };
        // A device that cannot read the metadata is tried again without it, unless it has already
        // said that it does not like the media itself.
        if let Err(first) = set(&didl) {
            let media_problem = first.to_cast_error().is_media_problem();
            let retry_worthwhile = matches!(first, SoapError::Upnp { .. } | SoapError::Http(_));
            if media_problem || !retry_worthwhile || set("").is_err() {
                return Err(first.to_cast_error());
            }
        }
        {
            let mut st = self.shared.lock();
            st.begin(start, self.hints.duration, Instant::now());
            st.pending_seek = (start >= MIN_START_SEEK)
                .then(|| (start, Instant::now() + self.link.timing.seek_window));
        }
        if let Err(e) = self.av_cast("Play", &[("InstanceID", "0"), ("Speed", "1")]) {
            let mut st = self.shared.lock();
            st.loaded = false;
            st.player = PlayState::Idle;
            return Err(e);
        }
        self.shared.wake.notify_all();
        Ok(())
    }

    fn play(&mut self) -> Result<(), CastError> {
        self.av_cast("Play", &[("InstanceID", "0"), ("Speed", "1")])?;
        let mut st = self.shared.lock();
        if st.loaded {
            let now = Instant::now();
            let p = st.current(now);
            st.set_position(p, now);
            st.player = PlayState::Playing;
        }
        Ok(())
    }

    fn pause(&mut self) -> Result<(), CastError> {
        self.av_cast("Pause", &[("InstanceID", "0")])?;
        let mut st = self.shared.lock();
        if st.loaded {
            let now = Instant::now();
            let p = st.current(now);
            st.set_position(p, now);
            st.player = PlayState::Paused;
        }
        Ok(())
    }

    fn stop(&mut self) -> Result<(), CastError> {
        self.quiesce();
        let r = self.av_cast("Stop", &[("InstanceID", "0")]);
        // Whatever the device said, the user wanted it stopped: the next STOPPED is not news.
        let mut st = self.shared.lock();
        st.loaded = false;
        st.pending_seek = None;
        st.player = PlayState::Idle;
        st.set_position(0.0, Instant::now());
        r.map(|_| ())
    }

    fn seek(&mut self, position: f64) -> Result<(), CastError> {
        let target = format_time(position);
        let relative = self.av_cast(
            "Seek",
            &[
                ("InstanceID", "0"),
                ("Unit", "REL_TIME"),
                ("Target", &target),
            ],
        );
        let result = match relative {
            Err(CastError::Protocol(m))
                if ["UPnP 710", "UPnP 711", "UPnP 402"]
                    .iter()
                    .any(|p| m.starts_with(p)) =>
            {
                // 710 and 711 are "seek mode not supported": some devices want ABS_TIME.
                self.av_cast(
                    "Seek",
                    &[
                        ("InstanceID", "0"),
                        ("Unit", "ABS_TIME"),
                        ("Target", &target),
                    ],
                )
            }
            other => other,
        };
        result?;
        let mut st = self.shared.lock();
        st.set_position(position, Instant::now());
        st.last_position = position;
        st.pending_seek = None;
        Ok(())
    }

    fn set_volume(&mut self, level: f32) -> Result<(), CastError> {
        let max = self.link.profile.volume_max;
        let value = ((level.clamp(0.0, 1.0) * max as f32).round() as u32).to_string();
        self.link.rc(
            "SetVolume",
            &[
                ("InstanceID", "0"),
                ("Channel", "Master"),
                ("DesiredVolume", &value),
            ],
        )?;
        self.shared.lock().volume = level.clamp(0.0, 1.0);
        Ok(())
    }

    fn set_mute(&mut self, muted: bool) -> Result<(), CastError> {
        self.link.rc(
            "SetMute",
            &[
                ("InstanceID", "0"),
                ("Channel", "Master"),
                ("DesiredMute", if muted { "1" } else { "0" }),
            ],
        )?;
        self.shared.lock().muted = muted;
        Ok(())
    }

    fn status(&self) -> RemoteStatus {
        let st = self.shared.lock();
        RemoteStatus {
            state: st.player,
            position: st.current(Instant::now()),
            duration: st.duration,
            volume: st.volume,
            muted: st.muted,
        }
    }

    fn take_events(&mut self) -> Vec<ReceiverEvent> {
        std::mem::take(&mut self.shared.lock().events)
    }

    fn reconnect(&mut self) -> Result<(), CastError> {
        let sample = self.link.sample().map_err(|e| e.to_cast_error())?;
        let mut st = self.shared.lock();
        if st.disconnected {
            st.disconnected = false;
            st.failures = 0;
            // The state before the loss is not known any more; the device's word counts now.
            st.player = if st.loaded {
                PlayState::Buffering
            } else {
                PlayState::Idle
            };
            st.events.push(ReceiverEvent::Reconnected);
        }
        apply_sample(&mut st, &sample, Instant::now(), &self.link.timing);
        drop(st);
        self.shared.wake.notify_all();
        Ok(())
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.stop.store(true, Ordering::SeqCst);
        self.shared.wake.notify_all();
        if let Some(t) = self.poller.take() {
            let _ = t.join();
        }
    }
}

impl Drop for DlnaReceiver {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(transport: &str, pos: f64, dur: f64) -> Sample {
        Sample {
            transport: transport.into(),
            status: "OK".into(),
            position: Some(pos),
            duration: Some(dur),
        }
    }

    fn loaded() -> (State, Instant, DlnaTiming) {
        let mut st = State::new();
        let now = Instant::now();
        st.begin(0.0, None, now);
        (st, now, DlnaTiming::default())
    }

    #[test]
    fn playing_announces_the_load_once_and_tracks_position_and_length() {
        let (mut st, now, t) = loaded();
        apply_sample(&mut st, &sample("TRANSITIONING", 0.0, 0.0), now, &t);
        assert_eq!(st.player, PlayState::Buffering);
        apply_sample(&mut st, &sample("PLAYING", 1.0, 100.0), now, &t);
        apply_sample(&mut st, &sample("PLAYING", 2.0, 100.0), now, &t);
        assert_eq!(st.player, PlayState::Playing);
        assert_eq!((st.position, st.duration), (2.0, Some(100.0)));
        assert_eq!(st.events, vec![ReceiverEvent::Loaded]);
        apply_sample(&mut st, &sample("PAUSED_PLAYBACK", 3.0, 100.0), now, &t);
        assert_eq!(st.player, PlayState::Paused);
    }

    #[test]
    fn stopped_near_the_end_is_finished_and_the_reset_position_does_not_matter() {
        let (mut st, now, t) = loaded();
        apply_sample(&mut st, &sample("PLAYING", 98.5, 100.0), now, &t);
        st.events.clear();
        // Renderers reset the position to 0 when they stop.
        apply_sample(&mut st, &sample("STOPPED", 0.0, 100.0), now, &t);
        assert_eq!(st.player, PlayState::Ended);
        assert_eq!(st.events, vec![ReceiverEvent::Finished]);
        assert_eq!(st.position, 100.0);
        // Further STOPPED readings are not news.
        apply_sample(&mut st, &sample("STOPPED", 0.0, 100.0), now, &t);
        apply_sample(&mut st, &sample("NO_MEDIA_PRESENT", 0.0, 0.0), now, &t);
        assert_eq!(st.events, vec![ReceiverEvent::Finished]);
        assert_eq!(st.player, PlayState::Ended);
    }

    #[test]
    fn stopped_in_the_middle_is_stopped_from_outside() {
        let (mut st, now, t) = loaded();
        apply_sample(&mut st, &sample("PLAYING", 40.0, 100.0), now, &t);
        st.events.clear();
        apply_sample(&mut st, &sample("STOPPED", 0.0, 100.0), now, &t);
        assert_eq!(st.player, PlayState::Idle);
        assert_eq!(st.events, vec![ReceiverEvent::Stopped]);
    }

    #[test]
    fn a_stop_that_vuna_asked_for_is_silent() {
        let (mut st, now, t) = loaded();
        apply_sample(&mut st, &sample("PLAYING", 40.0, 100.0), now, &t);
        st.events.clear();
        // What `stop()` does to the state before the device answers.
        st.loaded = false;
        st.player = PlayState::Idle;
        apply_sample(&mut st, &sample("STOPPED", 0.0, 100.0), now, &t);
        apply_sample(&mut st, &sample("NO_MEDIA_PRESENT", 0.0, 0.0), now, &t);
        assert!(st.events.is_empty());
        assert_eq!(st.player, PlayState::Idle);
    }

    #[test]
    fn an_unknown_length_is_never_taken_as_the_end() {
        let (mut st, now, t) = loaded();
        apply_sample(&mut st, &sample("PLAYING", 40.0, 0.0), now, &t);
        st.events.clear();
        apply_sample(&mut st, &sample("STOPPED", 0.0, 0.0), now, &t);
        assert_eq!(st.events, vec![ReceiverEvent::Stopped]);
    }

    #[test]
    fn the_length_from_the_file_stands_in_when_the_device_reports_none() {
        let mut st = State::new();
        let now = Instant::now();
        let t = DlnaTiming::default();
        st.begin(0.0, Some(60.0), now);
        apply_sample(&mut st, &sample("PLAYING", 58.0, 0.0), now, &t);
        st.events.clear();
        apply_sample(&mut st, &sample("STOPPED", 0.0, 0.0), now, &t);
        assert_eq!(st.events, vec![ReceiverEvent::Finished]);
    }

    #[test]
    fn stopped_without_ever_playing_fails_only_after_the_grace_time() {
        let (mut st, now, t) = loaded();
        apply_sample(&mut st, &sample("STOPPED", 0.0, 0.0), now, &t);
        assert_eq!(st.player, PlayState::Buffering);
        assert!(st.events.is_empty());
        let later = now + t.start_grace + Duration::from_secs(1);
        apply_sample(&mut st, &sample("STOPPED", 0.0, 0.0), later, &t);
        assert_eq!(st.player, PlayState::Failed);
        assert!(matches!(&st.events[..], [ReceiverEvent::Failed(e)] if e.is_media_problem()));
        apply_sample(&mut st, &sample("STOPPED", 0.0, 0.0), later, &t);
        assert_eq!(st.events.len(), 1);
    }

    #[test]
    fn the_error_status_is_a_failure() {
        let (mut st, now, t) = loaded();
        let mut s = sample("STOPPED", 0.0, 0.0);
        s.status = "ERROR_OCCURRED".into();
        apply_sample(&mut st, &s, now, &t);
        assert_eq!(st.player, PlayState::Failed);
        assert_eq!(st.events.len(), 1);
    }

    #[test]
    fn what_vuna_did_not_load_is_not_followed() {
        let mut st = State::new();
        let now = Instant::now();
        let t = DlnaTiming::default();
        apply_sample(&mut st, &sample("PLAYING", 5.0, 50.0), now, &t);
        assert_eq!(st.player, PlayState::Idle);
        assert!(st.events.is_empty());
    }

    #[test]
    fn the_start_seek_waits_for_playing_and_expires() {
        let (mut st, now, t) = loaded();
        st.pending_seek = Some((30.0, now + Duration::from_secs(20)));
        assert_eq!(take_due_seek(&mut st, now), None);
        apply_sample(&mut st, &sample("PLAYING", 0.0, 100.0), now, &t);
        assert_eq!(take_due_seek(&mut st, now), Some(30.0));
        assert_eq!(take_due_seek(&mut st, now), None);
        st.pending_seek = Some((30.0, now));
        assert_eq!(take_due_seek(&mut st, now + Duration::from_secs(1)), None);
        assert!(st.pending_seek.is_none());
    }

    #[test]
    fn the_position_moves_while_playing_and_stays_inside_the_length() {
        let (mut st, now, t) = loaded();
        apply_sample(&mut st, &sample("PLAYING", 10.0, 12.0), now, &t);
        assert!((st.current(now + Duration::from_secs(1)) - 11.0).abs() < 1e-9);
        assert_eq!(st.current(now + Duration::from_secs(30)), 12.0);
        apply_sample(&mut st, &sample("PAUSED_PLAYBACK", 10.0, 12.0), now, &t);
        assert_eq!(st.current(now + Duration::from_secs(30)), 10.0);
    }

    #[test]
    fn a_stop_after_a_backward_seek_is_not_the_end() {
        let (mut st, now, t) = loaded();
        apply_sample(&mut st, &sample("PLAYING", 98.0, 100.0), now, &t);
        // Seeked back to 10 seconds, then the stop button on the remote at 30.
        st.last_position = 10.0;
        apply_sample(&mut st, &sample("PLAYING", 30.0, 100.0), now, &t);
        st.events.clear();
        apply_sample(&mut st, &sample("STOPPED", 0.0, 100.0), now, &t);
        assert_eq!(st.events, vec![ReceiverEvent::Stopped]);
    }
}
