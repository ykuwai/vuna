//! The shortcut sheet's side in Rust (D-102): the rows it lists, the capture of a pressed key,
//! the conflicts, and what happens to every window when the keymap changes.
//!
//! The sheet (`ui/shortcuts.slint`) draws the rows handed to `ShortcutState` and reports
//! clicks. The keymap itself, its file and the rules about which keys may go where are in
//! `keymap`; this file is the glue that keeps the two in step.

use super::App;
use crate::keymap::{self, Action, Family, Group, KeyChord, Keymap, Reserved, Row};
use crate::{AppWindow, ShortcutRow, ShortcutState};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::collections::HashMap;

/// The action waiting for its next key press, and which of its keys the press replaces
/// (`None` adds one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capture {
    action: Action,
    slot: Option<usize>,
}

/// A pressed key that was not applied, shown on the row until the user decides.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Pending {
    /// Other actions have the key; swapping takes it from them.
    Taken(Vec<Action>),
    /// The key cannot be used; the index is the reason's place in `ShortcutState.reasons`.
    Refused(usize),
}

#[derive(Default)]
pub struct KeyEdit {
    capture: Option<Capture>,
    pending: Option<(Capture, KeyChord, Pending)>,
}

/// What a pressed key comes to for the action waiting for it.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// It is the key the action already has there.
    Unchanged,
    Assign,
    Taken(Vec<Action>),
    Refused(usize),
}

/// The place of a reserved key's reason in the sheet's list of reasons.
fn reason_of(r: Reserved) -> usize {
    match r {
        Reserved::Esc => 0,
        Reserved::Focus => 1,
        Reserved::Edit => 2,
        Reserved::System => 3,
    }
}

/// The reason for the Super key, which cannot be captured outside macOS.
const REASON_SUPER: usize = 4;

/// Decides what to do with `chord` pressed for `action` (replacing its key at `slot`, or adding
/// one): refuse it, leave things as they are, take it from a competing action, or just set it.
pub fn judge(map: &Keymap, action: Action, slot: Option<usize>, chord: KeyChord) -> Verdict {
    if let Some(r) = keymap::reserved(chord, map.mac()) {
        return Verdict::Refused(reason_of(r));
    }
    let have = map.chords(action);
    let same = match slot {
        Some(i) => have.get(i) == Some(&chord),
        None => have.contains(&chord),
    };
    if same {
        return Verdict::Unchanged;
    }
    let others = map.conflicts(action, &chord);
    if others.is_empty() {
        Verdict::Assign
    } else {
        Verdict::Taken(others)
    }
}

/// Whether a row shows for what is typed in the filter: its name (in the UI's language), its id
/// in English, or one of its keys.
pub fn row_matches(filter: &str, label: &str, id: &str, chips: &[String]) -> bool {
    let q = filter.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    label.to_lowercase().contains(&q)
        || id.replace('-', " ").contains(&q)
        || chips.iter().any(|c| c.to_lowercase().contains(&q))
}

impl App {
    /// Settings on the keyboard shortcuts category.
    pub fn show_shortcut_settings(&self) {
        let ui = self.ui();
        ui.set_prefs_category("shortcuts".into());
        ui.set_prefs_open(true);
    }

    pub fn shortcut_capturing(&self) -> bool {
        self.key_edit.capture.is_some()
    }

    /// A pressed key is waiting on the sheet for the user's answer (taken, or refused).
    pub fn shortcut_pending(&self) -> bool {
        self.key_edit.pending.is_some()
    }

    /// Opens Settings on the keyboard shortcuts category, which is the editor (the palette, the
    /// action of the same name, the pencil of the `?` sheet). The category turns edit mode on
    /// itself once it shows.
    pub fn open_shortcut_editor(&mut self) {
        self.key_edit = KeyEdit::default();
        self.refresh_shortcuts();
        self.ui().set_shortcuts_open(false);
        self.show_shortcut_settings();
    }

    /// The keymap changed (here or in another window): every window shows the new keys in its
    /// tips and in its sheet at once.
    fn keymap_changed(&mut self) {
        crate::windows::each_ui(keymap::publish_hints);
        crate::menubar::keymap_changed();
        crate::windows::each_other_app(|app| app.refresh_shortcuts());
        self.refresh_shortcuts();
    }

