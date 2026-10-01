//! Keyboard shortcuts (docs/ja/shortcuts.md). YouTube's keys first, then vuna's own.

use crate::app::App;
use crate::feedback::{Feedback, Input};
use crate::{FilterState, PaletteState};
use slint::platform::Key;
use slint::{ComponentHandle, SharedString};
use std::borrow::Cow;
use vuna_core::command::VOLUME_STEP;
use vuna_core::{PlayerCommand, SeekTarget};

fn is(text: &str, key: Key) -> bool {
    text == SharedString::from(key).as_str()
}

/// A key press: its text and the modifiers held.
struct Press<'a> {
    /// The key's text. A letter's case follows Shift, not CapsLock: with CapsLock on, k still
    /// pauses, and Shift+N/P/C need the Shift key.
    text: &'a str,
    /// `text` in lower case, for the shortcuts that name a letter whatever its case.
    lower: String,
    ctrl: bool,
    shift: bool,
    alt: bool,
    meta: bool,
}

impl Press<'_> {
    /// Ctrl on Windows/Linux, ⌘ on macOS.
    fn cmd(&self) -> bool {
        self.ctrl || self.meta
    }

    fn is(&self, key: Key) -> bool {
        is(self.text, key)
    }

    /// A single digit key, 0 to 9.
    fn digit(&self) -> Option<u8> {
        match self.text.as_bytes() {
            [d @ b'0'..=b'9'] => Some(d - b'0'),
            _ => None,
        }
    }
}

/// `text` with a single letter's case following `shift`.
fn cased(text: &str, shift: bool) -> Cow<'_, str> {
    if text.len() == 1 && text.as_bytes()[0].is_ascii_alphabetic() {
        Cow::Owned(if shift {
            text.to_ascii_uppercase()
        } else {
            text.to_ascii_lowercase()
        })
    } else {
        Cow::Borrowed(text)
    }
}

/// Returns true when the key was handled. Whatever the key does is a keyboard action (D-097):
/// in full screen, the setting decides which bars, cues and notes it may bring up.
pub fn handle(app: &mut App, text: &str, ctrl: bool, shift: bool, alt: bool, meta: bool) -> bool {
    app.input = Input::Keyboard;
    let handled = handle_key(app, text, ctrl, shift, alt, meta);
    app.input = Input::Other;
    handled
}

fn handle_key(app: &mut App, text: &str, ctrl: bool, shift: bool, alt: bool, meta: bool) -> bool {
    if app.allow(Feedback::Bar) {
        app.last_key = std::time::Instant::now();
    }
    let text = cased(text, shift);
    let press = Press {
        lower: text.to_ascii_lowercase(),
        text: &text,
        ctrl,
        shift,
        alt,
        meta,
    };
    if let Some(handled) = global_shortcuts(app, &press) {
        return handled;
    }
    if !app.has_media() {
        return false;
    }
    player_keys(app, &press)
}

/// The shortcuts that work on Home as well as over a video. `Some` is the answer for the key;
/// `None` means none of them took it.
fn global_shortcuts(app: &mut App, p: &Press) -> Option<bool> {
    let ui = app.ui();
    // The command palette has the keyboard while it is open: its field takes the typing itself,
    // and nothing here fires behind it (only Ctrl+K and Esc, which close it).
    let palette_open = ui.global::<PaletteState>().get_open();
    let palette_key = p.cmd() && !p.shift && !p.alt && p.lower == "k";
    if palette_open && !palette_key && !p.is(Key::Escape) {
        return Some(true);
    }

    // Esc closes one thing at a time, the one in front first: on Home as well as over a video.
    if p.is(Key::Escape) {
        return Some(escape(app));
    }

    // The duplicates page (D-069): its keys, and its dialog's, plain keys only.
    if !p.ctrl && !p.alt && !p.meta && app.dupe_key(p.text) {
        return Some(true);
    }

    if p.cmd() && command_shortcuts(app, p, palette_open) {
        return Some(true);
    }
    // Alt+Home (browser convention): the leftmost browse tab, made when the
    // window has none (D-088).
    if p.alt && !p.cmd() && p.is(Key::Home) {
        app.activate_home_tab();
        return Some(true);
    }
    // Alt+Left / Alt+Right (⌘[ and ⌘] on a Mac) on a browse tab: back and forward through the
    // pages it showed. On a video tab Alt+arrows keep their meaning (chapters on a Mac).
    if (p.alt && !p.ctrl && (p.is(Key::LeftArrow) || p.is(Key::RightArrow)))
        || (p.meta && (p.text == "[" || p.text == "]"))
    {
        let forward = p.is(Key::RightArrow) || p.text == "]";
        if app.history_step(forward) {
            return Some(true);
        }
    }
    // Alt+Up on a folder page: the folder above (file manager convention).
    if p.alt && p.is(Key::UpArrow) && app.folder_up() {
        return Some(true);
    }
    // ? (Shift+/ on most layouts): the shortcut list, like YouTube. Works on Home too.
    if p.text == "?" {
        ui.set_shortcuts_open(!ui.get_shortcuts_open());
        return Some(true);
    }
    // / : the search box, like YouTube (also while a video plays). The keys inside the box
    // (↑ ↓ Enter Esc) are handled by the box itself.
    if p.text == "/" && !p.cmd() && !p.alt {
        app.focus_search();
        return Some(true);
    }
    None
}

