//! One window of the app (D-062): its `AppWindow`, its `App`, and everything wired between
//! them: the video under the controls, the raw window events, the callbacks of the UI. Every
//! window, the first one too, is built here.

use crate::app::{self, App};
use crate::codes::{PanelList, ResizeEdge, Section, SettingsPage};
use crate::windows::{Entry, Shared, WindowId};
use crate::*;
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, SharedString};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_core::{PlayerCommand, SeekTarget, TabId};

/// The window counts as being resized until this long after its last size change.
const RESIZE_SETTLE: Duration = Duration::from_millis(150);

/// A second click within this time makes a double click (full screen) instead of play/pause.
const DOUBLE_CLICK: Duration = Duration::from_millis(280);

/// Typing in the search box waits this long for more keys before searching.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(80);

/// After we hand a move/resize to the window manager, it owns the pointer and our window never
/// sees the button release. Slint would keep the title bar's touch area "pressed" and route every
/// later click to it (the window then felt stuck in drag mode). Tell Slint the button went up,
/// outside the window so it doesn't count as a click.
fn release_pointer_after_wm_grab(weak: &slint::Weak<AppWindow>) {
    let weak = weak.clone();
    slint::Timer::single_shot(Duration::ZERO, move || {
        if let Some(ui) = weak.upgrade() {
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerReleased {
                    position: slint::LogicalPosition::new(-100.0, -100.0),
                    button: slint::platform::PointerEventButton::Left,
                });
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerExited);
        }
    });
}

/// The pointer went outside the window's client area (or winit says it left).
fn pointer_left_window(window: &slint::Window, event: &winit::event::WindowEvent) -> bool {
    use winit::event::WindowEvent as E;
    match event {
        E::CursorLeft { .. } => true,
        E::CursorMoved { position, .. } => {
            let size = window.size();
            position.x < 0.0
                || position.y < 0.0
                || position.x >= f64::from(size.width)
                || position.y >= f64::from(size.height)
        }
        _ => false,
    }
}

/// What a drag out of the window (dragout.rs) does to the pointer while it runs: the drop
/// target's answer, as a cursor. May be called from any thread.
fn drag_out_cursor(weak: slint::Weak<AppWindow>) -> dragout::CursorSink {
    let weak = Mutex::new(weak);
    Arc::new(move |icon| {
        let weak = weak.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                ui.window()
                    .with_winit_window(|w: &winit::window::Window| w.set_cursor(icon));
            }
        });
    })
}

/// The direction a title bar resize handle (`window-resize`) grabs. Anything but the numbers
/// 0 to 6 is the west edge.
fn resize_direction(handle: i32) -> winit::window::ResizeDirection {
    use winit::window::ResizeDirection as D;
    match ResizeEdge::from_i32(handle).unwrap_or(ResizeEdge::West) {
        ResizeEdge::East => D::East,
        ResizeEdge::North => D::North,
        ResizeEdge::NorthEast => D::NorthEast,
        ResizeEdge::NorthWest => D::NorthWest,
        ResizeEdge::South => D::South,
        ResizeEdge::SouthEast => D::SouthEast,
        ResizeEdge::SouthWest => D::SouthWest,
        ResizeEdge::West => D::West,
    }
}

