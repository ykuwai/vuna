//! Play on another device ("cast"): the app's side of `vuna-cast` (D-205, design
//! `design-cast.md`). The crate does the network work; this module decides what the window does
//! with it, as pure functions that need no window, so they are tested alone:
//!
//! - which device a model name stands for, and the rows of the device list ([`rows`]);
//! - what a command for the video means while a device plays it ([`route`]) and what the bar then
//!   shows ([`patch_state`]);
//! - how a failed send is put in words ([`Note`]), and where the PC's player carries on when
//!   the cast stops ([`resume_plan`]);
//! - when the video on screen is not the one the device has ([`follows`]).
//!
//! The pieces with threads are [`Finder`] (finds devices, only while the list is open) and
//! [`Remote`] (one connection, on a thread of its own, so a slow device never stops the window).
//! The wiring to the window is `app/cast.rs`. Nothing here opens a socket until the user asks.

mod finder;
mod remote;

pub use finder::Finder;
pub use remote::{Job, Phase, Remote};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use vuna_cast::{Device, PlayState, ReceiverKind, RemoteStatus};
use vuna_core::{PlayerCommand, PlayerState, SeekTarget};

/// The environment variable of the pretend device (development and tests only, and only in a
/// build with the `cast-fake` feature). See [`finder`].
#[cfg(feature = "cast-fake")]
pub const FAKE_ENV: &str = "VUNA_CAST_FAKE";

/// How long the list says it is looking before it says nothing was found.
pub const NOT_FOUND_AFTER: Duration = Duration::from_secs(8);

/// The picture beside a device in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceIcon {
    Chromecast,
    Tv,
    Speaker,
}

impl DeviceIcon {
    /// From the `md` field a Cast device announces ("Chromecast Ultra", "Nest Mini", "BRAVIA 4K
    /// GB" ...). An unknown model is a television: what most Cast receivers are built into.
    pub fn from_model(model: Option<&str>) -> DeviceIcon {
        let m = model.unwrap_or("").to_ascii_lowercase();
        if m.contains("chromecast") && !m.contains("audio") {
            DeviceIcon::Chromecast
        } else if m.contains("audio")
            || m.contains("mini")
            || m.contains("speaker")
            || m.contains("home")
            || m.contains("max")
        {
            DeviceIcon::Speaker
        } else {
            DeviceIcon::Tv
        }
    }

    /// The number the UI reads (see `CastDevice.icon`).
    pub fn code(self) -> i32 {
        match self {
            DeviceIcon::Chromecast => 0,
            DeviceIcon::Tv => 1,
            DeviceIcon::Speaker => 2,
        }
    }
}

/// One row of the device list.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub icon: DeviceIcon,
    /// The protocol, in the small letters on the right: "Cast".
    pub kind: &'static str,
}

/// The rows for the devices found, by name. A device found twice (two addresses, a record that
/// came again) is one row, and a device that answers as Cast and as DLNA under one name is its Cast
/// row only (Cast is what is tried first).
pub fn rows(devices: &[Device]) -> Vec<Row> {
    let same_name =
        |a: &Device, b: &Device| a.name.trim().to_lowercase() == b.name.trim().to_lowercase();
    let mut out: Vec<Row> = Vec::new();
    for d in devices {
        if out.iter().any(|r| r.id == d.id) {
            continue;
        }
        let hidden = d.kind != ReceiverKind::Cast
            && devices
                .iter()
                .any(|c| c.kind == ReceiverKind::Cast && same_name(c, d));
        if hidden {
            continue;
        }
        out.push(Row {
            id: d.id.clone(),
            name: d.name.clone(),
            icon: DeviceIcon::from_model(d.model.as_deref()),
            kind: match d.kind {
                ReceiverKind::Cast => "Cast",
                ReceiverKind::Dlna => "DLNA",
                ReceiverKind::AirPlay => "AirPlay",
            },
        });
    }
    out.sort_by_key(|r| r.name.to_lowercase());
    out
}

/// What the list says while it looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Search {
    /// Nothing yet, and still early.
    Looking,
    /// Some found; the search goes on quietly.
    Found,
    /// Long enough without an answer.
    NotFound,
}

pub fn search_state(found: usize, since: Duration) -> Search {
    if found > 0 {
        Search::Found
    } else if since >= NOT_FOUND_AFTER {
        Search::NotFound
    } else {
        Search::Looking
    }
}

