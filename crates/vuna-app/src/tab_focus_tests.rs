//! Tab through a page, in a window of the testing backend with the real page component: which
//! control has the keyboard is read from what Enter does there.

use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{Key, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

slint::slint! {
    import { StartScreen } from "../vuna-ui/ui/start.slint";
    import { TabState } from "../vuna-ui/ui/tabstop.slint";
    import { RecentItem, FolderSection } from "../vuna-ui/ui/types.slint";
    import { MusicState, MusicSong } from "../vuna-ui/ui/musicstate.slint";
    export { TabState, RecentItem, FolderSection, MusicState, MusicSong }
    export component Harness inherits Window {
        width: 1000px;
        height: 500px;
        in property <int> page;
        in property <[RecentItem]> recent;
        in property <[FolderSection]> folders;
        in property <[RecentItem]> page-videos;
        out property <length> scroll: screen.scroll-y;
        out property <length> head: screen.head-height;
        callback did(string);
        screen := StartScreen {
            width: 1000px;
            height: 500px;
            page: root.page;
            folder-present: 3;
            recent: root.recent;
            folders: root.folders;
            page-videos: root.page-videos;
            open-file => { root.did("open-file"); }
            nav(p) => { root.did("nav " + p); }
            open-recent(i) => { root.did("recent " + i); }
            more-folder(s) => { root.did("more " + s); }
            open-folder-video(s, i) => { root.did("row " + s + " " + i); }
            set-kinds(k) => { root.did("kinds " + k); }
        }
    }
}

fn tick(ms: u64) {
    for _ in 0..(ms / 16).max(1) {
        mock_elapsed_time(Duration::from_millis(16));
        update_timers_and_animations();
    }
}

fn key(window: &slint::Window, text: SharedString) {
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
    tick(320);
}

struct Page {
    ui: Harness,
    log: Rc<RefCell<Vec<String>>>,
}

impl Page {
    fn new(page: i32) -> Self {
        let ui = Harness::new().unwrap();
        let log = Rc::new(RefCell::new(Vec::new()));
        let l = log.clone();
        ui.on_did(move |s| l.borrow_mut().push(s.to_string()));
        ui.set_page(page);
        let card = |n: String| RecentItem {
            title: n.clone().into(),
            path: n.into(),
            ..Default::default()
        };
        ui.set_recent(ModelRc::new(VecModel::from(
            (0..8).map(|i| card(format!("r{i}"))).collect::<Vec<_>>(),
        )));
        let section = |s: usize| FolderSection {
            name: format!("folder {s}").into(),
            count: "".into(),
            has_more: true,
            items: ModelRc::new(VecModel::from(
                (0..4)
                    .map(|i| card(format!("f{s}-{i}")))
                    .collect::<Vec<_>>(),
            )),
        };
        ui.set_folders(ModelRc::new(VecModel::from(
            (0..4).map(section).collect::<Vec<_>>(),
        )));
        ui.show().unwrap();
        tick(320);
        Page { ui, log }
    }

    fn press(&self, k: Key) {
        key(self.ui.window(), SharedString::from(k));
    }

    fn tab(&self) {
        self.press(Key::Tab);
    }

    /// What Enter does where the keyboard is.
    fn enter(&self) -> String {
        self.log.borrow_mut().clear();
        self.press(Key::Return);
        self.log.borrow().join(",")
    }

    /// Tab, and where the page ends up showing the stop it came to: its distance from the top
    /// of the scrolled part of the page (under its fixed head) once the page has stopped moving.
    fn tab_lands_at(&self) -> f32 {
        let text = SharedString::from(Key::Tab);
        let window = self.ui.window();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
        tick(1);
        let state = self.ui.global::<TabState>();
        let (at, from) = (state.get_reveal_y(), self.ui.get_scroll());
        tick(320);
        at + self.ui.get_scroll() - from - self.ui.get_head()
    }
}

/// Run by `lane_drag_tests`. The Music page's list of songs: Tab reaches it, the arrow keys and
/// Home and End walk it (only the rows in view are made, so two thousand cost nothing), Enter
/// plays the row, and what the list has no use for still goes to the window's shortcuts.
pub(crate) fn the_music_page_walks_its_songs() {
    let page = Page::new(13);
    let ms = page.ui.global::<MusicState>();
    let l = page.log.clone();
    ms.on_play(move |list, i| l.borrow_mut().push(format!("play {list} {i}")));
    let songs: Vec<MusicSong> = (0..2000)
        .map(|i| MusicSong {
            title: format!("song {i}").into(),
            length: "3:00".into(),
            ..Default::default()
        })
        .collect();
    ms.set_songs(ModelRc::new(VecModel::from(songs)));
    tick(320);
    let mut stops = Vec::new();
    for _ in 0..12 {
        page.tab();
        let did = page.enter();
        stops.push(did.clone());
        if did.starts_with("play") {
            break;
        }
    }
    // ("Open a file" is in the toolbar, not in the page's head.)
    assert!(!stops.iter().any(|s| s == "open-file"), "{stops:?}");
    assert_eq!(
        stops.last().map(String::as_str),
        Some("play 0 0"),
        "{stops:?}"
    );
    page.press(Key::DownArrow);
    page.press(Key::DownArrow);
    assert_eq!(page.enter(), "play 0 2");
    page.press(Key::UpArrow);
    assert_eq!(page.enter(), "play 0 1");
    assert_eq!(page.ui.get_scroll(), 0.0, "the first rows are in view");
    // The page keys go a view at a time, and the row stays in sight.
    page.press(Key::PageDown);
    assert!(page.enter().starts_with("play 0 "));
    assert!(page.ui.get_scroll() < 0.0, "the page followed the row");
    page.press(Key::End);
    assert_eq!(page.enter(), "play 0 1999");
    assert!(
        page.ui.get_scroll() < -90_000.0,
        "the last row was brought into view"
    );
    page.press(Key::Home);
    assert_eq!(page.enter(), "play 0 0");
    assert!(page.ui.get_scroll() > -400.0, "back at the top of the list");
    // The playback keys and the rest of the shortcuts still work from the list.
    let keys = Rc::new(RefCell::new(Vec::new()));
    let k = keys.clone();
    page.ui
        .global::<TabState>()
        .on_key_down(move |text, _, _, _, _, _, _| {
            k.borrow_mut().push(text.to_string());
            true
        });
    key(page.ui.window(), " ".into());
    key(page.ui.window(), "j".into());
    assert_eq!(*keys.borrow(), [" ", "j"]);
    // Shift+Tab leaves the list for the stops before it.
    let back = SharedString::from(Key::Backtab);
    page.ui
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: back.clone() });
    page.ui
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: back });
    tick(320);
    assert!(!page.enter().starts_with("play"));
}

