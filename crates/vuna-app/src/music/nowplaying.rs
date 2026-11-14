//! The song of the app-wide music player (D-083), from Rust: what goes into the `NowPlaying`
//! global (nowplaying.slint) that its bar and its now-playing view show, and the one timer that
//! moves the generated picture and the lyrics while the song plays.
//!
//! [`sync`] runs with every sync of the window. It puts a new song's names, cover, lyrics and
//! mood into the view once, follows the line being sung, and starts or stops the timer. The
//! timer runs only while the now-playing view is open, the window is shown and the song plays;
//! it asks the player for nothing that could wait (see `Player::clock` and
//! `Player::audio_level_text`).

use crate::app::App;
use crate::tab::Tab;
use crate::{AppWindow, NowPlaying};
use slint::{ComponentHandle, Model as _, SharedString};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Weak};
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
/// Above this many synced lines (a long talk), each row is kept plain (`many-lines`).
const MANY_LINES: usize = 400;
/// How long a clicked line is shown as the one being sung before the player has reported a
/// position in it (see [`Pin`]).
const PIN_FOR: Duration = Duration::from_millis(1500);
/// How far into a clicked line the seek lands: a start of 12.34 s is 12.339999… as a float, and
/// a player that lands on it (or reports a sample a hair before it) would be in the line before.
const LINE_LEAD_IN: f64 = 0.02;

/// A line the user clicked: shown as the line being sung at once, and kept so until the
/// player reports a position in it or [`PIN_FOR`] has passed. The seek takes a moment, and the
/// positions reported meanwhile are from before it: without this the view went back to the
/// old line (the one just above a line clicked below it stayed lit).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pin {
    pub line: i32,
    pub until: Instant,
}

/// What the view shows now, to tell when it must be filled again.
#[derive(Clone, PartialEq)]
struct Key {
    tab: TabId,
    path: Option<PathBuf>,
    /// The open has read the song (names, cover, lyrics), or not yet.
    read: bool,
    /// The open of the file is still going on (see [`fill`]).
    loading: bool,
    /// The song has lyrics: online ones arriving after the open fill the view again, as the
    /// same song (the picture's clock goes on).
    lyrics: bool,
    /// Bumped by a pick among the candidates (or "None of these"): other lyrics, same song.
    picks: u64,
    /// The chapters listed in place of lyrics (spoken audio without any), as their starts and
    /// names: mpv reads them after the open, and the user may add some.
    chapters: Vec<(f64, String)>,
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
    /// The line clicked last, while the seek to it is under way.
    pin: Rc<Cell<Option<Pin>>>,
}

impl Default for NowPlayingState {
    fn default() -> Self {
        NowPlayingState {
            key: RefCell::new(None),
            times: Rc::default(),
            clock: Rc::new(RefCell::new(Clock::new())),
            timer: slint::Timer::default(),
            running: RefCell::new(None),
            pin: Rc::default(),
        }
    }
}

impl NowPlayingState {
    /// The start of every synced line (or chapter) of the song shown.
    pub fn times(&self) -> Rc<RefCell<Vec<f64>>> {
        self.times.clone()
    }

    /// The song was read again (its tags were edited): the next sync fills the view anew.
    pub fn forget(&self) {
        self.key.replace(None);
    }
}

/// A click on a synced line (or a chapter) plays from it; the skips of spoken audio skip.
pub fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    super::hunt::wire(ui, app);
    // The lyrics' size and whether they show large on the stage: the user's settings, the
    // same in every window.
    let np = ui.global::<NowPlaying>();
    if let Ok(app) = app.try_borrow() {
        let prefs = app.prefs.borrow();
        np.set_lyrics_size(lyrics_size_code(prefs.lyrics_size));
        np.set_lyrics_big(prefs.lyrics_big);
    }
    let a = app.clone();
    np.on_lyrics_prefs_changed(move || {
        let Ok(app) = a.try_borrow() else { return };
        let ui = app.ui();
        let np = ui.global::<NowPlaying>();
        let (size, big) = (np.get_lyrics_size().clamp(0, 2), np.get_lyrics_big());
        crate::prefs::update(&app.prefs, |p| {
            p.lyrics_size = i8::try_from(size - 1).unwrap_or(0);
            p.lyrics_big = big;
        });
        crate::windows::each_ui(|ui| {
            let np = ui.global::<NowPlaying>();
            np.set_lyrics_size(size);
            np.set_lyrics_big(big);
        });
    });
    let a = app.clone();
    ui.global::<NowPlaying>().on_skip(move |secs| {
        let Ok(app) = a.try_borrow() else {
            return;
        };
        app.music_skip(f64::from(secs));
    });
    let a = app.clone();
    ui.global::<NowPlaying>().on_seek_line(move |i| {
        let Ok(app) = a.try_borrow() else { return };
        let (time, next) = {
            let times = app.now_playing.times.borrow();
            let at = usize::try_from(i).ok();
            (
                at.and_then(|i| times.get(i).copied()),
                at.and_then(|i| times.get(i + 1).copied()),
            )
        };
        let duration = app.music_tab().map_or(f64::NAN, Tab::duration);
        if let Some(time) = time {
            // The line is the one being sung from now on, not once the player says so.
            app.now_playing.pin.set(Some(Pin {
                line: i,
                until: Instant::now() + PIN_FOR,
            }));
            let ui = app.ui();
            let np = ui.global::<NowPlaying>();
            if np.get_current() != i {
                np.set_current(i);
            }
            app.music_apply(vuna_core::PlayerCommand::Seek(SeekTarget::Absolute(
                line_seek(time, next, duration),
            )));
        }
    });
}

