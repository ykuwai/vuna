//! A render callback is a wake-up, not proof that a video frame was drawn.
//!
//! Keep it pending until the GL notifier can render. In particular, a delayed/dropped
//! RedrawRequested must not leave an idle UI waiting for mouse input to draw video again.

use crate::AppWindow;
use slint::ComponentHandle;
use slint::winit_030::WinitWindowAccessor;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const RETRY_AFTER: Duration = Duration::from_millis(100);

#[derive(Default)]
struct Pending {
    frame: AtomicBool,
    retry_armed: AtomicBool,
}

/// One per window, shared by the tab, overlay and hover-preview render callbacks.
#[derive(Clone)]
pub(crate) struct VideoRedraw {
    ui: slint::Weak<AppWindow>,
    pending: Arc<Pending>,
}

impl VideoRedraw {
    pub(crate) fn new(ui: slint::Weak<AppWindow>) -> Self {
        Self {
            ui,
            pending: Arc::default(),
        }
    }

    /// Called on an mpv thread. Never calls mpv or touches the window on that thread.
    pub(crate) fn request(&self) {
        if self.pending.frame.swap(true, Ordering::AcqRel) {
            return;
        }
        let redraw = self.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = redraw.ui.upgrade() {
                // Before the frame: a cached layer holding the picture (the play page's
                // rounded player) must be drawn again with mpv's new picture, not reused.
                let view = ui.global::<crate::VideoView>();
                view.set_frame_tick(view.get_frame_tick().wrapping_add(1));
                ui.window().request_redraw();
                redraw.arm_retry();
            }
        });
    }

    /// Call only after the notifier acquired the app and is about to draw the video.
    /// Clear *before* rendering: an mpv callback during rendering belongs to the next frame.
    pub(crate) fn begin_frame(&self) {
        self.pending.frame.store(false, Ordering::Release);
    }

    fn arm_retry(&self) {
        self.arm_retry_with(|window| {
            // Bypass Slint's pending_redraw gate and throttle on recovery. Asking Slint
            // again can be a no-op when it still considers the previous request pending.
            // winit retains its native pacing (including Wayland frame callbacks).
            window.with_winit_window(|window| window.request_redraw());
        });
    }

    fn arm_retry_with(&self, request_redraw: impl Fn(&slint::Window) + Clone + 'static) {
        if self.pending.retry_armed.swap(true, Ordering::AcqRel) {
            return;
        }
        let redraw = self.clone();
        slint::Timer::single_shot(RETRY_AFTER, move || {
            redraw.pending.retry_armed.store(false, Ordering::Release);
            if !redraw.pending.frame.load(Ordering::Acquire) {
                return;
            }
            let Some(ui) = redraw.ui.upgrade() else {
                return;
            };
            tracing::debug!("video redraw still pending; retrying native redraw");
            request_redraw(ui.window());
            redraw.arm_retry_with(request_redraw);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use i_slint_backend_testing::mock_elapsed_time;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn video_redraw_retries_until_rendering_and_preserves_updates_during_a_frame() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        let redraw = VideoRedraw::new(ui.as_weak());
        // Observe the native redraw boundary; the testing backend has no winit window.
        let requests = Rc::new(Cell::new(0));
        let retry = {
            let requests = requests.clone();
            move |_: &slint::Window| requests.set(requests.get() + 1)
        };

        // Simulate a callback delivered to the UI, with no successful render (no
        // controls, animations or mouse input to provide an incidental redraw).
        redraw.pending.frame.store(true, Ordering::Release);
        redraw.arm_retry_with(retry.clone());
        // Repeated notifications must not create multiple recovery timers.
        redraw.arm_retry_with(retry.clone());
        for expected in 1..=3 {
            mock_elapsed_time(RETRY_AFTER);
            assert_eq!(requests.get(), expected);
            assert!(redraw.pending.frame.load(Ordering::Acquire));
            assert!(redraw.pending.retry_armed.load(Ordering::Acquire));
        }

        // A frame consumes the notification, not the timer or request_redraw call.
        redraw.begin_frame();
        mock_elapsed_time(RETRY_AFTER);
        assert!(!redraw.pending.retry_armed.load(Ordering::Acquire));
        assert_eq!(requests.get(), 3);

        // A callback arriving during rendering must survive until the next frame.
        redraw.pending.frame.store(true, Ordering::Release);
        redraw.arm_retry_with(retry.clone());
        redraw.begin_frame();
        redraw.pending.frame.store(true, Ordering::Release);
        mock_elapsed_time(RETRY_AFTER);
        assert!(redraw.pending.frame.load(Ordering::Acquire));
        assert!(redraw.pending.retry_armed.load(Ordering::Acquire));
        redraw.begin_frame();
        mock_elapsed_time(RETRY_AFTER);
        assert!(!redraw.pending.retry_armed.load(Ordering::Acquire));

        // Destroyed windows stop retrying even if a callback was outstanding.
        redraw.pending.frame.store(true, Ordering::Release);
        redraw.arm_retry_with(retry.clone());
        let before_close = requests.get();
        drop(ui);
        mock_elapsed_time(RETRY_AFTER);
        assert_eq!(requests.get(), before_close);
        assert!(!redraw.pending.retry_armed.load(Ordering::Acquire));
    }
}
