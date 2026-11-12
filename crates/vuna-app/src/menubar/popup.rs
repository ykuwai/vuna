//! The application menu of Windows and Linux: the model of `model.rs` turned into the rows of
//! the popup under the logo, and the keyboard walk through it. All of it is pure (no window, no
//! Slint), so item order, lines, disabled rules and the depth are covered by unit tests; the
//! Slint component (`ui/appmenu.slint`) only draws what it is handed.
//!
//! First level: File, Edit, View, Playback, Window and Help, each opening a list to its side,
//! then Settings and Quit. A list holds items and lines and no further lists, so the menu is
//! two levels deep at most.

use super::model::{self, Id, Item, Role, State, Surface};
use crate::keymap::{Action, Keymap};

/// One row of a list.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Entry {
    Item {
        id: Id,
        label: String,
        /// The first key of the item's action in the user's keymap, as the menus write it.
        hint: String,
        enabled: bool,
        /// One of a pair that is the current one (the place of the tabs).
        checked: bool,
    },
    Separator,
    /// First level only: a title that opens `items` beside it.
    Submenu {
        label: String,
        items: Vec<Entry>,
    },
}

impl Entry {
    /// Whether the keyboard and the pointer can rest on the row.
    fn selectable(&self) -> bool {
        match self {
            Entry::Item { enabled, .. } => *enabled,
            Entry::Submenu { .. } => true,
            Entry::Separator => false,
        }
    }
}

/// The keymap action whose keys an item shows in the popup.
fn hint_action(id: Id) -> Option<Action> {
    match model::command(id) {
        model::Command::Act(a) => Some(a),
        model::Command::OpenSettings => Some(Action::Settings),
        model::Command::NewWindow => Some(Action::NewWindow),
        model::Command::Reveal => Some(Action::PhotoReveal),
        model::Command::OpenShortcuts => Some(Action::ShortcutsHelp),
        _ => None,
    }
}

/// The key an item shows: whatever the user's keymap gives its action first, plain keys too
/// (nothing here competes with a text field for them, as the macOS bar would).
pub fn hint(id: Id, map: &Keymap) -> String {
    hint_action(id)
        .map(|a| map.label_compact(a))
        .unwrap_or_default()
}

/// Whether the item is the current one of a pair.
fn checked(id: Id, st: &State) -> bool {
    match id {
        Id::TabsLeft => st.tabs_left,
        Id::TabsTop => !st.tabs_left,
        _ => false,
    }
}

fn entry(id: Id, st: &State, map: &Keymap, text: &dyn Fn(&str) -> String) -> Entry {
    Entry::Item {
        id,
        label: text(id.popup_label_key(st)),
        hint: hint(id, map),
        enabled: model::enabled(id, st),
        checked: checked(id, st),
    }
}

fn entries(items: &[Item], st: &State, map: &Keymap, text: &dyn Fn(&str) -> String) -> Vec<Entry> {
    items
        .iter()
        .filter_map(|item| match item {
            Item::Entry(id) => Some(entry(*id, st, map, text)),
            Item::Separator => Some(Entry::Separator),
            Item::Native(_) => None,
        })
        .collect()
}

/// The first level: a submenu for every menu with a title, a line, then what the application
/// menu keeps (Settings, Quit). `text` turns a text key into the words in the interface's
/// language.
pub fn build(st: &State, map: &Keymap, text: &dyn Fn(&str) -> String) -> Vec<Entry> {
    let menus = model::menus_for(Surface::Popup);
    let mut out = Vec::new();
    for menu in menus.iter().filter(|m| m.role != Role::App) {
        let Some(title) = menu.title else { continue };
        out.push(Entry::Submenu {
            label: text(title),
            items: entries(&menu.items, st, map, text),
        });
    }
    out.push(Entry::Separator);
    for menu in menus.iter().filter(|m| m.role == Role::App) {
        // The two of them sit together under the line.
        out.extend(
            entries(&menu.items, st, map, text)
                .into_iter()
                .filter(|e| *e != Entry::Separator),
        );
    }
    out
}

/// A key of the keyboard walk.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Nav {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Escape,
    Home,
    End,
}

