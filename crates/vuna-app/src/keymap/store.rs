//! The keymap: the default keys of every action with the user's changes laid over them, the
//! index that turns a key into actions, and `keymap.json` (D-102).
//!
//! The file holds only what differs from the defaults:
//!
//! ```json
//! { "version": 1, "bindings": { "mute": ["N"], "play-pause": [] } }
//! ```
//!
//! An action that is not listed has its default keys. A list replaces them (all of them, so a
//! list that leaves a default key out turns that key off for the action), and an empty list
//! turns the action off. Actions and entries this version does not know are kept as they are
//! and written back, so a newer or hand-edited file survives a round trip.

use super::action::{Action, Ctx, Family, Row};
use super::chord::{Key, KeyChord, Mods};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};

pub const VERSION: u64 = 1;

/// What the user set for one action id.
#[derive(Clone, Debug, PartialEq)]
enum Slot {
    /// The keys, and entries that did not parse (kept for the file, never used).
    List {
        chords: Vec<KeyChord>,
        junk: Vec<Value>,
    },
    /// Not a list: kept as it is, and the action has its default keys.
    Other(Value),
}

#[derive(Clone, Debug)]
pub struct Keymap {
    mac: bool,
    overrides: BTreeMap<String, Slot>,
    /// Top-level fields of the file this version does not know.
    extra: Map<String, Value>,
    by_chord: HashMap<KeyChord, Vec<Action>>,
    by_action: HashMap<Action, Vec<KeyChord>>,
}

/// Why a chord cannot be given to an action.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reserved {
    /// Esc closes the frontmost thing.
    Esc,
    /// Enter and Tab (and Shift+Tab) work the focus.
    Focus,
    /// Backspace and Delete edit text.
    Edit,
    /// The system takes it before the app sees it.
    System,
}

/// The chords no action may have. Esc, Enter and Tab are the layered closing and the focus
/// movement of every field and menu; the rest belong to the operating system or to text fields.
pub fn reserved(chord: KeyChord, mac: bool) -> Option<Reserved> {
    let Mods { cmd, alt, shift } = chord.mods;
    match chord.key {
        Key::Esc => Some(Reserved::Esc),
        Key::Enter if !cmd && !alt => Some(Reserved::Focus),
        Key::Tab if !cmd && !alt => Some(Reserved::Focus),
        Key::Backspace | Key::Delete if !cmd && !alt && !shift => Some(Reserved::Edit),
        // Ctrl+Alt+Delete
        Key::Delete if cmd && alt => Some(Reserved::System),
        Key::F(4) if alt && !cmd => Some(Reserved::System),
        Key::Tab if alt => Some(Reserved::System),
        Key::Space if alt && !cmd && !shift => Some(Reserved::System),
        Key::Char('q' | 'h' | 'm') if mac && cmd && !alt && !shift => Some(Reserved::System),
        Key::Space if mac && cmd && !alt => Some(Reserved::System),
        _ => None,
    }
}

impl Keymap {
    pub fn new(mac: bool) -> Keymap {
        let mut k = Keymap {
            mac,
            overrides: BTreeMap::new(),
            extra: Map::new(),
            by_chord: HashMap::new(),
            by_action: HashMap::new(),
        };
        k.rebuild();
        k
    }

    pub fn mac(&self) -> bool {
        self.mac
    }

    /// Reads a `keymap.json`. Anything unreadable gives the defaults (`Err` says why, so the
    /// caller can keep the file aside instead of writing over it).
    pub fn from_json(text: &str, mac: bool) -> Result<Keymap, String> {
        let value: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let Value::Object(mut top) = value else {
            return Err("the file is not a JSON object".into());
        };
        let mut k = Keymap::new(mac);
        top.remove("version");
        if let Some(Value::Object(bindings)) = top.remove("bindings") {
            for (id, v) in bindings {
                match v {
                    Value::Null => {}
                    Value::String(s) if s == "default" => {}
                    Value::Array(items) => {
                        let mut chords = Vec::new();
                        let mut junk = Vec::new();
                        for item in items {
                            match item.as_str().and_then(|s| s.parse::<KeyChord>().ok()) {
                                Some(c) if !chords.contains(&c) => chords.push(c),
                                Some(_) => {}
                                None => junk.push(item),
                            }
                        }
                        k.overrides.insert(id, Slot::List { chords, junk });
                    }
                    other => {
                        k.overrides.insert(id, Slot::Other(other));
                    }
                }
            }
        }
        k.extra = top;
        k.drop_redundant();
        k.keep_users_keys_from_new_actions();
        k.rebuild();
        Ok(k)
    }

