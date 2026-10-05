//! The photo viewer's callbacks (D-119): the pointer's wheel, drag, double click and pinch, and
//! the buttons of its arrows and bar. Each one forwards to a method of `App` (`app/photo_view.rs`).

use crate::app::App;
use crate::{AppWindow, FileManager, PhotoInfoState, PhotoState, SlideshowState, VideoActions};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;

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
    on!(app, st.on_toggle_panel, |a| a.photo_toggle_panel());
    on!(app, st.on_panel_moved, |a, first, end| a
        .photo_panel_moved(first, end));
    on!(app, st.on_panel_pick, |a, index| a
        .photo_panel_pick(index.max(0) as usize));
    on!(app, st.on_resized, |a, w, h| a.photo_resized(w, h));
    // The list's header, its layout and its width.
    on!(app, st.on_panel_set_sort, |a, by| a
        .photo_panel_set_sort(by));
    on!(app, st.on_panel_flip_direction, |a| a.photo_panel_flip());
    on!(app, st.on_panel_toggle_shuffle, |a| a
        .photo_panel_toggle_shuffle());
    on!(app, st.on_panel_set_tiles, |a, tiles| a
        .photo_panel_set_tiles(tiles));
    on!(app, st.on_panel_set_tile_level, |a, level| a
        .photo_panel_set_tile_level(level));
    on!(app, st.on_panel_sized, |a, width| a
        .photo_panel_sized(width));
    on!(app, st.on_panel_resized, |a, width| a
        .photo_panel_resized(width));
    on!(app, st.on_panel_reveal_target, |a, scrolled, view| a
        .photo_panel_reveal_target(scrolled, view));
    app.borrow().photo_panel_publish_width();
    ui.global::<FileManager>()
        .set_os(crate::file_manager::os_code());

    // The video playing in the page layer.
    let ov = ui.global::<VideoActions>();
    on_ref!(app, ov.on_toggle_pause, |a| a.overlay_video_toggle());
    on_ref!(app, ov.on_toggle_mute, |a| a.overlay_video_mute());
    on_ref!(app, ov.on_reveal_failed, |a| a
        .overlay_video_reveal_failed());
    on_ref!(app, ov.on_set_volume, |a, v| a
        .overlay_video_set_volume(f64::from(v)));
    on_ref!(app, ov.on_toggle_subtitles, |a| a
        .overlay_video_toggle_subtitles());
    on!(app, ov.on_previous, |a| a.overlay_video_previous());
    on!(app, ov.on_next, |a| a.photo_step(1));
    on!(app, ov.on_toggle_fullscreen, |a| a.toggle_fullscreen());
    on!(app, ov.on_toggle_loop, |a| a.overlay_video_toggle_loop());
    on!(app, ov.on_toggle_autoplay, |a| a
        .overlay_video_toggle_autoplay());
    on_ref!(app, ov.on_settings_pick, |a, page, index| a
        .overlay_video_settings_pick(page, index));
    on!(app, ov.on_toggle_list, |a, tab| a
        .overlay_video_toggle_list(tab));
    on!(app, ov.on_open_list, |a, tab| a
        .overlay_video_open_list(tab));
    on_ref!(app, ov.on_pick_chapter, |a, index| a
        .overlay_video_pick_chapter(index));
    on!(app, ov.on_seek_hover, |a, p| a.overlay_video_seek_hover(p));
    on!(app, ov.on_scrub_press, |a, p| a
        .overlay_video_scrub_press(p));
    on!(app, ov.on_scrub, |a, p| a.overlay_video_scrub(p));
    on!(app, ov.on_commit_seek, |a, p| a.overlay_video_commit(p));
    let weak = app.clone();
    ov.on_describe_position(move |p| match weak.try_borrow() {
        Ok(a) => a.overlay_video_describe(p),
        Err(_) => slint::SharedString::new(),
    });
    on!(app, ov.on_jump_favorite, |a, i| a
        .overlay_video_jump_favorite(i.max(0) as usize));
    let weak = app.clone();
    ov.on_describe_favorite(move |i| match weak.try_borrow() {
        Ok(a) => a.overlay_video_describe_favorite(i.max(0) as usize),
        Err(_) => slint::SharedString::new(),
    });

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
