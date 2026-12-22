//! The play page's tag field as in Notion (the first row picked, Enter takes it, Up and Down
//! move), the title's pencil that renames the file in place, theater mode, and the fold headers
//! that answer a click anywhere on them, in windows of the testing backend.

use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{Key, PointerEventButton, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, LogicalPosition, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

slint::slint! {
    import { PlayPage, PlayState, TagEditor, TagSuggest } from "../vuna-ui/ui/playpage.slint";
    import { MarkEdit } from "../vuna-ui/ui/markedit.slint";
    import { Theater } from "../vuna-ui/ui/theater.slint";
    export { PlayState, MarkEdit, TagSuggest, Theater }
    export component FeedbackPage inherits Window {
        width: 1280px;
        height: 800px;
        out property <length> player-width: page.player-width;
        out property <length> player-height: page.player-height;
        page := PlayPage {
            width: 1280px;
            height: 800px;
        }
    }
    export component TagHarness inherits Window {
        width: 600px;
        height: 400px;
        if PlayState.tag-open: TagEditor {
            x: 20px;
            y: 20px;
            width: 400px;
            pill-x: 0px;
            pill-y: 0px;
            pill-w: 0px;
            pill-h: 0px;
        }
    }
}

fn tick(ms: u64) {
    for _ in 0..(ms / 16).max(1) {
        mock_elapsed_time(Duration::from_millis(16));
        update_timers_and_animations();
    }
}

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

/// What Rust answers for the text typed: the tags, and whether the first is the typed name.
fn answer(st: &PlayState<'_>, typed: &str, names: &[&str], exact: bool) {
    let rows: Vec<TagSuggest> = names
        .iter()
        .map(|n| TagSuggest {
            name: (*n).into(),
            count: 3,
        })
        .collect();
    st.set_tag_suggestions(ModelRc::new(VecModel::from(rows)));
    st.set_tag_answered(typed.into());
    st.set_tag_exact(exact);
    st.set_tag_pick(0);
    tick(16);
}

fn tag_field_picks_as_notion_does() {
    let h = TagHarness::new().unwrap();
    let st = h.global::<PlayState>();
    let added = Rc::new(RefCell::new(Vec::<String>::new()));
    let a = added.clone();
    st.on_add_tag(move |t| a.borrow_mut().push(t.to_string()));
    h.show().unwrap();
    st.set_tag_open(true);
    tick(32);
    let w = h.window();

    // No tag of the name: the first row makes it one, and Enter takes it.
    type_text(w, "tri");
    answer(&st, "tri", &["Trip", "trips"], false);
    key(w, Key::Return);
    assert_eq!(
        added.borrow().as_slice(),
        ["tri"],
        "the new tag row is first"
    );
    assert_eq!(
        st.get_tag_typed(),
        "",
        "and the field is ready for the next"
    );

    // A tag of the name: it is first, and Enter takes it as it is spelled.
    type_text(w, "trip");
    answer(&st, "trip", &["Trip", "trips"], true);
    key(w, Key::Return);
    assert_eq!(
        added.borrow().last().unwrap(),
        "Trip",
        "the tag of the name"
    );

    // Down moves the pick to the next row, Up back; the pick stays on the list.
    type_text(w, "tri");
    answer(&st, "tri", &["Trip", "trips"], false);
    key(w, Key::DownArrow);
    key(w, Key::DownArrow);
    key(w, Key::DownArrow);
    assert_eq!(st.get_tag_pick(), 2, "no further than the last row");
    key(w, Key::UpArrow);
    key(w, Key::Return);
    assert_eq!(added.borrow().last().unwrap(), "Trip", "Down then Up");

    // Suggestions that answer an older keystroke are never taken: what is typed is.
    type_text(w, "trip");
    answer(&st, "tri", &["Trip", "trips"], false);
    type_text(w, "s");
    key(w, Key::DownArrow);
    assert_eq!(
        st.get_tag_pick(),
        0,
        "Down waits for the answer to what is typed"
    );
    key(w, Key::Return);
    assert_eq!(added.borrow().last().unwrap(), "trips", "what was typed");
    assert_eq!(added.borrow().len(), 4);

    // Esc still closes.
    key(w, Key::Escape);
    assert!(!st.get_tag_open());
}

fn the_title_renames_the_file_in_place() {
    let h = FeedbackPage::new().unwrap();
    let st = h.global::<PlayState>();
    let marks = h.global::<MarkEdit>();
    h.global::<Theater>().set_on(false);
    st.set_page(1);
    st.set_kind(0);
    st.set_title("Ep 1".into());
    st.set_file_stem("ep1".into());
    st.set_file_ext(".mp4".into());
    let asked = Rc::new(RefCell::new(Vec::<String>::new()));
    let started = Rc::new(Cell::new(0));
    let s = started.clone();
    st.on_start_rename(move || s.set(s.get() + 1));
    let a = asked.clone();
    let weak = h.as_weak();
    st.on_rename(move |t| {
        a.borrow_mut().push(t.to_string());
        let h = weak.upgrade().unwrap();
        let st = h.global::<PlayState>();
        if t == "taken" {
            st.set_rename_error("That name is taken".into());
        } else {
            st.set_renaming(false);
        }
    });
    h.show().unwrap();
    tick(32);
    let w = h.window();
    // The pencil is at the right end of the title, under the player.
    let pencil = (
        24.0 + h.get_player_width() - 15.0,
        16.0 + h.get_player_height() + 12.0 + 2.0 + 15.0,
    );
    click(w, &marks, pencil.0, pencil.1);
    assert!(st.get_renaming(), "the pencil opens the field");
    assert_eq!(started.get(), 1);
    assert_eq!(
        st.get_rename_text(),
        "ep1",
        "the name without its extension"
    );
    // The name is selected: typing replaces it; Enter renames.
    type_text(w, "Summit");
    key(w, Key::Return);
    assert_eq!(asked.borrow().as_slice(), ["Summit"]);
    assert!(!st.get_renaming(), "renamed: the title is back");

    // A name that cannot be keeps the field open with the reason; Esc gives it up.
    click(w, &marks, pencil.0, pencil.1);
    type_text(w, "taken");
    key(w, Key::Return);
    assert!(st.get_renaming(), "a refused name stays");
    assert_eq!(st.get_rename_error(), "That name is taken");
    key(w, Key::Escape);
    assert!(!st.get_renaming());
    assert_eq!(st.get_rename_error(), "");
    assert_eq!(asked.borrow().len(), 2, "Esc renames nothing");

    // A click outside renames.
    click(w, &marks, pencil.0, pencil.1);
    type_text(w, "Dawn");
    click(w, &marks, 600.0, 760.0);
    assert_eq!(asked.borrow().last().unwrap(), "Dawn", "a click outside");
    assert!(!st.get_renaming());

    // Refused by a click outside: the field takes the keyboard back to be corrected; the line
    // under it is no outside; the next click outside gives the edit up without asking again.
    click(w, &marks, pencil.0, pencil.1);
    type_text(w, "taken");
    click(w, &marks, 600.0, 760.0);
    assert!(st.get_renaming(), "a refused name stays");
    assert_eq!(asked.borrow().len(), 4);
    type_text(w, "x");
    assert_eq!(
        st.get_rename_text(),
        "takenx",
        "the field has the keyboard again"
    );
    assert_eq!(st.get_rename_error(), "", "typing clears the reason");
    st.set_rename_error("That name is taken".into());
    tick(16);
    // The reason's line, under the field.
    click(w, &marks, 60.0, pencil.1 + 30.0);
    assert!(st.get_renaming(), "the line under the field is not outside");
    click(w, &marks, 600.0, 760.0);
    assert!(!st.get_renaming(), "the second click outside gives up");
    assert_eq!(asked.borrow().len(), 4, "without renaming");
}

fn theater_and_the_fold_headers() {
    let h = FeedbackPage::new().unwrap();
    let st = h.global::<PlayState>();
    let marks = h.global::<MarkEdit>();
    let theater = h.global::<Theater>();
    theater.set_on(false);
    st.set_page(1);
    st.set_kind(0);
    st.set_title("A video".into());
    h.show().unwrap();
    tick(32);
    let w = h.window();
    assert!(
        theater.get_available(),
        "a wide page has a column to put away"
    );
    assert_eq!(h.get_player_width(), 1280.0 - 3.0 * 24.0 - 384.0);

    // Up next's header: a click anywhere on it (not only the chevron) folds and opens.
    let header = (1280.0 - 24.0 - 384.0 + 60.0, 16.0 + 24.0);
    click(w, &marks, header.0, header.1);
    assert!(st.get_upnext_folded(), "the title of the header folds");
    tick(400);
    click(w, &marks, header.0 + 200.0, header.1);
    assert!(!st.get_upnext_folded(), "and opens");

    // Theater: the player takes the page's width, and comes back.
    theater.set_on(true);
    tick(32);
    assert_eq!(h.get_player_width(), 1280.0 - 2.0 * 24.0);
    // The column is put away: its header is no longer there to click.
    click(w, &marks, header.0, header.1);
    assert!(!st.get_upnext_folded());
    theater.set_on(false);
    tick(32);
    assert_eq!(h.get_player_width(), 1280.0 - 3.0 * 24.0 - 384.0);

    // A video with chapters: the panel's header folds and opens with a click anywhere on it.
    st.set_chapter_count(2);
    tick(32);
    click(w, &marks, header.0, header.1);
    assert!(st.get_panel_closed(), "the panel's header folds");
    tick(400);
    click(w, &marks, header.0, header.1);
    assert!(!st.get_panel_closed(), "and opens");
}

/// Run from `lane_drag_tests`, which sets up the one testing platform of the process.
pub(crate) fn the_play_page_feedback() {
    tag_field_picks_as_notion_does();
    the_title_renames_the_file_in_place();
    theater_and_the_fold_headers();
}