/// Ctrl (⌘ on macOS) and a key. True when one of them was this key.
fn command_shortcuts(app: &mut App, p: &Press, palette_open: bool) -> bool {
    let ui = app.ui();
    let (shift, alt) = (p.shift, p.alt);
    match p.lower.as_str() {
        // Ctrl+, (⌘,): the settings, as in most desktop apps.
        "," if !shift && !alt => ui.set_prefs_open(!ui.get_prefs_open()),
        // Ctrl+K (⌘K): the command palette.
        "k" if !shift && !alt => {
            if palette_open {
                app.palette_close();
            } else {
                app.palette_open();
            }
        }
        // Ctrl+C (⌘C): copy the frame on screen as an image. Text fields take their own
        // Ctrl+C before it gets here.
        "c" if !shift && !alt => {
            if app.has_media() {
                app.copy_frame();
            }
        }
        // Ctrl+Shift+C: copy the playing file's path.
        "c" if shift => app.copy_current_path(),
        // Ctrl+Shift+L: flip light and dark (Notion). From System it flips what is showing now.
        "l" if shift => app.toggle_theme(),
        // Ctrl+Shift+T: reopen the last closed tab (Chrome).
        "t" if shift => app.reopen_closed_tab(),
        // Ctrl+Shift+A: the tab switcher (Chrome).
        "a" if shift => app.palette_open_tabs(),
        // Ctrl+O: pick a file to open in a new tab (D-012). Ctrl+T is a new browse tab (D-056).
        "o" => app.open_dialog(),
        "t" if !shift => app.new_browse_tab(),
        // Ctrl+N (⌘N): a new window on Home, like a browser (D-062). Ctrl+Shift+N stays unused.
        "n" if !shift && !alt => app.new_window(),
        // Ctrl+Shift+W (⌘⇧W): closes this window, like Chrome. Before Ctrl+W.
        "w" if shift && !alt => app.close_this_window(),
        // Ctrl+B: sidebar (VS Code convention).
        "b" => app.toggle_sidebar(),
        "w" => app.close_front_tab(),
        // Ctrl+F (⌘F): the search box too, the "find" of every other app.
        "f" if !shift => app.focus_search(),
        _ => return tab_shortcuts(app, p),
    }
    true
}

/// Moving between tabs and the size of the display, all with Ctrl (⌘).
fn tab_shortcuts(app: &mut App, p: &Press) -> bool {
    // Ctrl+Tab / Ctrl+Shift+Tab / Ctrl+PageDown / Ctrl+PageUp: over all tabs.
    if p.ctrl && (p.text == "\t" || p.is(Key::Backtab)) {
        app.cycle_tab(if p.shift || p.is(Key::Backtab) { -1 } else { 1 });
        return true;
    }
    if p.ctrl && (p.is(Key::PageDown) || p.is(Key::PageUp)) {
        app.cycle_tab(if p.is(Key::PageUp) { -1 } else { 1 });
        return true;
    }
    // Ctrl+1 to 8 pick a tab of the strip, Ctrl+9 the last (like browsers).
    if let Some(n @ 1..=9) = p.digit() {
        app.activate_nth((n != 9).then_some(usize::from(n) - 1));
        return true;
    }
    // Ctrl+Plus / Ctrl+Minus / Ctrl+0: the size of the whole display, like a browser's zoom.
    // "=" is the unshifted Plus key; Shift may or may not be held for "+" (layouts differ), and
    // Alt is not (AltGr layouts report Ctrl+Alt). Works on Home and in text fields alike.
    if !p.alt {
        match p.text {
            "+" | "=" => app.zoom_step(1),
            "-" | "_" => app.zoom_step(-1),
            "0" if !p.shift => app.zoom_reset(),
            _ => return false,
        }
        return true;
    }
    false
}