/// Run by `lane_drag_tests`: the testing backend is set up once in a process.
pub(crate) fn tab_walks_the_page() {
    // ---- Home ----
    let home = Page::new(0);
    // "Open a file" is in the toolbar: Home has no head, and its first stop is the shelf's
    // See all.
    assert_eq!(home.ui.get_head(), 0.0, "Home has no head");
    home.tab();
    assert_eq!(
        home.enter(),
        "nav 1",
        "the first stop is the shelf's See all"
    );

    // The next Tab is the shelf's first card, not the next See all.
    home.tab();
    assert_eq!(home.enter(), "recent 0");

    // The arrow keys move inside the shelf, and the card's place is kept.
    home.press(Key::RightArrow);
    assert_eq!(home.enter(), "recent 1");
    home.press(Key::LeftArrow);
    home.press(Key::LeftArrow);
    assert_eq!(home.enter(), "recent 0", "the first card is the end");

    // Tab leaves the shelf: the folders below are the next stops, and each See all comes up
    // near the top of the page so that its rows show under it.
    let y = home.tab_lands_at();
    assert_eq!(home.enter(), "more 0");
    assert!((0.0..120.0).contains(&y), "See all of folder 0 is at {y}");
    home.tab();
    assert_eq!(
        home.enter(),
        "row 0 0",
        "Tab after See all is its first row"
    );
    home.press(Key::DownArrow);
    assert_eq!(home.enter(), "row 0 1");
    let y = home.tab_lands_at();
    assert_eq!(home.enter(), "more 1");
    assert!(home.ui.get_scroll() < 0.0, "the page scrolled");
    assert!((0.0..120.0).contains(&y), "See all of folder 1 is at {y}");

    // Down from See all goes to the shelf too.
    home.press(Key::DownArrow);
    assert_eq!(home.enter(), "row 1 0");

    // Shift+Tab goes back, to the See all of this shelf.
    home.ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: SharedString::from(Key::Backtab),
    });
    home.ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: SharedString::from(Key::Backtab),
    });
    tick(320);
    assert_eq!(home.enter(), "more 1");

    // A new list while a stop has the keyboard takes nothing away from it.
    let fresh = ModelRc::new(VecModel::from(vec![RecentItem::default(); 6]));
    home.ui.set_recent(fresh);
    tick(32);
    assert_eq!(home.enter(), "more 1");

    // What a stop has no use for goes to the window's shortcuts; Enter and Tab do not.
    let keys = Rc::new(RefCell::new(Vec::new()));
    let k = keys.clone();
    home.ui
        .global::<TabState>()
        .on_key_down(move |text, _, _, _, _, _, _| {
            k.borrow_mut().push(text.to_string());
            true
        });
    key(home.ui.window(), "j".into());
    assert_eq!(*keys.borrow(), ["j"]);
    home.enter();
    home.tab();
    assert_eq!(*keys.borrow(), ["j"]);
    drop(home);

    // ---- A folder page: the tools, and then the folders and cards ----
    let folder = Page::new(2);
    let state = folder.ui.global::<TabState>();
    state.set_page_stops(true);
    let entered = Rc::new(RefCell::new(0));
    let e = entered.clone();
    state.on_page_entered(move || *e.borrow_mut() += 1);
    let mut seen = Vec::new();
    for _ in 0..40 {
        folder.tab();
        if *entered.borrow() > 0 {
            break;
        }
        seen.push(folder.enter());
    }
    assert_eq!(*entered.borrow(), 1, "Tab reached the cards: {seen:?}");
    for kind in ["kinds 3", "kinds 1", "kinds 2"] {
        assert!(
            seen.iter().any(|s| s == kind),
            "{kind} chip was passed: {seen:?}"
        );
    }
    // The next Tab leaves the cards, the stop does not hold it.
    let keys = Rc::new(RefCell::new(0));
    let k = keys.clone();
    state.on_key_down(move |_, _, _, _, _, _, on_page| {
        if on_page {
            *k.borrow_mut() += 1;
        }
        false
    });
    assert!(state.get_on_page(), "the page's stop holds the keyboard");
    folder.tab();
    assert_eq!(
        *keys.borrow(),
        1,
        "the page stop asked the window about Tab"
    );
    assert!(!state.get_on_page(), "and let it go");
    drop(folder);

    // ---- A list page: its stop is at its cards, and it does not stay in the middle ----
    let history = Page::new(1);
    let state = history.ui.global::<TabState>();
    state.set_page_stops(true);
    history.ui.set_page_videos(ModelRc::new(VecModel::from(vec![
        RecentItem::default();
        30
    ])));
    tick(320);
    let entered = Rc::new(RefCell::new(0));
    let e = entered.clone();
    state.on_page_entered(move || *e.borrow_mut() += 1);
    for _ in 0..10 {
        history.tab();
        if *entered.borrow() > 0 {
            break;
        }
    }
    assert_eq!(*entered.borrow(), 1, "Tab reached the list's cards");
    assert_eq!(history.ui.get_scroll(), 0.0, "the page stayed at its top");
    drop(history);

    the_whole_window_goes_on_past_the_cards();
    the_player_controls();
    the_floating_viewer_keeps_tab_in_sight();
}

