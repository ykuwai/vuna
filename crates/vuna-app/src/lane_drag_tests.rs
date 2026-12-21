//! The boxes over the picture and the bars on the lanes, driven with pointer events in a window
//! of the testing backend: a drag must go on while the host changes the very rows being dragged.

use i_slint_backend_testing::{init_integration_test_with_mock_time, mock_elapsed_time};
use slint::platform::{PointerEventButton, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, LogicalPosition, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

slint::slint! {
    import { PictureBoxes, LaneBars, LaneState, PictureBox, LaneBar } from "../vuna-ui/ui/videolanes.slint";
    import { SnapState } from "../vuna-ui/ui/snap.slint";
    export { LaneState, SnapState }
    export component Harness inherits Window {
        width: 800px;
        height: 450px;
        in property <[PictureBox]> boxes;
        in property <[LaneBar]> bars;
        PictureBoxes {
            width: 800px;
            height: 450px;
            kind: 0;
            boxes: root.boxes;
            aspect: 1.7778;
        }
        LaneBars {
            y: 300px;
            width: 800px;
            height: 40px;
            lane-h: 20px;
            lanes: 2;
            kind: 0;
            view-start: 0;
            view-end: 40;
            bars: root.bars;
        }
    }
}

fn box_at(x: f32, y: f32, w: f32, h: f32) -> PictureBox {
    PictureBox {
        id: 7,
        x,
        y,
        w,
        h,
        selected: true,
        radius: 0.0,
        has_frame: false,
        frame: Default::default(),
    }
}

fn step(window: &slint::Window, x: f32, y: f32) {
    window.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(x, y),
    });
    mock_elapsed_time(Duration::from_millis(16));
    update_timers_and_animations();
}

fn a_box_dragged_goes_on_while_the_host_moves_it_live() {
    let h = Harness::new().unwrap();
    let model = Rc::new(VecModel::from(vec![box_at(0.3, 0.3, 0.2, 0.2)]));
    h.set_boxes(ModelRc::from(model.clone()));
    let seen = Rc::new(RefCell::new(Vec::<(f32, f32, f32, f32)>::new()));
    {
        let (model, seen) = (model.clone(), seen.clone());
        h.global::<LaneState>()
            .on_live_moved(move |_, _, x, y, w, hh| {
                seen.borrow_mut().push((x, y, w, hh));
                model.set_row_data(0, box_at(x, y, w, hh));
            });
    }
    h.show().unwrap();
    let win = h.window();
    // The picture: 800 x 450 at aspect 1.7778 fills the window. The box's centre:
    let (cx, cy) = (0.4 * 800.0, 0.4 * 450.0);
    win.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(cx, cy),
    });
    win.dispatch_event(WindowEvent::PointerPressed {
        position: LogicalPosition::new(cx, cy),
        button: PointerEventButton::Left,
    });
    for i in 1..=40 {
        step(win, cx + i as f32 * 3.0, cy);
    }
    let live = seen.borrow().len();
    let last = *seen.borrow().last().expect("the box followed live");
    win.dispatch_event(WindowEvent::PointerReleased {
        position: LogicalPosition::new(cx + 120.0, cy),
        button: PointerEventButton::Left,
    });
    eprintln!("live calls {live}, last {last:?}");
    // 120 px right of 800 px is 0.15 of the picture.
    assert!(live >= 3, "live moves: {live}");
    assert!((last.0 - 0.45).abs() < 0.03, "box x {}", last.0);
}

fn a_box_resized_by_a_corner_goes_on_while_the_host_moves_it_live() {
    let h = Harness::new().unwrap();
    let model = Rc::new(VecModel::from(vec![box_at(0.3, 0.3, 0.2, 0.2)]));
    h.set_boxes(ModelRc::from(model.clone()));
    let seen = Rc::new(RefCell::new(Vec::<(f32, f32, f32, f32)>::new()));
    {
        let (model, seen) = (model.clone(), seen.clone());
        h.global::<LaneState>()
            .on_live_moved(move |_, _, x, y, w, hh| {
                seen.borrow_mut().push((x, y, w, hh));
                model.set_row_data(0, box_at(x, y, w, hh));
            });
    }
    h.show().unwrap();
    let win = h.window();
    // Bottom right corner of the box.
    let (cx, cy) = (0.5 * 800.0, 0.5 * 450.0);
    win.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(cx, cy),
    });
    win.dispatch_event(WindowEvent::PointerPressed {
        position: LogicalPosition::new(cx, cy),
        button: PointerEventButton::Left,
    });
    for i in 1..=40 {
        step(win, cx + i as f32 * 3.0, cy + i as f32 * 2.0);
    }
    let last = *seen.borrow().last().expect("the box followed live");
    win.dispatch_event(WindowEvent::PointerReleased {
        position: LogicalPosition::new(cx + 120.0, cy + 80.0),
        button: PointerEventButton::Left,
    });
    eprintln!("live {} all {:?}", seen.borrow().len(), seen.borrow());
    assert!(last.2 > 0.3, "box width {}", last.2);
}