    pub fn to_json(&self) -> String {
        let mut bindings = Map::new();
        for (id, slot) in &self.overrides {
            let v = match slot {
                Slot::List { chords, junk } => Value::Array(
                    chords
                        .iter()
                        .map(|c| Value::String(c.to_string()))
                        .chain(junk.iter().cloned())
                        .collect(),
                ),
                Slot::Other(v) => v.clone(),
            };
            bindings.insert(id.clone(), v);
        }
        let mut top = Map::new();
        top.insert("version".into(), Value::from(VERSION));
        top.insert("bindings".into(), Value::Object(bindings));
        for (k, v) in &self.extra {
            top.insert(k.clone(), v.clone());
        }
        let mut text = serde_json::to_string_pretty(&Value::Object(top)).unwrap_or_default();
        text.push('\n');
        text
    }

    /// A key the user gave an action of their own before a newer vuna gave it to a new action by
    /// default (I: the photo's info, now the mini player's) stays the user's: the new action
    /// does without it until the user gives it one.
    fn keep_users_keys_from_new_actions(&mut self) {
        let mac = self.mac;
        for new in [Action::MiniPlayer, Action::Theater] {
            if self.overrides.contains_key(new.as_str()) {
                continue;
            }
            let taken: Vec<KeyChord> = self
                .overrides
                .iter()
                .filter_map(|(id, slot)| match (id.parse::<Action>(), slot) {
                    (Ok(a), Slot::List { chords, .. })
                        if a != new && a.scope().overlaps(new.scope()) =>
                    {
                        Some(chords.clone())
                    }
                    _ => None,
                })
                .flatten()
                .collect();
            let defaults = new.defaults(mac);
            if defaults.iter().any(|c| taken.contains(c)) {
                let kept: Vec<KeyChord> = defaults
                    .into_iter()
                    .filter(|c| !taken.contains(c))
                    .collect();
                self.overrides.insert(
                    new.as_str().to_owned(),
                    Slot::List {
                        chords: kept,
                        junk: Vec::new(),
                    },
                );
            }
        }
    }

    /// Overrides that say what the defaults already say are not kept.
    fn drop_redundant(&mut self) {
        let mac = self.mac;
        self.overrides
            .retain(|id, slot| match (id.parse::<Action>(), &*slot) {
                (Ok(a), Slot::List { chords, junk }) if junk.is_empty() => {
                    *chords != a.defaults(mac)
                }
                _ => true,
            });
    }

    fn rebuild(&mut self) {
        self.by_chord.clear();
        self.by_action.clear();
        for a in Action::ALL {
            let chords = self.compute(*a);
            self.by_action.insert(*a, chords);
        }
        // Candidates in the order they are tried: by `Scope::priority`, then by position in the
        // list.
        for a in Action::ALL {
            for c in &self.by_action[a] {
                self.by_chord.entry(*c).or_default().push(*a);
            }
        }
        for candidates in self.by_chord.values_mut() {
            candidates.sort_by_key(|a| a.scope().priority());
        }
    }

    fn compute(&self, a: Action) -> Vec<KeyChord> {
        match self.overrides.get(a.as_str()) {
            Some(Slot::List { chords, junk }) if !(chords.is_empty() && !junk.is_empty()) => {
                chords.clone()
            }
            _ => a.defaults(self.mac),
        }
    }

    /// The keys that run `action` now.
    pub fn chords(&self, action: Action) -> &[KeyChord] {
        self.by_action.get(&action).map_or(&[], Vec::as_slice)
    }

