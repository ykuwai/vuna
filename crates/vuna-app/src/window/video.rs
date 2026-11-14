//! The video under the controls: the refresh of the UI from the player and the render hook that
//! draws mpv's frames into the window.

use crate::app::App;
use crate::windows::WindowId;
use crate::{AppWindow, PreviewState, ambient, resize, surface};
use slint::ComponentHandle;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// At most ~30 refreshes a second: mpv reports the position every video frame, and the
/// controls don't need more (the video itself is drawn at full rate by its renderer).
pub(super) fn sync_tick(ui: &AppWindow, app: &Rc<RefCell<App>>) {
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
            let mut app = app.borrow_mut();
            if !app.window_gone() {
                app.sync();
            }
        });
    });
}

/// Video: the visible tab's mpv draws right before Slint paints the controls, into an
/// offscreen texture shown as an Image (the video then sits between the sidebars).
/// VUNA_DIRECT=1 turns that off and draws straight into the window (a diagnostic).
/// Frame pacing while the window is resized, and the X11 window manager's resize sync.
pub(super) fn wire(
    ui: &AppWindow,
    app: &Rc<RefCell<App>>,
    id: WindowId,
    pacer: &Rc<resize::Pacer>,
) -> Result<(), slint::PlatformError> {
    let fbo_mode = std::env::var_os("VUNA_DIRECT").is_none();
    ui.set_fbo_mode(fbo_mode);
    let pacer = pacer.clone();
    let app = app.clone();
    let weak = ui.as_weak();
    let redraw = crate::app::notify::VideoRedraw::new(weak.clone());
    let pacer = pacer.clone();
    let surface: Rc<RefCell<Option<surface::VideoSurface>>> = Rc::default();
    let ambient: Rc<RefCell<ambient::Ambient>> = Rc::default();
    // The overlay's own video, drawn into a texture of its own (see `app/overlay_video.rs`).
    let overlay_surface: Rc<RefCell<Option<surface::VideoSurface>>> = Rc::default();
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
                    let overlay_size = app.photo_viewport_size();
                    if let Some(ui) = weak.upgrade() {
                        redraw.begin_frame();
                        let size = ui.window().size();
                        let scale = ui.window().scale_factor();
                        let width = ((ui.get_video_shown_width() * scale).round() as u32)
                            .clamp(1, size.width.max(1));
                        let top = (ui.get_top_inset() * scale).round() as u32;
                        // The editor's band takes the bottom of the picture (offscreen path only;
                        // the direct path draws under it).
                        let bottom = if fbo_mode {
                            (ui.get_edit_inset() * scale).round() as u32
                        } else {
                            0
                        };
                        let height = size.height.saturating_sub(top + bottom).max(1);
                        if fbo_mode {
                            let mut slot = surface.borrow_mut();
                            let s = slot.get_or_insert_with(|| {
                                surface::VideoSurface::new(*get_proc_address)
                            });
                            // A photo tab draws nothing of the video: no texture is made or drawn.
                            if ui.get_has_media() && !ui.global::<crate::PhotoState>().get_active()
                            {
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
                                    &redraw,
                                    s.fbo_id(),
                                    width,
                                    height,
                                    false,
                                );
                                let aspect =
                                    app.tab().state.media.as_ref().and_then(|m| {
                                        Some(m.width? as f32 / m.height?.max(1) as f32)
                                    });
                                ambient
                                    .borrow_mut()
                                    .frame(s, &ui, &weak, aspect, (width, height));
                                s.restore_window_target(size.width, size.height);
                            }
                        } else {
                            // Below the title bar: the GL viewport starts at the bottom-left.
                            app.tab_mut()
                                .render(*get_proc_address, &redraw, width, height);
                        }
                        // A video playing in the photo overlay.
                        if fbo_mode && let Some(tab) = app.overlay_video_tab_mut() {
                            let (vw, vh) = overlay_size;
                            let (w, h) = (
                                ((vw * scale).round() as u32).max(1),
                                ((vh * scale).round() as u32).max(1),
                            );
                            let mut slot = overlay_surface.borrow_mut();
                            let s = slot.get_or_insert_with(|| {
                                surface::VideoSurface::new(*get_proc_address)
                            });
                            if s.ensure_room(w, h)
                                && let Some(image) = s.image()
                            {
                                let weak = weak.clone();
                                slint::Timer::single_shot(Duration::ZERO, move || {
                                    if let Some(ui) = weak.upgrade() {
                                        ui.global::<crate::VideoView>().set_frame(image);
                                    }
                                });
                            }
                            tab.render_into(*get_proc_address, &redraw, s.fbo_id(), w, h, false);
                            s.restore_window_target(size.width, size.height);
                        }
                        // Hover preview on a Home card.
                        if let Some(p) = app.preview.as_mut() {
                            let redraw = redraw.clone();
                            let fresh = p.render(
                                *get_proc_address,
                                move || redraw.request(),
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
                    app.overlay_video_drop_renderer();
                    if let Some(mut s) = overlay_surface.borrow_mut().take() {
                        s.release();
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
    Ok(())
}
