//! The menu bar of macOS: the application menu, File, Edit, View, Playback, Window and
//! Help, as every Mac app has them.
//!
//! The menu lives with the app, not with a window: it is made directly on the system's menu with
//! `muda` (the crate Slint uses for its own `MenuBar`), because a Slint `MenuBar` belongs to a
//! window and goes when the last one closes. On macOS closing the last window keeps the app up
//! (`windows::LAST_WINDOW`), and the menu bar is how a window comes back (File > New Window,
//! Window > Main Window, a Dock click).
//!
//! What is here (`model`) is data and rules and works on every system; only `macos.rs`, which
//! turns the model into `muda` items and listens for the Dock, is built on macOS. `run` and the
//! state it reads are built everywhere so that a Linux build still checks them.
//!
//! A press of a key the menu shows (Cmd+W, Cmd+T ...) reaches the menu before the window. So
//! that it still takes the way a key takes, `run` hands it to the window again as that key. A
//! choice with the pointer runs the command directly.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

#[cfg(target_os = "macos")]
mod macos;
pub mod model;
pub mod popup;

use crate::app::App;
use crate::keymap::KeyChord;
use crate::windows::{self, Entry};
use crate::{AppWindow, MenuStrings, keys, refocus};
use model::{Command, EditOp, Id, State};
use slint::ComponentHandle;
use slint::platform::{Key as SlintKey, WindowEvent};

/// Keeps the backend from installing its own menu bar over ours. Before the first window.
pub fn prepare() {
    #[cfg(target_os = "macos")]
    i_slint_backend_winit::set_default_menu_bar_suppressed(true);
}

/// macOS: files opened from Finder ("Open With", a double click) and dropped on the Dock icon
/// come to vuna. After the backend is selected (it makes the app delegate), before the event
/// loop runs (a file that launches vuna is asked for as the loop starts).
pub fn accept_opened_files() {
    #[cfg(target_os = "macos")]
    macos::accept_opened_files();
}

/// Makes the menu bar, once the first window exists (its texts come through that window).
pub fn install() {
    #[cfg(target_os = "macos")]
    macos::install();
}

/// The user chose another language: the texts of the menu follow.
pub fn language_changed() {
    #[cfg(target_os = "macos")]
    macos::language_changed();
}

/// The user changed the keymap: the keys the menu shows follow.
pub fn keymap_changed() {
    #[cfg(target_os = "macos")]
    macos::keys_changed();
}

/// The text for `key`, in the language of the interface.
pub fn text(ui: &AppWindow, key: &str) -> String {
    ui.global::<MenuStrings>().invoke_text(key.into()).into()
}

/// What decides the menu's enabled state and texts now, or `None` when the window is busy (a
/// callback holds its `App`): the menu keeps what it shows until the next look.
pub fn snapshot() -> Option<State> {
    let windows = windows::count();
    let Some(entry) = windows::last_active() else {
        return Some(State {
            windows,
            paused: true,
            ..State::default()
        });
    };
    let app = entry.app.try_borrow().ok()?;
    Some(state_of(&app, &entry.ui, windows))
}

/// The state of the window `ui` with its `App`, for the popup (which has the `App` in hand).
pub fn state_of(app: &App, ui: &AppWindow, windows: usize) -> State {
    let ctx = keys::ctx_of(app);
    let front = app.front_video().filter(|_| ctx.has_media);
    State {
        windows,
        has_path: ctx.has_media || ctx.photo,
        ctx,
        fullscreen: crate::app::chrome_fullscreen(ui),
        paused: front.is_none_or(|t| t.state.paused || t.state.eof),
        looping: front.is_some_and(|t| t.sync.looping),
        maximized: ui.window().is_maximized(),
        tabs_left: app.tabs_left(),
        thumbs: app.thumb_keys_apply(),
    }
}

