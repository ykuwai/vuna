//! Picture in picture: the window that plays a video turns into a small one that stays above the
//! others, and back. The window is the same one (no second window, no second GL context), so the
//! video goes on playing without a break and every page, tab and position is where it was left
//! when it turns back. Where the small window goes and how big it is is decided in `crate::pip`;
//! this file reads the screens and the window, applies the answer and keeps what is needed to go
//! back.
//!
//! Staying above the other windows is Slint's `always-on-top` of the window (X11, Windows and
//! macOS). Wayland has no way to ask for it, so there the window is only a small one.

use super::*;
use crate::awake::Awake;
use crate::pip::{Before, Placement, Rect, Screen};
use crate::{AppWindow, PipState};
use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{PhysicalPosition, PhysicalSize};

/// How long a window that was full screen or maximized is given to become a normal one before
/// it turns small. The window manager answers a little after it is asked.
const SETTLE: Duration = Duration::from_millis(300);
/// After this the settling is given up on and the window turns small as it is.
const SETTLE_GIVE_UP: Duration = Duration::from_millis(2000);
/// How long nothing playing may be in front before the window turns back by itself (the video
/// of the viewer over a page is between two items, or a photo came next, or the tab closed).
const LOST_FOR: Duration = Duration::from_millis(1500);
/// How often the size and place asked for are asked again, since the window manager may have
/// answered before the window's smallest size had followed it down.
const REAPPLY: u8 = 4;
/// What the controls wait before they go in the small window: shorter, it is small.
pub(super) const PIP_CONTROLS_TIMEOUT: Duration = Duration::from_millis(1500);
/// How tall the bar is in the small window, in logical pixels (the bar's own `compact` height).
pub(super) const PIP_CONTROLS_HEIGHT: f32 = 64.0;

/// The window as it was before it turned small.
#[derive(Clone, Copy, Debug)]
struct Restore {
    size: PhysicalSize,
    position: PhysicalPosition,
    maximized: bool,
}

/// The window is the small one.
pub(super) struct Pip {
    restore: Restore,
    /// The size and place the window was asked for, until it has them.
    target: Option<Placement>,
    asked: u8,
    /// Keeps the screen on while the video plays.
    awake: Option<Awake>,
    /// Since when there has been no video in front.
    lost: Option<Instant>,
    /// The video's shape (width over height): the window follows it, so there are no black bars.
    aspect: f64,
    /// The size the window had when it was last looked at, and how many times it was put right
    /// since it changed (a window manager that will not do it is not asked every frame).
    seen: Option<PhysicalSize>,
    fits: u8,
}

/// What waits for the window manager.
pub(super) enum Pending {
    /// The window leaves full screen or the maximized state, then turns small.
    Enter { since: Instant, maximized: bool },
    /// The window turned back, and now goes full screen (F in the small window).
    Fullscreen { since: Instant },
}

impl App {
    pub fn pip_active(&self) -> bool {
        self.pip.is_some()
    }

    /// The key, the button, the menu and the palette: turns small, or back.
    pub fn toggle_pip(&mut self) {
        if self.pip.is_some() {
            self.leave_pip();
        } else if self.pip_goes_mini() {
            // On a play page the video has its place in the page: shrinking the whole window
            // would keep the title, the info and the list beside it. It goes into the mini
            // player instead, as with the I key, and plays on while the user browses.
            self.toggle_mini_player();
        } else {
            self.enter_pip();
        }
    }

    /// Picture in picture means the mini player: a video plays on the play page in front, in its
    /// place in the page (not full screen). A video filling the window or in a tab of its own
    /// still turns the window small.
    fn pip_goes_mini(&self) -> bool {
        // Pressed again with that video in the mini player: its page comes back, as with I.
        if self.showing_home
            && !self.play_page_shown()
            && self.mini_player() == Some(super::Mini::Viewer)
            && self.overlay_video_live()
        {
            return true;
        }
        self.play_page_shown()
            && self.overlay_video_live()
            && !self.overlay_mini()
            // The page's own full screen: the player covers the window (`PlayPage.fullscreen`).
            && !self.ui().get_fullscreen()
    }

