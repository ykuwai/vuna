// No console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ambient;
mod app;
mod appearance;
mod browse;
mod chapter_thumbs;
mod dialog;
mod dragout;
mod folder;
mod home;
mod instance;
mod keys;
mod mcp_host;
mod pointer;
mod prefs;
mod preview;
mod resize;
mod search;
mod surface;
mod tab;
mod thumbs;
mod view;
#[cfg(not(any(
    target_os = "windows",
    target_vendor = "apple",
    target_os = "android",
    target_arch = "wasm32"
)))]
mod x11_sync;
mod zoom;

use app::App;
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, SharedString};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};
use vuna_core::{PlayerCommand, SeekTarget, TabId};

slint::include_modules!();

/// The window counts as being resized until this long after its last size change.
const RESIZE_SETTLE: Duration = Duration::from_millis(150);

/// A second click within this time makes a double click (full screen) instead of play/pause.
const DOUBLE_CLICK: Duration = Duration::from_millis(280);

pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mkv", "webm", "mov", "avi", "wmv", "flv", "ts", "m2ts", "mts", "mpg", "mpeg",
    "vob", "ogv", "3gp", "divx", "rmvb",
];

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
    let weak = std::sync::Mutex::new(weak);
    std::sync::Arc::new(move |icon| {
        let weak = weak.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                ui.window()
                    .with_winit_window(|w: &winit::window::Window| w.set_cursor(icon));
            }
        });
    })
}

/// `vuna mcp`: a standard stdio MCP server for AI assistants (Claude Code etc.). It relays to
/// the running vuna window, starting vuna if needed. Nothing may be printed to stdout here: it
/// carries the protocol.
fn run_mcp_bridge() -> Result<(), slint::PlatformError> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("VUNA_LOG")
                .unwrap_or_else(|_| "warn".into()),
        )
        .init();
    let exe = std::env::current_exe().map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    let launch: vuna_mcp::LaunchApp = Box::new(move || {
        let mut cmd = std::process::Command::new(&exe);
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        cmd.spawn().map(|_| ())
    });
    vuna_mcp::run_stdio_bridge(vuna_mcp::BridgeConfig {
        port: vuna_mcp::DEFAULT_PORT,
        token: mcp_host::load_or_create_token(),
        launch_app: Some(launch),
    })
    .map_err(|e| slint::PlatformError::Other(e.to_string()))
}

