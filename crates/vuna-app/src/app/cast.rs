//! Play on another device: what the window does with it (design `design-cast.md`, D-205). The
//! decisions are in `crate::cast`; the thread that talks to a device is `cast::Remote`. This file
//! joins them to the window: the device list that opens as a page of the gear menu, the question
//! before the first send, starting and ending a send, and keeping the video in front and the
//! device the same.
//!
//! While a device plays a video, the tab's player stays where it was, paused. Every command for
//! it (keys, bar, menus, the assistant) goes to the device (`Tab::apply` asks `cast::Hook`), and
//! the tab's state shows the device's place, pause and volume, so the seek bar, the saved
//! position, the history and the end of the video all follow the device with nothing else
//! changed. A video opened in the tab meanwhile (next, autoplay, a click in the list) loads
//! paused and is sent to the same device.

use super::*;
use crate::cast::{self, Finder, Job, Note, Phase, Remote, Resume};
use crate::{CastDevice, CastState, VideoView};
use std::sync::Mutex;
use vuna_cast::{Device, SessionSlot};

/// How often the list of devices is looked at while it is open.
const POLL: Duration = Duration::from_millis(250);
/// How long the video a send belongs to may be missing before the send is ended (the viewer over
/// a page is between two items for a moment).
const LOST_FOR: Duration = Duration::from_millis(1500);
/// How long quitting waits for the device to be told to stop.
const QUIT_WAIT: Duration = Duration::from_millis(1500);
/// How long a switch to another device waits for the first to let go (one send at a time).
const SWITCH_WAIT: Duration = Duration::from_millis(2500);
/// The page of the gear menu that holds the list of devices.
const DEVICE_PAGE: i32 = 4;

/// The window's part of play on a device.
#[derive(Default)]
pub(super) struct Cast {
    /// Looking for devices: only while the list is open.
    finder: Option<Finder>,
    /// Wakes the window while the list is open, so what is found shows.
    timer: slint::Timer,
    /// The search could not start.
    search_failed: bool,
    /// A device picked before the question was answered.
    asking: Option<Device>,
    send: Option<Send>,
    /// The progress last said in a note, in tens of percent.
    said: Option<u32>,
}

/// A send in this window.
struct Send {
    remote: Arc<Remote>,
    /// The video it plays.
    owner: TabId,
    device: Device,
    /// The tab has been handed over: its player is paused and the device answers for it.
    engaged: bool,
    /// The player was playing when the send began.
    was_playing: bool,
    /// Since when the video is not there.
    missing: Option<Instant>,
}

/// Why a send ends.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    /// The user stopped it, from the bar, the card, the list or the badge.
    User,
    /// The device's own remote or another phone closed it.
    Device,
    /// It did not work.
    Failed(Note),
    /// The video it belongs to went (the tab closed, the viewer closed).
    VideoGone,
}

/// How long the search at the start goes on when nothing is found.
const PROBE_FOR: Duration = Duration::from_secs(5);

impl App {
    pub fn cast_enabled(&self) -> bool {
        self.prefs.borrow().plays_on_devices()
    }

    /// A send is running in this window.
    pub fn cast_active(&self) -> bool {
        self.cast.send.is_some()
    }

    /// The setting, Playback, "Play on a device".
    pub fn set_cast_enabled(&mut self, on: bool) {
        if self.cast_enabled() == on {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.cast_on = Some(on));
        if !on {
            if self.cast.send.is_some() {
                self.end_cast(End::User);
            }
            self.cast_popup_changed(false);
        }
        crate::windows::each_ui(|ui| ui.global::<CastState>().set_enabled(on));
        if on {
            probe_devices_at_start(true);
        }
    }

    /// The key, the menus and the palette: opens the list of devices over the video, or closes
    /// it. The list is a page of the gear menu, so it behaves as that menu does.
    pub fn toggle_cast(&mut self) {
        if !self.cast_enabled() {
            let note = self.ui().global::<crate::Strings>().get_cast_off();
            self.note_requested(note);
            return;
        }
        if self.pip_active() || !crate::keys::ctx_of(self).has_media {
            return;
        }
        let ui = self.ui();
        let v = ui.global::<VideoView>();
        let shown = v.get_settings_open() && v.get_settings_page() == DEVICE_PAGE;
        v.set_settings_page(if shown { 0 } else { DEVICE_PAGE });
        v.set_settings_open(!shown);
    }