    /// A click on a key (`slot`) or on the + of the row of `id`: the next key pressed goes there.
    pub fn shortcut_begin(&mut self, id: &str, slot: Option<usize>) {
        let Ok(action) = id.parse::<Action>() else {
            return;
        };
        if !action.rebindable() {
            return;
        }
        self.key_edit = KeyEdit {
            capture: Some(Capture { action, slot }),
            pending: None,
        };
        // The keys must reach `keys::handle`, not a field or a button of the sheet.
        self.ui().invoke_focus_keys();
        self.refresh_shortcuts();
    }

    /// The sheet closed: no edit is pending, and the list is whole again for the next opening.
    pub fn shortcut_closed(&mut self) {
        self.key_edit = KeyEdit::default();
        self.refresh_shortcuts();
        // The filter that had the keyboard is gone (another category of Settings came up): the
        // keys go back to the window, so Esc and the shortcuts still work.
        self.ui().invoke_focus_keys();
    }

    /// Esc, the row's cancel button, or the end of a message: nothing is waited for any more.
    pub fn shortcut_cancel(&mut self) {
        self.key_edit = KeyEdit::default();
        self.refresh_shortcuts();
        self.refocus_filter();
    }

    fn refocus_filter(&self) {
        let ui = self.ui();
        let st = ui.global::<ShortcutState>();
        st.set_focus_serial(st.get_focus_serial() + 1);
    }

    /// A key pressed while one is awaited. Always true: nothing else may act on it.
    pub fn capture_key(
        &mut self,
        text: &str,
        ctrl: bool,
        shift: bool,
        alt: bool,
        meta: bool,
    ) -> bool {
        let Some(capture) = self.key_edit.capture else {
            return false;
        };
        if keymap::is_escape(text) {
            self.shortcut_cancel();
            return true;
        }
        if keymap::is_modifier_only(text) {
            return true;
        }
        // On macOS the physical Control key counts as Mod, as in every shortcut.
        let super_key = meta && !keymap::MAC;
        let Some(chord) =
            KeyChord::from_event(text, ctrl, shift, alt, meta && keymap::MAC, keymap::MAC)
        else {
            // Not a key (composed text, a key without a name).
            return true;
        };
        // The Super key held with an ordinary key is no chord of ours.
        if super_key {
            self.key_edit.capture = None;
            self.key_edit.pending = Some((capture, chord, Pending::Refused(REASON_SUPER)));
            self.refresh_shortcuts();
            return true;
        }
        let verdict = keymap::with(|map| judge(map, capture.action, capture.slot, chord));
        self.key_edit.capture = None;
        match verdict {
            Verdict::Unchanged => {
                self.key_edit.pending = None;
                self.refresh_shortcuts();
                self.refocus_filter();
            }
            Verdict::Assign => {
                self.key_edit.pending = None;
                keymap::edit(|map| map.assign(capture.action, capture.slot, chord));
                self.keymap_changed();
                self.refocus_filter();
            }
            Verdict::Taken(others) => {
                self.key_edit.pending = Some((capture, chord, Pending::Taken(others)));
                self.refresh_shortcuts();
            }
            Verdict::Refused(reason) => {
                self.key_edit.pending = Some((capture, chord, Pending::Refused(reason)));
                self.refresh_shortcuts();
            }
        }
        true
    }

    /// "Swap": the pressed key goes to the action and the others lose it.
    pub fn shortcut_swap(&mut self) {
        let Some((capture, chord, Pending::Taken(_))) = self.key_edit.pending.take() else {
            return;
        };
        keymap::edit(|map| map.assign(capture.action, capture.slot, chord));
        self.keymap_changed();
        self.refocus_filter();
    }

    /// The × of a key: the action stops having it (the last one switches the action off).
    pub fn shortcut_remove(&mut self, id: &str, index: usize) {
        if let Ok(action) = id.parse::<Action>() {
            self.key_edit = KeyEdit::default();
            keymap::edit(|map| map.remove(action, index));
            self.keymap_changed();
        }
    }

    /// The reset button of a row: an action, or all the digits of a family.
    pub fn shortcut_reset(&mut self, id: &str) {
        let actions = match id.parse::<Action>() {
            Ok(action) => vec![action],
            Err(()) => match Family::ALL.iter().find(|f| f.id() == id) {
                Some(family) => family.members(),
                None => return,
            },
        };
        self.key_edit = KeyEdit::default();
        keymap::edit(|map| {
            for action in actions {
                map.restore(action);
            }
        });
        self.keymap_changed();
    }

    pub fn shortcut_reset_all(&mut self) {
        self.key_edit = KeyEdit::default();
        keymap::edit(Keymap::reset_all);
        self.keymap_changed();
    }

