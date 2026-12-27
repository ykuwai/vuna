//! The callbacks of the UI: playback, tabs, side panel, Home pages, search and the right-click
//! menus. Each one forwards to a method of `App`.

use crate::app::{self, App};
use crate::codes::{PanelList, Section, idx};
use crate::sync::MutexExt;
use crate::{
    AppWindow, CardEdit, MarkEdit, PaletteState, PreviewState, Strings, TabCard, TabDrag,
    VideoDrag, VideoView, home, keys, pointer, tabdrag, tabdrive, windows,
};
use slint::ComponentHandle;
use slint::winit_030::{WinitWindowAccessor, winit};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use vuna_core::{PlayerCommand, SeekTarget, TabId};

/// A second click within this time makes a double click (full screen) instead of play/pause.
const DOUBLE_CLICK: Duration = Duration::from_millis(280);

/// Typing in the search box waits this long for more keys before searching.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(80);

/// UI callbacks.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    crate::tint::wire(ui);
    // A click on a control anywhere gives the keyboard back to the player.
    let weak = ui.as_weak();
    ui.global::<crate::KeyFocus>().on_focus(move || {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_focus_keys();
        }
    });
    app::selection::wire(ui, app);
    app::folder_access::wire(ui, app);
    app::folder_tools::wire(ui, app);
    // A tip sits below its button: with a big mouse pointer it needs more room to be read.
    // The pointer hangs about 24 px (a button's half height and the gap) below its hot spot
    // without any extra room.
    let scale = ui.window().scale_factor();
    let reach = (crate::pointer::cursor_size() as f32 / scale - 24.0).max(0.0);
    ui.global::<crate::TipState>().set_cursor_gap(reach);
    let a = app.clone();
    ui.on_key(move |text, ctrl, shift, alt, meta| {
        keys::handle(&mut a.borrow_mut(), &text, ctrl, shift, alt, meta)
    });
    // Keys that a control with the keyboard has no use for.
    let tab = ui.global::<crate::TabState>();
    on!(app, tab.on_page_entered, |a| a.tab_enter());
    let (a, weak) = (app.clone(), ui.as_weak());
    tab.on_key_down(move |text, ctrl, shift, alt, meta, repeat, on_page| {
        if !on_page
            && !ctrl
            && !alt
            && !meta
            && keys::is_arrow(&text)
            && a.borrow().arrows_walk_cards()
        {
            return false;
        }
        weak.upgrade()
            .is_some_and(|ui| ui.invoke_window_key_down(text, ctrl, shift, alt, meta, repeat))
    });
    let weak = ui.as_weak();
    tab.on_key_up(move |text, alt| {
        weak.upgrade()
            .is_some_and(|ui| ui.invoke_window_key_up(text, alt))
    });
    let a = app.clone();
    ui.on_key_up(move || {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.video_edit_key_up();
            app.hold_play_end();
        }
    });
    // Command palette (Ctrl+K).
    let palette = ui.global::<PaletteState>();
    palette.on_own_key(|text, ctrl, shift, alt, meta| {
        crate::keymap::is_palette_key(&text, ctrl, shift, alt, meta)
    });
    on!(app, palette.on_toggle, |a| {
        let ui = a.ui();
        if ui.global::<PaletteState>().get_open() {
            a.palette_close();
        } else {
            a.palette_open();
        }
    });
    on!(app, palette.on_edited, |a, text| a.palette_filter(&text));
    on!(app, palette.on_step, |a, d| a.palette_step(d));
    on!(app, palette.on_run, |a, row| a.palette_run(row));
    on!(app, ui.on_palette_closed, |a| a.palette_close());
    // Clicking the video: wait briefly to see whether it becomes a double click, so a
    // double click only toggles full screen and never pauses the video.
    let a = app.clone();
    let click_timer = Rc::new(slint::Timer::default());
    ui.on_video_clicked(move || {
        let mut app = a.borrow_mut();
        // A click outside an open menu only closes it (YouTube).
        let ui = app.ui();
        let video = ui.global::<VideoView>();
        // (Its press may have put the gear menu away already.)
        if click_only_dismisses(
            video.get_settings_open() || ui.get_menu_open(),
            video.get_dismissed_press(),
            ui.global::<crate::MarkEdit>().get_press_gen(),
        ) {
            video.set_settings_open(false);
            ui.set_menu_open(false);
            return;
        }
        let now = Instant::now();
        if now < app.ignore_clicks_until {
            return;
        }
        if app.last_click.is_some_and(|t| now - t < DOUBLE_CLICK) {
            app.last_click = None;
            app.ignore_clicks_until = now + DOUBLE_CLICK;
            click_timer.stop();
            // A double click on the small window gives the window back.
            if app.pip_active() {
                app.leave_pip();
            } else {
                app.toggle_fullscreen();
            }
            return;
        }
        app.last_click = Some(now);
        // Like YouTube: show the play/pause icon right away, but only actually toggle once
        // it is clear this was not the first half of a double click.
        app.flash_pause_toggle();
        let a = a.clone();
        click_timer.start(slint::TimerMode::SingleShot, DOUBLE_CLICK, move || {
            let mut app = a.borrow_mut();
            if app.window_gone() {
                return;
            }
            app.last_click = None;
            // The video in front: a tab's, or the one in the viewer over the page (applied to
            // the tab behind it, the pause would show its icon and change nothing).
            if app.video_editing() {
                // In the editor a click plays the result, as Space does (the edited sound).
                app.video_edit_play_result();
            } else if app.song_stage_front() {
                // The stage of a song's play page: the song.
                app.music_toggle();
            } else {
                app.video_apply(PlayerCommand::TogglePause);
            }
            app.poke();
        });
    });
    let saved = ui.global::<crate::SavedFrame>();
    on_ref!(app, saved.on_reveal, |a, path| a.reveal_saved_frame(&path));
    on_ref!(app, ui.on_open_file, |a| a.open_dialog());
    on!(app, ui.on_paste_clipboard, |a| a.paste_from_clipboard());
    let a = app.clone();
    // The strip names tabs by id: a closed tab keeps its row while it shrinks away, so
    // strip positions don't map to tab indices. A tab already gone is ignored.
    ui.on_tab_activate(move |id| a.borrow_mut().activate_by_id(id as TabId));
    on!(app, ui.on_tab_close, |a, id| a.close_by_id(id as TabId));
    on!(app, ui.on_tab_mute, |a, id| a.toggle_tab_mute(id as TabId));
    on!(app, ui.on_watch_on_page, |a| {
        a.tab_to_page();
    });
    // A tab dragged out of the strip and let go: a new window where it was let go (D-062).
    let a = app.clone();
    let weak = ui.as_weak();
    ui.on_tab_tear_off(move |id, x, y| {
        let Some(ui) = weak.upgrade() else { return };
        let window = ui.window();
        let (scale, origin) = (window.scale_factor(), window.position());
        // The new window's tab strip comes under the pointer.
        let at = (
            origin.x + ((x - 120.0) * scale).round() as i32,
            origin.y + ((y - 18.0) * scale).round() as i32,
        );
        let (source, pointer) = {
            let app = a.borrow();
            (app.window, app.pointer.get())
        };
        // The carried tab's drag is over, whatever comes of it.
        tabdrag::finish(&ui, source, pointer);
        // Over another window's tab strip, the tab joins it. The window holding the pressed
        // button hears about the pointer wherever it goes, so the system says where it is.
        let hit = ui
            .window()
            .with_winit_window(|w: &winit::window::Window| pointer::global(w))
            .flatten()
            .and_then(|at| tabdrag::hit_test(at, &windows::drop_candidates(), source));
        if let Some(hit) = hit {
            a.borrow_mut()
                .move_tab_to_window(id as TabId, hit.window, Some(hit.index));
            return;
        }
        a.borrow_mut().move_tab_to_new_window(id as TabId, Some(at));
    });
    // A tab was pressed: where the pointer can be asked for, the drag is driven from here
    // (D-090); else the strip's own tear-off above works.
    let a = app.clone();
    let weak = ui.as_weak();
    ui.global::<TabDrag>().on_begin(move |id, x, y| {
        let Some(ui) = weak.upgrade() else { return };
        let window = a.borrow().window;
        tabdrive::begin(&ui, &a, window, id as TabId, (f64::from(x), f64::from(y)));
    });
    let a = app.clone();
    let weak = ui.as_weak();
    ui.on_tab_tearing(move |tearing| {
        let Some(ui) = weak.upgrade() else { return };
        let id = a.borrow().window;
        tabdrag::apply_cursor(ui.window(), tabdrag::set_dragging(id, tearing));
    });
    let a = app.clone();
    let card = ui.global::<TabCard>();
    card.on_opened(move |id| a.borrow_mut().tab_card_open(id as TabId));
    let a = app.clone();
    ui.global::<TabCard>()
        .on_closed(move || a.borrow_mut().tab_card_release());
    let a = app.clone();
    ui.on_panel_rename(move |mode, id, name| {
        let mut app = a.borrow_mut();
        if PanelList::from_i32(mode) == Some(PanelList::Folder) {
            // The row's path, checked against the folder as it is now.
            let path = PathBuf::from(id.as_str());
            if !app.siblings().0.contains(&path) {
                return;
            }
            app.rename_file_or_explain(&path, &name);
        } else if PanelList::from_i32(mode) == Some(PanelList::FavoriteScenes) {
            if let Ok(scene) = id.parse::<i64>() {
                app.rename_favorite_scene(scene, &name);
            }
        } else {
            app.rename_chapter(&id, &name);
        }
    });
    let a = app.clone();
    ui.on_panel_remove(move |mode, id| {
        let mut app = a.borrow_mut();
        match PanelList::from_i32(mode) {
            Some(PanelList::Chapters) => {
                if let Ok(bookmark) = id.parse::<i64>() {
                    app.remove_bookmark(bookmark);
                }
            }
            Some(PanelList::FavoriteScenes) => {
                if let Ok(scene) = id.parse::<i64>() {
                    app.remove_favorite_scene(scene);
                }
            }
            Some(PanelList::Queue) => {
                app.take_off_queue(&id);
                app.sync();
            }
            Some(PanelList::Folder) | None => {}
        }
    });
    on!(
        app,
        ui.on_panel_move,
        |a, id| if let Ok(id) = id.parse::<i64>() {
            a.move_chapter_here(id);
        }
    );
    let a = app.clone();
    ui.on_panel_add(move |list| {
        let mut app = a.borrow_mut();
        if PanelList::from_i32(list) == Some(PanelList::FavoriteScenes) {
            let time = app.tab().state.position;
            if let Some(row) = app.add_favorite_scene_at(time) {
                app.edit_panel_row(PanelList::FavoriteScenes, row);
            }
        } else {
            app.add_chapter_here();
        }
    });
    let a = app.clone();
    let mark_edit = ui.global::<MarkEdit>();
    mark_edit.on_set_time(move |list, id, text| a.borrow_mut().set_mark_time(list, &id, &text));
    // Moving the time in the field also moves the picture there, paused, so the edit can be
    // judged by eye.
    let a = app.clone();
    mark_edit.on_step_time(move |text, seconds| {
        let fps = a.borrow().video_state().fps;
        let stepped = crate::marks::step_time(&text, f64::from(seconds), fps);
        show_time(&a, stepped, text)
    });
    let a = app.clone();
    mark_edit.on_step_frame(move |text, forward| {
        let (fps, duration) = {
            let app = a.borrow();
            let state = app.video_state();
            (state.fps, state.duration())
        };
        let stepped = crate::marks::step_frame(&text, forward, fps, duration);
        show_time(&a, stepped, text)
    });
    let a = app.clone();
    mark_edit.on_show_time(move |text| {
        let fps = a.borrow().video_state().fps;
        let parsed = crate::marks::parse_field_time(&text, fps).map(|_| text.to_string());
        show_time(&a, parsed, text);
    });
    on!(app, ui.on_detect_scenes, |a| a.detect_scenes());
    on!(app, ui.on_panel_marks_view_changed, |a| a.sync());
    on!(app, ui.on_new_tab, |a| a.new_browse_tab());
    let a = app.clone();
    ui.on_panel_pick(move |tab, index| {
        let mut app = a.borrow_mut();
        let index = index as usize;
        match PanelList::from_i32(tab) {
            Some(PanelList::Folder) => {
                let (files, _) = app.siblings();
                if let Some(path) = files.get(index) {
                    if app.background_click() {
                        app.open_in_background(path, None);
                    } else {
                        app.open_keeping_context(path);
                    }
                }
            }
            Some(PanelList::Queue) => app.play_queued_or_background(index),
            Some(PanelList::FavoriteScenes) => {
                if let Some(f) = app.tab().favorite_scenes.get(index) {
                    app.apply(PlayerCommand::Seek(SeekTarget::Absolute(f.time)));
                }
            }
            Some(PanelList::Chapters) | None => {
                if let Some(m) = app.tab().markers().get(index) {
                    app.apply(PlayerCommand::Seek(SeekTarget::Absolute(m.time)));
                }
            }
        }
    });
}

