//! The lyrics of the now-playing view (nowplaying.slint) in a window of the testing backend: the
//! line being sung is brought to the same height of the panel, smoothly, never past the ends of
//! the list, and a click on a line asks for its time.

use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{PointerEventButton, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, LogicalPosition, ModelRc, SharedString, VecModel};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

slint::slint! {
    import { LyricsPanel, NowPlaying } from "../vuna-ui/ui/nowplaying.slint";
    export { NowPlaying }
    export component Harness inherits Window {
        width: 400px;
        height: 300px;
        out property <length> scroll: panel.scroll;
        out property <bool> held: panel.held;
        panel := LyricsPanel {
            width: 400px;
            height: 300px;
            font-size: 24px;
        }
    }
}

/// Lets the scroll animation run to its end.
fn settle() {
    for _ in 0..40 {
        mock_elapsed_time(Duration::from_millis(25));
        update_timers_and_animations();
    }
}

fn scroll_at(h: &Harness, line: i32) -> f32 {
    h.global::<NowPlaying>().set_current(line);
    settle();
    h.get_scroll()
}

/// Run from `lane_drag_tests`, which sets up the one testing platform of the process.
pub(crate) fn the_line_being_sung_is_kept_in_view() {
    let h = Harness::new().unwrap();
    let np = h.global::<NowPlaying>();
    let lines: Vec<SharedString> = (0..40).map(|i| format!("Line {i}").into()).collect();
    np.set_lines(ModelRc::new(VecModel::from(lines)));
    np.set_lyrics_kind(1);
    h.show().unwrap();
    settle();
    assert_eq!(h.get_scroll(), 0.0, "the first lines need no scroll");

    // Before the first line and on it: the list stays at its top.
    assert_eq!(scroll_at(&h, -1), 0.0);
    assert_eq!(scroll_at(&h, 0), 0.0);
    // Further on, the list moves up, one line's height a line.
    let ten = scroll_at(&h, 10);
    let eleven = scroll_at(&h, 11);
    let twenty = scroll_at(&h, 20);
    assert!(ten < 0.0, "{ten}");
    assert!(eleven < ten && twenty < eleven, "{ten} {eleven} {twenty}");
    let step = ten - eleven;
    assert!((20.0..80.0).contains(&step), "a line is {step}px");
    assert!(((ten - twenty) - 10.0 * step).abs() < 1.0);
    // The last line can still come up to the same place: the list has room below it.
    let last = scroll_at(&h, 39);
    assert!((last - (twenty - 19.0 * step)).abs() < 1.0, "{last}");
    // Back to the start (a seek): the list follows.
    assert_eq!(scroll_at(&h, 0), 0.0);

    // A panel made while a line is being sung (the Lyrics chip, a resize, the tab coming back)
    // opens at that line, not at the top.
    let again = Harness::new().unwrap();
    let np2 = again.global::<NowPlaying>();
    let lines: Vec<SharedString> = (0..40).map(|i| format!("Line {i}").into()).collect();
    np2.set_lines(ModelRc::new(VecModel::from(lines)));
    np2.set_lyrics_kind(1);
    np2.set_current(20);
    again.show().unwrap();
    settle();
    assert!(
        (again.get_scroll() - twenty).abs() < 1.0,
        "{} {twenty}",
        again.get_scroll()
    );
    drop(again);

    // A click on a line asks for that line.
    let asked = Rc::new(Cell::new(-1));
    let seen = asked.clone();
    np.on_seek_line(move |i| seen.set(i));
    let y = scroll_at(&h, 5);
    // The line being sung sits at 38% of the panel's height.
    let at = LogicalPosition::new(100.0, 300.0 * 0.38);
    let win = h.window();
    win.dispatch_event(WindowEvent::PointerMoved { position: at });
    win.dispatch_event(WindowEvent::PointerPressed {
        position: at,
        button: PointerEventButton::Left,
    });
    win.dispatch_event(WindowEvent::PointerReleased {
        position: at,
        button: PointerEventButton::Left,
    });
    assert_eq!(asked.get(), 5, "scrolled to {y}");
}

/// Run from `lane_drag_tests`. The wheel scrolls the lines away from the one being sung; a few
/// seconds later the view goes back to it by itself, with no new line coming; and nothing waits
/// once it is back.
pub(crate) fn a_scrolled_view_goes_back_to_the_line_being_sung() {
    let h = Harness::new().unwrap();
    let np = h.global::<NowPlaying>();
    let lines: Vec<SharedString> = (0..40).map(|i| format!("Line {i}").into()).collect();
    np.set_lines(ModelRc::new(VecModel::from(lines)));
    np.set_lyrics_kind(1);
    np.set_current(20);
    h.show().unwrap();
    settle();
    let kept = h.get_scroll();
    assert!(kept < 0.0, "{kept}");
    assert!(!h.get_held());
    h.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(200.0, 150.0),
        delta_x: 0.0,
        delta_y: 240.0,
    });
    settle();
    let away = h.get_scroll();
    assert!(
        away > kept + 50.0,
        "the wheel moved the lines: {kept} {away}"
    );
    assert!(h.get_held());
    // Two seconds on, the view is where the user left it.
    for _ in 0..80 {
        mock_elapsed_time(Duration::from_millis(25));
        update_timers_and_animations();
    }
    assert!((h.get_scroll() - away).abs() < 1.0);
    // A few seconds more: back at the line being sung.
    for _ in 0..120 {
        mock_elapsed_time(Duration::from_millis(25));
        update_timers_and_animations();
    }
    settle();
    assert!(
        (h.get_scroll() - kept).abs() < 1.0,
        "{} {kept}",
        h.get_scroll()
    );
    assert!(!h.get_held(), "the timer stopped");
}