/// What a command meant for the PC's player becomes while a device plays the video.
#[derive(Clone, Debug, PartialEq)]
pub enum Intent {
    Play,
    Pause,
    /// Play from the start again (the video ended).
    Replay,
    /// Seconds.
    Seek(f64),
    /// 0 to 1.
    Volume(f32),
    Mute(bool),
    /// The playback speed (the device does it; the PC's player, paused, keeps the number).
    Rate(f64),
    /// Nothing happens: the device has no such thing (speed, frame step).
    Ignore,
    /// Not about playing: the PC's player takes it as it is (a subtitle choice, the A-B repeat).
    Pass,
}

/// How the commands of the keys, the bar and the assistant are understood while a device plays
/// the video. `status` is what the device last said; `chapter_starts` are the chapters of the
/// video, sorted.
pub fn route(cmd: &PlayerCommand, status: &RemoteStatus, chapter_starts: &[f64]) -> Intent {
    use PlayerCommand as C;
    let duration = status.duration.unwrap_or(0.0);
    let ended = status.state == PlayState::Ended;
    let playing = matches!(status.state, PlayState::Playing | PlayState::Buffering);
    match cmd {
        C::Play if ended => Intent::Replay,
        C::Play => Intent::Play,
        C::Pause => Intent::Pause,
        C::TogglePause if ended => Intent::Replay,
        C::TogglePause if playing => Intent::Pause,
        C::TogglePause => Intent::Play,
        C::Seek(target) => {
            if duration <= 0.0 {
                // The length is not known yet: only a place named outright means something.
                return match target {
                    SeekTarget::Absolute(s) if s.is_finite() => Intent::Seek(s.max(0.0)),
                    _ => Intent::Ignore,
                };
            }
            // The very end is not asked for: the device would end the video on the spot.
            let latest = if duration > 2.0 {
                duration - 1.0
            } else {
                duration
            };
            Intent::Seek(
                target
                    .resolve(status.position, duration, chapter_starts)
                    .min(latest),
            )
        }
        C::SetVolume(v) => Intent::Volume(unit(*v)),
        C::AdjustVolume(d) => Intent::Volume(unit(f64::from(status.volume) * 100.0 + d)),
        C::SetMute(m) => Intent::Mute(*m),
        C::ToggleMute => Intent::Mute(!status.muted),
        C::SetSpeed(s) => Intent::Rate(s.clamp(0.5, 2.0)),
        C::FrameStep { .. } | C::StepSpeed { .. } => Intent::Ignore,
        _ => Intent::Pass,
    }
}

fn unit(percent: f64) -> f32 {
    if percent.is_finite() {
        (percent / 100.0).clamp(0.0, 1.0) as f32
    } else {
        1.0
    }
}

/// The video's state as the bar shows it while the device plays it: the device's place, its
/// pause, its volume. Everything downstream (the seek bar, the saved position and the history,
/// the end of the video, the speaker mark on the tab) then follows the device with no other change.
pub fn patch_state(state: &mut PlayerState, status: &RemoteStatus) {
    match status.state {
        PlayState::Playing | PlayState::Buffering => {
            state.paused = false;
            state.eof = false;
            state.position = status.position;
        }
        PlayState::Paused => {
            state.paused = true;
            state.eof = false;
            state.position = status.position;
        }
        PlayState::Ended => {
            state.paused = true;
            state.eof = true;
            state.position = status.duration.unwrap_or(status.position);
        }
        // Between files, or the device went away: the PC's own numbers stay.
        PlayState::Idle | PlayState::Failed | PlayState::Disconnected => {}
    }
    state.volume = f64::from(status.volume) * 100.0;
    state.muted = status.muted;
}

/// Where the PC's player carries on when the cast stops.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Resume {
    /// Seconds. `None` leaves the player where it is.
    pub position: Option<f64>,
    pub play: bool,
}

/// The device's last place and state decide it (design chapter 5: back on the PC from where the
/// device was). A video that ended on the device starts again from its start on the PC, paused,
/// and a failed send goes on from where it was left, playing if it was.
pub fn resume_plan(status: Option<&RemoteStatus>, was_playing: bool) -> Resume {
    let Some(s) = status else {
        return Resume {
            position: None,
            play: was_playing,
        };
    };
    match s.state {
        PlayState::Ended => Resume {
            position: Some(0.0),
            play: false,
        },
        PlayState::Playing | PlayState::Buffering => Resume {
            position: Some(s.position),
            play: true,
        },
        PlayState::Paused => Resume {
            position: Some(s.position),
            play: false,
        },
        PlayState::Idle | PlayState::Failed | PlayState::Disconnected => Resume {
            position: None,
            play: was_playing,
        },
    }
}

