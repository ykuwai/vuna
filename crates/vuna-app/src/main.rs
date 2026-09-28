// No console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod keys;
mod view;

use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, SharedString};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use vuna_core::{Clock, PlayerCommand, PlayerState, SeekTarget};
use vuna_player::{Player, Thumbnail, Thumbnailer, VideoRenderer};

slint::include_modules!();

/// A second click within this time makes a double click (full screen) instead of play/pause.
const DOUBLE_CLICK: Duration = Duration::from_millis(280);

/// Controls stay up this long after the last pointer or key activity while playing.
const CONTROLS_TIMEOUT: Duration = Duration::from_secs(3);

const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mkv", "webm", "mov", "avi", "wmv", "flv", "ts", "m2ts", "mts", "mpg", "mpeg",
    "vob", "ogv", "3gp", "divx", "rmvb",
];
const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "vtt", "sub", "sup"];

/// UI-thread state that isn't in `PlayerState`.
pub struct App {
    pub ui: slint::Weak<AppWindow>,
    pub player: Arc<Player>,
    pub state: PlayerState,
    pub last_activity: Instant,
    pub last_key: Instant,
    pub pointer_inside: bool,
    thumbnailer: Option<(PathBuf, Thumbnailer)>,
    /// Latest requested thumbnail time (f64 bits); older frames that arrive late are dropped.
    wanted_thumb: Arc<AtomicU64>,
    last_scrub: Instant,
    subtitles_lifted: bool,
    last_click: Option<Instant>,
    /// Clicks are ignored until then, right after a double click: the window switching to
    /// full screen can deliver one more release event.
    ignore_clicks_until: Instant,
}

impl App {
    pub fn ui(&self) -> AppWindow {
        self.ui.upgrade().expect("window alive")
    }

    pub fn duration(&self) -> f64 {
        self.state.duration()
    }

    pub fn apply(&self, cmd: PlayerCommand) {
        self.player.apply(cmd);
    }

    pub fn open(&mut self, path: &Path) {
        if is_subtitle(path) {
            self.player.add_subtitle(path);
            return;
        }
        self.thumbnailer = None;
        self.apply(PlayerCommand::Open {
            path: path.to_path_buf(),
            start: None,
        });
        self.ui().set_has_media(true);
        self.poke();
    }

    /// Something happened that should show the controls.
    pub fn poke(&mut self) {
        self.last_activity = Instant::now();
    }

    pub fn toggle_fullscreen(&mut self) {
        let ui = self.ui();
        let fs = !ui.window().is_fullscreen();
        ui.window().set_fullscreen(fs);
        ui.set_fullscreen(fs);
        self.poke();
    }

    pub fn flash(&self, icon: Image, text: impl Into<SharedString>) {
        let ui = self.ui();
        ui.set_bezel_icon(icon);
        ui.set_bezel_text(text.into());
        ui.set_bezel_seq(ui.get_bezel_seq().wrapping_add(1));
    }

    fn update_controls(&mut self) {
        let ui = self.ui();
        let fullscreen = ui.window().is_fullscreen();
        if ui.get_fullscreen() != fullscreen {
            ui.set_fullscreen(fullscreen);
        }
        let recent = self.last_activity.elapsed() < CONTROLS_TIMEOUT;
        let from_key = self.last_key.elapsed() < CONTROLS_TIMEOUT;
        let visible = ui.get_has_media()
            && (self.state.paused
                || ui.get_pointer_over_controls()
                || ui.get_scrubbing()
                || (recent && (self.pointer_inside || fullscreen))
                || from_key);
        // Only hide the cursor in full screen (like YouTube). In a window the cursor always stays.
        let cursor_hidden = fullscreen && !visible && !self.state.paused;
        if ui.get_controls_visible() != visible {
            ui.set_controls_visible(visible);
        }
        // Lift subtitles above the controls while they are up.
        let lift = visible && ui.get_has_media();
        if lift != self.subtitles_lifted {
            self.subtitles_lifted = lift;
            let height = ui
                .window()
                .size()
                .to_logical(ui.window().scale_factor())
                .height;
            let covered = if lift {
                72.0 / height.max(1.0) as f64
            } else {
                0.0
            };
            self.player.set_bottom_inset(covered);
        }
        if ui.get_cursor_hidden() != cursor_hidden {
            ui.set_cursor_hidden(cursor_hidden);
            // Slint only applies a new cursor on the next pointer event; tell the window directly.
            ui.window().with_winit_window(|w: &winit::window::Window| {
                w.set_cursor_visible(!cursor_hidden);
            });
        }
    }

