//! The now-playing view of a tab that plays a song or spoken audio (D-083), from Rust: what goes
//! into the `NowPlaying` global (nowplaying.slint), and the one timer that moves the generated
//! picture and the lyrics while the song plays.
//!
//! [`sync`] runs with every sync of the window. It puts a new song's names, cover, lyrics and
//! mood into the view once, follows the line being sung, and starts or stops the timer. The
//! timer runs only while the view is up, the window is shown and the song plays; it asks the
//! player for nothing that could wait (see `Player::clock` and `Player::audio_level_text`).

use crate::app::App;
use crate::tab::Tab;
use crate::{AppWindow, NowPlaying};
use slint::{ComponentHandle, Model as _, SharedString};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use vuna_audio::mood::LevelSmoother;
use vuna_core::{SeekTarget, TabId};

/// The picture moves at about 30 frames a second; the lyrics alone need less.
const FRAME: Duration = Duration::from_millis(33);
const LYRICS_FRAME: Duration = Duration::from_millis(100);
/// The level is read about 20 times a second.
const LEVEL_EVERY: Duration = Duration::from_millis(50);
/// No reading for this long: the picture breathes by itself (`level` -1).
const LEVEL_GONE: Duration = Duration::from_secs(1);

/// What the view shows now, to tell when it must be filled again.
#[derive(Clone, PartialEq)]
struct Key {
    tab: TabId,
    path: Option<PathBuf>,
    /// The open has read the song (names, cover, lyrics), or not yet.
    read: bool,
}

/// The clock of the generated picture: seconds of music played (it stops while paused, and a
/// seek does not make it jump) and the smoothed loudness.
struct Clock {
    time: f32,
    last: Option<Instant>,
    smoother: LevelSmoother,
    level_read: Option<Instant>,
    level_seen: Option<Instant>,
}

impl Clock {
    fn new() -> Clock {
        Clock {
            time: 0.0,
            last: None,
            smoother: LevelSmoother::default(),
            level_read: None,
            level_seen: None,
        }
    }
}

/// The view's state in one window.
pub struct NowPlayingState {
    key: RefCell<Option<Key>>,
    /// The start of every synced line, for the current line and a click on one.
    times: Rc<RefCell<Vec<f64>>>,
    clock: Rc<RefCell<Clock>>,
    timer: slint::Timer,
    /// What the running timer was started for: the tab, and whether it draws the picture.
    running: RefCell<Option<(TabId, bool)>>,
}

impl Default for NowPlayingState {
    fn default() -> Self {
        NowPlayingState {
            key: RefCell::new(None),
            times: Rc::default(),
            clock: Rc::new(RefCell::new(Clock::new())),
            timer: slint::Timer::default(),
            running: RefCell::new(None),
        }
    }
}

/// A click on a synced line plays from it.
pub fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let a = app.clone();
    ui.global::<NowPlaying>().on_seek_line(move |i| {
        let Ok(app) = a.try_borrow() else { return };
        let time = usize::try_from(i)
            .ok()
            .and_then(|i| app.now_playing.times.borrow().get(i).copied());
        if let Some(time) = time {
            app.seek_to(SeekTarget::Absolute(time.max(0.0)));
        }
    });
}

/// Keeps the view in step with the tab in front. Called from every sync of the window.
pub fn sync(app: &App) {
    let ui = app.ui();
    let np = ui.global::<NowPlaying>();
    let state = &app.now_playing;
    let tab = app.tab();
    let active = app.has_media() && !app.photo_mode() && tab.is_audio();
    if np.get_active() != active {
        np.set_active(active);
    }
    if !active {
        stop(state);
        state.key.replace(None);
        return;
    }
    let key = Key {
        tab: tab.id,
        path: tab.path.clone(),
        read: tab.audio.is_some(),
    };
    if state.key.borrow().as_ref() != Some(&key) {
        let new_song = state
            .key
            .borrow()
            .as_ref()
            .is_none_or(|k| k.tab != key.tab || k.path != key.path);
        fill(&ui, state, tab, new_song);
        state.key.replace(Some(key));
    }
    let current = tab.state_is_current();
    let (position, moving) = (tab.state.position, !tab.state.paused && !tab.state.eof);
    if current {
        set_current(&np, &state.times.borrow(), position);
    }
    let playing = current && moving;
    if np.get_playing() != playing {
        np.set_playing(playing);
    }
    let synced = np.get_lyrics_kind() == 1;
    let draws = !np.get_has_cover();
    let shown = ui.window().is_visible() && !ui.window().is_minimized();
    match tab
        .player()
        .filter(|_| playing && shown && (draws || synced))
    {
        Some(player) => {
            let wanted = Some((tab.id, draws));
            if *state.running.borrow() != wanted || !state.timer.running() {
                start(&ui, state, player.clone(), draws);
                state.running.replace(wanted);
            }
        }
        None => stop(state),
    }
}

