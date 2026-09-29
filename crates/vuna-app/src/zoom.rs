//! Whole-UI zoom (Settings, Ctrl/⌘ + Plus, Minus and 0; D-052).
//!
//! The zoom is applied as a multiplier on the window's scale factor, so text, icons and layout
//! are all drawn at the new size (not a stretched picture) and the video texture, pointer
//! mapping and previews, which all go through `window().scale_factor()`, follow along.
//!
//! Slint takes its scale factor from winit and resets it whenever the OS reports a change, so
//! this module remembers the OS's own factor and always sets `os * zoom`.

use crate::AppWindow;
use slint::ComponentHandle;
use slint::platform::WindowEvent;
use slint::winit_030::{WinitWindowAccessor, winit};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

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

struct State {
    ui: slint::Weak<AppWindow>,
    percent: Cell<u32>,
    /// The scale factor of the OS (monitor DPI), before the zoom. Not known until the window
    /// exists.
    os_scale: Cell<Option<f32>>,
    /// `SLINT_SCALE_FACTOR` fixes the scale factor: winit's reports are ignored then.
    forced: Option<f32>,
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

pub fn init(ui: &AppWindow, percent: u32) {
    let forced = std::env::var("SLINT_SCALE_FACTOR")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|f| *f > 0.0);
    let percent = snap(percent);
    ui.set_zoom_percent(percent as i32);
    let state = Rc::new(State {
        ui: ui.as_weak(),
        percent: Cell::new(percent),
        os_scale: Cell::new(forced),
        forced,
    });
    STATE.with(|s| *s.borrow_mut() = Some(state));
}

/// The window exists: read the OS's scale factor from it and apply the saved zoom.
pub fn window_ready() {
    with_state(|s| {
        s.os_scale.set(os_scale(s));
        if s.os_scale.get().is_some() {
            apply(s);
        } else {
            // The window is created when the event loop starts: look again shortly.
            slint::Timer::single_shot(std::time::Duration::from_millis(20), window_ready);
        }
    });
}

/// The OS's scale factor: as last reported, else read from the winit window, else (no window
/// yet) whatever Slint uses, which is the OS's until the zoom has been applied.
fn os_scale(s: &State) -> Option<f32> {
    if let Some(os) = s.os_scale.get() {
        return Some(os);
    }
    let ui = s.ui.upgrade()?;
    let from_winit = ui
        .window()
        .with_winit_window(|w: &winit::window::Window| w.scale_factor() as f32);
    tracing::debug!("zoom: OS scale from winit {from_winit:?}");
    from_winit
}

/// winit reports a new scale factor (the window moved to another monitor, or the desktop's
/// scaling changed). Returns true when it was handled here, so Slint must not apply it itself.
pub fn os_scale_changed(scale: f64) -> bool {
    let mut handled = false;
    with_state(|s| {
        if s.forced.is_some() {
            return;
        }
        s.os_scale.set(Some(scale as f32));
        apply(s);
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

/// Sets the zoom (one of `LEVELS`).
pub fn set_percent(percent: u32) {
    with_state(|s| {
        s.percent.set(snap(percent));
        if let Some(ui) = s.ui.upgrade() {
            ui.set_zoom_percent(s.percent.get() as i32);
        }
        apply(s);
    });
}

/// Slint's scale factor becomes `os * zoom`, and the layout is told the window's new size in
/// logical pixels (the physical size stays the same, so the window doesn't change on screen).
fn apply(s: &State) {
    let (Some(ui), Some(os)) = (s.ui.upgrade(), os_scale(s)) else {
        tracing::debug!("zoom: window not ready");
        return;
    };
    s.os_scale.set(Some(os));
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
