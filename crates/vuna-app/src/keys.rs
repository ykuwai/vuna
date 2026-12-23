//! Keyboard shortcuts (docs/ja/shortcuts.md). What a key does comes from the keymap
//! (`keymap.rs`, D-102): YouTube's keys first, then vuna's own, with the user's changes over
//! them. This file turns a key event into an action and runs it.
//!
//! Three things stay outside the keymap, in this order: the command palette keeps the keyboard
//! while it is open, Esc closes the frontmost layer, and the duplicates page has its own keys.

use crate::app::scroll::ScrollKind;
use crate::app::{App, MusicKeys};
use crate::edit_host::EditKey;
use crate::feedback::{Feedback, Input};
use crate::keymap::{self, Action, Class, Ctx, Scope};
use crate::tilenav::Dir;
use crate::viewer::opening::Escape;
use crate::{FilterState, PaletteState};
use slint::ComponentHandle;
use std::borrow::Cow;
use vuna_core::command::VOLUME_STEP;
use vuna_core::sync::DELAY_STEP;
use vuna_core::{PlayerCommand, SeekTarget};

/// `text` with a single letter's case following `shift`: with CapsLock on, k still pauses.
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
    // An overlay that is fading out takes no input; the key is dropped, not kept for later.
    if app.overlay_closing() {
        return true;
    }
    // The shortcut sheet is waiting for a key: this one is for it, whatever it would do.
    if app.shortcut_capturing() {
        return app.capture_key(text, ctrl, shift, alt, meta);
    }
    // "Stop the export and close?" has the keyboard while it is open.
    if app.video_edit_confirm_key(text) {
        return true;
    }
    // The sheet that resizes a photo, and the photo editor, keep the keyboard while open.
    if app.photo_export_showing() {
        if modal_chord(text, ctrl, shift, alt, meta).is_some_and(|(c, _)| c.key == keymap::Key::Esc)
        {
            app.photo_export_escape();
        }
        return true;
    }
    // The sheet that joins picked videos does the same.
    if app.join_showing() {
        if modal_chord(text, ctrl, shift, alt, meta).is_some_and(|(c, _)| c.key == keymap::Key::Esc)
        {
            app.join_escape();
        }
        return true;
    }
    if app.photo_editing() {
        return photo_edit_key(app, text, ctrl, shift, alt, meta);
    }
    let ui = app.ui();
    let palette_open = ui.global::<PaletteState>().get_open();
    let ctx = context(app, text, ctrl, shift, alt, meta);
    let class =
        keymap::with(|map| keymap::classify(map, text, ctrl, shift, alt, meta, &ctx, palette_open));
    // The song's play page is in front: the player's keys are the music's (D-083), and F is
    // full screen as on a video.
    let music = app.music_keys();
    if music == MusicKeys::PlayPage && !palette_open {
        if class == Class::Act(Action::Fullscreen) {
            app.toggle_fullscreen();
            return true;
        }
        if let Some(action) = music_action(text, ctrl, shift, alt, meta) {
            music_perform(app, action);
            return true;
        }
    }
    match class {
        Class::Swallow => true,
        Class::Escape => {
            // A refused or taken key on the shortcut sheet goes away before the sheet does.
            if app.shortcut_pending() {
                app.shortcut_cancel();
                true
            } else {
                escape(app)
            }
        }
        Class::Act(_) | Class::Unhandled => {
            // The video editor: Delete and Backspace remove or restore the chosen part (fixed
            // keys, as text fields keep them everywhere else).
            if class == Class::Unhandled
                && !ctrl
                && !alt
                && !meta
                && app.video_editing()
                && is_delete(text, shift)
            {
                app.video_edit_key(EditKey::Remove);
                return true;
            }
            // The video editor: [ and ] step through the motion points of the chosen mask or
            // overlay while it moves (fixed keys, as the panel's arrows). Taken only from the
            // minute seek they are by default, never from a key the user gave another action;
            // with nothing moving chosen they seek as always.
            if !ctrl
                && !meta
                && matches!(
                    class,
                    Class::Unhandled | Class::Act(Action::SeekBack60 | Action::SeekForward60)
                )
                && let Some(dir) = motion_step(text)
                && app.video_edit_motion_key(dir)
            {
                return true;
            }
            // The duplicates page (D-069): its keys, and its dialog's, plain keys only.
            if !ctrl && !alt && !meta && app.dupe_key(&cased(text, shift)) {
                return true;
            }
            // Delete (and the Finder's Cmd+Backspace) moves the picked cards to the trash at once,
            // with a note that puts them back. Plain Delete is no shortcut of the keymap: it
            // belongs to text fields.
            if is_trash_key(text, ctrl, shift, alt, meta)
                && (app.trash_selection_now() || app.tile_trash())
            {
                return true;
            }
            // Ctrl+R and F5 read the folder again; F2 renames the card the keyboard is on. Fixed
            // keys, like Delete: nothing else in the keymap wants them.
            if class == Class::Unhandled {
                if is_reload_key(text, ctrl, shift, alt, meta) && app.reload_listing() {
                    return true;
                }
                if is_rename_key(text, ctrl, shift, alt, meta) && app.rename_focused() {
                    return true;
                }
            }
            // Tab and Shift+Tab leave the page's folders and cards for the next control: not
            // handled here, Slint moves the focus.
            if class == Class::Unhandled && !ctrl && !alt && !meta && is_tab(text, shift) {
                app.tab_leave();
                // Tab is going over the controls of the video: they have to be seen, whatever
                // the setting for what keys bring up in full screen.
                app.last_key = std::time::Instant::now();
                app.poke();
                return false;
            }
            // Enter opens the card the arrow keys reached.
            if class == Class::Unhandled
                && is_enter(text, ctrl, shift, alt, meta)
                && (app.viewer_play_video() || app.tile_enter())
            {
                return true;
            }
            // A page with the song in the mini player: a key the page has no use for is the
            // music's (Space, Left and Right while no card has the focus).
            if music == MusicKeys::Mini
                && page_lets_go(app, class)
                && let Some(action) = music_action(text, ctrl, shift, alt, meta)
            {
                music_perform(app, action);
                return true;
            }
            match class {
                Class::Act(action) => {
                    perform(app, action);
                    true
                }
                _ => false,
            }
        }
    }
}

