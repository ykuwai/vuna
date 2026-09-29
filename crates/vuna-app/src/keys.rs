//! Keyboard shortcuts (docs/ja/shortcuts.md). YouTube's keys first, then vuna's own.

use crate::app::App;
use crate::{FilterState, Icons, PaletteState, Strings};
use slint::platform::Key;
use slint::{ComponentHandle, SharedString};
use vuna_core::command::VOLUME_STEP;
use vuna_core::{PlayerCommand, SeekTarget, TrackKind};

/// j / l presses closer together than this count up in the center bezel.
const STREAK_WINDOW: std::time::Duration = std::time::Duration::from_millis(1000);

fn is(text: &str, key: Key) -> bool {
    text == SharedString::from(key).as_str()
}

/// Returns true when the key was handled.
pub fn handle(app: &mut App, text: &str, ctrl: bool, shift: bool, alt: bool, meta: bool) -> bool {
    app.last_key = std::time::Instant::now();
    // A letter's case follows Shift, not CapsLock: with CapsLock on, k still pauses, and
    // Shift+N/P/C need the Shift key.
    let cased;
    let text = if text.len() == 1 && text.as_bytes()[0].is_ascii_alphabetic() {
        cased = if shift {
            text.to_ascii_uppercase()
        } else {
            text.to_ascii_lowercase()
        };
        cased.as_str()
    } else {
        text
    };
    let ui = app.ui();
    let icons = ui.global::<Icons>();
    let strings = ui.global::<Strings>();
    // Ctrl on Windows/Linux, ⌘ on macOS.
    let cmd = ctrl || meta;
    // Chapter jumps: Ctrl+←/→ on Windows/Linux, ⌥+←/→ on macOS.
    let chapter_mod = if cfg!(target_os = "macos") { alt } else { ctrl };

    // The command palette has the keyboard while it is open: its field takes the typing itself,
    // and nothing here fires behind it (only Ctrl+K and Esc, which close it).
    let palette_open = ui.global::<PaletteState>().get_open();
    let palette_key = cmd && !shift && !alt && text.eq_ignore_ascii_case("k");
    if palette_open && !palette_key && !is(text, Key::Escape) {
        return true;
    }

    // Esc closes one thing at a time, the one in front first: on Home as well as over a video.
    if is(text, Key::Escape) {
        return escape(app);
    }

    // Ctrl+, (⌘,): the settings, as in most desktop apps.
    if cmd && !shift && !alt && text == "," {
        ui.set_prefs_open(!ui.get_prefs_open());
        return true;
    }

    // Ctrl+K (⌘K): the command palette.
    if palette_key {
        if palette_open {
            app.palette_close();
        } else {
            app.palette_open();
        }
        return true;
    }
    // Ctrl+C (⌘C): copy the frame on screen as an image. Text fields take their own Ctrl+C
    // before it gets here.
    if cmd && !shift && !alt && text.eq_ignore_ascii_case("c") {
        if ui.get_has_media() {
            app.copy_frame();
        }
        return true;
    }
    // Ctrl+Shift+C: copy the playing file's path.
    if cmd && shift && text.eq_ignore_ascii_case("c") {
        if let Some(path) = app.current_path().filter(|_| ui.get_has_media()) {
            app.copy_path(&path);
        }
        return true;
    }
    // Ctrl+Shift+L: flip light and dark (Notion). From System it flips what is showing now.
    if cmd && shift && text.eq_ignore_ascii_case("l") {
        app.toggle_theme();
        return true;
    }
    // Ctrl+Shift+T: reopen the last closed tab (Chrome).
    if cmd && shift && text.eq_ignore_ascii_case("t") {
        app.reopen_closed_tab();
        return true;
    }
    // Ctrl+Shift+A: the tab switcher (Chrome).
    if cmd && shift && text.eq_ignore_ascii_case("a") {
        app.palette_open_tabs();
        return true;
    }
    // Ctrl+O: pick a file to open in a new tab (D-012). Ctrl+T is a new browse tab (D-056).
    if cmd && text.eq_ignore_ascii_case("o") {
        app.open_dialog();
        return true;
    }
    if cmd && !shift && text.eq_ignore_ascii_case("t") {
        app.new_browse_tab();
        return true;
    }
    // Ctrl+N (⌘N): a new window on Home, like a browser (D-062). Ctrl+Shift+N stays unused.
    if cmd && !shift && !alt && text.eq_ignore_ascii_case("n") {
        app.new_window();
        return true;
    }
    // Ctrl+Shift+W (⌘⇧W): closes this window, like Chrome. Before Ctrl+W.
    if cmd && shift && !alt && text.eq_ignore_ascii_case("w") {
        app.close_this_window();
        return true;
    }
    // Ctrl+Tab / Ctrl+Shift+Tab / Ctrl+PageDown / Ctrl+PageUp: over all tabs.
    if ctrl && (text == "\t" || is(text, Key::Backtab)) {
        app.cycle_tab(if shift || is(text, Key::Backtab) {
            -1
        } else {
            1
        });
        return true;
    }
    if ctrl && (is(text, Key::PageDown) || is(text, Key::PageUp)) {
        app.cycle_tab(if is(text, Key::PageUp) { -1 } else { 1 });
        return true;
    }
    // Ctrl+1 to 8 pick a tab of the strip, Ctrl+9 the last (like browsers).
    if cmd && text.len() == 1 && text.as_bytes()[0].is_ascii_digit() && text != "0" {
        let n = (text.as_bytes()[0] - b'1') as usize;
        app.activate_nth((n != 8).then_some(n));
        return true;
    }
    // Ctrl+Plus / Ctrl+Minus / Ctrl+0: the size of the whole display, like a browser's zoom.
    // "=" is the unshifted Plus key; Shift may or may not be held for "+" (layouts differ), and
    // Alt is not (AltGr layouts report Ctrl+Alt). Works on Home and in text fields alike.
    if cmd && !alt {
        match text {
            "+" | "=" => {
                app.zoom_step(1);
                return true;
            }
            "-" | "_" => {
                app.zoom_step(-1);
                return true;
            }
            "0" if !shift => {
                app.zoom_reset();
                return true;
            }
            _ => {}
        }
    }
    // Alt+Home (browser convention): the leftmost tab, the permanent Home.
    if alt && !cmd && is(text, Key::Home) {
        app.activate_home_tab();
        return true;
    }
    // Alt+Left / Alt+Right (⌘[ and ⌘] on a Mac) on a browse tab: back and forward through the
    // pages it showed. On a video tab Alt+arrows keep their meaning (chapters on a Mac).
    if (alt && !ctrl && (is(text, Key::LeftArrow) || is(text, Key::RightArrow)))
        || (meta && (text == "[" || text == "]"))
    {
        let forward = is(text, Key::RightArrow) || text == "]";
        if app.history_step(forward) {
            return true;
        }
    }
    // Alt+Up on a folder page: the folder above (file manager convention).
    if alt && is(text, Key::UpArrow) && app.folder_up() {
        return true;
    }
    // Ctrl+B: sidebar (VS Code convention).
    // Over a video the sidebar takes no room: it slides over the picture and goes again (D-061).
    if cmd && text.eq_ignore_ascii_case("b") {
        if ui.get_has_media() {
            ui.set_video_sidebar_open(!ui.get_video_sidebar_open());
        } else {
            ui.set_sidebar_collapsed(!ui.get_sidebar_collapsed());
        }
        return true;
    }
    if cmd && text.eq_ignore_ascii_case("w") {
        app.close_tab();
        return true;
    }
    // ? (Shift+/ on most layouts): the shortcut list, like YouTube. Works on Home too.
    if text == "?" {
        ui.set_shortcuts_open(!ui.get_shortcuts_open());
        return true;
    }
    // / : the search box, like YouTube (also while a video plays). The keys inside the box
    // (↑ ↓ Enter Esc) are handled by the box itself.
    // Ctrl+F (⌘F) too, the "find" of every other app.
    if (text == "/" && !cmd && !alt) || (cmd && !shift && text.eq_ignore_ascii_case("f")) {
        app.focus_search();
        return true;
    }
    if !ui.get_has_media() {
        return false;
    }
    if (ctrl || meta || alt)
        && !(chapter_mod && (is(text, Key::LeftArrow) || is(text, Key::RightArrow)))
    {
        return false;
    }

    let seek = |app: &App, target: SeekTarget| app.apply(PlayerCommand::Seek(target));

    match text {
        "k" | " " => {
            let was_paused = app.state().paused || app.state().eof;
            app.apply(PlayerCommand::TogglePause);
            app.flash(
                if was_paused {
                    icons.get_play()
                } else {
                    icons.get_pause()
                },
                "",
            );
        }
        "j" | "l" => {
            let step = if text == "j" { -10.0 } else { 10.0 };
            seek(app, SeekTarget::Relative(step));
            // Presses in quick succession in the same direction add up, as on YouTube.
            let (total, at) = app.jump_streak;
            let total = if at.elapsed() < STREAK_WINDOW && total * step > 0.0 {
                total + step
            } else {
                step
            };
            app.jump_streak = (total, std::time::Instant::now());
            let icon = if step < 0.0 {
                icons.get_replay()
            } else {
                icons.get_forward()
            };
            app.flash(icon, strings.invoke_seconds(total.abs() as i32));
        }
        // vuna: [ / ] jump a minute (YouTube has no minute keys).
        "[" => {
            seek(app, SeekTarget::Relative(-60.0));
            app.flash(icons.get_replay(), "-1:00");
        }
        "]" => {
            seek(app, SeekTarget::Relative(60.0));
            app.flash(icons.get_forward(), "+1:00");
        }
        t if is(t, Key::LeftArrow) && chapter_mod => app.jump_marker(-1),
        t if is(t, Key::RightArrow) && chapter_mod => app.jump_marker(1),
        t if is(t, Key::LeftArrow) => seek(app, SeekTarget::Relative(-5.0)),
        t if is(t, Key::RightArrow) => seek(app, SeekTarget::Relative(5.0)),
        t if is(t, Key::UpArrow) || is(t, Key::DownArrow) => {
            let delta = if is(t, Key::UpArrow) {
                VOLUME_STEP
            } else {
                -VOLUME_STEP
            };
            let v = (app.state().volume + delta).clamp(0.0, 100.0);
            app.apply(PlayerCommand::AdjustVolume(delta));
            let icon = if v <= 0.0 {
                icons.get_volume_off()
            } else if v < 50.0 {
                icons.get_volume_down()
            } else {
                icons.get_volume_up()
            };
            app.flash(icon, format!("{v:.0}%"));
        }
        t if is(t, Key::Home) => seek(app, SeekTarget::Absolute(0.0)),
        t if is(t, Key::End) => seek(app, SeekTarget::Percent(100.0)),
        "m" => {
            let muting = !app.state().muted;
            app.apply(PlayerCommand::ToggleMute);
            if muting {
                app.flash(icons.get_volume_off(), strings.get_muted());
            } else {
                app.flash(icons.get_volume_up(), format!("{:.0}%", app.state().volume));
            }
        }
        "f" => app.toggle_fullscreen(),
        "c" => {
            let has_subs = app.state().tracks_of(TrackKind::Subtitle).next().is_some();
            if !has_subs {
                app.flash(icons.get_cc_off(), strings.get_no_subtitles());
                return true;
            }
            let on =
                app.state().selected(TrackKind::Subtitle).is_some() && app.state().subtitle_visible;
            app.apply(PlayerCommand::ToggleSubtitle);
            if on {
                app.flash(icons.get_cc_off(), strings.get_subtitles_off());
            } else {
                app.flash(icons.get_cc_on(), strings.get_subtitles_on());
            }
        }
        "b" => {
            if let Some(t) = app.add_bookmark() {
                app.flash(
                    icons.get_bookmark(),
                    format!("{} {}", strings.get_bookmark(), vuna_core::Clock(t)),
                );
            }
        }
        "s" => app.toggle_favorite_current(),
        "N" => {
            app.open_sibling(1);
        }
        "P" => {
            app.open_sibling(-1);
        }
        "C" => {
            app.apply(PlayerCommand::CycleSubtitle);
            app.flash(icons.get_subtitles(), "");
        }
        "+" => app.apply(PlayerCommand::ScaleSubtitle(1.1)),
        "-" => app.apply(PlayerCommand::ScaleSubtitle(1.0 / 1.1)),
        "a" => {
            app.apply(PlayerCommand::CycleAudio);
            app.flash(icons.get_volume_up(), strings.get_audio());
        }
        "," => app.apply(PlayerCommand::FrameStep { forward: false }),
        "." => app.apply(PlayerCommand::FrameStep { forward: true }),
        "<" | ">" => {
            let faster = text == ">";
            let next = vuna_core::command::step_speed(app.state().speed, faster);
            app.apply(PlayerCommand::StepSpeed { faster });
            app.flash(icons.get_speed(), format!("{next}x"));
        }
        d if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() && !shift => {
            let percent = (d.as_bytes()[0] - b'0') as f64 * 10.0;
            seek(app, SeekTarget::Percent(percent));
        }
        _ => return false,
    }
    app.poke();
    true
}

/// Esc: closes the frontmost open thing and only that one, so pressing it again works through
/// the layers (a menu, then settings or the shortcut list, the player's settings menu, the side
/// panel, the search results, full screen). Text fields (the search box, a name being typed in
/// a menu) handle their own Esc before this.
fn escape(app: &mut App) -> bool {
    let ui = app.ui();
    if ui.global::<PaletteState>().get_open() {
        // Frontmost: over the menus, settings and the shortcut list.
        app.palette_close();
    } else if ui.get_menu_open() {
        ui.set_menu_open(false);
    } else if ui.get_prefs_open() {
        // Settings are drawn over the shortcut list.
        ui.set_prefs_open(false);
    } else if ui.get_shortcuts_open() {
        ui.set_shortcuts_open(false);
    } else if ui.get_settings_open() && ui.get_has_media() {
        ui.set_settings_open(false);
    } else if ui.get_video_sidebar_open() && ui.get_has_media() {
        ui.set_video_sidebar_open(false);
    } else if ui.get_panel_open() && ui.get_has_media() {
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
