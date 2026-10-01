//! A key chord: modifiers and one key, in a form that does not depend on the keyboard layout
//! more than the produced character does, and its text form (D-102).
//!
//! Grammar of the text form (what `keymap.json` holds):
//!
//! ```text
//! chord     = { modifier "+" } key
//! modifier  = "Mod" | "Alt" | "Shift"      (Ctrl and Cmd read as Mod, Option as Alt)
//! key       = a name (case does not matter) or a single character
//! ```
//!
//! `Mod` is Ctrl on Windows and Linux and ⌘ on macOS. Names are `Space`, `Enter`, `Tab`, `Esc`,
//! `Backspace`, `Delete`, `Insert`, `Left`, `Right`, `Up`, `Down`, `Home`, `End`, `PageUp`,
//! `PageDown`, `F1` to `F24`, and the punctuation names of `PUNCTUATION` (`Comma`, `Period`,
//! `Slash`, `Less`, `Greater`, `Question`, `Plus`, `Minus`, `Equal` ...). A letter or a digit
//! stands for itself. The canonical text writes the modifiers in the order `Mod+Alt+Shift+`
//! and a letter in capitals (`Mod+Shift+L`).
//!
//! Characters that need Shift to be typed (`?` `<` `>` `+` `_` ...) are matched by the
//! character the keyboard produced, so Shift is not part of such a chord: `Shift+?` and `?`
//! are one chord, on a US and on a Japanese keyboard alike. Shift stays part of the chord for
//! letters, digits and the named keys.

use slint::platform::Key as SlintKey;
use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, PartialOrd, Ord)]
pub struct Mods {
    /// Ctrl on Windows/Linux, ⌘ on macOS.
    pub cmd: bool,
    /// Alt, ⌥ (Option) on macOS.
    pub alt: bool,
    pub shift: bool,
}

impl Mods {
    pub const NONE: Mods = Mods {
        cmd: false,
        alt: false,
        shift: false,
    };
    #[cfg(test)]
    pub const SHIFT: Mods = Mods {
        cmd: false,
        alt: false,
        shift: true,
    };