/// Whether the page in front has no use for a key it classified as `class`.
fn page_lets_go(app: &App, class: Class) -> bool {
    match class {
        Class::Unhandled => true,
        Class::Act(Action::TileToggle | Action::TileLeft | Action::TileRight) => {
            !app.tile_focused()
        }
        _ => false,
    }
}

/// What a key does to the music player: the action the keymap gives it over a video, if the
/// music has a use for it (no picture, subtitles, frames, loops or editing).
fn music_action(text: &str, ctrl: bool, shift: bool, alt: bool, meta: bool) -> Option<Action> {
    keymap::with(|map| music_action_in(map, text, ctrl, shift, alt, meta))
}

fn music_action_in(
    map: &keymap::Keymap,
    text: &str,
    ctrl: bool,
    shift: bool,
    alt: bool,
    meta: bool,
) -> Option<Action> {
    let ctx = Ctx {
        has_media: true,
        ..Ctx::default()
    };
    let action = keymap::KeyChord::from_event(text, ctrl, shift, alt, meta, map.mac())
        .and_then(|chord| map.resolve(&chord, &ctx))?;
    music_takes(action).then_some(action)
}

/// The actions of a video that the music player has too.
fn music_takes(action: Action) -> bool {
    use Action as A;
    matches!(
        action,
        A::PlayPause
            | A::SeekBack10
            | A::SeekForward10
            | A::SeekBack5
            | A::SeekForward5
            | A::SeekBack60
            | A::SeekForward60
            | A::SeekStart
            | A::SeekEnd
            | A::ChapterPrev
            | A::ChapterNext
            | A::VolumeUp
            | A::VolumeDown
            | A::Mute
            | A::NextVideo
            | A::PrevVideo
            | A::SpeedDown
            | A::SpeedUp
            | A::SpeedNormal
            | A::LoopToggle
    ) || action.family() == Some(keymap::Family::SeekPercent)
}

/// Runs a key's action on the music player.
fn music_perform(app: &mut App, action: Action) {
    use Action as A;
    match action {
        A::PlayPause => app.music_toggle(),
        A::SeekBack10 => app.music_skip(-10.0),
        A::SeekForward10 => app.music_skip(10.0),
        A::SeekBack5 => app.music_skip(-5.0),
        A::SeekForward5 => app.music_skip(5.0),
        A::SeekBack60 => app.music_skip(-60.0),
        A::SeekForward60 => app.music_skip(60.0),
        A::SeekStart => app.music_seek(SeekTarget::Absolute(0.0)),
        A::SeekEnd => app.music_seek(SeekTarget::Percent(100.0)),
        A::ChapterPrev => app.music_seek(SeekTarget::Chapter(-1)),
        A::ChapterNext => app.music_seek(SeekTarget::Chapter(1)),
        A::VolumeUp => app.music_volume_by(VOLUME_STEP),
        A::VolumeDown => app.music_volume_by(-VOLUME_STEP),
        A::Mute => app.music_apply(PlayerCommand::ToggleMute),
        A::NextVideo => {
            app.music_next();
        }
        A::PrevVideo => app.music_previous(),
        A::SpeedDown => app.music_apply(PlayerCommand::StepSpeed { faster: false }),
        A::SpeedUp => app.music_apply(PlayerCommand::StepSpeed { faster: true }),
        A::SpeedNormal => app.music_apply(PlayerCommand::SetSpeed(1.0)),
        // The loop of a video is the music's repeat.
        A::LoopToggle => app.music_cycle_repeat(),
        digit if digit.family() == Some(keymap::Family::SeekPercent) => {
            let n = digit.digit().unwrap_or(0);
            app.music_seek(SeekTarget::Percent(f64::from(n) * 10.0));
        }
        _ => {}
    }
}

