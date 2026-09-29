//! Platforms without a drag source (iOS, Android, wasm): the card stays in the app.

use std::path::{Path, PathBuf};

use slint::winit_030::winit;

use super::{CursorSink, Outcome};

pub fn start(
    _window: &winit::window::Window,
    _paths: &[PathBuf],
    _thumbnail: Option<&Path>,
    _cursor: &CursorSink,
) -> Result<Outcome, Box<dyn std::error::Error + Send + Sync>> {
    Ok(Outcome::Unsupported)
}

pub fn running() -> bool {
    false
}

pub fn window_event(_event: &winit::event::WindowEvent) {}