/// Home pages: recent cards, folder sections, History and folder pages.
pub(super) fn home_pages(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    on!(app, ui.on_open_recent, |a, i| a
        .open_card(Section::Recent, i as usize));
    on!(
        app,
        ui.on_open_folder_video,
        |a, s, i| if let Some(section) = Section::from_i32(s) {
            a.open_card(section, i as usize);
        }
    );
    let edit = ui.global::<CardEdit>();
    let a = app.clone();
    edit.on_commit(move |path, name| {
        a.borrow_mut()
            .commit_inline_rename(std::path::Path::new(path.as_str()), &name);
    });
    // Esc hands the keyboard back to the player; the keyboard having gone elsewhere does not
    // take it back from there. The window may be inside a call of ours when the field lets go
    // of the focus, so it never waits for the app.
    let a = app.clone();
    let weak = ui.as_weak();
    edit.on_cancel(move || {
        if let Ok(app) = a.try_borrow() {
            app.cancel_inline_rename();
        }
        if let Some(ui) = weak.upgrade() {
            ui.invoke_focus_keys();
        }
    });
    let a = app.clone();
    edit.on_abandon(move || {
        if let Ok(app) = a.try_borrow() {
            app.cancel_inline_rename();
        }
    });
    on!(app, ui.on_drop_settled, |a| a.settle_sidebar_drop());
    let a = app.clone();
    ui.global::<VideoDrag>()
        .on_dropped(move |section, index, row| {
            if let Some(section) = Section::from_i32(section) {
                a.borrow_mut()
                    .drop_card_on_playlist(section, index as usize, row as usize);
            }
        });
    let preview = ui.global::<PreviewState>();
    let a = app.clone();
    preview.on_start(move |s, i, w, h| {
        if let Some(section) = Section::from_i32(s) {
            a.borrow_mut()
                .start_preview(section, i as usize, w, h, false);
        }
    });
    let a = app.clone();
    preview.on_start_highlights(move |s, i, w, h| {
        if let Some(section) = Section::from_i32(s) {
            a.borrow_mut()
                .start_preview(section, i as usize, w, h, true);
        }
    });
    on!(app, preview.on_end, |a| a.stop_preview());
    on!(app, preview.on_hover, |a, f| a.hover_preview_bar(f));
    on!(app, preview.on_seek, |a, f| a.seek_preview(f));
    on!(app, preview.on_toggle_mute, |a| a.toggle_preview_mute());
    on!(app, ui.on_open_page_video, |a, i| a
        .open_card(Section::PageGrid, i as usize));
    // Photos (D-112): the chips of the folder page, the cards in view, a finished scan.
    on!(app, ui.on_set_folder_kinds, |a, k| a.set_folder_kinds(k));
    // These two come from the grid's change handlers and a worker's wake-up; a report that finds
    // the app busy is dropped (the page asks again when it is rebuilt).
    // The folder page's grid says how wide it is and how much of it is in view, from its change
    // handlers, which run while the app may be busy filling the window: the latest answer is
    // kept and tried again a moment later.
    let latest = Rc::new(std::cell::Cell::new((0.0f32, 0.0f32, 0.0f32)));
    let a = app.clone();
    ui.on_grid_viewport(move |width, above, height| {
        latest.set((width, above, height));
        place_grid(&a, &latest);
    });
    // The list's rows in view: the pictures of its photos are asked for.
    let a = app.clone();
    ui.on_list_visible(move |first, end| {
        let (first, end) = (first.max(0) as usize, end.max(0) as usize);
        when_free(&a, Rc::new(move |app| app.list_visible(first, end)));
    });
    // The tiles of the grid glide to their new places: one step per frame while they do.
    let a = app.clone();
    ui.on_photo_anim(move || {
        if let Ok(app) = a.try_borrow() {
            crate::view::photo_grid::push_layout(&app);
        }
    });
    let a = app.clone();
    let weak = ui.as_weak();
    ui.on_photo_scan_done(move |dir| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.photo_scan_done(std::path::Path::new(dir.as_str()));
        } else {
            // The app was busy: say it again a moment later, so the page does read again.
            let weak = weak.clone();
            slint::Timer::single_shot(std::time::Duration::from_millis(100), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_photo_scan_done(dir);
                }
            });
        }
    });
    // Search: suggestions (or, on the results page, the results) follow the typing once it
    // pauses for a moment (the search runs on a worker thread); Enter doesn't wait for that.
    let search_timer = Rc::new(slint::Timer::default());
    let (a, timer) = (app.clone(), search_timer.clone());
    ui.on_search_edited(move |text| {
        let a = a.clone();
        timer.start(slint::TimerMode::SingleShot, SEARCH_DEBOUNCE, move || {
            let mut app = a.borrow_mut();
            if !app.window_gone() {
                app.search_edited(&text);
            }
        });
    });
    let (a, timer) = (app.clone(), search_timer.clone());
    ui.on_search_submit(move |text, row| {
        timer.stop();
        a.borrow_mut().search_submit(&text, row);
    });
    let (a, timer) = (app.clone(), search_timer.clone());
    ui.on_search_show(move |text| {
        timer.stop();
        a.borrow_mut().search_show(&text);
    });
    let (a, timer) = (app.clone(), search_timer.clone());
    ui.on_suggest_pick(move |row| {
        timer.stop();
        if let Some(row) = idx(row) {
            a.borrow_mut().search_open_suggestion(row);
        }
    });
    on_ref!(app, ui.on_search_forget, |a, text| a.forget_search(&text));
    let (a, timer) = (app.clone(), search_timer);
    ui.on_search_cancel(move || {
        timer.stop();
        a.borrow_mut().search_cancel();
    });
    on_ref!(app, ui.on_search_focused, |a| a.warm_search());
    app::filters::wire(ui, app);
    crate::music::nowplaying::wire(ui, app);
    crate::music::bar::wire(ui, app);
    crate::app::wire_play_page(ui, app);
    crate::app::song_tags::wire(ui, app);
    crate::app::tags::wire(ui, app);
    crate::music::page::wire(ui, app);
    on!(app, ui.on_sort_folder, |a, i| if let Some(i) = idx(i) {
        a.set_folder_sort(i);
    });
    on!(app, ui.on_toggle_folder_shuffle, |a| a.shuffle_folder());
    on!(app, ui.on_toggle_include_subfolders, |a| {
        let on = !a.on_flat_page();
        a.set_include_subfolders(on);
    });
    on!(app, ui.on_set_thumb_level, |a, l| a.set_thumb_level(l));
    on!(app, ui.on_home_nav, |a, p| a.show_nav(p));
    on!(app, ui.on_sidebar_move, |a, id, more, at| a
        .sidebar_move(id, more, at));
    // The duplicates page (D-069).
    {
        let state = ui.global::<crate::DupeState>();
        on!(app, state.on_show_page, |a| a
            .show_page(crate::home::Page::Duplicates));
        on!(app, state.on_set_sort, |a, i| a.dupe_set_sort(i));
        on!(
            app,
            state.on_choose,
            |a, g, c| if let (Some(g), Some(c)) = (idx(g), idx(c)) {
                a.dupe_choose(g, c);
            }
        );
        on!(app, state.on_ask_trash, |a, g| if let Some(g) = idx(g) {
            a.dupe_ask_trash(g);
        });
        on!(app, state.on_open_group, |a, g| if let Some(g) = idx(g) {
            a.dupe_open(g);
        });
        on!(app, state.on_stop_scan, |a| a.dupe_stop_scan());
        on!(app, state.on_set_filter, |a, f| a.dupe_set_filter(f));
        on!(app, state.on_set_similarity, |a, f| a
            .dupe_set_similarity(f));
        on!(
            app,
            state.on_open_copy,
            |a, g, c| if let (Some(g), Some(c)) = (idx(g), idx(c)) {
                a.dupe_open_copy(g, c);
            }
        );
        let a = app.clone();
        state.on_copy_menu(move |g, c, x, y| {
            a.borrow_mut()
                .open_menu(app::MenuKind::DupeCopy, g, c, x, y);
        });
        on!(app, state.on_confirm_yes, |a| a.dupe_confirm_yes());
        on!(app, state.on_confirm_no, |a| a.dupe_confirm_no());
        // From the list's change handlers, which may run while the app is busy: the latest
        // report is kept and tried again a moment later.
        let latest = Rc::new(RefCell::new(None));
        let a = app.clone();
        state.on_viewport(move |above, height, metrics| {
            *latest.borrow_mut() = Some((above, height, metrics));
            place_dupes(&a, &latest);
        });
    }
    on!(
        app,
        ui.on_open_in_new_tab,
        |a, kind, i| if let Some(i) = idx(i) {
            a.open_place_in_new_tab(kind, i);
        }
    );
    // Sidebar folders: a click on the name opens the folder's page; the chevron expands it.
    on!(app, ui.on_open_saved_folder, |a, i| a
        .open_tree_row(i as usize));
    on!(app, ui.on_toggle_tree, |a, i| a.toggle_tree(i as usize));
    // Sidebar devices (D-085): the row says which volume, the behaviour is `App`'s.
    on!(
        app,
        ui.on_open_device,
        |a, i| if let Some(v) = idx(i).and_then(|i| a.device_at(i)) {
            a.open_device(v.id.as_str());
        }
    );
    on!(
        app,
        ui.on_eject_device,
        |a, i| if let Some(v) = idx(i).and_then(|i| a.device_at(i)) {
            a.eject_device(v.id.as_str());
        }
    );
    on!(app, ui.on_reload_page, |a| a.reload_page());
    on!(app, ui.on_stop_reading, |a| a.stop_reading_page());
    on!(app, ui.on_open_crumb, |a, i| a.open_crumb(i as usize));
    on!(app, ui.on_open_subfolder, |a, i| a
        .open_subfolder(i as usize));
    let a = app.clone();
    ui.on_more_folder(move |s| {
        let dir = a
            .borrow()
            .home
            .locked()
            .folders
            .get(s as usize)
            .map(|f| f.path.clone());
        if let Some(dir) = dir {
            a.borrow_mut().show_page(home::Page::Folder(dir));
        }
    });
    on!(app, ui.on_clear_history, |a| a.clear_history());
    let a = app.clone();
    ui.on_add_suggested(move |i| {
        let dir = a
            .borrow()
            .home
            .locked()
            .suggested
            .get(i as usize)
            .map(|(p, _)| p.clone());
        if let Some(dir) = dir {
            a.borrow_mut().save_folder(&dir);
        }
    });
    on!(app, ui.on_hide_folder, |a, s| a
        .hide_home_folder(s as usize));
    on!(app, ui.on_play_mix, |a, i| a.play_mix(i as usize));
    on!(app, ui.on_open_mix, |a, i| a.open_mix(i as usize));
    on!(app, ui.on_save_mix_page, |a| a.save_mix_page());
    on!(app, ui.on_shuffle_list, |a| a.shuffle_list());
    on_ref!(app, ui.on_add_folder, |a| a.add_folder_dialog());
    let a = app.clone();
    ui.on_folder_picked(move || {
        let dir = a.borrow().folder_queue.locked().take();
        if let Some(dir) = dir {
            a.borrow_mut().save_folder(&dir);
        }
    });
    let a = app.clone();
    ui.on_save_page_folder(move || {
        let dir = match &a.borrow().page {
            home::Page::Folder(d) => Some(d.clone()),
            _ => None,
        };
        if let Some(dir) = dir {
            a.borrow_mut().save_folder(&dir);
        }
    });
}

