//! Keeping the screen on while vuna shows something nobody touches (the photo slideshow). The
//! system is asked not to dim, lock or blank the screen for as long as an [`Awake`] is held;
//! dropping it gives the screen back to the system's own timers.
//!
//! - Linux and the BSDs: the XDG desktop portal's Inhibit (idle), or the freedesktop
//!   ScreenSaver service where there is no portal. The request lives on the session bus
//!   connection of a small thread, so it also ends if vuna is killed.
//! - Windows: `SetThreadExecutionState` on the UI thread (the state belongs to the thread that
//!   set it).
//! - macOS: an `NSProcessInfo` activity that keeps the display from sleeping.
//!
//! Nothing here is required: where none of these is available the screen simply follows the
//! system's settings.

/// The screen stays on while this lives. Made and dropped on the UI thread.
pub struct Awake {
    reason: &'static str,
    _hold: imp::Hold,
}

impl Awake {
    pub fn hold(reason: &'static str) -> Awake {
        tracing::info!("keeping the screen on: {reason}");
        Awake {
            reason,
            _hold: imp::Hold::new(reason),
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        tracing::info!("the screen may sleep again: {} ended", self.reason);
    }
}

#[cfg(x11_backend)]
mod imp {
    use std::collections::HashMap;
    use std::sync::mpsc;
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{OwnedObjectPath, Value};

    /// The portal's flag for "the session must not go idle" (the screen saver and blanking).
    const IDLE: u32 = 8;

    type Release = Box<dyn FnOnce(&Connection)>;

    pub struct Hold {
        release: Option<mpsc::Sender<()>>,
    }

    impl Hold {
        pub fn new(reason: &'static str) -> Hold {
            let (tx, rx) = mpsc::channel::<()>();
            let started = crate::spawn::named("vuna-awake", move || hold_until(reason, &rx));
            Hold {
                release: started.then_some(tx),
            }
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            if let Some(tx) = self.release.take() {
                let _ = tx.send(());
            }
        }
    }

    /// Asks the bus, then waits for the word to let go (or for the `Hold` to be dropped).
    fn hold_until(reason: &str, rx: &mpsc::Receiver<()>) {
        let conn = match Connection::session() {
            Ok(c) => c,
            Err(e) => {
                tracing::info!("no session bus to keep the screen on: {e}");
                return;
            }
        };
        let Some(release) = portal(&conn, reason).or_else(|| screensaver(&conn, reason)) else {
            tracing::info!("nothing on the session bus keeps the screen on");
            return;
        };
        let _ = rx.recv();
        release(&conn);
    }

    fn portal(conn: &Connection, reason: &str) -> Option<Release> {
        let proxy = Proxy::new(
            conn,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.Inhibit",
        )
        .ok()?;
        let options = HashMap::from([("reason", Value::from(reason))]);
        let handle: OwnedObjectPath = match proxy.call("Inhibit", &("", IDLE, options)) {
            Ok(h) => h,
            Err(e) => {
                tracing::info!("the portal does not keep the screen on: {e}");
                return None;
            }
        };
        tracing::debug!("screen kept on by the portal ({})", handle.as_str());
        Some(Box::new(move |conn: &Connection| {
            let closed = Proxy::new(
                conn,
                "org.freedesktop.portal.Desktop",
                handle.as_str(),
                "org.freedesktop.portal.Request",
            )
            .and_then(|p| p.call::<_, _, ()>("Close", &()));
            if let Err(e) = closed {
                tracing::warn!("the portal's hold on the screen was not closed: {e}");
            }
        }))
    }

    fn screensaver(conn: &Connection, reason: &str) -> Option<Release> {
        let proxy = Proxy::new(
            conn,
            "org.freedesktop.ScreenSaver",
            "/org/freedesktop/ScreenSaver",
            "org.freedesktop.ScreenSaver",
        )
        .ok()?;
        let cookie: u32 = match proxy.call("Inhibit", &("vuna", reason)) {
            Ok(c) => c,
            Err(e) => {
                tracing::info!("the screen saver service does not keep the screen on: {e}");
                return None;
            }
        };
        tracing::debug!("screen kept on by the screen saver service ({cookie})");
        Some(Box::new(move |conn: &Connection| {
            let done = Proxy::new(
                conn,
                "org.freedesktop.ScreenSaver",
                "/org/freedesktop/ScreenSaver",
                "org.freedesktop.ScreenSaver",
            )
            .and_then(|p| p.call::<_, _, ()>("UnInhibit", &(cookie,)));
            if let Err(e) = done {
                tracing::warn!("the screen saver's hold was not released: {e}");
            }
        }))
    }
}

#[cfg(windows)]
mod imp {
    use std::marker::PhantomData;
    use windows_sys::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };

    /// Not `Send`: the execution state belongs to the thread that set it.
    pub struct Hold(PhantomData<*const ()>);

    impl Hold {
        pub fn new(_reason: &'static str) -> Hold {
            // SAFETY: a plain Win32 call with documented flags and no pointers.
            unsafe {
                SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED)
            };
            Hold(PhantomData)
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            // SAFETY: as above; ES_CONTINUOUS alone clears what `new` set.
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use objc2::rc::Retained;
    use objc2_foundation::{NSActivityOptions, NSObject, NSProcessInfo, NSString};

    pub struct Hold(Option<Retained<NSObject>>);

    impl Hold {
        pub fn new(reason: &'static str) -> Hold {
            let options = NSActivityOptions::NSActivityIdleDisplaySleepDisabled
                | NSActivityOptions::NSActivityUserInitiated;
            // SAFETY: documented Foundation calls with a valid string; the token is kept and
            // given back to `endActivity`.
            let token = unsafe {
                NSProcessInfo::processInfo()
                    .beginActivityWithOptions_reason(options, &NSString::from_str(reason))
            };
            Hold(Some(token))
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            if let Some(token) = self.0.take() {
                // SAFETY: the token came from `beginActivityWithOptions:reason:`.
                unsafe { NSProcessInfo::processInfo().endActivity(&token) };
            }
        }
    }
}

#[cfg(not(any(x11_backend, windows, target_os = "macos")))]
mod imp {
    pub struct Hold;

    impl Hold {
        pub fn new(_reason: &'static str) -> Hold {
            Hold
        }
    }
}
