//! The menu bar as data: what menus there are, what each item is called, which command it runs,
//! when it is enabled and which key it shows. No window, no AppKit: the whole mapping is covered
//! by unit tests on every platform, and the macOS glue (`macos.rs`) only turns it into `muda`
//! items.
//!
//! Items carry stable ids (`Id::as_str`, `file-new-window`). Their text is looked up by a key
//! (`Id::label_key`) in `ui/menustrings.slint`, which is where the translations live.

use crate::keymap::{Action, Ctx, Key, KeyChord, Keymap, Mods, reserved};
use std::collections::HashSet;

/// Declares every item of the menu bar once: its name, the id muda carries and the logs show,
/// and the command choosing it runs.
macro_rules! menu_items {
    ($($name:ident, $id:literal, $command:expr;)*) => {
        /// One chosable item of the menu bar.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum Id {
            $($name),*
        }

        impl Id {
            pub const ALL: [Id; [$(Id::$name),*].len()] = [$(Id::$name),*];

            /// The id muda carries and the logs show.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Id::$name => $id),*
                }
            }
        }

        pub fn command(id: Id) -> Command {
            match id {
                $(Id::$name => $command),*
            }
        }
    };
}

menu_items! {
    Settings, "app-settings", Command::OpenSettings;
    Quit, "app-quit", Command::Quit;
    NewWindow, "file-new-window", Command::NewWindow;
    NewTab, "file-new-tab", Command::Act(Action::NewTab);
    OpenFile, "file-open-file", Command::Act(Action::OpenFile);
    OpenFolder, "file-open-folder", Command::OpenFolder;
    CloseTab, "file-close-tab", Command::Act(Action::CloseTab);
    CloseWindow, "file-close-window", Command::Act(Action::CloseWindow);
    Reveal, "file-reveal", Command::Reveal;
    Undo, "edit-undo", Command::Edit(EditOp::Undo);
    Redo, "edit-redo", Command::Edit(EditOp::Redo);
    Cut, "edit-cut", Command::Edit(EditOp::Cut);
    Copy, "edit-copy", Command::Edit(EditOp::Copy);
    Paste, "edit-paste", Command::Edit(EditOp::Paste);
    SelectAll, "edit-select-all", Command::Edit(EditOp::SelectAll);
    Fullscreen, "view-fullscreen", Command::Act(Action::Fullscreen);
    Pip, "view-pip", Command::Act(Action::PipToggle);
    Cast, "view-cast", Command::Act(Action::CastToggle);
    ZoomIn, "view-zoom-in", Command::Act(Action::ZoomIn);
    ZoomOut, "view-zoom-out", Command::Act(Action::ZoomOut);
    ZoomReset, "view-zoom-reset", Command::Act(Action::ZoomReset);
    Sidebar, "view-sidebar", Command::Act(Action::SidebarToggle);
    Theme, "view-theme", Command::Act(Action::ThemeToggle);
    PlayPause, "playback-play-pause", Command::Act(Action::PlayPause);
    PrevVideo, "playback-prev", Command::Act(Action::PrevVideo);
    NextVideo, "playback-next", Command::Act(Action::NextVideo);
    Back10, "playback-back-10", Command::Act(Action::SeekBack10);
    Forward10, "playback-forward-10", Command::Act(Action::SeekForward10);
    Back5, "playback-back-5", Command::Act(Action::SeekBack5);
    Forward5, "playback-forward-5", Command::Act(Action::SeekForward5);
    Slower, "playback-slower", Command::Act(Action::SpeedDown);
    Faster, "playback-faster", Command::Act(Action::SpeedUp);
    NormalSpeed, "playback-normal-speed", Command::Act(Action::SpeedNormal);
    Mute, "playback-mute", Command::Act(Action::Mute);
    Subtitles, "playback-subtitles", Command::Act(Action::SubtitlesToggle);
    Minimize, "window-minimize", Command::Minimize;
    ZoomWindow, "window-zoom", Command::ZoomWindow;
    MainWindow, "window-main", Command::MainWindow;
    NextTab, "window-next-tab", Command::Act(Action::TabNext);
    PrevTab, "window-prev-tab", Command::Act(Action::TabPrev);
    Shortcuts, "help-shortcuts", Command::OpenShortcuts;
    About, "help-about", Command::OpenAbout;
    AppAbout, "app-about", Command::OpenAbout;
    CopyPath, "edit-copy-path", Command::Act(Action::CopyPath);
    VideoUndo, "edit-video-undo", Command::Act(Action::EditUndo);
    VideoRedo, "edit-video-redo", Command::Act(Action::EditRedo);
    TabsTop, "view-tabs-top", Command::TabsLeft(false);
    TabsLeft, "view-tabs-left", Command::TabsLeft(true);
    ThumbLarger, "view-thumbs-larger", Command::Thumbs(1);
    ThumbSmaller, "view-thumbs-smaller", Command::Thumbs(-1);
    ThumbUsual, "view-thumbs-usual", Command::Thumbs(0);
    SaveFrame, "file-save-frame", Command::Act(Action::SaveFrame);
    AbLoop, "playback-ab-loop", Command::Act(Action::AbLoop);
    AbLoopClear, "playback-ab-loop-clear", Command::Act(Action::AbLoopClear);
    Loop, "playback-loop", Command::Act(Action::LoopToggle);
    ChapterAdd, "playback-chapter-add", Command::Act(Action::ChapterAdd);
    SubtitleEarlier, "playback-subtitle-earlier", Command::Act(Action::SubtitleDelayEarlier);
    SubtitleLater, "playback-subtitle-later", Command::Act(Action::SubtitleDelayLater);
    SubtitleDelayReset, "playback-subtitle-reset", Command::Act(Action::SubtitleDelayReset);
    AudioEarlier, "playback-audio-earlier", Command::Act(Action::AudioDelayEarlier);
    AudioLater, "playback-audio-later", Command::Act(Action::AudioDelayLater);
    AudioDelayReset, "playback-audio-reset", Command::Act(Action::AudioDelayReset);
}