fn main() -> Result<(), slint::PlatformError> {
    // Before anything else (logging to stdout, single-instance forwarding): `vuna mcp`.
    if std::env::args_os().nth(1).is_some_and(|a| a == "mcp") {
        return run_mcp_bridge();
    }
    app::limit_malloc_arenas();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("VUNA_LOG")
                .unwrap_or_else(|_| "warn".into()),
        )
        .init();

    // `vuna a.mp4 b.mkv`: the first file opens, the rest open in tabs. If vuna is already
    // running, it gets the files (as new tabs) and this process exits.
    let initial_paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let token = mcp_host::load_or_create_token();
    if instance::forward_to_running(&initial_paths, &token) {
        return Ok(());
    }

    // Pin the winit backend: the video underlay and window-event hooks rely on it.
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .require_opengl()
        .with_winit_window_attributes_hook(|attributes| {
            // Linux docks match windows to vuna.desktop by WM_CLASS / app id.
            #[cfg(target_os = "linux")]
            let attributes = {
                use winit::platform::wayland::WindowAttributesExtWayland;
                use winit::platform::x11::WindowAttributesExtX11;
                let attributes = WindowAttributesExtX11::with_name(attributes, "vuna", "vuna");
                WindowAttributesExtWayland::with_name(attributes, "vuna", "vuna")
            };
            attributes
        })
        .select()?;

    let ui = AppWindow::new()?;

    // Player → UI: state changes of any tab are coalesced into one refresh (`sync-tick`).
    let dirty = Arc::new(AtomicBool::new(false));
    let app = Rc::new(RefCell::new(
        App::new(&ui, dirty).map_err(slint::PlatformError::Other)?,
    ));
    // Light or dark, before the window first shows.
    appearance::init(&ui, app.borrow().prefs.borrow().theme);
    zoom::init(&ui, app.borrow().prefs.borrow().zoom);
    // At most ~30 refreshes a second: mpv reports the position every video frame, and the
    // controls don't need more (the video itself is drawn at full rate by its renderer).
    {
        const MIN_GAP: Duration = Duration::from_millis(33);
        let app = app.clone();
        let last = Rc::new(std::cell::Cell::new(Instant::now() - MIN_GAP));
        let waiting = Rc::new(std::cell::Cell::new(false));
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

    // Video: the visible tab's mpv draws right before Slint paints the controls, either straight
    // into the window (default) or into an offscreen texture shown as an Image (VUNA_FBO=1).
    // Offscreen texture by default (the video then sits between the sidebars); VUNA_DIRECT=1
    // falls back to drawing straight into the window.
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
                        if resize::tracing() {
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
                                    move || {
                                        let redraw = redraw.clone();
                                        let _ = slint::invoke_from_event_loop(move || {
                                            if let Some(ui) = redraw.upgrade() {
                                                ui.window().request_redraw();
                                            }
                                        });
                                    },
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
        let zoom_modifier = std::cell::Cell::new(false);
        ui.window().on_winit_window_event(move |window, event| {
            use winit::event::WindowEvent as E;
            if let EventResult::PreventDefault = pacer.on_window_event(window, event) {
                return EventResult::PreventDefault;
            }
            // A card carried out of the window is dragged on into other apps (D-046).
            if dragout::running() {
                dragout::window_event(event);
            } else if pointer_left_window(window, event) {
                let carried = app.try_borrow().ok().and_then(|a| a.carried_files());
                if let Some(carried) = carried {
                    let outcome = window
                        .with_winit_window(|w: &winit::window::Window| {
                            dragout::start(w, &carried.paths, carried.thumbnail.as_deref(), &cursor)
                        })
                        .unwrap_or(dragout::Outcome::Unsupported);
                    if outcome != dragout::Outcome::Unsupported {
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
                && zoom::os_scale_changed(*scale_factor)
            {
                return EventResult::PreventDefault;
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
                if resize::tracing() {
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
            let ui = app.ui();
            let icons = ui.global::<Icons>();
            let was_paused = app.state().paused || app.state().eof;
            app.flash(
                if was_paused {
                    icons.get_play()
                } else {
                    icons.get_pause()
                },
                "",
            );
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
        let a = app.clone();
        let card = ui.global::<TabCard>();
        card.on_opened(move |id| a.borrow_mut().tab_card_open(id as TabId));
        let a = app.clone();
        ui.global::<TabCard>()
            .on_closed(move || a.borrow_mut().tab_card_release());
        let a = app.clone();
        ui.on_go_home(move || a.borrow_mut().activate_home_tab());
        let a = app.clone();
        ui.on_panel_rename(move |mode, id, name| {
            let mut app = a.borrow_mut();
            if mode == 0 {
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
            match mode {
                1 => {
                    if let Ok(bookmark) = id.parse::<i64>() {
                        app.remove_bookmark(bookmark);
                    }
                }
                2 => {
                    let path = PathBuf::from(id.as_str());
                    app.queue.retain(|q| *q != path);
                    app.sync();
                }
                _ => {}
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
            if tab == 0 {
                let (files, _) = app.siblings();
                if let Some(path) = files.get(index) {
                    if app.background_click() {
                        app.open_in_background(path, None);
                    } else {
                        app.open_keeping_context(path);
                    }
                }
            } else if tab == 2 {
                app.play_queued_or_background(index);
            } else if let Some(m) = app.tab().markers().get(index) {
                app.apply(PlayerCommand::Seek(SeekTarget::Absolute(m.time)));
            }
        });
        let a = app.clone();
        ui.on_settings_pick(move |page, index| {
            let app = a.borrow();
            let ui = app.ui();
            let index = index as usize;
            let st = app.state();
            match page {
                1 => {
                    if let Some(&s) = vuna_core::command::SPEED_STEPS.get(index) {
                        app.apply(PlayerCommand::SetSpeed(s));
                    }
                }
                2 => {
                    if let Some(t) = st.tracks_of(vuna_core::TrackKind::Audio).nth(index) {
                        app.apply(PlayerCommand::SetAudio(vuna_core::TrackSelection::Id(t.id)));
                    }
                }
                3 => {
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
                _ => {}
            }
            ui.set_settings_page(0);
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
            use winit::window::ResizeDirection as D;
            let direction = match direction {
                0 => D::East,
                1 => D::North,
                2 => D::NorthEast,
                3 => D::NorthWest,
                4 => D::South,
                5 => D::SouthEast,
                6 => D::SouthWest,
                _ => D::West,
            };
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
        let weak = ui.as_weak();
        ui.on_window_close(move || {
            if let Some(ui) = weak.upgrade() {
                let _ = ui.hide();
            }
        });
    }

    // MCP server: lets Claude Code and other assistants control playback.
    let mcp_enabled;
    let _mcp = {
        let host = mcp_host::AppHost::new(
            ui.as_weak(),
            app.borrow().library.clone(),
            !prefs::Prefs::load().mcp_disabled,
        );
        mcp_enabled = host.enabled.clone();
        app.borrow_mut().mcp_status = Some(host.status.clone());
        let queue = host.queue();
        let a = app.clone();
        ui.on_mcp_tick(move || mcp_host::drain(&mut a.borrow_mut(), &queue));
        let config = vuna_mcp::ServerConfig {
            port: vuna_mcp::DEFAULT_PORT,
            token: token.clone(),
        };
        // Standard stdio form: the assistant runs `vuna mcp`, which relays to this window. Shown
        // even if the server can't start now (the setup stays the same once the port is free).
        if let Ok(exe) = std::env::current_exe() {
            ui.set_mcp_command(vuna_mcp::claude_add_command(&exe).into());
            ui.set_mcp_json(vuna_mcp::mcp_json(&exe).into());
        }
        match vuna_mcp::spawn(Arc::new(host), config) {
            Ok(handle) => {
                tracing::info!("MCP server on 127.0.0.1:{}", handle.port());
                Some(handle)
            }
            Err(e) => {
                tracing::warn!("MCP server not started: {e}");
                let strings = ui.global::<Strings>();
                ui.set_mcp_status(match &e {
                    vuna_mcp::Error::PortInUse(port) => {
                        strings.invoke_mcp_port_taken(i32::from(*port))
                    }
                    vuna_mcp::Error::Other(reason) => strings.invoke_mcp_failed(reason.into()),
                });
                None
            }
        }
    };

    // Accent color (settings), applied now and remembered.
    {
        // The one copy of the settings, shared with App (folder page order).
        let prefs = app.borrow().prefs.clone();
        let apply = {
            let weak = ui.as_weak();
            move |accent: vuna_core::Accent| {
                let Some(ui) = weak.upgrade() else { return };
                let theme = ui.global::<Theme>();
                theme.set_accent(prefs::color(accent.on_dark()));
                theme.set_accent_on_light(prefs::color(accent.on_light()));
                let choices: Vec<AccentChoice> = vuna_core::Accent::ALL
                    .iter()
                    .map(|&a| AccentChoice {
                        name: prefs::accent_name(a).into(),
                        color: prefs::color(a.on_dark()),
                        ink: prefs::color(a.on_light()),
                        selected: a == accent,
                    })
                    .collect();
                ui.set_accent_choices(slint::ModelRc::new(slint::VecModel::from(choices)));
            }
        };
        apply(prefs.borrow().accent);
        ui.set_show_intro(!prefs.borrow().intro_dismissed);
        ui.set_round_caption(cfg!(target_os = "linux"));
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
        let weak = ui.as_weak();
        ui.on_dismiss_intro(move || {
            p.borrow_mut().intro_dismissed = true;
            p.borrow().save();
            if let Some(ui) = weak.upgrade() {
                ui.set_show_intro(false);
            }
        });
        let p = prefs.clone();
        let weak = ui.as_weak();
        ui.on_restore_intro(move || {
            p.borrow_mut().intro_dismissed = false;
            p.borrow().save();
            if let Some(ui) = weak.upgrade() {
                ui.set_show_intro(true);
            }
        });
        // Hover previews show subtitles if they were left on last time.
        let preview = ui.global::<PreviewState>();
        preview.set_captions(prefs.borrow().preview_captions);
        let p = prefs.clone();
        let a = app.clone();
        let weak = ui.as_weak();
        preview.on_toggle_captions(move || {
            let on = !p.borrow().preview_captions;
            p.borrow_mut().preview_captions = on;
            p.borrow().save();
            if let Some(ui) = weak.upgrade() {
                ui.global::<PreviewState>().set_captions(on);
            }
            a.borrow_mut().set_preview_captions(on);
        });
        let a = app.clone();
        ui.on_zoom_step(move |d| a.borrow().zoom_step(d));
        let a = app.clone();
        ui.on_zoom_reset(move || a.borrow().zoom_reset());
        ui.set_mcp_enabled(!prefs.borrow().mcp_disabled);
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
            if let (Ok(from), Ok(to)) = (usize::try_from(from), usize::try_from(to)) {
                a.borrow_mut().reorder_panel(list, from, to);
            }
        });
        let a = app.clone();
        ui.on_panel_sort_pick(move |index| a.borrow_mut().set_panel_sort(index));
        let p = prefs.clone();
        let weak = ui.as_weak();
        ui.on_toggle_ambient(move || {
            let on = p.borrow().ambient_off;
            p.borrow_mut().ambient_off = !on;
            p.borrow().save();
            if let Some(ui) = weak.upgrade() {
                ui.set_ambient_mode(on);
                ui.window().request_redraw();
            }
        });
        if let Some(w) = prefs.borrow().sidebar_width {
            ui.set_sidebar_width(w.clamp(200.0, 400.0));
        }
        let p = prefs.clone();
        ui.on_sidebar_resized(move |w| {
            p.borrow_mut().sidebar_width = Some(w);
            p.borrow().save();
        });
        if let Some(w) = prefs.borrow().panel_width {
            ui.set_panel_size(w.clamp(280.0, 640.0));
        }
        let p = prefs.clone();
        ui.on_panel_resized(move |w| {
            p.borrow_mut().panel_width = Some(w);
            p.borrow().save();
        });
        let p = prefs.clone();
        let weak = ui.as_weak();
        ui.on_toggle_mcp(move || {
            let on = p.borrow().mcp_disabled;
            p.borrow_mut().mcp_disabled = !on;
            p.borrow().save();
            mcp_enabled.store(on, std::sync::atomic::Ordering::Release);
            if let Some(ui) = weak.upgrade() {
                ui.set_mcp_enabled(on);
            }
        });
        let p = prefs.clone();
        ui.on_pick_theme(move |i| {
            if let Some(mode) = appearance::mode_from_index(i) {
                p.borrow_mut().theme = mode;
                p.borrow().save();
                appearance::set_mode(mode);
            }
        });
        ui.on_pick_accent(move |i| {
            if let Some(&accent) = vuna_core::Accent::ALL.get(i as usize) {
                prefs.borrow_mut().accent = accent;
                prefs.borrow().save();
                apply(accent);
            }
        });
    }

    // Home pages: recent cards, folder sections, History and folder pages.
    {
        let a = app.clone();
        ui.on_open_recent(move |i| a.borrow_mut().open_card(-1, i as usize));
        let a = app.clone();
        ui.on_open_folder_video(move |s, i| a.borrow_mut().open_card(s, i as usize));
        let a = app.clone();
        let edit = ui.global::<CardEdit>();
        edit.on_commit(move |section, index, name| {
            let mut app = a.borrow_mut();
            let ui = app.ui();
            if let Some(path) = app.home_video(section, index as usize)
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
                a.borrow_mut()
                    .drop_card_on_playlist(section, index as usize, row as usize);
            });
        let preview = ui.global::<PreviewState>();
        let a = app.clone();
        preview
            .on_start(move |s, i, w, h| a.borrow_mut().start_preview(s, i as usize, w, h, false));
        let a = app.clone();
        preview.on_start_highlights(move |s, i, w, h| {
            a.borrow_mut().start_preview(s, i as usize, w, h, true)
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
        ui.on_open_page_video(move |i| a.borrow_mut().open_card(-2, i as usize));
        // Search: suggestions (or, on the results page, the results) follow the typing once it
        // pauses for a moment (the search runs on a worker thread); Enter doesn't wait for that.
        const SEARCH_DEBOUNCE: Duration = Duration::from_millis(80);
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
        ui.on_home_nav(move |p| {
            let page = match p {
                1 => home::Page::History,
                3 => home::Page::Favorites,
                5 => home::Page::Library,
                _ => home::Page::Home,
            };
            a.borrow_mut().show_page(page);
        });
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
            let section = if matches!(a.borrow().ui().get_home_page(), 0 | 5) {
                -1
            } else {
                -2
            };
            a.borrow_mut().remove_recent(section, i as usize);
        });
        // Settings: clipboard copies of the MCP connection snippets.
        let copy = |text: String, app: &App| {
            let ui = app.ui();
            match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
                Ok(()) => app.note(ui.global::<Strings>().get_copied()),
                Err(e) => tracing::warn!("clipboard: {e}"),
            }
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
            a.borrow_mut().open_menu(&kind, first, second, x, y);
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

    // Files from later launches open as new tabs; the window comes to the front.
    {
        let pending = app.borrow().open_queue.clone();
        let a = app.clone();
        let queue = pending.clone();
        ui.on_instance_tick(move || {
            let paths: Vec<PathBuf> = std::mem::take(&mut *queue.lock().unwrap());
            let mut app = a.borrow_mut();
            app.open_many(&paths);
            let ui = app.ui();
            ui.window().set_minimized(false);
            ui.window()
                .with_winit_window(|w: &winit::window::Window| w.focus_window());
        });
        let weak = ui.as_weak();
        instance::listen(token.clone(), move |paths| {
            pending.lock().unwrap().extend(paths);
            let weak = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_instance_tick();
                }
            });
        });
    }

    // Files from the command line (or "Open with"): the first plays, the rest are queued.
    app.borrow_mut().open_many(&initial_paths);

    // Once the window exists: its title bar (Windows) and native menus (macOS) follow the
    // theme, and the OS's own setting is read from it.
    let theme_timer = slint::Timer::default();
    theme_timer.start(slint::TimerMode::SingleShot, Duration::ZERO, || {
        appearance::window_ready();
        zoom::window_ready();
    });

    ui.run()?;
    app.borrow_mut().shutdown();
    drop(_mcp);
    drop(controls_timer);
    Ok(())
}