    /// The close of the window (Alt+F4, the system's menu, Close Window): the small window
    /// turns back instead of closing, so the app does not end behind a window nobody sees the
    /// rest of. Whether it did.
    pub fn pip_close_requested(&mut self) -> bool {
        if self.pip.is_none() {
            return false;
        }
        self.leave_pip();
        true
    }

    /// The MCP tool `view_toggle`: `pip`, `fullscreen`, `photo_fit` or `photo_fill`, as their
    /// keys do.
    pub(super) fn mcp_view(&mut self, op: &str) -> Result<serde_json::Value, String> {
        match op {
            "pip" => {
                if self.pip.is_none() && !self.pip_goes_mini() && !self.pip_video_in_front() {
                    return Err("no video is in front".into());
                }
                self.toggle_pip();
            }
            "fullscreen" => self.toggle_fullscreen(),
            _ => {
                if !self.viewer_front() {
                    return Err("no photo is in front".into());
                }
                self.photo_set_mode(if op == "photo_fit" { 0 } else { 1 });
            }
        }
        self.sync();
        let ui = self.ui();
        Ok(serde_json::json!({
            "ok": true,
            "picture_in_picture": self.pip.is_some() || self.pip_pending.is_some(),
            "fullscreen": ui.get_fullscreen(),
            "mini_player": self.mini_player_status().map(|s| serde_json::to_value(s).unwrap_or_default()),
        }))
    }

    /// A video is on screen for the window to turn small around.
    fn pip_video_in_front(&self) -> bool {
        crate::keys::ctx_of(self).has_media
    }

    fn enter_pip(&mut self) {
        if self.pip_pending.is_some()
            || !self.pip_video_in_front()
            || self.photo_editing()
            || self.cast_active()
        {
            return;
        }
        let ui = self.ui();
        let (fullscreen, maximized) = {
            let w = ui.window();
            (w.is_fullscreen(), w.is_maximized())
        };
        match crate::pip::before(fullscreen, maximized) {
            Before::Now => self.begin_pip(false),
            Before::Settle => {
                outside_app(&ui, move |ui| {
                    if fullscreen {
                        ui.window().set_fullscreen(false);
                        ui.set_fullscreen(false);
                    }
                    if maximized {
                        ui.window().set_maximized(false);
                        ui.set_is_maximized(false);
                    }
                });
                crate::refocus::state_change_requested(self.window, &ui);
                self.pip_pending = Some(Pending::Enter {
                    since: Instant::now(),
                    maximized,
                });
            }
        }
    }

    /// The window is a normal one: it turns small.
    fn begin_pip(&mut self, maximized: bool) {
        let ui = self.ui();
        let (size, position, scale) = {
            let w = ui.window();
            (w.size(), w.position(), f64::from(w.scale_factor()))
        };
        let restore = Restore {
            size,
            position,
            maximized,
        };
        let (screens, current) = screens(&ui, window_rect(position, size));
        let aspect = self
            .front_video()
            .and_then(|t| t.state.media.as_ref())
            .map_or(crate::pip::aspect_of(None, None), |m| {
                crate::pip::aspect_of(m.width, m.height)
            });
        let saved = self.prefs.borrow().pip.clone();
        // What the display size setting adds to the screen's own scale.
        let zoom = current
            .and_then(|i| screens.get(i))
            .map(|s| scale / s.scale)
            .filter(|z| z.is_finite() && *z > 0.0)
            .unwrap_or(1.0);
        let placement = crate::pip::plan(saved.as_ref(), aspect, &screens, current, zoom);
        tracing::info!(
            "picture in picture: {}x{} at {:?} (scale {scale}, {} screens)",
            placement.size.0,
            placement.size.1,
            placement.position,
            screens.len()
        );
        // What would sit over a window this small is put away first.
        ui.set_prefs_open(false);
        ui.set_about_open(false);
        ui.set_shortcuts_open(false);
        ui.set_menu_open(false);
        ui.set_video_sidebar_open(false);
        ui.global::<crate::VideoView>().set_settings_open(false);
        self.palette_close();
        ui.global::<PipState>().set_active(true);
        apply(&ui, placement);
        self.pip = Some(Pip {
            restore,
            target: Some(placement),
            asked: 1,
            awake: None,
            lost: None,
            aspect: aspect.clamp(0.2, 5.0),
            seen: None,
            fits: 0,
        });
        crate::refocus::state_change_requested(self.window, &ui);
        self.poke();
    }

