//! vuna's local database (SQLite): what the app remembers about each video, keyed by the
//! content fingerprint [`MediaId`] so it survives moves, renames and other computers.
//!
//! The API below is the contract the app and the MCP server are built against. Implementations
//! must not change signatures without updating the callers.

use std::path::{Path, PathBuf};
use vuna_core::{Bookmark, MediaId, PlaybackRecord};

pub mod fingerprint;

pub use fingerprint::fingerprint;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database: {0}")]
    Db(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("not found")]
    NotFound,
}

pub type Result<T> = std::result::Result<T, Error>;

/// A file vuna has seen, for search results.
#[derive(Debug, Clone, PartialEq)]
pub struct KnownMedia {
    pub media: MediaId,
    pub path: PathBuf,
    pub title: String,
    pub duration: Option<f64>,
    /// Unix seconds.
    pub last_opened: i64,
}

/// Thread-safe handle; cheap to share behind an `Arc`. Used from the UI thread and the MCP thread.
pub struct Library {
    _private: (),
}

impl Library {
    /// Opens (creating and migrating if needed) the database at `db_path`.
    pub fn open(_db_path: &Path) -> Result<Self> {
        todo!()
    }

    /// Opens the database in the OS data directory (`directories`), e.g.
    /// `~/.local/share/vuna/library.sqlite3`.
    pub fn open_default() -> Result<Self> {
        todo!()
    }

    /// Remembers that `path` holds `media` (a file can be known under several paths = duplicates).
    pub fn record_open(
        &self,
        _media: &MediaId,
        _path: &Path,
        _title: &str,
        _duration: Option<f64>,
    ) -> Result<()> {
        todo!()
    }

    pub fn playback(&self, _media: &MediaId) -> Result<Option<PlaybackRecord>> {
        todo!()
    }

    /// Saves the current position. Increments `play_count` only when `new_session` is true.
    pub fn save_position(
        &self,
        _media: &MediaId,
        _position: f64,
        _duration: Option<f64>,
        _new_session: bool,
    ) -> Result<()> {
        todo!()
    }

    /// Sorted by time.
    pub fn bookmarks(&self, _media: &MediaId) -> Result<Vec<Bookmark>> {
        todo!()
    }

    pub fn add_bookmark(
        &self,
        _media: &MediaId,
        _time: f64,
        _title: Option<&str>,
    ) -> Result<Bookmark> {
        todo!()
    }

    pub fn update_bookmark(
        &self,
        _id: i64,
        _title: Option<&str>,
        _note: Option<&str>,
    ) -> Result<()> {
        todo!()
    }

    pub fn delete_bookmark(&self, _id: i64) -> Result<()> {
        todo!()
    }

    pub fn set_favorite(&self, _media: &MediaId, _favorite: bool) -> Result<()> {
        todo!()
    }

    pub fn is_favorite(&self, _media: &MediaId) -> Result<bool> {
        todo!()
    }

    /// Case-insensitive search over file names, titles and bookmark titles/notes of known media.
    /// Most recently opened first.
    pub fn search(&self, _query: &str, _limit: usize) -> Result<Vec<KnownMedia>> {
        todo!()
    }

    /// Paths `media` has been seen at, most recent first.
    pub fn paths(&self, _media: &MediaId) -> Result<Vec<PathBuf>> {
        todo!()
    }
}
