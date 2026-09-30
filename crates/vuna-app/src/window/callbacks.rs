//! The callbacks of the UI: playback, tabs, side panel, Home pages, search and the right-click
//! menus. Each one forwards to a method of `App`.

use crate::app::{self, App};
use crate::codes::{PanelList, Section, SettingsPage};
use crate::sync::MutexExt;
use crate::{
    AppWindow, CardEdit, PaletteState, PreviewState, Strings, TabCard, VideoDrag, home, keys,
    windows,
};
use slint::{ComponentHandle, SharedString};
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
    let a = app.clone();
    ui.on_key(move |text, ctrl, shift, alt, meta| {
        keys::handle(&mut a.borrow_mut(), &text, ctrl, shift, alt, meta)
    });
    // Command palette (Ctrl+K).
    let palette = ui.global::<PaletteState>();
    let a = app.clone();
    palette.on_edited(move |text| a.borrow_mut().palette_filter(&text));
    let a = app.clone();
    palette.on_step(move |d| a.borrow_mut().palette_step(d));
    let a = app.clone();
    palette.on_run(move |row| a.borrow_mut().palette_run(row));
    let a = app.clone();
    ui.on_palette_closed(move || a.borrow_mut().palette_close());
    let a = app.clone();
    ui.on_toggle_pause(move || a.borrow().apply(PlayerCommand::TogglePause));
    let a = app.clone();
    ui.on_toggle_fullscreen(move || a.borrow_mut().toggle_fullscreen());
    // Clicking the video: wait briefly to see whether it becomes a double click, so a
    // double click only toggles full screen and never pauses the video.
    let a = app.clone();
    let click_timer = Rc::new(slint::Timer::default());
    ui.on_video_clicked(move || {
        let mut app = a.borrow_mut();
        // A click outside an open menu only closes it (YouTube).
        let ui = app.ui();
        if ui.get_settings_open() || ui.get_menu_open() {
            ui.set_settings_open(false);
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
            app.toggle_fullscreen();
            return;
        }
        app.last_click = Some(now);
        // Like YouTube: show the play/pause icon right away, but only actually toggle once
        // it is clear this was not the first half of a double click.
        app.flash_pause_toggle();
        let a = a.clone();
        click_timer.start(slint::TimerMode::SingleShot, DOUBLE_CLICK, move || {
            let mut app = a.borrow_mut();
            app.last_click = None;
            app.apply(PlayerCommand::TogglePause);
            app.poke();
        });
    });
    let a = app.clone();
    ui.on_toggle_mute(move || a.borrow().apply(PlayerCommand::ToggleMute));
    let a = app.clone();
    ui.on_toggle_subtitles(move || a.borrow().apply(PlayerCommand::ToggleSubtitle));
    let a = app.clone();
    ui.on_set_volume(move |v| {
        let app = a.borrow();
        app.apply(PlayerCommand::SetMute(false));
        app.apply(PlayerCommand::SetVolume(v as f64));
    });
    let a = app.clone();
    ui.on_open_file(move || a.borrow().open_dialog());
    let a = app.clone();
    // The strip names tabs by id: a closed tab keeps its row while it shrinks away, so
    // strip positions don't map to tab indices. A tab already gone is ignored.
    ui.on_tab_activate(move |id| a.borrow_mut().activate_by_id(id as TabId));
    let a = app.clone();
    ui.on_tab_close(move |id| a.borrow_mut().close_by_id(id as TabId));
    let a = app.clone();
    ui.on_tab_mute(move |id| a.borrow_mut().toggle_tab_mute(id as TabId));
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
        a.borrow_mut().move_tab_to_new_window(id as TabId, Some(at));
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
        } else if let Ok(bookmark) = id.parse::<i64>() {
            app.rename_bookmark(bookmark, &name);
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
            Some(PanelList::Queue) => {
                let path = PathBuf::from(id.as_str());
                app.queue.retain(|q| *q != path);
                app.sync();
            }
            Some(PanelList::Folder) | None => {}
        }
    });
    let a = app.clone();
    ui.on_panel_star(move |id| {
        if let Ok(id) = id.parse::<i64>() {
            a.borrow_mut().toggle_bookmark_favorite(id);
        }
    });
    let a = app.clone();
    ui.on_detect_scenes(move || a.borrow_mut().detect_scenes());
    let a = app.clone();
    ui.on_new_tab(move || a.borrow_mut().new_browse_tab());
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
            Some(PanelList::Chapters) | None => {
                if let Some(m) = app.tab().markers().get(index) {
                    app.apply(PlayerCommand::Seek(SeekTarget::Absolute(m.time)));
                }
            }
        }
    });
    let a = app.clone();
    ui.on_settings_pick(move |page, index| {
        let app = a.borrow();
        let ui = app.ui();
        let index = index as usize;
        let st = app.state();
        match SettingsPage::from_i32(page) {
            Some(SettingsPage::Speed) => {
                if let Some(&s) = vuna_core::command::SPEED_STEPS.get(index) {
                    app.apply(PlayerCommand::SetSpeed(s));
                }
            }
            Some(SettingsPage::Audio) => {
                if let Some(t) = st.tracks_of(vuna_core::TrackKind::Audio).nth(index) {
                    app.apply(PlayerCommand::SetAudio(vuna_core::TrackSelection::Id(t.id)));
                }
            }
            Some(SettingsPage::Subtitles) => {
                if index == 0 {
                    app.apply(PlayerCommand::SetSubtitleVisible(false));
                } else if let Some(t) = st.tracks_of(vuna_core::TrackKind::Subtitle).nth(index - 1)
                {
                    app.apply(PlayerCommand::SetSubtitle(vuna_core::TrackSelection::Id(
                        t.id,
                    )));
                    app.apply(PlayerCommand::SetSubtitleVisible(true));
                }
            }
            Some(SettingsPage::Main) | None => {}
        }
        ui.set_settings_page(SettingsPage::Main.to_i32());
    });
    let a = app.clone();
    ui.on_seek_hover(move |p| a.borrow_mut().seek_hover(p));
    let a = app.clone();
    ui.on_scrub(move |p| a.borrow_mut().scrub(p));
    let a = app.clone();
    ui.on_commit_seek(move |p| {
        let app = a.borrow();
        let t = p as f64 * app.duration();
        app.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
    });
    let a = app.clone();
    ui.on_describe_position(move |p| match a.try_borrow() {
        Ok(app) => app.describe(p),
        Err(_) => SharedString::new(),
    });
}