/// The video on screen is a different file from the one the device has: send the new one. The
/// tab must have loaded it (a state that still describes the previous file is not it).
pub fn follows(on_device: &Path, loaded_in_tab: Option<&Path>, tab_busy: bool) -> bool {
    !tab_busy && loaded_in_tab.is_some_and(|p| p != on_device)
}

/// What a tab does with a command while a device plays its video.
#[derive(Debug, PartialEq)]
pub enum Handled {
    /// The device took it (or dropped it): the PC's player is not touched.
    Consumed,
    /// The PC's player runs it as it is.
    Local(PlayerCommand),
    /// A video is opened in the tab while the cast goes on: it loads paused, and `app/cast.rs`
    /// sends it to the device once it has.
    OpenPaused(PathBuf, Option<f64>),
}

/// What a tab carries while a device plays its video: the connection, so that every command for
/// the player (the keys, the bar, the assistant) can go to the device instead, and whether the
/// PC's own player was found playing (it must stay paused).
#[derive(Default)]
pub struct Hook {
    remote: Option<Arc<Remote>>,
    local_playing: bool,
}

impl Hook {
    pub fn set(&mut self, remote: Option<Arc<Remote>>) {
        self.remote = remote;
    }

    pub fn is_on(&self) -> bool {
        self.remote.is_some()
    }

    /// The PC's player is running although the device plays the video.
    pub fn local_is_playing(&self) -> bool {
        self.remote.is_some() && self.local_playing
    }

    /// A command for the player of the tab.
    pub fn handle(&self, cmd: PlayerCommand, chapter_starts: &[f64]) -> Handled {
        let Some(remote) = &self.remote else {
            return Handled::Local(cmd);
        };
        if let PlayerCommand::Open { path, start } = cmd {
            return Handled::OpenPaused(path, start);
        }
        let status = remote.snapshot().status;
        match route(&cmd, &status, chapter_starts) {
            Intent::Pass => Handled::Local(cmd),
            Intent::Ignore => Handled::Consumed,
            Intent::Play => {
                remote.play();
                Handled::Consumed
            }
            Intent::Pause => {
                remote.pause();
                Handled::Consumed
            }
            Intent::Replay => {
                remote.replay();
                Handled::Consumed
            }
            Intent::Seek(t) => {
                remote.seek(t);
                Handled::Consumed
            }
            Intent::Volume(v) => {
                remote.volume(v);
                Handled::Consumed
            }
            Intent::Mute(m) => {
                remote.mute(m);
                Handled::Consumed
            }
            Intent::Rate(r) if remote.can_rate() => {
                remote.rate(r);
                // The PC's player is paused; it keeps the number, so the bar shows it.
                Handled::Local(PlayerCommand::SetSpeed(r))
            }
            // A device that cannot change the speed: nothing happens, as it was.
            Intent::Rate(_) => Handled::Consumed,
        }
    }

    /// A drag on the seek bar: true when it is the device that is seeked.
    pub fn scrub(&self, seconds: f64) -> bool {
        match &self.remote {
            Some(r) => {
                r.seek(seconds);
                true
            }
            None => false,
        }
    }

    /// The release of a drag (`exact` where the pointer let go, after a drag).
    pub fn scrub_end(&self, exact: Option<f64>) -> bool {
        match &self.remote {
            Some(r) => {
                if let Some(t) = exact {
                    r.seek(t);
                }
                true
            }
            None => false,
        }
    }

    /// After the tab took the PC player's state: notes whether it plays, and puts the device's
    /// place, pause and volume over it while the device has this very file.
    pub fn after_refresh(&mut self, state: &mut PlayerState) {
        self.local_playing = !state.paused && !state.eof;
        let Some(remote) = &self.remote else { return };
        let snap = remote.snapshot();
        let same = snap.file.as_deref() == state.media.as_ref().map(|m| m.path.as_path());
        if snap.phase == Phase::Live && same {
            patch_state(state, &snap.status);
        }
    }
}