/// Runs the item `id`, chosen with the pointer, or (`pressed`) by the key of the keymap that it
/// shows. On the UI thread, never inside a window's callback.
pub fn run(id: Id, pressed: Option<KeyChord>) {
    let command = model::command(id);
    // Before any window is taken in hand: closing them needs that nothing else holds one.
    if command == Command::Quit {
        windows::quit();
        return;
    }
    if windows::count() == 0 {
        // Only what brings a window back works; the rest is dimmed in the menu.
        match command {
            Command::NewWindow
            | Command::MainWindow
            | Command::Act(crate::keymap::Action::NewTab) => {
                return windows::reopen();
            }
            Command::OpenSettings
            | Command::OpenShortcuts
            | Command::OpenAbout
            | Command::OpenFolder
            | Command::Act(crate::keymap::Action::OpenFile) => {}
            _ => return,
        }
    } else if snapshot().is_some_and(|st| !model::enabled(id, &st)) {
        return;
    }
    let Some(entry) = windows::last_active_or_new() else {
        return;
    };
    // The key, as the window would have had it: a text field first, then the shortcut sheet's
    // capture, the palette, and the action.
    if let Some(text) = pressed.as_ref().and_then(model::chord_text) {
        return replay_key(&entry.ui, &text);
    }
    run_direct(&entry, command);
}

fn run_direct(entry: &Entry, command: Command) {
    let ui = &entry.ui;
    match command {
        Command::Act(action) => with_app(entry, |app| keys::run_action(app, action)),
        Command::OpenSettings => ui.set_prefs_open(true),
        // With the settings open the keys are listed there (as the key does).
        Command::OpenShortcuts => with_app(entry, |app| {
            if ui.get_prefs_open() {
                app.show_shortcut_settings();
            } else {
                ui.set_shortcuts_open(true);
            }
        }),
        Command::OpenAbout => ui.set_about_open(true),
        Command::OpenFolder => with_app(entry, |app| app.add_folder_dialog()),
        Command::NewWindow => with_app(entry, |app| app.new_window()),
        Command::MainWindow => windows::raise(ui),
        Command::Reveal => with_app(entry, reveal),
        Command::Minimize => ui.window().set_minimized(true),
        Command::ZoomWindow => {
            let maximized = !ui.window().is_maximized();
            ui.window().set_maximized(maximized);
            ui.set_is_maximized(maximized);
            refocus::state_change_requested(entry.id, ui);
        }
        Command::Edit(op) => edit(ui, op),
        Command::TabsLeft(left) => with_app(entry, |app| app.set_tabs_left(left)),
        Command::Thumbs(0) => with_app(entry, |app| app.reset_thumbs()),
        Command::Thumbs(dir) => with_app(entry, |app| app.step_thumbs(dir)),
        // Done at the top of `run`, where no window is held.
        Command::Quit => {}
    }
}

fn with_app(entry: &Entry, f: impl FnOnce(&mut App)) {
    match entry.app.try_borrow_mut() {
        Ok(mut app) => f(&mut app),
        Err(_) => tracing::warn!("menu: window {} is busy", entry.id),
    }
}

fn reveal(app: &mut App) {
    if app.viewer_front() {
        app.photo_reveal();
    } else if let Some(path) = app.current_path() {
        app.reveal(&path);
    }
}

/// A press and release of `text`. Whatever modifiers are held are the window's already: the
/// system sends their changes as events of their own, before the key.
fn replay_key(ui: &AppWindow, text: &str) {
    let window = ui.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.into() });
    window.dispatch_event(WindowEvent::KeyReleased { text: text.into() });
}

/// Text editing through the Edit menu: the key a text field answers to, with Command (which
/// Slint calls Control on macOS) held. A click on the menu holds no key, so the modifiers are
/// pressed here and let go again.
fn edit(ui: &AppWindow, op: EditOp) {
    let (key, shift) = op.key();
    let text = if shift {
        key.to_uppercase().to_string()
    } else {
        key.to_string()
    };
    let window = ui.window();
    let press = |text: slint::SharedString| window.dispatch_event(WindowEvent::KeyPressed { text });
    let release =
        |text: slint::SharedString| window.dispatch_event(WindowEvent::KeyReleased { text });
    press(SlintKey::Control.into());
    if shift {
        press(SlintKey::Shift.into());
    }
    press(text.as_str().into());
    release(text.as_str().into());
    if shift {
        release(SlintKey::Shift.into());
    }
    release(SlintKey::Control.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The context of `@tr` in `menustrings.slint` is the one the catalogue uses: with Japanese
    /// selected, every text the model asks for comes out translated.
    #[test]
    fn the_compiled_catalogue_translates_every_text() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        slint::select_bundled_translation("ja").unwrap();
        for key in model::label_keys() {
            let ja = text(&ui, key);
            assert!(!ja.is_ascii(), "{key} is not translated: {ja}");
        }
        assert_eq!(text(&ui, "file-new-window"), "新しいウィンドウ");
        assert_eq!(text(&ui, "window-main"), "メインウィンドウ");
    }
}
