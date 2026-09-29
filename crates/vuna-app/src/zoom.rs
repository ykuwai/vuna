//! Whole-UI zoom (Settings, Ctrl/⌘ + Plus, Minus and 0; D-052).
//!
//! The zoom is applied as a multiplier on the window's scale factor, so text, icons and layout
//! are all drawn at the new size (not a stretched picture) and the video texture, pointer
//! mapping and previews, which all go through `window().scale_factor()`, follow along.
//!
//! Slint takes its scale factor from winit and resets it whenever the OS reports a change, so
//! this module remembers the OS's own factor and always sets `os * zoom`.
//!
//! The zoom is one for the whole app: every window shows the same size (D-062), each with its
//! own OS factor (windows may sit on different monitors).

use crate::AppWindow;
use slint::ComponentHandle;
use slint::platform::WindowEvent;
use slint::winit_030::{WinitWindowAccessor, winit};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use vuna_core::WindowId;

/// The sizes the zoom steps through, in percent (the same list browsers use).
pub const LEVELS: [u32; 13] = [50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300];
pub const DEFAULT: u32 = 100;

/// The level nearest to `percent`; 0 (a settings file from before zoom existed) is 100%.
pub fn snap(percent: u32) -> u32 {
    if percent == 0 {
        return DEFAULT;
    }
    LEVELS
        .into_iter()
        .min_by_key(|l| l.abs_diff(percent))
        .unwrap_or(DEFAULT)
}

/// The next level up (`dir` > 0) or down (`dir` < 0), staying at the end of the list.
pub fn step(percent: u32, dir: i32) -> u32 {
    let at = LEVELS.iter().position(|&l| l == snap(percent)).unwrap_or(5);
    let to = (at as i32 + dir.signum()).clamp(0, LEVELS.len() as i32 - 1);
    LEVELS[to as usize]
}

/// One window: the zoom is the app's (every window shows the same), the OS's scale factor is
/// the window's own (its monitor).
struct Win {
    id: WindowId,
    ui: slint::Weak<AppWindow>,
    /// The scale factor of the OS (monitor DPI), before the zoom. Not known until the window
    /// exists.
    os_scale: Cell<Option<f32>>,
}

struct State {
    percent: Cell<u32>,
    /// `SLINT_SCALE_FACTOR` fixes the scale factor: winit's reports are ignored then.
    forced: Option<f32>,
    windows: RefCell<Vec<Rc<Win>>>,
}

impl State {
    fn window(&self, id: WindowId) -> Option<Rc<Win>> {
        self.windows.borrow().iter().find(|w| w.id == id).cloned()
    }

    /// The windows still open (closed ones are forgotten).
    fn all(&self) -> Vec<Rc<Win>> {
        let mut windows = self.windows.borrow_mut();
        windows.retain(|w| w.ui.upgrade().is_some());
        windows.clone()
    }
}

thread_local! {
    static STATE: RefCell<Option<Rc<State>>> = const { RefCell::new(None) };
}

fn with_state(f: impl FnOnce(&State)) {
    let state = STATE.with(|s| s.borrow().clone());
    if let Some(state) = state {
        f(&state);
    }
}

pub fn init(percent: u32) {
    let forced = std::env::var("SLINT_SCALE_FACTOR")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|f| *f > 0.0);
    let state = Rc::new(State {
        percent: Cell::new(snap(percent)),
        forced,
        windows: RefCell::default(),
    });
    STATE.with(|s| *s.borrow_mut() = Some(state));
}

/// A new window, before it first shows.
pub fn add_window(id: WindowId, ui: &AppWindow) {
    with_state(|s| {
        ui.set_zoom_percent(s.percent.get() as i32);
        s.windows.borrow_mut().push(Rc::new(Win {
            id,
            ui: ui.as_weak(),
            os_scale: Cell::new(s.forced),
        }));
    });
}

