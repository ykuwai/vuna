//! The mapping from a key event to an action, tested end to end without a window.

use super::*;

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
const PAGE: Ctx = Ctx {
    has_media: false,
    photo: false,
    sequence: false,
    showing_home: true,
    page_history: true,
    folder_up: true,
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

const EDITING: Ctx = Ctx {
    editing: true,
    ..VIDEO
};
const NONE: (bool, bool, bool) = (false, false, false);
const CMD: (bool, bool, bool) = (true, false, false);
const SHIFT: (bool, bool, bool) = (false, true, false);
const CMD_SHIFT: (bool, bool, bool) = (true, true, false);
const ALT: (bool, bool, bool) = (false, false, true);

fn key(k: SlintKey) -> String {
    String::from(char::from(k))
}

/// One documented shortcut: the key's text, the modifiers (ctrl, shift, alt), the context it is
/// pressed in and the action it must run.
type Case = (String, (bool, bool, bool), Ctx, Action);

fn case(text: &str, mods: (bool, bool, bool), ctx: Ctx, action: Action) -> Case {
    (text.to_string(), mods, ctx, action)
}

fn press(map: &Keymap, text: &str, mods: (bool, bool, bool), ctx: &Ctx, palette: bool) -> Class {
    classify(map, text, mods.0, mods.1, mods.2, false, ctx, palette)
}

/// Every shortcut of docs/ja/shortcuts.md that works today, as the application receives it.
/// `mac` picks the platform's chapter keys.
fn documented(mac: bool) -> Vec<Case> {
    let mut t = vec![
        case("k", NONE, VIDEO, Action::PlayPause),
        case(" ", NONE, VIDEO, Action::PlayPause),
        case("j", NONE, VIDEO, Action::SeekBack10),
        case("l", NONE, VIDEO, Action::SeekForward10),
        case(&key(SlintKey::LeftArrow), NONE, VIDEO, Action::SeekBack5),
        case(
            &key(SlintKey::RightArrow),
            NONE,
            VIDEO,
            Action::SeekForward5,
        ),
        case(&key(SlintKey::UpArrow), NONE, VIDEO, Action::VolumeUp),
        case(&key(SlintKey::DownArrow), NONE, VIDEO, Action::VolumeDown),
        case("m", NONE, VIDEO, Action::Mute),
        case("f", NONE, VIDEO, Action::Fullscreen),
        case("c", NONE, VIDEO, Action::SubtitlesToggle),
        case("+", NONE, VIDEO, Action::SubtitleBigger),
        case("-", NONE, VIDEO, Action::SubtitleSmaller),
        case(",", NONE, VIDEO, Action::FrameBack),
        case(".", NONE, VIDEO, Action::FrameForward),
        case("<", NONE, VIDEO, Action::SpeedDown),
        case(">", NONE, VIDEO, Action::SpeedUp),
        case(&key(SlintKey::Home), NONE, VIDEO, Action::SeekStart),
        case(&key(SlintKey::End), NONE, VIDEO, Action::SeekEnd),
        case("N", SHIFT, VIDEO, Action::NextVideo),
        case("P", SHIFT, VIDEO, Action::PrevVideo),
        case("/", NONE, VIDEO, Action::SearchFocus),
        case("/", NONE, PAGE, Action::SearchFocus),
        case("f", CMD, PAGE, Action::SearchFocus),
        case("?", NONE, PAGE, Action::ShortcutsHelp),
        case("?", SHIFT, VIDEO, Action::ShortcutsHelp),
        case("b", NONE, VIDEO, Action::BookmarkAdd),
        case("B", SHIFT, VIDEO, Action::ChapterAdd),
        case("r", NONE, VIDEO, Action::AbLoop),
        case("R", SHIFT, VIDEO, Action::AbLoopClear),
        case("z", NONE, VIDEO, Action::SubtitleDelayEarlier),
        case("Z", SHIFT, VIDEO, Action::SubtitleDelayLater),
        case("d", NONE, VIDEO, Action::AudioDelayEarlier),
        case("D", SHIFT, VIDEO, Action::AudioDelayLater),
        case("s", CMD, VIDEO, Action::SaveFrame),
        // The scene on screen as the video's thumbnail: plain Shift+T, apart from Mod+Shift+T
        // (reopen the closed tab).
        case("T", SHIFT, VIDEO, Action::ThumbnailHere),
        case("T", CMD_SHIFT, VIDEO, Action::ReopenTab),
        case("s", NONE, VIDEO, Action::FavoriteToggle),
        case("a", NONE, VIDEO, Action::AudioTrackNext),
        case("C", SHIFT, VIDEO, Action::SubtitleTrackNext),
        case("[", NONE, VIDEO, Action::SeekBack60),
        case("]", NONE, VIDEO, Action::SeekForward60),
        case("b", CMD, VIDEO, Action::SidebarToggle),
        case("b", CMD, PAGE, Action::SidebarToggle),
        case("T", CMD_SHIFT, PAGE, Action::ReopenTab),
        case("L", CMD_SHIFT, PAGE, Action::ThemeToggle),
        case(",", CMD, PAGE, Action::Settings),
        case(&key(SlintKey::Home), ALT, PAGE, Action::GoHome),
        case(&key(SlintKey::Home), ALT, VIDEO, Action::GoHome),
        case(&key(SlintKey::LeftArrow), ALT, PAGE, Action::HistoryBack),
        case(
            &key(SlintKey::RightArrow),
            ALT,
            PAGE,
            Action::HistoryForward,
        ),
        case("+", CMD, PAGE, Action::ZoomIn),
        case("=", CMD, PAGE, Action::ZoomIn),
        case("-", CMD, PAGE, Action::ZoomOut),
        case("_", CMD, PAGE, Action::ZoomOut),
        case("0", CMD, PAGE, Action::ZoomReset),
        case(&key(SlintKey::UpArrow), ALT, PAGE, Action::FolderUp),
        case("C", CMD_SHIFT, VIDEO, Action::CopyPath),
        case("c", CMD, VIDEO, Action::CopyFrame),
        case("t", CMD, PAGE, Action::NewTab),
        case("w", CMD, VIDEO, Action::CloseTab),
        case("n", CMD, PAGE, Action::NewWindow),
        case("W", CMD_SHIFT, VIDEO, Action::CloseWindow),
        case("P", CMD_SHIFT, VIDEO, Action::PipToggle),
        case("o", CMD, PAGE, Action::OpenFile),
        case(&key(SlintKey::Tab), CMD, PAGE, Action::TabNext),
        case(&key(SlintKey::Tab), CMD_SHIFT, PAGE, Action::TabPrev),
        case(&key(SlintKey::Backtab), CMD, PAGE, Action::TabPrev),
        case(&key(SlintKey::PageDown), CMD, PAGE, Action::TabNext),
        case(&key(SlintKey::PageUp), CMD, PAGE, Action::TabPrev),
        case("A", CMD_SHIFT, PAGE, Action::TabSwitcher),
        case("a", CMD, PAGE, Action::SelectAll),
        case("k", CMD, PAGE, Action::CommandPalette),
        case(&key(SlintKey::PageUp), NONE, PAGE, Action::ScrollPageUp),
        case(" ", SHIFT, PAGE, Action::TileRange),
        case(&key(SlintKey::PageDown), NONE, PAGE, Action::ScrollPageDown),
        case(" ", NONE, PAGE, Action::TileToggle),
        case(&key(SlintKey::Home), NONE, PAGE, Action::ScrollTop),
        case(&key(SlintKey::End), NONE, PAGE, Action::ScrollBottom),
        case(&key(SlintKey::UpArrow), NONE, PAGE, Action::TileUp),
        case(&key(SlintKey::DownArrow), NONE, PAGE, Action::TileDown),
        case(&key(SlintKey::LeftArrow), NONE, PAGE, Action::TileLeft),
        case(&key(SlintKey::RightArrow), NONE, PAGE, Action::TileRight),
        case(&key(SlintKey::UpArrow), SHIFT, PAGE, Action::TileExtendUp),
        case(
            &key(SlintKey::DownArrow),
            SHIFT,
            PAGE,
            Action::TileExtendDown,
        ),
        case(
            &key(SlintKey::LeftArrow),
            SHIFT,
            PAGE,
            Action::TileExtendLeft,
        ),
        case(
            &key(SlintKey::RightArrow),
            SHIFT,
            PAGE,
            Action::TileExtendRight,
        ),
        case("k", CMD, VIDEO, Action::CommandPalette),
    ];
    // The photo viewer's keys.
    t.extend([
        case(&key(SlintKey::RightArrow), NONE, PHOTO, Action::PhotoNext),
        case("l", NONE, PHOTO, Action::PhotoNext),
        case(&key(SlintKey::PageDown), NONE, PHOTO, Action::PhotoNext),
        case("N", SHIFT, PHOTO, Action::PhotoNext),
        case("n", NONE, PHOTO, Action::PhotoNext),
        case(" ", NONE, PHOTO, Action::PhotoNext),
        case(&key(SlintKey::LeftArrow), NONE, PHOTO, Action::PhotoPrev),
        case("j", NONE, PHOTO, Action::PhotoPrev),
        case(&key(SlintKey::PageUp), NONE, PHOTO, Action::PhotoPrev),
        case("P", SHIFT, PHOTO, Action::PhotoPrev),
        case("p", NONE, PHOTO, Action::PhotoPrev),
        case(" ", SHIFT, PHOTO, Action::PhotoPrev),
        case(&key(SlintKey::Home), NONE, PHOTO, Action::PhotoFirst),
        case(&key(SlintKey::End), NONE, PHOTO, Action::PhotoLast),
        case("+", NONE, PHOTO, Action::PhotoZoomIn),
        case("=", NONE, PHOTO, Action::PhotoZoomIn),
        case("-", NONE, PHOTO, Action::PhotoZoomOut),
        case("0", NONE, PHOTO, Action::PhotoFit),
        case("2", NONE, PHOTO, Action::PhotoFill),
        case(&key(SlintKey::UpArrow), NONE, PHOTO, Action::PhotoPanUp),
        case(&key(SlintKey::DownArrow), NONE, PHOTO, Action::PhotoPanDown),
        case(
            &key(SlintKey::LeftArrow),
            SHIFT,
            PHOTO,
            Action::PhotoPanLeft,
        ),
        case(
            &key(SlintKey::RightArrow),
            SHIFT,
            PHOTO,
            Action::PhotoPanRight,
        ),
        case("k", NONE, PHOTO, Action::PhotoSlideshow),
        // S is the favorite on a photo as on a video, as an action of its own for each scope.
        case("s", NONE, PHOTO, Action::PhotoFavorite),
        case("c", NONE, PHOTO, Action::PhotoCopy),
        case("O", SHIFT, PHOTO, Action::PhotoOpenExternal),
        case("E", SHIFT, PHOTO, Action::PhotoReveal),
        case("I", SHIFT, PHOTO, Action::PhotoInfo),
        case(
            "i",
            NONE,
            Ctx {
                play: true,
                ..OVERLAY_VIDEO
            },
            Action::MiniPlayer,
        ),
        case(
            "t",
            NONE,
            Ctx {
                play: true,
                ..OVERLAY_VIDEO
            },
            Action::Theater,
        ),
        // E opens the photo editor; Shift+E still shows the photo in its folder.
        case("e", NONE, PHOTO, Action::PhotoEdit),
        case("f", NONE, PHOTO, Action::Fullscreen),
        case("c", CMD, PHOTO, Action::CopyFrame),
        case("w", CMD, PHOTO, Action::CloseTab),
        case("t", CMD, PHOTO, Action::NewTab),
        // The video editor (phase E4): E opens it; the rest work while it is open.
        case("e", NONE, VIDEO, Action::EditToggle),
        case("x", NONE, EDITING, Action::EditSplit),
        case("i", NONE, EDITING, Action::EditStartHere),
        case("o", NONE, EDITING, Action::EditEndHere),
        case("z", CMD, EDITING, Action::EditUndo),
        case("v", CMD, EDITING, Action::EditPaste),
        case("Z", CMD_SHIFT, EDITING, Action::EditRedo),
        case("p", NONE, EDITING, Action::EditPreview),
        // Space plays the result (the same action as K), Shift+Space the original.
        case(" ", NONE, EDITING, Action::PlayPause),
        case(" ", SHIFT, EDITING, Action::EditPlayOriginal),
        // The player's own keys keep working while editing.
        case("k", NONE, EDITING, Action::PlayPause),
    ]);
    // 0 to 9 seek, Ctrl+1 to Ctrl+9 pick a tab.
    for n in 0..=9u8 {
        let a = format!("seek-percent-{n}").parse().unwrap();
        t.push(case(&n.to_string(), NONE, VIDEO, a));
    }
    for n in 1..=9u8 {
        let a = format!("go-tab-{n}").parse().unwrap();
        t.push(case(&n.to_string(), CMD, PAGE, a));
        t.push(case(&n.to_string(), CMD, VIDEO, a));
    }
    if mac {
        t.push(case(
            &key(SlintKey::LeftArrow),
            ALT,
            VIDEO,
            Action::ChapterPrev,
        ));
        t.push(case(
            &key(SlintKey::RightArrow),
            ALT,
            VIDEO,
            Action::ChapterNext,
        ));
        t.push(case("[", CMD, PAGE, Action::HistoryBack));
        t.push(case("]", CMD, PAGE, Action::HistoryForward));
    } else {
        t.push(case(
            &key(SlintKey::LeftArrow),
            CMD,
            VIDEO,
            Action::ChapterPrev,
        ));
        t.push(case(
            &key(SlintKey::RightArrow),
            CMD,
            VIDEO,
            Action::ChapterNext,
        ));
    }
    t
}

#[test]
fn every_documented_default_shortcut_runs_its_action() {
    for mac in [false, true] {
        let map = Keymap::new(mac);
        for (text, mods, ctx, want) in documented(mac) {
            assert_eq!(
                press(&map, &text, mods, &ctx, false),
                Class::Act(want),
                "{text:?} {mods:?} mac={mac}"
            );
        }
    }
}

#[test]
fn every_default_key_of_every_action_is_in_the_table_or_not_documented() {
    // The table above names every default chord that is documented: the ones it leaves out are
    // the actions without a default and the palette-only ones.
    let map = Keymap::new(false);
    let listed: Vec<Action> = documented(false).iter().map(|c| c.3).collect();
    for a in Action::ALL {
        if !map.chords(*a).is_empty() {
            assert!(listed.contains(a), "{a:?} has keys but no row in the table");
        }
    }
}

#[test]
fn a_photo_tab_has_its_own_keys_and_none_of_the_videos() {
    let map = Keymap::new(false);
    // The same keys mean different things in front of a video and in front of a photo.
    let right = key(SlintKey::RightArrow);
    assert_eq!(
        press(&map, &right, NONE, &VIDEO, false),
        Class::Act(Action::SeekForward5)
    );
    assert_eq!(
        press(&map, &right, NONE, &PHOTO, false),
        Class::Act(Action::PhotoNext)
    );
    assert_eq!(
        press(&map, " ", NONE, &VIDEO, false),
        Class::Act(Action::PlayPause)
    );
    assert_eq!(
        press(&map, " ", NONE, &PHOTO, false),
        Class::Act(Action::PhotoNext)
    );
    // Nothing of the player runs on a photo: no mute, no seek digits, no speed, no bookmark.
    for text in ["m", "<", ">", "b", "a", ",", "."] {
        assert_eq!(
            press(&map, text, NONE, &PHOTO, false),
            Class::Unhandled,
            "{text}"
        );
    }
    assert_eq!(
        press(&map, "k", NONE, &PHOTO, false),
        Class::Act(Action::PhotoSlideshow)
    );
    assert_eq!(
        press(&map, "5", NONE, &PHOTO, false),
        Class::Unhandled,
        "the seek digits are the video's"
    );
    // And nothing of the photo's runs on a video or a page.
    for ctx in [VIDEO, PAGE] {
        for text in ["2", "E"] {
            let mods = if text == "E" { SHIFT } else { NONE };
            assert!(
                !matches!(press(&map, text, mods, &ctx, false), Class::Act(a) if a.scope() == Scope::Photo),
                "{text}"
            );
        }
    }
    assert_eq!(
        press(&map, &key(SlintKey::PageDown), NONE, &VIDEO, false),
        Class::Unhandled
    );
    // Esc stays hard-wired.
    assert_eq!(
        press(&map, &key(SlintKey::Escape), NONE, &PHOTO, false),
        Class::Escape
    );
}

/// The scroll keys belong to the browse pages only: a video and a photo keep Home, End, the page
/// keys, Space and the arrows for themselves, and an open palette keeps every key.
#[test]
fn the_scroll_keys_work_on_pages_and_nowhere_else() {
    let map = Keymap::new(false);
    let scrolls: Vec<Action> = Action::ALL
        .iter()
        .copied()
        .filter(|a| {
            matches!(
                a,
                Action::ScrollPageUp
                    | Action::ScrollPageDown
                    | Action::ScrollTop
                    | Action::ScrollBottom
                    | Action::ScrollLineUp
                    | Action::ScrollLineDown
                    | Action::TileLeft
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
        })
        .collect();
    assert_eq!(scrolls.len(), 16);
    for a in &scrolls {
        assert_eq!(a.scope(), Scope::Browse);
        assert!(a.applies(&PAGE) && !a.applies(&VIDEO) && !a.applies(&PHOTO));
    }
    let keys = [
        (key(SlintKey::PageDown), NONE),
        (key(SlintKey::PageUp), NONE),
        (key(SlintKey::Home), NONE),
        (key(SlintKey::End), NONE),
        (key(SlintKey::UpArrow), NONE),
        (key(SlintKey::DownArrow), NONE),
        (key(SlintKey::LeftArrow), SHIFT),
        (key(SlintKey::RightArrow), SHIFT),
        (key(SlintKey::UpArrow), SHIFT),
        (key(SlintKey::DownArrow), SHIFT),
        (" ".to_string(), NONE),
        (" ".to_string(), SHIFT),
    ];
    for (text, mods) in &keys {
        for ctx in [VIDEO, PHOTO] {
            assert!(
                !matches!(press(&map, text, *mods, &ctx, false), Class::Act(a) if scrolls.contains(&a)),
                "{text:?} {mods:?} scrolls in front of a media tab"
            );
        }
        assert_eq!(press(&map, text, *mods, &PAGE, true), Class::Swallow);
    }
    // A page that is behind an open photo overlay does not hear them either.
    let overlay = Ctx {
        showing_home: false,
        page_history: false,
        ..PAGE
    };
    assert_eq!(
        press(&map, &key(SlintKey::PageDown), NONE, &overlay, false),
        Class::Unhandled
    );
    // The video's and the photo's own meanings are untouched.
    assert_eq!(
        press(&map, &key(SlintKey::Home), NONE, &VIDEO, false),
        Class::Act(Action::SeekStart)
    );
    assert_eq!(
        press(&map, &key(SlintKey::PageDown), NONE, &PHOTO, false),
        Class::Act(Action::PhotoNext)
    );
    // The tab keys with Ctrl keep the page keys.
    assert_eq!(
        press(&map, &key(SlintKey::PageDown), CMD, &PAGE, false),
        Class::Act(Action::TabNext)
    );
}

#[test]
fn a_japanese_keyboard_sends_the_character_with_or_without_shift() {
    let map = Keymap::new(false);
    // `?` is Shift+/, `<` and `>` are Shift+, and Shift+. , `+` is Shift+;
    for (text, action, ctx) in [
        ("?", Action::ShortcutsHelp, PAGE),
        ("<", Action::SpeedDown, VIDEO),
        (">", Action::SpeedUp, VIDEO),
        ("+", Action::SubtitleBigger, VIDEO),
    ] {
        for shift in [false, true] {
            assert_eq!(
                press(&map, text, (false, shift, false), &ctx, false),
                Class::Act(action),
                "{text} shift={shift}"
            );
        }
    }
    assert_eq!(
        press(&map, "_", CMD_SHIFT, &PAGE, false),
        Class::Act(Action::ZoomOut)
    );
}

#[test]
fn caps_lock_does_not_change_the_letter_keys() {
    let map = Keymap::new(false);
    // CapsLock sends `K` without Shift: still pause. Shift+n is next video even in lower case.
    assert_eq!(
        press(&map, "K", NONE, &VIDEO, false),
        Class::Act(Action::PlayPause)
    );
    assert_eq!(
        press(&map, "n", SHIFT, &VIDEO, false),
        Class::Act(Action::NextVideo)
    );
    assert_eq!(press(&map, "N", NONE, &VIDEO, false), Class::Unhandled);
}

#[test]
fn keys_work_only_where_they_belong() {
    let map = Keymap::new(false);
    for text in ["k", "j", "m", "f", "5"] {
        assert_eq!(
            press(&map, text, NONE, &PAGE, false),
            Class::Unhandled,
            "{text} on a page"
        );
    }
    // On Linux Alt+Left is for pages; over a video it does nothing.
    assert_eq!(
        press(&map, &key(SlintKey::LeftArrow), ALT, &VIDEO, false),
        Class::Unhandled
    );
}

#[test]
fn the_playback_keys_of_lane_l_keep_to_the_video_and_leave_the_old_keys_alone() {
    let map = Keymap::new(false);
    // B is still the favorite scene, Shift+B adds a chapter, and both work while editing.
    for ctx in [VIDEO, EDITING] {
        assert_eq!(
            press(&map, "b", NONE, &ctx, false),
            Class::Act(Action::BookmarkAdd)
        );
        assert_eq!(
            press(&map, "B", SHIFT, &ctx, false),
            Class::Act(Action::ChapterAdd)
        );
        assert_eq!(
            press(&map, "r", NONE, &ctx, false),
            Class::Act(Action::AbLoop)
        );
    }
    // The editor's own keys did not move.
    for (text, mods, want) in [
        ("x", NONE, Action::EditSplit),
        ("i", NONE, Action::EditStartHere),
        ("o", NONE, Action::EditEndHere),
        ("p", NONE, Action::EditPreview),
        ("z", CMD, Action::EditUndo),
    ] {
        assert_eq!(
            press(&map, text, mods, &EDITING, false),
            Class::Act(want),
            "{text}"
        );
    }
    // Nothing of them on a photo or a page, where D, R and Z mean nothing.
    for text in ["r", "R", "z", "Z", "d", "D", "B"] {
        let shift = text.chars().all(|c| c.is_ascii_uppercase());
        let mods = if shift { SHIFT } else { NONE };
        for ctx in [PHOTO, PAGE] {
            assert_eq!(
                press(&map, text, mods, &ctx, false),
                Class::Unhandled,
                "{text} in {ctx:?}"
            );
        }
    }
    // Save frame is Mod+S over a video only; a photo has no frame to save.
    assert_eq!(
        press(&map, "s", CMD, &PHOTO, false),
        Class::Unhandled,
        "Ctrl+S on a photo"
    );
    // Resets have no key until the person gives one.
    for a in [Action::SubtitleDelayReset, Action::AudioDelayReset] {
        assert!(map.chords(a).is_empty(), "{a:?}");
    }
}

/// T is theater mode on the play page, and nothing elsewhere; Shift+T stays the thumbnail and
/// Mod+T a new tab.
#[test]
fn t_is_theater_mode_on_the_play_page() {
    let map = Keymap::new(false);
    let play_video = Ctx {
        play: true,
        ..OVERLAY_VIDEO
    };
    let play_photo = Ctx {
        play: true,
        ..PHOTO
    };
    for ctx in [&play_video, &play_photo] {
        assert_eq!(
            press(&map, "t", NONE, ctx, false),
            Class::Act(Action::Theater)
        );
    }
    assert_eq!(
        press(&map, "T", SHIFT, &play_video, false),
        Class::Act(Action::ThumbnailHere)
    );
    assert_eq!(
        press(&map, "t", CMD, &play_video, false),
        Class::Act(Action::NewTab)
    );
    for ctx in [&VIDEO, &PHOTO, &EDITING] {
        assert_ne!(
            press(&map, "t", NONE, ctx, false),
            Class::Act(Action::Theater)
        );
    }
}

/// I keeps the play page in the mini player and brings it back; the photo's info moved to
/// Shift+I, and the editor keeps I for the start of a part.
#[test]
fn i_is_the_mini_players_key_on_the_play_page() {
    let map = Keymap::new(false);
    let play_video = Ctx {
        play: true,
        ..OVERLAY_VIDEO
    };
    let play_photo = Ctx {
        play: true,
        ..PHOTO
    };
    let page_with_mini = Ctx {
        showing_home: true,
        page_history: true,
        play: true,
        ..Ctx::default()
    };
    for ctx in [&play_video, &play_photo, &page_with_mini] {
        assert_eq!(
            press(&map, "i", NONE, ctx, false),
            Class::Act(Action::MiniPlayer)
        );
    }
    assert_eq!(
        press(&map, "I", SHIFT, &play_photo, false),
        Class::Act(Action::PhotoInfo)
    );
    assert_eq!(
        press(&map, "i", NONE, &EDITING, false),
        Class::Act(Action::EditStartHere)
    );
}

#[test]
fn no_default_key_is_given_to_two_actions_that_can_meet() {
    for mac in [false, true] {
        let map = Keymap::new(mac);
        let mut seen: Vec<(KeyChord, Action)> = Vec::new();
        for a in Action::ALL {
            for chord in a.defaults(mac) {
                for (other_chord, other) in &seen {
                    assert!(
                        *other_chord != chord || !a.scope().overlaps(other.scope()),
                        "{chord:?} is on {a:?} and {other:?} (mac {mac})"
                    );
                }
                seen.push((chord, *a));
            }
        }
        // And the map agrees: the new keys are on their actions.
        assert_eq!(map.chords(Action::ChapterAdd).len(), 1);
    }
}

#[test]
fn the_open_palette_keeps_the_keyboard() {
    let map = Keymap::new(false);
    for (text, mods) in [("k", NONE), (" ", NONE), ("t", CMD), ("/", NONE)] {
        assert_eq!(
            press(&map, text, mods, &VIDEO, true),
            Class::Swallow,
            "{text}"
        );
    }
    assert_eq!(
        press(&map, "k", CMD, &VIDEO, true),
        Class::Act(Action::CommandPalette)
    );
    assert_eq!(
        press(&map, &key(SlintKey::Escape), NONE, &VIDEO, true),
        Class::Escape
    );
}

#[test]
fn rebinding_the_palette_key_still_closes_it() {
    let mut map = Keymap::new(false);
    map.assign(Action::CommandPalette, Some(0), "Mod+P".parse().unwrap());
    assert_eq!(
        press(&map, "p", CMD, &PAGE, true),
        Class::Act(Action::CommandPalette)
    );
    // The old key no longer does anything, open or not.
    assert_eq!(press(&map, "k", CMD, &PAGE, true), Class::Swallow);
    assert_eq!(press(&map, "k", CMD, &PAGE, false), Class::Unhandled);
    // The palette's own text field asks the same question, with the same answer.
    assert!(palette_key_in(&map, "p", true, false, false, false));
    assert!(!palette_key_in(&map, "k", true, false, false, false));
    let default = Keymap::new(false);
    assert!(palette_key_in(&default, "k", true, false, false, false));
    assert!(!palette_key_in(&default, "k", false, false, false, false));
}

#[test]
fn esc_is_not_in_the_keymap() {
    let map = Keymap::new(false);
    for a in Action::ALL {
        for c in map.chords(*a) {
            assert_ne!(c.key, Key::Esc);
        }
    }
    // Even a hand-edited file cannot take it: Esc is answered before the keymap.
    let map = Keymap::from_json(r#"{"bindings":{"mute":["Esc"]}}"#, false).unwrap();
    assert_eq!(
        press(&map, &key(SlintKey::Escape), NONE, &VIDEO, false),
        Class::Escape
    );
}

#[test]
fn a_turned_off_key_does_nothing_and_an_added_key_works() {
    let mut map = Keymap::new(false);
    map.remove(Action::Mute, 0);
    assert_eq!(press(&map, "m", NONE, &VIDEO, false), Class::Unhandled);
    map.add(Action::Mute, "N".parse().unwrap());
    assert_eq!(
        press(&map, "n", NONE, &VIDEO, false),
        Class::Act(Action::Mute)
    );
    map.assign(Action::PlayPause, Some(1), "Q".parse().unwrap());
    assert_eq!(press(&map, " ", NONE, &VIDEO, false), Class::Unhandled);
    assert_eq!(
        press(&map, "q", NONE, &VIDEO, false),
        Class::Act(Action::PlayPause)
    );
}

/// The labels the tips and the palette show come from the same keymap.
#[test]
fn labels_follow_the_keymap() {
    let mut map = Keymap::new(false);
    assert_eq!(map.label(Action::PlayPause), "K");
    assert_eq!(map.label(Action::CloseTab), "Ctrl + W");
    assert_eq!(map.label_compact(Action::CopyFrame), "Ctrl+C");
    map.set_chords(Action::Mute, vec![]);
    assert_eq!(map.label(Action::Mute), "");
    map.set_chords(Action::CloseTab, vec!["Mod+Shift+X".parse().unwrap()]);
    assert_eq!(map.label(Action::CloseTab), "Ctrl + Shift + X");
    let mac = Keymap::new(true);
    assert_eq!(mac.label(Action::ThemeToggle), "⇧⌘L");
    assert_eq!(mac.label_compact(Action::CopyPath), "⇧⌘C");
}

/// The table of actions in the local notes (docs/ja/shortcuts.md, kept outside version control)
/// says what the code says: every action is there with the id, and its default keys (the macOS
/// ones too) are on its row. The test is skipped when the notes are not on this machine.
#[test]
fn the_shortcuts_doc_lists_every_action_with_its_default_keys() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/ja/shortcuts.md");
    let Ok(doc) = std::fs::read_to_string(&path) else {
        eprintln!("skipping: {} is not here", path.display());
        return;
    };
    let doc = doc.as_str();
    let line_of = |id: &str| {
        let needle = format!("`{id}`");
        doc.lines()
            .find(|l| l.starts_with('|') && l.contains(&needle))
    };
    for a in Action::ALL {
        let Some(line) = line_of(a.as_str()) else {
            // A digit row stands for its first and last member on one line.
            let family = a.family().expect("an action is missing from the doc table");
            let members = family.members();
            let (first, last) = (members[0], members[members.len() - 1]);
            let l = line_of(first.as_str()).expect("family row");
            assert!(l.contains(&format!("`{}`", last.as_str())), "{family:?}");
            continue;
        };
        for mac in [false, true] {
            for text in a.default_texts(mac) {
                if a.family().is_some() {
                    continue;
                }
                assert!(
                    line.contains(&format!("`{text}`")),
                    "{} lacks {text} (mac {mac}): {line}",
                    a.as_str()
                );
            }
        }
    }
}

/// Every row of the sheet is in the translated catalogue of `shortcuts.slint`, and the
/// catalogue holds no other (a new action must get its name).
#[test]
fn the_catalogue_names_every_row_of_the_sheet() {
    let slint = include_str!("../../../vuna-ui/ui/shortcuts.slint");
    let mut ids: Vec<String> = Vec::new();
    for line in slint.lines() {
        if let Some(rest) = line.trim().strip_prefix("{ id: \"")
            && let Some(end) = rest.find('"')
        {
            ids.push(rest[..end].to_string());
        }
    }
    let mut want: Vec<String> = rows().iter().map(|r| r.id().to_string()).collect();
    ids.sort();
    want.sort();
    assert_eq!(ids, want);
}

/// A video playing in the viewer over a page: the video in front, with a sequence to walk.
const OVERLAY_VIDEO: Ctx = Ctx {
    has_media: true,
    photo: false,
    sequence: true,
    showing_home: false,
    page_history: false,
    folder_up: false,
    editing: false,
    play: false,
};

fn chord_of(text: &str) -> KeyChord {
    text.parse().unwrap()
}

/// The keys of a video tab are the keys of a video that plays over a page: the same table, the
/// same action for every key (Right, L, J, Space, Home, End, K, M, F, C, A, B, Shift+P ...).
#[test]
fn a_video_over_a_page_has_the_keys_of_a_video_tab() {
    for mac in [false, true] {
        let map = Keymap::new(mac);
        let mut checked = 0;
        for (text, mods, ctx, want) in documented(mac) {
            if ctx != VIDEO {
                continue;
            }
            assert_eq!(
                press(&map, &text, mods, &OVERLAY_VIDEO, false),
                Class::Act(want),
                "{text:?} {mods:?} mac={mac}"
            );
            checked += 1;
        }
        assert!(checked > 60, "the table lost its video rows ({checked})");
    }
}

/// What a video tab does not have, a video over a page does: the next and the previous item of
/// the sequence on the keys the video leaves free. The video's own keys keep their meaning.
#[test]
fn the_sequence_keys_go_on_where_the_video_has_none() {
    let map = Keymap::new(false);
    let page_down = key(SlintKey::PageDown);
    let page_up = key(SlintKey::PageUp);
    for (text, mods, want) in [
        (page_down.as_str(), NONE, Action::PhotoNext),
        ("n", NONE, Action::PhotoNext),
        (page_up.as_str(), NONE, Action::PhotoPrev),
        ("p", NONE, Action::PhotoPrev),
        (" ", SHIFT, Action::PhotoPrev),
    ] {
        assert_eq!(
            press(&map, text, mods, &OVERLAY_VIDEO, false),
            Class::Act(want),
            "{text:?} {mods:?} over a page"
        );
        // A video tab on its own has no sequence.
        assert_eq!(
            press(&map, text, mods, &VIDEO, false),
            Class::Unhandled,
            "{text:?} {mods:?} in a video tab"
        );
    }
    // These stay the video's, whatever the sequence would do with them.
    for (text, mods, want) in [
        (key(SlintKey::RightArrow), NONE, Action::SeekForward5),
        (key(SlintKey::LeftArrow), NONE, Action::SeekBack5),
        ("l".to_string(), NONE, Action::SeekForward10),
        ("j".to_string(), NONE, Action::SeekBack10),
        (" ".to_string(), NONE, Action::PlayPause),
        (key(SlintKey::Home), NONE, Action::SeekStart),
        (key(SlintKey::End), NONE, Action::SeekEnd),
        ("N".to_string(), SHIFT, Action::NextVideo),
        ("P".to_string(), SHIFT, Action::PrevVideo),
    ] {
        assert_eq!(
            press(&map, &text, mods, &OVERLAY_VIDEO, false),
            Class::Act(want),
            "{text:?} {mods:?}"
        );
    }
}

/// The photo's own keys do not run on a video that plays in the viewer, and the keys a photo
/// item has are unchanged.
#[test]
fn a_video_in_the_viewer_has_none_of_the_photos_keys() {
    let map = Keymap::new(false);
    for (text, mods) in [("=", NONE), ("I", SHIFT), ("E", SHIFT), ("O", SHIFT)] {
        assert_eq!(
            press(&map, text, mods, &OVERLAY_VIDEO, false),
            Class::Unhandled,
            "{text:?} on a video in the viewer"
        );
    }
    // E opens the video editor here, not the photo editor; the digits seek.
    assert_eq!(
        press(&map, "e", NONE, &OVERLAY_VIDEO, false),
        Class::Act(Action::EditToggle)
    );
    assert_eq!(
        press(&map, "0", NONE, &OVERLAY_VIDEO, false),
        Class::Act(Action::SeekPercent0)
    );
    // A photo item keeps Home and End as the first and the last item.
    assert_eq!(
        press(&map, &key(SlintKey::Home), NONE, &PHOTO, false),
        Class::Act(Action::PhotoFirst)
    );
    assert_eq!(
        press(&map, &key(SlintKey::End), NONE, &PHOTO, false),
        Class::Act(Action::PhotoLast)
    );
}

/// Keys are tried page, photo and global ones first, then a video's, then the sequence's. The
/// order is what a keymap written by hand resolves by, so it is pinned.
#[test]
fn candidates_are_tried_in_priority_order() {
    assert_eq!(Scope::Edit.priority(), 0);
    assert_eq!(Scope::Global.priority(), 0);
    assert_eq!(Scope::Browse.priority(), 0);
    assert_eq!(Scope::Photo.priority(), 0);
    assert_eq!(Scope::Viewer.priority(), 0);
    assert_eq!(Scope::Video.priority(), 1);
    assert_eq!(Scope::Sequence.priority(), 2);
    let map = Keymap::new(false);
    let right = chord_of("Right");
    assert_eq!(
        map.lookup(&right),
        [Action::TileRight, Action::SeekForward5, Action::PhotoNext]
    );
    // A key two actions of different scopes share runs the one whose scope is in front.
    assert_eq!(map.resolve(&right, &PAGE), Some(Action::TileRight));
    assert_eq!(map.resolve(&right, &VIDEO), Some(Action::SeekForward5));
    assert_eq!(
        map.resolve(&right, &OVERLAY_VIDEO),
        Some(Action::SeekForward5)
    );
    assert_eq!(map.resolve(&right, &PHOTO), Some(Action::PhotoNext));
}

/// A key the user gives to a video action wins on a video over a page and leaves the photo's
/// meaning alone; the sequence's keys are not taken away from the photo, since they never meet.
#[test]
fn a_key_given_to_a_video_action_does_not_take_the_next_photo_away() {
    let mut map = Keymap::new(false);
    let n = chord_of("N");
    assert!(!map.conflicts(Action::Mute, &n).contains(&Action::PhotoNext));
    map.assign(Action::Mute, None, n);
    assert_eq!(map.resolve(&n, &OVERLAY_VIDEO), Some(Action::Mute));
    assert_eq!(map.resolve(&n, &VIDEO), Some(Action::Mute));
    assert_eq!(map.resolve(&n, &PHOTO), Some(Action::PhotoNext));
    assert!(map.chords(Action::PhotoNext).contains(&n));
}

/// A key the user gives to the next photo is taken from the slideshow (both are the photo's),
/// and the video that plays over a page keeps its own meaning for it.
#[test]
fn a_key_given_to_the_next_item_is_taken_from_what_it_meets() {
    let mut map = Keymap::new(false);
    let k = chord_of("K");
    let meets = map.conflicts(Action::PhotoNext, &k);
    assert!(meets.contains(&Action::PhotoSlideshow), "{meets:?}");
    assert!(!meets.contains(&Action::PlayPause), "{meets:?}");
    map.assign(Action::PhotoNext, None, k);
    assert!(map.chords(Action::PhotoSlideshow).is_empty());
    assert_eq!(map.resolve(&k, &PHOTO), Some(Action::PhotoNext));
    assert_eq!(map.resolve(&k, &OVERLAY_VIDEO), Some(Action::PlayPause));
}

/// Two actions that can never be in front together may share a key, and a hand-edited file that
/// gives one key to a global action and a video's still resolves as it did: the global one first.
#[test]
fn a_global_key_written_over_a_video_key_resolves_as_before() {
    let map = Keymap::from_json(r#"{"bindings":{"new-tab":["M"]}}"#, false).unwrap();
    let m = chord_of("M");
    assert_eq!(map.resolve(&m, &VIDEO), Some(Action::NewTab));
    assert_eq!(map.resolve(&m, &OVERLAY_VIDEO), Some(Action::NewTab));
    assert_eq!(map.resolve(&m, &PAGE), Some(Action::NewTab));
}

#[test]
fn back_and_forward_follow_page_history() {
    let map = Keymap::new(false);
    let back = key(SlintKey::LeftArrow);
    assert_eq!(
        press(&map, &back, ALT, &PAGE, false),
        Class::Act(Action::HistoryBack)
    );
    // A page under an overlay has no history keys (its own keys wait too).
    let under = Ctx {
        showing_home: false,
        page_history: false,
        ..PAGE
    };
    assert_eq!(press(&map, &back, ALT, &under, false), Class::Unhandled);
    assert!(!Action::HistoryBack.applies(&OVERLAY_VIDEO));
    // The switch is page_history, not showing_home.
    let layered = Ctx {
        showing_home: false,
        page_history: true,
        ..PAGE
    };
    assert_eq!(
        press(&map, &back, ALT, &layered, false),
        Class::Act(Action::HistoryBack)
    );
    assert_eq!(
        press(&map, &key(SlintKey::PageDown), NONE, &layered, false),
        Class::Unhandled
    );
}