/// Builds window `id`, not shown yet: its UI, its `App` and all their wiring.
pub fn build(shared: &Rc<Shared>, id: WindowId) -> Result<Entry, slint::PlatformError> {
    let ui = AppWindow::new()?;

    // Player → UI: state changes of any tab are coalesced into one refresh (`sync-tick`).
    let dirty = Arc::new(AtomicBool::new(false));
    let app = Rc::new(RefCell::new(
        App::new(&ui, shared, id, dirty).map_err(slint::PlatformError::Other)?,
    ));
    // Light or dark and the zoom of the other windows, before the window first shows.
    appearance::add_window(&ui);
    zoom::add_window(id, &ui);
    // At most ~30 refreshes a second: mpv reports the position every video frame, and the
    // controls don't need more (the video itself is drawn at full rate by its renderer).
    {
        const MIN_GAP: Duration = Duration::from_millis(33);
        let app = app.clone();
        let last = Rc::new(Cell::new(Instant::now() - MIN_GAP));
        let waiting = Rc::new(Cell::new(false));
        let timer = Rc::new(slint::Timer::default());
        ui.on_sync_tick(move || {
            if waiting.get() {
                return;
            }
            let since = last.get().elapsed();
            if since >= MIN_GAP {
                last.set(Instant::now());
                app.borrow_mut().sync();
                return;
            }
            waiting.set(true);
            let (app, last, waiting) = (app.clone(), last.clone(), waiting.clone());
            timer.start(slint::TimerMode::SingleShot, MIN_GAP - since, move || {
                waiting.set(false);
                last.set(Instant::now());
                app.borrow_mut().sync();
            });
        });
    }

    // Video: the visible tab's mpv draws right before Slint paints the controls, into an
    // offscreen texture shown as an Image (the video then sits between the sidebars).
    // VUNA_DIRECT=1 turns that off and draws straight into the window (a diagnostic).
    let fbo_mode = std::env::var_os("VUNA_DIRECT").is_none();
    ui.set_fbo_mode(fbo_mode);
    // Frame pacing while the window is resized, and the X11 window manager's resize sync.
    let pacer = resize::Pacer::new(ui.as_weak());
    {
        let app = app.clone();
        let weak = ui.as_weak();
        let pacer = pacer.clone();
        let surface: Rc<RefCell<Option<surface::VideoSurface>>> = Rc::default();
        let ambient: Rc<RefCell<ambient::Ambient>> = Rc::default();
        ui.window()
            .set_rendering_notifier(move |state, api| {
                match state {
                    slint::RenderingState::BeforeRendering => {
                        if let Some(ui) = weak.upgrade() {
                            let size = ui.window().size();
                            pacer.frame_begin((size.width, size.height));
                        }
                    }
                    slint::RenderingState::AfterRendering => {
                        pacer.frame_end();
                        if resize::trace_enabled() {
                            resize::ui_done();
                            // Runs once the frame has been swapped and control is back on
                            // the event loop.
                            let weak = weak.clone();
                            slint::Timer::single_shot(Duration::ZERO, move || {
                                if let Some(ui) = weak.upgrade() {
                                    let size = ui.window().size();
                                    resize::presented((size.width, size.height));
                                }
                            });
                        }
                    }
                    _ => {}
                }
                let Ok(mut app) = app.try_borrow_mut() else {
                    return;
                };
                match (state, api) {
                    (
                        slint::RenderingState::BeforeRendering,
                        slint::GraphicsAPI::NativeOpenGL { get_proc_address },
                    ) => {
                        resize::frame_begin();
                        if let Some(ui) = weak.upgrade() {
                            let size = ui.window().size();
                            let scale = ui.window().scale_factor();
                            let width = ((ui.get_video_shown_width() * scale).round() as u32)
                                .clamp(1, size.width.max(1));
                            let top = (ui.get_top_inset() * scale).round() as u32;
                            let height = size.height.saturating_sub(top).max(1);
                            if fbo_mode {
                                let mut slot = surface.borrow_mut();
                                let s = slot.get_or_insert_with(|| {
                                    surface::VideoSurface::new(*get_proc_address)
                                });
                                if ui.get_has_media() {
                                    // The texture may be larger than the video: mpv draws into
                                    // its top-left corner, which the Image clips out.
                                    if s.ensure_room(width, height)
                                        && let Some(image) = s.image()
                                    {
                                        // Not during rendering: next turn of the event loop.
                                        let weak = weak.clone();
                                        slint::Timer::single_shot(Duration::ZERO, move || {
                                            if let Some(ui) = weak.upgrade() {
                                                ui.set_video_frame(image);
                                            }
                                        });
                                    }
                                    app.tab_mut().render_into(
                                        *get_proc_address,
                                        &weak,
                                        s.fbo_id(),
                                        width,
                                        height,
                                        false,
                                    );
                                    let aspect = app.tab().state.media.as_ref().and_then(|m| {
                                        Some(m.width? as f32 / m.height?.max(1) as f32)
                                    });
                                    ambient.borrow_mut().frame(
                                        s,
                                        &ui,
                                        &weak,
                                        aspect,
                                        (width, height),
                                    );
                                    s.restore_window_target(size.width, size.height);
                                }
                            } else {
                                // Below the title bar: the GL viewport starts at the bottom-left.
                                app.tab_mut()
                                    .render(*get_proc_address, &weak, width, height);
                            }
                            // Hover preview on a Home card.
                            if let Some(p) = app.preview.as_mut() {
                                let redraw = weak.clone();
                                let fresh = p.render(
                                    *get_proc_address,
                                    move || crate::app::notify::redraw(&redraw),
                                    (size.width, size.height),
                                );
                                if let Some(images) = fresh {
                                    let weak = weak.clone();
                                    slint::Timer::single_shot(Duration::ZERO, move || {
                                        if let Some(ui) = weak.upgrade() {
                                            let state = ui.global::<PreviewState>();
                                            if let Some(image) = images.frame {
                                                state.set_frame(image);
                                            }
                                            if let Some(image) = images.snapshot {
                                                state.set_snapshot(image);
                                            }
                                        }
                                    });
                                }
                            }
                            // Closed tabs free their render contexts while GL is current, once
                            // the tab strip has animated them away.
                            app.retire_closed_tabs(false);
                            app.free_retired();
                        }
                        resize::video_done();
                    }
                    (slint::RenderingState::RenderingTeardown, _) => {
                        tracing::info!("window {id}: GL teardown");
                        for tab in app.tabs_mut() {
                            tab.drop_renderer();
                        }
                        if let Some(p) = app.preview.as_mut() {
                            p.release_gl();
                        }
                        app.retire_closed_tabs(true);
                        app.retired.clear();
                        if let Some(mut s) = surface.borrow_mut().take() {
                            s.release();
                        }
                    }
                    _ => {}
                }
            })
            .map_err(|e| slint::PlatformError::Other(format!("{e:?}")))?;
    }

    // Raw window events: pointer enter/leave/move for the controls, and file drops.
    {
        let app = app.clone();
        let weak = ui.as_weak();
        let resize_done = slint::Timer::default();
        let cursor = drag_out_cursor(ui.as_weak());
        let trace_flush = slint::Timer::default();
        let zoom_modifier = Cell::new(false);
        ui.window().on_winit_window_event(move |window, event| {
            use winit::event::WindowEvent as E;
            if let EventResult::PreventDefault = pacer.on_window_event(window, event) {
                return EventResult::PreventDefault;
            }
            // A card carried out of the window is dragged on into other apps (D-046). Only the
            // window it started from feeds the drag.
            if dragout::running() {
                if windows::drag_source() == Some(id) {
                    dragout::window_event(event);
                }
            } else if pointer_left_window(window, event) {
                let carried = app.try_borrow().ok().and_then(|a| a.carried_files());
                if let Some(carried) = carried {
                    let outcome = window
                        .with_winit_window(|w: &winit::window::Window| {
                            dragout::start(w, &carried.paths, carried.thumbnail.as_deref(), &cursor)
                        })
                        .unwrap_or(dragout::Outcome::Unsupported);
                    if outcome != dragout::Outcome::Unsupported {
                        windows::set_drag_source(Some(id));
                        if let Ok(app) = app.try_borrow() {
                            app.end_carry();
                        }
                        release_pointer_after_wm_grab(&weak);
                    }
                }
            }
            if let E::ThemeChanged(theme) = event {
                appearance::winit_theme_changed(*theme);
            }
            // The OS's scale factor changed: Slint's is that times the zoom (zoom.rs).
            if let E::ScaleFactorChanged { scale_factor, .. } = event
                && zoom::os_scale_changed(id, *scale_factor)
            {
                return EventResult::PreventDefault;
            }
            // The window used last gets later launches' files and MCP commands without a tab
            // (D-062). Coming from another window of the app, its Home catches up with what
            // was changed there meanwhile (favorites, playlists, history).
            if let E::Focused(true) = event
                && windows::activated(id)
                && let Ok(app) = app.try_borrow()
            {
                app.refresh_history();
            }
            // Ctrl (⌘) + wheel zooms, like a browser. Slint would scroll the page instead.
            match event {
                E::ModifiersChanged(m) => {
                    zoom_modifier.set(m.state().control_key() || m.state().super_key())
                }
                E::MouseWheel { delta, .. } if zoom_modifier.get() => {
                    let y = match delta {
                        winit::event::MouseScrollDelta::LineDelta(_, y) => *y as f64,
                        winit::event::MouseScrollDelta::PixelDelta(p) => p.y,
                    };
                    if y != 0.0
                        && let Ok(app) = app.try_borrow()
                    {
                        app.zoom_step(if y > 0.0 { 1 } else { -1 });
                    }
                    return EventResult::PreventDefault;
                }
                _ => {}
            }
            // While the window is being resized, layout that follows its size jumps straight to
            // the new place instead of easing there (it would trail behind the pointer).
            if let E::Resized(_) = event
                && let Some(ui) = weak.upgrade()
            {
                if resize::trace_enabled() {
                    trace_flush.start(
                        slint::TimerMode::SingleShot,
                        resize::FLUSH_AFTER,
                        resize::flush,
                    );
                }
                ui.global::<WindowResize>().set_active(true);
                let weak = weak.clone();
                resize_done.start(slint::TimerMode::SingleShot, RESIZE_SETTLE, move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.global::<WindowResize>().set_active(false);
                    }
                });
            }
            let Ok(mut app) = app.try_borrow_mut() else {
                return EventResult::Propagate;
            };
            match event {
                E::CursorMoved { position, .. } => {
                    app.pointer_inside = true;
                    let scale = app.ui().window().scale_factor();
                    app.pointer.set(Some(slint::LogicalPosition::new(
                        position.x as f32 / scale,
                        position.y as f32 / scale,
                    )));
                    app.poke();
                }
                E::CursorEntered { .. } => {
                    app.pointer_inside = true;
                    app.poke();
                }
                E::CursorLeft { .. } => {
                    app.pointer_inside = false;
                    app.pointer.set(None);
                }
                // The mouse's back and forward buttons walk the browse tab's history (D-056).
                E::MouseInput {
                    state: winit::event::ElementState::Pressed,
                    button: button @ (winit::event::MouseButton::Back
                    | winit::event::MouseButton::Forward),
                    ..
                } => {
                    if app.history_step(*button == winit::event::MouseButton::Forward) {
                        return EventResult::PreventDefault;
                    }
                }
                E::HoveredFile(path) => app.drop_event(app::DropEvent::Hovered(path.clone())),
                E::HoveredFileCancelled => app.drop_event(app::DropEvent::Cancelled),
                E::DroppedFile(path) => app.drop_event(app::DropEvent::Dropped(path.clone())),
                _ => {}
            }
            EventResult::Propagate
        });
    }

    // Controls auto-hide.
    let controls_timer = slint::Timer::default();
    {
        let app = app.clone();
        controls_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(100),
            move || {
                if let Ok(mut app) = app.try_borrow_mut() {
                    app.update_controls();
                    app.save_position(false);
                }
            },
        );
    }

    // UI callbacks.
    {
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
                    } else if let Some(t) =
                        st.tracks_of(vuna_core::TrackKind::Subtitle).nth(index - 1)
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

    // Our own title bar: move, resize, minimize, maximize, close.
    {
        let weak = ui.as_weak();
        ui.on_window_drag(move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().with_winit_window(|w: &winit::window::Window| {
                    let _ = w.drag_window();
                });
                release_pointer_after_wm_grab(&weak);
            }
        });
        let weak = ui.as_weak();
        ui.on_window_resize(move |direction| {
            let direction = resize_direction(direction);
            if let Some(ui) = weak.upgrade() {
                release_pointer_after_wm_grab(&weak);
                ui.window().with_winit_window(|w: &winit::window::Window| {
                    let _ = w.drag_resize_window(direction);
                });
            }
        });
        let weak = ui.as_weak();
        ui.on_window_minimize(move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().set_minimized(true);
            }
        });
        let weak = ui.as_weak();
        ui.on_window_toggle_maximize(move || {
            if let Some(ui) = weak.upgrade() {
                let maximized = !ui.window().is_maximized();
                ui.window().set_maximized(maximized);
                ui.set_is_maximized(maximized);
            }
        });
        // This window only (D-062): the last one quits the app.
        ui.on_window_close(move || windows::request_close(id));
        // The system's close (Alt+F4, the taskbar's menu) goes the same way.
        ui.window().on_close_requested(move || {
            windows::request_close(id);
            slint::CloseRequestResponse::KeepWindowShown
        });
    }

    // AI assistant (MCP): the server is the app's; each window shows how to connect and whether
    // the server runs. Standard stdio form: the assistant runs `vuna mcp`, which relays to the
    // app. Shown even if the server can't start now (the setup stays the same once the port is
    // free).
    if let Ok(exe) = std::env::current_exe() {
        ui.set_mcp_command(vuna_mcp::claude_add_command(&exe).into());
        ui.set_mcp_json(vuna_mcp::mcp_json(&exe).into());
    }
    if let Some(problem) = shared.mcp_problem.borrow().as_ref() {
        let strings = ui.global::<Strings>();
        ui.set_mcp_status(match problem {
            windows::McpProblem::PortInUse(port) => strings.invoke_mcp_port_taken(i32::from(*port)),
            windows::McpProblem::Other(reason) => strings.invoke_mcp_failed(reason.into()),
        });
    }

    // Settings. They are the app's: a change shows in every window (D-062).
    {
        let prefs = shared.prefs.clone();
        apply_accent(&ui, prefs.borrow().accent);
        ui.set_show_intro(!prefs.borrow().intro_dismissed);
        ui.set_narrow_caption(cfg!(target_os = "linux"));
        ui.set_cmd_key(
            if cfg!(target_os = "macos") {
                "⌘"
            } else {
                "Ctrl"
            }
            .into(),
        );
        // The palette's shortcut hints use the same names.
        {
            let palette = ui.global::<PaletteState>();
            let mac = cfg!(target_os = "macos");
            palette.set_cmd(if mac { "⌘" } else { "Ctrl" }.into());
            palette.set_alt(if mac { "⌥" } else { "Alt" }.into());
            let tips = ui.global::<TipState>();
            tips.set_cmd(if mac { "⌘" } else { "Ctrl" }.into());
            tips.set_alt(if mac { "⌥" } else { "Alt" }.into());
        }
        ui.set_chapter_key(
            if cfg!(target_os = "macos") {
                "⌥"
            } else {
                "Ctrl"
            }
            .into(),
        );
        ui.set_alt_key(
            if cfg!(target_os = "macos") {
                "⌥"
            } else {
                "Alt"
            }
            .into(),
        );
        let p = prefs.clone();
        ui.on_dismiss_intro(move || {
            prefs::update(&p, |p| p.intro_dismissed = true);
            windows::each_ui(|ui| ui.set_show_intro(false));
        });
        let p = prefs.clone();
        ui.on_restore_intro(move || {
            prefs::update(&p, |p| p.intro_dismissed = false);
            windows::each_ui(|ui| ui.set_show_intro(true));
        });
        // Hover previews show subtitles if they were left on last time.
        let preview = ui.global::<PreviewState>();
        preview.set_captions(prefs.borrow().preview_captions);
        let p = prefs.clone();
        let a = app.clone();
        preview.on_toggle_captions(move || {
            let on = !p.borrow().preview_captions;
            prefs::update(&p, |p| p.preview_captions = on);
            windows::each_ui(|ui| ui.global::<PreviewState>().set_captions(on));
            a.borrow_mut().set_preview_captions(on);
            windows::each_other_app(|app| app.set_preview_captions(on));
        });
        let a = app.clone();
        ui.on_zoom_step(move |d| a.borrow().zoom_step(d));
        let a = app.clone();
        ui.on_zoom_reset(move || a.borrow().zoom_reset());
        ui.set_mcp_enabled(shared.mcp_enabled.load(Ordering::Acquire));
        ui.set_ambient_mode(!prefs.borrow().ambient_off);
        ui.set_autoplay(!prefs.borrow().autoplay_off);
        let a = app.clone();
        ui.on_toggle_autoplay(move || {
            let mut app = a.borrow_mut();
            let on = !app.autoplay_on();
            app.set_autoplay(on);
        });
        let a = app.clone();
        ui.on_panel_reorder(move |list, from, to| {
            if let (Some(list), Ok(from), Ok(to)) = (
                PanelList::from_i32(list),
                usize::try_from(from),
                usize::try_from(to),
            ) {
                a.borrow_mut().reorder_panel(list, from, to);
            }
        });
        let a = app.clone();
        ui.on_panel_sort_pick(move |index| a.borrow_mut().set_panel_sort(index));
        let p = prefs.clone();
        ui.on_toggle_ambient(move || {
            let on = p.borrow().ambient_off;
            prefs::update(&p, |p| p.ambient_off = !on);
            windows::each_ui(|ui| {
                ui.set_ambient_mode(on);
                ui.window().request_redraw();
            });
        });
        // The sidebar and the side panel keep the width they were given in each window; a new
        // window starts with the width given last.
        if let Some(w) = prefs.borrow().sidebar_width {
            ui.set_sidebar_width(w.clamp(200.0, 400.0));
        }
        let p = prefs.clone();
        ui.on_sidebar_resized(move |w| {
            prefs::update(&p, |p| p.sidebar_width = Some(w));
        });
        if let Some(w) = prefs.borrow().panel_width {
            ui.set_panel_size(w.clamp(280.0, 640.0));
        }
        let p = prefs.clone();
        ui.on_panel_resized(move |w| {
            prefs::update(&p, |p| p.panel_width = Some(w));
        });
        let p = prefs.clone();
        let mcp_enabled = shared.mcp_enabled.clone();
        ui.on_toggle_mcp(move || {
            let on = p.borrow().mcp_disabled;
            prefs::update(&p, |p| p.mcp_disabled = !on);
            mcp_enabled.store(on, Ordering::Release);
            windows::each_ui(|ui| ui.set_mcp_enabled(on));
        });
        let p = prefs.clone();
        ui.on_pick_theme(move |i| {
            if let Some(mode) = appearance::mode_from_index(i) {
                appearance::choose_mode(&p, mode);
            }
        });
        ui.on_pick_accent(move |i| {
            if let Some(&accent) = vuna_core::Accent::ALL.get(i as usize) {
                prefs::update(&prefs, |p| p.accent = accent);
                windows::each_ui(|ui| apply_accent(ui, accent));
            }
        });
    }

    // Home pages: recent cards, folder sections, History and folder pages.
    {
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
            if let Some(path) = Section::from_i32(section)
                .and_then(|section| app.home_video(section, index as usize))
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
                .lock()
                .unwrap()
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
                .lock()
                .unwrap()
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
            let dir = a.borrow().folder_queue.lock().unwrap().take();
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
    {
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
    // Right-click menus (every element): Rust picks the actions, then runs the chosen one.
    {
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
    app.borrow().refresh_history();

    // Files picked in this window's file dialog open as new tabs here; the window comes to the
    // front.
    {
        let queue = app.borrow().open_queue.clone();
        let a = app.clone();
        ui.on_open_queue_ready(move || {
            let paths: Vec<PathBuf> = std::mem::take(&mut *queue.lock().unwrap());
            let mut app = a.borrow_mut();
            app.open_many(&paths);
            windows::raise(&app.ui());
        });
    }

    Ok(Entry {
        id,
        ui,
        app,
        timers: vec![controls_timer],
    })
}

/// The window has just been shown: its title bar (Windows) and native menus (macOS) follow the
/// theme, the OS's own setting and scale factor are read from it, and the zoom applies.
pub fn ready(entry: &Entry) {
    let (id, weak) = (entry.id, entry.ui.as_weak());
    slint::Timer::single_shot(Duration::ZERO, move || {
        if let Some(ui) = weak.upgrade() {
            appearance::window_ready(&ui);
            zoom::window_ready(id);
        }
    });
}

/// The accent color (Settings) in a window: its colors and the settings' row.
fn apply_accent(ui: &AppWindow, accent: vuna_core::Accent) {
    let theme = ui.global::<Theme>();
    theme.set_accent(appearance::color(accent.on_dark()));
    theme.set_accent_on_light(appearance::color(accent.on_light()));
    let choices: Vec<AccentChoice> = vuna_core::Accent::ALL
        .iter()
        .map(|&a| AccentChoice {
            name: appearance::accent_name(a).into(),
            color: appearance::color(a.on_dark()),
            ink: appearance::color(a.on_light()),
            selected: a == accent,
        })
        .collect();
    ui.set_accent_choices(slint::ModelRc::new(slint::VecModel::from(choices)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::window::ResizeDirection as D;

    #[test]
    fn resize_handles_keep_their_numbers() {
        let expected = [
            D::East,
            D::North,
            D::NorthEast,
            D::NorthWest,
            D::South,
            D::SouthEast,
            D::SouthWest,
            D::West,
        ];
        for (n, want) in expected.into_iter().enumerate() {
            assert_eq!(resize_direction(n as i32), want);
        }
        // Not a handle: the west edge, as before.
        assert_eq!(resize_direction(8), D::West);
        assert_eq!(resize_direction(-1), D::West);
    }
}
