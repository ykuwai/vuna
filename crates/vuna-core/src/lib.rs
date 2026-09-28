//! Shared types for vuna: the commands every input source sends to the player,
//! the player state everyone reads, and content-based media identity.

pub mod appearance;
pub mod command;
pub mod media;
pub mod seek;
pub mod state;

pub use appearance::{Accent, Theme};
pub use command::{PlayerCommand, TrackSelection};
pub use media::MediaId;
pub use seek::{Clock, SeekTarget};
pub use state::{Chapter, MediaInfo, PlayerState, Track, TrackKind};