    /// The list of devices opened or closed (see `SettingsMenu`). The network is asked for devices
    /// from the moment it opens until it closes, and not otherwise (design 4.1).
    pub fn cast_popup_changed(&mut self, open: bool) {
        if !open {
            self.cast.finder = None;
            self.cast.search_failed = false;
            self.cast.timer.stop();
            self.cast_publish();
            return;
        }
        if self.cast.finder.is_some() || !self.cast_enabled() {
            return;
        }
        match Finder::start() {
            Ok(f) => {
                self.cast.finder = Some(f);
                self.cast.search_failed = false;
                let weak = self.ui.clone();
                self.cast
                    .timer
                    .start(slint::TimerMode::Repeated, POLL, move || {
                        super::notify::tick(&weak)
                    });
            }
            Err(e) => {
                tracing::info!("cast: {e}");
                self.cast.search_failed = true;
            }
        }
        self.cast_publish();
    }

    /// In every sync: the windows opened after the search ended learn what it found too.
    pub(super) fn sync_has_devices(&self) {
        if HAS_DEVICES.load(std::sync::atomic::Ordering::Acquire) {
            self.ui().global::<CastState>().set_has_devices(true);
        }
    }

    /// A row of the list: a device, or `""` for this computer (it ends the send).
    pub fn cast_pick(&mut self, id: &str) {
        if id.is_empty() {
            self.close_device_list();
            if self.cast.send.is_some() {
                self.end_cast(End::User);
            }
            return;
        }
        let Some(device) = self
            .cast
            .finder
            .as_ref()
            .and_then(|f| f.device(id))
            .cloned()
        else {
            return;
        };
        self.close_device_list();
        if self.cast.send.as_ref().is_some_and(|s| s.device.id == id) {
            return;
        }
        if self.cast.send.is_none() && SessionSlot::global().is_busy() {
            let note = self.ui().global::<crate::Strings>().get_cast_busy();
            self.note_error(note);
            return;
        }
        if self.prefs.borrow().cast_consented {
            self.start_cast(device);
        } else {
            self.cast.asking = Some(device);
            self.cast_publish();
        }
    }

    /// The answer to the question before the first send.
    pub fn cast_consent(&mut self, agree: bool) {
        let Some(device) = self.cast.asking.take() else {
            return;
        };
        if agree {
            crate::prefs::update(&self.prefs, |p| p.cast_consented = true);
            self.start_cast(device);
        }
        self.cast_publish();
    }

    /// The stop buttons (the card, the bar, the badge).
    pub fn cast_stop(&mut self) {
        if self.cast.send.is_some() {
            self.end_cast(End::User);
        }
    }

    /// Before quitting: the device is told to stop, for a moment at most.
    pub(super) fn cast_shutdown(&mut self) {
        if let Some(send) = self.cast.send.take() {
            self.save_position(true);
            send.remote.close_and_wait(true, QUIT_WAIT);
        }
    }

    fn close_device_list(&self) {
        let ui = self.ui();
        let v = ui.global::<VideoView>();
        if v.get_settings_page() == DEVICE_PAGE {
            v.set_settings_open(false);
        }
    }