    fn seek_hover(&mut self, fraction: f32) {
        let duration = self.duration();
        if duration <= 0.0 {
            return;
        }
        self.ensure_thumbnailer();
        if let Some((_, t)) = &self.thumbnailer {
            let time = fraction as f64 * duration;
            self.wanted_thumb.store(time.to_bits(), Ordering::Release);
            t.request(time);
        }
    }

    fn scrub(&mut self, fraction: f32) {
        self.seek_hover(fraction);
        // mpv coalesces seeks, but there is no point in sending more than ~30 per second.
        if self.last_scrub.elapsed() >= Duration::from_millis(30) {
            self.last_scrub = Instant::now();
            self.player.scrub(fraction as f64 * self.duration());
        }
    }

    fn ensure_thumbnailer(&mut self) {
        let Some(path) = self.state.media.as_ref().map(|m| m.path.clone()) else {
            return;
        };
        if path.as_os_str().is_empty() || self.thumbnailer.as_ref().is_some_and(|(p, _)| *p == path)
        {
            return;
        }
        let weak = self.ui.clone();
        let wanted = self.wanted_thumb.clone();
        let on_ready = move |thumb: Thumbnail| {
            if thumb.requested.to_bits() != wanted.load(Ordering::Acquire) {
                return;
            }
            let weak = weak.clone();
            let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                &thumb.rgba,
                thumb.width,
                thumb.height,
            );
            let aspect = thumb.width as f32 / thumb.height.max(1) as f32;
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_thumbnail(Image::from_rgba8(buffer));
                    ui.set_thumbnail_aspect(aspect);
                    ui.set_thumbnail_ready(true);
                }
            });
        };
        match Thumbnailer::new(&path, 320, on_ready) {
            Ok(t) => self.thumbnailer = Some((path, t)),
            Err(e) => tracing::warn!("thumbnails unavailable: {e}"),
        }
    }

    /// "0:34 · Middle part"
    fn describe(&self, fraction: f32) -> SharedString {
        let t = fraction as f64 * self.duration();
        let clock = Clock(t).to_string();
        match view::chapter_at(&self.state, t) {
            Some(title) => format!("{clock} · {title}").into(),
            None => clock.into(),
        }
    }
}

pub fn is_subtitle(path: &Path) -> bool {
    has_extension(path, SUBTITLE_EXTENSIONS)
}