pub(super) fn history_and_copy(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let a = app.clone();
    ui.on_remove_recent(move |i| {
        // Home and the Library page remove from their history row; History from its grid.
        let section = if matches!(a.borrow().page, home::Page::Home | home::Page::Library) {
            Section::Recent
        } else {
            Section::PageGrid
        };
        a.borrow_mut().remove_recent(section, i as usize);
    });
    // Settings: clipboard copies of the MCP connection snippets.
    let copy = |text: String, app: &App| {
        app.copy_text(text, app.ui().global::<Strings>().get_copied());
    };
    let a = app.clone();
    ui.on_copy_claude(move || {
        let app = a.borrow();
        copy(app.ui().get_mcp_command().to_string(), &app);
    });
    let a = app.clone();
    ui.on_copy_json(move || {
        let app = a.borrow();
        copy(app.ui().get_mcp_json().to_string(), &app);
    });
}

/// Right-click menus (every element): Rust picks the actions, then runs the chosen one.
pub(super) fn menus(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    on!(
        app,
        ui.on_menu_request,
        |a, kind, first, second, x, y| if let Ok(kind) = kind.parse::<app::MenuKind>() {
            a.open_menu(kind, first, second, x, y);
        }
    );
    on!(app, ui.on_menu_activate, |a, action, arg| a
        .menu_action(&action, arg));
    on!(app, ui.on_menu_text, |a, text| a.menu_text(&text));
    on!(app, ui.on_play_all, |a| a.play_all());
    let a = app.clone();
    ui.on_open_playlist(move |i| {
        let id = a.borrow().playlist_at(i as usize);
        if let Some(id) = id {
            a.borrow_mut().show_page(home::Page::Playlist(id));
        }
    });
    // Library page
    let a = app.clone();
    ui.on_play_playlist(move |i| {
        let id = a.borrow().playlist_at(i as usize);
        if let Some(id) = id {
            a.borrow_mut().play_playlist(id);
        }
    });
    on!(app, ui.on_create_playlist, |a, name| a
        .create_playlist(&name));
    on!(
        app,
        ui.on_move_playlist,
        |a, from, to| if let (Some(from), Some(to)) = (idx(from), idx(to)) {
            a.move_playlist(from, to);
        }
    );
    on!(
        app,
        ui.on_reorder_video,
        |a, from, to| if let (Some(from), Some(to)) = (idx(from), idx(to)) {
            a.move_page_video(from, to);
        }
    );
    let a = app.clone();
    ui.on_open_queued(move |i| {
        let mut app = a.borrow_mut();
        if !app.background_click() {
            app.stop_preview();
        }
        app.play_queued_or_background(i as usize);
    });
}