/// Home pages: recent cards, folder sections, History and folder pages.
pub(super) fn home_pages(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let a = app.clone();
    ui.on_open_recent(move |i| a.borrow_mut().open_card(Section::Recent, i as usize));
    let a = app.clone();
    ui.on_open_folder_video(move |s, i| {
        if let Some(section) = Section::from_i32(s) {
            a.borrow_mut().open_card(section, i as usize);
        }
    });
    let a = app.clone();
    let edit = ui.global::<CardEdit>();
    edit.on_commit(move |section, index, name| {
        let mut app = a.borrow_mut();
        let ui = app.ui();
        if let Some(path) =
            Section::from_i32(section).and_then(|section| app.home_video(section, index as usize))
            && app.rename_file_or_explain(&path, &name)
        {
            app.refresh_history();
        }
        ui.invoke_focus_keys();
    });
    let weak = ui.as_weak();
    edit.on_cancel(move || {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_focus_keys();
        }
    });
    let a = app.clone();
    ui.on_drop_settled(move || a.borrow_mut().settle_sidebar_drop());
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
    let a = app.clone();
    preview.on_end(move || a.borrow_mut().stop_preview());
    let a = app.clone();
    preview.on_hover(move |f| a.borrow_mut().hover_preview_bar(f));
    let a = app.clone();
    preview.on_seek(move |f| a.borrow().seek_preview(f));
    let a = app.clone();
    preview.on_toggle_mute(move || a.borrow_mut().toggle_preview_mute());
    let a = app.clone();
    ui.on_open_page_video(move |i| a.borrow_mut().open_card(Section::PageGrid, i as usize));
    // Search: suggestions (or, on the results page, the results) follow the typing once it
    // pauses for a moment (the search runs on a worker thread); Enter doesn't wait for that.
    let search_timer = Rc::new(slint::Timer::default());
    let (a, timer) = (app.clone(), search_timer.clone());
    ui.on_search_edited(move |text| {
        let a = a.clone();
        timer.start(slint::TimerMode::SingleShot, SEARCH_DEBOUNCE, move || {
            a.borrow_mut().search_edited(&text);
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
        if let Ok(row) = usize::try_from(row) {
            a.borrow_mut().search_open_suggestion(row);
        }
    });
    let (a, timer) = (app.clone(), search_timer);
    ui.on_search_cancel(move || {
        timer.stop();
        a.borrow_mut().search_cancel();
    });
    let a = app.clone();
    ui.on_search_focused(move || a.borrow().warm_search());
    app::filters::wire(&ui, &app);
    let a = app.clone();
    ui.on_sort_folder(move |i| {
        if let Ok(i) = usize::try_from(i) {
            a.borrow_mut().set_folder_sort(i);
        }
    });
    let a = app.clone();
    ui.on_home_nav(move |p| a.borrow_mut().show_page(home::Page::from_nav(p)));
    // The duplicates page (D-069).
    {
        let state = ui.global::<crate::DupeState>();
        let a = app.clone();
        state.on_set_sort(move |i| a.borrow_mut().dupe_set_sort(i));
        let a = app.clone();
        state.on_choose(move |g, c| {
            if let (Ok(g), Ok(c)) = (usize::try_from(g), usize::try_from(c)) {
                a.borrow_mut().dupe_choose(g, c);
            }
        });
        let a = app.clone();
        state.on_ask_trash(move |g| {
            if let Ok(g) = usize::try_from(g) {
                a.borrow_mut().dupe_ask_trash(g);
            }
        });
        let a = app.clone();
        state.on_open_group(move |g| {
            if let Ok(g) = usize::try_from(g) {
                a.borrow_mut().dupe_open(g);
            }
        });
        let a = app.clone();
        state.on_copy_menu(move |g, c, x, y| {
            a.borrow_mut()
                .open_menu(app::MenuKind::DupeCopy, g, c, x, y);
        });
        let a = app.clone();
        state.on_confirm_yes(move || a.borrow_mut().dupe_confirm_yes());
        let a = app.clone();
        state.on_confirm_no(move || a.borrow_mut().dupe_confirm_no());
    }
    let a = app.clone();
    ui.on_open_in_new_tab(move |kind, i| {
        if let Ok(i) = usize::try_from(i) {
            a.borrow_mut().open_place_in_new_tab(kind, i);
        }
    });
    // Sidebar folders: a click on the name opens the folder's page; the chevron expands it.
    let a = app.clone();
    ui.on_open_saved_folder(move |i| a.borrow_mut().open_tree_row(i as usize));
    let a = app.clone();
    ui.on_toggle_tree(move |i| a.borrow_mut().toggle_tree(i as usize));
    let a = app.clone();
    ui.on_open_crumb(move |i| a.borrow_mut().open_crumb(i as usize));
    let a = app.clone();
    ui.on_open_subfolder(move |i| a.borrow_mut().open_subfolder(i as usize));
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
    let a = app.clone();
    ui.on_clear_history(move || a.borrow_mut().clear_history());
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
    let a = app.clone();
    ui.on_hide_folder(move |s| a.borrow_mut().hide_home_folder(s as usize));
    let a = app.clone();
    ui.on_add_folder(move || a.borrow().add_folder_dialog());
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
    let a = app.clone();
    ui.on_menu_request(move |kind, first, second, x, y| {
        if let Ok(kind) = kind.parse::<app::MenuKind>() {
            a.borrow_mut().open_menu(kind, first, second, x, y);
        }
    });
    let a = app.clone();
    ui.on_menu_activate(move |action, arg| a.borrow_mut().menu_action(&action, arg));
    let a = app.clone();
    ui.on_menu_text(move |text| a.borrow_mut().menu_text(&text));
    let a = app.clone();
    ui.on_play_all(move || a.borrow_mut().play_all());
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
    let a = app.clone();
    ui.on_create_playlist(move |name| a.borrow_mut().create_playlist(&name));
    let a = app.clone();
    ui.on_move_playlist(move |from, to| {
        if let (Ok(from), Ok(to)) = (usize::try_from(from), usize::try_from(to)) {
            a.borrow_mut().move_playlist(from, to);
        }
    });
    let a = app.clone();
    ui.on_reorder_video(move |from, to| {
        if let (Ok(from), Ok(to)) = (usize::try_from(from), usize::try_from(to)) {
            a.borrow_mut().move_page_video(from, to);
        }
    });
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