impl Id {
    /// Where the item is shown. Text editing belongs to the system's own menu (the popup takes
    /// the keyboard from the text field, so those items would reach nothing there), and the
    /// video editor's undo and redo have no place in a native Edit menu that is the text's.
    pub fn surface(self) -> Surface {
        match self {
            Id::Undo
            | Id::Redo
            | Id::Cut
            | Id::Copy
            | Id::Paste
            | Id::SelectAll
            | Id::MainWindow => Surface::Native,
            // About is in the Help menu of the popup; macOS has it in the application menu only.
            Id::VideoUndo | Id::VideoRedo | Id::About => Surface::Popup,
            Id::AppAbout => Surface::Native,
            _ => Surface::Both,
        }
    }

    pub fn from_str(s: &str) -> Option<Id> {
        Id::ALL.into_iter().find(|id| id.as_str() == s)
    }

    /// The text key in the popup, where the words are not the Mac's (no Finder, no Zoom) and
    /// the checked items of a pair are named for what they do.
    pub fn popup_label_key(self, st: &State) -> &'static str {
        match self {
            Id::Reveal => "file-reveal-other",
            Id::ZoomWindow if st.maximized => "window-restore",
            Id::ZoomWindow => "window-maximize",
            other => other.label_key(st),
        }
    }

    /// Every key the popup can ask for beyond `label_key`'s.
    fn popup_label_keys(self) -> Vec<&'static str> {
        match self {
            Id::Reveal => vec!["file-reveal-other"],
            Id::ZoomWindow => vec!["window-restore", "window-maximize"],
            _ => Vec::new(),
        }
    }

    /// The key of the item's text in `MenuStrings.text`, which can follow the state (Play or
    /// Pause, Enter or Exit Full Screen).
    pub fn label_key(self, st: &State) -> &'static str {
        match self {
            Id::PlayPause if st.paused => "playback-play",
            Id::PlayPause => "playback-pause",
            Id::Loop if st.looping => "playback-loop-off",
            Id::Loop => "playback-loop-on",
            Id::Fullscreen if st.fullscreen => "view-exit-fullscreen",
            Id::Fullscreen => "view-enter-fullscreen",
            // Both About items read the same text.
            Id::About | Id::AppAbout => "app-about",
            other => other.as_str(),
        }
    }

    /// Every key the item's text can have.
    fn label_keys(self) -> Vec<&'static str> {
        match self {
            Id::PlayPause => vec!["playback-play", "playback-pause"],
            Id::Loop => vec!["playback-loop-on", "playback-loop-off"],
            Id::Fullscreen => vec!["view-enter-fullscreen", "view-exit-fullscreen"],
            Id::About | Id::AppAbout => vec!["app-about"],
            other => vec![other.as_str()],
        }
    }
}

/// Which menu an item is in: the macOS menu bar, the popup of the logo (Windows, Linux), or both.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Surface {
    Native,
    Popup,
    Both,
}

impl Surface {
    pub fn includes(self, wanted: Surface) -> bool {
        self == Surface::Both || self == wanted
    }
}

/// Text editing in whatever text field has the keyboard, for the Edit menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EditOp {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

impl EditOp {
    /// The key a text field answers to (with the Command key held, and Shift for redo).
    pub fn key(self) -> (char, bool) {
        match self {
            EditOp::Undo => ('z', false),
            EditOp::Redo => ('z', true),
            EditOp::Cut => ('x', false),
            EditOp::Copy => ('c', false),
            EditOp::Paste => ('v', false),
            EditOp::SelectAll => ('a', false),
        }
    }
}

/// What choosing an item does. Each is run by `menubar::run`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    /// An action of the keymap: the same one its key runs.
    Act(Action),
    /// Opens Settings (the key's action toggles them; a menu item only opens).
    OpenSettings,
    /// Opens the keyboard shortcut sheet.
    OpenShortcuts,
    /// Opens the About sheet.
    OpenAbout,
    OpenFolder,
    NewWindow,
    /// Brings the window forward, or opens one when none is open.
    MainWindow,
    Reveal,
    Minimize,
    /// The window's own maximize and restore.
    ZoomWindow,
    Edit(EditOp),
    /// The tabs in the column at the left (`true`) or in the strip on top.
    TabsLeft(bool),
    /// The thumbnails of the folder pages one step larger (+1) or smaller (-1), or the usual
    /// size (0).
    Thumbs(i32),
    Quit,
}

/// The keymap action whose key the item shows (and answers to), if it has one.
fn shown_action(id: Id) -> Option<Action> {
    match command(id) {
        Command::Act(a) => Some(a),
        Command::OpenSettings => Some(Action::Settings),
        Command::NewWindow => Some(Action::NewWindow),
        Command::Reveal => Some(Action::PhotoReveal),
        _ => None,
    }
}

/// Items native to AppKit, which `muda` makes from a role.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Native {
    Services,
    Hide,
    HideOthers,
    ShowAll,
    BringAllToFront,
}

