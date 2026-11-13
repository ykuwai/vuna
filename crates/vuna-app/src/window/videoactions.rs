//! The video controls' callbacks (`VideoActions`). The bar and the gear menu are the same parts
//! on a video tab and on a video in a page layer, so one handler serves both: while the photo
//! viewer's layer is up the video is its, otherwise the tab's.

use crate::app::App;
use crate::codes::{PanelList, SettingsPage};
use crate::view;
use crate::{AppWindow, VideoActions, VideoView};
use slint::{ComponentHandle, SharedString};
use std::cell::RefCell;
use std::rc::Rc;
use vuna_core::{PlayerCommand, SeekTarget};

/// The video the controls drive is the page layer's.
fn page(a: &App) -> bool {
    view::page_layer_up(&a.ui())
}

pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let v = ui.global::<VideoActions>();
    on!(app, v.on_toggle_pause, |a| if page(a) {
        a.overlay_video_toggle()
    } else if a.video_editing() {
        // The editor's play button is Space's: the result, with the edited sound.
        a.video_edit_play_result()
    } else {
        a.apply(PlayerCommand::TogglePause)
    });
    on!(app, v.on_wheel, |a, delta, x, y, w, h| a
        .video_wheel(delta, x, y, w, h));
    on!(app, v.on_pan, |a, dx, dy, w, h| a.video_pan(dx, dy, w, h));
    on!(app, v.on_pinch, |a, ratio, x, y, w, h| a
        .video_pinch(ratio, x, y, w, h));
    // While editing, the buttons beside play jump to the start and to the end (Home, End).
    on!(app, v.on_previous, |a| if page(a) {
        a.overlay_video_previous()
    } else if a.video_editing() {
        a.seek_to(SeekTarget::Absolute(0.0))
    } else {
        a.press_previous()
    });
    // The queue first, on a video in a layer too, as the key does.
    on!(app, v.on_next, |a| if !page(a) && a.video_editing() {
        a.seek_to(SeekTarget::Percent(100.0))
    } else {
        crate::keys::next_video(a)
    });
    on_ref!(app, v.on_toggle_mute, |a| if page(a) {
        a.overlay_video_mute()
    } else {
        a.apply(PlayerCommand::ToggleMute)
    });
    on_ref!(app, v.on_set_volume, |a, volume| if page(a) {
        a.overlay_video_set_volume(f64::from(volume))
    } else {
        a.apply(PlayerCommand::SetMute(false));
        a.apply(PlayerCommand::SetVolume(f64::from(volume)));
    });
    on_ref!(app, v.on_toggle_subtitles, |a| if page(a) {
        a.overlay_video_toggle_subtitles()
    } else {
        a.apply(PlayerCommand::ToggleSubtitle)
    });
    on!(app, v.on_toggle_loop, |a| if page(a) {
        a.overlay_video_toggle_loop()
    } else {
        a.toggle_loop()
    });
    on!(app, v.on_toggle_autoplay, |a| {
        let on = !a.autoplay_on();
        a.set_autoplay(on);
    });
    on!(app, v.on_toggle_fullscreen, |a| a.toggle_fullscreen());
    // The list buttons of the layer's bar (a tab opens its side panel in Slint).
    on!(app, v.on_toggle_list, |a, tab| a
        .overlay_video_toggle_list(tab));
    on!(app, v.on_open_list, |a, tab| a.overlay_video_open_list(tab));
    on!(app, v.on_seek_hover, |a, p| if page(a) {
        a.overlay_video_seek_hover(p)
    } else {
        a.seek_hover(p)
    });
    on!(app, v.on_scrub_press, |a, p| if page(a) {
        a.overlay_video_scrub_press(p)
    } else {
        a.scrub_press(p)
    });
    on!(app, v.on_scrub, |a, p| if page(a) {
        a.overlay_video_scrub(p)
    } else {
        a.scrub(p)
    });
    on!(app, v.on_commit_seek, |a, p| if page(a) {
        a.overlay_video_commit(p)
    } else {
        a.scrub_release(p)
    });
    on!(app, v.on_jump_favorite, |a, i| {
        let i = i.max(0) as usize;
        if page(a) {
            a.overlay_video_jump_favorite(i)
        } else {
            a.jump_favorite(i)
        }
    });
    // The menus of the marks on the bar are the ones of their rows in the chapter list.
    let (weak, win) = (app.clone(), ui.as_weak());
    v.on_favorite_menu(move |i, x, y| {
        let Some(ui) = win.upgrade() else { return };
        if weak
            .try_borrow()
            .is_ok_and(|a| a.video().favorite_scenes.len() > i.max(0) as usize)
        {
            ui.invoke_mark_menu(PanelList::FavoriteScenes.to_i32(), i, x, y);
        }
    });
    let (weak, win) = (app.clone(), ui.as_weak());
    v.on_chapter_menu(move |p, x, y| {
        let Some(ui) = win.upgrade() else { return };
        let row = weak
            .try_borrow()
            .ok()
            .and_then(|a| a.user_chapter_at(f64::from(p)));
        if let Some(row) = row {
            ui.invoke_mark_menu(PanelList::Chapters.to_i32(), row as i32, x, y);
        }
    });
    let weak = app.clone();
    v.on_describe_position(move |p| match weak.try_borrow() {
        Ok(a) if page(&a) => a.overlay_video_describe(p),
        Ok(a) => a.describe(p),
        Err(_) => SharedString::new(),
    });
    let weak = app.clone();
    v.on_describe_favorite(move |i| match weak.try_borrow() {
        Ok(a) if page(&a) => a.overlay_video_describe_favorite(i.max(0) as usize),
        Ok(a) => a.describe_favorite(i.max(0) as usize),
        Err(_) => SharedString::new(),
    });
    on_ref!(app, v.on_settings_pick, |a, menu_page, index| if page(a) {
        a.overlay_video_settings_pick(menu_page, index)
    } else {
        if SettingsPage::from_i32(menu_page) == Some(SettingsPage::HoldSpeed) {
            crate::edit_host::set_hold_speed_index(index.max(0) as usize);
        } else if let Some(menu_page) = SettingsPage::from_i32(menu_page) {
            for cmd in view::settings_commands(menu_page, index.max(0) as usize, a.state()) {
                a.apply(cmd);
            }
        }
        a.ui()
            .global::<VideoView>()
            .set_settings_page(SettingsPage::Main.to_i32());
    });
    on_ref!(app, v.on_reveal_failed, |a| if page(a) {
        a.overlay_video_reveal_failed()
    } else {
        a.reveal_failed_video()
    });
    on!(app, v.on_close_failed, |a| a.close_front_tab());
}
