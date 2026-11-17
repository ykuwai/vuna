//! mpv's "a new picture is ready" callback, turned into a redraw of the window.

use crate::AppWindow;
use slint::ComponentHandle;

/// One per window, shared by the tab, overlay and hover-preview render callbacks.
#[derive(Clone)]
pub(crate) struct VideoRedraw {
    ui: slint::Weak<AppWindow>,
}

impl VideoRedraw {
    pub(crate) fn new(ui: slint::Weak<AppWindow>) -> Self {
        Self { ui }
    }

    /// Called on an mpv thread. Never calls mpv or touches the window on that thread.
    pub(crate) fn request(&self) {
        let ui = self.ui.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                // mpv draws each picture into the same texture, so Slint can't see the change:
                // a cached layer holding the picture (the play page's rounded player) would be
                // reused with the old picture. The tick makes it draw again.
                let view = ui.global::<crate::VideoView>();
                view.set_frame_tick(view.get_frame_tick().wrapping_add(1));
                ui.window().request_redraw();
            }
        });
    }
}
