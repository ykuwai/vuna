//! The key handling of keys.rs as it was before the keymap (a verbatim port of its cascade,
//! with the app's predicates in `Ctx`), kept as the oracle for the new dispatch. The test at
//! the bottom feeds both every key with every modifier in every context and says where they
//! differ. A difference is either on `allowed` (a deliberate tightening, listed in D-102) or a
//! bug.

use super::{Action, Class, Ctx, KeyChord, Keymap, classify};
use slint::platform::Key;
use std::borrow::Cow;

struct Press<'a> {
    text: &'a str,
    lower: String,
    ctrl: bool,
    shift: bool,
    alt: bool,
    meta: bool,
}

impl Press<'_> {
    fn cmd(&self) -> bool {
        self.ctrl || self.meta
    }

    fn is(&self, key: Key) -> bool {
        self.text == String::from(char::from(key))
    }

    fn digit(&self) -> Option<u8> {
        match self.text.as_bytes() {
            [d @ b'0'..=b'9'] => Some(d - b'0'),
            _ => None,
        }
    }
}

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

#[allow(clippy::too_many_arguments)]
pub fn legacy(
    text: &str,
    ctrl: bool,
    shift: bool,
    alt: bool,
    meta: bool,
    ctx: &Ctx,
    palette_open: bool,
    mac: bool,
) -> Class {
    let text = cased(text, shift);
    let p = Press {
        lower: text.to_ascii_lowercase(),
        text: &text,
        ctrl,
        shift,
        alt,
        meta,
    };
    if let Some(c) = global(&p, ctx, palette_open) {
        return c;
    }
    if !ctx.has_media {
        return Class::Unhandled;
    }
    player(&p, mac)
}

fn global(p: &Press, ctx: &Ctx, palette_open: bool) -> Option<Class> {
    let palette_key = p.cmd() && !p.shift && !p.alt && p.lower == "k";
    if palette_open && !palette_key && !p.is(Key::Escape) {
        return Some(Class::Swallow);
    }
    if p.is(Key::Escape) {
        return Some(Class::Escape);
    }
    if p.cmd()
        && let Some(a) = command(p)
    {
        return Some(Class::Act(a));
    }
    if p.alt && !p.cmd() && p.is(Key::Home) {
        return Some(Class::Act(Action::GoHome));
    }
    if (p.alt && !p.ctrl && (p.is(Key::LeftArrow) || p.is(Key::RightArrow)))
        || (p.meta && (p.text == "[" || p.text == "]"))
    {
        let forward = p.is(Key::RightArrow) || p.text == "]";
        if ctx.showing_home {
            return Some(Class::Act(if forward {
                Action::HistoryForward
            } else {
                Action::HistoryBack
            }));
        }
    }
    if p.alt && p.is(Key::UpArrow) && ctx.showing_home && ctx.folder_up {
        return Some(Class::Act(Action::FolderUp));
    }
    if p.text == "?" {
        return Some(Class::Act(Action::ShortcutsHelp));
    }
    if p.text == "/" && !p.cmd() && !p.alt {
        return Some(Class::Act(Action::SearchFocus));
    }
    None
}

fn command(p: &Press) -> Option<Action> {
    let (shift, alt) = (p.shift, p.alt);
    Some(match p.lower.as_str() {
        "," if !shift && !alt => Action::Settings,
        "k" if !shift && !alt => Action::CommandPalette,
        "c" if !shift && !alt => Action::CopyFrame,
        "c" if shift => Action::CopyPath,
        "l" if shift => Action::ThemeToggle,
        "t" if shift => Action::ReopenTab,
        "a" if shift => Action::TabSwitcher,
        "o" => Action::OpenFile,
        "t" if !shift => Action::NewTab,
        "n" if !shift && !alt => Action::NewWindow,
        "w" if shift && !alt => Action::CloseWindow,
        "b" => Action::SidebarToggle,
        "w" => Action::CloseTab,
        "f" if !shift => Action::SearchFocus,
        _ => return tabs(p),
    })
}

