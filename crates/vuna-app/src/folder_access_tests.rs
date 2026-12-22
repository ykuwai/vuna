//! The App Sandbox's note that offers a file's folder (ui/folder_access.slint), in a window of
//! the testing backend: hidden it takes no click, shown its two buttons answer one each ("Allow…"
//! at the right end, "Not now" before it), and its words take none.

use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{PointerEventButton, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, LogicalPosition};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

mod note {
    slint::slint! {
        import { FolderAccess, FolderAccessNote } from "../vuna-ui/ui/folder_access.slint";
        export { FolderAccess }
        export component NoteHarness inherits Window {
            width: 1100px;
            height: 120px;
            out property <length> note-width: note.width;
            note := FolderAccessNote {
                x: 0px;
                y: 0px;
            }
        }
    }
}

use note::{FolderAccess, NoteHarness};

fn tick(ms: u64) {
    for _ in 0..(ms / 16).max(1) {
        mock_elapsed_time(Duration::from_millis(16));
        update_timers_and_animations();
    }
}

fn click(ui: &NoteHarness, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let w = ui.window();
    w.dispatch_event(WindowEvent::PointerMoved { position });
    tick(16);
    w.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    tick(16);
    w.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    tick(32);
}

/// Run from `lane_drag_tests`, which sets up the one testing platform of the process.
pub(crate) fn the_folder_note_answers_its_buttons() {
    let ui = NoteHarness::new().unwrap();
    let g = ui.global::<FolderAccess>();
    let heard = Rc::new(RefCell::new(Vec::<&str>::new()));
    let h = heard.clone();
    g.on_allow(move || h.borrow_mut().push("allow"));
    let h = heard.clone();
    g.on_dismiss(move || h.borrow_mut().push("dismiss"));
    ui.show().unwrap();
    tick(200);
    click(&ui, 40.0, 24.0);
    click(&ui, ui.get_note_width() - 30.0, 24.0);
    assert!(heard.borrow().is_empty(), "a hidden note takes no click");

    g.set_folder("Trip".into());
    g.set_open(true);
    tick(300);
    let width = ui.get_note_width();
    assert!(
        width > 300.0,
        "the note holds its words and buttons: {width}"
    );
    // Across the note from its right end: each click answered by what is under it.
    let mut x = width - 20.0;
    while x > 20.0 {
        click(&ui, x, 24.0);
        x -= 8.0;
    }
    let mut kinds = heard.borrow().clone();
    kinds.dedup();
    assert_eq!(
        kinds,
        ["allow", "dismiss"],
        "Allow… at the right end, then Not now"
    );
}
