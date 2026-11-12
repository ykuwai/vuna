//! The operating system's own media controls: the play, pause, next and previous keys of a
//! keyboard or headset, and what the system shows as "now playing" (macOS' Control Center,
//! Windows' media overlay, Linux' MPRIS for desktop shells and `playerctl`).
//!
//! One set of controls serves the whole app. The system calls back on a thread of its own, so a
//! command is only queued there and run on the UI thread, in the window used last (as MCP
//! requests are). What is shown, and what the keys act on, is the music player while its song
//! plays, else the video in front of that window (or the music loaded, with a page in front; see
//! `music::queue::media_target`); it is updated from `App::sync` when the title, play state or
//! length changes.

use crate::AppWindow;
use crate::app::App;
use crate::keymap::Action;
use crate::music::queue::{MediaTarget, media_target};
use crate::sync::MutexExt;
use slint::ComponentHandle;
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};
use std::cell::RefCell;
use std::sync::Mutex;
use std::time::Duration;
use vuna_core::SeekTarget;

/// What the keys asked for, in terms the app understands.
#[derive(Clone, Debug, PartialEq)]
enum Command {
    Toggle,
    Play,
    Pause,
    Next,
    Previous,
    /// Seconds, negative goes back.
    SkipBy(f64),
    SeekTo(f64),
    Raise,
}

/// Seconds a bare "seek" (no length given) moves.
const SEEK_STEP: f64 = 10.0;

static QUEUE: Mutex<Vec<Command>> = Mutex::new(Vec::new());

/// What the system was last told, to send it again only when it changes.
#[derive(Clone, Debug, Default, PartialEq)]
struct Shown {
    title: Option<String>,
    /// A song's artist, album and cover (a `file://` URL), from its tags (D-083).
    artist: Option<String>,
    album: Option<String>,
    cover_url: Option<String>,
    duration_ms: Option<u64>,
    status: u8,
}

struct Controls {
    controls: MediaControls,
    shown: Shown,
    /// The window it was made with: Windows ties the overlay to that window's handle.
    owner: vuna_core::WindowId,
    /// The position last sent and when, to tell a seek from the clock running.
    sent: Option<(f64, std::time::Instant)>,
}

thread_local! {
    /// Set up on the first sync of a window; `None` when the system refused (no session bus,
    /// no window handle) and then not tried again.
    static CONTROLS: RefCell<Option<Controls>> = const { RefCell::new(None) };
    static TRIED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn command_of(event: MediaControlEvent) -> Option<Command> {
    let secs = |d: Duration| d.as_secs_f64();
    let signed = |dir: SeekDirection, by: f64| match dir {
        SeekDirection::Forward => by,
        SeekDirection::Backward => -by,
    };
    Some(match event {
        MediaControlEvent::Toggle => Command::Toggle,
        MediaControlEvent::Play => Command::Play,
        // Stop pauses: the video stays where it is, ready to go on.
        MediaControlEvent::Pause | MediaControlEvent::Stop => Command::Pause,
        MediaControlEvent::Next => Command::Next,
        MediaControlEvent::Previous => Command::Previous,
        MediaControlEvent::Seek(dir) => Command::SkipBy(signed(dir, SEEK_STEP)),
        MediaControlEvent::SeekBy(dir, by) => Command::SkipBy(signed(dir, secs(by))),
        MediaControlEvent::SetPosition(MediaPosition(at)) => Command::SeekTo(secs(at)),
        MediaControlEvent::Raise => Command::Raise,
        // Opening a file by address and quitting are not for a keyboard to ask.
        MediaControlEvent::OpenUri(_)
        | MediaControlEvent::Quit
        | MediaControlEvent::SetVolume(_) => {
            return None;
        }
    })
}

/// The window handle Windows needs for its media overlay.
#[cfg(windows)]
fn hwnd_of(ui: &AppWindow) -> Option<*mut std::ffi::c_void> {
    use slint::winit_030::{WinitWindowAccessor, winit};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    ui.window()
        .with_winit_window(
            |w: &winit::window::Window| match w.window_handle().ok()?.as_raw() {
                RawWindowHandle::Win32(h) => Some(h.hwnd.get() as *mut std::ffi::c_void),
                _ => None,
            },
        )
        .flatten()
}

#[cfg(not(windows))]
fn hwnd_of(_ui: &AppWindow) -> Option<*mut std::ffi::c_void> {
    None
}

fn create(ui: &AppWindow, owner: vuna_core::WindowId) -> Option<Controls> {
    let hwnd = hwnd_of(ui);
    // Windows cannot show the overlay without a window to attach it to.
    if cfg!(windows) && hwnd.is_none() {
        return None;
    }
    let mut controls = MediaControls::new(PlatformConfig {
        dbus_name: "vuna",
        display_name: "vuna",
        hwnd,
    })
    .map_err(|e| tracing::warn!("media keys unavailable: {e:?}"))
    .ok()?;
    let weak = ui.as_weak();
    controls
        .attach(move |event| {
            let Some(command) = command_of(event) else {
                return;
            };
            QUEUE.locked().push(command);
            // Back on the UI thread to run it.
            let weak = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if weak.upgrade().is_some() {
                    drain();
                }
            });
        })
        .map_err(|e| tracing::warn!("media keys not attached: {e:?}"))
        .ok()?;
    Some(Controls {
        controls,
        shown: Shown::default(),
        owner,
        sent: None,
    })
}