fn has_extension(path: &Path, list: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| list.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

fn pick_file(ui: &AppWindow) -> Option<PathBuf> {
    let strings = ui.global::<Strings>();
    rfd::FileDialog::new()
        .add_filter(strings.get_video_files().as_str(), VIDEO_EXTENSIONS)
        .add_filter(strings.get_all_files().as_str(), &["*"])
        .pick_file()
}

fn main() -> Result<(), slint::PlatformError> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("VUNA_LOG")
                .unwrap_or_else(|_| "warn".into()),
        )
        .init();

    // Pin the winit backend: the video underlay and window-event hooks rely on it.
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .require_opengl()
        .select()?;

    let ui = AppWindow::new()?;
    let initial_path: Option<PathBuf> = std::env::args_os().nth(1).map(PathBuf::from);

    // Player → UI: coalesce state changes into one refresh per event-loop turn.
    let dirty = Arc::new(AtomicBool::new(false));
    let player = {
        let weak = ui.as_weak();
        let dirty = dirty.clone();
        Arc::new(
            Player::new(move || {
                if !dirty.swap(true, Ordering::AcqRel) {
                    let weak = weak.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.invoke_sync_tick();
                        }
                    });
                }
            })
            .map_err(|e| slint::PlatformError::Other(e.to_string()))?,
        )
    };

    let app = Rc::new(RefCell::new(App {
        ui: ui.as_weak(),
        player: player.clone(),
        state: PlayerState::default(),
        last_activity: Instant::now(),
        last_key: Instant::now() - CONTROLS_TIMEOUT,
        pointer_inside: false,
        thumbnailer: None,
        wanted_thumb: Arc::new(AtomicU64::new(0)),
        last_scrub: Instant::now(),
        subtitles_lifted: false,
        last_click: None,
        ignore_clicks_until: Instant::now(),
    }));

    // State sync (triggered from the player thread via `sync-tick`).
    {
        let app = app.clone();
        let dirty = dirty.clone();
        ui.on_sync_tick(move || {
            dirty.store(false, Ordering::Release);
            let mut app = app.borrow_mut();
            app.state = app.player.state();
            view::sync(&app);
        });
    }

    // Video underlay.
    {
        let renderer: Rc<RefCell<Option<VideoRenderer>>> = Rc::default();
        let weak = ui.as_weak();
        let player = player.clone();
        ui.window()
            .set_rendering_notifier(move |state, api| match state {
                slint::RenderingState::RenderingSetup => {
                    let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = api else {
                        tracing::error!("vuna needs an OpenGL renderer");
                        return;
                    };
                    let redraw = weak.clone();
                    match VideoRenderer::new(&player, *get_proc_address, move || {
                        let redraw = redraw.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ui) = redraw.upgrade() {
                                ui.window().request_redraw();
                            }
                        });
                    }) {
                        Ok(r) => *renderer.borrow_mut() = Some(r),
                        Err(e) => tracing::error!("video renderer: {e}"),
                    }
                }
                slint::RenderingState::BeforeRendering => {
                    if let (Some(r), Some(ui)) = (renderer.borrow().as_ref(), weak.upgrade()) {
                        let size = ui.window().size();
                        r.render(0, size.width, size.height);
                    }
                }
                slint::RenderingState::RenderingTeardown => {
                    renderer.borrow_mut().take();
                }
                _ => {}
            })
            .map_err(|e| slint::PlatformError::Other(format!("{e:?}")))?;
    }

    // Raw window events: pointer enter/leave/move for the controls, and file drops.
    {
        let app = app.clone();
        ui.window().on_winit_window_event(move |_, event| {
            use winit::event::WindowEvent as E;
            let Ok(mut app) = app.try_borrow_mut() else {
                return EventResult::Propagate;
            };
            match event {
                E::CursorMoved { .. } => {
                    app.pointer_inside = true;
                    app.poke();
                }
                E::CursorEntered { .. } => {
                    app.pointer_inside = true;
                    app.poke();
                }
                E::CursorLeft { .. } => app.pointer_inside = false,
                E::HoveredFile(_) => app.ui().set_drop_hover(true),
                E::HoveredFileCancelled => app.ui().set_drop_hover(false),
                E::DroppedFile(path) => {
                    app.ui().set_drop_hover(false);
                    let path = path.clone();
                    app.open(&path);
                }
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
            let was_paused = app.state.paused || app.state.eof;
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
        ui.on_open_file(move || {
            let ui = a.borrow().ui();
            if let Some(path) = pick_file(&ui) {
                a.borrow_mut().open(&path);
            }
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

    if let Some(path) = initial_path {
        app.borrow_mut().open(&path);
    }

    // Dark title bar on Windows (and wherever the platform honors it).
    let theme_timer = slint::Timer::default();
    {
        let weak = ui.as_weak();
        theme_timer.start(slint::TimerMode::SingleShot, Duration::ZERO, move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().with_winit_window(|w: &winit::window::Window| {
                    w.set_theme(Some(winit::window::Theme::Dark));
                });
            }
        });
    }

    ui.run()?;
    drop(controls_timer);
    Ok(())
}
