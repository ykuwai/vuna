//! The assistant's wrapped command block must not consume extra vertical space.

use slint::ComponentHandle;
use slint::LogicalPosition;
use slint::platform::{PointerEventButton, WindowEvent, update_timers_and_animations};
use std::cell::Cell;
use std::rc::Rc;

use vuna_ui_harness::prefs_ui::*;

#[test]
fn command_block_does_not_stretch_with_available_height() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AssistantLayoutHarness::new().unwrap();
    ui.show().unwrap();
    update_timers_and_animations();
    let before = (ui.get_block_height(), ui.get_next_y());
    ui.set_available_height(800.0);
    update_timers_and_animations();
    let after = (ui.get_block_height(), ui.get_next_y());
    assert!(before.0 > 20.0);
    assert!((before.0 - after.0).abs() < 1.0);
    assert!((before.1 - after.1).abs() < 1.0);
}

#[test]
fn duplicate_badge_opens_the_duplicates_page_instead_of_the_video() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = DuplicateBadgeHarness::new().unwrap();
    ui.set_item(RecentItem {
        copies: 2,
        ..Default::default()
    });
    let navigated = Rc::new(Cell::new(false));
    let opened = Rc::new(Cell::new(false));
    let flag = navigated.clone();
    ui.global::<DupeState>()
        .on_show_page(move || flag.set(true));
    let flag = opened.clone();
    ui.on_opened(move || flag.set(true));
    ui.show().unwrap();
    update_timers_and_animations();
    let position = LogicalPosition::new(55.0, 17.0);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    update_timers_and_animations();
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    assert!(navigated.get());
    assert!(!opened.get());
}
