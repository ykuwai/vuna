//! libmpv playback for vuna: a [`Player`] per video, a [`VideoRenderer`] that draws it with
//! OpenGL, and a [`Thumbnailer`] for seek-bar previews.

mod ffi;
mod frame;
mod player;
mod probe;
mod render;
pub mod scene;
mod sw_core;
pub mod thumbnail;

pub use frame::Frame;
pub use player::{OpenOptions, Player};
pub use probe::{VideoProbe, probe};
pub use render::{GetProcAddress, VideoRenderer};
pub use scene::{SceneDetector, SceneEvent};
pub use thumbnail::{Thumbnail, Thumbnailer};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("mpv: {0}")]
    Mpv(#[from] libmpv2::Error),
    #[error("{0}")]
    Other(String),
}