/// What a key or click asks of the window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    Stay,
    Close,
    Run(Id),
}

/// Where the highlight is: a row of the first level, and while the side list has the keyboard
/// a row of that. The side list shows whenever the first level's row is a submenu.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Walk {
    pub entries: Vec<Entry>,
    pub top: Option<usize>,
    pub sub: Option<usize>,
}

impl Walk {
    /// A fresh menu with its first row lit.
    pub fn new(entries: Vec<Entry>) -> Walk {
        let top = first(&entries, 0, true);
        Walk {
            entries,
            top,
            sub: None,
        }
    }

    /// The side list of the lit first-level row.
    pub fn side(&self) -> &[Entry] {
        match self.top.and_then(|t| self.entries.get(t)) {
            Some(Entry::Submenu { items, .. }) => items,
            _ => &[],
        }
    }

    /// The side list has the keyboard.
    pub fn in_side(&self) -> bool {
        self.sub.is_some()
    }

    /// The pointer rests on a row. `level` 0 is the first level; 1 the side list.
    pub fn hover(&mut self, level: usize, index: usize) {
        if level == 0 {
            if self.entries.get(index).is_some_and(Entry::selectable) {
                self.top = Some(index);
                self.sub = None;
            }
        } else if self.side().get(index).is_some_and(Entry::selectable) {
            self.sub = Some(index);
        }
    }

    /// A click on a row of `level`.
    pub fn click(&mut self, level: usize, index: usize) -> Outcome {
        self.hover(level, index);
        let row = if level == 0 {
            self.entries.get(index)
        } else {
            self.side().get(index)
        };
        match row {
            Some(Entry::Item {
                id, enabled: true, ..
            }) => Outcome::Run(*id),
            _ => Outcome::Stay,
        }
    }

    pub fn key(&mut self, nav: Nav) -> Outcome {
        match nav {
            Nav::Escape => {
                if self.in_side() {
                    self.sub = None;
                    Outcome::Stay
                } else {
                    Outcome::Close
                }
            }
            Nav::Left => {
                self.sub = None;
                Outcome::Stay
            }
            Nav::Right => {
                self.enter_side();
                Outcome::Stay
            }
            Nav::Enter => match self.current() {
                Some(Entry::Item {
                    id, enabled: true, ..
                }) => Outcome::Run(*id),
                Some(Entry::Submenu { .. }) => {
                    self.enter_side();
                    Outcome::Stay
                }
                _ => Outcome::Stay,
            },
            Nav::Up | Nav::Down | Nav::Home | Nav::End => {
                self.walk(nav);
                Outcome::Stay
            }
        }
    }

    fn current(&self) -> Option<&Entry> {
        match self.sub {
            Some(s) => self.side().get(s),
            None => self.top.and_then(|t| self.entries.get(t)),
        }
    }

    fn enter_side(&mut self) {
        if self.in_side() {
            return;
        }
        if let Some(first) = first(self.side(), 0, true) {
            self.sub = Some(first);
        }
    }

    fn walk(&mut self, nav: Nav) {
        let (list, at): (&[Entry], Option<usize>) = match self.sub {
            Some(_) => (self.side(), self.sub),
            None => (&self.entries, self.top),
        };
        let next = match nav {
            Nav::Home => first(list, 0, true),
            Nav::End => first(list, list.len().saturating_sub(1), false),
            Nav::Down => at
                .and_then(|i| first(list, i + 1, true))
                .or_else(|| first(list, 0, true)),
            _ => at
                .and_then(|i| i.checked_sub(1).and_then(|j| first(list, j, false)))
                .or_else(|| first(list, list.len().saturating_sub(1), false)),
        };
        if self.sub.is_some() {
            self.sub = next;
        } else {
            self.top = next;
        }
    }
}

