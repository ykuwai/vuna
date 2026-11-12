//! The music side of vuna without a window (D-083): what an audio file's tags say
//! ([`tags::read`]), where its cover is when the file has none ([`cover::find_folder_cover`]),
//! its lyrics as LRC ([`lrc`]) and whether it is spoken audio that resumes
//! ([`spoken::is_spoken`], [`spoken::decide`]), also by listening to a few seconds of it when
//! the tags do not settle it ([`content`]); and, for the picture a song without a cover gets, its mood
//! ([`mood::Mood::from_tags`]) and its loudness as mpv reports it ([`level`],
//! [`mood::LevelSmoother`]). The lyrics of a song that has none come from LRCLIB ([`lrclib`]),
//! through a network the app hands in.
//!
//! Nothing here plays sound, touches the library or opens a window, so the app, the MCP server
//! and the tests can all use it. Reading tags never reads the audio itself: only the tag blocks
//! and the stream headers that give the duration.

pub mod content;
pub mod cover;
pub mod level;
pub mod lrc;
pub mod lrclib;
pub mod mood;
pub mod names;
pub mod spoken;
pub mod tags;

pub use lrc::Lyrics;
pub use tags::{AudioTags, Picture};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// The file is not an audio file this crate can read, or its tags are broken.
    #[error("tags: {0}")]
    Tags(String),
}

pub type Result<T> = std::result::Result<T, Error>;