impl Native {
    pub fn label_key(self) -> &'static str {
        match self {
            Native::Services => "app-services",
            Native::Hide => "app-hide",
            Native::HideOthers => "app-hide-others",
            Native::ShowAll => "app-show-all",
            Native::BringAllToFront => "window-bring-all",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item {
    Entry(Id),
    Native(Native),
    Separator,
}

/// What the system does with a menu besides showing it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// The first menu: the application's, titled with its name by the system.
    App,
    Normal,
    /// The system lists the open windows at the end of it.
    Windows,
    /// The system adds its search field.
    Help,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Menu {
    /// The key of the title in `MenuStrings.text`; `None` for the application menu.
    pub title: Option<&'static str>,
    pub role: Role,
    pub items: Vec<Item>,
}

/// The menus from left to right.
pub fn menus() -> Vec<Menu> {
    use Item::{Entry as E, Native as N, Separator as S};
    let menu = |title, role, items| Menu { title, role, items };
    vec![
        menu(
            None,
            Role::App,
            vec![
                E(Id::AppAbout),
                S,
                E(Id::Settings),
                S,
                N(Native::Services),
                S,
                N(Native::Hide),
                N(Native::HideOthers),
                N(Native::ShowAll),
                S,
                E(Id::Quit),
            ],
        ),
        menu(
            Some("file"),
            Role::Normal,
            vec![
                E(Id::NewWindow),
                E(Id::NewTab),
                S,
                E(Id::OpenFile),
                E(Id::OpenFolder),
                S,
                E(Id::CloseTab),
                E(Id::CloseWindow),
                S,
                E(Id::SaveFrame),
                E(Id::Reveal),
            ],
        ),
        menu(
            Some("edit"),
            Role::Normal,
            vec![
                E(Id::Undo),
                E(Id::Redo),
                S,
                E(Id::VideoUndo),
                E(Id::VideoRedo),
                S,
                E(Id::Cut),
                E(Id::Copy),
                E(Id::Paste),
                E(Id::SelectAll),
                S,
                E(Id::CopyPath),
            ],
        ),
        menu(
            Some("view"),
            Role::Normal,
            vec![
                E(Id::Fullscreen),
                E(Id::Pip),
                E(Id::Cast),
                S,
                E(Id::ZoomIn),
                E(Id::ZoomOut),
                E(Id::ZoomReset),
                S,
                E(Id::Sidebar),
                E(Id::Theme),
                S,
                E(Id::TabsTop),
                E(Id::TabsLeft),
                S,
                E(Id::ThumbLarger),
                E(Id::ThumbSmaller),
                E(Id::ThumbUsual),
            ],
        ),
        menu(
            Some("playback"),
            Role::Normal,
            vec![
                E(Id::PlayPause),
                S,
                E(Id::PrevVideo),
                E(Id::NextVideo),
                S,
                E(Id::Back10),
                E(Id::Forward10),
                E(Id::Back5),
                E(Id::Forward5),
                S,
                E(Id::Slower),
                E(Id::Faster),
                E(Id::NormalSpeed),
                S,
                E(Id::AbLoop),
                E(Id::AbLoopClear),
                E(Id::Loop),
                E(Id::ChapterAdd),
                S,
                E(Id::Mute),
                E(Id::Subtitles),
                E(Id::SubtitleEarlier),
                E(Id::SubtitleLater),
                E(Id::SubtitleDelayReset),
                S,
                E(Id::AudioEarlier),
                E(Id::AudioLater),
                E(Id::AudioDelayReset),
            ],
        ),
        menu(
            Some("window"),
            Role::Windows,
            vec![
                E(Id::Minimize),
                E(Id::ZoomWindow),
                S,
                E(Id::NextTab),
                E(Id::PrevTab),
                S,
                E(Id::MainWindow),
                S,
                N(Native::BringAllToFront),
            ],
        ),
        menu(
            Some("help"),
            Role::Help,
            vec![E(Id::Shortcuts), S, E(Id::About)],
        ),
    ]
}

/// The menus as one surface shows them: items of the other surface and the system's own
/// (`Native`) ones left out for the popup, and the lines tidied so none leads, ends or doubles.
/// A menu left with nothing is dropped.
pub fn menus_for(surface: Surface) -> Vec<Menu> {
    menus()
        .into_iter()
        .filter_map(|mut menu| {
            menu.items.retain(|item| match item {
                Item::Entry(id) => id.surface().includes(surface),
                Item::Native(_) => surface == Surface::Native,
                Item::Separator => true,
            });
            let mut tidy: Vec<Item> = Vec::new();
            for item in menu.items {
                if item == Item::Separator && tidy.last().is_none_or(|l| *l == Item::Separator) {
                    continue;
                }
                tidy.push(item);
            }
            while tidy.last() == Some(&Item::Separator) {
                tidy.pop();
            }
            menu.items = tidy;
            (!menu.items.is_empty()).then_some(menu)
        })
        .collect()
}

/// What the items' text and enabled state depend on.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct State {
    /// How many windows are open.
    pub windows: usize,
    /// What is in front of the window used last.
    pub ctx: Ctx,
    /// A file is open (a video or a photo) that could be shown in the Finder.
    pub has_path: bool,
    pub fullscreen: bool,
    /// No video plays (or none is open).
    pub paused: bool,
    /// The video in front repeats itself.
    pub looping: bool,
    /// The window is maximized (the popup says Restore instead of Maximize).
    pub maximized: bool,
    /// The tabs are in the column at the left.
    pub tabs_left: bool,
    /// A folder page that shows photos is in front: the thumbnail size applies.
    pub thumbs: bool,
}

/// Whether the item can be chosen now. With no window open only what brings one back (or
/// quits) can: those items open a window and then do their work.
pub fn enabled(id: Id, st: &State) -> bool {
    let window = st.windows > 0;
    match command(id) {
        Command::Quit
        | Command::NewWindow
        | Command::MainWindow
        | Command::OpenSettings
        | Command::OpenShortcuts
        | Command::OpenAbout
        | Command::OpenFolder
        | Command::Act(Action::OpenFile | Action::NewTab) => true,
        Command::Act(action) => window && action.applies(&st.ctx),
        Command::Reveal => window && st.has_path,
        Command::Minimize | Command::ZoomWindow | Command::Edit(_) => window,
        Command::TabsLeft(_) => window,
        Command::Thumbs(_) => window && st.thumbs,
    }
}

/// A key shown on an item: the modifiers and one character.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Accel {
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Lower case.
    pub key: char,
}

