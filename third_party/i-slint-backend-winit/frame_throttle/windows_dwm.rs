// vuna patch: this file is vuna's own (see VUNA_PATCH.md).

// Redraws in step with the desktop compositor (DWM), as the display link does on Apple systems.
//
// The timer-based throttle asks for the monitor's refresh rate and counts whole milliseconds. That
// drifts against the display, and with a dynamic refresh rate Windows reports 60 Hz while it
// composes 120 times a second: frames came at an uneven pace.
//
// `DwmFlush` returns when the compositor has taken its next frame, so a thread of its own waits
// there and then asks for the redraw.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use i_slint_core::timers::{Timer, TimerMode};
use windows::Win32::Graphics::Dwm::DwmFlush;

use super::{FrameThrottle, redraw_now};
use crate::winitwindowadapter::WinitWindowAdapter;

/// Without a compositor to wait for (it failed, or came back at once).
const FALLBACK: Duration = Duration::from_millis(8);
/// A wait shorter than this was none.
const AT_ONCE: Duration = Duration::from_micros(200);
/// How often in a row a wait may be none before the fallback: right before the compositor's
/// frame it is short for good reason.
const AT_ONCE_LIMIT: u32 = 3;
/// A redraw that was asked for but never drawn is asked for again.
const OVERDUE: Duration = Duration::from_millis(100);

type Request = std::sync::Weak<winit::window::Window>;

pub(super) struct DwmFrameThrottle {
    window_adapter: Weak<WinitWindowAdapter>,
    /// Dropping it ends the thread.
    requests: RefCell<Sender<Request>>,
    overdue: Rc<Timer>,
}

pub(super) fn try_create(
    window_adapter: Weak<WinitWindowAdapter>,
) -> Option<Box<dyn FrameThrottle>> {
    let (requests, incoming) = channel::<Request>();
    std::thread::Builder::new()
        .name("frame pacing".into())
        .spawn(move || {
            let mut at_once = 0;
            while let Ok(mut window) = incoming.recv() {
                let start = Instant::now();
                // SAFETY: takes nothing and only waits.
                let waited = unsafe { DwmFlush() }.is_ok();
                at_once = if start.elapsed() < AT_ONCE {
                    at_once + 1
                } else {
                    0
                };
                if !waited || at_once > AT_ONCE_LIMIT {
                    std::thread::sleep(FALLBACK);
                }
                // One redraw answers everything asked for meanwhile.
                while let Ok(newer) = incoming.try_recv() {
                    window = newer;
                }
                // (Through winit, which remembers a request that comes while it paints; the
                // system forgets it.)
                if let Some(window) = window.upgrade() {
                    window.request_redraw();
                }
            }
        })
        .ok()?;
    Some(Box::new(DwmFrameThrottle {
        window_adapter,
        requests: RefCell::new(requests),
        overdue: Rc::new(Timer::default()),
    }))
}

impl FrameThrottle for DwmFrameThrottle {
    fn request_throttled_redraw(&self, winit_window: &winit::window::Window) {
        let window = self
            .window_adapter
            .upgrade()
            .and_then(|adapter| adapter.winit_window());
        let sent = window.is_some_and(|window| {
            self.requests
                .borrow()
                .send(std::sync::Arc::downgrade(&window))
                .is_ok()
        });
        if !sent {
            winit_window.request_redraw();
        }

        let window_adapter = self.window_adapter.clone();
        let overdue = Rc::downgrade(&self.overdue);
        self.overdue.start(TimerMode::Repeated, OVERDUE, move || {
            if window_adapter
                .upgrade()
                .is_some_and(|adapter| adapter.pending_redraw())
            {
                redraw_now(&window_adapter);
            } else if let Some(overdue) = overdue.upgrade() {
                overdue.stop();
            }
        });
    }
}
