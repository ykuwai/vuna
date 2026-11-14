//! The music player's state, from Rust (D-083): what goes into the `MusicBar` global
//! (musicbar.slint) for the play page of a song and the mini player, set only when it changed,
//! and its callbacks. The song's names, cover and lyrics are `NowPlaying`'s
//! (`music::nowplaying`).

use crate::app::App;
use crate::{AppWindow, MusicBar, NowPlaying};
use slint::{ComponentHandle, Model as _, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use vuna_core::{Clock, PlayerCommand};

/// The bar's progress moves in steps of this many seconds: a playing song does not set it on
/// every report of the player.
const PROGRESS_STEP: f64 = 0.25;

/// The callbacks of the bar and the view.
pub fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let bar = ui.global::<MusicBar>();
    let with = |f: fn(&mut App)| {
        let a = app.clone();
        move || {
            if let Ok(mut app) = a.try_borrow_mut() {
                f(&mut app);
            }
        }
    };
    bar.on_toggle(with(App::music_toggle));
    bar.on_previous(with(App::music_previous));
    bar.on_next(with(|app| {
        app.music_next();
    }));
    bar.on_cycle_repeat(with(App::music_cycle_repeat));
    bar.on_toggle_shuffle(with(App::music_toggle_shuffle));
    bar.on_toggle_mute(with(|app| app.music_apply(PlayerCommand::ToggleMute)));
    bar.on_trim(with(|app| app.music_trim()));
    bar.set_can_trim(crate::edit_host::video_edit_available());
    let a = app.clone();
    bar.on_seek(move |fraction| {
        if let Ok(app) = a.try_borrow() {
            app.music_seek_fraction(f64::from(fraction));
        }
    });
    let a = app.clone();
    bar.on_set_volume(move |volume| {
        if let Ok(app) = a.try_borrow() {
            app.music_set_volume(f64::from(volume));
        }
    });
    let a = app.clone();
    bar.on_set_speed(move |speed| {
        if let Ok(app) = a.try_borrow() {
            app.music_apply(PlayerCommand::SetSpeed(f64::from(speed)));
        }
    });
    let a = app.clone();
    bar.on_jump(move |row| {
        if let (Ok(mut app), Ok(row)) = (a.try_borrow_mut(), usize::try_from(row)) {
            app.music_jump(row);
        }
    });
    let a = app.clone();
    bar.on_remove(move |row| {
        if let (Ok(mut app), Ok(row)) = (a.try_borrow_mut(), usize::try_from(row)) {
            app.music_remove(row);
        }
    });
    // Asked while the bar is drawn: what it needs is held apart from the app, which may be
    // borrowed then.
    let (times, duration) = {
        let app = app.borrow();
        (app.now_playing.times(), app.music.duration.clone())
    };
    let weak = ui.as_weak();
    bar.on_hover_text(move |fraction| {
        let Some(ui) = weak.upgrade() else {
            return SharedString::new();
        };
        let np = ui.global::<NowPlaying>();
        let lines: Vec<String> = if np.get_lyrics_kind() == 1 {
            np.get_lines().iter().map(|l| l.to_string()).collect()
        } else {
            Vec::new()
        };
        let times = if lines.is_empty() {
            Vec::new()
        } else {
            times.borrow().clone()
        };
        super::player::hover_text(f64::from(fraction), duration.get(), &times, &lines).into()
    });
}