/// The window exists: read the OS's scale factor from it and apply the zoom.
pub fn window_ready(id: WindowId) {
    with_state(|s| {
        let Some(w) = s.window(id) else { return };
        if w.ui.upgrade().is_none() {
            return;
        }
        w.os_scale.set(os_scale(&w));
        if w.os_scale.get().is_some() {
            apply(s, &w);
        } else {
            // The window is created when the event loop gets to it: look again shortly.
            slint::Timer::single_shot(std::time::Duration::from_millis(20), move || {
                window_ready(id)
            });
        }
    });
}

/// The OS's scale factor: as last reported, else read from the winit window, else (no window
/// yet) whatever Slint uses, which is the OS's until the zoom has been applied.
fn os_scale(w: &Win) -> Option<f32> {
    if let Some(os) = w.os_scale.get() {
        return Some(os);
    }
    let ui = w.ui.upgrade()?;
    let from_winit = ui
        .window()
        .with_winit_window(|w: &winit::window::Window| w.scale_factor() as f32);
    tracing::debug!("zoom: OS scale from winit {from_winit:?}");
    from_winit
}

/// winit reports a new scale factor for window `id` (it moved to another monitor, or the
/// desktop's scaling changed). Returns true when it was handled here, so Slint must not apply
/// it itself.
pub fn os_scale_changed(id: WindowId, scale: f64) -> bool {
    let mut handled = false;
    with_state(|s| {
        if s.forced.is_some() {
            return;
        }
        let Some(w) = s.window(id) else { return };
        w.os_scale.set(Some(scale as f32));
        apply(s, &w);
        handled = true;
    });
    handled
}

/// The zoom in percent.
pub fn percent() -> u32 {
    let mut p = DEFAULT;
    with_state(|s| p = s.percent.get());
    p
}

/// Sets the zoom (one of `LEVELS`), in every window.
pub fn set_percent(percent: u32) {
    with_state(|s| {
        s.percent.set(snap(percent));
        for w in s.all() {
            if let Some(ui) = w.ui.upgrade() {
                ui.set_zoom_percent(s.percent.get() as i32);
            }
            apply(s, &w);
        }
    });
}

/// Slint's scale factor becomes `os * zoom`, and the layout is told the window's new size in
/// logical pixels (the physical size stays the same, so the window doesn't change on screen).
fn apply(s: &State, w: &Win) {
    let (Some(ui), Some(os)) = (w.ui.upgrade(), os_scale(w)) else {
        tracing::debug!("zoom: window not ready");
        return;
    };
    w.os_scale.set(Some(os));
    let scale = os * s.percent.get() as f32 / 100.0;
    let window = ui.window();
    if (window.scale_factor() - scale).abs() < f32::EPSILON {
        return;
    }
    window.dispatch_event(WindowEvent::ScaleFactorChanged {
        scale_factor: scale,
    });
    window.dispatch_event(WindowEvent::Resized {
        size: window.size().to_logical(scale),
    });
}

impl crate::app::App {
    /// One level larger (`dir` > 0) or smaller, kept for the next start, with a short note.
    pub fn zoom_step(&self, dir: i32) {
        self.zoom_to(step(percent(), dir));
    }

    pub fn zoom_reset(&self) {
        self.zoom_to(DEFAULT);
    }

    fn zoom_to(&self, to: u32) {
        if to != percent() {
            set_percent(to);
            let mut prefs = self.prefs.borrow_mut();
            prefs.zoom = to;
            prefs.save();
        }
        // Also when nothing changed (already at the end of the list), so the key gives an answer.
        let ui = self.ui();
        self.note(ui.global::<crate::Strings>().invoke_zoom_note(to as i32));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_through_the_levels_and_stops_at_the_ends() {
        assert_eq!(step(100, 1), 110);
        assert_eq!(step(100, -1), 90);
        assert_eq!(step(300, 1), 300);
        assert_eq!(step(50, -1), 50);
        assert_eq!(step(0, 1), 110);
    }

    #[test]
    fn odd_values_snap_to_a_level() {
        assert_eq!(snap(0), 100);
        assert_eq!(snap(120), 125);
        assert_eq!(snap(9999), 300);
    }
}