    /// The actions this key is bound to, in the order they are tried.
    pub fn lookup(&self, chord: &KeyChord) -> &[Action] {
        self.by_chord.get(chord).map_or(&[], Vec::as_slice)
    }

    /// The action this key runs with `ctx` in front: the first candidate that applies, the
    /// page's, the photo's and the global ones before a video's and a video's before the
    /// sequence's (`Scope::priority`).
    pub fn resolve(&self, chord: &KeyChord, ctx: &Ctx) -> Option<Action> {
        self.lookup(chord).iter().copied().find(|a| a.applies(ctx))
    }

    pub fn is_off(&self, action: Action) -> bool {
        self.chords(action).is_empty()
    }

    /// Whether the action's keys differ from its defaults.
    pub fn is_changed(&self, action: Action) -> bool {
        self.chords(action) != action.defaults(self.mac).as_slice()
    }

    /// Whether anything of this row differs from the defaults.
    pub fn row_changed(&self, row: Row) -> bool {
        row.actions().into_iter().any(|a| self.is_changed(a))
    }

    pub fn any_changed(&self) -> bool {
        Action::ALL.iter().any(|a| self.is_changed(*a))
    }

    /// What the first key of `action` reads as, or nothing when it is off.
    pub fn label(&self, action: Action) -> String {
        self.chords(action)
            .first()
            .map(|c| c.label(self.mac))
            .unwrap_or_default()
    }

    pub fn label_compact(&self, action: Action) -> String {
        self.chords(action)
            .first()
            .map(|c| c.label_compact(self.mac))
            .unwrap_or_default()
    }

    /// Sets the keys of `action`. Keys equal to the defaults, in order, remove the override.
    pub fn set_chords(&mut self, action: Action, chords: Vec<KeyChord>) {
        let mut unique = Vec::new();
        for c in chords {
            if !unique.contains(&c) {
                unique.push(c);
            }
        }
        let id = action.as_str().to_string();
        if unique == action.defaults(self.mac) {
            self.overrides.remove(&id);
        } else {
            let junk = match self.overrides.get(&id) {
                Some(Slot::List { junk, .. }) => junk.clone(),
                _ => Vec::new(),
            };
            self.overrides.insert(
                id,
                Slot::List {
                    chords: unique,
                    junk,
                },
            );
        }
        self.rebuild();
    }

    /// Another key for `action`, after its present ones.
    pub fn add(&mut self, action: Action, chord: KeyChord) {
        let mut chords = self.chords(action).to_vec();
        chords.push(chord);
        self.set_chords(action, chords);
    }

    /// Replaces its `index`-th key.
    pub fn replace(&mut self, action: Action, index: usize, chord: KeyChord) {
        let mut chords = self.chords(action).to_vec();
        if index < chords.len() {
            chords[index] = chord;
        } else {
            chords.push(chord);
        }
        self.set_chords(action, chords);
    }

    /// Turns its `index`-th key off. The last one makes the action off.
    pub fn remove(&mut self, action: Action, index: usize) {
        let mut chords = self.chords(action).to_vec();
        if index < chords.len() {
            chords.remove(index);
            self.set_chords(action, chords);
        }
    }

    pub fn reset(&mut self, action: Action) {
        self.overrides.remove(action.as_str());
        self.rebuild();
    }

    /// The reset button of a row: the action's own keys again, taken from any action that has
    /// them now (as a swap would), so no key ends up with two actions.
    pub fn restore(&mut self, action: Action) {
        self.reset(action);
        for chord in action.defaults(self.mac) {
            for other in self.conflicts(action, &chord) {
                let kept: Vec<KeyChord> = self
                    .chords(other)
                    .iter()
                    .copied()
                    .filter(|c| *c != chord)
                    .collect();
                self.set_chords(other, kept);
            }
        }
    }

    /// Every row of the sheet back to its defaults. Entries this version does not know stay.
    pub fn reset_all(&mut self) {
        self.overrides.retain(|id, _| id.parse::<Action>().is_err());
        self.rebuild();
    }

