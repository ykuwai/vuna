//! libmpv playback for vuna: a [`Player`] per video, a [`VideoRenderer`] that draws it with
//! OpenGL, and a [`Thumbnailer`] for seek-bar previews.

mod ffi;
mod frame;
mod mpv;
mod orientation;
mod pcm;
mod player;
mod probe;
mod render;
mod scene;
mod sw_core;
#[cfg(test)]
mod test_support;
mod thumbnail;

pub use frame::Frame;
pub use pcm::{PcmReader, sweep as sweep_pcm_pieces};
pub use player::{Composite, LoadFailure, OpenOptions, Player};
pub use probe::{VideoProbe, probe};
pub use render::{GetProcAddress, VideoRenderer};
pub use scene::{SceneDetector, SceneEvent};
pub use thumbnail::{Thumbnail, Thumbnailer};

/// Turns mpv's deinterlacer on for the video that is playing when its frames are flagged
/// interlaced, and never for other video (D-080).
///
/// mpv's `deinterlace` option is all or nothing: set to `yes` it filters every frame, flagged or
/// not, and it takes hardware decoding away, so vuna keeps it `no` and switches it per file from
/// the decoder's per frame flag (`video-frame-info/interlaced`). `VUNA_DEINTERLACE=no` (or `0`,
/// `off`) never switches it on, for comparing.
pub(crate) struct AutoDeinterlace {
    enabled: bool,
    on: bool,
}

impl AutoDeinterlace {
    pub(crate) fn new(enabled: bool) -> Self {
        Self { enabled, on: false }
    }

    /// Whether the environment allows it (`VUNA_DEINTERLACE` is not `no`, `0` or `off`).
    pub(crate) fn allowed_by_env() -> bool {
        !std::env::var("VUNA_DEINTERLACE")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "no" | "0" | "off"))
    }

    /// Whether the deinterlacer is on for the current file.
    pub(crate) fn is_on(&self) -> bool {
        self.on
    }

    /// A new file starts: back to the plain path. Returns true if the option changed.
    pub(crate) fn file_started(&mut self, mpv: &crate::mpv::Mpv) -> bool {
        self.set(mpv, false)
    }

    /// A frame is up: switches on when it is flagged interlaced. Stays on for the rest of the
    /// file, since the filter's own output is no longer flagged. Returns true if the option
    /// changed.
    pub(crate) fn frame_shown(&mut self, mpv: &crate::mpv::Mpv) -> bool {
        if !self.enabled || self.on {
            return false;
        }
        let interlaced = mpv
            .get_property::<bool>("video-frame-info/interlaced")
            .unwrap_or(false);
        interlaced && self.set(mpv, true)
    }

    fn set(&mut self, mpv: &crate::mpv::Mpv, on: bool) -> bool {
        if self.on == on {
            return false;
        }
        match mpv.set_property("deinterlace", if on { "yes" } else { "no" }) {
            Ok(()) => {
                self.on = on;
                true
            }
            Err(e) => {
                tracing::debug!("mpv deinterlace not switched: {e}");
                false
            }
        }
    }
}

/// Locks `m`, taking a poisoned mutex's data as it is (nothing here is left half-updated).
pub(crate) fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("mpv: {0}")]
    Mpv(#[from] crate::mpv::Error),
    #[error("{0}")]
    Other(String),
}