/// The first selectable row at or after `from` (`forward`), or at or before it.
fn first(list: &[Entry], from: usize, forward: bool) -> Option<usize> {
    if list.is_empty() {
        return None;
    }
    if forward {
        (from..list.len()).find(|&i| list[i].selectable())
    } else {
        (0..=from.min(list.len() - 1))
            .rev()
            .find(|&i| list[i].selectable())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Ctx;

    fn text(key: &str) -> String {
        key.to_owned()
    }

    fn keymap() -> Keymap {
        Keymap::new(false)
    }

    fn state(ctx: Ctx) -> State {
        State {
            windows: 1,
            ctx,
            ..State::default()
        }
    }

    const BROWSE: Ctx = Ctx {
        has_media: false,
        photo: false,
        sequence: false,
        showing_home: true,
        page_history: true,
        folder_up: false,
        editing: false,
        play: false,
    };
    const VIDEO: Ctx = Ctx {
        has_media: true,
        photo: false,
        sequence: false,
        showing_home: false,
        page_history: false,
        folder_up: false,
        editing: false,
        play: false,
    };

    fn submenu<'a>(menu: &'a [Entry], title: &str) -> &'a [Entry] {
        menu.iter()
            .find_map(|e| match e {
                Entry::Submenu { label, items } if label == title => Some(items.as_slice()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no {title} menu"))
    }

    fn ids(items: &[Entry]) -> Vec<Id> {
        items
            .iter()
            .filter_map(|e| match e {
                Entry::Item { id, .. } => Some(*id),
                _ => None,
            })
            .collect()
    }

    fn row(items: &[Entry], want: Id) -> (&str, bool, bool) {
        items
            .iter()
            .find_map(|e| match e {
                Entry::Item {
                    id,
                    hint,
                    enabled,
                    checked,
                    ..
                } if *id == want => Some((hint.as_str(), *enabled, *checked)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no {want:?}"))
    }

    #[test]
    fn the_first_level_reads_file_to_help_then_settings_and_quit() {
        let menu = build(&state(BROWSE), &keymap(), &text);
        let labels: Vec<String> = menu
            .iter()
            .map(|e| match e {
                Entry::Submenu { label, .. } => label.clone(),
                Entry::Separator => "-".into(),
                Entry::Item { id, .. } => id.as_str().into(),
            })
            .collect();
        assert_eq!(
            labels,
            [
                "file",
                "edit",
                "view",
                "playback",
                "window",
                "help",
                "-",
                "app-settings",
                "app-quit"
            ]
        );
    }

    #[test]
    fn menus_are_two_levels_deep_and_lines_are_tidy() {
        let menu = build(&state(BROWSE), &keymap(), &text);
        for e in &menu {
            if let Entry::Submenu { items, .. } = e {
                assert!(
                    items.iter().all(|i| !matches!(i, Entry::Submenu { .. })),
                    "a list inside a list"
                );
                assert_ne!(items.first(), Some(&Entry::Separator));
                assert_ne!(items.last(), Some(&Entry::Separator));
                assert!(
                    items
                        .windows(2)
                        .all(|w| w != [Entry::Separator, Entry::Separator])
                );
            }
        }
        assert_ne!(menu.last(), Some(&Entry::Separator));
    }

    #[test]
    fn what_belongs_to_the_mac_is_left_out_and_what_belongs_here_is_in() {
        let menu = build(&state(BROWSE), &keymap(), &text);
        let all: Vec<Id> = menu
            .iter()
            .flat_map(|e| match e {
                Entry::Submenu { items, .. } => ids(items),
                Entry::Item { id, .. } => vec![*id],
                Entry::Separator => vec![],
            })
            .collect();
        for gone in [
            Id::Cut,
            Id::Copy,
            Id::Paste,
            Id::SelectAll,
            Id::Undo,
            Id::Redo,
            Id::MainWindow,
        ] {
            assert!(!all.contains(&gone), "{gone:?} is in the popup");
        }
        for here in [
            Id::VideoUndo,
            Id::CopyPath,
            Id::TabsLeft,
            Id::ThumbLarger,
            Id::OpenFile,
            Id::Quit,
            Id::Settings,
        ] {
            assert!(all.contains(&here), "{here:?} is not in the popup");
        }
        // Every item of the model that belongs here is listed once.
        let mut want: Vec<Id> = Id::ALL
            .into_iter()
            .filter(|id| id.surface().includes(Surface::Popup))
            .collect();
        let mut got = all;
        want.sort_by_key(|i| i.as_str());
        got.sort_by_key(|i| i.as_str());
        assert_eq!(got, want);
    }

    #[test]
    fn items_follow_what_is_in_front() {
        let page = build(&state(BROWSE), &keymap(), &text);
        let playback = submenu(&page, "playback");
        assert!(!row(playback, Id::PlayPause).1);
        assert!(!row(playback, Id::Forward10).1);
        let file = submenu(&page, "file");
        assert!(row(file, Id::OpenFile).1);
        assert!(!row(file, Id::Reveal).1);

        let video = build(
            &State {
                has_path: true,
                ..state(VIDEO)
            },
            &keymap(),
            &text,
        );
        assert!(row(submenu(&video, "playback"), Id::PlayPause).1);
        assert!(row(submenu(&video, "file"), Id::Reveal).1);
        // Cutting waits for the editor.
        assert!(!row(submenu(&video, "edit"), Id::VideoUndo).1);
        let editing = build(
            &state(Ctx {
                editing: true,
                ..VIDEO
            }),
            &keymap(),
            &text,
        );
        assert!(row(submenu(&editing, "edit"), Id::VideoUndo).1);
        // The thumbnails need a page of photos.
        assert!(!row(submenu(&video, "view"), Id::ThumbLarger).1);
        let photos = build(
            &State {
                thumbs: true,
                ..state(BROWSE)
            },
            &keymap(),
            &text,
        );
        assert!(row(submenu(&photos, "view"), Id::ThumbLarger).1);
    }

    #[test]
    fn the_place_of_the_tabs_is_checked() {
        let top = build(&state(BROWSE), &keymap(), &text);
        let view = submenu(&top, "view");
        assert!(row(view, Id::TabsTop).2 && !row(view, Id::TabsLeft).2);
        let left = build(
            &State {
                tabs_left: true,
                ..state(BROWSE)
            },
            &keymap(),
            &text,
        );
        let view = submenu(&left, "view");
        assert!(row(view, Id::TabsLeft).2 && !row(view, Id::TabsTop).2);
    }

    #[test]
    fn the_words_follow_the_state_and_the_surface() {
        let mut st = state(VIDEO);
        st.paused = true;
        let menu = build(&st, &keymap(), &text);
        let label = |items: &[Entry], want: Id| {
            items
                .iter()
                .find_map(|e| match e {
                    Entry::Item { id, label, .. } if *id == want => Some(label.clone()),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(
            label(submenu(&menu, "playback"), Id::PlayPause),
            "playback-play"
        );
        assert_eq!(
            label(submenu(&menu, "file"), Id::Reveal),
            "file-reveal-other"
        );
        assert_eq!(
            label(submenu(&menu, "window"), Id::ZoomWindow),
            "window-maximize"
        );
        st.maximized = true;
        let menu = build(&st, &keymap(), &text);
        assert_eq!(
            label(submenu(&menu, "window"), Id::ZoomWindow),
            "window-restore"
        );
    }

    #[test]
    fn hints_are_the_users_keys_plain_ones_included() {
        let menu = build(&state(VIDEO), &keymap(), &text);
        let playback = submenu(&menu, "playback");
        let play = row(playback, Id::PlayPause).0;
        assert!(play.eq_ignore_ascii_case("k") || play == "Space", "{play}");
        assert_eq!(row(submenu(&menu, "file"), Id::CloseTab).0, "Ctrl+W");
        assert_eq!(row(submenu(&menu, "edit"), Id::CopyPath).0, "Ctrl+Shift+C");
        // No key for what has none.
        assert_eq!(row(submenu(&menu, "window"), Id::Minimize).0, "");

        // A changed keymap shows.
        let mut map = keymap();
        map.set_chords(
            Action::CloseTab,
            vec![crate::keymap::KeyChord::new(
                crate::keymap::Mods {
                    cmd: true,
                    alt: true,
                    shift: false,
                },
                crate::keymap::Key::Char('x'),
            )],
        );
        let menu = build(&state(VIDEO), &map, &text);
        assert_ne!(row(submenu(&menu, "file"), Id::CloseTab).0, "Ctrl+W");
        assert!(row(submenu(&menu, "file"), Id::CloseTab).0.contains('X'));
    }

    fn walk(st: &State) -> Walk {
        Walk::new(build(st, &keymap(), &text))
    }

    #[test]
    fn arrows_walk_the_first_level_and_wrap() {
        let mut w = walk(&state(VIDEO));
        assert_eq!(w.top, Some(0));
        w.key(Nav::Down);
        assert_eq!(w.top, Some(1));
        w.key(Nav::Up);
        w.key(Nav::Up);
        // Wraps to the last row (Quit), skipping the line.
        assert_eq!(w.top, Some(w.entries.len() - 1));
        w.key(Nav::Down);
        assert_eq!(w.top, Some(0));
        w.key(Nav::End);
        assert_eq!(
            w.entries[w.top.unwrap()],
            *w.entries.last().unwrap(),
            "End goes to the last row"
        );
        w.key(Nav::Home);
        assert_eq!(w.top, Some(0));
    }

    #[test]
    fn right_enters_a_list_and_left_or_escape_leaves_it() {
        let mut w = walk(&state(VIDEO));
        assert!(!w.in_side());
        assert_eq!(w.key(Nav::Right), Outcome::Stay);
        assert!(w.in_side());
        // The first enabled item of File.
        assert_eq!(w.sub, Some(0));
        w.key(Nav::Down);
        assert_eq!(w.sub, Some(1));
        assert_eq!(w.key(Nav::Left), Outcome::Stay);
        assert!(!w.in_side());
        w.key(Nav::Right);
        // Escape leaves the list first, and closes from the first level.
        assert_eq!(w.key(Nav::Escape), Outcome::Stay);
        assert!(!w.in_side());
        assert_eq!(w.key(Nav::Escape), Outcome::Close);
    }

    #[test]
    fn disabled_rows_are_skipped_and_enter_runs_the_lit_item() {
        // On a page, playback is all dimmed: its list cannot be entered.
        let mut w = walk(&state(BROWSE));
        for _ in 0..3 {
            w.key(Nav::Down);
        }
        let Some(Entry::Submenu { label, .. }) = w.top.map(|t| &w.entries[t]) else {
            panic!("not on a submenu");
        };
        assert_eq!(label, "playback");
        assert_eq!(w.key(Nav::Right), Outcome::Stay);
        assert!(!w.in_side(), "an all dimmed list takes no focus");

        // File: New Window first, runs on Enter.
        let mut w = walk(&state(BROWSE));
        assert_eq!(w.key(Nav::Enter), Outcome::Stay);
        assert!(w.in_side());
        assert_eq!(w.key(Nav::Enter), Outcome::Run(Id::NewWindow));
        // Down passes the dimmed Reveal and Close Tab on a page.
        let mut w = walk(&state(BROWSE));
        w.key(Nav::Right);
        let file = w.side().to_vec();
        for _ in 0..file.len() {
            w.key(Nav::Down);
            let at = w.sub.unwrap();
            assert!(file[at].selectable());
        }
    }

    #[test]
    fn settings_and_quit_run_from_the_first_level() {
        let mut w = walk(&state(BROWSE));
        w.key(Nav::End);
        assert_eq!(w.key(Nav::Enter), Outcome::Run(Id::Quit));
        w.key(Nav::Up);
        assert_eq!(w.key(Nav::Enter), Outcome::Run(Id::Settings));
    }

    #[test]
    fn the_pointer_lights_rows_and_a_click_runs_an_enabled_item() {
        let mut w = walk(&state(VIDEO));
        w.hover(0, 3);
        assert_eq!(w.top, Some(3));
        assert!(w.sub.is_none());
        // The line takes no highlight.
        let line = w
            .entries
            .iter()
            .position(|e| *e == Entry::Separator)
            .unwrap();
        w.hover(0, line);
        assert_eq!(w.top, Some(3));
        assert_eq!(w.click(0, 0), Outcome::Stay);
        assert_eq!(w.click(1, 0), Outcome::Run(Id::NewWindow));
        let mut w = walk(&state(BROWSE));
        w.hover(0, 3);
        // A dimmed item runs nothing.
        assert_eq!(w.click(1, 0), Outcome::Stay);
    }
}