/// Puts the music player's state into the bar. Called from every sync of the window.
pub fn sync(app: &App) {
    let ui = app.ui();
    let bar = ui.global::<MusicBar>();
    let Some(tab) = app.music_tab() else {
        if bar.get_loaded() {
            bar.set_loaded(false);
        }
        return;
    };
    if !bar.get_loaded() {
        bar.set_loaded(true);
    }
    let st = &tab.state;
    let current = tab.state_is_current() && tab.opening.is_none();
    let playing = app.music_playing();
    if bar.get_playing() != playing {
        bar.set_playing(playing);
    }
    let duration = tab.duration();
    let known = duration.is_finite() && duration > 0.0;
    let position = if current { st.position.max(0.0) } else { 0.0 };
    let stepped = (position / PROGRESS_STEP).floor() * PROGRESS_STEP;
    let progress = if known {
        (stepped / duration).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    if bar.get_progress() != progress {
        bar.set_progress(progress);
    }
    set_text(&bar.get_elapsed(), Clock(position).to_string(), |t| {
        bar.set_elapsed(t)
    });
    let total = if known && current {
        Clock(duration).to_string()
    } else {
        String::new()
    };
    // The stage's clock, as a video's: "1:05 / 3:41" and "-2:36 / 3:41", a string per
    // character (a cell of one width per digit). Made again only when the text changes.
    let shown_total = if known && current { duration } else { 0.0 };
    let played = format!("{} / {}", Clock(position), Clock(shown_total));
    if bar.get_time_text().as_str() != played {
        let left = format!(
            "-{} / {}",
            Clock((shown_total - position).max(0.0)),
            Clock(shown_total)
        );
        bar.set_time_chars(chars(&played));
        bar.set_time_chars_left(chars(&left));
        bar.set_time_text(played.into());
    }
    set_text(&bar.get_total(), total, |t| bar.set_total(t));
    let volume = st.volume as f32;
    if current && bar.get_volume() != volume {
        bar.set_volume(volume);
    }
    if current && bar.get_muted() != st.muted {
        bar.set_muted(st.muted);
    }
    let q = &app.music.queue;
    if bar.get_repeat() != q.repeat.code() {
        bar.set_repeat(q.repeat.code());
    }
    if bar.get_shuffle() != q.shuffle() {
        bar.set_shuffle(q.shuffle());
    }
    let (prev, next) = (q.has_previous(), q.has_next());
    if bar.get_has_prev() != prev {
        bar.set_has_prev(prev);
    }
    if bar.get_has_next() != next {
        bar.set_has_next(next);
    }
    // The covers of the songs around the one playing, while its page or the mini player shows.
    if app.music_keys() != crate::app::MusicKeys::Off {
        let mut covers = app.music.row_covers.borrow_mut();
        if covers.take() {
            app.music.changed();
        }
        let near: Vec<std::path::PathBuf> = q
            .rows()
            .skip(q.position().saturating_sub(2))
            .take(40)
            .map(std::path::Path::to_path_buf)
            .collect();
        let weak = ui.as_weak();
        covers.ask(near, app.library.clone(), move || {
            crate::app::notify::tick(&weak)
        });
    }
    // The rows only when the list changed; the one playing whenever it moves.
    if app.music.rows_gen.get() != app.music.queue_gen.get() {
        app.music.rows_gen.set(app.music.queue_gen.get());
        let covers = app.music.row_covers.borrow();
        let rows: Vec<crate::MusicRow> = q
            .rows()
            .map(|p| {
                let mut row = app.music.row_of(p);
                if let Some(cover) = covers.get(p) {
                    row.cover = cover;
                    row.has_cover = true;
                }
                row
            })
            .collect();
        bar.set_rows(ModelRc::new(VecModel::from(rows)));
        bar.set_list_name(q.name.as_str().into());
        // Other songs under the pointer (one was taken out of the list, another list came):
        // the row under it now is the one lit, with its remove button.
        crate::view::replay_pointer(app);
    }
    let row = i32::try_from(q.position()).unwrap_or(0);
    if bar.get_current_row() != row {
        bar.set_current_row(row);
    }
    // A song without a speed of its own to change closes the list of speeds.
    if bar.get_speed_open() && !tab.audio.as_ref().is_some_and(|t| t.spoken) {
        bar.set_speed_open(false);
    }
}

/// One string per character of `text`.
fn chars(text: &str) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        text.chars()
            .map(|c| SharedString::from(c.to_string()))
            .collect::<Vec<_>>(),
    ))
}

fn set_text(now: &SharedString, want: String, set: impl FnOnce(SharedString)) {
    if now.as_str() != want {
        set(want.into());
    }
}

impl App {
    /// The view's scissors: the song playing opens in its editor (a tab of its own), and the
    /// music pauses.
    pub fn music_trim(&mut self) {
        let Some(path) = self.music_tab().and_then(|t| t.path.clone()) else {
            return;
        };
        self.audio_edit_open(&path);
    }
}