/// Runs the commands waiting, in the window used last.
fn drain() {
    let commands: Vec<Command> = std::mem::take(&mut *QUEUE.locked());
    if commands.is_empty() {
        return;
    }
    let Some(entry) = crate::windows::last_active() else {
        return;
    };
    let Ok(mut app) = entry.app.try_borrow_mut() else {
        return;
    };
    for command in commands {
        run(&mut app, command);
    }
}

fn run(app: &mut App, command: Command) {
    if command == Command::Raise {
        let ui = app.ui();
        crate::windows::raise(&ui);
        return;
    }
    if target(app) == MediaTarget::Music {
        let paused = !app.music_playing();
        match command {
            Command::Toggle => app.music_toggle(),
            Command::Play if paused => app.music_toggle(),
            Command::Pause if !paused => app.music_toggle(),
            Command::Play | Command::Pause | Command::Raise => {}
            Command::Next => {
                app.music_next();
            }
            Command::Previous => app.music_previous(),
            Command::SkipBy(secs) => app.music_skip(secs),
            Command::SeekTo(at) => app.music_seek(SeekTarget::Absolute(at.max(0.0))),
        }
        return;
    }
    // Nothing to play: the keys do not start anything by themselves.
    if !app.video().loaded {
        return;
    }
    let paused = app.video_state().paused;
    match command {
        Command::Toggle => crate::keys::run_action(app, Action::PlayPause),
        Command::Play if paused => crate::keys::run_action(app, Action::PlayPause),
        Command::Pause if !paused => crate::keys::run_action(app, Action::PlayPause),
        Command::Play | Command::Pause | Command::Raise => {}
        Command::Next => crate::keys::run_action(app, Action::NextVideo),
        Command::Previous => crate::keys::run_action(app, Action::PrevVideo),
        Command::SkipBy(secs) => app.skip(secs),
        Command::SeekTo(at) => app.seek_to(SeekTarget::Absolute(at.max(0.0))),
    }
}

/// Whether the keys and the system's view are about the music or the video.
fn target(app: &App) -> MediaTarget {
    let video = app.video();
    let video_playing =
        video.loaded && video.state_is_current() && !video.state.paused && !video.state.eof;
    let video_in_front = app.overlay_video_live() || (app.has_media() && !app.photo_mode());
    media_target(
        app.music_loaded(),
        app.music_playing(),
        video_playing,
        video_in_front,
    )
}