    /// Hands the video in front to `device`.
    fn start_cast(&mut self, device: Device) {
        let Some(tab) = self.front_video() else {
            return;
        };
        let (owner, Some(file)) = (tab.id, tab.path.clone()) else {
            return;
        };
        if !file.is_file() || !tab.state_is_current() {
            let note = self.ui().global::<crate::Strings>().get_cast_failed();
            self.note_error(note);
            return;
        }
        let was_playing = !tab.state.paused && !tab.state.eof;
        let start = if tab.state.eof {
            0.0
        } else {
            tab.state.position
        };
        // A running send goes first: the device is let go of before the next one is made.
        if let Some(old) = self.cast.send.take() {
            self.detach_cast(&old, false);
            old.remote.close_and_wait(true, SWITCH_WAIT);
        }
        self.leave_pip();
        if let Some(tab) = self.video_by_id_mut(owner) {
            tab.apply_local(PlayerCommand::Pause);
        }
        let wake = {
            let ui = self.ui.clone();
            Arc::new(move || super::notify::tick(&ui))
        };
        let remote = Arc::new(Remote::start(Job {
            device: device.clone(),
            file,
            start,
            rate: self
                .video_by_id(owner)
                .map_or(1.0, |t| t.state.speed)
                .clamp(0.5, 2.0),
            ffmpeg: ffmpeg_setting(),
            wake,
        }));
        self.cast.said = None;
        self.cast.send = Some(Send {
            remote,
            owner,
            device,
            engaged: false,
            was_playing,
            missing: None,
        });
        self.cast_publish();
        self.poke();
    }

    /// In every sync: the list of devices, and the send.
    pub(super) fn cast_sync(&mut self) {
        // The list is on screen exactly while the search runs, whatever closed or opened it.
        let ui = self.ui();
        let v = ui.global::<VideoView>();
        let listed = v.get_settings_open() && v.get_settings_page() == DEVICE_PAGE;
        if listed != self.cast.finder.is_some() && (listed || !self.cast.search_failed) {
            self.cast_popup_changed(listed);
        }
        if let Some(f) = self.cast.finder.as_mut() {
            f.poll();
        }
        self.cast_step();
        self.cast_publish();
    }

    /// Looks at the connection and the video it belongs to, and acts on what changed.
    fn cast_step(&mut self) {
        let Some(send) = self.cast.send.as_mut() else {
            return;
        };
        let (owner, remote) = (send.owner, send.remote.clone());
        let snap = remote.snapshot();
        // The video the send belongs to is still there (a tab, or the viewer over a page).
        let here = self.video_by_id(owner).is_some_and(|t| t.loaded)
            && (self.overlay_owner(owner).is_none_or(|live| live));
        let Some(send) = self.cast.send.as_mut() else {
            return;
        };
        if here {
            send.missing = None;
        } else if send.missing.get_or_insert_with(Instant::now).elapsed() >= LOST_FOR {
            self.end_cast(End::VideoGone);
            return;
        }
        match snap.phase {
            Phase::Failed(note) => self.end_cast(End::Failed(note)),
            Phase::Stopped => self.end_cast(End::Device),
            Phase::Closed => {
                self.cast.send = None;
            }
            Phase::Preparing(p) => self.say_progress(p),
            Phase::Live => {
                if !self.cast.send.as_ref().is_some_and(|s| s.engaged) {
                    self.engage_cast();
                }
                self.follow_video(&remote, snap.file.as_deref());
            }
        }
    }

    /// Whether the player `owner` is the viewer's, and if so whether it plays a video now.
    fn overlay_owner(&self, owner: TabId) -> Option<bool> {
        self.overlay_video
            .as_ref()
            .filter(|ov| ov.tab.id == owner)
            .map(|_| self.overlay_video_live())
    }

    /// The device has the video: the tab hands itself over.
    fn engage_cast(&mut self) {
        let Some(send) = self.cast.send.as_mut() else {
            return;
        };
        send.engaged = true;
        let (owner, remote, name) = (send.owner, send.remote.clone(), send.device.name.clone());
        if let Some(tab) = self.video_by_id_mut(owner) {
            tab.cast.set(Some(remote));
            tab.apply_local(PlayerCommand::Pause);
        }
        let note = self
            .ui()
            .global::<crate::Strings>()
            .invoke_cast_playing(name.into());
        self.note_requested(note);
        self.poke();
    }

