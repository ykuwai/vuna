//! The end of "starting up" on a Linux desktop. The launcher shows a busy pointer from the click
//! until the program says that its window is there, by giving back the token it was started with
//! (`StartupNotify=true` in vuna.desktop). Without that the pointer stays busy until the desktop
//! gives up, some 15 to 30 seconds later. The token also lets the window come to the front.

use crate::sync::MutexExt;
use std::sync::Mutex;

/// The token for the next window made.
static NEXT_WINDOW: Mutex<Option<String>> = Mutex::new(None);

/// The token this process was started with. It is taken out of the environment, so that the
/// programs vuna starts do not take it for theirs. Call it first in `main`: no other thread may
/// be running.
pub fn take_from_env() -> Option<String> {
    let mut found = None;
    for var in ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"] {
        let value = std::env::var(var).ok();
        if std::env::var_os(var).is_some() {
            // SAFETY: called first in `main`, before the UI or any worker thread exists.
            unsafe { std::env::remove_var(var) };
        }
        // One line of a message to the running vuna (`instance`).
        found = found.or(value.filter(|v| !v.is_empty() && !v.contains(['\r', '\n'])));
    }
    found
}

/// Keeps `token` for the next window made.
pub fn for_next_window(token: Option<String>) {
    if token.is_some() {
        *NEXT_WINDOW.locked() = token;
    }
}

/// The token for the window being made: only the first one gets it.
#[cfg(target_os = "linux")]
pub fn take() -> Option<String> {
    NEXT_WINDOW.locked().take()
}
