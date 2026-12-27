// vuna patch: see VUNA_PATCH.md. The whole file is vuna's.

//! Delivers a pinch that winit has no event for to the window.
//!
//! winit reports `PinchGesture` on macOS only. Windows sends a touchpad's pinch to ordinary
//! windows as Ctrl and the wheel, which vuna recognizes itself and hands over here.

use corelib::input::{BackendMouseEvent, TouchPhase};
use corelib::platform::WindowEvent;
use i_slint_core as corelib;

/// vuna patch: one step of a pinch at `position`, which makes things `factor` times larger. Each
/// step is a whole gesture (started, moved, ended), since the wheel does not say when the fingers
/// are lifted.
#[doc(hidden)]
pub fn dispatch_pinch(
    window: &corelib::api::Window,
    position: corelib::api::LogicalPosition,
    factor: f32,
) {
    let position = corelib::lengths::logical_point_from_api(position);
    for (delta, phase) in [
        (0.0, TouchPhase::Started),
        (factor - 1.0, TouchPhase::Moved),
        (0.0, TouchPhase::Ended),
    ] {
        window.dispatch_event(WindowEvent::internal(BackendMouseEvent::PinchGesture {
            position,
            delta,
            phase,
        }));
    }
}
