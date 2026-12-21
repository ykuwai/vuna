//! The play page's memo and tag editors, the column that scrolls on its own and the sidebar
//! opened over the play page, in windows of the testing backend. A press is reported to the
//! window first (`MarkEdit.press-*`, as `window/events.rs` does through `pointer-pressed`), then
//! delivered: an editor ends when a press lands outside it, whatever is under the pointer.

use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{Key, PointerEventButton, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, LogicalPosition, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

slint::slint! {
    import { PlayPage, PlayState, MemoEditor, TagEditor, MemoLine } from "../vuna-ui/ui/playpage.slint";
    import { MarkEdit } from "../vuna-ui/ui/markedit.slint";
    import { MusicBar, MusicRow } from "../vuna-ui/ui/musicbar.slint";
    import { NowPlaying } from "../vuna-ui/ui/nowplaying.slint";
    export { PlayState, MarkEdit, MusicBar, MusicRow, NowPlaying, MemoLine }
    // The real page.
    export component PageHarness inherits Window {
        width: 1280px;
        height: 800px;
        PlayPage {
            width: 1280px;
            height: 800px;
        }
    }
    // The editors where their buttons can be found: the memo's at (20, 20), 400 wide; the tag
    // editor at (20, 220), 400 wide, with its pill at (20, 300).
    export component EditorHarness inherits Window {
        width: 600px;
        height: 400px;
        TouchArea { }
        if PlayState.memo-editing: MemoEditor {
            x: 20px;
            y: 20px;
            width: 400px;
        }
        if PlayState.tag-open: TagEditor {
            x: 20px;
            y: 220px;
            width: 400px;
            pill-x: 20px;
            pill-y: 300px;
            pill-w: 60px;
            pill-h: 24px;
        }
    }
}

fn tick(ms: u64) {
    for _ in 0..(ms / 16).max(1) {
        mock_elapsed_time(Duration::from_millis(16));
        update_timers_and_animations();
    }
}

/// A click, reported to the window before it is delivered (as the app's event hook does).
fn click(window: &slint::Window, marks: &MarkEdit<'_>, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    update_timers_and_animations();
    marks.set_press_x(x);
    marks.set_press_y(y);
    marks.set_press_gen(marks.get_press_gen() + 1);
    window.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    tick(32);
}

fn key(window: &slint::Window, text: impl Into<SharedString>) {
    let text = text.into();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
    tick(16);
}

fn type_text(window: &slint::Window, text: &str) {
    for c in text.chars() {
        key(window, SharedString::from(c.to_string()));
    }
}

/// Opens the memo's editor as its "Add a memo" row does.
fn start_memo(st: &PlayState<'_>, text: &str) {
    st.set_memo_draft(text.into());
    st.set_memo_editing(true);
    tick(32);
}

fn memo_on_the_page(saved: &Rc<RefCell<Vec<String>>>) {
    let h = PageHarness::new().unwrap();
    let st = h.global::<PlayState>();
    let marks = h.global::<MarkEdit>();
    st.set_page(1);
    st.set_kind(0);
    st.set_title("A video".into());
    let s = saved.clone();
    st.on_save_memo(move |t| s.borrow_mut().push(t.to_string()));
    h.show().unwrap();
    tick(32);
    let w = h.window();

    // A click on the player (anywhere outside the editor) saves what was typed and closes it.
    start_memo(&st, "");
    type_text(w, "Summit");
    assert_eq!(st.get_memo_draft(), "Summit", "the field has the keyboard");
    click(w, &marks, 400.0, 200.0);
    assert_eq!(
        saved.borrow().as_slice(),
        ["Summit"],
        "a click outside saves"
    );
    assert!(!st.get_memo_editing(), "and closes");

    // Esc saves too: typing is never lost.
    start_memo(&st, "Summit");
    type_text(w, "!");
    key(w, Key::Escape);
    assert_eq!(saved.borrow().last().map(String::as_str), Some("Summit!"));
    assert_eq!(saved.borrow().len(), 2, "once");
    assert!(!st.get_memo_editing());

    // Ctrl+Enter (Cmd+Enter on a Mac) saves.
    start_memo(&st, "");
    type_text(w, "a");
    w.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    key(w, Key::Return);
    w.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
    tick(16);
    assert_eq!(saved.borrow().last().map(String::as_str), Some("a"));
    assert_eq!(saved.borrow().len(), 3);
    assert!(!st.get_memo_editing());

    // Emptied, it is saved empty (Rust takes the memo away), and the closing click after it is
    // no second save.
    start_memo(&st, "x");
    key(w, Key::Backspace);
    click(w, &marks, 400.0, 200.0);
    click(w, &marks, 400.0, 220.0);
    assert_eq!(saved.borrow().last().map(String::as_str), Some(""));
    assert_eq!(saved.borrow().len(), 4);
}

fn editors_buttons(saved: &Rc<RefCell<Vec<String>>>, added: &Rc<RefCell<Vec<String>>>) {
    let h = EditorHarness::new().unwrap();
    let st = h.global::<PlayState>();
    let marks = h.global::<MarkEdit>();
    let s = saved.clone();
    st.on_save_memo(move |t| s.borrow_mut().push(t.to_string()));
    let a = added.clone();
    st.on_add_tag(move |t| a.borrow_mut().push(t.to_string()));
    h.show().unwrap();
    tick(32);
    let w = h.window();
    saved.borrow_mut().clear();

    // The memo's Done, at the editor's bottom right corner (172 px tall, the button 32 px tall
    // and 8 px over its bottom edge).
    start_memo(&st, "");
    type_text(w, "note");
    click(w, &marks, 20.0 + 400.0 - 16.0, 20.0 + 172.0 - 24.0);
    assert_eq!(saved.borrow().as_slice(), ["note"], "Done saves");
    assert!(!st.get_memo_editing(), "and closes");
    // A click inside the editor keeps it open.
    start_memo(&st, "");
    click(w, &marks, 100.0, 60.0);
    assert!(st.get_memo_editing(), "a click in the field");
    key(w, Key::Escape);

    // Tags: Enter adds and leaves the field open for the next.
    st.set_tag_open(true);
    tick(32);
    type_text(w, "trip");
    key(w, Key::Return);
    assert_eq!(added.borrow().as_slice(), ["trip"]);
    assert!(st.get_tag_open(), "Enter keeps the field open");
    assert_eq!(st.get_tag_typed(), "");
    // A press on the pill that opened it is no press outside (the pill closes it itself).
    type_text(w, "sea");
    click(w, &marks, 40.0, 310.0);
    assert!(st.get_tag_open(), "the pill is not outside");
    // Done adds what is left in the field and closes it. The field is 10 px in, 32 px tall; Done
    // at its right end.
    click(w, &marks, 20.0 + 400.0 - 10.0 - 12.0, 220.0 + 10.0 + 16.0);
    assert_eq!(
        added.borrow().as_slice(),
        ["trip", "sea"],
        "Done adds the rest"
    );
    assert!(!st.get_tag_open(), "and closes");
    // Esc and a click outside close it the same way.
    st.set_tag_open(true);
    tick(32);
    type_text(w, "a");
    key(w, Key::Escape);
    assert_eq!(added.borrow().last().map(String::as_str), Some("a"));
    assert!(!st.get_tag_open());
    st.set_tag_open(true);
    tick(32);
    type_text(w, "b");
    click(w, &marks, 500.0, 50.0);
    assert_eq!(added.borrow().last().map(String::as_str), Some("b"));
    assert!(!st.get_tag_open(), "a click outside closes");
    // Closed with nothing typed adds nothing.
    st.set_tag_open(true);
    tick(32);
    click(w, &marks, 500.0, 50.0);
    assert_eq!(added.borrow().len(), 4);
}

/// The first row of the song list met going down at `x` from `y`, as a click picks it.
fn first_row(
    h: &PageHarness,
    marks: &MarkEdit<'_>,
    picks: &Rc<RefCell<Vec<i32>>>,
    x: f32,
) -> (f32, i32) {
    let mut y = 100.0;
    loop {
        let before = picks.borrow().len();
        click(h.window(), marks, x, y);
        if picks.borrow().len() > before {
            return (y, *picks.borrow().last().unwrap());
        }
        y += 8.0;
        assert!(y < 790.0, "no row");
    }
}

fn wheel(window: &slint::Window, x: f32, y: f32, dy: f32) {
    let position = LogicalPosition::new(x, y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerScrolled {
        position,
        delta_x: 0.0,
        delta_y: dy,
    });
    tick(600);
}

fn the_column_scrolls_on_its_own() {
    let h = PageHarness::new().unwrap();
    let st = h.global::<PlayState>();
    let marks = h.global::<MarkEdit>();
    let bar = h.global::<MusicBar>();
    h.global::<NowPlaying>().set_active(true);
    st.set_page(2);
    st.set_kind(1);
    st.set_title("Song".into());
    st.set_panel_closed(true);
    st.set_memo(ModelRc::new(VecModel::from(
        (0..40)
            .map(|i| MemoLine {
                stamp: "".into(),
                seconds: 0.0,
                text: format!("line {i}").into(),
            })
            .collect::<Vec<_>>(),
    )));
    st.set_memo_open(true);
    let rows: Vec<MusicRow> = (0..300)
        .map(|i| MusicRow {
            title: SharedString::from(format!("Song {i}")),
            artist: "Artist".into(),
            length: "3:00".into(),
            ..Default::default()
        })
        .collect();
    bar.set_rows(ModelRc::new(VecModel::from(rows)));
    let picks = Rc::new(RefCell::new(Vec::new()));
    let p = picks.clone();
    st.on_pick_row(move |i| p.borrow_mut().push(i));
    h.show().unwrap();
    tick(32);
    let w = h.window();
    let (y, row) = first_row(&h, &marks, &picks, 1000.0);
    assert_eq!(row, 0);
    // The wheel over the page (the left column, long with its memo) leaves the column alone.
    wheel(w, 300.0, 600.0, -400.0);
    click(w, &marks, 1000.0, y);
    assert_eq!(
        picks.borrow().last(),
        Some(&0),
        "the column did not move with the page"
    );
    // The wheel over the column scrolls it: the same place shows a later song.
    wheel(w, 1000.0, 400.0, -400.0);
    click(w, &marks, 1000.0, y);
    let later = *picks.borrow().last().unwrap();
    assert!(later >= 4, "the column scrolled ({later})");
}

/// Run from `lane_drag_tests`, which sets up the one testing platform of the process.
pub(crate) fn the_play_pages_editors_and_column() {
    let saved = Rc::new(RefCell::new(Vec::new()));
    memo_on_the_page(&saved);
    let added = Rc::new(RefCell::new(Vec::new()));
    editors_buttons(&saved, &added);
    the_column_scrolls_on_its_own();
    the_sidebar_opens_over_the_play_page();
}

/// ≡ on the play page opens the sidebar whole over the page (not the rail, and without changing
/// the browse setting); an item of it is reached, and a press on the scrim closes it.
fn the_sidebar_opens_over_the_play_page() {
    let ui = crate::AppWindow::new().unwrap();
    let navs = Rc::new(RefCell::new(Vec::new()));
    let n = navs.clone();
    ui.on_home_nav(move |p| n.borrow_mut().push(p));
    ui.global::<crate::PlayState>().set_page(1);
    ui.window().set_size(slint::LogicalSize::new(1280.0, 800.0));
    ui.show().unwrap();
    tick(32);
    assert!(ui.get_play_shown());
    let collapsed = ui.get_sidebar_collapsed();
    ui.invoke_toggle_rail();
    tick(400);
    assert!(ui.get_play_drawer_open(), "≡ opens it");
    assert_eq!(
        ui.get_sidebar_collapsed(),
        collapsed,
        "the browse setting stays"
    );
    // A press on the scrim, right of the sidebar, closes it.
    let w = ui.window();
    let press = |x: f32, y: f32| {
        let position = LogicalPosition::new(x, y);
        w.dispatch_event(WindowEvent::PointerMoved { position });
        w.dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        w.dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
        tick(32);
    };
    press(900.0, 400.0);
    assert!(!ui.get_play_drawer_open(), "the scrim closes it");
    // Open again: the sidebar is over the page, so its rows answer (Home is near its top) and
    // picking one closes it.
    ui.invoke_toggle_rail();
    tick(400);
    let mut y = ui.get_top_inset() + 4.0;
    while navs.borrow().is_empty() && y < 300.0 {
        press(120.0, y);
        if !ui.get_play_drawer_open() && navs.borrow().is_empty() {
            panic!("a press at y {y} closed the drawer without reaching the sidebar");
        }
        y += 6.0;
    }
    assert!(
        !navs.borrow().is_empty(),
        "a row of the sidebar was reached"
    );
    assert!(!ui.get_play_drawer_open(), "picking an item closes it");
    // Another item on the page (autoplay, N, the media keys) closes it too.
    ui.invoke_toggle_rail();
    tick(32);
    assert!(ui.get_play_drawer_open());
    ui.global::<crate::PlayState>()
        .set_title("The next one".into());
    tick(32);
    assert!(!ui.get_play_drawer_open(), "the next item closes it");
    ui.hide().unwrap();
}
