//! Pointer selection in a scrolling page, and Shift+arrows in Home's card shelves.
use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{Key, PointerEventButton, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, LogicalPosition, ModelRc, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

slint::slint! {
    import { SelectableText } from "../vuna-ui/ui/selectabletext.slint";
    import { CardGrid } from "../vuna-ui/ui/videocards.slint";
    import { Selection } from "../vuna-ui/ui/selection.slint";
    import { RecentItem } from "../vuna-ui/ui/types.slint";
    export { Selection, RecentItem }
    export component TextHarness inherits Window {
        width: 360px;
        height: 100px;
        out property <int> anchor: input.anchor-position-byte-offset;
        out property <int> cursor: input.cursor-position-byte-offset;
        out property <length> scroll: flick.content-y;
        out property <string> text: input.text;
        callback tag(string, int, int);
        public function request-tag() { input.request-tag(); }
        out property <string> clipboard-copy: pasted.text;
        public function paste-copy() { pasted.paste(); }
        pasted := TextInput { visible: false; }
        flick := Flickable {
            width: root.width;
            height: root.height;
            mouse-drag-pan-enabled: false;
            content-height: 600px;
            input := SelectableText {
                x: 0px;
                y: 0px;
                width: 350px;
                height: 80px;
                font-size: 20px;
                font-family: "FixedTestFont";
                text: "hello world 日本語";
                tag-enabled: true;
                add-tag(text, anchor, cursor) => { root.tag(text, anchor, cursor); }
            }
        }
    }
    export component GridHarness inherits Window {
        width: 900px;
        height: 900px;
        in property <length> grid-width: 900px;
        in property <[RecentItem]> items;
        out property <int> columns: grid.columns;
        public function enter() { grid.enter(); }
        grid := CardGrid {
            x: 0px;
            y: 0px;
            width: root.grid-width;
            items: root.items;
            section: -1;
            tab-stops: true;
            removable: false;
        }
    }
}

fn pointer(w: &slint::Window, x: f32, y: f32, down: bool) {
    let position = LogicalPosition::new(x, y);
    w.dispatch_event(WindowEvent::PointerMoved { position });
    w.dispatch_event(if down {
        WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        }
    } else {
        WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        }
    });
    update_timers_and_animations();
}

fn tick() {
    mock_elapsed_time(Duration::from_millis(30));
    update_timers_and_animations();
}

pub(crate) fn text_drag_and_multiple_clicks_select_without_scrolling() {
    let h = TextHarness::new().unwrap();
    h.show().unwrap();
    tick();
    pointer(h.window(), 4.0, 12.0, true);
    h.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(100.0, 55.0),
    });
    tick();
    pointer(h.window(), 100.0, 55.0, false);
    assert_ne!(h.get_anchor(), h.get_cursor(), "drag selects text");
    assert_eq!(h.get_scroll(), 0.0, "drag never pans the page");
    let tags = Rc::new(RefCell::new(Vec::new()));
    let got = tags.clone();
    h.on_tag(move |text, a, c| got.borrow_mut().push((text.to_string(), a, c)));
    h.invoke_request_tag();
    assert_eq!(
        tags.borrow()[0],
        (h.get_text().to_string(), h.get_anchor(), h.get_cursor())
    );
    // A fresh click, a double click, then a triple click in the first word.
    mock_elapsed_time(Duration::from_secs(1));
    for count in 1..=3 {
        pointer(h.window(), 18.0, 12.0, true);
        pointer(h.window(), 18.0, 12.0, false);
        let a = h.get_anchor().min(h.get_cursor()) as usize;
        let c = h.get_anchor().max(h.get_cursor()) as usize;
        if count == 1 {
            assert_eq!(a, c);
            h.invoke_request_tag();
            assert_eq!(tags.borrow()[1].1, tags.borrow()[1].2);
        } else if count == 2 {
            assert_eq!(&h.get_text()[a..c], "hello");
        } else {
            assert_eq!(&h.get_text()[a..c], h.get_text().as_str());
        }
        tick();
    }
    // A read-only selection must not be replaced by ordinary typing.
    h.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
    h.window()
        .dispatch_event(WindowEvent::KeyReleased { text: "x".into() });
    assert_eq!(h.get_text(), "hello world 日本語");
    mock_elapsed_time(Duration::from_secs(1));
    pointer(h.window(), 100.0, 12.0, true);
    pointer(h.window(), 4.0, 12.0, false);
    assert!(
        h.get_anchor() > h.get_cursor(),
        "backward dragging preserves the selection direction"
    );
    // The real context menu keeps the selection, and its actions use it.
    let expected = h.get_text()[h.get_cursor() as usize..h.get_anchor() as usize].to_owned();
    let before = tags.borrow().len();
    let menu = || {
        let position = LogicalPosition::new(18.0, 12.0);
        h.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Right,
        });
        h.window().dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Right,
        });
        tick();
    };
    let key = |key: Key| {
        h.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        h.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        tick();
    };
    menu();
    // From no highlight, Up reaches the last item (Search the web), then Search in vuna, then
    // Add as tag.
    key(Key::UpArrow);
    key(Key::UpArrow);
    key(Key::UpArrow);
    key(Key::Return);
    assert_eq!(tags.borrow().len(), before + 1);
    let tag = tags.borrow().last().unwrap().clone();
    assert_eq!(
        &tag.0[tag.1.min(tag.2) as usize..tag.1.max(tag.2) as usize],
        expected
    );
    menu();
    key(Key::DownArrow); // The first item: Copy.
    key(Key::Return);
    h.invoke_paste_copy();
    assert_eq!(h.get_clipboard_copy(), expected);
    h.hide().unwrap();
}

