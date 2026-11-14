//! Customisable keyboard shortcuts (D-102): the actions, the key chords, the keymap with the
//! user's changes, and the pure step that decides what a key press means.
//!
//! `keys.rs` feeds a key event in and runs what comes out. Everything here works without a
//! window, so the whole mapping is covered by unit tests, including a comparison with the
//! hand-written cascade it replaced (`oracle.rs`).

mod action;
mod chord;
#[cfg(test)]
mod oracle;
mod store;
#[cfg(test)]
mod tests;

pub use action::{Action, Ctx, Family, Group, Row, Scope, rows};
pub use chord::{Key, KeyChord, Mods, is_modifier_only};
pub use store::{Keymap, Reserved, reserved};

use slint::platform::Key as SlintKey;
use std::cell::RefCell;
use std::path::PathBuf;

/// Whether this build runs on macOS: `Mod` is ⌘ there, and the chapter keys differ.
pub const MAC: bool = cfg!(target_os = "macos");

/// What a key press is, before anything runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    /// The command palette is open and the key is not its own: nothing else fires behind it.
    Swallow,
    /// Esc: closes the frontmost thing. Hard-wired, whatever the keymap says.
    Escape,
    /// The action to run.
    Act(Action),
    /// Not a shortcut.
    Unhandled,
}

pub fn is_escape(text: &str) -> bool {
    text == String::from(char::from(SlintKey::Escape))
}

/// What a key press means with `ctx` in front. The palette's own gate and Esc come first and
/// are not rebindable; the keymap decides the rest. (The duplicates page's keys, which sit
/// between the two, are the caller's.)
#[allow(clippy::too_many_arguments)]
pub fn classify(
    map: &Keymap,
    text: &str,
    ctrl: bool,
    shift: bool,
    alt: bool,
    meta: bool,
    ctx: &Ctx,
    palette_open: bool,
) -> Class {
    let act = KeyChord::from_event(text, ctrl, shift, alt, meta, map.mac())
        .and_then(|chord| map.resolve(&chord, ctx));
    if palette_open && !is_escape(text) {
        // Only its own key reaches past the open palette, to close it.
        return if act == Some(Action::CommandPalette) {
            Class::Act(Action::CommandPalette)
        } else {
            Class::Swallow
        };
    }
    if is_escape(text) {
        return Class::Escape;
    }
    act.map_or(Class::Unhandled, Class::Act)
}

/// Whether this key press is the one that opens and closes the command palette. The palette's
/// own text field asks, because it sees the key before `keys::handle` does.
pub fn is_palette_key(text: &str, ctrl: bool, shift: bool, alt: bool, meta: bool) -> bool {
    with(|map| palette_key_in(map, text, ctrl, shift, alt, meta))
}

fn palette_key_in(
    map: &Keymap,
    text: &str,
    ctrl: bool,
    shift: bool,
    alt: bool,
    meta: bool,
) -> bool {
    KeyChord::from_event(text, ctrl, shift, alt, meta, map.mac())
        .and_then(|chord| map.resolve(&chord, &Ctx::default()))
        == Some(Action::CommandPalette)
}

thread_local! {
    /// The one keymap of the app. Every window runs on the main thread and reads this one, so a
    /// change shows in all of them at once.
    static KEYMAP: RefCell<Keymap> = RefCell::new(load());
}

pub fn with<R>(f: impl FnOnce(&Keymap) -> R) -> R {
    KEYMAP.with(|k| f(&k.borrow()))
}

/// Changes the keymap and saves it. The caller refreshes what shows keys (`App::keymap_changed`).
pub fn edit(f: impl FnOnce(&mut Keymap)) {
    KEYMAP.with(|k| {
        let mut k = k.borrow_mut();
        f(&mut k);
        save(&k);
    });
}

/// What the first key of `action` reads as (`Ctrl + W`, `⌘W`), or nothing when it is off.
pub fn key_label(action: Action) -> String {
    with(|k| k.label(action))
}

/// The same as the context menus write it (`Ctrl+W`).
pub fn key_label_compact(action: Action) -> String {
    with(|k| k.label_compact(action))
}