/// The real window: its key scope and sidebar are there too. The cards take the keyboard as the
/// app gives it to them, and Tab must go on from there to the sidebar, not start over.
fn the_whole_window_goes_on_past_the_cards() {
    use crate::{AppWindow, TabState};
    let ui = AppWindow::new().unwrap();
    ui.set_home_page(2);
    let tab = ui.global::<TabState>();
    tab.set_page_stops(true);
    let entered = Rc::new(RefCell::new(0));
    let (e, weak) = (entered.clone(), ui.as_weak());
    tab.on_page_entered(move || {
        *e.borrow_mut() += 1;
        crate::app::tilefocus::focus_page_keys(&weak.unwrap());
    });
    // As in window/callbacks.rs: what a stop has no use for is the window's.
    let weak = ui.as_weak();
    tab.on_key_down(move |text, ctrl, shift, alt, meta, repeat, _| {
        weak.unwrap()
            .invoke_window_key_down(text, ctrl, shift, alt, meta, repeat)
    });
    let shortcuts = Rc::new(RefCell::new(Vec::<String>::new()));
    let s = shortcuts.clone();
    ui.on_key(move |text, _, _, _, _| {
        s.borrow_mut().push(text.to_string());
        false
    });
    let navs = Rc::new(RefCell::new(0));
    let n = navs.clone();
    ui.on_home_nav(move |_| *n.borrow_mut() += 1);
    ui.show().unwrap();
    tick(320);

    let press = |k: Key| key(ui.window(), SharedString::from(k));
    for _ in 0..60 {
        press(Key::Tab);
        if *entered.borrow() > 0 {
            break;
        }
    }
    assert_eq!(*entered.borrow(), 1, "Tab reached the cards");
    assert!(tab.get_on_page(), "and the page's stop kept the keyboard");

    // The cards' keys are the window's.
    shortcuts.borrow_mut().clear();
    key(ui.window(), "j".into());
    assert_eq!(*shortcuts.borrow(), ["j"]);

    // On: out of the cards and to the sidebar.
    let mut reached = false;
    for _ in 0..40 {
        press(Key::Tab);
        press(Key::Return);
        if *navs.borrow() > 0 {
            reached = true;
            break;
        }
    }
    assert!(reached, "Tab went on past the cards to the sidebar");
    assert_eq!(*entered.borrow(), 1, "without coming back to them");

    // A new page starts the keyboard over from the window: the shortcuts work, and Enter is
    // not the sidebar's any more.
    *navs.borrow_mut() = 0;
    ui.set_home_page(1);
    tick(320);
    press(Key::Return);
    assert_eq!(*navs.borrow(), 0, "the keyboard came back to the window");
    shortcuts.borrow_mut().clear();
    key(ui.window(), "j".into());
    assert_eq!(*shortcuts.borrow(), ["j"]);

    // A stop that goes with the page gives the keyboard back to the window: the page's own
    // stop, when a video comes up over it.
    ui.set_home_page(2);
    tick(320);
    *entered.borrow_mut() = 0;
    for _ in 0..80 {
        press(Key::Tab);
        if *entered.borrow() > 0 {
            break;
        }
    }
    assert_eq!(*entered.borrow(), 1, "Tab came round to the cards");
    ui.set_has_media(true);
    tick(320);
    assert!(!tab.get_on_page(), "the page's stop is gone with the page");
    shortcuts.borrow_mut().clear();
    key(ui.window(), "j".into());
    assert_eq!(*shortcuts.borrow(), ["j"], "the keys work over the video");
}