fn the_start_of_a_bar_dragged_gives_new_ends() {
    let h = Harness::new().unwrap();
    let bar = |start: f32, end: f32| LaneBar {
        id: 1,
        lane: 0,
        start,
        end,
        selected: true,
        keys: ModelRc::default(),
        key: -1,
        name: Default::default(),
        has_thumb: false,
        thumb: Default::default(),
        muted: false,
        missing: false,
        kind: 0,
    };
    let model = Rc::new(VecModel::from(vec![bar(10.0, 20.0)]));
    h.set_bars(ModelRc::from(model.clone()));
    let spans = Rc::new(RefCell::new(Vec::<(f32, f32)>::new()));
    let previews = Rc::new(RefCell::new(Vec::<f32>::new()));
    {
        let spans = spans.clone();
        let previews = previews.clone();
        let g = h.global::<LaneState>();
        g.on_set_span(move |_, _, s, e| spans.borrow_mut().push((s, e)));
        g.on_edge_preview(move |_, t| previews.borrow_mut().push(t));
        // Nothing to stop on in this window.
        let snap = h.global::<SnapState>();
        snap.on_near(|t, _, _, _| t);
        snap.on_move_by(|_, _, _, _, _| 0.0);
    }
    h.show().unwrap();
    let win = h.window();
    // 40 s over 800 px: 20 px a second. The bar spans x 200..400; lane 0 is the lower row.
    let (sx, sy) = (203.0, 300.0 + 30.0);
    win.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(sx, sy),
    });
    win.dispatch_event(WindowEvent::PointerPressed {
        position: LogicalPosition::new(sx, sy),
        button: PointerEventButton::Left,
    });
    for i in 1..=20 {
        step(win, sx - i as f32 * 4.0, sy);
    }
    win.dispatch_event(WindowEvent::PointerReleased {
        position: LogicalPosition::new(sx - 80.0, sy),
        button: PointerEventButton::Left,
    });
    eprintln!(
        "spans {:?} previews {:?}",
        spans.borrow(),
        previews.borrow().len()
    );
    let spans = spans.borrow();
    assert_eq!(spans.len(), 1, "one new span");
    assert!((spans[0].0 - 6.0).abs() < 0.3, "start {}", spans[0].0);
    assert!((spans[0].1 - 20.0).abs() < 0.01);
    let _ = model.row_count();
}

#[test]
fn drags_on_the_boxes_and_bars() {
    // The backend is set once for the process, so the drags run one after the other.
    init_integration_test_with_mock_time();
    a_box_dragged_goes_on_while_the_host_moves_it_live();
    a_box_resized_by_a_corner_goes_on_while_the_host_moves_it_live();
    the_start_of_a_bar_dragged_gives_new_ends();
    crate::rightcol_tests::queue_labels_picks_and_drags();
    crate::rightcol_tests::dragging_across_two_columns();
    crate::rightcol_tests::shared_sort_and_shuffle_tools();
    crate::rightcol_tests::tagged_files_offer_the_folder_tools();
    crate::selectable_tests::text_drag_and_multiple_clicks_select_without_scrolling();
    crate::selectable_tests::shift_arrows_extend_home_grid_ranges_and_shrink_them();
    crate::tab_focus_tests::tab_walks_the_page();
    crate::tab_focus_tests::the_music_page_walks_its_songs();
    crate::music_list_tests::the_music_lists_keep_their_rows_through_a_click();
    crate::lyrics_tests::the_line_being_sung_is_kept_in_view();
    crate::play_page_tests::the_song_page_and_the_mini_player_call_the_app();
    crate::play_page_tests::the_song_stage_keeps_its_bar_under_the_pointer();
    crate::play_page_tests::every_song_row_answers_a_click();
    crate::play_page_tests::theater_keeps_the_list_beside_the_description();
    crate::play_page_tests::video_wheel_keeps_page_scroll_until_idle();
    crate::play_page_tests::settings_mouse_drag_does_not_scroll();
    crate::lyrics_tests::a_scrolled_view_goes_back_to_the_line_being_sung();
    crate::play_edit_tests::the_play_pages_editors_and_column();
    crate::play_feedback_tests::the_play_page_feedback();
    crate::tags_page_tests::the_tags_page_renames_and_deletes_through_its_menu();
    // Before the player's tests: the logo test checks that no timer is left running at rest.
    crate::home_ui_tests::the_logo_name_lands_on_a_spring();
    crate::home_ui_tests::the_list_headings_stay_in_view();
    crate::home_ui_tests::the_folder_list_headings_stay_in_view();
    crate::player_popup_tests::the_gear_menu_goes_on_a_press_outside_it();
    crate::folder_access_tests::the_folder_note_answers_its_buttons();
    crate::player_popup_tests::the_play_pages_gear_menu_goes_with_a_press_and_with_the_mini_player(
    );
}
