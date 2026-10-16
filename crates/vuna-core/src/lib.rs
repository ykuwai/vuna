//! Shared types for vuna: the commands every input source sends to the player,
//! the player state everyone reads, and content-based media identity.

pub mod appearance;
pub mod command;
pub mod features;
pub mod i18n;
pub mod kinds;
pub mod media;
pub mod names;
pub mod previous;
pub mod records;
pub mod seek;
pub mod seek_end;
pub mod state;
pub mod sync;
pub mod watched;

pub use appearance::{Accent, Theme};
pub use command::{PlayerCommand, TrackSelection};
pub use media::MediaId;
pub use previous::{PREVIOUS_AGAIN_WINDOW, PREVIOUS_RESTART_AFTER, PreviousMemo, PreviousPress};
pub use records::{Bookmark, BookmarkKind, FavoriteScene, PlaybackRecord, ResumeMode, ResumePlan, resume_position};
pub use seek::{Clock, SeekTarget};
pub use state::{
    AppStatus, BrowseKind, BrowseTabStatus, Chapter, ListKind, ListStatus, MediaInfo, PhotoStatus,
    PlayerState, SlideshowStatus, TabHost, TabId, TabStatus, Track, TrackKind, WindowId,
    WindowStatus,
};