    /// The video in the tab is another file than the one the device has (next, autoplay, a click
    /// in the list): the new one is sent. The player is kept paused all the while.
    fn follow_video(&mut self, remote: &Arc<Remote>, on_device: Option<&Path>) {
        let Some(owner) = self.cast.send.as_ref().map(|s| s.owner) else {
            return;
        };
        let Some(tab) = self.video_by_id_mut(owner) else {
            return;
        };
        if tab.cast.local_is_playing() {
            tab.apply_local(PlayerCommand::Pause);
        }
        let loaded = tab.state_is_current().then(|| tab.state_file()).flatten();
        let busy = tab.opening.is_some() || tab.failure.is_some();
        let (Some(on_device), Some(loaded)) = (on_device, loaded) else {
            return;
        };
        if cast::follows(on_device, Some(&loaded), busy) {
            let start = if tab.state.eof {
                0.0
            } else {
                tab.state.position
            };
            if loaded.is_file() {
                remote.load(&loaded, start);
            }
        }
    }

    /// "Getting ready ..." with how far the copy is, a note for each tenth.
    fn say_progress(&mut self, progress: f64) {
        let Some(send) = self.cast.send.as_ref() else {
            return;
        };
        let name = send.device.name.clone();
        let tenth = (progress * 10.0).floor() as u32;
        let first = self.cast.said.is_none();
        if !first && (progress <= 0.0 || self.cast.said == Some(tenth)) {
            return;
        }
        self.cast.said = Some(tenth);
        let ui = self.ui();
        let strings = ui.global::<crate::Strings>();
        let note = if progress > 0.0 {
            strings.invoke_cast_converting(name.into(), (progress * 100.0).round() as i32)
        } else {
            strings.invoke_cast_getting_ready(name.into())
        };
        self.note_requested(note);
    }

    /// The tab lets go of the device: its commands are its own again.
    fn detach_cast(&mut self, send: &Send, keep_position: bool) {
        if keep_position {
            self.save_position(true);
        }
        if let Some(tab) = self.video_by_id_mut(send.owner) {
            tab.cast.set(None);
        }
    }

    /// Ends the send, and takes the PC's player back to where the device was.
    fn end_cast(&mut self, why: End) {
        let Some(send) = self.cast.send.take() else {
            return;
        };
        let status = send.remote.snapshot().status;
        // Where the device was is saved as the video's place (and its history), before the tab
        // stops showing the device's numbers.
        self.detach_cast(&send, send.engaged);
        match why {
            End::User | End::VideoGone => send.remote.close(true),
            End::Device | End::Failed(_) => send.remote.close(false),
        }
        if why != End::VideoGone {
            let plan = if send.engaged {
                cast::resume_plan(Some(&status), send.was_playing)
            } else {
                cast::resume_plan(None, send.was_playing)
            };
            self.resume_local(send.owner, plan);
        }
        if let End::Failed(note) = why {
            let ui = self.ui();
            let strings = ui.global::<crate::Strings>();
            let text = match note {
                Note::MayNotPlay => strings.get_cast_may_not_play(),
                Note::CannotConvert => strings.get_cast_cannot_convert(),
                Note::NoFfmpeg => strings.get_cast_no_ffmpeg(),
                Note::Busy => strings.get_cast_busy(),
                Note::Unreachable => strings.get_cast_unreachable(),
                Note::Lost => strings.get_cast_lost(),
                Note::Failed => strings.get_cast_failed(),
            };
            self.note_error(text);
        }
        self.cast.said = None;
        self.cast_publish();
        self.poke();
    }

    /// The PC's player goes on where `plan` says.
    fn resume_local(&mut self, owner: TabId, plan: Resume) {
        let Some(tab) = self.video_by_id_mut(owner) else {
            return;
        };
        if let Some(t) = plan.position {
            tab.apply_local(PlayerCommand::Seek(SeekTarget::Absolute(t)));
        }
        tab.apply_local(if plan.play {
            PlayerCommand::Play
        } else {
            PlayerCommand::Pause
        });
    }

