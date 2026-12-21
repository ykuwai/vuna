//! Home's top and the folder list, in a window of the testing backend: the half turn of the name
//! beside the logo lands on a damped spring at any frame rate, and the headings of a folder's
//! list stay at the top of the page's view while the rows scroll under them.

use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{PointerEventButton, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, LogicalPosition, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

slint::slint! {
    import { LogoSpin } from "../vuna-ui/ui/logospin.slint";
    import { DetailList, FolderList, FolderTools } from "../vuna-ui/ui/detaillist.slint";
    import { TileFocus } from "../vuna-ui/ui/selection.slint";
    import { FolderTile, RecentItem } from "../vuna-ui/ui/types.slint";
    export { FolderTools, FolderTile, RecentItem, TileFocus }
    export component HomeHarness inherits Window {
        width: 900px;
        height: 400px;
        spring := LogoSpin { }
        out property <float> angle: spring.angle / 1deg;
        out property <int> turns: spring.turns;
        public function spin() {
            spring.spin();
        }
        // The files' list, or (with `folders-only`) a folder's subfolders with their own
        // headings, as a folder page without files has them.
        in property <bool> folders-only;
        in property <[RecentItem]> items;
        in property <[FolderTile]> tiles;
        in-out property <length> scroll;
        callback opened(int);
        callback folder-opened(int);
        // Where the list asked the page to scroll to (window coordinates).
        callback revealed(length, length);
        // The page's view, 100 px below the window's top; the list starts 60 px into the page.
        flick := Flickable {
            y: 100px;
            width: 900px;
            height: 300px;
            interactive: false;
            content-y <=> root.scroll;
            content-height: 4000px;
            if !root.folders-only: DetailList {
                y: 60px;
                width: 900px;
                height: self.preferred-height;
                items: root.items;
                count: root.items.length;
                thumb-level: 0;
                view-top: flick.absolute-position.y;
                view-height: flick.height;
                open(i) => {
                    root.opened(i);
                }
                reveal(y, h) => {
                    root.revealed(y, h);
                }
            }
            if root.folders-only: FolderList {
                y: 60px;
                width: 900px;
                height: self.preferred-height;
                tiles: root.tiles;
                header: true;
                thumb-level: 0;
                view-top: flick.absolute-position.y;
                open(i) => {
                    root.folder-opened(i);
                }
                reveal(y, h) => {
                    root.revealed(y, h);
                }
            }
        }
    }
}

fn frame(ms: f64) {
    mock_elapsed_time(Duration::from_secs_f64(ms / 1000.0));
    update_timers_and_animations();
}

/// The angle, frame by frame at `hz`, for `seconds` after a click on the name.
fn spin_at(ui: &HomeHarness, hz: f64, seconds: f64) -> Vec<f32> {
    ui.invoke_spin();
    let mut angles = vec![ui.get_angle()];
    let frames = (seconds * hz) as usize;
    for _ in 0..frames {
        frame(1000.0 / hz);
        angles.push(ui.get_angle());
    }
    angles
}

/// The swings past `target`: the furthest each run on one side of it goes, in degrees, signed.
fn swings(angles: &[f32], target: f32) -> Vec<f32> {
    let mut out: Vec<f32> = Vec::new();
    let mut side = 0i8;
    for a in angles {
        let d = a - target;
        let s = if d > 0.01 {
            1
        } else if d < -0.01 {
            -1
        } else {
            continue;
        };
        if s != side {
            out.push(d);
            side = s;
        } else if let Some(last) = out.last_mut()
            && d.abs() > last.abs()
        {
            *last = d;
        }
    }
    // The first run is the way up to the target, not a swing past it.
    out.into_iter().skip(1).collect()
}

fn check_landing(ui: &HomeHarness, hz: f64) {
    let start = ui.get_angle();
    let target = start + 180.0;
    let angles = spin_at(ui, hz, 1.6);
    // Every frame moves on from the one before: no frame jumps, and the last ones barely move.
    let steps: Vec<f32> = angles.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    let biggest = steps.iter().cloned().fold(0.0, f32::max);
    // The fastest part of the spring turns about 1400°/s.
    assert!(
        biggest < 1600.0 / hz as f32,
        "{hz} Hz: a frame jumped {biggest}°"
    );
    let settle = (1.2 * hz) as usize;
    let tail = steps[settle..].iter().cloned().fold(0.0, f32::max);
    assert!(
        tail < 0.1,
        "{hz} Hz: still moving {tail}° a frame at the end"
    );
    assert_eq!(
        *angles.last().unwrap(),
        target,
        "{hz} Hz: at rest on the half turn"
    );
    // Past the half turn, back past it, then settled: each swing smaller than the one before.
    let s = swings(&angles, target);
    assert!(s.len() >= 2, "{hz} Hz: swings {s:?}");
    assert!(
        (20.0..45.0).contains(&s[0]),
        "{hz} Hz: the first swing {s:?}"
    );
    assert!(
        (-10.0..-3.0).contains(&s[1]),
        "{hz} Hz: the swing back {s:?}"
    );
    assert!(
        s[2..].iter().all(|d| d.abs() < 1.5),
        "{hz} Hz: only two swings show {s:?}"
    );
    // At rest nothing is left running.
    assert_eq!(
        slint::platform::duration_until_next_timer_update(),
        None,
        "{hz} Hz: a timer still runs at rest"
    );
}

/// Run by `lane_drag_tests`: the testing backend is set up once in a process.
pub(crate) fn the_logo_name_lands_on_a_spring() {
    let ui = HomeHarness::new().unwrap();
    assert_eq!(ui.get_angle(), 0.0);
    check_landing(&ui, 60.0);
    check_landing(&ui, 120.0);
    assert_eq!(ui.get_turns(), 2);
    // A click while it still swings goes on from where it is, without a jump, to one more
    // half turn.
    ui.invoke_spin();
    let mut last = ui.get_angle();
    let mut biggest = 0.0f32;
    for i in 0..(2 * 120) {
        if i == 15 {
            ui.invoke_spin();
            let now = ui.get_angle();
            // (Within a millisecond of motion: the clock counts whole milliseconds.)
            assert!(
                (now - last).abs() < 3.0,
                "the second click moved it at once: {last} -> {now}"
            );
        }
        frame(1000.0 / 120.0);
        let a = ui.get_angle();
        biggest = biggest.max((a - last).abs());
        last = a;
    }
    // (It carries the speed it had into the new half turn, so it may move faster than from rest.)
    assert!(biggest < 20.0, "a frame jumped {biggest}°");
    assert_eq!(ui.get_angle(), 4.0 * 180.0);
    // A click late in a spring (1.15 s in) runs a whole spring of its own: the first one's end
    // (0.1 s later) does not cut it short with a snap.
    ui.invoke_spin();
    for _ in 0..138 {
        frame(1000.0 / 120.0);
    }
    ui.invoke_spin();
    let target = 6.0 * 180.0;
    let mut last = ui.get_angle();
    let mut biggest = 0.0f32;
    for _ in 0..144 {
        frame(1000.0 / 120.0);
        let a = ui.get_angle();
        biggest = biggest.max((a - last).abs());
        last = a;
    }
    assert!(biggest < 20.0, "a late click: a frame jumped {biggest}°");
    // 1.2 s after the second click it still swings towards its half turn, and then it stops.
    assert!(
        slint::platform::duration_until_next_timer_update().is_some(),
        "the spring of the second click was cut short"
    );
    let mut more = 0;
    while slint::platform::duration_until_next_timer_update().is_some() && more < 60 {
        frame(1000.0 / 120.0);
        more += 1;
    }
    let ended = 1.2 + more as f64 / 120.0;
    assert!(
        (1.24..1.4).contains(&ended),
        "the spring ended {ended} s after the click"
    );
    assert_eq!(ui.get_angle(), target);
    assert_eq!(slint::platform::duration_until_next_timer_update(), None);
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
    for _ in 0..30 {
        frame(16.0);
    }
}

/// Run by `lane_drag_tests`. The headings of a folder's list: at the list's top at first, then,
/// once the list has scrolled up past the top of the page's view, kept there over the rows (a
/// click on Name still sorts, and the row under them is not opened), until the list ends.
pub(crate) fn the_list_headings_stay_in_view() {
    let ui = HomeHarness::new().unwrap();
    let rows: Vec<RecentItem> = (0..40)
        .map(|i| RecentItem {
            title: format!("video {i}").into(),
            name: format!("video {i}").into(),
            name_ext: ".mp4".into(),
            ftype: "MP4".into(),
            path: format!("/v/video {i}.mp4").into(),
            ..Default::default()
        })
        .collect();
    ui.set_items(ModelRc::new(VecModel::from(rows)));
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let l = log.clone();
    ui.global::<FolderTools>()
        .on_sort_by(move |c| l.borrow_mut().push(format!("sort {c}")));
    let l = log.clone();
    ui.on_opened(move |i| l.borrow_mut().push(format!("open {i}")));
    // Name's heading, 15 px into the headings' line; the rows are 48 px (level 0).
    let name_x = 44.0 + 64.0 + 12.0 + 20.0;
    for _ in 0..10 {
        frame(16.0);
    }
    // Unscrolled: the headings are at the list's top, 60 px into the view.
    click(ui.window(), name_x, 100.0 + 60.0 + 15.0);
    assert_eq!(log.borrow().as_slice(), ["sort 0"]);
    log.borrow_mut().clear();
    // Scrolled 500 px: the list's top is far above the view, the headings are at its top.
    ui.set_scroll(-500.0);
    for _ in 0..10 {
        frame(16.0);
    }
    click(ui.window(), name_x, 100.0 + 15.0);
    assert_eq!(
        log.borrow().as_slice(),
        ["sort 0"],
        "the headings stayed in view"
    );
    log.borrow_mut().clear();
    // Just under them (on a row's picture), the row that has scrolled there: the view's top is
    // 500 px into the page, the rows start at 60 + 31, so 500 + 41 - 91 = 450 px into the rows,
    // row 9.
    click(ui.window(), 70.0, 100.0 + 41.0);
    assert_eq!(
        log.borrow().as_slice(),
        ["open 9"],
        "the row under the headings opens"
    );
    log.borrow_mut().clear();
    // Scrolled past the end of the list: the headings went up with its last row.
    let list_h = 31.0 + 40.0 * 48.0;
    ui.set_scroll(-(60.0 + list_h + 100.0));
    for _ in 0..10 {
        frame(16.0);
    }
    click(ui.window(), name_x, 100.0 + 15.0);
    assert!(log.borrow().is_empty(), "{:?}", log.borrow());

    // The keyboard on a row: the page is asked to bring it into view with the headings' height
    // above it, so it lands below them, not under them. Unscrolled, the rows start at
    // 100 + 60 + 31 in the window.
    ui.set_scroll(0.0);
    for _ in 0..10 {
        frame(16.0);
    }
    let asked = Rc::new(RefCell::new(Vec::<(f32, f32)>::new()));
    let a = asked.clone();
    ui.on_revealed(move |y, h| a.borrow_mut().push((y, h)));
    let focus = ui.global::<TileFocus>();
    focus.set_cards(true);
    focus.set_index(5);
    focus.set_serial(focus.get_serial() + 1);
    frame(16.0);
    assert_eq!(
        asked.borrow().last().copied(),
        Some((191.0 + 5.0 * 48.0 - 31.0, 48.0 + 31.0))
    );
    focus.set_cards(false);
    focus.set_index(-1);

    // A right click on the empty part of the headings (between the box and Name) asks for the
    // page's menu, as the page around them does.
    let l = log.clone();
    ui.global::<FolderTools>()
        .on_page_menu(move |_, _| l.borrow_mut().push("page menu".into()));
    ui.set_scroll(-500.0);
    for _ in 0..10 {
        frame(16.0);
    }
    right_click(ui.window(), 80.0, 100.0 + 15.0);
    assert_eq!(log.borrow().as_slice(), ["page menu"]);
}

fn right_click(window: &slint::Window, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Right,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Right,
    });
    for _ in 0..30 {
        frame(16.0);
    }
}

