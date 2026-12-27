//! A touchpad's pinch on Windows.
//!
//! Windows has no message for it: a window gets the wheel with Ctrl held, the same as when the
//! user holds Ctrl and turns a mouse's wheel. [`Detector`] tells the two apart, and
//! [`over_picture`] gives either of them to the video or photo under the pointer, through the
//! gesture handlers that get the trackpad's pinch on macOS.

use std::cell::Cell;
use std::time::{Duration, Instant};

/// What Windows calls one notch of a wheel.
const NOTCH: f64 = 120.0;
/// Mice with a fine wheel split a notch into equal parts, the smallest of them this. A touchpad
/// sends any number.
const FINE_WHEEL: i64 = 15;
/// The Ctrl of a pinch goes down together with its first wheel turn. A hand takes longer to get
/// from the key to the wheel.
const SAME_MOMENT: Duration = Duration::from_millis(40);
/// A turn as large as one notch makes the picture this much larger.
const PER_NOTCH: f64 = 1.25;

/// Whether the wheel that comes with Ctrl is a pinch. Once it is, it stays one until Ctrl is up.
#[derive(Default)]
pub struct Detector {
    down_at: Option<Instant>,
    /// Decided for the Ctrl that is held now.
    pinch: Option<bool>,
}

impl Detector {
    /// Ctrl went down or up (or another modifier did, with Ctrl as it was).
    pub fn control(&mut self, down: bool, now: Instant) {
        if !down {
            *self = Self::default();
        } else if self.down_at.is_none() {
            self.down_at = Some(now);
        }
    }

    /// The wheel turned by `notches` with Ctrl held. A window without the focus hears of Ctrl
    /// only with the wheel, however long it has been held, so its time says nothing there.
    pub fn wheel(&mut self, notches: f64, focused: bool, now: Instant) -> bool {
        let units = (notches * NOTCH).round() as i64;
        let first = *self.pinch.get_or_insert_with(|| {
            focused
                && self
                    .down_at
                    .is_some_and(|at| now.saturating_duration_since(at) < SAME_MOMENT)
        });
        let pinch = first || units % FINE_WHEEL != 0;
        self.pinch = Some(pinch);
        pinch
    }
}

/// How much larger a turn of `notches` makes a picture.
fn factor(notches: f64) -> f32 {
    PER_NOTCH.powf(notches.clamp(-4.0, 4.0)) as f32
}

thread_local! {
    static TAKEN: Cell<bool> = const { Cell::new(false) };
}

/// A video or a photo got the pinch.
pub fn taken() {
    TAKEN.set(true);
}

/// Pinches at `at`. False when no picture that zooms is there.
pub fn over_picture(window: &slint::Window, at: slint::LogicalPosition, notches: f64) -> bool {
    TAKEN.set(false);
    i_slint_backend_winit::dispatch_pinch(window, at, factor(notches));
    TAKEN.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(ms: u64, turns: &[f64], focused: bool) -> Vec<bool> {
        let t = Instant::now();
        let mut d = Detector::default();
        d.control(true, t);
        turns
            .iter()
            .map(|y| d.wheel(*y, focused, t + Duration::from_millis(ms)))
            .collect()
    }

    #[test]
    fn a_mouse_wheel_with_ctrl_held_is_no_pinch() {
        assert_eq!(after(300, &[1.0, -1.0, 2.0], true), [false; 3]);
        // A fine wheel: eighths of a notch.
        assert_eq!(after(300, &[0.125, 0.25], true), [false; 2]);
        // Over a window behind another one, Ctrl is reported with the wheel.
        assert_eq!(after(0, &[1.0, 1.0], false), [false; 2]);
    }

    #[test]
    fn a_touchpad_is_a_pinch_by_its_ctrl_or_by_its_turns() {
        assert_eq!(after(0, &[1.0, 1.0], true), [true; 2]);
        assert_eq!(after(300, &[7.0 / 120.0, 1.0], true), [true; 2]);
        assert_eq!(after(0, &[-23.0 / 120.0], false), [true]);
    }

    #[test]
    fn ctrl_up_ends_the_pinch() {
        let t = Instant::now();
        let mut d = Detector::default();
        d.control(true, t);
        assert!(d.wheel(1.0, true, t));
        d.control(false, t);
        d.control(true, t);
        // Another modifier while Ctrl is held does not start its time again.
        let later = t + Duration::from_millis(500);
        d.control(true, later);
        assert!(!d.wheel(1.0, true, later));
    }

    #[test]
    fn opposite_turns_undo_each_other() {
        assert!(factor(1.0) > 1.0);
        assert!((factor(0.4) * factor(-0.4) - 1.0).abs() < 1e-6);
    }
}