    /// Fills the sheet of this window from the keymap, the filter and what is pending.
    pub fn refresh_shortcuts(&self) {
        let ui = self.ui();
        let st = ui.global::<ShortcutState>();
        st.set_any_changed(keymap::with(Keymap::any_changed));
        let rows = self.shortcut_rows(&ui);
        publish_rows(&ui, rows);
    }

    fn shortcut_rows(&self, ui: &AppWindow) -> Vec<ShortcutRow> {
        let st = ui.global::<ShortcutState>();
        let names: HashMap<String, String> = st
            .get_names()
            .iter()
            .map(|n| (n.id.to_string(), n.label.to_string()))
            .collect();
        let groups: Vec<String> = st.get_groups().iter().map(|g| g.to_string()).collect();
        let reasons: Vec<String> = st.get_reasons().iter().map(|g| g.to_string()).collect();
        let filter = st.get_filter().to_string();
        let name_of = |a: Action| -> String {
            let id = a.family().map_or(a.as_str(), Family::id);
            names.get(id).cloned().unwrap_or_else(|| id.to_string())
        };
        let chips_model = |chips: &[String]| -> ModelRc<SharedString> {
            ModelRc::new(VecModel::from(
                chips
                    .iter()
                    .map(|c| SharedString::from(c.as_str()))
                    .collect::<Vec<_>>(),
            ))
        };
        let heading = |label: &str| ShortcutRow {
            id: SharedString::new(),
            label: label.into(),
            heading: true,
            chips: ModelRc::default(),
            changed: false,
            off: false,
            editable: false,
            state: 0,
            slot: -1,
            chord: SharedString::new(),
            note: SharedString::new(),
            fixed: SharedString::new(),
        };

        let mut out = Vec::new();
        keymap::with(|map| {
            for group in Group::ALL {
                let mut rows = Vec::new();
                for row in keymap::rows().into_iter().filter(|r| r.group() == group) {
                    let id = row.id();
                    let label = names.get(id).cloned().unwrap_or_else(|| id.to_string());
                    let chips = map.chips(row);
                    let fixed = match row {
                        Row::Action(a) => a.fixed_keys().unwrap_or_default(),
                        _ => "",
                    };
                    let searchable: Vec<String> = chips
                        .iter()
                        .cloned()
                        .chain(Some(fixed.to_string()))
                        .collect();
                    if !row_matches(&filter, &label, id, &searchable) {
                        continue;
                    }
                    let (mut state, mut slot, mut chord, mut note) =
                        (0, -1, String::new(), String::new());
                    if let Row::Action(a) = row {
                        if let Some(c) = self.key_edit.capture.filter(|c| c.action == a) {
                            state = 1;
                            slot = c.slot.map_or(-1, |s| s as i32);
                        } else if let Some((c, key, pending)) = &self.key_edit.pending
                            && c.action == a
                        {
                            chord = key.label(map.mac());
                            match pending {
                                Pending::Taken(others) => {
                                    state = 2;
                                    let mut names: Vec<String> =
                                        others.iter().map(|o| name_of(*o)).collect();
                                    names.dedup();
                                    note = names.join(", ");
                                }
                                Pending::Refused(reason) => {
                                    state = 3;
                                    note = reasons.get(*reason).cloned().unwrap_or_default();
                                }
                            }
                        }
                    }
                    rows.push(ShortcutRow {
                        id: id.into(),
                        label: label.into(),
                        heading: false,
                        // While a key is awaited the row shows that, not its keys.
                        chips: chips_model(if state == 1 { &[] } else { &chips }),
                        changed: map.row_changed(row),
                        // Fixed keys still work when the user gave it none.
                        off: fixed.is_empty() && row.actions().iter().all(|a| map.is_off(*a)),
                        editable: matches!(row, Row::Action(a) if a.rebindable()),
                        state,
                        slot,
                        chord: chord.into(),
                        note: note.into(),
                        fixed: fixed.into(),
                    });
                }
                if !rows.is_empty() {
                    out.push(heading(
                        groups.get(group.index()).map_or("", String::as_str),
                    ));
                    out.append(&mut rows);
                }
            }
        });

        // The keys that cannot be changed.
        let fixed: Vec<ShortcutRow> = st
            .get_fixed()
            .iter()
            .filter(|f| row_matches(&filter, &f.label, "", &[f.keys.to_string()]))
            .map(|f| ShortcutRow {
                id: "fixed".into(),
                label: f.label.clone(),
                heading: false,
                chips: chips_model(&[f.keys.to_string()]),
                changed: false,
                off: false,
                editable: false,
                state: 0,
                slot: -1,
                chord: SharedString::new(),
                note: SharedString::new(),
                fixed: SharedString::new(),
            })
            .collect();
        if !fixed.is_empty() {
            out.push(heading(&st.get_fixed_heading()));
            out.extend(fixed);
        }
        out
    }
}

