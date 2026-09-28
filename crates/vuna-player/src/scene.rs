//! Automatic scene-cut detection ("create chapters" for videos without chapters).
//! Runs on its own thread with its own silent mpv; results stream in as they are found.

use crate::Error;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub enum SceneEvent {
    /// A scene starts at this time (seconds). Emitted in increasing time order.
    Cut(f64),
    /// Fraction of the file scanned, 0..1.
    Progress(f32),
    /// Scan finished (also sent after an error, once).
    Done,
}

/// Scans a file for scene cuts. Dropping it cancels the scan.
pub struct SceneDetector {
    _private: (),
}

impl SceneDetector {
    /// Starts scanning immediately on a background thread; `on_event` runs on that thread.
    pub fn start(
        _path: &Path,
        _on_event: impl Fn(SceneEvent) + Send + 'static,
    ) -> Result<Self, Error> {
        todo!()
    }
}