/// What the note says about a send, as words the window has a translation for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    /// "This device may not be able to play this" (it was sent as it was and refused).
    MayNotPlay,
    /// The file would have to be converted, which is not done yet.
    CannotConvert,
    /// ffmpeg is not there (it reads the file and copies it into an mp4).
    NoFfmpeg,
    /// Another window is sending.
    Busy,
    /// The device cannot be reached.
    Unreachable,
    /// The connection was lost and did not come back.
    Lost,
    /// Anything else.
    Failed,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use vuna_core::PlayerCommand as C;

    fn status(state: PlayState, position: f64) -> RemoteStatus {
        RemoteStatus {
            state,
            position,
            duration: Some(100.0),
            volume: 0.5,
            muted: false,
        }
    }

    fn device(id: &str, name: &str, model: Option<&str>) -> Device {
        Device {
            id: id.into(),
            name: name.into(),
            kind: ReceiverKind::Cast,
            model: model.map(str::to_owned),
            addrs: vec!["127.0.0.1".parse().unwrap()],
            port: 8009,
        }
    }

    #[test]
    fn a_model_name_picks_the_picture() {
        use DeviceIcon::*;
        assert_eq!(DeviceIcon::from_model(Some("Chromecast")), Chromecast);
        assert_eq!(DeviceIcon::from_model(Some("Chromecast Ultra")), Chromecast);
        assert_eq!(DeviceIcon::from_model(Some("Chromecast Audio")), Speaker);
        assert_eq!(DeviceIcon::from_model(Some("Google Home Mini")), Speaker);
        assert_eq!(DeviceIcon::from_model(Some("Nest Audio")), Speaker);
        assert_eq!(DeviceIcon::from_model(Some("Google TV Streamer")), Tv);
        assert_eq!(DeviceIcon::from_model(Some("BRAVIA 4K GB")), Tv);
        assert_eq!(DeviceIcon::from_model(None), Tv);
    }

    #[test]
    fn the_list_is_by_name_and_has_each_device_once() {
        let found = [
            device("b", "Study", Some("Chromecast")),
            device("a", "bedroom", None),
            device("b", "Study", Some("Chromecast")),
            device("c", "Kitchen", Some("Nest Mini")),
        ];
        let r = rows(&found);
        let names: Vec<_> = r.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["bedroom", "Kitchen", "Study"]);
        assert_eq!(r[2].icon, DeviceIcon::Chromecast);
        assert_eq!(r[1].icon, DeviceIcon::Speaker);
        assert_eq!(r[0].kind, "Cast");
    }

    #[test]
    fn a_device_found_as_cast_and_as_dlna_is_listed_as_cast() {
        let mut dlna = device("uuid:1", "Living room", None);
        dlna.kind = ReceiverKind::Dlna;
        let mut other = device("uuid:2", "Study TV", None);
        other.kind = ReceiverKind::Dlna;
        let found = [
            dlna,
            device("abc", "living room", Some("Chromecast")),
            other,
        ];
        let r = rows(&found);
        let shown: Vec<_> = r.iter().map(|r| (r.name.as_str(), r.kind)).collect();
        assert_eq!(shown, [("living room", "Cast"), ("Study TV", "DLNA")]);
    }

    #[test]
    fn the_list_says_nothing_found_only_after_a_while() {
        let s = Duration::from_secs;
        assert_eq!(search_state(0, s(2)), Search::Looking);
        assert_eq!(search_state(0, NOT_FOUND_AFTER), Search::NotFound);
        assert_eq!(search_state(1, s(60)), Search::Found);
    }

    #[test]
    fn pause_and_play_follow_what_the_device_is_doing() {
        let playing = status(PlayState::Playing, 10.0);
        let paused = status(PlayState::Paused, 10.0);
        let ended = status(PlayState::Ended, 100.0);
        assert_eq!(route(&C::TogglePause, &playing, &[]), Intent::Pause);
        assert_eq!(route(&C::TogglePause, &paused, &[]), Intent::Play);
        assert_eq!(route(&C::TogglePause, &ended, &[]), Intent::Replay);
        assert_eq!(route(&C::Play, &ended, &[]), Intent::Replay);
        assert_eq!(route(&C::Play, &paused, &[]), Intent::Play);
        assert_eq!(route(&C::Pause, &playing, &[]), Intent::Pause);
    }

    #[test]
    fn seeks_are_worked_out_from_the_devices_place_and_length() {
        let s = status(PlayState::Playing, 40.0);
        let to = |t| route(&C::Seek(t), &s, &[0.0, 30.0, 60.0]);
        assert_eq!(to(SeekTarget::Absolute(12.5)), Intent::Seek(12.5));
        assert_eq!(to(SeekTarget::Relative(10.0)), Intent::Seek(50.0));
        assert_eq!(to(SeekTarget::Relative(-100.0)), Intent::Seek(0.0));
        assert_eq!(to(SeekTarget::Relative(500.0)), Intent::Seek(99.0));
        assert_eq!(to(SeekTarget::Percent(25.0)), Intent::Seek(25.0));
        assert_eq!(to(SeekTarget::Chapter(1)), Intent::Seek(60.0));
        assert_eq!(to(SeekTarget::Chapter(-1)), Intent::Seek(30.0));
        // The very end is not asked for: the device would end the video on the spot.
        assert_eq!(to(SeekTarget::Percent(100.0)), Intent::Seek(99.0));
    }

    #[test]
    fn the_volume_is_the_devices_not_the_pcs() {
        let s = status(PlayState::Playing, 1.0);
        assert_eq!(route(&C::SetVolume(30.0), &s, &[]), Intent::Volume(0.3));
        assert_eq!(route(&C::SetVolume(900.0), &s, &[]), Intent::Volume(1.0));
        assert_eq!(route(&C::SetVolume(f64::NAN), &s, &[]), Intent::Volume(1.0));
        assert_eq!(route(&C::AdjustVolume(5.0), &s, &[]), Intent::Volume(0.55));
        assert_eq!(route(&C::AdjustVolume(-90.0), &s, &[]), Intent::Volume(0.0));
        assert_eq!(route(&C::ToggleMute, &s, &[]), Intent::Mute(true));
        let muted = RemoteStatus { muted: true, ..s };
        assert_eq!(route(&C::ToggleMute, &muted, &[]), Intent::Mute(false));
        assert_eq!(route(&C::SetMute(true), &s, &[]), Intent::Mute(true));
    }

    #[test]
    fn what_a_device_has_no_use_for_is_dropped_and_the_rest_passes() {
        let s = status(PlayState::Playing, 1.0);
        // The speed is the device's to change (Chromecast), within what it takes.
        assert_eq!(route(&C::SetSpeed(1.5), &s, &[]), Intent::Rate(1.5));
        assert_eq!(route(&C::SetSpeed(4.0), &s, &[]), Intent::Rate(2.0));
        assert_eq!(
            route(&C::StepSpeed { faster: true }, &s, &[]),
            Intent::Ignore
        );
        assert_eq!(
            route(&C::FrameStep { forward: true }, &s, &[]),
            Intent::Ignore
        );
        assert_eq!(route(&C::ToggleSubtitle, &s, &[]), Intent::Pass);
        assert_eq!(route(&C::Stop, &s, &[]), Intent::Pass);
    }

    #[test]
    fn the_bar_follows_the_device() {
        let mut st = PlayerState {
            paused: true,
            position: 3.0,
            volume: 100.0,
            ..PlayerState::default()
        };
        patch_state(&mut st, &status(PlayState::Playing, 42.0));
        assert!(!st.paused && !st.eof);
        assert_eq!(st.position, 42.0);
        assert_eq!(st.volume, 50.0);
        patch_state(&mut st, &status(PlayState::Paused, 43.0));
        assert!(st.paused && st.position == 43.0);
        patch_state(&mut st, &status(PlayState::Ended, 100.0));
        assert!(st.paused && st.eof && st.position == 100.0);
        // Between two files the PC's own numbers stay, only the volume is the device's.
        let mut st = PlayerState {
            position: 7.0,
            paused: true,
            ..PlayerState::default()
        };
        patch_state(&mut st, &RemoteStatus::IDLE);
        assert_eq!(st.position, 7.0);
        assert_eq!(st.volume, 100.0);
    }

    #[test]
    fn stopping_goes_on_from_where_the_device_was() {
        let r = |s: PlayState| resume_plan(Some(&status(s, 61.0)), false);
        assert_eq!(
            r(PlayState::Playing),
            Resume {
                position: Some(61.0),
                play: true
            }
        );
        assert_eq!(
            r(PlayState::Paused),
            Resume {
                position: Some(61.0),
                play: false
            }
        );
        assert_eq!(
            r(PlayState::Ended),
            Resume {
                position: Some(0.0),
                play: false
            }
        );
        // A send that never started: the PC's player goes on as it was.
        assert_eq!(
            resume_plan(None, true),
            Resume {
                position: None,
                play: true
            }
        );
        assert_eq!(
            r(PlayState::Disconnected),
            Resume {
                position: None,
                play: false
            }
        );
    }

    #[test]
    fn a_new_file_in_the_tab_is_sent_once_it_has_loaded() {
        let a = PathBuf::from("/v/a.mp4");
        let b = PathBuf::from("/v/b.mp4");
        assert!(follows(&a, Some(&b), false));
        assert!(!follows(&a, Some(&a), false));
        // Still opening, or nothing loaded yet: wait.
        assert!(!follows(&a, Some(&b), true));
        assert!(!follows(&a, None, false));
    }
}