    /// The small window turns back into the window it was: its size and place, and maximized if
    /// it was. The video plays on as it was, whichever way out was taken.
    pub fn leave_pip(&mut self) {
        let Some(pip) = self.pip.take() else {
            return;
        };
        let ui = self.ui();
        let (size, position, scale) = {
            let w = ui.window();
            (w.size(), w.position(), f64::from(w.scale_factor()))
        };
        // Where the small window was left is where it comes back to next time.
        let (screens, _) = screens(&ui, window_rect(position, size));
        if let Some(saved) = crate::pip::remember(window_rect(position, size), scale, &screens) {
            crate::prefs::update(&self.prefs, |p| p.pip = Some(saved));
        }
        ui.global::<PipState>().set_active(false);
        let restore = pip.restore;
        outside_app(&ui, move |ui| {
            let w = ui.window();
            w.set_size(restore.size);
            w.set_position(restore.position);
            if restore.maximized {
                w.set_maximized(true);
                ui.set_is_maximized(true);
            }
        });
        drop(pip);
        crate::refocus::state_change_requested(self.window, &ui);
        self.poke();
    }

    /// F in the small window: it turns back, and goes full screen once it has.
    pub(super) fn pip_to_fullscreen(&mut self) {
        self.leave_pip();
        self.pip_pending = Some(Pending::Fullscreen {
            since: Instant::now(),
        });
    }

    /// In every tick of the controls timer.
    pub(super) fn pip_tick(&mut self) {
        match self.pip_pending.take() {
            Some(Pending::Enter { since, maximized }) => {
                let ui = self.ui();
                let (fullscreen, still_maximized) = {
                    let w = ui.window();
                    (w.is_fullscreen(), w.is_maximized())
                };
                let settled = !fullscreen && !still_maximized;
                if since.elapsed() >= SETTLE_GIVE_UP || (settled && since.elapsed() >= SETTLE) {
                    if self.pip_video_in_front() {
                        self.begin_pip(maximized);
                    }
                } else {
                    self.pip_pending = Some(Pending::Enter { since, maximized });
                }
            }
            Some(Pending::Fullscreen { since }) => {
                if since.elapsed() >= SETTLE {
                    if !self.ui().window().is_fullscreen() {
                        self.toggle_fullscreen();
                    }
                } else {
                    self.pip_pending = Some(Pending::Fullscreen { since });
                }
            }
            None => {}
        }
        self.pip_follow();
    }