/// The keys of the player, over a video.
fn player_keys(app: &mut App, p: &Press) -> bool {
    // Chapter jumps: Ctrl+←/→ on Windows/Linux, ⌥+←/→ on macOS.
    let chapter_mod = if cfg!(target_os = "macos") {
        p.alt
    } else {
        p.ctrl
    };
    if (p.ctrl || p.meta || p.alt)
        && !(chapter_mod && (p.is(Key::LeftArrow) || p.is(Key::RightArrow)))
    {
        return false;
    }

    match p.text {
        "k" | " " => app.toggle_pause_with_bezel(),
        "j" => app.skip(-10.0),
        "l" => app.skip(10.0),
        // vuna: [ / ] jump a minute (YouTube has no minute keys).
        "[" => app.skip(-60.0),
        "]" => app.skip(60.0),
        _ if p.is(Key::LeftArrow) && chapter_mod => app.jump_marker(-1),
        _ if p.is(Key::RightArrow) && chapter_mod => app.jump_marker(1),
        _ if p.is(Key::LeftArrow) => app.skip(-5.0),
        _ if p.is(Key::RightArrow) => app.skip(5.0),
        _ if p.is(Key::UpArrow) => app.change_volume_with_bezel(VOLUME_STEP),
        _ if p.is(Key::DownArrow) => app.change_volume_with_bezel(-VOLUME_STEP),
        _ if p.is(Key::Home) => app.seek_to(SeekTarget::Absolute(0.0)),
        _ if p.is(Key::End) => app.seek_to(SeekTarget::Percent(100.0)),
        "m" => app.toggle_mute_with_bezel(),
        "f" => app.toggle_fullscreen(),
        "c" => app.toggle_subtitles_with_bezel(),
        "b" => app.bookmark_with_bezel(),
        "s" => app.toggle_favorite_current(),
        "N" => {
            app.open_sibling(1);
        }
        "P" => {
            app.open_sibling(-1);
        }
        "C" => app.cycle_subtitle_with_bezel(),
        "+" => app.apply(PlayerCommand::ScaleSubtitle(1.1)),
        "-" => app.apply(PlayerCommand::ScaleSubtitle(1.0 / 1.1)),
        "a" => app.cycle_audio_with_bezel(),
        "," => app.apply(PlayerCommand::FrameStep { forward: false }),
        "." => app.apply(PlayerCommand::FrameStep { forward: true }),
        "<" => app.step_speed_with_bezel(false),
        ">" => app.step_speed_with_bezel(true),
        _ => match p.digit() {
            Some(d) if !p.shift => app.seek_to(SeekTarget::Percent(f64::from(d) * 10.0)),
            _ => return false,
        },
    }
    app.last_input = Input::Keyboard;
    app.poke();
    true
}

/// Esc: closes the frontmost open thing and only that one, so pressing it again works through
/// the layers (a menu, then settings or the shortcut list, the player's settings menu, the side
/// panel, the search results, full screen). Text fields (the search box, a name being typed in
/// a menu) handle their own Esc before this.
fn escape(app: &mut App) -> bool {
    let ui = app.ui();
    let over_video = app.has_media();
    if ui.global::<PaletteState>().get_open() {
        // Frontmost: over the menus, settings and the shortcut list.
        app.palette_close();
    } else if ui.get_menu_open() {
        ui.set_menu_open(false);
    } else if app.dupe_confirm_open() {
        // The duplicates page's confirmation: Esc is Cancel.
        app.dupe_confirm_no();
    } else if ui.get_prefs_open() {
        // Settings are drawn over the shortcut list.
        ui.set_prefs_open(false);
    } else if ui.get_shortcuts_open() {
        ui.set_shortcuts_open(false);
    } else if ui.get_settings_open() && over_video {
        ui.set_settings_open(false);
    } else if ui.get_video_sidebar_open() && over_video {
        ui.set_video_sidebar_open(false);
    } else if ui.get_panel_open() && over_video {
        ui.set_panel_open(false);
    } else if app.on_search_page()
        && (ui.global::<FilterState>().get_open() || ui.global::<FilterState>().get_sort_open())
    {
        // The results page's filter panel or sort menu (D-059): closes before the page does.
        ui.global::<FilterState>().invoke_close_all();
    } else if app.on_search_page() {
        app.search_cancel();
    } else if ui.window().is_fullscreen() {
        app.toggle_fullscreen();
    } else {
        return false;
    }
    true
}