/// Puts `rows` into the sheet. The same rows in the same places are updated in place, so the
/// list keeps its scroll position while a key is edited.
fn publish_rows(ui: &AppWindow, rows: Vec<ShortcutRow>) {
    let st = ui.global::<ShortcutState>();
    let model = st.get_rows();
    let same_shape = model.row_count() == rows.len()
        && rows.iter().enumerate().all(|(i, r)| {
            model.row_data(i).is_some_and(|old| {
                old.id == r.id && old.heading == r.heading && old.label == r.label
            })
        });
    if same_shape {
        for (i, row) in rows.into_iter().enumerate() {
            model.set_row_data(i, row);
        }
    } else {
        st.set_rows(ModelRc::new(VecModel::from(rows)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(s: &str) -> KeyChord {
        s.parse().unwrap()
    }

    #[test]
    fn a_free_key_is_assigned() {
        let map = Keymap::new(false);
        assert_eq!(judge(&map, Action::Mute, None, chord("N")), Verdict::Assign);
        assert_eq!(
            judge(&map, Action::Mute, Some(0), chord("N")),
            Verdict::Assign
        );
    }

    #[test]
    fn the_key_an_action_already_has_changes_nothing() {
        let map = Keymap::new(false);
        assert_eq!(
            judge(&map, Action::Mute, Some(0), chord("M")),
            Verdict::Unchanged
        );
        assert_eq!(
            judge(&map, Action::Mute, None, chord("M")),
            Verdict::Unchanged
        );
        // Pressing the other key of the same action in a slot is a real change.
        assert_eq!(
            judge(&map, Action::PlayPause, Some(0), chord("Space")),
            Verdict::Assign
        );
    }

    #[test]
    fn a_taken_key_asks_and_names_who_has_it() {
        let map = Keymap::new(false);
        assert_eq!(
            judge(&map, Action::Mute, None, chord("K")),
            Verdict::Taken(vec![Action::PlayPause])
        );
        // Another context: a page-only action and a player-only key do not clash.
        assert_eq!(
            judge(&map, Action::FolderUp, None, chord("K")),
            Verdict::Assign
        );
        // A global action does.
        assert_eq!(
            judge(&map, Action::NewTab, None, chord("K")),
            Verdict::Taken(vec![Action::PhotoSlideshow, Action::PlayPause])
        );
    }

    #[test]
    fn reserved_keys_are_refused_with_a_reason() {
        let map = Keymap::new(false);
        assert_eq!(
            judge(&map, Action::Mute, None, chord("Esc")),
            Verdict::Refused(0)
        );
        assert_eq!(
            judge(&map, Action::Mute, None, chord("Enter")),
            Verdict::Refused(1)
        );
        assert_eq!(
            judge(&map, Action::Mute, None, chord("Tab")),
            Verdict::Refused(1)
        );
        assert_eq!(
            judge(&map, Action::Mute, None, chord("Backspace")),
            Verdict::Refused(2)
        );
        assert_eq!(
            judge(&map, Action::Mute, None, chord("Alt+F4")),
            Verdict::Refused(3)
        );
        let mac = Keymap::new(true);
        assert_eq!(
            judge(&mac, Action::Mute, None, chord("Mod+Q")),
            Verdict::Refused(3)
        );
        assert_eq!(
            judge(&map, Action::Mute, None, chord("Mod+Q")),
            Verdict::Assign
        );
    }

    #[test]
    fn the_filter_matches_names_ids_and_keys() {
        let chips = vec!["k".to_string(), "Space".to_string()];
        assert!(row_matches("", "Play / pause", "play-pause", &chips));
        assert!(row_matches("pause", "Play / pause", "play-pause", &chips));
        assert!(row_matches("PLAY", "再生", "play-pause", &chips));
        assert!(row_matches("space", "再生", "play-pause", &chips));
        assert!(row_matches("再生", "再生・一時停止", "play-pause", &chips));
        assert!(!row_matches("volume", "再生", "play-pause", &chips));
        assert!(row_matches("  k ", "x", "y", &chips));
    }
}
