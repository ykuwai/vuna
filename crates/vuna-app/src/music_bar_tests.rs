//! The music player's bar and its now-playing view (musicbar.slint) in a window of the testing
//! backend: a click on the bar's empty room opens the view, which slides up and back down; the
//! chevron closes it; the seek line says what the app answers for the place under the pointer
//! and seeks where it is pressed; play/pause and a row of Up next call the app.

use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{PointerEventButton, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, LogicalPosition, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

slint::slint! {
    import { MusicBarView, MusicOverlay, MusicBar, MusicRow } from "ui/musicbar.slint";
    import { NowPlaying } from "ui/nowplaying.slint";
    export { MusicBar, MusicRow, NowPlaying }
    export component BarHarness inherits Window {
        width: 1000px;
        height: 600px;
        out property <length> sheet-y: overlay.sheet-y;
        out property <string> hover: bar.hover-text;
        overlay := MusicOverlay {
            width: 1000px;
            height: 528px;
        }
        bar := MusicBarView {
            y: 528px;
            width: 1000px;
        }
    }
}

const BAR_Y: f32 = 528.0;

fn settle() {
    for _ in 0..20 {
        mock_elapsed_time(Duration::from_millis(20));
        update_timers_and_animations();
    }
}

fn click(h: &BarHarness, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let w = h.window();
    w.dispatch_event(WindowEvent::PointerMoved { position });
    w.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    w.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    update_timers_and_animations();
}

/// Run from `lane_drag_tests`, which sets up the one testing platform of the process.
pub(crate) fn the_bar_opens_its_view_and_plays() {
    let h = BarHarness::new().unwrap();
    let bar = h.global::<MusicBar>();
    let np = h.global::<NowPlaying>();
    np.set_active(true);
    np.set_title("Carry the Light".into());
    np.set_artist("The Paper Lanterns".into());
    bar.set_loaded(true);
    bar.set_playing(true);
    bar.set_has_next(true);
    bar.set_elapsed("1:16".into());
    bar.set_total("3:41".into());
    let rows: Vec<MusicRow> = (0..300)
        .map(|i| MusicRow {
            title: SharedString::from(format!("Song {i}")),
            artist: "Artist".into(),
            length: "3:00".into(),
        })
        .collect();
    bar.set_rows(ModelRc::new(VecModel::from(rows)));
    let toggles = Rc::new(Cell::new(0));
    let t = toggles.clone();
    bar.on_toggle(move || t.set(t.get() + 1));
    let seeks = Rc::new(RefCell::new(Vec::new()));
    let s = seeks.clone();
    bar.on_seek(move |f| s.borrow_mut().push(f));
    let jumps = Rc::new(RefCell::new(Vec::new()));
    let j = jumps.clone();
    bar.on_jump(move |i| j.borrow_mut().push(i));
    bar.on_hover_text(|f| SharedString::from(format!("at {:.2}  ·  a line", f)));
    h.show().unwrap();
    settle();

    // Closed, the view waits below its room.
    assert!(!bar.get_open());
    assert_eq!(h.get_sheet_y(), 528.0);

    // A click on the bar's empty room (beside the names) opens it; it slides up.
    click(&h, 330.0, BAR_Y + 62.0);
    assert!(bar.get_open(), "the empty room of the bar opens the view");
    mock_elapsed_time(Duration::from_millis(100));
    update_timers_and_animations();
    let midway = h.get_sheet_y();
    assert!(midway > 0.0 && midway < 528.0, "it slides: {midway}");
    settle();
    assert_eq!(h.get_sheet_y(), 0.0);

    // A row of Up next plays that song. The panel is at the right of the artwork, its rows of
    // 56 px under the chips.
    click(&h, 760.0, 240.0);
    click(&h, 760.0, 240.0 + 56.0 * 3.0);
    {
        let jumps = jumps.borrow();
        assert_eq!(jumps.len(), 2, "{jumps:?}");
        assert!((1..=2).contains(&jumps[0]), "{jumps:?}");
        assert_eq!(jumps[1] - jumps[0], 3, "rows of 56 px: {jumps:?}");
    }

    // The chevron at the right of the bar closes it again; it slides down.
    click(&h, 1000.0 - 16.0 - 18.0, BAR_Y + 36.0);
    assert!(!bar.get_open(), "the chevron closes the view");
    settle();
    assert_eq!(h.get_sheet_y(), 528.0);

    // Play/pause, in the middle.
    let middle_x = (1000.0 - (144.0 + 108.0)) / 2.0;
    click(&h, middle_x + 40.0 + 8.0 + 24.0, BAR_Y + 36.0);
    assert_eq!(toggles.get(), 1, "play/pause");
    assert!(!bar.get_open(), "a button is no click on the bar's room");

    // The seek line along the top edge: the pointer over it asks what is there, a press seeks.
    assert_eq!(h.get_hover(), "");
    let w = h.window();
    w.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(500.0, BAR_Y),
    });
    update_timers_and_animations();
    assert_eq!(h.get_hover(), "at 0.50  ·  a line");
    click(&h, 250.0, BAR_Y);
    let seeks = seeks.borrow();
    assert_eq!(seeks.len(), 1);
    assert!((seeks[0] - 0.25).abs() < 0.01, "{}", seeks[0]);
    w.dispatch_event(WindowEvent::PointerExited);
    update_timers_and_animations();
    assert_eq!(h.get_hover(), "");
}
