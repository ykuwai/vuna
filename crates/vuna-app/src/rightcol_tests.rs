//! Shared page tools and queue rows, driven by the same headless platform as lane drags.
use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{Key, PointerEventButton, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, LogicalPosition, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

slint::slint! {
    import { RowDrag } from "../vuna-ui/ui/rowdrag.slint";
    import { QueuePreviewRow, QueuePreview, PlayState } from "../vuna-ui/ui/playpage.slint";
    import { OrderTools, FolderToolbar, FolderSortOverlay } from "../vuna-ui/ui/listtoolbar.slint";
    import { FilterState } from "../vuna-ui/ui/filterstate.slint";
    import { FolderTools } from "../vuna-ui/ui/detaillist.slint";
    export { PlayState, QueuePreview, FilterState, FolderTools }
    export component QueueHarness inherits Window {
        width: 360px;
        height: 300px;
        in property <[QueuePreview]> entries;
        out property <string> previous-label: previous.status;
        out property <string> current-label: current.status;
        out property <string> next-label: next.status;
        previous := QueuePreviewRow { y: 0px; width: 360px; entry: root.entries[0]; }
        current := QueuePreviewRow { y: 70px; width: 360px; entry: root.entries[1]; }
        next := QueuePreviewRow { y: 140px; width: 360px; entry: root.entries[2]; }
    }
    export component TwoColumnDragHarness inherits Window {
        width: 700px; height: 200px;
        callback moved-row(int, int);
        in-out property <int> revision;
        RowDrag {
            revision: root.revision;
            x: 0px; y: 0px;
            width: 24px; height: 60px;
            index: 0; count: 6; columns: 2;
            step: 70px; column-step: 300px;
            reordered(from, to) => { root.moved-row(from, to); }
        }
    }
    export component ToolsHarness inherits Window {
        width: 800px;
        height: 400px;
        callback shuffled;
        callback sorted(int);
        OrderTools {
            x: 10px; y: 10px;
            width: self.preferred-width;
            height: 32px;
            sort: 0; base-sort: 0;
            shuffle => { root.shuffled(); }
        }
        if FilterState.folder-sort-open: FolderSortOverlay {
            width: root.width; height: root.height;
            options: [0, 1, 2, 3]; current: 0;
            picked(i) => { root.sorted(i); }
        }
    }
    export component TaggedFilesHarness inherits Window {
        width: 900px;
        height: 400px;
        in-out property <int> kinds: 3;
        callback shuffled;
        FolderToolbar {
            x: 10px; y: 10px; width: 880px;
            kinds: root.kinds; present: 7; count: 10;
            sort: 0; base-sort: 0;
            set-kinds(k) => { root.kinds = k; }
            toggle-shuffle => { root.shuffled(); }
        }
    }
}

fn settle() {
    mock_elapsed_time(Duration::from_millis(32));
    update_timers_and_animations();
}
fn click(win: &slint::Window, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    win.dispatch_event(WindowEvent::PointerMoved { position });
    win.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    win.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    settle();
}
fn key(win: &slint::Window, text: impl Into<slint::SharedString>) {
    let text = text.into();
    win.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    win.dispatch_event(WindowEvent::KeyReleased { text });
    settle();
}

pub(crate) fn queue_labels_picks_and_drags() {
    let h = QueueHarness::new().unwrap();
    h.set_entries(ModelRc::new(VecModel::from(vec![
        QueuePreview {
            title: "Before".into(),
            row: 3,
            previous: true,
            ..Default::default()
        },
        QueuePreview {
            title: "Playing".into(),
            row: 4,
            current: true,
            ..Default::default()
        },
        QueuePreview {
            title: "Next".into(),
            row: 5,
            ..Default::default()
        },
    ])));
    let picks = Rc::new(RefCell::new(Vec::new()));
    let moved = Rc::new(RefCell::new(Vec::new()));
    let p = picks.clone();
    let m = moved.clone();
    h.global::<PlayState>()
        .on_pick_queue_row(move |i| p.borrow_mut().push(i));
    h.global::<PlayState>()
        .on_reorder_row(move |from, to| m.borrow_mut().push((from, to)));
    h.global::<PlayState>().set_queue_count(8);
    h.show().unwrap();
    settle();
    assert_ne!(h.get_previous_label(), h.get_current_label());
    assert_ne!(h.get_current_label(), h.get_next_label());
    click(h.window(), 100.0, 30.0);
    click(h.window(), 100.0, 100.0);
    click(h.window(), 100.0, 170.0);
    assert_eq!(*picks.borrow(), [3, 4, 5]);
    // The next row moves down; the handle keeps the original row until release.
    let start = LogicalPosition::new(348.0, 170.0);
    let end = LogicalPosition::new(348.0, 240.0);
    h.window()
        .dispatch_event(WindowEvent::PointerMoved { position: start });
    h.window().dispatch_event(WindowEvent::PointerPressed {
        position: start,
        button: PointerEventButton::Left,
    });
    h.window()
        .dispatch_event(WindowEvent::PointerMoved { position: end });
    settle();
    assert!(moved.borrow().is_empty(), "no order changes before release");
    h.window().dispatch_event(WindowEvent::PointerReleased {
        position: end,
        button: PointerEventButton::Left,
    });
    settle();
    assert_eq!(*moved.borrow(), [(5, 6)]);
    assert_eq!(*picks.borrow(), [3, 4, 5], "dragging never plays a row");
    click(h.window(), 348.0, 170.0);
    assert_eq!(
        moved.borrow().len(),
        1,
        "a click on the grip does not reorder"
    );
    // The current row's grip is inactive, including a drag across its neighbour.
    let start = LogicalPosition::new(348.0, 100.0);
    let end = LogicalPosition::new(348.0, 170.0);
    h.window()
        .dispatch_event(WindowEvent::PointerMoved { position: start });
    h.window().dispatch_event(WindowEvent::PointerPressed {
        position: start,
        button: PointerEventButton::Left,
    });
    h.window()
        .dispatch_event(WindowEvent::PointerMoved { position: end });
    h.window().dispatch_event(WindowEvent::PointerReleased {
        position: end,
        button: PointerEventButton::Left,
    });
    settle();
    assert_eq!(moved.borrow().len(), 1, "the playing row stays anchored");
    h.hide().unwrap();
}

pub(crate) fn dragging_across_two_columns() {
    let h = TwoColumnDragHarness::new().unwrap();
    let moved = Rc::new(RefCell::new(Vec::new()));
    let m = moved.clone();
    h.on_moved_row(move |from, to| m.borrow_mut().push((from, to)));
    h.show().unwrap();
    settle();
    let start = LogicalPosition::new(12.0, 30.0);
    let end = LogicalPosition::new(312.0, 30.0);
    h.window()
        .dispatch_event(WindowEvent::PointerMoved { position: start });
    h.window().dispatch_event(WindowEvent::PointerPressed {
        position: start,
        button: PointerEventButton::Left,
    });
    h.window()
        .dispatch_event(WindowEvent::PointerMoved { position: end });
    h.window().dispatch_event(WindowEvent::PointerReleased {
        position: end,
        button: PointerEventButton::Left,
    });
    settle();
    assert_eq!(
        *moved.borrow(),
        [(0, 1)],
        "the adjacent column is a reorder target"
    );
    h.window()
        .dispatch_event(WindowEvent::PointerMoved { position: start });
    h.window().dispatch_event(WindowEvent::PointerPressed {
        position: start,
        button: PointerEventButton::Left,
    });
    h.window()
        .dispatch_event(WindowEvent::PointerMoved { position: end });
    h.set_revision(1);
    settle();
    h.window().dispatch_event(WindowEvent::PointerReleased {
        position: end,
        button: PointerEventButton::Left,
    });
    settle();
    assert_eq!(
        moved.borrow().len(),
        1,
        "a changed playback order cancels the old drag"
    );
    h.hide().unwrap();
}

pub(crate) fn shared_sort_and_shuffle_tools() {
    let h = ToolsHarness::new().unwrap();
    let shuffled = Rc::new(Cell::new(0));
    let sorted = Rc::new(RefCell::new(Vec::new()));
    let c = shuffled.clone();
    h.on_shuffled(move || c.set(c.get() + 1));
    let s = sorted.clone();
    h.on_sorted(move |i| s.borrow_mut().push(i));
    h.show().unwrap();
    settle();
    click(h.window(), 30.0, 26.0);
    assert!(h.global::<FilterState>().get_folder_sort_open());
    key(h.window(), Key::DownArrow);
    key(h.window(), Key::Return);
    assert_eq!(
        *sorted.borrow(),
        [1],
        "the shared menu offers newest after name"
    );
    assert!(!h.global::<FilterState>().get_folder_sort_open());
    // Locate the second chip without depending on the selected language's word width.
    for x in (120..350).step_by(4) {
        click(h.window(), x as f32, 26.0);
        if shuffled.get() > 0 {
            break;
        }
        h.global::<FilterState>().invoke_close_all();
    }
    assert_eq!(shuffled.get(), 1);
    h.hide().unwrap();
}

pub(crate) fn tagged_files_offer_the_folder_tools() {
    let h = TaggedFilesHarness::new().unwrap();
    let changes = Rc::new(RefCell::new(Vec::new()));
    let on = changes.clone();
    h.global::<FolderTools>()
        .on_set_list_view(move |list| on.borrow_mut().push(list));
    h.show().unwrap();
    settle();
    // Walk the toolbar, recording all kind chips; controls later in the row cannot add kinds.
    let mut seen = vec![h.get_kinds()];
    for x in (12..500).step_by(3) {
        click(h.window(), x as f32, 26.0);
        seen.push(h.get_kinds());
        h.global::<FilterState>().invoke_close_all();
    }
    for kind in [3, 1, 2, 4] {
        assert!(seen.contains(&kind), "kind {kind}: {seen:?}");
    }
    // Grid/list is the folder component's switch, with the same callback.
    for y in [26.0, 70.0, 114.0] {
        for x in (12..890).step_by(3) {
            click(h.window(), x as f32, y);
            h.global::<FilterState>().invoke_close_all();
        }
    }
    assert!(!changes.borrow().is_empty());
    h.hide().unwrap();
}