/// A video opened from a page, not in a tab of its own, floats over the page and the page goes
/// on living behind it: Tab must go round what is in sight, the viewer and the title bar.
fn the_floating_viewer_keeps_tab_in_sight() {
    use crate::{AppWindow, PhotoEditState, PhotoState, TabState, VideoActions};
    use slint::LogicalSize;

    let ui = AppWindow::new().unwrap();
    ui.window().set_size(LogicalSize::new(1400.0, 800.0));
    ui.set_home_page(2);
    let tab = ui.global::<TabState>();
    tab.set_page_stops(true);
    let entered = Rc::new(RefCell::new(0));
    let e = entered.clone();
    tab.on_page_entered(move || *e.borrow_mut() += 1);
    let pauses = Rc::new(RefCell::new(0));
    let p = pauses.clone();
    ui.global::<VideoActions>()
        .on_toggle_pause(move || *p.borrow_mut() += 1);
    ui.set_controls_visible(true);
    ui.show().unwrap();
    tick(320);
    ui.invoke_focus_keys();
    tick(32);

    let top = ui.get_top_inset();
    let tab_key = || key(ui.window(), SharedString::from(Key::Tab));
    // Tab this many times: how many stops it came to below the title bar, the viewer's excepted
    // (they do not report where they are).
    let below_the_bar = |times: usize| {
        let mut below = 0;
        for _ in 0..times {
            let serial = tab.get_reveal_serial();
            tab_key();
            if tab.get_reveal_serial() != serial && tab.get_reveal_y() >= top {
                below += 1;
            }
        }
        below
    };
    assert!(below_the_bar(40) > 0, "with no viewer Tab walks the page");

    let photo = ui.global::<PhotoState>();
    photo.set_video(true);
    photo.set_can_prev(true);
    photo.set_overlay(true);
    photo.set_overlay_open(true);
    photo.set_focus_serial(photo.get_focus_serial() + 1);
    tick(320);
    *entered.borrow_mut() = 0;
    assert_eq!(below_the_bar(80), 0, "nothing behind the viewer is visited");
    assert_eq!(*entered.borrow(), 0, "nor the page's cards");

    // The viewer's controls come first: the seek bar, previous, then play and pause.
    ui.invoke_focus_keys();
    tick(32);
    for _ in 0..3 {
        tab_key();
    }
    key(ui.window(), SharedString::from(Key::Return));
    assert_eq!(*pauses.borrow(), 1, "the third stop is the viewer's pause");

    // Shift+Tab goes round the same way, past the start and to what is last in sight.
    ui.invoke_focus_keys();
    tick(32);
    for _ in 0..80 {
        let serial = tab.get_reveal_serial();
        key(ui.window(), SharedString::from(Key::Backtab));
        assert!(
            tab.get_reveal_serial() == serial || tab.get_reveal_y() < top,
            "Shift+Tab stays in sight too"
        );
    }

    // The photo editor covers the viewer: its buttons are not visited any more.
    ui.global::<PhotoEditState>().set_open(true);
    tick(320);
    assert!(tab.get_editor_over());
    ui.invoke_focus_keys();
    tick(32);
    for _ in 0..40 {
        tab_key();
        assert!(
            !tab.get_player_keys(),
            "the viewer's buttons are behind the editor"
        );
    }
    // As the app closes it (`overlay_changed`): the keyboard goes back to the window.
    ui.global::<PhotoEditState>().set_open(false);
    photo.set_overlay(false);
    photo.set_focus_serial(photo.get_focus_serial() + 1);
    tick(320);
    assert!(!tab.get_covered() && !tab.get_editor_over());
    assert!(
        below_the_bar(40) > 0,
        "the viewer gone, Tab walks the page again"
    );
}