fn tabs(p: &Press) -> Option<Action> {
    if p.ctrl && (p.text == "\t" || p.is(Key::Backtab)) {
        return Some(if p.shift || p.is(Key::Backtab) {
            Action::TabPrev
        } else {
            Action::TabNext
        });
    }
    if p.ctrl && (p.is(Key::PageDown) || p.is(Key::PageUp)) {
        return Some(if p.is(Key::PageUp) {
            Action::TabPrev
        } else {
            Action::TabNext
        });
    }
    if let Some(n @ 1..=9) = p.digit() {
        return Some(go_tab(n));
    }
    if !p.alt {
        return match p.text {
            "+" | "=" => Some(Action::ZoomIn),
            "-" | "_" => Some(Action::ZoomOut),
            "0" if !p.shift => Some(Action::ZoomReset),
            _ => None,
        };
    }
    None
}

fn go_tab(n: u8) -> Action {
    Action::ALL
        .iter()
        .copied()
        .find(|a| a.as_str() == format!("go-tab-{n}"))
        .unwrap()
}

fn seek_percent(n: u8) -> Action {
    Action::ALL
        .iter()
        .copied()
        .find(|a| a.as_str() == format!("seek-percent-{n}"))
        .unwrap()
}

fn player(p: &Press, mac: bool) -> Class {
    let chapter_mod = if mac { p.alt } else { p.ctrl };
    if (p.ctrl || p.meta || p.alt)
        && !(chapter_mod && (p.is(Key::LeftArrow) || p.is(Key::RightArrow)))
    {
        return Class::Unhandled;
    }
    let a = match p.text {
        "k" | " " => Action::PlayPause,
        "j" => Action::SeekBack10,
        "l" => Action::SeekForward10,
        "[" => Action::SeekBack60,
        "]" => Action::SeekForward60,
        _ if p.is(Key::LeftArrow) && chapter_mod => Action::ChapterPrev,
        _ if p.is(Key::RightArrow) && chapter_mod => Action::ChapterNext,
        _ if p.is(Key::LeftArrow) => Action::SeekBack5,
        _ if p.is(Key::RightArrow) => Action::SeekForward5,
        _ if p.is(Key::UpArrow) => Action::VolumeUp,
        _ if p.is(Key::DownArrow) => Action::VolumeDown,
        _ if p.is(Key::Home) => Action::SeekStart,
        _ if p.is(Key::End) => Action::SeekEnd,
        "m" => Action::Mute,
        "f" => Action::Fullscreen,
        "c" => Action::SubtitlesToggle,
        "b" => Action::BookmarkAdd,
        "s" => Action::FavoriteToggle,
        "N" => Action::NextVideo,
        "P" => Action::PrevVideo,
        "C" => Action::SubtitleTrackNext,
        "+" => Action::SubtitleBigger,
        "-" => Action::SubtitleSmaller,
        "a" => Action::AudioTrackNext,
        "," => Action::FrameBack,
        "." => Action::FrameForward,
        "<" => Action::SpeedDown,
        ">" => Action::SpeedUp,
        _ => match p.digit() {
            Some(d) if !p.shift => seek_percent(d),
            _ => return Class::Unhandled,
        },
    };
    Class::Act(a)
}