    /// The other actions that `chord` would compete with if `action` had it: same key, scopes
    /// that overlap.
    pub fn conflicts(&self, action: Action, chord: &KeyChord) -> Vec<Action> {
        self.lookup(chord)
            .iter()
            .copied()
            .filter(|other| *other != action && other.scope().overlaps(action.scope()))
            .collect()
    }

    /// Gives `chord` to `action` (as its `index`-th key, or after the others) and takes it from
    /// the actions it competed with.
    pub fn assign(&mut self, action: Action, index: Option<usize>, chord: KeyChord) {
        for other in self.conflicts(action, &chord) {
            let kept: Vec<KeyChord> = self
                .chords(other)
                .iter()
                .copied()
                .filter(|c| *c != chord)
                .collect();
            self.set_chords(other, kept);
        }
        match index {
            Some(i) => self.replace(action, i, chord),
            None => self.add(action, chord),
        }
    }

    /// The label of a row's keys for the sheet: one chip per key, and for a family a summary.
    pub fn chips(&self, row: Row) -> Vec<String> {
        match row {
            Row::Action(a) => self.chords(a).iter().map(|c| c.label(self.mac)).collect(),
            Row::Family(f) => self.family_chips(f),
        }
    }

    fn family_chips(&self, f: Family) -> Vec<String> {
        let members = f.members();
        if members.iter().all(|a| !self.is_changed(*a))
            && let (Some(first), Some(last)) = (
                members.first().and_then(|a| self.chords(*a).first()),
                members.last().and_then(|a| self.chords(*a).first()),
            )
        {
            // `0 – 9`, `Ctrl + 1 – 9`: the last key's own part after the dash.
            return vec![format!("{} – {}", first.label(self.mac), last.key_label())];
        }
        members
            .iter()
            .flat_map(|a| self.chords(*a).iter().map(|c| c.label(self.mac)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(s: &str) -> KeyChord {
        s.parse().unwrap()
    }

    fn map() -> Keymap {
        Keymap::new(false)
    }

    #[test]
    fn a_key_the_user_gave_another_action_is_not_taken_by_a_new_default() {
        // A settings file from before the mini player gave I to the photo's info.
        let k =
            Keymap::from_json(r#"{"version":1,"bindings":{"photo-info":["I"]}}"#, false).unwrap();
        assert_eq!(k.chords(Action::PhotoInfo), &[chord("I")]);
        assert!(k.chords(Action::MiniPlayer).is_empty());
        // Without that, I is the mini player's.
        let plain = Keymap::from_json(r#"{"version":1,"bindings":{}}"#, false).unwrap();
        assert_eq!(plain.chords(Action::MiniPlayer), &[chord("I")]);
    }

    const PLAYING: Ctx = Ctx {
        has_media: true,
        photo: false,
        sequence: false,
        showing_home: false,
        page_history: false,
        folder_up: false,
        editing: false,
        play: false,
    };
    const PAGE: Ctx = Ctx {
        has_media: false,
        photo: false,
        sequence: false,
        showing_home: true,
        page_history: true,
        folder_up: false,
        editing: false,
        play: false,
    };

    #[test]
    fn defaults_have_no_conflicts_inside_a_scope() {
        for mac in [false, true] {
            let m = Keymap::new(mac);
            for a in Action::ALL {
                for c in m.chords(*a) {
                    assert!(
                        m.conflicts(*a, c).is_empty(),
                        "{a:?} {c} conflicts with {:?} (mac {mac})",
                        m.conflicts(*a, c)
                    );
                    assert_eq!(reserved(*c, mac), None, "{a:?} {c} is reserved");
                }
            }
        }
    }

    #[test]
    fn the_same_key_serves_two_scopes() {
        // Alt+Left goes back on a page and, on a Mac, to the previous chapter in a video.
        let m = Keymap::new(true);
        let alt_left = chord("Alt+Left");
        assert_eq!(
            m.lookup(&alt_left),
            [Action::HistoryBack, Action::ChapterPrev]
        );
        assert_eq!(m.resolve(&alt_left, &PAGE), Some(Action::HistoryBack));
        assert_eq!(m.resolve(&alt_left, &PLAYING), Some(Action::ChapterPrev));
        // Not on Linux: there the chapter keys are Ctrl+arrows.
        let linux = map();
        assert_eq!(linux.resolve(&alt_left, &PLAYING), None);
        assert_eq!(
            linux.resolve(&chord("Mod+Left"), &PLAYING),
            Some(Action::ChapterPrev)
        );
    }

    #[test]
    fn context_filters_the_candidates() {
        let m = map();
        assert_eq!(m.resolve(&chord("K"), &PLAYING), Some(Action::PlayPause));
        assert_eq!(m.resolve(&chord("K"), &PAGE), None);
        assert_eq!(m.resolve(&chord("Mod+T"), &PAGE), Some(Action::NewTab));
        assert_eq!(m.resolve(&chord("Mod+T"), &PLAYING), Some(Action::NewTab));
        assert_eq!(m.resolve(&chord("Alt+Up"), &PAGE), None);
        let folder = Ctx {
            folder_up: true,
            ..PAGE
        };
        assert_eq!(m.resolve(&chord("Alt+Up"), &folder), Some(Action::FolderUp));
    }

    #[test]
    fn overrides_replace_add_and_turn_off() {
        let mut m = map();
        assert!(!m.any_changed());
        // Replaced.
        m.replace(Action::PlayPause, 1, chord("P"));
        assert_eq!(m.chords(Action::PlayPause), [chord("K"), chord("P")]);
        assert!(m.is_changed(Action::PlayPause));
        assert_eq!(m.resolve(&chord("Space"), &PLAYING), None);
        assert_eq!(m.resolve(&chord("P"), &PLAYING), Some(Action::PlayPause));
        // Added.
        m.add(Action::Mute, chord("N"));
        assert_eq!(m.chords(Action::Mute), [chord("M"), chord("N")]);
        assert_eq!(m.resolve(&chord("N"), &PLAYING), Some(Action::Mute));
        // Turned off, key by key.
        m.remove(Action::Mute, 0);
        assert_eq!(m.resolve(&chord("M"), &PLAYING), None);
        m.remove(Action::Mute, 0);
        assert!(m.is_off(Action::Mute));
        assert!(m.is_changed(Action::Mute));
        assert_eq!(m.label(Action::Mute), "");
        // Reset one.
        m.reset(Action::Mute);
        assert_eq!(m.chords(Action::Mute), [chord("M")]);
        assert!(!m.is_changed(Action::Mute));
        assert!(m.is_changed(Action::PlayPause));
        // Reset all.
        m.reset_all();
        assert!(!m.any_changed());
        assert_eq!(
            m.resolve(&chord("Space"), &PLAYING),
            Some(Action::PlayPause)
        );
    }

    #[test]
    fn setting_the_defaults_back_removes_the_override() {
        let mut m = map();
        m.set_chords(Action::Mute, vec![chord("N")]);
        assert!(m.to_json().contains("\"mute\""));
        m.set_chords(Action::Mute, vec![chord("M")]);
        assert!(!m.to_json().contains("\"mute\""));
        // The order of the defaults matters to the first key shown.
        m.set_chords(Action::PlayPause, vec![chord("Space"), chord("K")]);
        assert!(m.is_changed(Action::PlayPause));
        assert_eq!(m.label(Action::PlayPause), "Space");
    }

    #[test]
    fn conflicts_are_per_context() {
        let m = map();
        // k plays in the player; giving it to Mute competes with PlayPause only.
        assert_eq!(m.conflicts(Action::Mute, &chord("K")), [Action::PlayPause]);
        // A global action competes with everything on that key.
        assert_eq!(
            m.conflicts(Action::NewTab, &chord("K")),
            [Action::PhotoSlideshow, Action::PlayPause]
        );
        // A photo's keys and a video's never compete, so they may share a key.
        assert_eq!(m.conflicts(Action::PhotoSlideshow, &chord("K")), []);
        assert!(m.conflicts(Action::PhotoNext, &chord("L")).is_empty());
        // A page-only action and a player-only one do not compete.
        assert!(m.conflicts(Action::FolderUp, &chord("K")).is_empty());
        assert!(m.conflicts(Action::PlayPause, &chord("Alt+Up")).is_empty());
        // The action's own key is not a conflict.
        assert!(m.conflicts(Action::PlayPause, &chord("K")).is_empty());
        // Two keys of the same family still compete with the digit rows.
        assert_eq!(
            m.conflicts(Action::Mute, &chord("5")),
            [Action::SeekPercent5]
        );
    }

    #[test]
    fn swapping_takes_the_key_from_the_other_action() {
        let mut m = map();
        m.assign(Action::Mute, None, chord("K"));
        assert_eq!(m.chords(Action::Mute), [chord("M"), chord("K")]);
        assert_eq!(m.chords(Action::PlayPause), [chord("Space")]);
        assert_eq!(m.resolve(&chord("K"), &PLAYING), Some(Action::Mute));
        // The only key of an action: it ends up off.
        m.assign(Action::PlayPause, Some(0), chord("M"));
        assert_eq!(m.chords(Action::PlayPause), [chord("M")]);
        assert_eq!(m.chords(Action::Mute), [chord("K")]);
        m.assign(Action::Settings, None, chord("Mod+K"));
        assert!(m.is_off(Action::CommandPalette));
    }

    #[test]
    fn restoring_an_action_takes_its_keys_back_from_whoever_has_them() {
        let mut m = map();
        m.assign(Action::Mute, None, chord("K"));
        assert_eq!(m.chords(Action::PlayPause), [chord("Space")]);
        m.restore(Action::PlayPause);
        assert_eq!(m.chords(Action::PlayPause), [chord("K"), chord("Space")]);
        assert_eq!(m.chords(Action::Mute), [chord("M")]);
        assert!(!m.any_changed());
        // A digit taken by another action comes back with the whole family.
        m.assign(Action::Mute, None, chord("5"));
        for member in Family::SeekPercent.members() {
            m.restore(member);
        }
        assert_eq!(m.chords(Action::SeekPercent5), [chord("5")]);
        assert_eq!(m.chords(Action::Mute), [chord("M")]);
        assert!(!m.any_changed());
        // Nothing else is touched.
        m.set_chords(Action::SpeedUp, vec![chord("U")]);
        m.restore(Action::Mute);
        assert_eq!(m.chords(Action::SpeedUp), [chord("U")]);
    }

    #[test]
    fn a_digit_taken_over_leaves_a_hole_in_the_family() {
        let mut m = map();
        m.assign(Action::Mute, None, chord("5"));
        assert!(m.chords(Action::SeekPercent5).is_empty());
        assert_eq!(m.chords(Action::Mute), [chord("M"), chord("5")]);
        assert!(m.row_changed(Row::Family(Family::SeekPercent)));
        m.reset(Action::SeekPercent5);
        assert_eq!(m.chords(Action::SeekPercent5), [chord("5")]);
    }

    #[test]
    fn json_round_trip_and_format() {
        let mut m = map();
        m.set_chords(Action::Mute, vec![chord("N")]);
        m.set_chords(Action::PlayPause, vec![]);
        m.set_chords(
            Action::SeekForward5,
            vec![chord("Right"), chord("Mod+Alt+F5")],
        );
        let text = m.to_json();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(v["bindings"]["mute"], serde_json::json!(["N"]));
        assert_eq!(v["bindings"]["play-pause"], serde_json::json!([]));
        assert_eq!(
            v["bindings"]["seek-forward-5"],
            serde_json::json!(["Right", "Mod+Alt+F5"])
        );
        let back = Keymap::from_json(&text, false).unwrap();
        for a in Action::ALL {
            assert_eq!(back.chords(*a), m.chords(*a), "{a:?}");
        }
        assert_eq!(back.to_json(), text);
    }

    #[test]
    fn unknown_things_survive_and_bad_entries_do_not_break() {
        let text = r#"{
            "version": 7,
            "future": {"a": 1},
            "bindings": {
                "mute": ["N", "Hyper+Q", 5],
                "from-the-future": ["Mod+Q", "Banana"],
                "play-pause": "default",
                "speed-up": 3,
                "volume-up": ["Nonsense"],
                "frame-back": null
            }
        }"#;
        let m = Keymap::from_json(text, false).unwrap();
        assert_eq!(m.chords(Action::Mute), [chord("N")]);
        // Only unparsable entries: not a reason to turn the action off.
        assert_eq!(m.chords(Action::VolumeUp), [chord("Up")]);
        assert_eq!(m.chords(Action::PlayPause), [chord("K"), chord("Space")]);
        assert_eq!(m.chords(Action::SpeedUp), [chord(">")]);
        assert_eq!(m.chords(Action::FrameBack), [chord(",")]);
        let out: Value = serde_json::from_str(&m.to_json()).unwrap();
        assert_eq!(out["future"], serde_json::json!({"a": 1}));
        assert_eq!(out["version"], 1);
        assert_eq!(
            out["bindings"]["from-the-future"],
            serde_json::json!(["Mod+Q", "Banana"])
        );
        assert_eq!(
            out["bindings"]["mute"],
            serde_json::json!(["N", "Hyper+Q", 5])
        );
        assert_eq!(out["bindings"]["speed-up"], serde_json::json!(3));
        assert_eq!(
            out["bindings"]["volume-up"],
            serde_json::json!(["Nonsense"])
        );
        // Reset all leaves what it does not understand alone.
        let mut m = m;
        m.reset_all();
        let out: Value = serde_json::from_str(&m.to_json()).unwrap();
        assert!(out["bindings"].get("mute").is_none());
        assert!(out["bindings"].get("from-the-future").is_some());
    }

    #[test]
    fn broken_files_are_errors_not_panics() {
        assert!(Keymap::from_json("", false).is_err());
        assert!(Keymap::from_json("[1,2]", false).is_err());
        assert!(Keymap::from_json("{\"bindings\": 5}", false).is_ok());
        assert!(Keymap::from_json("{", false).is_err());
    }

    #[test]
    fn an_override_equal_to_the_defaults_is_dropped_on_load() {
        let m = Keymap::from_json(r#"{"bindings":{"mute":["M"]}}"#, false).unwrap();
        assert!(!m.any_changed());
        assert!(!m.to_json().contains("mute"));
    }

    #[test]
    fn reserved_chords() {
        for s in [
            "Esc",
            "Mod+Esc",
            "Shift+Esc",
            "Enter",
            "Tab",
            "Shift+Tab",
            "Backspace",
            "Delete",
            "Alt+F4",
            "Mod+Alt+Delete",
            "Alt+Tab",
        ] {
            assert!(reserved(chord(s), false).is_some(), "{s}");
        }
        for s in ["Mod+Q", "Mod+H", "Mod+M", "Mod+Space"] {
            assert_eq!(reserved(chord(s), true), Some(Reserved::System), "{s}");
            assert_eq!(reserved(chord(s), false), None, "{s}");
        }
        for s in [
            "Space",
            "Mod+Tab",
            "Mod+Shift+Tab",
            "K",
            "Mod+Enter",
            "F11",
            "Shift+Delete",
        ] {
            assert_eq!(reserved(chord(s), false), None, "{s}");
        }
    }

    #[test]
    fn chips_show_the_keys_and_summarise_the_digits() {
        let m = map();
        assert_eq!(m.chips(Row::Action(Action::PlayPause)), ["K", "Space"]);
        assert_eq!(m.chips(Row::Family(Family::SeekPercent)), ["0 – 9"]);
        assert_eq!(m.chips(Row::Family(Family::GoTab)), ["Ctrl + 1 – 9"]);
        let mac = Keymap::new(true);
        assert_eq!(mac.chips(Row::Family(Family::GoTab)), ["⌘1 – 9"]);
        let mut m = m;
        m.assign(Action::Mute, None, chord("5"));
        assert_eq!(
            m.chips(Row::Family(Family::SeekPercent)),
            ["0", "1", "2", "3", "4", "6", "7", "8", "9"]
        );
    }
}