/// Files picked in this window's file dialog open as new tabs here; the window comes to the
/// front.
pub(super) fn open_queue(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let queue = app.borrow().open_queue.clone();
    let a = app.clone();
    ui.on_open_queue_ready(move || {
        let paths: Vec<PathBuf> = std::mem::take(&mut *queue.locked());
        let mut app = a.borrow_mut();
        app.open_many(&paths);
        windows::raise(&app.ui());
    });
}

/// What the duplicates page's list last said about itself: where it is scrolled and its metrics.
type DupeView = Rc<RefCell<Option<(f32, f32, crate::DupeMetrics)>>>;

/// Runs `run` on the app now or, if the app is busy (from a change handler of a list, which may
/// run in the middle of one of its own calls), a moment later.
fn when_free(app: &Rc<RefCell<App>>, run: Rc<dyn Fn(&App)>) {
    match app.try_borrow() {
        Ok(app) => run(&app),
        Err(_) => {
            let app = app.clone();
            slint::Timer::single_shot(Duration::from_millis(1), move || when_free(&app, run));
        }
    }
}

/// Gives the duplicates page's list what it last said about itself, now or, if the app is busy,
/// a moment later.
fn place_dupes(app: &Rc<RefCell<App>>, latest: &DupeView) {
    let latest = latest.clone();
    when_free(
        app,
        Rc::new(move |app| {
            if let Some((above, height, metrics)) = latest.borrow().clone() {
                app.dupe_viewport(above, height, metrics);
            }
        }),
    );
}