/// Where an item's key comes from, which decides how a press of it is run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// A chord of the keymap: a press is handed to the window as that key, so it takes the way
    /// the key always takes (a text field first, the shortcut sheet's capture, the palette).
    Keymap(KeyChord),
    /// The menu's own key (Quit, Minimize, Full Screen): the command runs directly.
    Fixed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shown {
    pub accel: Accel,
    pub source: Source,
}

/// Text fields take these themselves, and a menu item holding the key would take it from them.
fn text_editing(key: char, shift: bool) -> bool {
    matches!(
        (key, shift),
        ('a' | 'c' | 'v' | 'x' | 'y', false) | ('z', _) | ('v', true)
    )
}

/// The key a menu item can show for `chord`: only a chord with the Command key and a character.
/// A plain key (`K`, `J`, `Space`, the arrows) is left to the window, or the menu would take it
/// from the search box and the rename field. The keys of the system's own items and the text
/// fields' editing keys are left out too.
pub fn menu_key(chord: KeyChord) -> Option<Accel> {
    let Key::Char(key) = chord.key else {
        return None;
    };
    if !chord.mods.cmd {
        return None;
    }
    if reserved(chord, true).is_some() || text_editing(key, chord.mods.shift) {
        return None;
    }
    Some(Accel {
        cmd: true,
        ctrl: false,
        alt: chord.mods.alt,
        shift: chord.mods.shift,
        key,
    })
}

fn fixed(id: Id) -> Option<Accel> {
    let accel = |ctrl, key| Accel {
        cmd: true,
        ctrl,
        alt: false,
        shift: false,
        key,
    };
    match id {
        Id::Quit => Some(accel(false, 'q')),
        Id::Minimize => Some(accel(false, 'm')),
        Id::Fullscreen => Some(accel(true, 'f')),
        _ => None,
    }
}

/// The standard key of an Edit menu item (Cmd+Z, Shift+Cmd+Z, Cmd+X, Cmd+C, Cmd+V, Cmd+A).
fn edit_shown(id: Id) -> Option<Shown> {
    let Command::Edit(op) = command(id) else {
        return None;
    };
    let (key, shift) = op.key();
    let mods = Mods {
        cmd: true,
        alt: false,
        shift,
    };
    Some(Shown {
        accel: Accel {
            cmd: true,
            ctrl: false,
            alt: false,
            shift,
            key,
        },
        source: Source::Keymap(KeyChord::new(mods, Key::Char(key))),
    })
}

/// Text appended to an item's title for a key a menu may not hold (a plain key such as Space or
/// K, or a Command key the system keeps): shown only, the window keeps the key. The first two
/// keys of the action, in the Mac's notation, `Space / K`. A key another item holds (Cmd+C is
/// Copy's, or the user gave two actions one key) is not shown again: pressing it runs that item.
pub fn hints(map: &Keymap) -> Vec<(Id, String)> {
    let held = accelerators(map);
    let with_accel: HashSet<Id> = held.iter().map(|(id, _)| *id).collect();
    let taken: HashSet<Accel> = held.iter().map(|(_, s)| s.accel).collect();
    let mut out = Vec::new();
    for id in Id::ALL {
        if with_accel.contains(&id) || !id.surface().includes(Surface::Native) {
            continue;
        }
        let Some(action) = shown_action(id) else {
            continue;
        };
        let text = map
            .chords(action)
            .iter()
            .filter(|c| menu_key(**c).is_none_or(|a| !taken.contains(&a)))
            .take(2)
            .map(|c| c.label_compact(map.mac()))
            .collect::<Vec<_>>()
            .join(" / ");
        if !text.is_empty() {
            out.push((id, text));
        }
    }
    out
}

/// An item's title with its display-only key after it.
pub fn titled(text: &str, hint: Option<&str>) -> String {
    match hint {
        Some(hint) => format!("{text}\u{2003}\u{2003}{hint}"),
        None => text.to_owned(),
    }
}

/// The key each item shows now, following the user's keymap: the first chord of its action that
/// a menu may hold, and none when the action is off or has only plain keys. No two items show
/// the same key (the first in menu order keeps it).
pub fn accelerators(map: &Keymap) -> Vec<(Id, Shown)> {
    let mut taken: HashSet<Accel> = HashSet::new();
    let mut out = Vec::new();
    // The Edit menu's own keys come first, so no action of the keymap can take them over. A
    // press is replayed to the window as that key, exactly what pressing it would have done
    // (the text field first, then whatever action has the key), so nothing fires twice.
    for id in Id::ALL {
        if let Some(shown) = edit_shown(id)
            && taken.insert(shown.accel)
        {
            out.push((id, shown));
        }
    }
    for menu in menus() {
        for item in menu.items {
            let Item::Entry(id) = item else { continue };
            let shown = fixed(id)
                .map(|accel| Shown {
                    accel,
                    source: Source::Fixed,
                })
                .or_else(|| {
                    let action = shown_action(id)?;
                    map.chords(action).iter().find_map(|chord| {
                        Some(Shown {
                            accel: menu_key(*chord)?,
                            source: Source::Keymap(*chord),
                        })
                    })
                });
            if let Some(shown) = shown
                && taken.insert(shown.accel)
            {
                out.push((id, shown));
            }
        }
    }
    out
}

/// Every key the model asks `MenuStrings.text` for.
pub fn label_keys() -> Vec<&'static str> {
    let mut keys = Vec::new();
    for menu in menus() {
        keys.extend(menu.title);
        for item in menu.items {
            match item {
                Item::Entry(id) => {
                    keys.extend(id.label_keys());
                    keys.extend(id.popup_label_keys());
                }
                Item::Native(n) => keys.push(n.label_key()),
                Item::Separator => {}
            }
        }
    }
    keys
}

/// The text a press of the chord's key sends to the window: the character, in capitals when
/// Shift is part of the chord. `None` for a key that is not a character.
pub fn chord_text(chord: &KeyChord) -> Option<String> {
    let Key::Char(c) = chord.key else {
        return None;
    };
    Some(if chord.mods.shift {
        c.to_uppercase().collect()
    } else {
        c.to_string()
    })
}

