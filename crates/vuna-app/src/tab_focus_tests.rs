//! Tab through a page, in a window of the testing backend with the real page component: which
//! control has the keyboard is read from what Enter does there.

use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{Key, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

slint::slint! {
    import { StartScreen } from "ui/start.slint";
    import { TabState } from "ui/tabstop.slint";
    import { RecentItem, FolderSection } from "ui/types.slint";
    export { TabState, RecentItem, FolderSection }
    export component Harness inherits Window {
        width: 1000px;
        height: 500px;
        in property <int> page;
        in property <[RecentItem]> recent;
        in property <[FolderSection]> folders;
        in property <[RecentItem]> page-videos;
        out property <length> scroll: screen.scroll-y;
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
    /// of the page once the page has stopped moving.
    fn tab_lands_at(&self) -> f32 {
        let text = SharedString::from(Key::Tab);
        let window = self.ui.window();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
        tick(1);
        let state = self.ui.global::<TabState>();
        let (at, from) = (state.get_reveal_y(), self.ui.get_scroll());
        tick(320);
        at + self.ui.get_scroll() - from
    }
}

/// Run by `lane_drag_tests`: the testing backend is set up once in a process.
pub(crate) fn tab_walks_the_page() {
    // ---- Home ----
    let home = Page::new(0);
    home.tab();
    assert_eq!(home.enter(), "open-file", "the first stop is Open a file");
    home.tab();
    assert_eq!(home.enter(), "nav 1", "then the shelf's See all");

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