/// The chord of a key event and the actions the keymap gives it.
fn modal_chord(
    text: &str,
    ctrl: bool,
    shift: bool,
    alt: bool,
    meta: bool,
) -> Option<(keymap::KeyChord, Vec<Action>)> {
    keymap::with(|map| {
        let chord = keymap::KeyChord::from_event(text, ctrl, shift, alt, meta, map.mac())?;
        let actions = map.lookup(&chord).to_vec();
        Some((chord, actions))
    })
}

/// The photo editor's keys: Esc leaves (asking first when there are changes), Enter takes the
/// crop, \ shows the original while held, and the keys of undo, redo and full screen do those.
/// Nothing else reaches the viewer under it.
fn photo_edit_key(
    app: &mut App,
    text: &str,
    ctrl: bool,
    shift: bool,
    alt: bool,
    meta: bool,
) -> bool {
    let Some((chord, actions)) = modal_chord(text, ctrl, shift, alt, meta) else {
        return true;
    };
    let plain = !chord.mods.any();
    if chord.key == keymap::Key::Esc {
        app.photo_edit_escape();
    } else if plain && chord.key == keymap::Key::Enter {
        app.photo_edit_enter();
    } else if plain && chord.key == keymap::Key::Char('\\') {
        app.photo_edit_compare();
    } else if actions.contains(&Action::EditUndo) {
        app.photo_edit_history(false);
    } else if actions.contains(&Action::EditRedo) {
        app.photo_edit_history(true);
    } else if actions.contains(&Action::Fullscreen) {
        app.toggle_fullscreen();
    }
    true
}

/// Delete, or ⌘+Backspace on a Mac (as in the Finder; Slint reports ⌘ as Ctrl there).
fn is_trash_key(text: &str, ctrl: bool, shift: bool, alt: bool, meta: bool) -> bool {
    const DELETE: &str = "\u{7f}";
    const BACKSPACE: &str = "\u{8}";
    if alt || shift {
        return false;
    }
    (text == DELETE && !ctrl && !meta)
        || (cfg!(target_os = "macos") && text == BACKSPACE && (ctrl || meta))
}

/// Ctrl+R (⌘R on a Mac) or F5.
fn is_reload_key(text: &str, ctrl: bool, shift: bool, alt: bool, meta: bool) -> bool {
    keymap::KeyChord::from_event(text, ctrl, shift, alt, meta, cfg!(target_os = "macos"))
        .is_some_and(|c| {
            (c.key == keymap::Key::F(5) && !c.mods.any())
                || (matches!(c.key, keymap::Key::Char(ch) if ch.eq_ignore_ascii_case(&'r'))
                    && c.mods.cmd
                    && !c.mods.alt
                    && !c.mods.shift)
        })
}

/// F2, with no modifier.
fn is_rename_key(text: &str, ctrl: bool, shift: bool, alt: bool, meta: bool) -> bool {
    keymap::KeyChord::from_event(text, ctrl, shift, alt, meta, cfg!(target_os = "macos"))
        .is_some_and(|c| c.key == keymap::Key::F(2) && !c.mods.any())
}

/// Tab or Shift+Tab.
fn is_tab(text: &str, shift: bool) -> bool {
    keymap::KeyChord::from_event(text, false, shift, false, false, false)
        .is_some_and(|c| c.key == keymap::Key::Tab && !c.mods.cmd && !c.mods.alt)
}

/// An arrow key.
pub fn is_arrow(text: &str) -> bool {
    keymap::KeyChord::from_event(text, false, false, false, false, false).is_some_and(|c| {
        matches!(
            c.key,
            keymap::Key::Left | keymap::Key::Right | keymap::Key::Up | keymap::Key::Down
        )
    })
}

/// Enter, with no modifier.
fn is_enter(text: &str, ctrl: bool, shift: bool, alt: bool, meta: bool) -> bool {
    keymap::KeyChord::from_event(text, ctrl, shift, alt, meta, false)
        .is_some_and(|c| c.key == keymap::Key::Enter && !c.mods.any())
}

/// `[` (-1) and `]` (1): the editor's previous and next motion point.
fn motion_step(text: &str) -> Option<i32> {
    match text {
        "[" => Some(-1),
        "]" => Some(1),
        _ => None,
    }
}

/// Delete or Backspace without modifiers.
fn is_delete(text: &str, shift: bool) -> bool {
    keymap::KeyChord::from_event(text, false, shift, false, false, false).is_some_and(|c| {
        matches!(c.key, keymap::Key::Delete | keymap::Key::Backspace) && !c.mods.any()
    })
}

/// A key that scrolls the page: the card the focus is on follows into the window.
fn scroll_page(app: &mut App, kind: ScrollKind) {
    app.scroll_key(kind);
    app.scroll_follows_focus(kind);
}

