//! Dragging video files out of vuna into other apps (D-046).
//!
//! Slint 1.18 and winit 0.30 can only receive OS drops, so each platform has a small drag
//! source of its own next to winit: XDND on X11, OLE on Windows, `NSDraggingSession` on macOS.
//! Wayland has none yet; there the card simply stays inside the app.
//!
//! Every backend offers Copy only. A Move would make the file manager delete the original, and
//! vuna never deletes or moves the user's files.
//!
//! The one entry point is [`start`]. The gesture around it lives in `main.rs` (the pointer
//! leaves the window while a card is carried) and in `app/dragout.rs` (which files).

use std::path::{Path, PathBuf};

use slint::winit_030::winit;

// One backend per OS. Anything else (Android, wasm, iOS) has none and the card stays in the app.
#[cfg(not(any(
    target_os = "windows",
    target_vendor = "apple",
    target_os = "android",
    target_arch = "wasm32"
)))]
mod x11;
#[cfg(not(any(
    target_os = "windows",
    target_vendor = "apple",
    target_os = "android",
    target_arch = "wasm32"
)))]
use x11 as backend;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as backend;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as backend;

#[cfg(any(
    all(target_vendor = "apple", not(target_os = "macos")),
    target_os = "android",
    target_arch = "wasm32"
))]
mod none;
#[cfg(any(
    all(target_vendor = "apple", not(target_os = "macos")),
    target_os = "android",
    target_arch = "wasm32"
))]
use none as backend;

/// What happened to a request to start an OS drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // each backend makes only some of these
pub enum Outcome {
    /// The drag is running and needs the window's pointer and key events ([`window_event`]).
    /// X11.
    Running,
    /// The drag is over already (Windows, whose drag loop is modal) or the OS owns it now
    /// (macOS). The app never sees the button release.
    Handed,
    /// This platform or session can't do it, or it failed. Nothing happened; keep the card
    /// in the app.
    Unsupported,
}

/// Where the drag reports the state of the drop target, so the pointer can say "copy here" or
/// "not here". Called from any thread.
pub type CursorSink = std::sync::Arc<dyn Fn(winit::window::CursorIcon) + Send + Sync>;

/// Starts an OS drag of `paths` from `window`, with `thumbnail` (a PNG file) as the drag image
/// where the platform shows one. Call while the left button is down.
pub fn start(
    window: &winit::window::Window,
    paths: &[PathBuf],
    thumbnail: Option<&Path>,
    cursor: &CursorSink,
) -> Outcome {
    if paths.is_empty() {
        return Outcome::Unsupported;
    }
    match backend::start(window, paths, thumbnail, cursor) {
        Ok(outcome) => outcome,
        Err(e) => {
            tracing::warn!("drag out: {e}");
            Outcome::Unsupported
        }
    }
}

/// True while a drag started by [`start`] wants [`window_event`]s.
pub fn running() -> bool {
    backend::running()
}

/// Feeds the drag with the window's pointer and key events: motion, the button release and
/// Escape. Only the X11 backend needs this; the others own the pointer themselves.
pub fn window_event(event: &winit::event::WindowEvent) {
    backend::window_event(event);
}
