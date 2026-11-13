//! The photo viewer's callbacks (D-119): the pointer's wheel, drag, double click and pinch, and
//! the buttons of its arrows and bar. Each one forwards to a method of `App` (`app/photo_view.rs`).

use crate::app::App;
use crate::codes::idx;
use crate::{AppWindow, FileManager, PhotoInfoState, PhotoState, SlideshowState};
use slint::ComponentHandle;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The viewer's size: given to the app now, or once the app is free (then the newest size
/// reported meanwhile, not this one).
fn resized(app: &std::rc::Weak<RefCell<App>>, latest: &Rc<Cell<(f32, f32)>>) {
    let Some(rc) = app.upgrade() else { return };
    if let Ok(mut a) = rc.try_borrow_mut() {
        let (w, h) = latest.get();
        a.photo_resized(w, h);
        return;
    }
    let (app, latest) = (app.clone(), latest.clone());
    slint::Timer::single_shot(std::time::Duration::ZERO, move || resized(&app, &latest));
}

pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<PhotoState>();
    on!(app, st.on_wheel, |a, dy, x, y, _ctrl| a
        .photo_wheel(dy, (x, y)));
    on!(app, st.on_drag, |a, dx, dy| a.photo_drag(dx, dy));
    on!(app, st.on_double_clicked, |a, x, y| a
        .photo_double_click((x, y)));
    on!(app, st.on_pinch, |a, ratio, x, y| a
        .photo_pinch(ratio, (x, y)));
    on!(app, st.on_step, |a, delta| a.photo_step(delta as isize));
    on!(app, st.on_set_mode, |a, mode| a.photo_set_mode(mode));
    on!(app, st.on_copy, |a| a.photo_copy());
    on!(app, st.on_reveal, |a| a.photo_reveal());
    on!(app, st.on_toggle_favorite, |a| a
        .toggle_photo_favorite_current());
    on!(app, st.on_open_external, |a| a.photo_open_external());
    on!(app, st.on_fullscreen, |a| a.toggle_fullscreen());
    on!(app, st.on_close_overlay, |a| {
        a.close_overlay();
    });
    on!(app, st.on_edge_click, |a, edge, on| a
        .photo_edge_click(edge, on));
    on!(app, st.on_swipe_end, |a, dx, velocity, width| a
        .photo_swipe_end(dx, velocity, width));
    on!(app, st.on_open_in_tab, |a| a.overlay_to_tab());
    on!(app, st.on_edit_video, |a| a.video_edit_toggle());
    on!(app, st.on_toggle_panel, |a| a.photo_toggle_panel());
    // The list beside the picture is the video tab's panel: its rows, order and drags.
    on!(app, st.on_panel_moved, |a, first, end| a
        .photo_panel_moved(first, end));
    on!(app, st.on_panel_pick, |a, list, index| a
        .page_panel_pick(list, index.max(0) as usize));
    on!(app, st.on_panel_reorder, |a, list, from, to| {
        if let (Some(from), Some(to)) = (idx(from), idx(to)) {
            a.page_panel_reorder(list, from, to);
        }
    });
    on!(app, st.on_panel_sort_pick, |a, index| a
        .page_panel_sort_pick(index));
    on!(app, st.on_panel_rename, |a, list, id, name| a
        .page_panel_rename(list, &id, &name));
    on!(app, st.on_panel_remove, |a, list, id| a
        .page_panel_remove(list, &id));
    on!(app, st.on_panel_menu, |a, list, index, x, y| a.open_menu(
        crate::app::MenuKind::Panel,
        list,
        index,
        x,
        y
    ));
    on!(
        app,
        st.on_panel_move,
        |a, id| if let Ok(id) = id.parse::<i64>() {
            a.move_chapter_here(id);
        }
    );
    on!(app, st.on_panel_add, |a, list| a.page_panel_add(list));
    on!(app, st.on_panel_detect_scenes, |a| a.detect_scenes());
    on!(app, st.on_panel_marks_view_changed, |a| a
        .photo_panel_changed());
    on!(app, st.on_panel_resized, |a, width| a
        .photo_panel_resized(width));
    // From the viewers' change handlers, which also run while the app is busy: a window being
    // resized by the system (maximized again as the small window of picture in picture turns
    // back) draws frames inside that call. The size is then taken a moment later.
    let weak = Rc::downgrade(app);
    let latest = Rc::new(Cell::new((0.0, 0.0)));
    st.on_resized(move |w, h| {
        latest.set((w, h));
        resized(&weak, &latest);
    });
    app.borrow().photo_panel_publish_width();
    ui.global::<FileManager>()
        .set_os(crate::file_manager::os_code());

    // The info panel (I5).
    let info = ui.global::<PhotoInfoState>();
    on!(app, info.on_toggle, |a| a.photo_toggle_info());
    on_ref!(app, info.on_copy, |a, text| a.photo_info_copy(&text));
    on_ref!(app, info.on_copy_path, |a| a.photo_info_copy_path());
    on_ref!(app, info.on_reveal, |a| a.photo_reveal());
    on!(app, info.on_rename, |a, x, y| a.photo_info_rename(x, y));
    on_ref!(app, info.on_open_map, |a| a.photo_info_open_map());
    let ss = ui.global::<SlideshowState>();
    app.borrow().slideshow_publish();
    on!(app, ss.on_toggle, |a| a.slideshow_toggle());
    on!(app, ss.on_pick_secs, |a, secs| a
        .slideshow_set_secs(secs.max(0) as u32));
    on!(app, ss.on_set_looping, |a, on| a.slideshow_set_looping(on));
    on!(app, ss.on_set_shuffle, |a, on| a.slideshow_set_shuffle(on));
    on!(app, ss.on_set_fullscreen, |a, on| a
        .slideshow_set_fullscreen(on));
    on!(app, ss.on_set_switch_fade, |a, i| a.set_switch_fade(
        crate::viewer::slideshow::SwitchFade::from_index(i)
    ));
    on!(app, ss.on_frame_tick, |a| a.photo_frame());
}