/// The index of the synced line being sung at `position` into the view.
fn set_current(np: &NowPlaying<'_>, times: &[f64], position: f64) {
    let line = line_at(times, position);
    if np.get_current() != line {
        np.set_current(line);
    }
}

/// The line being sung at `position`: the last one that starts at or before it, -1 before the
/// first (as `vuna_audio::lrc::line_at`, for the starts alone).
pub fn line_at(times: &[f64], position: f64) -> i32 {
    times
        .partition_point(|t| *t <= position)
        .checked_sub(1)
        .and_then(|i| i32::try_from(i).ok())
        .unwrap_or(-1)
}

/// Puts the song of `tab` into the view: names, cover, lyrics and mood. `new_song` also starts
/// the picture's clock again (the same song read a moment later keeps it).
fn fill(ui: &AppWindow, state: &NowPlayingState, tab: &Tab, new_song: bool) {
    let np = ui.global::<NowPlaying>();
    let track = tab.audio.as_deref();
    let stem = tab
        .path
        .as_deref()
        .and_then(|p| p.file_stem())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let title = track.and_then(|t| t.title.clone()).unwrap_or(stem);
    np.set_title(title.into());
    np.set_artist(text(track.and_then(|t| t.artist.as_deref())));
    np.set_album(text(track.and_then(|t| t.album.as_deref())));

    let cover = track
        .and_then(|t| t.cover.as_deref())
        .and_then(|p| slint::Image::load_from_path(p).ok());
    let mood = track.map(|t| t.mood);
    let tint = match (&cover, mood) {
        (Some(image), _) => image.to_rgba8().map(|buf| {
            let (r, g, b) = tint_of(buf.as_slice().iter().map(|p| (p.r, p.g, p.b)));
            slint::Color::from_rgb_u8(r, g, b)
        }),
        (None, Some(m)) => Some(slint::Color::from_hsva(m.hue, 0.6, 0.85, 1.0)),
        (None, None) => None,
    };
    np.set_tint(tint.unwrap_or(slint::Color::from_argb_u8(0, 0, 0, 0)));
    np.set_has_cover(cover.is_some());
    np.set_cover(cover.unwrap_or_default());
    if let Some(m) = mood {
        np.set_hue(m.hue);
        np.set_hue2(m.hue2);
        np.set_energy(m.energy);
        np.set_seed(m.seed);
        np.set_style(i32::from(m.style));
    }

    let lyrics = track.and_then(|t| t.lyrics.as_ref()).map(|l| &l.lyrics);
    let (kind, lines, times, plain): (i32, Vec<SharedString>, Vec<f64>, String) = match lyrics {
        Some(l) => match (&l.synced, &l.plain) {
            (Some(synced), _) => (
                1,
                synced.iter().map(|(_, t)| t.as_str().into()).collect(),
                synced.iter().map(|(t, _)| *t).collect(),
                String::new(),
            ),
            (None, Some(plain)) => (2, Vec::new(), Vec::new(), plain.clone()),
            (None, None) => (0, Vec::new(), Vec::new(), String::new()),
        },
        None => (0, Vec::new(), Vec::new(), String::new()),
    };
    let same_lines = np.get_lines().row_count() == lines.len()
        && np.get_lines().iter().zip(&lines).all(|(a, b)| a == *b);
    if !same_lines {
        np.set_current(-1);
        np.set_lines(slint::ModelRc::new(slint::VecModel::from(lines)));
    }
    np.set_lyrics_kind(kind);
    np.set_plain(plain.into());
    state.times.replace(times);

    if new_song {
        let mut clock = state.clock.borrow_mut();
        *clock = Clock::new();
        np.set_time(0.0);
        np.set_level(-1.0);
    }
}

fn text(s: Option<&str>) -> SharedString {
    s.unwrap_or_default().into()
}

/// A light for behind the cover: the mean colour of its pixels, the colourful ones counting
/// more (a cover of grey with a red title gives a red glow), pushed to a usable brightness.
pub fn tint_of(pixels: impl Iterator<Item = (u8, u8, u8)>) -> (u8, u8, u8) {
    let (mut sum, mut weight) = ([0f64; 3], 0f64);
    // Every pixel would be wasted work on a large cover: a few thousand are plenty.
    let pixels: Vec<(u8, u8, u8)> = pixels.collect();
    let step = (pixels.len() / 4096).max(1);
    for &(r, g, b) in pixels.iter().step_by(step) {
        let (max, min) = (r.max(g).max(b), r.min(g).min(b));
        let chroma = f64::from(max - min) / 255.0;
        let w = 0.05 + chroma * chroma * 4.0;
        sum[0] += f64::from(r) * w;
        sum[1] += f64::from(g) * w;
        sum[2] += f64::from(b) * w;
        weight += w;
    }
    if weight <= 0.0 {
        return (128, 128, 128);
    }
    let mean = sum.map(|c| c / weight);
    // Too dark a glow is no glow; too bright a one washes out the page. A black cover has no
    // colour to give: a neutral light.
    let top = mean.iter().copied().fold(0.0, f64::max);
    if top < 10.0 {
        return (128, 128, 128);
    }
    let scale = (200.0 / top).clamp(0.6, 3.0);
    let c = |v: f64| (v * scale).round().clamp(0.0, 255.0) as u8;
    (c(mean[0]), c(mean[1]), c(mean[2]))
}