/// Run by `lane_drag_tests`. A folder page with subfolders and no files: the subfolders' list
/// has the headings, which stay in view over its rows as the files' do, and a folder brought
/// into view with the keyboard lands below them.
pub(crate) fn the_folder_list_headings_stay_in_view() {
    let ui = HomeHarness::new().unwrap();
    ui.set_folders_only(true);
    let tiles: Vec<FolderTile> = (0..40)
        .map(|i| FolderTile {
            name: format!("folder {i}").into(),
            badge: "3 videos".into(),
            ..Default::default()
        })
        .collect();
    ui.set_tiles(ModelRc::new(VecModel::from(tiles)));
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let l = log.clone();
    ui.global::<FolderTools>()
        .on_sort_by(move |c| l.borrow_mut().push(format!("sort {c}")));
    let l = log.clone();
    ui.on_folder_opened(move |i| l.borrow_mut().push(format!("open {i}")));
    let name_x = 44.0 + 64.0 + 12.0 + 20.0;
    for _ in 0..10 {
        frame(16.0);
    }
    click(ui.window(), name_x, 100.0 + 60.0 + 15.0);
    assert_eq!(log.borrow().as_slice(), ["sort 0"]);
    log.borrow_mut().clear();
    // Scrolled 500 px: the headings at the view's top, and under them the folder there:
    // 500 + 41 - (60 + 31) = 450 px into the 40 px rows, folder 11.
    ui.set_scroll(-500.0);
    for _ in 0..10 {
        frame(16.0);
    }
    click(ui.window(), name_x, 100.0 + 15.0);
    assert_eq!(
        log.borrow().as_slice(),
        ["sort 0"],
        "the headings stayed in view"
    );
    log.borrow_mut().clear();
    click(ui.window(), name_x, 100.0 + 41.0);
    assert_eq!(log.borrow().as_slice(), ["open 11"]);
    log.borrow_mut().clear();
    // Past the end of the list the headings went with it.
    ui.set_scroll(-(60.0 + 31.0 + 40.0 * 40.0 + 100.0));
    for _ in 0..10 {
        frame(16.0);
    }
    click(ui.window(), name_x, 100.0 + 15.0);
    assert!(log.borrow().is_empty(), "{:?}", log.borrow());
    // The keyboard on folder 4 (unscrolled, the list's top is 160 in the window): the room
    // asked for starts at the row's top less the headings, and holds both.
    ui.set_scroll(0.0);
    for _ in 0..10 {
        frame(16.0);
    }
    let asked = Rc::new(RefCell::new(Vec::<(f32, f32)>::new()));
    let a = asked.clone();
    ui.on_revealed(move |y, h| a.borrow_mut().push((y, h)));
    let focus = ui.global::<TileFocus>();
    focus.set_folder(4);
    focus.set_folder_serial(focus.get_folder_serial() + 1);
    frame(16.0);
    assert_eq!(
        asked.borrow().last().copied(),
        Some((160.0 + 4.0 * 40.0, 40.0 + 31.0))
    );
    focus.set_folder(-1);
}
