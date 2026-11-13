//! Typing with an input method over a selection, in a window of the testing backend: the
//! pre-edit and commit go through the same functions of the patched winit backend that its
//! `Ime::Preedit` and `Ime::Commit` events call.

use i_slint_backend_winit::{dispatch_ime_commit, dispatch_ime_preedit};
use slint::ComponentHandle;
use slint::platform::{Key, WindowEvent};

slint::slint! {
    export component ImeHarness inherits Window {
        width: 300px;
        height: 40px;
        in-out property <string> text <=> input.text;
        in property <bool> read-only;
        out property <int> cursor: input.cursor-position-byte-offset;
        out property <int> anchor: input.anchor-position-byte-offset;
        out property <string> preedit: input.preedit-text;
        out property <int> edits;
        public function select(anchor: int, focus: int) {
            input.focus();
            input.set-selection-offsets(anchor, focus);
        }
        input := TextInput {
            single-line: true;
            read-only: root.read-only;
            edited => {
                root.edits += 1;
            }
        }
    }
}

fn preedit(ui: &ImeHarness, text: &str) {
    let caret = text.len();
    dispatch_ime_preedit(ui.window(), text.into(), Some((caret, caret)));
}

fn commit(ui: &ImeHarness, text: &str) {
    // As winit does: the pre-edit is cleared, then the text committed.
    dispatch_ime_preedit(ui.window(), "".into(), None);
    dispatch_ime_commit(ui.window(), text.into());
}

fn undo(ui: &ImeHarness) {
    let w = ui.window();
    w.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    w.dispatch_event(WindowEvent::KeyPressed { text: "z".into() });
    w.dispatch_event(WindowEvent::KeyReleased { text: "z".into() });
    w.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
}

fn harness(text: &str) -> ImeHarness {
    // The platform is set once per thread; a test may make several windows.
    thread_local!(static INIT: () = i_slint_backend_testing::init_no_event_loop());
    INIT.with(|_| ());
    let ui = ImeHarness::new().unwrap();
    ui.set_text(text.into());
    ui
}

#[test]
fn a_composition_without_a_selection_inserts_at_the_caret() {
    let ui = harness("abc");
    ui.invoke_select(1, 1);
    preedit(&ui, "k");
    preedit(&ui, "か");
    assert_eq!(ui.get_text(), "abc");
    assert_eq!(ui.get_preedit(), "か");
    assert_eq!(ui.get_edits(), 0);
    commit(&ui, "か");
    assert_eq!(ui.get_text(), "aかbc");
    assert_eq!(ui.get_cursor(), 4);
    assert_eq!(ui.get_anchor(), 4);
    assert_eq!(ui.get_preedit(), "");
}

#[test]
fn a_composition_replaces_the_selection_as_it_starts() {
    // Dragged rightwards (the cursor at the end) and leftwards (the cursor at the start).
    for (anchor, focus) in [(6, 11), (11, 6)] {
        let ui = harness("hello world!");
        ui.invoke_select(anchor, focus);
        preedit(&ui, "k");
        assert_eq!(ui.get_text(), "hello !", "selection {anchor}..{focus}");
        assert_eq!((ui.get_cursor(), ui.get_anchor()), (6, 6));
        assert_eq!(ui.get_preedit(), "k");
        // Later updates, Backspace in the pre-edit included, touch only the pre-edit.
        preedit(&ui, "かn");
        preedit(&ui, "か");
        assert_eq!(ui.get_text(), "hello !");
        commit(&ui, "日本");
        assert_eq!(ui.get_text(), "hello 日本!");
        assert_eq!(ui.get_cursor(), 6 + "日本".len() as i32);
        assert_eq!(ui.get_anchor(), ui.get_cursor());

        // Undo takes the commit back, then brings the selection back, as for typing over it.
        undo(&ui);
        assert_eq!(ui.get_text(), "hello !");
        undo(&ui);
        assert_eq!(ui.get_text(), "hello world!");
        assert_eq!((ui.get_anchor(), ui.get_cursor()), (anchor, focus));
    }
}

#[test]
fn a_cancelled_composition_leaves_the_selection_deleted() {
    let ui = harness("abc");
    ui.invoke_select(0, 3);
    preedit(&ui, "k");
    assert_eq!(ui.get_text(), "");
    // Esc, or the last character of the pre-edit deleted: an empty pre-edit and no commit.
    dispatch_ime_preedit(ui.window(), "".into(), None);
    assert_eq!(ui.get_text(), "");
    assert_eq!(ui.get_preedit(), "");
    // The next composition has nothing left to replace.
    preedit(&ui, "a");
    commit(&ui, "a");
    assert_eq!(ui.get_text(), "a");
}

#[test]
fn an_empty_preedit_or_a_read_only_input_keeps_the_selection() {
    let ui = harness("abc");
    ui.invoke_select(0, 2);
    // Windows sends an empty pre-edit as a composition starts.
    dispatch_ime_preedit(ui.window(), "".into(), None);
    assert_eq!(ui.get_text(), "abc");
    assert_eq!((ui.get_anchor(), ui.get_cursor()), (0, 2));

    let ui = harness("abc");
    ui.set_read_only(true);
    ui.invoke_select(0, 2);
    preedit(&ui, "k");
    assert_eq!(ui.get_text(), "abc");
}