/// What the system should show for what plays in `app`.
fn shown_of(app: &App) -> (Shown, f64) {
    let tab = match target(app) {
        MediaTarget::Music => match app.music_tab() {
            Some(tab) => tab,
            None => return (Shown::default(), 0.0),
        },
        MediaTarget::Video => app.video(),
    };
    if !tab.loaded {
        return (Shown::default(), 0.0);
    }
    let state = &tab.state;
    let media = state.media.as_ref();
    let track = tab.audio.as_deref();
    let title = track
        .and_then(|t| t.title.clone())
        .or_else(|| media.map(|m| m.title.clone()).filter(|t| !t.is_empty()))
        .or_else(|| tab.path.as_deref().map(crate::folder::file_name));
    (
        Shown {
            title,
            artist: track.and_then(|t| t.artist.clone()),
            album: track.and_then(|t| t.album.clone()),
            cover_url: track
                .and_then(|t| t.cover.as_deref())
                .map(crate::folder::file_uri),
            duration_ms: media
                .and_then(|m| m.duration)
                .filter(|d| d.is_finite() && *d > 0.0)
                .map(|d| (d * 1000.0) as u64),
            // 0 stopped, 1 paused, 2 playing
            status: if state.eof {
                0
            } else if state.paused {
                1
            } else {
                2
            },
        },
        state.position.max(0.0),
    )
}

/// Keeps the system's view of "now playing" in step with the window used last. Called from
/// every window's sync; only the window used last speaks.
pub fn sync(app: &App) {
    // The window the controls were made with is gone: made again with this one's handle.
    let orphaned = CONTROLS.with(|c| {
        c.borrow()
            .as_ref()
            .is_some_and(|c| !crate::windows::is_open(c.owner))
    });
    if orphaned {
        CONTROLS.set(None);
        TRIED.set(false);
    }
    if !TRIED.get() {
        TRIED.set(true);
        let ui = app.ui();
        CONTROLS.set(create(&ui, app.window));
    }
    if crate::windows::last_active().is_none_or(|e| e.id != app.window) {
        return;
    }
    let (now, position) = shown_of(app);
    CONTROLS.with(|c| {
        let mut c = c.borrow_mut();
        let Some(c) = c.as_mut() else { return };
        // Playing, the clock runs by itself on the other side; a jump from where it should be
        // (a seek) is told.
        let drifted = c.sent.is_some_and(|(at, when)| {
            let expected = at
                + if now.status == 2 {
                    when.elapsed().as_secs_f64()
                } else {
                    0.0
                };
            (position - expected).abs() > 1.5
        });
        if c.shown == now && !drifted {
            return;
        }
        let progress = Some(MediaPosition(Duration::from_secs_f64(
            if position.is_finite() { position } else { 0.0 },
        )));
        if (
            &c.shown.title,
            &c.shown.artist,
            &c.shown.album,
            &c.shown.cover_url,
        ) != (&now.title, &now.artist, &now.album, &now.cover_url)
            || c.shown.duration_ms != now.duration_ms
        {
            let _ = c.controls.set_metadata(MediaMetadata {
                title: now.title.as_deref(),
                artist: now.artist.as_deref(),
                album: now.album.as_deref(),
                cover_url: now.cover_url.as_deref(),
                duration: now.duration_ms.map(Duration::from_millis),
            });
        }
        let playback = match now.status {
            2 => MediaPlayback::Playing { progress },
            1 => MediaPlayback::Paused { progress },
            _ => MediaPlayback::Stopped,
        };
        let _ = c.controls.set_playback(playback);
        c.sent = Some((position, std::time::Instant::now()));
        c.shown = now;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_become_commands() {
        assert_eq!(command_of(MediaControlEvent::Toggle), Some(Command::Toggle));
        assert_eq!(command_of(MediaControlEvent::Stop), Some(Command::Pause));
        assert_eq!(
            command_of(MediaControlEvent::Seek(SeekDirection::Backward)),
            Some(Command::SkipBy(-SEEK_STEP))
        );
        assert_eq!(
            command_of(MediaControlEvent::SeekBy(
                SeekDirection::Forward,
                Duration::from_secs(30)
            )),
            Some(Command::SkipBy(30.0))
        );
        assert_eq!(
            command_of(MediaControlEvent::SetPosition(MediaPosition(
                Duration::from_secs(5)
            ))),
            Some(Command::SeekTo(5.0))
        );
        assert_eq!(command_of(MediaControlEvent::Quit), None);
        assert_eq!(command_of(MediaControlEvent::OpenUri("x".into())), None);
    }
}