/// Runs `action` as a menu item chosen with the pointer does: no key was pressed, so none of the
/// key path's gates (the shortcut sheet waiting for a key, the palette) apply.
pub fn run_action(app: &mut App, action: Action) {
    perform(app, action);
}

/// What is in front. Whether there is a folder above is only looked up when the key could go
/// there.
fn context(app: &App, text: &str, ctrl: bool, shift: bool, alt: bool, meta: bool) -> Ctx {
    let folder_key = keymap::with(|map| {
        keymap::KeyChord::from_event(text, ctrl, shift, alt, meta, map.mac())
            .is_some_and(|c| map.lookup(&c).contains(&Action::FolderUp))
    });
    let mut ctx = ctx_of(app);
    ctx.folder_up = folder_key && ctx.showing_home && app.can_folder_up();
    ctx
}

/// What is in front, as the keys, the palette and the menus all read it. A video playing in the
/// viewer over a page counts as the video in front, as a video tab does, and the viewer's
/// sequence is there for the keys that go to the next and the previous item; `folder_up` is left
/// for the key path, which looks for a folder above only when the key could go there.
pub fn ctx_of(app: &App) -> Ctx {
    ctx_from(Front {
        overlay_video: app.overlay_video_live() && !app.overlay_mini(),
        tab_video: app.has_media(),
        viewer: app.viewer_front(),
        // An overlay is over the page: the page's own keys wait.
        page: app.showing_home && !app.overlay_exists() && !app.music_page_open(),
        layer: app.video_layer_open() || app.music_page_open(),
        editing: app.video_editing(),
        play: app.play_page_shown() || (app.mini_player().is_some() && app.showing_home),
    })
}

/// The facts `ctx_of` reads from the app.
struct Front {
    overlay_video: bool,
    tab_video: bool,
    viewer: bool,
    page: bool,
    /// The viewer over the page is a layer of the tab's history: Back and Forward work.
    layer: bool,
    editing: bool,
    /// A play page, or the mini player over a page (`Scope::Play`).
    play: bool,
}

fn ctx_from(f: Front) -> Ctx {
    Ctx {
        has_media: f.overlay_video || (f.tab_video && !f.viewer),
        // A video in the viewer is the video's, not the photo's: Space pauses it.
        photo: f.viewer && !f.overlay_video,
        sequence: f.viewer,
        showing_home: f.page,
        page_history: f.page || f.layer,
        folder_up: false,
        editing: f.editing,
        play: f.play,
    }
}

/// Runs a player command on the video in front, wherever it plays.
fn apply_in_front(app: &App, cmd: PlayerCommand) {
    app.playback_moved(&cmd);
    if let Some(tab) = app.front_video() {
        tab.apply(cmd);
    }
}

/// Shift+N and the palette's "next video": the next video of a tab's folder or playlist, and
/// the next item of the sequence (a photo too) for a video playing in the overlay.
pub fn next_video(app: &mut App) {
    if app.overlay_video_live() {
        // What the panel lists plays next: the queue first (D-209).
        if app.queue_waits() {
            app.overlay_play_queued(true);
        } else {
            app.photo_step(1);
        }
    } else {
        app.open_sibling(1);
    }
}

/// Shift+P and the palette's "previous video", as `next_video` is for the next.
pub fn previous_video(app: &mut App) {
    if app.overlay_video_live() {
        app.overlay_video_previous_item();
    } else {
        app.previous_video();
    }
}