/// Keeps the view in step with the music player. Called from every sync of the window.
pub fn sync(app: &App) {
    let ui = app.ui();
    let np = ui.global::<NowPlaying>();
    let state = &app.now_playing;
    let tab = app.music_tab();
    let active = tab.is_some();
    if np.get_active() != active {
        np.set_active(active);
    }
    let Some(tab) = tab else {
        stop(state);
        state.pin.set(None);
        state.key.replace(None);
        return;
    };
    let read = tab.audio.is_some();
    let spoken = tab.audio.as_ref().is_some_and(|t| t.spoken);
    let lyrics = tab.audio.as_ref().is_some_and(|t| t.lyrics.is_some());
    let loading = !read && tab.opening.is_some();
    let key = Key {
        tab: tab.id,
        path: tab.path.clone(),
        read,
        loading,
        lyrics,
        picks: app.music.hunt.borrow().picks,
        // Not the chapters of the file before, while the player has not reported this one.
        chapters: if spoken && !lyrics && !loading && tab.state_is_current() {
            chapter_lines(tab, &ui.global::<crate::Strings>().get_chapter())
        } else {
            Vec::new()
        },
    };
    if np.get_spoken() != spoken {
        np.set_spoken(spoken);
    }
    let speed = speed_text(tab.state.speed);
    if np.get_speed() != speed.as_str() {
        np.set_speed(speed.into());
    }
    if state.key.borrow().as_ref() != Some(&key) {
        let new_song = state
            .key
            .borrow()
            .as_ref()
            .is_none_or(|k| k.tab != key.tab || k.path != key.path);
        fill(&ui, state, tab, new_song, key.loading, &key.chapters);
        state.key.replace(Some(key));
    }
    let current = tab.state_is_current();
    let (position, moving) = (tab.state.position, !tab.state.paused && !tab.state.eof);
    if current {
        set_current(&np, &state.times.borrow(), position, &state.pin);
    }
    let playing = current && moving;
    if np.get_playing() != playing {
        np.set_playing(playing);
    }
    let synced = np.get_lyrics_kind() == 1;
    let draws = !np.get_has_cover() && !np.get_loading();
    // Only the song's page and the mini player move: nothing does while neither is on show.
    let shown = ui.window().is_visible()
        && !ui.window().is_minimized()
        && app.music_keys() != crate::app::MusicKeys::Off;
    match tab
        .player()
        .filter(|_| playing && shown && (draws || synced))
    {
        Some(player) => {
            let wanted = Some((tab.id, draws));
            if *state.running.borrow() != wanted || !state.timer.running() {
                start(&ui, state, player, draws);
                state.running.replace(wanted);
            }
        }
        None => stop(state),
    }
}

/// The chapters of `tab` as lines to list: their starts and names ("Chapter N" for a nameless
/// one, `chapter_word` being "Chapter" in the UI's language).
fn chapter_lines(tab: &Tab, chapter_word: &str) -> Vec<(f64, String)> {
    let markers = tab.markers();
    let labels = crate::tab::marker_labels(&markers, chapter_word);
    markers.iter().map(|m| m.time).zip(labels).collect()
}

/// The lyrics' size of the settings (-1, 0, 1) as the view's 0 small, 1 medium, 2 large; an
/// unknown value is medium.
pub fn lyrics_size_code(saved: i8) -> i32 {
    match saved {
        -1 => 0,
        1 => 2,
        _ => 1,
    }
}

/// The speed as the view shows it: "1×", "1.25×".
pub fn speed_text(speed: f64) -> String {
    let speed = if speed.is_finite() && speed > 0.0 {
        speed
    } else {
        1.0
    };
    format!("{}×", (speed * 100.0).round() / 100.0)
}

/// The index of the synced line being sung at `position` into the view (or the line clicked,
/// see [`shown_line`]).
fn set_current(np: &NowPlaying<'_>, times: &[f64], position: f64, pin: &Cell<Option<Pin>>) {
    let (line, kept) = shown_line(times, position, pin.get(), Instant::now());
    pin.set(kept);
    if np.get_current() != line {
        np.set_current(line);
    }
}