    /// Writes what the window shows into `CastState`.
    fn cast_publish(&self) {
        let ui = self.ui();
        let s = ui.global::<CastState>();
        let name = self
            .cast
            .send
            .as_ref()
            .map(|s| s.device.name.as_str())
            .unwrap_or("");
        let id = self
            .cast
            .send
            .as_ref()
            .map(|s| s.device.id.as_str())
            .unwrap_or("");
        // The video of the send is the one on screen: the viewer over a page, or the tab in front.
        let on_screen = self.overlay_video_live() || (!self.showing_home && self.tab().loaded);
        let front = self.front_video().map(|t| t.id);
        let here = on_screen
            && self
                .cast
                .send
                .as_ref()
                .is_some_and(|c| Some(c.owner) == front);
        s.set_active(self.cast.send.is_some());
        s.set_here(here);
        s.set_preparing(self.cast.send.as_ref().is_some_and(|c| {
            !c.engaged || matches!(c.remote.snapshot().phase, Phase::Preparing(_))
        }));
        if s.get_device_name() != name {
            s.set_device_name(name.into());
        }
        if s.get_device_id() != id {
            s.set_device_id(id.into());
        }
        s.set_search_failed(self.cast.search_failed);
        if self
            .cast
            .finder
            .as_ref()
            .is_some_and(|f| !f.devices().is_empty())
        {
            s.set_has_devices(true);
        }
        let (devices, search) = match &self.cast.finder {
            Some(f) => (
                cast::rows(f.devices()),
                match cast::search_state(f.devices().len(), f.elapsed()) {
                    cast::Search::Looking => 0,
                    cast::Search::Found => 1,
                    cast::Search::NotFound => 2,
                },
            ),
            None => (Vec::new(), 0),
        };
        s.set_search(search);
        let rows: Vec<CastDevice> = devices
            .into_iter()
            .map(|r| CastDevice {
                id: r.id.into(),
                name: r.name.into(),
                kind: r.kind.into(),
                icon: r.icon.code(),
            })
            .collect();
        crate::view::set_rows(s.get_devices(), rows, |m| s.set_devices(m));
        let asking = self.cast.asking.as_ref().map(|d| d.name.as_str());
        s.set_consent_name(asking.unwrap_or("").into());
        s.set_consent_open(asking.is_some());
    }

    /// The question before the first send is open: Esc answers no.
    pub fn cast_consent_open(&self) -> bool {
        self.cast.asking.is_some()
    }
}

/// The ffmpeg the settings of the video editor name, if any (the editor and this use one).
fn ffmpeg_setting() -> Option<PathBuf> {
    let text = std::fs::read_to_string(crate::prefs::config_dir()?.join("video-edit.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let path = value.get("ffmpeg")?.as_str()?.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// A device was found by a search (the one at the start, or the list): the play on a device
/// button has something to offer in every window, those opened later too.
static HAS_DEVICES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// A search for devices is running now.
static PROBING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// When the last search for devices began.
static PROBED_AT: Mutex<Option<Instant>> = Mutex::new(None);
/// Without a device found, a search is made again when a video opens, but not more often than this
/// (a TV that is switched on later gets its button).
const PROBE_AGAIN: Duration = Duration::from_secs(300);

/// Looks for devices for a few seconds, once, and tells every window whether the play on a
/// device button has anything to offer. It does not stay to watch for devices coming and going:
/// the list asks again when it is opened. The search listens on the network, for which Windows
/// and macOS ask the user, so it must not run unless play on a device is on.
pub fn probe_devices_at_start(enabled: bool) {
    use std::sync::atomic::Ordering;
    if !enabled || PROBING.swap(true, Ordering::AcqRel) {
        return;
    }
    *PROBED_AT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
    std::thread::spawn(|| {
        if let Ok(mut finder) = Finder::start() {
            let began = Instant::now();
            while began.elapsed() < PROBE_FOR {
                finder.poll();
                if !finder.devices().is_empty() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            if !finder.devices().is_empty() {
                HAS_DEVICES.store(true, Ordering::Release);
                let _ = slint::invoke_from_event_loop(|| {
                    crate::windows::each_ui(|ui| ui.global::<CastState>().set_has_devices(true));
                });
            }
        }
        PROBING.store(false, Ordering::Release);
    });
}

/// When a video opens: looks again, if no device was found and the last search is old.
pub fn probe_again_if_due(enabled: bool) {
    use std::sync::atomic::Ordering;
    if HAS_DEVICES.load(Ordering::Acquire) {
        return;
    }
    let old = PROBED_AT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_none_or(|t| t.elapsed() >= PROBE_AGAIN);
    if old {
        probe_devices_at_start(enabled);
    }
}