/// Runs what a key (or the palette, for the same action) asked for. Over a video the player's
/// actions then bring up the controls for a moment.
fn perform(app: &mut App, action: Action) {
    use Action as A;
    // The small picture in picture window has the video's own actions and the ways out of it.
    if app.pip_active() && !crate::pip::allows(action) {
        return;
    }
    let ui = app.ui();
    match action {
        A::PlayPause => app.toggle_pause_with_bezel(),
        A::SeekBack10 => app.skip(-10.0),
        A::SeekForward10 => app.skip(10.0),
        A::SeekBack60 => app.skip(-60.0),
        A::SeekForward60 => app.skip(60.0),
        A::SeekBack5 => app.skip(-5.0),
        A::SeekForward5 => app.skip(5.0),
        A::ChapterPrev => app.jump_marker(-1),
        A::ChapterNext => {
            if !app.forward_key_at_end() {
                app.jump_marker(1)
            }
        }
        A::VolumeUp => app.change_volume_with_bezel(VOLUME_STEP),
        A::VolumeDown => app.change_volume_with_bezel(-VOLUME_STEP),
        A::SeekStart => app.seek_to(SeekTarget::Absolute(0.0)),
        A::SeekEnd => {
            if !app.forward_key_at_end() {
                app.seek_to(SeekTarget::Percent(100.0))
            }
        }
        A::Mute => app.toggle_mute_with_bezel(),
        A::Fullscreen => app.toggle_fullscreen(),
        A::PipToggle => app.toggle_pip(),
        A::MiniPlayer => {
            app.toggle_mini_player();
        }
        A::Theater => {
            app.toggle_theater();
        }
        A::CastToggle => app.toggle_cast(),
        A::SubtitlesToggle => app.toggle_subtitles_with_bezel(),
        A::BookmarkAdd => app.favorite_scene_with_bezel(),
        A::FavoriteToggle => app.toggle_favorite_current(),
        // The video editor stays on its video: the next and previous videos wait until it closes.
        A::NextVideo | A::PrevVideo if app.video_editing() => {}
        A::NextVideo => next_video(app),
        A::PrevVideo => previous_video(app),
        // The play page keeps its chapters where its list reads them (the memo, or the
        // library's), and names the new one in its list over the player.
        A::ChapterAdd if app.video_layer_open() => app.play_add_chapter(),
        A::ChapterAdd => app.add_chapter_here(),
        A::AbLoop => app.ab_loop_press(),
        A::AbLoopClear => app.ab_loop_clear(),
        A::LoopToggle => app.toggle_loop(),
        A::SubtitleDelayEarlier => app.nudge_subtitle_delay(-DELAY_STEP),
        A::SubtitleDelayLater => app.nudge_subtitle_delay(DELAY_STEP),
        A::SubtitleDelayReset => app.reset_subtitle_delay(),
        A::AudioDelayEarlier => app.nudge_audio_delay(-DELAY_STEP),
        A::AudioDelayLater => app.nudge_audio_delay(DELAY_STEP),
        A::AudioDelayReset => app.reset_audio_delay(),
        A::SaveFrame => {
            if ctx_of(app).has_media {
                app.save_frame();
            }
        }
        A::ThumbnailHere => {
            if ctx_of(app).has_media {
                app.thumbnail_here();
            }
        }
        A::SubtitleTrackNext => app.cycle_subtitle_with_bezel(),
        A::SubtitleBigger => apply_in_front(app, PlayerCommand::ScaleSubtitle(1.1)),
        A::SubtitleSmaller => apply_in_front(app, PlayerCommand::ScaleSubtitle(1.0 / 1.1)),
        A::AudioTrackNext => app.cycle_audio_with_bezel(),
        // In the video editor the frame steps also end a preview (the editor's own step).
        A::FrameBack if app.video_editing() => {
            if !app.video_edit_hold_press(false) && !app.hold_play_press(false) {
                app.video_edit_key(EditKey::FramePrev)
            }
        }
        A::FrameForward if app.video_editing() => {
            if !app.video_edit_hold_press(true) {
                app.video_edit_key(EditKey::FrameNext)
            }
        }
        A::FrameBack | A::FrameForward => {
            let forward = action == A::FrameForward;
            if !app.hold_play_press(forward) {
                apply_in_front(app, PlayerCommand::FrameStep { forward });
            }
        }
        A::SpeedDown => app.step_speed_with_bezel(false),
        A::SpeedUp => app.step_speed_with_bezel(true),
        A::SpeedNormal => app.normal_speed_with_bezel(),
        digit if digit.family() == Some(keymap::Family::SeekPercent) => {
            let n = digit.digit().unwrap_or(0);
            app.seek_to(SeekTarget::Percent(f64::from(n) * 10.0));
        }
        digit if digit.family() == Some(keymap::Family::GoTab) => {
            let n = digit.digit().unwrap_or(1);
            app.activate_nth((n != 9).then_some(usize::from(n) - 1));
        }
        A::Settings => ui.set_prefs_open(!ui.get_prefs_open()),
        A::CommandPalette => {
            if ui.global::<PaletteState>().get_open() {
                app.palette_close();
            } else {
                app.palette_open();
            }
        }
        // Text fields take their own Ctrl+C before it gets here. On a photo it copies the photo.
        A::CopyFrame => {
            // In the video editor a chosen mask, zoom or overlay is copied instead.
            if app.video_editing() && app.video_edit_copy_track() {
                return;
            }
            if ctx_of(app).has_media {
                app.copy_frame();
            } else if app.viewer_front() {
                app.photo_copy();
            }
        }
        // On a video in the viewer the next item comes from the queue first, as for Shift+N.
        A::PhotoNext if app.overlay_video_live() => next_video(app),
        A::PhotoNext => app.photo_step(1),
        A::PhotoPrev => app.photo_step(-1),
        A::PhotoFirst => app.photo_edge(false),
        A::PhotoLast => app.photo_edge(true),
        A::PhotoZoomIn => app.photo_zoom_key(1),
        A::PhotoZoomOut => app.photo_zoom_key(-1),
        A::PhotoFit => app.photo_set_mode(0),
        A::PhotoFill => app.photo_set_mode(1),
        A::PhotoPanUp => app.photo_pan_key(0.0, -1.0),
        A::PhotoPanDown => app.photo_pan_key(0.0, 1.0),
        A::PhotoPanLeft => app.photo_pan_key(-1.0, 0.0),
        A::PhotoPanRight => app.photo_pan_key(1.0, 0.0),
        // Animations always play; the action stays for a key the user gives it. On a video's
        // poster it plays the video.
        A::PhotoPlay => {
            if !app.viewer_play_video() {
                app.photo_toggle_play()
            }
        }
        A::PhotoSlideshow => app.slideshow_toggle(),
        A::PhotoFavorite => app.toggle_photo_favorite_current(),
        A::PhotoCopy => app.photo_copy(),
        A::PhotoOpenExternal => app.photo_open_external(),
        A::PhotoReveal => app.photo_reveal(),
        A::PhotoInfo => {
            if !app.viewer_on_video() {
                app.photo_toggle_info()
            }
        }
        A::PhotoEdit => app.photo_edit_open(),
        A::ScrollPageUp => scroll_page(app, ScrollKind::PageUp),
        A::ScrollPageDown => scroll_page(app, ScrollKind::PageDown),
        A::ScrollTop => scroll_page(app, ScrollKind::Top),
        A::ScrollBottom => scroll_page(app, ScrollKind::Bottom),
        A::ScrollLineUp => app.scroll_key(ScrollKind::LineUp),
        A::ScrollLineDown => app.scroll_key(ScrollKind::LineDown),
        A::SelectAll => app.select_all(),
        // The arrows walk over the cards of a listing; where the page has none they do what
        // they did before (Up and Down scroll a little, Left and Right nothing).
        A::TileLeft => {
            app.tile_key(Dir::Left, false);
        }
        A::TileRight => {
            app.tile_key(Dir::Right, false);
        }
        A::TileUp => {
            if !app.tile_key(Dir::Up, false) {
                app.scroll_key(ScrollKind::LineUp);
            }
        }
        A::TileDown => {
            if !app.tile_key(Dir::Down, false) {
                app.scroll_key(ScrollKind::LineDown);
            }
        }
        A::TileExtendLeft => {
            app.tile_key(Dir::Left, true);
        }
        A::TileExtendRight => {
            app.tile_key(Dir::Right, true);
        }
        A::TileExtendUp => {
            app.tile_key(Dir::Up, true);
        }
        A::TileExtendDown => {
            app.tile_key(Dir::Down, true);
        }
        // Space picks the focused card; with no focus it scrolls a page, as it always did.
        A::TileToggle => {
            if !app.tile_toggle(false) {
                app.scroll_key(ScrollKind::PageDown);
            }
        }
        A::TileRange => {
            if !app.tile_toggle(true) {
                app.scroll_key(ScrollKind::PageUp);
            }
        }
        A::EditToggle => app.video_edit_toggle(),
        A::EditSplit => app.video_edit_key(EditKey::Split),
        A::EditRemove => app.video_edit_key(EditKey::Remove),
        A::EditKeepOnly => app.video_edit_key(EditKey::KeepOnly),
        A::EditInvert => app.video_edit_key(EditKey::Invert),
        A::EditStartHere => app.video_edit_key(EditKey::StartHere),
        A::EditEndHere => app.video_edit_key(EditKey::EndHere),
        A::EditPaste => app.video_edit_paste(),
        A::EditUndo => app.video_edit_key(EditKey::Undo),
        A::EditRedo => app.video_edit_key(EditKey::Redo),
        A::EditPreview => app.video_edit_key(EditKey::Preview),
        A::EditPlayOriginal => app.video_edit_key(EditKey::PlayOriginal),
        A::CopyPath => app.copy_current_path(),
        A::ThemeToggle => app.toggle_theme(),
        A::ReopenTab => app.reopen_closed_tab(),
        A::TabSwitcher => app.palette_open_tabs(),
        A::OpenFile => app.open_dialog(),
        A::NewTab => app.new_browse_tab(),
        A::NewWindow => app.new_window(),
        A::CloseWindow => app.close_this_window(),
        A::SidebarToggle => app.toggle_sidebar(),
        A::CloseTab => {
            if !app.close_overlay() {
                app.close_front_tab();
            }
        }
        // With the shortcut sheet open, the search key goes to its filter.
        A::SearchFocus
            if ui.get_shortcuts_open() || ui.global::<crate::ShortcutState>().get_editing() =>
        {
            let st = ui.global::<crate::ShortcutState>();
            st.set_focus_serial(st.get_focus_serial() + 1);
        }
        A::SearchFocus => app.focus_search(),
        A::TabNext => app.cycle_tab(1),
        A::TabPrev => app.cycle_tab(-1),
        // On a folder page that shows photos the zoom keys size the thumbnails, not the window.
        A::ZoomIn if app.thumb_keys_apply() => app.step_thumbs(1),
        A::ZoomOut if app.thumb_keys_apply() => app.step_thumbs(-1),
        A::ZoomReset if app.thumb_keys_apply() => app.reset_thumbs(),
        A::ZoomIn => app.zoom_step(1),
        A::ZoomOut => app.zoom_step(-1),
        A::ZoomReset => app.zoom_reset(),
        A::GoHome => app.activate_home_tab(),
        A::HistoryBack => {
            app.history_step(false);
        }
        A::HistoryForward => {
            app.history_step(true);
        }
        A::FolderUp => {
            app.folder_up();
        }
        // Settings are drawn over the list, so with them open the keys are shown there.
        A::ShortcutsHelp if ui.get_prefs_open() => app.show_shortcut_settings(),
        A::ShortcutsHelp => ui.set_shortcuts_open(!ui.get_shortcuts_open()),
        A::ShortcutsEdit => app.open_shortcut_editor(),
        // The two digit families are matched above.
        A::SeekPercent0
        | A::SeekPercent1
        | A::SeekPercent2
        | A::SeekPercent3
        | A::SeekPercent4
        | A::SeekPercent5
        | A::SeekPercent6
        | A::SeekPercent7
        | A::SeekPercent8
        | A::SeekPercent9
        | A::GoTab1
        | A::GoTab2
        | A::GoTab3
        | A::GoTab4
        | A::GoTab5
        | A::GoTab6
        | A::GoTab7
        | A::GoTab8
        | A::GoTab9 => {}
    }
    if matches!(
        action.scope(),
        Scope::Video | Scope::Photo | Scope::Sequence | Scope::Viewer | Scope::Edit
    ) {
        app.last_input = Input::Keyboard;
        app.poke();
    }
}