    /// While the window is the small one: asks again for its size if the window manager did not
    /// give it, keeps the screen on while the video plays, and turns back when there is nothing
    /// playing left in front.
    fn pip_follow(&mut self) {
        if self.pip.is_none() {
            return;
        }
        let in_front = self.pip_video_in_front();
        let front_media = self
            .front_video()
            .and_then(|t| t.state.media.as_ref())
            .map(|m| (m.width, m.height));
        let playing = self
            .front_video()
            .is_some_and(|t| !t.state.paused && !t.state.eof);
        let ui = self.ui();
        let Some(pip) = self.pip.as_mut() else {
            return;
        };
        pip.lost = if in_front {
            None
        } else {
            Some(pip.lost.unwrap_or_else(Instant::now))
        };
        if pip.lost.is_some_and(|since| since.elapsed() >= LOST_FOR) {
            self.leave_pip();
            return;
        }
        if let Some(target) = pip.target {
            if ui.window().size() == PhysicalSize::new(target.size.0, target.size.1)
                || pip.asked >= REAPPLY
            {
                pip.target = None;
            } else {
                pip.asked += 1;
                apply(&ui, target);
            }
        }
        // The window keeps the video's shape as it is resized: no bars at its sides or its top
        // and bottom. (The platform has no hint for it, so it is put right after the fact, a few
        // times for each size the user or the window manager gives it.) The next video of the
        // window may have another shape.
        if let Some(m) = front_media {
            pip.aspect = crate::pip::aspect_of(m.0, m.1).clamp(0.2, 5.0);
        }
        if pip.target.is_none() {
            let size = ui.window().size();
            if pip.seen != Some(size) {
                pip.seen = Some(size);
                pip.fits = 0;
            }
            let min_h =
                (f64::from(crate::pip::MIN_HEIGHT) * f64::from(ui.window().scale_factor())).round();
            let height = (f64::from(size.width) / pip.aspect).round().max(min_h);
            let width = (height * pip.aspect).round();
            if (f64::from(size.height) - height).abs() > 2.0 && width >= 1.0 && pip.fits < 3 {
                pip.fits += 1;
                ui.window()
                    .set_size(PhysicalSize::new(width as u32, height as u32));
            }
        }
        match (playing, pip.awake.is_some()) {
            (true, false) => pip.awake = Some(Awake::hold("picture in picture")),
            (false, true) => pip.awake = None,
            _ => {}
        }
    }
}

/// Runs `f` on the window on the next turn of the event loop, as an event of its own: the app is
/// no longer borrowed then, and no timer callback is running. Maximizing a window (or leaving
/// full screen) on macOS animates it inside the call and draws frames meanwhile: the viewers'
/// change handlers that run in those frames call the app, which panicked as already borrowed
/// when the small window turned back maximized; and from inside a timer's callback the frames
/// would run the timers again (see `TIMERS_RUNNING` in the vendored winit backend).
pub(super) fn outside_app(ui: &AppWindow, f: impl FnOnce(&AppWindow) + Send + 'static) {
    let weak = ui.as_weak();
    let sent = slint::invoke_from_event_loop(move || {
        if let Some(ui) = weak.upgrade() {
            f(&ui);
        }
    });
    if sent.is_err() {
        tracing::warn!("the event loop is gone; the window is left as it is");
    }
}

fn window_rect(position: PhysicalPosition, size: PhysicalSize) -> Rect {
    Rect {
        x: position.x,
        y: position.y,
        w: size.width,
        h: size.height,
    }
}

/// The monitors, and the index of the one `window` is on.
fn screens(ui: &AppWindow, window: Rect) -> (Vec<Screen>, Option<usize>) {
    let list: Vec<Screen> = ui
        .window()
        .with_winit_window(|w: &winit::window::Window| {
            w.available_monitors()
                .map(|m| Screen {
                    rect: Rect {
                        x: m.position().x,
                        y: m.position().y,
                        w: m.size().width,
                        h: m.size().height,
                    },
                    scale: m.scale_factor(),
                    name: m.name(),
                })
                .collect::<Vec<Screen>>()
        })
        .filter(|list| !list.is_empty())
        .or_else(|| {
            // A server that describes no monitor has one screen, the whole display.
            ui.window()
                .with_winit_window(|w: &winit::window::Window| {
                    let (width, height) = crate::pointer::x11_screen_size(w)?;
                    Some(vec![Screen {
                        rect: Rect {
                            x: 0,
                            y: 0,
                            w: width,
                            h: height,
                        },
                        scale: w.scale_factor(),
                        name: None,
                    }])
                })
                .flatten()
        })
        .unwrap_or_default();
    let current = crate::pip::screen_of(window, &list);
    (list, current)
}

fn apply(ui: &AppWindow, placement: Placement) {
    let w = ui.window();
    w.set_size(PhysicalSize::new(placement.size.0, placement.size.1));
    if let Some((x, y)) = placement.position {
        w.set_position(PhysicalPosition::new(x, y));
    }
}