/// The controls over a playing video, in the real window: Tab walks them, a click leaves Tab to
/// go on from the clicked button and the keys to stay shortcuts.
fn the_player_controls() {
    use crate::{AppWindow, MenuItem, TabState, VideoActions, VideoView};
    use slint::platform::PointerEventButton;
    use slint::{LogicalPosition, LogicalSize};

    let ui = AppWindow::new().unwrap();
    ui.window().set_size(LogicalSize::new(1400.0, 800.0));
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let tab = ui.global::<TabState>();
    let weak = ui.as_weak();
    tab.on_key_down(move |text, ctrl, shift, alt, meta, repeat, _| {
        weak.unwrap()
            .invoke_window_key_down(text, ctrl, shift, alt, meta, repeat)
    });
    let l = log.clone();
    ui.on_key(move |text, _, _, _, _| {
        // Tab is the window's only to hear of.
        if text != SharedString::from(Key::Tab) {
            l.borrow_mut().push(format!("key:{text}"));
        }
        false
    });
    // As in window/callbacks.rs: "keys back to the window".
    let weak = ui.as_weak();
    ui.global::<crate::KeyFocus>()
        .on_focus(move || weak.unwrap().invoke_focus_keys());
    let actions = ui.global::<VideoActions>();
    macro_rules! logged {
        ($on:ident, $name:literal) => {
            let l = log.clone();
            actions.$on(move || l.borrow_mut().push($name.to_string()));
        };
    }
    logged!(on_previous, "previous");
    logged!(on_toggle_pause, "pause");
    logged!(on_next, "next");
    logged!(on_toggle_mute, "mute");
    logged!(on_toggle_autoplay, "autoplay");
    logged!(on_toggle_fullscreen, "fullscreen");
    let l = log.clone();
    let weak = ui.as_weak();
    actions.on_settings_pick(move |page, index| {
        l.borrow_mut().push(format!("pick:{page}:{index}"));
        // As the app does after every pick.
        weak.unwrap().global::<VideoView>().set_settings_page(0);
    });
    let video = ui.global::<VideoView>();
    video.set_has_prev(true);
    video.set_has_next(true);
    let row = |label: &str, selected| MenuItem {
        label: label.into(),
        selected,
    };
    video.set_speed_items(ModelRc::new(VecModel::from(vec![
        row("1x", true),
        row("2x", false),
    ])));
    ui.set_controls_visible(true);
    ui.set_has_media(true);
    ui.show().unwrap();
    tick(320);
    ui.invoke_focus_keys();
    tick(32);

    let press = |k: SharedString| key(ui.window(), k);
    let tab_key = || press(SharedString::from(Key::Tab));
    let enter = || press(SharedString::from(Key::Return));
    let take = || std::mem::take(&mut *log.borrow_mut());

    // Tab goes along the bar: the seek bar, whose Enter is the window's, and then the buttons.
    let mut walked = Vec::new();
    for _ in 0..8 {
        let left = video.get_show_left();
        tab_key();
        enter();
        tick(32);
        let mut did = take();
        if video.get_show_left() != left {
            did.push("clock".to_string());
        }
        walked.push(did.join(","));
    }
    assert_eq!(
        walked[..7],
        [
            "key:\n", "previous", "pause", "next", "mute", "clock", "autoplay"
        ],
        "the stops of the bar in order: {walked:?}"
    );

    // The owner's example: a click on pause, and Tab goes on to the button beside it.
    let (play_x, play_y) = (12.0 + 44.0 + 20.0, 800.0 - 12.0 - 20.0);
    let at = LogicalPosition::new(play_x, play_y);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position: at });
    tick(32);
    let click = || {
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position: at,
            button: PointerEventButton::Left,
        });
        tick(32);
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position: at,
            button: PointerEventButton::Left,
        });
        tick(320);
    };
    click();
    assert_eq!(take(), ["pause"], "the click pressed the button");
    // After a click Space and Enter stay the window's shortcuts.
    press(SharedString::from(" "));
    enter();
    assert_eq!(
        take(),
        ["key: ", "key:\n"],
        "keys after a click are shortcuts"
    );
    tab_key();
    enter();
    assert_eq!(take(), ["next"], "Tab went on from the clicked button");

    // Reached by Tab, Space presses it; out of sight it is a shortcut again.
    tab_key();
    press(SharedString::from(" "));
    assert_eq!(take(), ["mute"], "Space presses what Tab came to");
    ui.set_controls_visible(false);
    tick(320);
    press(SharedString::from(" "));
    assert_eq!(take(), ["key: "], "a button out of sight is not pressed");
    ui.set_controls_visible(true);
    tick(320);

    // The arrow keys stay the window's on a button.
    press(SharedString::from(Key::LeftArrow));
    assert_eq!(take().len(), 1, "an arrow key reached the shortcuts");

    // The gear's menu, with the keyboard: into it, through a page and back to the gear.
    let mut opened = false;
    for _ in 0..12 {
        tab_key();
        enter();
        tick(32);
        if video.get_settings_open() {
            opened = true;
            break;
        }
    }
    assert!(opened, "Tab came to the gear");
    take();
    tick(320);
    enter();
    tick(320);
    assert_eq!(
        video.get_settings_page(),
        1,
        "Enter went into the first row"
    );
    // The new page's back row has the keyboard: the next stop is the first choice.
    enter();
    tick(320);
    assert_eq!(
        video.get_settings_page(),
        0,
        "the back row has the keyboard"
    );
    enter();
    tick(320);
    tab_key();
    enter();
    tick(320);
    assert_eq!(take(), ["pick:1:0"], "Tab went to the first choice");
    assert_eq!(video.get_settings_page(), 0);
    // The page was replaced with the keyboard in it: it is on the main page's first row.
    enter();
    tick(320);
    assert_eq!(
        video.get_settings_page(),
        1,
        "the keyboard came to the main page"
    );
    video.set_settings_open(false);
    video.set_settings_page(0);
    tick(320);
    enter();
    tick(320);
    assert!(video.get_settings_open(), "the gear took the keyboard back");
    video.set_settings_open(false);
    tick(320);
    take();

    // A menu opened with the mouse (the keyboard stays on the gear) and walked with Tab: past
    // the small window and full screen buttons to its first row, whose page goes with the row.
    video.set_settings_open(true);
    tick(320);
    for _ in 0..3 {
        tab_key();
    }
    enter();
    tick(320);
    assert_eq!(video.get_settings_page(), 1, "Tab came to the first row");
    enter();
    tick(320);
    assert_eq!(
        video.get_settings_page(),
        0,
        "the new page has the keyboard"
    );
    video.set_settings_open(false);
    tick(320);
    take();

    // A control that drops out does not leave the keyboard dead.
    ui.invoke_focus_keys();
    tick(32);
    for _ in 0..7 {
        tab_key();
    }
    enter();
    assert_eq!(
        take(),
        ["autoplay"],
        "the keyboard is on the autoplay switch"
    );
    ui.window().set_size(LogicalSize::new(480.0, 500.0));
    tick(320);
    assert!(
        !tab.get_player_keys(),
        "the keyboard went back to the window when the bar changed"
    );
    press(SharedString::from("k"));
    assert_eq!(take(), ["key:k"], "keys still work");
    ui.hide().unwrap();
}