/// Esc: closes the frontmost open thing and only that one, so pressing it again works through
/// the layers (a menu, then settings or the shortcut list, the player's settings menu, the side
/// panel, the search results, full screen). Text fields (the search box, a name being typed in
/// a menu) handle their own Esc before this.
fn escape(app: &mut App) -> bool {
    let ui = app.ui();
    // The side panel and the player's menu are not drawn over a photo.
    let over_video = app.has_media() && !app.photo_mode();
    if ui.global::<PaletteState>().get_open() {
        // Frontmost: over the menus, settings and the shortcut list.
        app.palette_close();
    } else if app.cast_consent_open() {
        app.cast_consent(false);
    } else if app.speech_sheet_open() {
        app.speech_close_sheet();
    } else if ui.get_menu_open() {
        ui.set_menu_open(false);
    } else if app.dupe_confirm_open() {
        // The duplicates page's confirmation: Esc is Cancel.
        app.dupe_confirm_no();
    } else if ui.get_prefs_open() {
        // Settings are drawn over the shortcut list.
        ui.set_prefs_open(false);
    } else if ui.get_about_open() {
        ui.set_about_open(false);
    } else if ui.get_shortcuts_open() {
        ui.set_shortcuts_open(false);
    } else if ui.get_play_drawer_open() {
        // The sidebar opened over the play page goes back to its rail before the page goes.
        ui.set_play_drawer_open(false);
    } else if app.slideshow_menu_open() {
        // The slideshow's interval menu, over the viewer's bar.
        app.slideshow_menu_close();
    } else if app.overlay_video_settings_open() {
        // The gear menu of a video playing in the overlay.
        app.overlay_video_close_settings();
    } else if ui.global::<crate::VideoView>().get_settings_open() && app.pip_active() {
        ui.global::<crate::VideoView>().set_settings_open(false);
    } else if app.pip_active() {
        // The small window gives itself back before the video's layers (a viewer over a page
        // would close its video inside a window this small).
        app.leave_pip();
    } else if let Some(step) = app.viewer_escape() {
        // The photo viewer: stop the slideshow, close the info panel or the folder list, leave
        // full screen, close the overlay, close a photo tab.
        match step {
            Escape::StopSlideshow => app.slideshow_stop(),
            Escape::ClosePanel => app.photo_close_side(),
            Escape::LeaveFullscreen => app.toggle_fullscreen(),
            Escape::CloseOverlay => {
                app.close_overlay();
            }
            Escape::CloseTab => app.close_front_tab(),
            Escape::StayOnPage => ui.global::<FilterState>().invoke_close_all(),
            Escape::Pass => unreachable!("viewer_escape filters Pass"),
        }
    } else if app.music_page_open() && !over_video {
        // The song's play page: full screen goes first, then the page (as Back).
        if crate::app::chrome_fullscreen(&ui) {
            app.toggle_fullscreen();
        } else {
            app.history_step(false);
        }
    } else if ui.global::<crate::VideoView>().get_settings_open() && over_video {
        ui.global::<crate::VideoView>().set_settings_open(false);
    } else if over_video && app.video_edit_escape() {
        // The video editor: its export sheet, then the editor itself.
    } else if ui.get_video_sidebar_open() && over_video && !crate::app::chrome_fullscreen(&ui) {
        ui.set_video_sidebar_open(false);
    } else if ui.get_panel_open() && over_video {
        ui.set_panel_open(false);
    } else if over_video && crate::app::chrome_fullscreen(&ui) {
        // Before what is under the video, out of sight (picked cards, the focus on a card).
        app.toggle_fullscreen();
    } else if ui.global::<FilterState>().get_folder_sort_open() {
        // The folder page's order menu closes before the page does.
        ui.global::<FilterState>().invoke_close_all();
    } else if app.on_search_page()
        && (ui.global::<FilterState>().get_open() || ui.global::<FilterState>().get_sort_open())
    {
        // The results page's filter panel or sort menu (D-059): closes before the page does.
        ui.global::<FilterState>().invoke_close_all();
    } else if app.clear_selection() {
        // Picked cards are let go before the page's own Esc (the search) does anything.
    } else if app.clear_tile_focus() {
        // Then the keyboard focus on the cards.
    } else if app.on_search_page() {
        app.search_cancel();
    } else if crate::app::chrome_fullscreen(&ui) {
        app.toggle_fullscreen();
    } else {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn front(overlay_video: bool, tab_video: bool, viewer: bool) -> Ctx {
        ctx_from(Front {
            overlay_video,
            tab_video,
            viewer,
            page: false,
            layer: false,
            editing: false,
            play: false,
        })
    }

    #[test]
    fn without_an_overlay_the_active_tab_decides() {
        let video = front(false, true, false);
        assert!(video.has_media && !video.photo);
        let photo_tab = front(false, true, true);
        assert!(!photo_tab.has_media && photo_tab.photo);
        let page = front(false, false, false);
        assert!(!page.has_media && !page.photo);
    }

    #[test]
    fn a_video_in_the_overlay_is_the_video_in_front() {
        // Over a video tab, over a photo tab and over a page alike: it is a video that has a
        // sequence, and not a photo.
        for tab_video in [true, false] {
            let ctx = front(true, tab_video, true);
            assert!(ctx.has_media && !ctx.photo && ctx.sequence);
            assert!(Action::PlayPause.applies(&ctx) && Action::LoopToggle.applies(&ctx));
            assert!(Action::PhotoNext.applies(&ctx) && !Action::PhotoZoomIn.applies(&ctx));
        }
    }

    #[test]
    fn only_a_viewer_has_a_sequence() {
        assert!(
            !front(false, true, false).sequence,
            "a video tab on its own has none"
        );
        assert!(!front(false, false, false).sequence);
        assert!(front(false, true, true).sequence, "a photo tab");
        assert!(front(false, false, true).sequence, "the viewer over a page");
        assert!(!Action::PhotoNext.applies(&front(false, true, false)));
    }

    #[test]
    fn a_photo_in_the_overlay_hides_the_video_tab_under_it() {
        let ctx = front(false, true, true);
        assert!(!Action::PlayPause.applies(&ctx) && Action::PhotoNext.applies(&ctx));
    }

    #[test]
    fn back_and_forward_work_over_a_page_only_for_a_layer() {
        let over_page = |layer| {
            ctx_from(Front {
                overlay_video: true,
                tab_video: false,
                viewer: true,
                page: false,
                layer,
                editing: false,
                play: false,
            })
        };
        // A video opened as the next page of the tab: Back closes it. The page's own keys wait.
        let layered = over_page(true);
        assert!(layered.page_history && !layered.showing_home);
        assert!(Action::HistoryBack.applies(&layered) && Action::HistoryForward.applies(&layered));
        // A viewer that is not part of the history keeps Back and Forward off, as before.
        let plain = over_page(false);
        assert!(!plain.page_history && !Action::HistoryBack.applies(&plain));
    }

    #[test]
    fn the_music_player_takes_the_playback_keys_and_no_others() {
        let map = keymap::Keymap::new(keymap::MAC);
        let key = |text: &str, shift: bool| music_action_in(&map, text, false, shift, false, false);
        assert_eq!(key(" ", false), Some(Action::PlayPause));
        assert_eq!(key("k", false), Some(Action::PlayPause));
        assert_eq!(key("m", false), Some(Action::Mute));
        assert_eq!(key("j", false), Some(Action::SeekBack10));
        assert_eq!(key("l", false), Some(Action::SeekForward10));
        assert_eq!(key("N", true), Some(Action::NextVideo));
        assert_eq!(key("P", true), Some(Action::PrevVideo));
        assert_eq!(
            key("5", false).and_then(Action::family),
            Some(keymap::Family::SeekPercent)
        );
        let left = slint::SharedString::from(slint::platform::Key::LeftArrow);
        let up = slint::SharedString::from(slint::platform::Key::UpArrow);
        assert_eq!(key(&left, false), Some(Action::SeekBack5));
        assert_eq!(key(&up, false), Some(Action::VolumeUp));
        // Nothing of a picture, subtitles, frames or editing.
        for text in ["f", "c", ",", ".", "e", "r", "s", "b"] {
            assert_eq!(key(text, false), None, "{text}");
        }
        assert_eq!(key("\u{1b}", false), None, "Esc closes the view instead");
    }
}