struct Card(PathBuf);
impl crate::selection::Listed for Card {
    fn path(&self) -> &Path {
        &self.0
    }
    fn kind(&self) -> crate::selection::Kind {
        crate::selection::Kind::Video
    }
}

fn arrow(h: &GridHarness, key: Key, shift: bool) {
    if shift {
        h.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Shift.into(),
        });
    }
    h.window()
        .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    h.window()
        .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    if shift {
        h.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Shift.into(),
        });
    }
    tick();
}

pub(crate) fn shift_arrows_extend_home_grid_ranges_and_shrink_them() {
    for width in [900.0, 240.0] {
        let h = GridHarness::new().unwrap();
        h.set_grid_width(width);
        let cards: Rc<Vec<Card>> = Rc::new(
            (0..12)
                .map(|i| Card(format!("/test/{i}.mp4").into()))
                .collect(),
        );
        h.set_items(ModelRc::new(VecModel::from(
            cards
                .iter()
                .map(|c| RecentItem {
                    path: c.0.to_string_lossy().as_ref().into(),
                    title: "Test".into(),
                    ..Default::default()
                })
                .collect::<Vec<_>>(),
        )));
        let picked = Rc::new(RefCell::new(crate::selection::Selection::default()));
        let g = h.global::<Selection>();
        g.set_enabled(true);
        g.set_mode(1);
        let p = picked.clone();
        let c = cards.clone();
        let weak = h.as_weak();
        g.on_span(move |list, from, to| {
            assert_eq!(list, -1, "the range belongs to Home's recent shelf");
            p.borrow_mut()
                .extend_from(c.as_slice(), c.len(), from as usize, to as usize);
            let ui = weak.unwrap();
            let g = ui.global::<Selection>();
            g.set_count(p.borrow().len() as i32);
            g.set_rev(g.get_rev() + 1);
        });
        let p = picked.clone();
        g.on_has(move |path, _| p.borrow().contains(Path::new(path.as_str())));
        h.show().unwrap();
        tick();
        h.invoke_enter();
        tick();
        let cols = h.get_columns() as usize;
        assert_eq!(cols, if width < 300.0 { 1 } else { 3 });
        arrow(&h, Key::RightArrow, true);
        assert_eq!(
            picked.borrow().len(),
            2,
            "Shift+Right includes the starting card"
        );
        arrow(&h, Key::DownArrow, true);
        assert_eq!(
            picked.borrow().len(),
            cols + 2,
            "Shift+Down moves one full row"
        );
        arrow(&h, Key::UpArrow, true);
        assert_eq!(
            picked.borrow().len(),
            2,
            "the range shrinks back toward its anchor"
        );
        arrow(&h, Key::LeftArrow, true);
        assert_eq!(picked.borrow().len(), 1);
        arrow(&h, Key::LeftArrow, true);
        assert_eq!(picked.borrow().len(), 1, "left at the beginning stays put");
        h.hide().unwrap();
    }
}