/// Every text a key can report, for the comparison.
fn texts() -> Vec<String> {
    let mut t: Vec<String> = ('a'..='z')
        .chain('A'..='Z')
        .chain('0'..='9')
        .map(String::from)
        .collect();
    for c in ",./?<>+-=_[]\\;:'\"`~!@#$%^&*(){}|éあ".chars() {
        t.push(c.to_string());
    }
    t.push(" ".into());
    for k in [
        Key::Backspace,
        Key::Tab,
        Key::Backtab,
        Key::Return,
        Key::Escape,
        Key::Delete,
        Key::UpArrow,
        Key::DownArrow,
        Key::LeftArrow,
        Key::RightArrow,
        Key::Home,
        Key::End,
        Key::PageUp,
        Key::PageDown,
        Key::Insert,
        Key::F1,
        Key::F5,
        Key::F12,
        Key::Shift,
        Key::Control,
        Key::Alt,
        Key::Meta,
        Key::CapsLock,
        Key::Menu,
    ] {
        t.push(String::from(char::from(k)));
    }
    t.push(String::new());
    t
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
enum Why {
    /// Windows and Linux: the Super key used to count as Ctrl for most shortcuts.
    SuperKey,
    /// The old code ignored the modifiers it did not look at (Shift on Ctrl+O, Alt on
    /// Ctrl+1 ...). A chord is exact now.
    ExtraModifier,
    /// macOS: Control is a separate key that counts as Mod, so Ctrl+Tab and ⌘[ work as
    /// documented (the old code read Slint's remapped flags in the wrong places).
    MacRemap,
    /// Shift is not part of a chord for a symbol (`<` `?` `+` ...): Ctrl+Shift+, is Ctrl+,.
    ShiftOnSymbol,
    /// The keys that scroll a page (D-127) are new: the old cascade did nothing with them.
    Scrolling,
    /// The arrow keys and Space walk over the cards of a listing and pick them: new, the old
    /// cascade did nothing with them on a page.
    TileFocus,
    /// Selecting every card of a page is new: the old cascade did nothing with Ctrl+A.
    Selecting,
    /// E opens the video editor (phase E4) or the photo editor: new, the old cascade did nothing
    /// with it.
    Editor,
    /// The A-B repeat, the subtitle and audio delays, adding a chapter, saving a frame and taking
    /// the scene as the thumbnail are new:
    /// the old cascade did nothing with their keys.
    Playback,
    /// Shift+Space plays the original while the video editor is open: the old cascade took it
    /// for the Space of play and pause.
    EditPlayOriginal,
    /// Picture in picture is new: the old cascade did nothing with Ctrl+Shift+P.
    PictureInPicture,
}

/// Whether the difference between the old and the new answer is one of the deliberate ones,
/// and says which. Each kind is checked, not just assumed.
#[allow(clippy::too_many_arguments)]
fn allowed(
    map: &Keymap,
    (text, ctrl, shift, alt, meta): (&str, bool, bool, bool, bool),
    ctx: &Ctx,
    palette_open: bool,
    old: Class,
    new: Class,
) -> Option<Why> {
    let mac = map.mac();
    if old == Class::Unhandled
        && matches!(
            new,
            Class::Act(
                Action::ScrollPageUp
                    | Action::ScrollPageDown
                    | Action::ScrollTop
                    | Action::ScrollBottom
                    | Action::ScrollLineUp
                    | Action::ScrollLineDown
            )
        )
    {
        return Some(Why::Scrolling);
    }
    if old == Class::Unhandled
        && matches!(
            new,
            Class::Act(
                Action::TileLeft
                    | Action::TileRight
                    | Action::TileUp
                    | Action::TileDown
                    | Action::TileExtendLeft
                    | Action::TileExtendRight
                    | Action::TileExtendUp
                    | Action::TileExtendDown
                    | Action::TileToggle
                    | Action::TileRange
            )
        )
    {
        return Some(Why::TileFocus);
    }
    if old == Class::Unhandled && matches!(new, Class::Act(Action::SelectAll)) {
        return Some(Why::Selecting);
    }
    if old == Class::Unhandled && matches!(new, Class::Act(Action::EditToggle | Action::PhotoEdit))
    {
        return Some(Why::Editor);
    }
    if old == Class::Unhandled
        && matches!(
            new,
            Class::Act(
                Action::AbLoop
                    | Action::AbLoopClear
                    | Action::SubtitleDelayEarlier
                    | Action::SubtitleDelayLater
                    | Action::AudioDelayEarlier
                    | Action::AudioDelayLater
                    | Action::ChapterAdd
                    | Action::SaveFrame
                    | Action::ThumbnailHere
            )
        )
    {
        return Some(Why::Playback);
    }
    if old == Class::Act(Action::PlayPause) && new == Class::Act(Action::EditPlayOriginal) {
        return Some(Why::EditPlayOriginal);
    }
    if old == Class::Unhandled && matches!(new, Class::Act(Action::PipToggle)) {
        return Some(Why::PictureInPicture);
    }
    if meta && !mac {
        // The Super key is no modifier of ours: the key does nothing (or the gates answer).
        return matches!(new, Class::Unhandled | Class::Swallow | Class::Escape)
            .then_some(Why::SuperKey);
    }
    if meta && mac {
        // Control counts as Mod: the same as the event with ⌘ in its place.
        let same = classify(map, text, true, shift, alt, false, ctx, palette_open);
        return (new == same).then_some(Why::MacRemap);
    }
    if let (Class::Unhandled, Class::Act(b)) = (old, new)
        && shift
        && text.chars().all(|c| !c.is_alphanumeric())
    {
        // Shift does not count for a symbol the keyboard typed: the chord is the character.
        // The event is the same as the one without Shift, which the old code took.
        let plain = classify(map, text, ctrl, false, alt, meta, ctx, palette_open);
        return (plain == Class::Act(b)).then_some(Why::ShiftOnSymbol);
    }
    if mac && ctrl && (text == "[" || text == "]") && !shift && !alt {
        // ⌘[ and ⌘] go back and forward, as documented.
        return matches!(
            new,
            Class::Act(Action::HistoryBack | Action::HistoryForward)
        )
        .then_some(Why::MacRemap);
    }
    // The old cascade looked at some modifiers only (Shift on Ctrl+O, Alt on Ctrl+1, Ctrl on
    // `?`). A chord is exact now: the old action is gone, and only for keys that are not
    // one of its own.
    if let Class::Act(a) = old
        && matches!(new, Class::Unhandled)
    {
        let chord = KeyChord::from_event(text, ctrl, shift, alt, meta, mac);
        let own = chord.is_some_and(|c| a.defaults(mac).contains(&c));
        return (!own).then_some(Why::ExtraModifier);
    }
    None
}

#[test]
fn the_new_dispatch_matches_the_old_cascade() {
    use std::collections::BTreeMap;
    let ctxs = [
        Ctx {
            has_media: true,
            photo: false,
            sequence: false,
            showing_home: false,
            page_history: false,
            folder_up: false,
            editing: false,
            play: false,
        },
        Ctx {
            has_media: false,
            photo: false,
            sequence: false,
            showing_home: true,
            page_history: true,
            folder_up: false,
            editing: false,
            play: false,
        },
        Ctx {
            has_media: false,
            photo: false,
            sequence: false,
            showing_home: true,
            page_history: true,
            folder_up: true,
            editing: false,
            play: false,
        },
        Ctx::default(),
    ];
    let mut allowed_count: BTreeMap<Why, usize> = BTreeMap::new();
    let mut bad: Vec<String> = Vec::new();
    for mac in [false, true] {
        let map = Keymap::new(mac);
        for ctx in &ctxs {
            for palette_open in [false, true] {
                for text in texts() {
                    for bits in 0..16u8 {
                        let (ctrl, shift, alt, meta) =
                            (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
                        let old = legacy(&text, ctrl, shift, alt, meta, ctx, palette_open, mac);
                        let new = classify(&map, &text, ctrl, shift, alt, meta, ctx, palette_open);
                        if old == new {
                            continue;
                        }
                        match allowed(&map, (&text, ctrl, shift, alt, meta), ctx, palette_open, old, new) {
                            Some(why) => *allowed_count.entry(why).or_default() += 1,
                            None => bad.push(format!(
                                "{text:?} ctrl={ctrl} shift={shift} alt={alt} meta={meta} mac={mac} {ctx:?} palette={palette_open}: old {old:?}, new {new:?}"
                            )),
                        }
                    }
                }
            }
        }
    }
    eprintln!("allowed divergences: {allowed_count:?}");
    assert!(
        bad.is_empty(),
        "{} unexplained differences, first ones:\n{}",
        bad.len(),
        bad.iter().take(40).cloned().collect::<Vec<_>>().join("\n")
    );
}