/// Pairs of ids that run one command on purpose, each shown on its own surface only: the About
/// sheet is in the Help menu of the popup and in the application menu of the Mac. Nothing else
/// may repeat a command (`no_item_runs_what_another_runs`).
#[cfg(test)]
const ONE_COMMAND_TWO_SURFACES: [(Id, Id); 1] = [(Id::About, Id::AppAbout)];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn mac() -> Keymap {
        Keymap::new(true)
    }

    fn chord(mods: Mods, key: Key) -> KeyChord {
        KeyChord::new(mods, key)
    }

    const CMD: Mods = Mods {
        cmd: true,
        alt: false,
        shift: false,
    };

    fn shown(map: &Keymap) -> HashMap<Id, Shown> {
        accelerators(map).into_iter().collect()
    }

    fn items() -> Vec<Id> {
        menus()
            .into_iter()
            .flat_map(|m| m.items)
            .filter_map(|i| match i {
                Item::Entry(id) => Some(id),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn every_id_is_in_the_menus_once() {
        let mut in_menus = items();
        in_menus.sort_by_key(|id| id.as_str());
        let mut all = Id::ALL.to_vec();
        all.sort_by_key(|id| id.as_str());
        assert_eq!(in_menus, all);
    }

    #[test]
    fn ids_are_unique_and_found_again() {
        let names: HashSet<_> = Id::ALL.iter().map(|id| id.as_str()).collect();
        assert_eq!(names.len(), Id::ALL.len());
        for id in Id::ALL {
            assert_eq!(Id::from_str(id.as_str()), Some(id));
        }
        assert_eq!(Id::from_str("nope"), None);
    }

    #[test]
    fn the_menus_read_in_the_usual_order() {
        let titles: Vec<_> = menus().iter().map(|m| m.title).collect();
        assert_eq!(
            titles,
            [
                None,
                Some("file"),
                Some("edit"),
                Some("view"),
                Some("playback"),
                Some("window"),
                Some("help")
            ]
        );
        let roles: Vec<_> = menus().iter().map(|m| m.role).collect();
        assert_eq!(roles[0], Role::App);
        assert_eq!(roles[5], Role::Windows);
        assert_eq!(roles[6], Role::Help);
        // No menu starts or ends with a line, and no two lines meet.
        for menu in menus() {
            assert_ne!(menu.items.first(), Some(&Item::Separator));
            assert_ne!(menu.items.last(), Some(&Item::Separator));
            assert!(
                menu.items
                    .windows(2)
                    .all(|w| w != [Item::Separator, Item::Separator])
            );
        }
    }

    #[test]
    fn items_run_the_actions_their_keys_run() {
        assert_eq!(command(Id::PlayPause), Command::Act(Action::PlayPause));
        assert_eq!(command(Id::CloseTab), Command::Act(Action::CloseTab));
        assert_eq!(command(Id::CloseWindow), Command::Act(Action::CloseWindow));
        assert_eq!(command(Id::Fullscreen), Command::Act(Action::Fullscreen));
        assert_eq!(command(Id::Back10), Command::Act(Action::SeekBack10));
        assert_eq!(command(Id::Slower), Command::Act(Action::SpeedDown));
        // Settings and the shortcut sheet open (their keys toggle).
        assert_eq!(command(Id::Settings), Command::OpenSettings);
        assert_eq!(command(Id::Shortcuts), Command::OpenShortcuts);
        assert_eq!(command(Id::About), Command::OpenAbout);
        assert_eq!(command(Id::Quit), Command::Quit);
        assert_eq!(command(Id::Paste), Command::Edit(EditOp::Paste));
    }

    #[test]
    fn no_item_runs_what_another_runs() {
        // The one deliberate exception: a command shown on two surfaces by two ids, never both
        // on one surface. Every other repeat is a mistake.
        let mut seen: std::collections::HashMap<String, Id> = std::collections::HashMap::new();
        for id in Id::ALL {
            let cmd = format!("{:?}", command(id));
            if let Some(first) = seen.insert(cmd.clone(), id) {
                assert!(
                    ONE_COMMAND_TWO_SURFACES.contains(&(first, id)),
                    "{id:?} repeats {cmd} of {first:?}"
                );
            }
        }
    }

    #[test]
    fn the_exception_is_one_command_on_two_separate_surfaces() {
        for (a, b) in ONE_COMMAND_TWO_SURFACES {
            assert_eq!(command(a), command(b));
            assert!(
                !a.surface().includes(b.surface()) && !b.surface().includes(a.surface()),
                "{a:?} and {b:?} share a surface"
            );
            assert_ne!(a.as_str(), b.as_str());
        }
    }

    #[test]
    fn about_is_in_the_app_menu_on_the_mac_and_in_help_elsewhere() {
        let ids = |surface, role| -> Vec<Id> {
            menus_for(surface)
                .into_iter()
                .filter(|m| m.role == role)
                .flat_map(|m| m.items)
                .filter_map(|i| match i {
                    Item::Entry(id) => Some(id),
                    _ => None,
                })
                .collect()
        };
        let app = ids(Surface::Native, Role::App);
        assert_eq!(app.first(), Some(&Id::AppAbout));
        assert!(!ids(Surface::Native, Role::Help).contains(&Id::About));
        assert!(ids(Surface::Popup, Role::Help).contains(&Id::About));
        assert!(!ids(Surface::Popup, Role::App).contains(&Id::AppAbout));
        let st = State::default();
        assert_eq!(Id::About.label_key(&st), Id::AppAbout.label_key(&st));
        assert_eq!(Id::AppAbout.as_str(), "app-about");
    }

    #[test]
    fn the_default_keys_are_shown_where_a_menu_may_hold_them() {
        let map = mac();
        let shown = shown(&map);
        let key = |id: Id| {
            let s = shown
                .get(&id)
                .unwrap_or_else(|| panic!("{id:?} shows no key"));
            let a = s.accel;
            (a.cmd, a.ctrl, a.alt, a.shift, a.key)
        };
        assert_eq!(key(Id::NewWindow), (true, false, false, false, 'n'));
        assert_eq!(key(Id::NewTab), (true, false, false, false, 't'));
        assert_eq!(key(Id::OpenFile), (true, false, false, false, 'o'));
        assert_eq!(key(Id::CloseTab), (true, false, false, false, 'w'));
        assert_eq!(key(Id::CloseWindow), (true, false, false, true, 'w'));
        assert_eq!(key(Id::Settings), (true, false, false, false, ','));
        assert_eq!(key(Id::Sidebar), (true, false, false, false, 'b'));
        assert_eq!(key(Id::ZoomReset), (true, false, false, false, '0'));
        // The menu's own keys.
        assert_eq!(key(Id::Quit), (true, false, false, false, 'q'));
        assert_eq!(key(Id::Minimize), (true, false, false, false, 'm'));
        assert_eq!(key(Id::Fullscreen), (true, true, false, false, 'f'));
        assert_eq!(shown[&Id::Quit].source, Source::Fixed);
        assert!(matches!(shown[&Id::CloseTab].source, Source::Keymap(_)));
    }

    #[test]
    fn plain_keys_stay_with_the_window() {
        // Play is K and Space, the seeks are J, L and the arrows: a menu holding them would take
        // them from the text fields.
        let shown = shown(&mac());
        for id in [
            Id::PlayPause,
            Id::PrevVideo,
            Id::NextVideo,
            Id::Back10,
            Id::Forward10,
            Id::Back5,
            Id::Forward5,
            Id::Slower,
            Id::Faster,
            Id::Mute,
            Id::Subtitles,
            Id::Shortcuts,
        ] {
            assert!(!shown.contains_key(&id), "{id:?} would take a plain key");
        }
    }

    #[test]
    fn no_item_shows_a_key_without_the_command_key() {
        for map in [mac(), Keymap::new(false)] {
            for (id, s) in accelerators(&map) {
                assert!(s.accel.cmd, "{id:?}");
            }
        }
    }

    #[test]
    fn the_editing_keys_are_left_to_the_text_fields() {
        // Copy the frame is Cmd+C by default: no action's item takes the key, Edit > Copy has it.
        let shown = shown(&mac());
        assert_eq!(shown[&Id::Copy].accel.key, 'c');
        assert!(!shown.contains_key(&Id::SaveFrame) || shown[&Id::SaveFrame].accel.key != 'c');
        for key in ['a', 'c', 'v', 'x', 'y', 'z'] {
            assert_eq!(menu_key(chord(CMD, Key::Char(key))), None, "{key}");
        }
        assert_eq!(
            menu_key(chord(Mods { shift: true, ..CMD }, Key::Char('z'))),
            None
        );
        // Cmd+Shift+C (copy the path) is no editing key.
        assert!(menu_key(chord(Mods { shift: true, ..CMD }, Key::Char('c'))).is_some());
    }

    #[test]
    fn the_edit_menu_holds_the_standard_keys_and_replays_them() {
        let shown = shown(&mac());
        for (id, key, shift) in [
            (Id::Undo, 'z', false),
            (Id::Redo, 'z', true),
            (Id::Cut, 'x', false),
            (Id::Copy, 'c', false),
            (Id::Paste, 'v', false),
            (Id::SelectAll, 'a', false),
        ] {
            let s = shown[&id];
            assert_eq!(
                (s.accel.cmd, s.accel.shift, s.accel.key),
                (true, shift, key)
            );
            // A press goes to the window as that key: it fires once, and the text field gets it
            // before the keymap does.
            let Source::Keymap(chord) = s.source else {
                panic!("{id:?} runs directly")
            };
            assert_eq!(
                chord.mods,
                Mods {
                    cmd: true,
                    alt: false,
                    shift
                }
            );
            assert_eq!(
                chord_text(&chord).unwrap(),
                if shift {
                    "Z".to_owned()
                } else {
                    key.to_string()
                }
            );
        }
        // The video editor's undo and redo are the same keys, reached through the window.
        assert_eq!(mac().chords(Action::EditUndo), [chord(CMD, Key::Char('z'))]);
    }

    #[test]
    fn a_user_key_on_an_editing_chord_cannot_take_it_from_the_edit_menu() {
        let mut map = mac();
        map.set_chords(Action::NewTab, vec![chord(CMD, Key::Char('c'))]);
        let all = accelerators(&map);
        let c: Vec<_> = all
            .iter()
            .filter(|(_, s)| s.accel.key == 'c' && !s.accel.shift)
            .collect();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].0, Id::Copy);
    }

    #[test]
    fn plain_keys_are_hints_in_the_title_never_accelerators() {
        let map = mac();
        let hints: HashMap<Id, String> = hints(&map).into_iter().collect();
        assert!(
            hints[&Id::PlayPause].contains("Space"),
            "{:?}",
            hints.get(&Id::PlayPause)
        );
        assert!(hints[&Id::Back5].contains('←'));
        // An item holding a real accelerator has no hint, and none of the hints is one.
        let accel = shown(&map);
        for id in hints.keys() {
            assert!(
                !accel.contains_key(id),
                "{id:?} double: accelerator and hint"
            );
        }
        // Nothing without a key, nothing for the Edit menu's own items.
        assert!(!hints.contains_key(&Id::Copy));
        assert!(!hints.contains_key(&Id::MainWindow));
        let t = titled("Play", Some("Space"));
        assert!(
            t.starts_with("Play") && t.ends_with("Space") && t.len() > 9,
            "{t:?}"
        );
        assert_eq!(titled("Play", None), "Play");
    }

    /// Save frame's Cmd+C (Copy's in the Edit menu), or a key the user gave two actions: the
    /// item that does not hold it shows no hint of it either.
    #[test]
    fn no_hint_shows_a_key_another_item_holds() {
        let mut map = mac();
        let cmd_k = chord(CMD, Key::Char('k'));
        map.set_chords(Action::PlayPause, vec![cmd_k]);
        map.set_chords(Action::Mute, vec![cmd_k, chord(Mods::NONE, Key::Char('m'))]);
        let held: HashSet<Accel> = accelerators(&map)
            .into_iter()
            .map(|(_, s)| s.accel)
            .collect();
        for (id, text) in hints(&map) {
            let action = shown_action(id).unwrap();
            for c in map.chords(action) {
                if let Some(a) = menu_key(*c)
                    && held.contains(&a)
                {
                    assert!(
                        !text.contains(&c.label_compact(true)),
                        "{id:?} shows {text}, which another item holds"
                    );
                }
            }
        }
        let h: HashMap<Id, String> = hints(&map).into_iter().collect();
        assert_eq!(h.get(&Id::Mute).map(String::as_str), Some("M"));
    }

    #[test]
    fn hints_follow_the_keymap() {
        let mut map = mac();
        map.set_chords(
            Action::PlayPause,
            vec![chord(
                Mods {
                    shift: true,
                    alt: true,
                    ..CMD
                },
                Key::Char('p'),
            )],
        );
        let h: HashMap<Id, String> = hints(&map).into_iter().collect();
        // A key with Command that the menu holds becomes an accelerator, not a hint.
        assert!(!h.contains_key(&Id::PlayPause));
        assert_eq!(shown(&map)[&Id::PlayPause].accel.key, 'p');
        map.set_chords(Action::PlayPause, vec![]);
        assert!(!hints(&map).iter().any(|(id, _)| *id == Id::PlayPause));
    }

    #[test]
    fn keys_read_the_mac_way() {
        let c = |mods, key| chord(mods, key).label_compact(true);
        assert_eq!(c(Mods::NONE, Key::Space), "Space");
        assert_eq!(c(Mods::NONE, Key::Left), "←");
        assert_eq!(
            c(
                Mods {
                    shift: true,
                    ..Mods::NONE
                },
                Key::Right
            ),
            "⇧→"
        );
        assert_eq!(c(Mods { shift: true, ..CMD }, Key::Char('z')), "⇧⌘Z");
        assert_eq!(c(Mods { alt: true, ..CMD }, Key::Char(',')), "⌥⌘,");
    }

    #[test]
    fn the_systems_own_keys_and_keys_that_are_not_characters_are_left_out() {
        for key in ['q', 'h', 'm'] {
            assert_eq!(menu_key(chord(CMD, Key::Char(key))), None, "{key}");
        }
        for key in [Key::Space, Key::Left, Key::Tab, Key::Enter, Key::Home] {
            assert_eq!(menu_key(chord(CMD, key)), None, "{key:?}");
        }
        assert_eq!(menu_key(chord(Mods::NONE, Key::Char('k'))), None);
    }

    #[test]
    fn a_changed_keymap_changes_the_keys_shown() {
        let mut map = mac();
        // Another key for new windows; the old one is no longer shown.
        map.set_chords(Action::NewWindow, vec![chord(CMD, Key::Char('e'))]);
        let shown = shown(&map);
        assert_eq!(shown[&Id::NewWindow].accel.key, 'e');
        // An action that is off shows nothing.
        map.set_chords(Action::NewTab, vec![]);
        assert!(!self::shown(&map).contains_key(&Id::NewTab));
        // The first chord a menu can hold is the one shown, a plain key before it is skipped.
        map.set_chords(
            Action::OpenFile,
            vec![
                chord(Mods::NONE, Key::Char('o')),
                chord(CMD, Key::Char('p')),
            ],
        );
        assert_eq!(self::shown(&map)[&Id::OpenFile].accel.key, 'p');
    }

    #[test]
    fn two_items_never_show_the_same_key() {
        let mut map = mac();
        // The user gave both actions one key: the earlier item in the menus keeps it.
        let both = chord(CMD, Key::Char('e'));
        map.set_chords(Action::NewWindow, vec![both]);
        map.set_chords(Action::NewTab, vec![both]);
        let all = accelerators(&map);
        let keys: HashSet<_> = all.iter().map(|(_, s)| s.accel).collect();
        assert_eq!(keys.len(), all.len());
        let owner = all
            .iter()
            .find(|(_, s)| s.accel.key == 'e')
            .map(|(id, _)| *id);
        assert_eq!(owner, Some(Id::NewWindow));
    }

    #[test]
    fn the_main_window_has_no_key_while_zoom_reset_has_it() {
        // Cmd+0 resets the zoom (D-102); the Main Window item does not take it over.
        let shown = shown(&mac());
        assert!(shown.contains_key(&Id::ZoomReset));
        assert!(!shown.contains_key(&Id::MainWindow));
    }

    #[test]
    fn a_pressed_key_is_sent_as_text() {
        let shift = Mods { shift: true, ..CMD };
        assert_eq!(
            chord_text(&chord(CMD, Key::Char('w'))).as_deref(),
            Some("w")
        );
        assert_eq!(
            chord_text(&chord(shift, Key::Char('t'))).as_deref(),
            Some("T")
        );
        assert_eq!(
            chord_text(&chord(CMD, Key::Char(','))).as_deref(),
            Some(",")
        );
        assert_eq!(chord_text(&chord(CMD, Key::Left)), None);
    }

    fn state(windows: usize, ctx: Ctx) -> State {
        State {
            windows,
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
    const PHOTO: Ctx = Ctx {
        has_media: false,
        photo: true,
        sequence: true,
        showing_home: false,
        page_history: false,
        folder_up: false,
        editing: false,
        play: false,
    };

    fn on(st: &State) -> Vec<Id> {
        Id::ALL.into_iter().filter(|id| enabled(*id, st)).collect()
    }

    #[test]
    fn with_no_window_only_what_brings_one_back_works() {
        let st = state(0, Ctx::default());
        assert_eq!(
            on(&st),
            [
                Id::Settings,
                Id::Quit,
                Id::NewWindow,
                Id::NewTab,
                Id::OpenFile,
                Id::OpenFolder,
                Id::MainWindow,
                Id::Shortcuts,
                Id::About,
                Id::AppAbout,
            ]
        );
    }

    #[test]
    fn playback_waits_for_a_video() {
        let playback = [
            Id::PlayPause,
            Id::PrevVideo,
            Id::NextVideo,
            Id::Back10,
            Id::Forward10,
            Id::Back5,
            Id::Forward5,
            Id::Slower,
            Id::Faster,
            Id::NormalSpeed,
            Id::Mute,
            Id::Subtitles,
        ];
        for (ctx, want) in [(BROWSE, false), (PHOTO, false), (VIDEO, true)] {
            let st = state(1, ctx);
            for id in playback {
                assert_eq!(enabled(id, &st), want, "{id:?} with {ctx:?}");
            }
        }
    }

    #[test]
    fn picture_in_picture_waits_for_a_video_and_is_in_the_view_menu() {
        for (ctx, want) in [(BROWSE, false), (PHOTO, false), (VIDEO, true)] {
            assert_eq!(enabled(Id::Pip, &state(1, ctx)), want, "{ctx:?}");
        }
        assert_eq!(command(Id::Pip), Command::Act(Action::PipToggle));
        let view = menus()
            .into_iter()
            .find(|m| m.title == Some("view"))
            .expect("a View menu");
        assert!(view.items.contains(&Item::Entry(Id::Pip)));
    }

    #[test]
    fn play_on_a_device_waits_for_a_video_and_is_in_the_view_menu() {
        for (ctx, want) in [(BROWSE, false), (PHOTO, false), (VIDEO, true)] {
            assert_eq!(enabled(Id::Cast, &state(1, ctx)), want, "{ctx:?}");
        }
        assert_eq!(command(Id::Cast), Command::Act(Action::CastToggle));
        let view = menus()
            .into_iter()
            .find(|m| m.title == Some("view"))
            .expect("a View menu");
        assert!(view.items.contains(&Item::Entry(Id::Cast)));
    }

    #[test]
    fn full_screen_belongs_to_the_viewers_and_the_rest_to_every_window() {
        for (ctx, want) in [(BROWSE, false), (PHOTO, true), (VIDEO, true)] {
            assert_eq!(enabled(Id::Fullscreen, &state(1, ctx)), want, "{ctx:?}");
            for id in [
                Id::NewTab,
                Id::CloseTab,
                Id::CloseWindow,
                Id::ZoomIn,
                Id::ZoomOut,
                Id::ZoomReset,
                Id::Sidebar,
                Id::Theme,
                Id::Minimize,
                Id::ZoomWindow,
                Id::NextTab,
                Id::PrevTab,
                Id::Undo,
                Id::Paste,
                Id::SelectAll,
            ] {
                assert!(enabled(id, &state(1, ctx)), "{id:?} with {ctx:?}");
            }
        }
    }

    #[test]
    fn the_finder_needs_a_file() {
        let mut st = state(1, VIDEO);
        assert!(!enabled(Id::Reveal, &st));
        st.has_path = true;
        assert!(enabled(Id::Reveal, &st));
        st.windows = 0;
        assert!(!enabled(Id::Reveal, &st));
    }

    #[test]
    fn the_text_follows_the_state() {
        let mut st = state(1, VIDEO);
        st.paused = true;
        assert_eq!(Id::PlayPause.label_key(&st), "playback-play");
        st.paused = false;
        assert_eq!(Id::PlayPause.label_key(&st), "playback-pause");
        assert_eq!(Id::Fullscreen.label_key(&st), "view-enter-fullscreen");
        st.fullscreen = true;
        assert_eq!(Id::Fullscreen.label_key(&st), "view-exit-fullscreen");
        assert_eq!(Id::Quit.label_key(&st), "app-quit");
    }

    #[test]
    fn edit_keys_are_the_text_fields_own() {
        assert_eq!(EditOp::Paste.key(), ('v', false));
        assert_eq!(EditOp::Redo.key(), ('z', true));
        assert_eq!(EditOp::SelectAll.key(), ('a', false));
    }

    /// The translated texts: every key the model asks for has a branch in `menustrings.slint`,
    /// and every text of that file is in the Japanese catalogue under the context `MenuBar`.
    #[test]
    fn the_texts_are_in_the_catalogue() {
        let slint = include_str!("../../../vuna-ui/ui/menustrings.slint");
        let po = include_str!("../../../../locales/ja/LC_MESSAGES/vuna-app.po");
        let mut asked: Vec<&str> = label_keys();
        asked.sort_unstable();
        asked.dedup();
        for key in &asked {
            assert!(
                slint.contains(&format!("key == \"{key}\"")),
                "menustrings.slint has no text for {key}"
            );
        }
        // The other way round: no branch the model never asks for.
        let branches = slint.matches("if (key == \"").count();
        assert_eq!(
            branches,
            asked.len(),
            "a branch of menustrings.slint is unused"
        );
        let mut texts = 0;
        for line in slint.lines() {
            let Some(rest) = line.split("@tr(\"MenuBar\" => \"").nth(1) else {
                continue;
            };
            let text = &rest[..rest.find('"').expect("closing quote")];
            texts += 1;
            assert!(
                po.contains(&format!("msgctxt \"MenuBar\"\nmsgid \"{text}\"\nmsgstr \"")),
                "{text} is not translated"
            );
        }
        assert_eq!(texts, branches);
    }
}
