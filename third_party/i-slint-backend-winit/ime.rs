// vuna patch: see VUNA_PATCH.md. The whole file is vuna's.

//! Delivers winit's IME events (`Ime::Preedit`, `Ime::Commit`) to the window.
//!
//! Slint 1.18.1 shows a composition (the pre-edit) at the cursor of the focused `TextInput` and
//! leaves its selection alone until the composition is committed: only then does `insert` delete
//! the selection. So text selected before typing with an input method stayed on screen next to
//! the pre-edit until Enter. Native text fields (macOS, Windows TSF, IBus and Fcitx alike) replace
//! the selection the moment the composition starts, and do not bring it back if the composition
//! is cancelled. The first non-empty pre-edit therefore carries a `replacement_range` covering the
//! selection, which the core deletes through the same path an input method's own replacement
//! takes (an undo step, `edited`, the caret at the deletion point) before showing the pre-edit.
//! Every winit platform sends these same events, so this is the same everywhere.

use core::ops::Range;
use i_slint_core as corelib;
use corelib::SharedString;
use corelib::input::{InternalKeyEvent, KeyEvent, KeyEventType};
use corelib::items::{InputType, TextInput};
use corelib::platform::WindowEvent;
use corelib::window::WindowInner;

/// The selection a composition starting now in the focused `TextInput` replaces, relative to its
/// cursor as `replacement_range` expects it (the core puts the anchor at `cursor + start` and the
/// cursor at `cursor + end`, so `start` may be past `end` when the selection was made leftwards).
/// None while a composition is already going on (its later updates, Backspace in it), without a
/// selection, or when the focused item is not an editable `TextInput`.
/// None too for a number or decimal field: the core refuses a commit that is not a valid number
/// (an input method's kana or full-width digits), so the selection deleted at the start would be
/// lost for nothing; there it stays until a commit the field accepts replaces it, as before.
fn selection_replaced_by_composition(window: &corelib::api::Window) -> Option<Range<i32>> {
    let focus = WindowInner::from_pub(window).focus_item.borrow().upgrade()?;
    let input = focus.downcast::<TextInput>()?;
    let input = input.as_pin_ref();
    if input.read_only()
        || !input.enabled()
        || !input.preedit_text().is_empty()
        || matches!(input.input_type(), InputType::Number | InputType::Decimal)
    {
        return None;
    }
    let text = input.text();
    let cursor = input.cursor_position(&text) as i32;
    let anchor = input.anchor_position(&text) as i32;
    (anchor != cursor).then_some(anchor - cursor..0)
}

/// vuna patch: delivers an input method's pre-edit (winit's `Ime::Preedit`) to `window`; when it
/// starts a composition in a `TextInput` that has a selection, the selection is deleted first.
/// Public for vuna's tests, which drive it through the testing backend.
#[doc(hidden)]
pub fn dispatch_ime_preedit(
    window: &corelib::api::Window,
    text: SharedString,
    selection: Option<(usize, usize)>,
) {
    // An empty pre-edit starts (Windows) or cancels (macOS, IBus) a composition: nothing to
    // replace yet, and a cancel must not take more text away.
    let replacement_range =
        if text.is_empty() { None } else { selection_replaced_by_composition(window) };
    window.dispatch_event(WindowEvent::internal(InternalKeyEvent {
        event_type: KeyEventType::UpdateComposition,
        preedit_text: text,
        preedit_selection: selection.map(|(start, end)| start as i32..end as i32),
        replacement_range,
        ..Default::default()
    }));
}

/// vuna patch: delivers an input method's commit (winit's `Ime::Commit`) to `window`, as the
/// backend always did. Public for vuna's tests.
#[doc(hidden)]
pub fn dispatch_ime_commit(window: &corelib::api::Window, text: SharedString) {
    let mut key_event = KeyEvent::default();
    key_event.text = text;
    window.dispatch_event(WindowEvent::internal(InternalKeyEvent {
        event_type: KeyEventType::CommitComposition,
        key_event,
        ..Default::default()
    }));
}