    pub fn any(self) -> bool {
        self.cmd || self.alt || self.shift
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Key {
    /// A printable character: a letter in lower case, a digit, or the produced symbol.
    Char(char),
    Space,
    Enter,
    Tab,
    Esc,
    Backspace,
    Delete,
    Insert,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    /// F1 to F24.
    F(u8),
}

/// Names of the keys that are not a letter or a digit, and the names of the punctuation
/// characters (so a `+` never has to be told from the separator).
const PUNCTUATION: &[(char, &str)] = &[
    (',', "Comma"),
    ('.', "Period"),
    ('/', "Slash"),
    ('\\', "Backslash"),
    ('<', "Less"),
    ('>', "Greater"),
    ('?', "Question"),
    ('+', "Plus"),
    ('-', "Minus"),
    ('=', "Equal"),
    ('_', "Underscore"),
    (';', "Semicolon"),
    (':', "Colon"),
    ('\'', "Quote"),
    ('"', "DoubleQuote"),
    ('`', "Backquote"),
    ('~', "Tilde"),
    ('[', "BracketLeft"),
    (']', "BracketRight"),
    ('{', "BraceLeft"),
    ('}', "BraceRight"),
    ('!', "Exclam"),
    ('@', "At"),
    ('#', "Hash"),
    ('$', "Dollar"),
    ('%', "Percent"),
    ('^', "Caret"),
    ('&', "Ampersand"),
    ('*', "Asterisk"),
    ('(', "ParenLeft"),
    (')', "ParenRight"),
    ('|', "Bar"),
];

const NAMED: &[(Key, &str)] = &[
    (Key::Space, "Space"),
    (Key::Enter, "Enter"),
    (Key::Tab, "Tab"),
    (Key::Esc, "Esc"),
    (Key::Backspace, "Backspace"),
    (Key::Delete, "Delete"),
    (Key::Insert, "Insert"),
    (Key::Left, "Left"),
    (Key::Right, "Right"),
    (Key::Up, "Up"),
    (Key::Down, "Down"),
    (Key::Home, "Home"),
    (Key::End, "End"),
    (Key::PageUp, "PageUp"),
    (Key::PageDown, "PageDown"),
];

/// What Slint sends for the keys that are not text.
fn slint_named(c: char) -> Option<Key> {
    const TABLE: &[(SlintKey, Key)] = &[
        (SlintKey::Backspace, Key::Backspace),
        (SlintKey::Tab, Key::Tab),
        (SlintKey::Return, Key::Enter),
        (SlintKey::Escape, Key::Esc),
        (SlintKey::Delete, Key::Delete),
        (SlintKey::UpArrow, Key::Up),
        (SlintKey::DownArrow, Key::Down),
        (SlintKey::LeftArrow, Key::Left),
        (SlintKey::RightArrow, Key::Right),
        (SlintKey::Home, Key::Home),
        (SlintKey::End, Key::End),
        (SlintKey::PageUp, Key::PageUp),
        (SlintKey::PageDown, Key::PageDown),
        (SlintKey::Insert, Key::Insert),
    ];
    if let Some((_, k)) = TABLE.iter().find(|(s, _)| char::from(*s) == c) {
        return Some(*k);
    }
    const FUNCTION: [SlintKey; 24] = [
        SlintKey::F1,
        SlintKey::F2,
        SlintKey::F3,
        SlintKey::F4,
        SlintKey::F5,
        SlintKey::F6,
        SlintKey::F7,
        SlintKey::F8,
        SlintKey::F9,
        SlintKey::F10,
        SlintKey::F11,
        SlintKey::F12,
        SlintKey::F13,
        SlintKey::F14,
        SlintKey::F15,
        SlintKey::F16,
        SlintKey::F17,
        SlintKey::F18,
        SlintKey::F19,
        SlintKey::F20,
        SlintKey::F21,
        SlintKey::F22,
        SlintKey::F23,
        SlintKey::F24,
    ];
    FUNCTION
        .iter()
        .position(|s| char::from(*s) == c)
        .map(|n| Key::F(n as u8 + 1))
}

/// Whether `text` is a modifier or lock key pressed by itself (no chord yet).
pub fn is_modifier_only(text: &str) -> bool {
    let mut chars = text.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return false;
    };
    [
        SlintKey::Shift,
        SlintKey::ShiftR,
        SlintKey::Control,
        SlintKey::ControlR,
        SlintKey::Alt,
        SlintKey::AltGr,
        SlintKey::Meta,
        SlintKey::MetaR,
        SlintKey::CapsLock,
    ]
    .iter()
    .any(|k| char::from(*k) == c)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct KeyChord {
    pub mods: Mods,
    pub key: Key,
}

impl KeyChord {
    /// The one form of a chord: letters in lower case, no Shift on a symbol the keyboard types
    /// by itself, a space as `Space`.
    pub fn new(mods: Mods, key: Key) -> KeyChord {
        let mut mods = mods;
        let key = match key {
            Key::Char(' ') => Key::Space,
            Key::Char(c) if c.is_alphabetic() => {
                let mut lower = c.to_lowercase();
                match (lower.next(), lower.next()) {
                    (Some(l), None) => Key::Char(l),
                    _ => Key::Char(c),
                }
            }
            Key::Char(c) if c.is_ascii_digit() => Key::Char(c),
            Key::Char(c) => {
                mods.shift = false;
                Key::Char(c)
            }
            other => other,
        };
        KeyChord { mods, key }
    }

    #[cfg(test)]
    pub fn plain(key: Key) -> KeyChord {
        KeyChord::new(Mods::NONE, key)
    }

    /// The chord of a key event as Slint reports it: the key's text and the four modifiers.
    /// `None` for a modifier pressed alone, a key without text, composed text, and (outside
    /// macOS) any chord with the Super key held. Slint reports ⌘ as `ctrl` and the physical
    /// Control key as `meta` on macOS; both count as `Mod` there, as they always did here.
    pub fn from_event(
        text: &str,
        ctrl: bool,
        shift: bool,
        alt: bool,
        meta: bool,
        mac: bool,
    ) -> Option<KeyChord> {
        if meta && !mac {
            return None;
        }
        let mut chars = text.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            return None;
        };
        let mods = Mods {
            cmd: ctrl || meta,
            alt,
            shift,
        };
        if is_modifier_only(text) {
            return None;
        }
        if c == char::from(SlintKey::Backtab) {
            return Some(KeyChord::new(
                Mods {
                    shift: true,
                    ..mods
                },
                Key::Tab,
            ));
        }
        if let Some(key) = slint_named(c) {
            return Some(KeyChord::new(mods, key));
        }
        if c == ' ' {
            return Some(KeyChord::new(mods, Key::Space));
        }
        // Control characters and the private-use codes of keys this does not name.
        if c.is_control() || ('\u{e000}'..='\u{f8ff}').contains(&c) {
            return None;
        }
        Some(KeyChord::new(mods, Key::Char(c)))
    }

    /// How the chord reads on a keycap row: `Ctrl + Shift + L`, or `⇧⌘L` on a Mac.
    pub fn label(&self, mac: bool) -> String {
        let mut out = String::new();
        let key = self.key_label();
        if mac {
            if self.mods.alt {
                out.push('⌥');
            }
            if self.mods.shift {
                out.push('⇧');
            }
            if self.mods.cmd {
                out.push('⌘');
            }
            out.push_str(&key);
        } else {
            if self.mods.cmd {
                out.push_str("Ctrl + ");
            }
            if self.mods.alt {
                out.push_str("Alt + ");
            }
            if self.mods.shift {
                out.push_str("Shift + ");
            }
            out.push_str(&key);
        }
        out
    }

    /// The same without the spaces around the plus signs, as the context menus show it.
    pub fn label_compact(&self, mac: bool) -> String {
        if mac {
            self.label(true)
        } else {
            self.label(false).replace(" + ", "+")
        }
    }

    /// The key's own part of the label: `W`, `←`, `Space`.
    pub fn key_label(&self) -> String {
        match self.key {
            // Letters read as capitals once a modifier is part of the chord (`Ctrl + W`), and as
            // typed without (`k`), the way the tips always showed them.
            Key::Char(c) if c.is_alphabetic() && self.mods.any() => {
                c.to_uppercase().collect::<String>()
            }
            Key::Char(c) => c.to_string(),
            Key::Left => "←".into(),
            Key::Right => "→".into(),
            Key::Up => "↑".into(),
            Key::Down => "↓".into(),
            Key::F(n) => format!("F{n}"),
            other => NAMED
                .iter()
                .find(|(k, _)| *k == other)
                .map_or_else(String::new, |(_, n)| (*n).to_string()),
        }
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.mods.cmd {
            f.write_str("Mod+")?;
        }
        if self.mods.alt {
            f.write_str("Alt+")?;
        }
        if self.mods.shift {
            f.write_str("Shift+")?;
        }
        match self.key {
            Key::Char(c) => match PUNCTUATION.iter().find(|(p, _)| *p == c) {
                Some((_, name)) => f.write_str(name),
                None => write!(f, "{}", c.to_uppercase().collect::<String>()),
            },
            Key::F(n) => write!(f, "F{n}"),
            other => f.write_str(
                NAMED
                    .iter()
                    .find(|(k, _)| *k == other)
                    .map_or("", |(_, n)| *n),
            ),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ParseError(pub String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not a key chord: {}", self.0)
    }
}

fn parse_key(token: &str) -> Option<Key> {
    let mut chars = token.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return (!c.is_control()).then_some(Key::Char(c));
    }
    let lower = token.to_lowercase();
    if let Some((c, _)) = PUNCTUATION
        .iter()
        .find(|(_, name)| name.to_lowercase() == lower)
    {
        return Some(Key::Char(*c));
    }
    if let Some((k, _)) = NAMED.iter().find(|(_, n)| n.to_lowercase() == lower) {
        return Some(*k);
    }
    match lower.as_str() {
        "return" => return Some(Key::Enter),
        "escape" => return Some(Key::Esc),
        "del" => return Some(Key::Delete),
        "pgup" => return Some(Key::PageUp),
        "pgdn" | "pgdown" => return Some(Key::PageDown),
        _ => {}
    }
    let n: u8 = lower.strip_prefix('f')?.parse().ok()?;
    (1..=24).contains(&n).then_some(Key::F(n))
}

impl FromStr for KeyChord {
    type Err = ParseError;

    fn from_str(text: &str) -> Result<KeyChord, ParseError> {
        let bad = || ParseError(text.to_string());
        let text = text.trim();
        // A plus sign as the key itself: "+" alone or at the end after the separator.
        let (head, key_token) = if text == "+" {
            (None, "+")
        } else if let Some(head) = text.strip_suffix("++") {
            (Some(head), "+")
        } else if let Some(i) = text.rfind('+') {
            (Some(&text[..i]), &text[i + 1..])
        } else {
            (None, text)
        };
        let mut mods = Mods::NONE;
        for part in head.into_iter().flat_map(|h| h.split('+')) {
            match part.trim().to_lowercase().as_str() {
                "mod" | "ctrl" | "control" | "cmd" | "command" => mods.cmd = true,
                "alt" | "option" | "opt" => mods.alt = true,
                "shift" => mods.shift = true,
                _ => return Err(bad()),
            }
        }
        let key = parse_key(key_token.trim()).ok_or_else(bad)?;
        Ok(KeyChord::new(mods, key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(s: &str) -> KeyChord {
        s.parse().unwrap_or_else(|e| panic!("{e}"))
    }

    fn ev(text: &str, ctrl: bool, shift: bool, alt: bool, meta: bool) -> Option<KeyChord> {
        KeyChord::from_event(text, ctrl, shift, alt, meta, false)
    }

    fn named(k: SlintKey) -> String {
        String::from(char::from(k))
    }

    #[test]
    fn text_form_round_trips() {
        for s in [
            "K",
            "Space",
            "Mod+Shift+L",
            "Mod+Comma",
            "Question",
            "Less",
            "Greater",
            "Mod+Plus",
            "Mod+Minus",
            "Mod+Equal",
            "Alt+Home",
            "Alt+Left",
            "Mod+Tab",
            "Mod+Shift+Tab",
            "Mod+PageDown",
            "BracketLeft",
            "Mod+BracketRight",
            "Shift+N",
            "F1",
            "Mod+Alt+Shift+F12",
            "5",
            "Mod+0",
            "Slash",
            "Backslash",
            "Enter",
            "Esc",
            "É",
        ] {
            let c = chord(s);
            assert_eq!(c.to_string(), s, "{s}");
            assert_eq!(chord(&c.to_string()), c);
        }
    }

    #[test]
    fn the_text_form_is_forgiving_on_input_and_exact_on_output() {
        assert_eq!(chord("ctrl+shift+l").to_string(), "Mod+Shift+L");
        assert_eq!(chord("Cmd+K").to_string(), "Mod+K");
        assert_eq!(chord("Option+Up").to_string(), "Alt+Up");
        assert_eq!(chord("shift+?").to_string(), "Question");
        assert_eq!(chord("?"), chord("Question"));
        assert_eq!(chord("Shift+/"), chord("/"));
        assert_eq!(chord("+"), chord("Plus"));
        assert_eq!(chord("Mod++"), chord("Mod+Plus"));
        assert_eq!(chord("Mod+-"), chord("Mod+Minus"));
        assert_eq!(chord("escape"), chord("Esc"));
        assert_eq!(chord("Return"), chord("Enter"));
        assert_eq!(chord("space"), KeyChord::plain(Key::Space));
        assert_eq!(chord("Mod+Shift+n"), chord("Mod+Shift+N"));
        assert_eq!(chord("f5").to_string(), "F5");
    }

    #[test]
    fn nonsense_does_not_parse() {
        for s in [
            "", "Mod+", "Hyper+K", "Foo", "F25", "F0", "Mod+Mod+", "+K+", "ab",
        ] {
            assert!(s.parse::<KeyChord>().is_err(), "{s:?} parsed");
        }
    }

    #[test]
    fn letters_and_digits_keep_shift_symbols_drop_it() {
        assert_ne!(chord("N"), chord("Shift+N"));
        assert_ne!(chord("5"), chord("Shift+5"));
        assert_eq!(chord("Shift+Comma"), chord("Comma"));
        assert_eq!(
            KeyChord::new(Mods::SHIFT, Key::Char('?')),
            KeyChord::plain(Key::Char('?'))
        );
    }

    #[test]
    fn events_become_the_chord_they_name() {
        assert_eq!(ev("k", false, false, false, false), Some(chord("K")));
        // CapsLock changes the case of the text, not the chord; Shift is what counts.
        assert_eq!(ev("K", false, false, false, false), Some(chord("K")));
        assert_eq!(ev("N", false, true, false, false), Some(chord("Shift+N")));
        assert_eq!(ev("n", false, true, false, false), Some(chord("Shift+N")));
        assert_eq!(ev(" ", false, false, false, false), Some(chord("Space")));
        assert_eq!(
            ev("l", true, true, false, false),
            Some(chord("Mod+Shift+L"))
        );
        assert_eq!(
            ev(&named(SlintKey::LeftArrow), true, false, false, false),
            Some(chord("Mod+Left"))
        );
        assert_eq!(
            ev(&named(SlintKey::Home), false, false, true, false),
            Some(chord("Alt+Home"))
        );
        assert_eq!(
            ev(&named(SlintKey::F5), false, false, false, false),
            Some(chord("F5"))
        );
        assert_eq!(
            ev(&named(SlintKey::Return), false, false, false, false),
            Some(chord("Enter"))
        );
    }

    #[test]
    fn backtab_is_shift_tab() {
        let back = named(SlintKey::Backtab);
        assert_eq!(
            ev(&back, true, false, false, false),
            Some(chord("Mod+Shift+Tab"))
        );
        assert_eq!(
            ev(&back, false, true, false, false),
            Some(chord("Shift+Tab"))
        );
        assert_eq!(
            ev(&named(SlintKey::Tab), true, true, false, false),
            Some(chord("Mod+Shift+Tab"))
        );
    }

    /// A Japanese keyboard types `?` `<` `>` `+` `_` with Shift (or none, `+` is Shift+;) and the
    /// application receives the character. The chord is the same whether Shift is reported.
    #[test]
    fn typed_symbols_match_with_or_without_shift() {
        for (text, name) in [
            ("?", "Question"),
            ("<", "Less"),
            (">", "Greater"),
            ("+", "Plus"),
            ("_", "Underscore"),
            ("=", "Equal"),
            ("-", "Minus"),
            ("/", "Slash"),
            (",", "Comma"),
            (".", "Period"),
            ("[", "BracketLeft"),
            ("]", "BracketRight"),
        ] {
            let plain = ev(text, false, false, false, false);
            let shifted = ev(text, false, true, false, false);
            assert_eq!(plain, Some(chord(name)), "{text}");
            assert_eq!(shifted, plain, "{text} with Shift");
        }
        assert_eq!(ev("+", true, true, false, false), Some(chord("Mod+Plus")));
        assert_eq!(ev("+", true, false, false, false), Some(chord("Mod+Plus")));
    }

    #[test]
    fn modifier_presses_and_odd_text_are_not_chords() {
        for k in [
            SlintKey::Shift,
            SlintKey::Control,
            SlintKey::Alt,
            SlintKey::AltGr,
            SlintKey::Meta,
            SlintKey::CapsLock,
            SlintKey::ShiftR,
            SlintKey::ControlR,
            SlintKey::MetaR,
        ] {
            assert_eq!(ev(&named(k), false, false, false, false), None);
            assert!(is_modifier_only(&named(k)));
        }
        assert_eq!(ev("", false, false, false, false), None);
        assert_eq!(ev("ab", false, false, false, false), None);
        assert_eq!(ev("\u{1}", true, false, false, false), None);
        assert_eq!(ev(&named(SlintKey::Menu), false, false, false, false), None);
        assert!(!is_modifier_only("k"));
    }

    #[test]
    fn super_is_not_a_modifier_outside_macos_and_is_mod_on_it() {
        assert_eq!(ev("k", false, false, false, true), None);
        assert_eq!(
            KeyChord::from_event("k", false, false, false, true, true),
            Some(chord("Mod+K"))
        );
        // Slint reports ⌘ as control on macOS.
        assert_eq!(
            KeyChord::from_event("k", true, false, false, false, true),
            Some(chord("Mod+K"))
        );
    }

    #[test]
    fn labels_follow_the_platform() {
        assert_eq!(chord("Mod+Shift+L").label(false), "Ctrl + Shift + L");
        assert_eq!(chord("Mod+Shift+L").label(true), "⇧⌘L");
        assert_eq!(chord("Mod+Shift+L").label_compact(false), "Ctrl+Shift+L");
        assert_eq!(chord("Mod+Shift+L").label_compact(true), "⇧⌘L");
        assert_eq!(chord("Alt+Left").label(false), "Alt + ←");
        assert_eq!(chord("Alt+Left").label(true), "⌥←");
        assert_eq!(chord("K").label(false), "k");
        assert_eq!(chord("Mod+W").label(false), "Ctrl + W");
        assert_eq!(chord("Shift+N").label(false), "Shift + N");
        assert_eq!(chord("Space").label(false), "Space");
        assert_eq!(chord("Mod+Plus").label(false), "Ctrl + +");
        assert_eq!(chord("Question").label(false), "?");
        assert_eq!(chord("Mod+F5").label(true), "⌘F5");
    }
}