/// Gives the folder page's grid the cards for what it last said about itself, now or, if the app
/// is busy, a moment later.
fn place_grid(app: &Rc<RefCell<App>>, latest: &Rc<std::cell::Cell<(f32, f32, f32)>>) {
    let latest = latest.clone();
    when_free(
        app,
        Rc::new(move |app| {
            let (width, above, height) = latest.get();
            app.place_grid(width, above, height);
        }),
    );
}

/// Seeks the player in front to the time `field` holds (paused) and returns it as the text
/// the field shows; `fallback` stays when the field did not read.
fn show_time(
    app: &Rc<RefCell<App>>,
    field: Option<String>,
    fallback: slint::SharedString,
) -> slint::SharedString {
    let Some(text) = field else {
        return fallback;
    };
    let fps = app.borrow().video_state().fps;
    if let Some(time) = crate::marks::parse_field_time(&text, fps) {
        let app = app.borrow();
        app.video_apply(PlayerCommand::Pause);
        app.seek_to(SeekTarget::Absolute(time));
    }
    text.into()
}

/// A click on the video that only puts a menu away (YouTube): one is open, or the press of
/// this click (`press_gen`) put the gear menu or the play page's chapter list away already
/// (`dismissed_press`, see `VideoView.dismissed-press`). It neither pauses nor counts toward a
/// double click.
pub(crate) fn click_only_dismisses(menu_open: bool, dismissed_press: i32, press_gen: i32) -> bool {
    menu_open || dismissed_press == press_gen
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::{Key, WindowEvent};

    #[test]
    fn a_click_whose_press_put_a_menu_away_does_nothing_else() {
        assert!(click_only_dismisses(true, -1, 5), "a menu is open");
        assert!(
            click_only_dismisses(false, 5, 5),
            "its own press put one away"
        );
        assert!(!click_only_dismisses(false, 4, 5), "an earlier press did");
    }

    /// The command palette's key reaches the palette from the search box too: the field takes
    /// the typing, but Ctrl+K is not typing.
    #[test]
    fn the_palette_key_works_while_the_search_box_has_the_focus() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        ui.show().unwrap();
        let toggled = Rc::new(std::cell::Cell::new(0));
        let palette = ui.global::<crate::PaletteState>();
        palette.on_own_key(|text, ctrl, _, _, _| text == "k" && ctrl);
        let seen = toggled.clone();
        palette.on_toggle(move || seen.set(seen.get() + 1));
        ui.invoke_focus_search();
        let window = ui.window();
        window.dispatch_event(WindowEvent::KeyPressed {
            text: Key::Control.into(),
        });
        window.dispatch_event(WindowEvent::KeyPressed { text: "k".into() });
        window.dispatch_event(WindowEvent::KeyReleased { text: "k".into() });
        window.dispatch_event(WindowEvent::KeyReleased {
            text: Key::Control.into(),
        });
        assert_eq!(toggled.get(), 1);
    }
}