/// The line to show as the one being sung at `position`, and the pin still held: the line
/// clicked (`pin`) until the position is in it or the pin ran out at `now`, else the line of
/// the position ([`line_at`]).
pub fn shown_line(
    times: &[f64],
    position: f64,
    pin: Option<Pin>,
    now: Instant,
) -> (i32, Option<Pin>) {
    let line = line_at(times, position);
    let start = |i: i32| usize::try_from(i).ok().and_then(|i| times.get(i).copied());
    match pin {
        // Not there yet. (Lines that start together, as the two languages of bilingual lyrics,
        // are the same place: the position in either one is in the line clicked.)
        Some(p) if line != p.line && start(line) != start(p.line) && now < p.until => {
            (p.line, Some(p))
        }
        _ => (line, None),
    }
}

/// Where a click on a line that starts at `time` plays from: a hair into the line
/// ([`LINE_LEAD_IN`], never as far as the `next` line's start), inside the song (a line timed
/// past its end, or before 0, would be a seek out of it). `duration` is not finite until mpv
/// knows it.
pub fn line_seek(time: f64, next: Option<f64>, duration: f64) -> f64 {
    let start = time.max(0.0);
    let mut at = start + LINE_LEAD_IN;
    if let Some(next) = next.filter(|n| *n > start) {
        at = at.min(start + (next - start) / 2.0);
    }
    if duration.is_finite() && duration > 0.0 {
        at.min(duration)
    } else {
        at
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
/// the picture's clock again (the same song read a moment later keeps it). While `loading` (the
/// open has not read the song yet) the view is neutral: the file's name, a plain artwork, no
/// light and no word about lyrics, and nothing of the song before. Nothing here reads or decodes
/// a file: the open worker did (`track::gather`). `chapters` (spoken audio without lyrics) are
/// listed as synced lines, so they are followed and clicked the same way.
fn fill(
    ui: &AppWindow,
    state: &NowPlayingState,
    tab: &Tab,
    new_song: bool,
    loading: bool,
    chapters: &[(f64, String)],
) {
    let np = ui.global::<NowPlaying>();
    np.set_loading(loading);
    let track = tab.audio.as_deref().filter(|_| !loading);
    let stem = tab
        .path
        .as_deref()
        .map(crate::folder::stem_title)
        .unwrap_or_default();
    let title = track.and_then(|t| t.title.clone()).unwrap_or(stem);
    np.set_file_path(
        tab.path
            .as_deref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
            .into(),
    );
    np.set_title(title.into());
    np.set_artist(text(track.and_then(|t| t.artist.as_deref())));
    np.set_album(text(track.and_then(|t| t.album.as_deref())));

    let cover = track.and_then(|t| t.cover_pixels.as_ref());
    let mood = track.map(|t| t.mood);
    let tint = match (cover, mood) {
        (Some(c), _) => Some(slint::Color::from_rgb_u8(c.tint.0, c.tint.1, c.tint.2)),
        (None, Some(m)) => Some(slint::Color::from_hsva(m.hue, 0.6, 0.85, 1.0)),
        (None, None) => None,
    };
    np.set_tint(tint.unwrap_or(slint::Color::from_argb_u8(0, 0, 0, 0)));
    np.set_has_cover(cover.is_some());
    // The pixels are shared, not copied.
    np.set_cover(
        cover
            .map(|c| slint::Image::from_rgba8(c.pixels.clone()))
            .unwrap_or_default(),
    );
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
        None if !chapters.is_empty() => (
            1,
            chapters.iter().map(|(_, t)| t.as_str().into()).collect(),
            chapters.iter().map(|(t, _)| *t).collect(),
            String::new(),
        ),
        None => (0, Vec::new(), Vec::new(), String::new()),
    };
    np.set_chapters_listed(lyrics.is_none() && !chapters.is_empty());
    np.set_many_lines(lines.len() > MANY_LINES);
    let same_lines = np.get_lines().row_count() == lines.len()
        && np.get_lines().iter().zip(&lines).all(|(a, b)| a == *b);
    if !same_lines {
        np.set_current(-1);
        np.set_lines(slint::ModelRc::new(slint::VecModel::from(lines)));
    }
    np.set_lyrics_kind(kind);
    np.set_plain(plain.into());
    // Other lines: a line clicked in the ones before is no line of these.
    if *state.times.borrow() != times {
        state.pin.set(None);
    }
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
pub fn tint_of(pixels: impl ExactSizeIterator<Item = (u8, u8, u8)>) -> (u8, u8, u8) {
    let (mut sum, mut weight) = ([0f64; 3], 0f64);
    // Every pixel would be wasted work on a large cover: a few thousand are plenty.
    let step = (pixels.len() / 4096).max(1);
    for (r, g, b) in pixels.step_by(step) {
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
///
/// The timer keeps its callback after it stops, so the callback holds the player weakly: a tab
/// that closes or sleeps lets its mpv go on the worker that drops it, not here on the UI thread
/// at the next start (`tab/sleep.rs`). Each tick holds it only while it reads it.
fn start(ui: &AppWindow, state: &NowPlayingState, player: &Arc<vuna_player::Player>, draws: bool) {
    let weak = ui.as_weak();
    let player: Weak<vuna_player::Player> = Arc::downgrade(player);
    let clock = state.clock.clone();
    let times = state.times.clone();
    let pin = state.pin.clone();
    clock.borrow_mut().last = None;
    let every = if draws { FRAME } else { LYRICS_FRAME };
    state
        .timer
        .start(slint::TimerMode::Repeated, every, move || {
            let Some(ui) = weak.upgrade() else { return };
            let Some(player) = player.upgrade() else {
                return;
            };
            let np = ui.global::<NowPlaying>();
            let (position, moving) = player.clock();
            set_current(&np, &times.borrow(), position, &pin);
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_speed_reads_as_a_factor() {
        assert_eq!(speed_text(1.0), "1×");
        assert_eq!(speed_text(1.25), "1.25×");
        assert_eq!(speed_text(0.5), "0.5×");
        assert_eq!(speed_text(1.1000000001), "1.1×");
        assert_eq!(speed_text(f64::NAN), "1×");
    }

    #[test]
    fn a_click_on_a_line_stays_inside_the_song() {
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(near(line_seek(12.5, Some(15.0), 200.0), 12.52));
        // A line timed past the end (a sidecar made for another cut of the song).
        assert_eq!(line_seek(250.0, None, 200.0), 200.0);
        assert!(near(line_seek(-1.0, Some(3.0), 200.0), 0.02));
        // The length not known yet.
        assert!(near(line_seek(250.0, None, f64::NAN), 250.02));
        assert!(near(line_seek(250.0, None, 0.0), 250.02));
        // A line right after another: not as far as the next one.
        assert!(near(line_seek(10.0, Some(10.01), 200.0), 10.005));
    }

    #[test]
    fn a_clicked_line_becomes_the_line_being_sung_and_stays() {
        // Times as LRC gives them: centiseconds, not exact in binary.
        let lyrics = vuna_audio::lrc::parse(
            "[00:10.07]One\n[00:12.34]Two\n[00:14.29]Three\n[00:16.83]Four\n[00:19.11]Five",
        );
        let times: Vec<f64> = lyrics.synced.unwrap().iter().map(|(t, _)| *t).collect();
        let n = times.len();
        for current in 0..n {
            for clicked in 0..n {
                let next = times.get(clicked + 1).copied();
                let at = line_seek(times[clicked], next, 200.0);
                // The player lands on the target, or a sample (1/44100 s) before it.
                for landed in [at, at - 1.0 / 44100.0, (at * 1000.0).round() / 1000.0] {
                    assert_eq!(
                        line_at(&times, landed),
                        clicked as i32,
                        "line {clicked} from {current}, landed at {landed}"
                    );
                }
            }
        }
        // While the seek is under way the player still reports where it was: the clicked
        // line is shown all the same, and once the position is in it the pin goes.
        let now = Instant::now();
        let pin = Some(Pin {
            line: 2,
            until: now + PIN_FOR,
        });
        let old = times[1] + 0.5;
        assert_eq!(shown_line(&times, old, pin, now), (2, pin));
        let landed = line_seek(times[2], Some(times[3]), 200.0);
        assert_eq!(shown_line(&times, landed, pin, now), (2, None));
        // The line before the one being sung, the same.
        let back = Some(Pin {
            line: 0,
            until: now + PIN_FOR,
        });
        assert_eq!(shown_line(&times, times[1] + 0.3, back, now), (0, back));
        // A seek that never came: the position rules again once the pin ran out.
        // Two lines at one time (bilingual lyrics): the position in either is the line clicked.
        let twins = [5.0, 10.0, 10.0, 20.0];
        let first_twin = Some(Pin {
            line: 1,
            until: now + PIN_FOR,
        });
        assert_eq!(shown_line(&twins, 10.02, first_twin, now), (2, None));
        assert_eq!(shown_line(&twins, 7.0, first_twin, now), (1, first_twin));
        let later = now + PIN_FOR + Duration::from_millis(1);
        assert_eq!(shown_line(&times, old, pin, later), (1, None));
        assert_eq!(shown_line(&times, old, None, now), (1, None));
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
        assert_eq!(tint_of(std::iter::empty::<(u8, u8, u8)>()), (128, 128, 128));
    }
}