/// Fills the shortcut hints of `ui`'s tips from the keymap. Every window calls it when it is
/// made, and all of them again whenever the keymap changes.
pub fn publish_hints(ui: &crate::AppWindow) {
    use slint::ComponentHandle;
    let hints = ui.global::<crate::KeyHints>();
    with(|k| {
        let label = |a: Action| k.label(a);
        hints.set_play_pause(label(Action::PlayPause).into());
        hints.set_seek_back(label(Action::SeekBack10).into());
        let speed = [label(Action::SpeedDown), label(Action::SpeedUp)];
        hints.set_speed(
            speed
                .iter()
                .filter(|l| !l.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(" ")
                .into(),
        );
        hints.set_prev_video(label(Action::PrevVideo).into());
        hints.set_next_video(label(Action::NextVideo).into());
        hints.set_subtitles(label(Action::SubtitlesToggle).into());
        hints.set_fullscreen(label(Action::Fullscreen).into());
        hints.set_pip(label(Action::PipToggle).into());
        hints.set_theater(label(Action::Theater).into());
        hints.set_chapter_add(label(Action::ChapterAdd).into());
        hints.set_scene_add(label(Action::BookmarkAdd).into());
        hints.set_cast(label(Action::CastToggle).into());
        hints.set_mute(label(Action::Mute).into());
        let volume = [label(Action::VolumeUp), label(Action::VolumeDown)];
        hints.set_volume(
            volume
                .iter()
                .filter(|l| !l.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(" ")
                .into(),
        );
        hints.set_search(label(Action::SearchFocus).into());
        hints.set_new_tab(label(Action::NewTab).into());
        hints.set_open_file(label(Action::OpenFile).into());
        hints.set_history_back(label(Action::HistoryBack).into());
        hints.set_history_forward(label(Action::HistoryForward).into());
        hints.set_close_tab(label(Action::CloseTab).into());
        hints.set_sidebar(label(Action::SidebarToggle).into());
        hints.set_zoom_in(label(Action::ZoomIn).into());
        hints.set_zoom_out(label(Action::ZoomOut).into());
        hints.set_zoom_reset(label(Action::ZoomReset).into());
        hints.set_photo_prev(label(Action::PhotoPrev).into());
        hints.set_photo_next(label(Action::PhotoNext).into());
        hints.set_photo_fit(label(Action::PhotoFit).into());
        hints.set_photo_fill(label(Action::PhotoFill).into());
        hints.set_photo_reveal(label(Action::PhotoReveal).into());
        hints.set_photo_copy(label(Action::PhotoCopy).into());
        hints.set_photo_info(label(Action::PhotoInfo).into());
        hints.set_photo_slideshow(label(Action::PhotoSlideshow).into());
        hints.set_photo_favorite(label(Action::PhotoFavorite).into());
        hints.set_photo_edit(label(Action::PhotoEdit).into());
        hints.set_edit(label(Action::EditToggle).into());
        hints.set_edit_split(label(Action::EditSplit).into());
        // Delete is the editor's fixed key for this; a key the user gave it comes first.
        let remove = label(Action::EditRemove);
        hints.set_edit_remove(if remove.is_empty() {
            "Delete".into()
        } else {
            remove.into()
        });
        hints.set_edit_keep_only(label(Action::EditKeepOnly).into());
        hints.set_edit_invert(label(Action::EditInvert).into());
        hints.set_edit_start(label(Action::EditStartHere).into());
        hints.set_edit_end(label(Action::EditEndHere).into());
        // The frame steps (`,` and `.`) are the editor's own while editing (keys.rs).
        hints.set_edit_frame_prev(label(Action::FrameBack).into());
        hints.set_edit_frame_next(label(Action::FrameForward).into());
        hints.set_edit_undo(label(Action::EditUndo).into());
        hints.set_edit_redo(label(Action::EditRedo).into());
        hints.set_edit_preview(label(Action::EditPreview).into());
        hints.set_edit_play_original(label(Action::EditPlayOriginal).into());
        hints.set_seek_start(label(Action::SeekStart).into());
        hints.set_seek_end(label(Action::SeekEnd).into());
    });
}

fn path() -> Option<PathBuf> {
    crate::prefs::config_dir().map(|d| d.join("keymap.json"))
}

fn load() -> Keymap {
    let Some(p) = path() else {
        return Keymap::new(MAC);
    };
    let Ok(text) = std::fs::read_to_string(&p) else {
        return Keymap::new(MAC);
    };
    match Keymap::from_json(&text, MAC) {
        Ok(k) => k,
        Err(e) => {
            // Keep the unreadable file where the user can find it; the next save writes a new one.
            tracing::warn!("keymap.json is unreadable ({e}); using the defaults");
            let _ = std::fs::copy(&p, p.with_extension("json.broken"));
            Keymap::new(MAC)
        }
    }
}

/// Writes the file next to a temporary copy and renames it into place, so a crash never leaves
/// half a file.
fn save(map: &Keymap) {
    let Some(p) = path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = p.with_extension("json.tmp");
    let result = std::fs::write(&tmp, map.to_json()).and_then(|()| std::fs::rename(&tmp, &p));
    if let Err(e) = result {
        tracing::warn!("could not save keymap.json: {e}");
        let _ = std::fs::remove_file(&tmp);
    }
}