fn stop(state: &NowPlayingState) {
    if state.timer.running() {
        state.timer.stop();
    }
    state.running.replace(None);
    if let Ok(mut clock) = state.clock.try_borrow_mut() {
        clock.last = None;
    }
}

/// Starts the timer for the song of `player`: the picture (when `draws`) and the line being
/// sung, from the player's clock and its level readings.
fn start(ui: &AppWindow, state: &NowPlayingState, player: Arc<vuna_player::Player>, draws: bool) {
    let weak = ui.as_weak();
    let clock = state.clock.clone();
    let times = state.times.clone();
    clock.borrow_mut().last = None;
    let every = if draws { FRAME } else { LYRICS_FRAME };
    state
        .timer
        .start(slint::TimerMode::Repeated, every, move || {
            let Some(ui) = weak.upgrade() else { return };
            let np = ui.global::<NowPlaying>();
            let (position, moving) = player.clock();
            set_current(&np, &times.borrow(), position);
            if !draws {
                return;
            }
            let Ok(mut c) = clock.try_borrow_mut() else {
                return;
            };
            let now = Instant::now();
            let dt = c.last.map_or(0.0, |l| (now - l).as_secs_f32()).min(0.25);
            c.last = Some(now);
            if moving {
                c.time += dt;
            }
            if c.level_read.is_none_or(|t| now - t >= LEVEL_EVERY) {
                let since = c.level_read.map_or(0.0, |t| (now - t).as_secs_f32());
                c.level_read = Some(now);
                let reading = player
                    .audio_level_text()
                    .and_then(|t| vuna_audio::level::parse_rms_dbfs(&t));
                if let Some(db) = reading {
                    c.smoother.push(db, since);
                    c.level_seen = Some(now);
                }
            }
            let level = if c.level_seen.is_some_and(|t| now - t < LEVEL_GONE) {
                c.smoother.value()
            } else {
                -1.0
            };
            np.set_time(c.time);
            np.set_level(level);
        });
}

/// A `file://` URL for `path`, as the system's media controls want the cover: every byte that
/// is not plain ASCII or a separator written as `%XX` (names in Japanese, spaces).
pub fn file_url(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    // A Windows path (C:/x) gets the third slash of file:///C:/x.
    if !text.starts_with('/') {
        out.push('/');
    }
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~:".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn the_line_being_sung_is_the_last_one_started() {
        let times = [5.0, 10.0, 10.0, 20.0];
        assert_eq!(line_at(&times, 0.0), -1);
        assert_eq!(line_at(&times, 4.99), -1);
        assert_eq!(line_at(&times, 5.0), 0);
        assert_eq!(line_at(&times, 9.0), 0);
        // Two lines at one time: the later one.
        assert_eq!(line_at(&times, 10.0), 2);
        assert_eq!(line_at(&times, 300.0), 3);
        assert_eq!(line_at(&[], 3.0), -1);
    }

    #[test]
    fn the_glow_of_a_cover_follows_its_colours() {
        // Grey with a little red: red wins.
        let mut px = vec![(120u8, 120u8, 120u8); 900];
        px.extend(vec![(220u8, 30u8, 30u8); 100]);
        let (r, g, b) = tint_of(px.into_iter());
        assert!(r > g + 40 && r > b + 40, "{r} {g} {b}");
        // A black cover still gives a visible light; a white one is not blinding.
        let (r, _, _) = tint_of(std::iter::repeat_n((0, 0, 0), 10));
        assert_eq!(r, 128);
        let dark = tint_of(std::iter::repeat_n((20, 20, 60), 10));
        assert!(dark.2 >= 100, "{dark:?}");
        let white = tint_of(std::iter::repeat_n((255, 255, 255), 10));
        assert!(white.0 <= 200, "{white:?}");
        assert_eq!(tint_of(std::iter::empty()), (128, 128, 128));
    }

    #[test]
    fn a_cover_path_becomes_a_file_url() {
        assert_eq!(
            file_url(Path::new("/Music/a b/カバー.jpg")),
            "file:///Music/a%20b/%E3%82%AB%E3%83%90%E3%83%BC.jpg"
        );
        assert_eq!(file_url(Path::new("/c/x#1.png")), "file:///c/x%231.png");
    }
}
