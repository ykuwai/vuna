//! The Tags page driven with pointer and key events in a window of the testing backend: its ⋯
//! menu renames a tag in its row (Enter renames, Esc leaves it) and deletes one only once the
//! question is answered.

use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{Key, PointerEventButton, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, LogicalPosition, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

slint::slint! {
    import { TagsPage, TagsState, TagRow, TagDeleteConfirm } from "../vuna-ui/ui/tagspage.slint";
    export { TagsState, TagRow }
    export component TagsHarness inherits Window {
        width: 800px;
        height: 600px;
        // As the page column lays it out: its own height, from the top.
        TagsPage {
            y: 0;
            width: 800px;
            height: self.preferred-height;
        }
        if TagsState.confirm-id >= 0: TagDeleteConfirm {
            width: 800px;
            height: 600px;
        }
    }
}

fn settle() {
    for _ in 0..4 {
        mock_elapsed_time(Duration::from_millis(50));
        update_timers_and_animations();
    }
}

fn click(window: &slint::Window, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    settle();
}

fn key(window: &slint::Window, text: SharedString) {
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
    settle();
}

fn row(id: i32, name: &str) -> TagRow {
    TagRow {
        id,
        name: name.into(),
        videos: 2,
        photos: 1,
        songs: 0,
        total: 3,
    }
}

/// Where the first row's ⋯ is, and where its menu's rows land: the menu opens under the row,
/// against its right edge (see `TagLine`). The row is 800 px wide, so its ⋯ (32 px, in a 36 px
/// slot 6 px from the edge) is at x 776 and the 200 px menu starts at x 594.
struct MenuSpots {
    more: (f32, f32),
    rename: (f32, f32),
    delete: (f32, f32),
}

fn spots_for(row_top: f32) -> MenuSpots {
    let menu_y = row_top + 56.0 - 4.0;
    MenuSpots {
        more: (776.0, row_top + 28.0),
        rename: (694.0, menu_y + 6.0 + 17.0),
        delete: (694.0, menu_y + 6.0 + 34.0 + 2.0 + 17.0),
    }
}

/// The top of the first row: found by clicking down the middle of the list (below the filter
/// row and the count line, whose height is the font's) until the first tag opens.
fn first_row_top(win: &slint::Window, opened: &RefCell<Vec<String>>) -> f32 {
    for y in (40..=300).step_by(2) {
        click(win, 400.0, y as f32);
        if opened.borrow().first().is_some_and(|t| t == "travel") {
            // The row is 56 px high; the click landed somewhere in it: its top is where a click
            // 2 px higher opened nothing.
            return y as f32;
        }
        opened.borrow_mut().clear();
    }
    panic!("the first row was not found");
}

pub(crate) fn the_tags_page_renames_and_deletes_through_its_menu() {
    let h = TagsHarness::new().unwrap();
    let g = h.global::<TagsState>();
    g.set_total(2);
    g.set_rows(ModelRc::new(VecModel::from(vec![
        row(1, "travel"),
        row(2, "trip"),
    ])));
    let renamed = Rc::new(RefCell::new(Vec::<(i32, String)>::new()));
    let deleted = Rc::new(RefCell::new(Vec::<i32>::new()));
    let asked = Rc::new(RefCell::new(Vec::<String>::new()));
    let opened = Rc::new(RefCell::new(Vec::<String>::new()));
    {
        let opened = opened.clone();
        g.on_open(move |name| opened.borrow_mut().push(name.to_string()));
        let renamed = renamed.clone();
        g.on_rename(move |id, text| renamed.borrow_mut().push((id, text.to_string())));
        let deleted = deleted.clone();
        g.on_delete(move |id| deleted.borrow_mut().push(id));
        // As app/tags.rs answers: a name with another tag's key merges into it.
        let asked = asked.clone();
        g.on_merge_into(move |id, text| {
            asked.borrow_mut().push(text.to_string());
            if id == 1 && text.to_lowercase() == "trip" {
                "trip".into()
            } else {
                SharedString::new()
            }
        });
    }
    h.show().unwrap();
    settle();
    let win = h.window();

    // A click on a row opens its tag.
    let spots = spots_for(first_row_top(win, &opened));
    // ⋯, Rename: the row turns into a field holding the name, and keeps it.
    click(win, spots.more.0, spots.more.1);
    click(win, spots.rename.0, spots.rename.1);
    assert_eq!(
        asked.borrow().first().map(String::as_str),
        Some("travel"),
        "Rename showed the field"
    );
    assert_eq!(g.get_renaming(), 1, "the field stays once shown");
    // Esc leaves the name as it was.
    key(win, Key::Escape.into());
    assert_eq!(g.get_renaming(), -1);
    assert!(renamed.borrow().is_empty());

    // Typed over the selected name, then Enter: renamed. While the text is another tag's name,
    // the row asks what it would merge into (and says so).
    click(win, spots.more.0, spots.more.1);
    click(win, spots.rename.0, spots.rename.1);
    assert_eq!(g.get_renaming(), 1);
    for c in ["T", "r", "i", "p"] {
        key(win, c.into());
    }
    assert_eq!(asked.borrow().last().map(String::as_str), Some("Trip"));
    key(win, Key::Return.into());
    assert_eq!(*renamed.borrow(), [(1, "Trip".to_owned())]);
    assert_eq!(g.get_renaming(), -1);

    // ⋯, Delete: asked first; the button waits a moment, then deletes.
    click(win, spots.more.0, spots.more.1);
    click(win, spots.delete.0, spots.delete.1);
    assert_eq!(g.get_confirm_id(), 1);
    assert_eq!(g.get_confirm_name(), "travel");
    assert_eq!(g.get_confirm_total(), 3);
    assert!(deleted.borrow().is_empty());
    mock_elapsed_time(Duration::from_secs(2));
    update_timers_and_animations();
    // Delete is the last button of the sheet: the bottom right of its 480 px card, centred in
    // the window. Its height is the text's, so it is looked for down that edge; a click on the
    // card elsewhere does nothing.
    let card_right = 400.0 + 240.0 - 24.0;
    let mut pressed = false;
    'search: for y in (240..=420).step_by(4) {
        for dx in [30.0, 50.0] {
            click(win, card_right - dx, y as f32);
            if !deleted.borrow().is_empty() {
                pressed = true;
                break 'search;
            }
            assert!(
                g.get_confirm_id() >= 0,
                "a click at y {y} closed the sheet without deleting"
            );
        }
    }
    assert!(pressed, "the sheet's Delete button was not found");
    assert_eq!(*deleted.borrow(), [1]);
    assert_eq!(g.get_confirm_id(), -1);
}
