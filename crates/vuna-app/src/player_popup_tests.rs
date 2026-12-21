//! The gear menu of a video tab in a window of the testing backend (the real `AppWindow`): a
//! press anywhere outside it puts it away, and the click that press ends in does nothing else
//! (the gear does not open it again); full screen puts it away too.

use crate::{AppWindow, MarkEdit, MenuItem, VideoView};
use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{PointerEventButton, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, ModelRc, VecModel};
use std::time::Duration;

/// The play page alone, with its own globals.
mod page {
    slint::slint! {
        import { PlayPage, PlayState } from "../vuna-ui/ui/playpage.slint";
        import { PhotoState } from "../vuna-ui/ui/photoview.slint";
        import { VideoView } from "../vuna-ui/ui/videoview.slint";
        import { MarkEdit } from "../vuna-ui/ui/markedit.slint";
        export { PlayState, PhotoState, VideoView, MarkEdit }
        export component PopupHarness inherits Window {
            width: 1280px;
            height: 800px;
            PlayPage {
                width: 1280px;
                height: 800px;
            }
        }
    }
}

const W: f32 = 1400.0;
const H: f32 = 800.0;

fn tick(ms: u64) {
    for _ in 0..(ms / 16).max(1) {
        mock_elapsed_time(Duration::from_millis(16));
        update_timers_and_animations();
    }
}

/// A click, reported to the window before it is delivered (as the app's event hook does), with
/// a frame between the press and the release (as a hand makes it).
fn click(ui: &AppWindow, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let w = ui.window();
    w.dispatch_event(WindowEvent::PointerMoved { position });
    tick(16);
    ui.invoke_pointer_pressed(x, y);
    w.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    tick(32);
    w.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    tick(320);
}

/// Run from `lane_drag_tests`, which sets up the one testing platform of the process.
pub(crate) fn the_gear_menu_goes_on_a_press_outside_it() {
    let ui = AppWindow::new().unwrap();
    ui.window().set_size(LogicalSize::new(W, H));
    let video = ui.global::<VideoView>();
    let marks = ui.global::<MarkEdit>();
    let row = |label: &str, selected| MenuItem {
        label: label.into(),
        selected,
    };
    video.set_speed_items(ModelRc::new(VecModel::from(vec![
        row("1x", true),
        row("2x", false),
    ])));
    ui.set_controls_visible(true);
    ui.set_has_media(true);
    ui.show().unwrap();
    tick(320);
    // The window's click on the video, as `window/callbacks.rs` decides it (a click that only
    // put a menu away does not pause).
    let pauses = std::rc::Rc::new(std::cell::Cell::new(0));
    let weak = ui.as_weak();
    let p = pauses.clone();
    ui.on_video_clicked(move || {
        let ui = weak.unwrap();
        let video = ui.global::<VideoView>();
        if crate::window::callbacks::click_only_dismisses(
            video.get_settings_open() || ui.get_menu_open(),
            video.get_dismissed_press(),
            ui.global::<MarkEdit>().get_press_gen(),
        ) {
            video.set_settings_open(false);
            return;
        }
        p.set(p.get() + 1);
    });

    // The gear: the buttons at the right end of the bar are, from the right, full screen,
    // picture in picture and the gear (48 px each, the plate 12 px in from the edge).
    let (gear_x, gear_y) = (W - 16.0 - 48.0 * 2.0 - 24.0, H - 12.0 - 20.0);
    click(&ui, gear_x, gear_y);
    assert!(video.get_settings_open(), "the gear opens the menu");

    // A press inside the menu (its lower right part, above the bar) leaves it.
    let inside = (W - 12.0 - 60.0, H - 64.0 - 16.0);
    ui.invoke_pointer_pressed(inside.0, inside.1);
    tick(32);
    assert!(
        video.get_settings_open(),
        "a press inside the menu keeps it"
    );
    assert_ne!(video.get_dismissed_press(), marks.get_press_gen());

    // A click on the picture puts it away (its press did, and says so) and does not pause.
    click(&ui, 400.0, 300.0);
    assert!(!video.get_settings_open(), "a press outside puts it away");
    assert_eq!(video.get_dismissed_press(), marks.get_press_gen());
    assert_eq!(pauses.get(), 0, "the click that put it away did not pause");
    click(&ui, 400.0, 300.0);
    assert_eq!(pauses.get(), 1, "the next click pauses");

    // A click on the gear while it is open: the press puts it away, and the click does not open
    // it again.
    click(&ui, gear_x, gear_y);
    assert!(video.get_settings_open(), "opened again");
    click(&ui, gear_x, gear_y);
    assert!(!video.get_settings_open(), "the gear closed it");
    click(&ui, gear_x, gear_y);
    assert!(video.get_settings_open(), "and opens it the next time");

    // Full screen puts it away.
    ui.set_fullscreen(true);
    tick(32);
    assert!(!video.get_settings_open(), "full screen puts it away");
    ui.set_fullscreen(false);
    tick(32);

    // So does the video going (another page).
    video.set_settings_open(true);
    tick(32);
    ui.set_has_media(false);
    tick(32);
    assert!(!video.get_settings_open(), "a page change puts it away");
}

/// The play page's player: a press beside its gear menu puts the menu away, and so does the
/// mini player (the I key), where it stayed floating before.
pub(crate) fn the_play_pages_gear_menu_goes_with_a_press_and_with_the_mini_player() {
    use page::{MarkEdit, PhotoState, PlayState, PopupHarness, VideoView};
    let h = PopupHarness::new().unwrap();
    let st = h.global::<PlayState>();
    let photo = h.global::<PhotoState>();
    let video = h.global::<VideoView>();
    let marks = h.global::<MarkEdit>();
    st.set_page(1);
    st.set_kind(0);
    photo.set_video(true);
    photo.set_overlay(true);
    photo.set_overlay_layer(true);
    h.show().unwrap();
    tick(320);
    let press = |x: f32, y: f32| {
        marks.set_press_x(x);
        marks.set_press_y(y);
        marks.set_press_gen(marks.get_press_gen() + 1);
        tick(32);
    };

    video.set_settings_open(true);
    tick(320);
    // Far from the player, on the column at the right.
    press(1200.0, 700.0);
    assert!(
        !video.get_settings_open(),
        "a press on the page puts it away"
    );
    assert_eq!(video.get_dismissed_press(), marks.get_press_gen());

    video.set_settings_open(true);
    tick(320);
    st.set_mini(1);
    tick(32);
    assert!(!video.get_settings_open(), "the mini player puts it away");
}
