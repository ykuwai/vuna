//! vuna's local database (SQLite): what the app remembers about each video, keyed by the
//! content fingerprint [`MediaId`] so it survives moves, renames and other computers.
//!
//! The API below is the contract the app and the MCP server are built against. Implementations
//! must not change signatures without updating the callers.
//!
//! Storage conventions:
//! - Timestamps are unix seconds.
//! - Paths are stored as UTF-8 strings. A path that is not valid UTF-8 is converted lossily
//!   (invalid sequences become U+FFFD), so it is remembered but may not reopen as-is. Paths are
//!   stored as given: pass absolute, canonical paths so one file is not recorded under several
//!   spellings.
//! - Media rows are created on demand: saving a position, a bookmark or a favorite, or adding to
//!   a playlist, for a media that was never passed to [`Library::record_open`] creates an
//!   untitled media row without a path. Such media never appear in [`Library::search`],
//!   [`Library::favorites`] or [`Library::playlist_items`] until a path is known for them
//!   (opened, or remembered with [`Library::remember_path`]).
//! - A known path is either watched (the file was opened there: it is in the watch history) or
//!   only remembered (where a media that is in a playlist, the favorites or marked not
//!   interested lives). The history, `search("")` and the recent folders list only watched
//!   paths; favorites, playlists, the not-interested marks and non-empty searches use any known
//!   path. A media in neither the history nor a playlist nor the favorites, and not marked not
//!   interested, keeps no path.
//! - Bookmarks have a kind: `user` (added or renamed by the user) or `scene` (found by scene
//!   detection and replaced wholesale by [`Library::replace_scene_bookmarks`]).

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use vuna_core::{Bookmark, BookmarkKind, MediaId, PlaybackRecord};

mod duplicates;
mod filter;
pub mod fingerprint;
mod schema;

pub use duplicates::{
    CleanupPlan, FileCopy, FileInfo, Group as DuplicateGroup, Outcome as CleanupOutcome, Phase,
    Progress, Refusal, Scan, ScanContext, Throttle, Trasher, execute_cleanup, hash_file_now,
    keep_order, plan_cleanup, same_file, sort_groups,
};

pub use filter::{
    AddedWithin, Candidate, Facts, SearchFilter, SearchSort, WatchState, WatchStates, select,
};
pub use fingerprint::fingerprint;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database: {0}")]
    Db(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("not found")]
    NotFound,
    #[error("invalid input: {0}")]
    InvalidInput(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Kept private so `rusqlite` does not become part of the public API.
fn db(e: rusqlite::Error) -> Error {
    Error::Db(e.to_string())
}

/// A file vuna has seen, for search results.
#[derive(Debug, Clone, PartialEq)]
pub struct KnownMedia {
    pub media: MediaId,
    pub path: PathBuf,
    pub title: String,
    pub duration: Option<f64>,
    /// Unix seconds: when `path` was last opened, or, for a path that was only remembered
    /// ([`Library::remember_path`]), when it was remembered.
    pub last_opened: i64,
    /// Chosen thumbnail moment, if the user picked one.
    pub thumbnail_time: Option<f64>,
}

/// How long a writer waits for another connection's lock before giving up.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// File name inside the data directory.
const DB_FILE: &str = "library.sqlite3";

/// A folder shown on Home or in the sidebar.
#[derive(Debug, Clone, PartialEq)]
pub struct FolderEntry {
    pub path: PathBuf,
    /// Unix seconds: last video opened there (recent folders) or when it was added (saved).
    pub last_used: i64,
}

/// A user playlist. Items are media (by fingerprint), so they follow renames.
#[derive(Debug, Clone, PartialEq)]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    /// Number of items [`Library::playlist_items`] lists (media with a known path).
    pub count: usize,
    /// The first listed item, for a cover thumbnail.
    pub cover: Option<MediaId>,
    /// Unix seconds: creation, rename or last change of its items.
    pub updated_at: i64,
}

/// Every media with a known path, joined to its most recently seen path (opened or
/// remembered); the columns [`known_media`] reads. `known_media_select!(watched)` keeps only
/// the watch history: media opened at least once since they last left the history, joined to
/// the most recently opened path. A macro so the queries can `concat!` their `WHERE` /
/// `ORDER BY` onto it.
macro_rules! known_media_select {
    () => {
        "SELECT m.id, m.title, m.duration, p.path, p.last_seen, m.thumb_time
         FROM media m
         JOIN media_path p ON p.rowid = (
             SELECT rowid FROM media_path WHERE media = m.id ORDER BY seq DESC LIMIT 1)"
    };
    (watched) => {
        "SELECT m.id, m.title, m.duration, p.path, p.last_seen, m.thumb_time
         FROM media m
         JOIN media_path p ON p.rowid = (
             SELECT rowid FROM media_path WHERE media = m.id AND watched = 1
             ORDER BY seq DESC LIMIT 1)"
    };
}

/// Thread-safe handle; cheap to share behind an `Arc`. Used from the UI thread and the MCP thread.
pub struct Library {
    conn: Mutex<Connection>,
}

impl Library {
    /// Opens (creating and migrating if needed) the database at `db_path`.
    pub fn open(db_path: &Path) -> Result<Self> {
        let mut conn = Connection::open(db_path).map_err(db)?;
        configure(&conn)?;
        schema::migrate(&mut conn)?;
        Ok(Library {
            conn: Mutex::new(conn),
        })
    }

    /// Opens the database in the OS data directory (`directories`), e.g.
    /// `~/.local/share/vuna/library.sqlite3`.
    pub fn open_default() -> Result<Self> {
        let dirs = directories::ProjectDirs::from("", "", "vuna").ok_or_else(|| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no home directory to put the library in",
            ))
        })?;
        let dir = dirs.data_dir();
        std::fs::create_dir_all(dir)?;
        Self::open(&dir.join(DB_FILE))
    }

    /// Remembers that `path` holds `media` (a file can be known under several paths = duplicates).
    ///
    /// Marks `path` as the most recently opened one and puts the media in the watch history
    /// (a path that was only remembered becomes watched). `first_seen` is kept from the first
    /// call. An empty `title` or a `None` duration keeps what is already stored.
    pub fn record_open(
        &self,
        media: &MediaId,
        path: &Path,
        title: &str,
        duration: Option<f64>,
    ) -> Result<()> {
        let duration = duration.filter(|d| d.is_finite());
        let now = now();
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        tx.execute(
            "INSERT INTO media (id, title, duration, first_seen) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (id) DO UPDATE SET
                 title = CASE WHEN excluded.title <> '' THEN excluded.title ELSE media.title END,
                 duration = COALESCE(excluded.duration, media.duration)",
            params![media.as_str(), title, duration, now],
        )
        .map_err(db)?;
        tx.execute(
            "INSERT INTO media_path (media, path, last_seen, seq, watched)
             VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(seq), 0) + 1 FROM media_path), 1)
             ON CONFLICT (media, path) DO UPDATE SET
                 last_seen = excluded.last_seen,
                 seq = excluded.seq,
                 watched = 1",
            params![media.as_str(), path_to_db(path), now],
        )
        .map_err(db)?;
        tx.commit().map_err(db)
    }

    /// Remembers that `path` holds `media` without opening it: call it with adding a file to a
    /// playlist or the favorites, or marking it not interested, so they can find a video that
    /// was never played. The media does not enter the watch history.
    ///
    /// A path already known for `media` is left as it is (watched or not, same recency). A new
    /// one becomes the most recently seen path, which favorites and playlists show. Paths only
    /// remembered are forgotten again once the media is in neither a playlist nor the
    /// favorites and not marked not interested.
    pub fn remember_path(&self, media: &MediaId, path: &Path) -> Result<()> {
        let now = now();
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        ensure_media(&tx, media, now)?;
        tx.execute(
            "INSERT INTO media_path (media, path, last_seen, seq, watched)
             VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(seq), 0) + 1 FROM media_path), 0)
             ON CONFLICT (media, path) DO NOTHING",
            params![media.as_str(), path_to_db(path), now],
        )
        .map_err(db)?;
        tx.commit().map_err(db)
    }

    pub fn playback(&self, media: &MediaId) -> Result<Option<PlaybackRecord>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT position, duration, updated_at, play_count FROM playback WHERE media = ?1",
            [media.as_str()],
            |row| {
                Ok(PlaybackRecord {
                    media: media.clone(),
                    position: row.get(0)?,
                    duration: row.get(1)?,
                    updated_at: row.get(2)?,
                    play_count: u32::try_from(row.get::<_, i64>(3)?.max(0)).unwrap_or(u32::MAX),
                })
            },
        )
        .optional()
        .map_err(db)
    }

    /// Saves the current position. Increments `play_count` only when `new_session` is true.
    ///
    /// A `None` duration keeps the stored one. Fails if `position` is not finite.
    pub fn save_position(
        &self,
        media: &MediaId,
        position: f64,
        duration: Option<f64>,
        new_session: bool,
    ) -> Result<()> {
        finite("position", position)?;
        let duration = duration.filter(|d| d.is_finite());
        let now = now();
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        ensure_media(&tx, media, now)?;
        tx.execute(
            "INSERT INTO playback (media, position, duration, updated_at, play_count)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (media) DO UPDATE SET
                 position = excluded.position,
                 duration = COALESCE(excluded.duration, playback.duration),
                 updated_at = excluded.updated_at,
                 play_count = playback.play_count + excluded.play_count",
            params![
                media.as_str(),
                position,
                duration,
                now,
                i64::from(new_session)
            ],
        )
        .map_err(db)?;
        tx.commit().map_err(db)
    }

    /// Sorted by time.
    pub fn bookmarks(&self, media: &MediaId) -> Result<Vec<Bookmark>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT id, time, title, note, created_at, kind, favorite FROM bookmark
                 WHERE media = ?1 ORDER BY time, id",
            )
            .map_err(db)?;
        stmt.query_map([media.as_str()], |row| {
            Ok(Bookmark {
                id: row.get(0)?,
                media: media.clone(),
                time: row.get(1)?,
                title: row.get(2)?,
                note: row.get(3)?,
                created_at: row.get(4)?,
                kind: kind_from_db(5, &row.get::<_, String>(5)?)?,
                favorite: row.get(6)?,
            })
        })
        .map_err(db)?
        .collect::<rusqlite::Result<_>>()
        .map_err(db)
    }

    /// Adds a [`BookmarkKind::User`] bookmark and returns it as stored (with its id and
    /// `created_at`). Fails if `time` is not finite.
    pub fn add_bookmark(
        &self,
        media: &MediaId,
        time: f64,
        title: Option<&str>,
    ) -> Result<Bookmark> {
        self.add_bookmark_kind(media, time, title, BookmarkKind::User)
    }

    /// Stars or unstars a bookmark (the mark in the chapter list). [`Error::NotFound`] if no
    /// bookmark has this id.
    pub fn set_bookmark_favorite(&self, id: i64, favorite: bool) -> Result<()> {
        let changed = self
            .lock()
            .execute(
                "UPDATE bookmark SET favorite = ?2 WHERE id = ?1",
                params![id, favorite],
            )
            .map_err(db)?;
        if changed == 0 {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    /// Replaces both the title and the note: `None` clears the field. [`Error::NotFound`] if no
    /// bookmark has this id.
    ///
    /// Giving a [`BookmarkKind::Scene`] bookmark a non-blank title turns it into a
    /// [`BookmarkKind::User`] one, so re-running scene detection does not delete what the user
    /// named. A user bookmark never becomes a scene one.
    pub fn update_bookmark(&self, id: i64, title: Option<&str>, note: Option<&str>) -> Result<()> {
        let named = title.is_some_and(|t| !t.trim().is_empty());
        let conn = self.lock();
        let changed = conn
            .execute(
                "UPDATE bookmark SET
                     title = ?2,
                     note = ?3,
                     kind = CASE WHEN ?4 THEN 'user' ELSE kind END
                 WHERE id = ?1",
                params![id, title, note, named],
            )
            .map_err(db)?;
        if changed == 0 {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    /// [`Error::NotFound`] if no bookmark has this id.
    pub fn delete_bookmark(&self, id: i64) -> Result<()> {
        let conn = self.lock();
        let changed = conn
            .execute("DELETE FROM bookmark WHERE id = ?1", [id])
            .map_err(db)?;
        if changed == 0 {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    /// Idempotent in both directions.
    pub fn set_favorite(&self, media: &MediaId, favorite: bool) -> Result<()> {
        let now = now();
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        if favorite {
            ensure_media(&tx, media, now)?;
            tx.execute(
                "INSERT OR IGNORE INTO favorite (media, created_at) VALUES (?1, ?2)",
                params![media.as_str(), now],
            )
            .map_err(db)?;
        } else {
            tx.execute("DELETE FROM favorite WHERE media = ?1", [media.as_str()])
                .map_err(db)?;
            forget_unused_paths(&tx, Some(media))?;
        }
        tx.commit().map_err(db)
    }

    pub fn is_favorite(&self, media: &MediaId) -> Result<bool> {
        let conn = self.lock();
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM favorite WHERE media = ?1)",
            [media.as_str()],
            |row| row.get(0),
        )
        .map_err(db)
    }

    /// Flips the favorite flag and returns the new state.
    pub fn toggle_favorite(&self, media: &MediaId) -> Result<bool> {
        let now = now();
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        let removed = tx
            .execute("DELETE FROM favorite WHERE media = ?1", [media.as_str()])
            .map_err(db)?;
        if removed == 0 {
            ensure_media(&tx, media, now)?;
            tx.execute(
                "INSERT INTO favorite (media, created_at) VALUES (?1, ?2)",
                params![media.as_str(), now],
            )
            .map_err(db)?;
        } else {
            forget_unused_paths(&tx, Some(media))?;
        }
        tx.commit().map_err(db)?;
        Ok(removed == 0)
    }

    /// Marks `media` as "not interested" (D-034) or takes the mark away. Idempotent in both
    /// directions. Pair marking with [`Library::remember_path`], so the app can tell the file
    /// by its path in folder listings without fingerprinting every file.
    pub fn set_not_interested(&self, media: &MediaId, on: bool) -> Result<()> {
        let now = now();
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        if on {
            ensure_media(&tx, media, now)?;
            tx.execute(
                "INSERT OR IGNORE INTO not_interested (media, created_at) VALUES (?1, ?2)",
                params![media.as_str(), now],
            )
            .map_err(db)?;
        } else {
            tx.execute(
                "DELETE FROM not_interested WHERE media = ?1",
                [media.as_str()],
            )
            .map_err(db)?;
            forget_unused_paths(&tx, Some(media))?;
        }
        tx.commit().map_err(db)
    }

    pub fn is_not_interested(&self, media: &MediaId) -> Result<bool> {
        let conn = self.lock();
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM not_interested WHERE media = ?1)",
            [media.as_str()],
            |row| row.get(0),
        )
        .map_err(db)
    }

    /// Every media marked not interested, most recently marked first.
    pub fn not_interested(&self) -> Result<Vec<MediaId>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT media FROM not_interested ORDER BY created_at DESC, rowid DESC")
            .map_err(db)?;
        let ids: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .map_err(db)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db)?;
        ids.into_iter().map(parse_id).collect()
    }

    /// Every path (opened or remembered) of the media marked not interested: how a folder
    /// listing recognizes them without fingerprinting its files.
    pub fn not_interested_paths(&self) -> Result<Vec<PathBuf>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT p.path FROM media_path p
                 JOIN not_interested n ON n.media = p.media
                 ORDER BY p.seq DESC",
            )
            .map_err(db)?;
        stmt.query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))
            .map_err(db)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db)
    }

    /// Favorites, most recently favorited first, `limit` items starting at `offset`.
    /// `KnownMedia.path` is the most recently seen path, opened or remembered (see
    /// [`Library::remember_path`]); favorites without a known path are skipped. Removing a
    /// favorite from the watch history keeps it here.
    pub fn favorites(&self, limit: usize, offset: usize) -> Result<Vec<KnownMedia>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let offset = i64::try_from(offset).unwrap_or(i64::MAX);
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(concat!(
                known_media_select!(),
                "
                 JOIN favorite f ON f.media = m.id
                 ORDER BY f.created_at DESC, f.rowid DESC, m.id
                 LIMIT ?1 OFFSET ?2"
            ))
            .map_err(db)?;
        known_media(&mut stmt, params![limit, offset])
    }

    /// All playlists in the user's order (see [`Library::move_playlist`]); a new playlist
    /// starts at the top.
    pub fn playlists(&self) -> Result<Vec<Playlist>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT pl.id, pl.name, pl.updated_at,
                     (SELECT COUNT(*) FROM playlist_item i
                      WHERE i.playlist = pl.id
                        AND EXISTS (SELECT 1 FROM media_path p WHERE p.media = i.media)),
                     (SELECT i.media FROM playlist_item i
                      WHERE i.playlist = pl.id
                        AND EXISTS (SELECT 1 FROM media_path p WHERE p.media = i.media)
                      ORDER BY i.position, i.id LIMIT 1)
                 FROM playlist pl
                 ORDER BY pl.sort, pl.id DESC",
            )
            .map_err(db)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(db)?;
        rows.map(|row| {
            let (id, name, updated_at, count, cover) = row.map_err(db)?;
            Ok(Playlist {
                id,
                name,
                count: usize::try_from(count).unwrap_or(0),
                cover: cover.map(parse_id).transpose()?,
                updated_at,
            })
        })
        .collect()
    }

    /// Creates an empty playlist at the top of [`Library::playlists`] and returns its id. The
    /// name is trimmed; a blank one is [`Error::InvalidInput`].
    pub fn create_playlist(&self, name: &str) -> Result<i64> {
        let name = playlist_name(name)?;
        let conn = self.lock();
        conn.execute(
            "INSERT INTO playlist (name, created_at, updated_at, sort)
             VALUES (?1, ?2, ?2, (SELECT COALESCE(MIN(sort), 1) - 1 FROM playlist))",
            params![name, now()],
        )
        .map_err(db)?;
        Ok(conn.last_insert_rowid())
    }

    /// Moves playlist `id` to `new_index` in the list [`Library::playlists`] returns (past the
    /// end means last). Its `updated_at` is left alone: the order is not a change to the list.
    /// [`Error::NotFound`] if no playlist has this id.
    pub fn move_playlist(&self, id: i64, new_index: usize) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        let mut ids: Vec<i64> = {
            let mut stmt = tx
                .prepare_cached("SELECT id FROM playlist ORDER BY sort, id DESC")
                .map_err(db)?;
            stmt.query_map([], |row| row.get(0))
                .map_err(db)?
                .collect::<rusqlite::Result<_>>()
                .map_err(db)?
        };
        let from = ids.iter().position(|&p| p == id).ok_or(Error::NotFound)?;
        ids.remove(from);
        ids.insert(new_index.min(ids.len()), id);
        {
            let mut stmt = tx
                .prepare_cached("UPDATE playlist SET sort = ?2 WHERE id = ?1")
                .map_err(db)?;
            for (sort, p) in ids.iter().enumerate() {
                stmt.execute(params![p, sort as f64]).map_err(db)?;
            }
        }
        tx.commit().map_err(db)
    }

    /// Trimmed like [`Library::create_playlist`]'s. [`Error::NotFound`] if no playlist has
    /// this id.
    pub fn rename_playlist(&self, id: i64, name: &str) -> Result<()> {
        let name = playlist_name(name)?;
        let conn = self.lock();
        let changed = conn
            .execute(
                "UPDATE playlist SET name = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, name, now()],
            )
            .map_err(db)?;
        if changed == 0 {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    /// Deletes the playlist and its item list; the videos themselves are untouched.
    /// [`Error::NotFound`] if no playlist has this id.
    pub fn delete_playlist(&self, id: i64) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        let changed = tx
            .execute("DELETE FROM playlist WHERE id = ?1", [id])
            .map_err(db)?;
        if changed == 0 {
            return Err(Error::NotFound);
        }
        forget_unused_paths(&tx, None)?;
        tx.commit().map_err(db)
    }

    /// Appends `media` at the end. Already in the playlist: a no-op. [`Error::NotFound`] if no
    /// playlist has this id.
    pub fn add_to_playlist(&self, id: i64, media: &MediaId) -> Result<()> {
        let now = now();
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        playlist_exists(&tx, id)?;
        ensure_media(&tx, media, now)?;
        let added = tx
            .execute(
                "INSERT INTO playlist_item (playlist, media, position, added_at)
                 VALUES (?1, ?2,
                         (SELECT COALESCE(MAX(position), -1) + 1 FROM playlist_item
                          WHERE playlist = ?1),
                         ?3)
                 ON CONFLICT (playlist, media) DO NOTHING",
                params![id, media.as_str(), now],
            )
            .map_err(db)?;
        if added > 0 {
            touch_playlist(&tx, id, now)?;
        }
        tx.commit().map_err(db)
    }

    /// A media that is not in the playlist is not an error. [`Error::NotFound`] if no playlist
    /// has this id.
    pub fn remove_from_playlist(&self, id: i64, media: &MediaId) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        playlist_exists(&tx, id)?;
        let removed = tx
            .execute(
                "DELETE FROM playlist_item WHERE playlist = ?1 AND media = ?2",
                params![id, media.as_str()],
            )
            .map_err(db)?;
        if removed > 0 {
            touch_playlist(&tx, id, now())?;
            forget_unused_paths(&tx, Some(media))?;
        }
        tx.commit().map_err(db)
    }

    /// Moves `media` to `new_index` in the list [`Library::playlist_items`] returns (past the end
    /// means last). Items without a known path are kept and keep their place as far as possible.
    /// [`Error::NotFound`] if the playlist does not exist or does not contain `media`.
    pub fn move_in_playlist(&self, id: i64, media: &MediaId, new_index: usize) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        playlist_exists(&tx, id)?;
        // (media, listed by `playlist_items`) in the current order.
        let mut items: Vec<(String, bool)> = {
            let mut stmt = tx
                .prepare_cached(
                    "SELECT i.media, EXISTS (SELECT 1 FROM media_path p WHERE p.media = i.media)
                     FROM playlist_item i
                     WHERE i.playlist = ?1
                     ORDER BY i.position, i.id",
                )
                .map_err(db)?;
            stmt.query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(db)?
                .collect::<rusqlite::Result<_>>()
                .map_err(db)?
        };
        let from = items
            .iter()
            .position(|(m, _)| m == media.as_str())
            .ok_or(Error::NotFound)?;
        let item = items.remove(from);
        let listed: Vec<usize> = (0..items.len()).filter(|&i| items[i].1).collect();
        let to = match listed.get(new_index) {
            Some(&i) => i,
            None => listed.last().map_or(items.len(), |&i| i + 1),
        };
        items.insert(to, item);
        {
            let mut stmt = tx
                .prepare_cached(
                    "UPDATE playlist_item SET position = ?3 WHERE playlist = ?1 AND media = ?2",
                )
                .map_err(db)?;
            for (position, (m, _)) in items.iter().enumerate() {
                stmt.execute(params![id, m, position as f64]).map_err(db)?;
            }
        }
        touch_playlist(&tx, id, now())?;
        tx.commit().map_err(db)
    }

    /// The playlist's media in order, skipping media without a known path. `KnownMedia.path` is
    /// the most recently seen path, opened or remembered (see [`Library::remember_path`]), so a
    /// video added without being played is listed, and so is one removed from the watch
    /// history. [`Error::NotFound`] if no playlist has this id.
    pub fn playlist_items(&self, id: i64) -> Result<Vec<KnownMedia>> {
        let conn = self.lock();
        playlist_exists(&conn, id)?;
        let mut stmt = conn
            .prepare_cached(concat!(
                known_media_select!(),
                "
                 JOIN playlist_item i ON i.media = m.id
                 WHERE i.playlist = ?1
                 ORDER BY i.position, i.id"
            ))
            .map_err(db)?;
        known_media(&mut stmt, [id])
    }

    /// Ids of the playlists that contain `media`, ascending (checkmarks in "Add to playlist").
    pub fn playlists_containing(&self, media: &MediaId) -> Result<Vec<i64>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT playlist FROM playlist_item WHERE media = ?1 ORDER BY playlist")
            .map_err(db)?;
        stmt.query_map([media.as_str()], |row| row.get(0))
            .map_err(db)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db)
    }

    /// Case-insensitive search over file names, titles and bookmark titles/notes of known media:
    /// the watch history plus media that are only in a playlist or the favorites (a path was
    /// remembered for them, see [`Library::remember_path`]). Most recently seen first.
    ///
    /// "File name" is the last component of any path the media is known at (folders do not
    /// match). Case folding is Unicode lowercase. `KnownMedia.path` is the most recently seen
    /// path. An empty or blank query returns the watch history instead, like
    /// [`Library::history`].
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<KnownMedia>> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return self.history(limit, 0);
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(concat!(
                known_media_select!(),
                "
                 WHERE vuna_contains(m.title, ?1)
                    OR EXISTS (SELECT 1 FROM media_path q
                               WHERE q.media = m.id
                                 AND vuna_contains(vuna_file_name(q.path), ?1))
                    OR EXISTS (SELECT 1 FROM bookmark b
                               WHERE b.media = m.id
                                 AND (vuna_contains(b.title, ?1) OR vuna_contains(b.note, ?1)))
                 ORDER BY p.seq DESC, m.id
                 LIMIT ?2"
            ))
            .map_err(db)?;
        known_media(&mut stmt, params![needle, limit])
    }

    /// Adds a bookmark of the given kind (`add_bookmark` adds `BookmarkKind::User`) and returns
    /// it as stored. Fails if `time` is not finite.
    pub fn add_bookmark_kind(
        &self,
        media: &MediaId,
        time: f64,
        title: Option<&str>,
        kind: vuna_core::BookmarkKind,
    ) -> Result<Bookmark> {
        finite("time", time)?;
        let now = now();
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        ensure_media(&tx, media, now)?;
        let bookmark = insert_bookmark(&tx, media, time, title, kind, now)?;
        tx.commit().map_err(db)?;
        Ok(bookmark)
    }

    /// Replaces the `Scene` bookmarks of `media` with cuts at `times` (seconds, any order).
    /// User bookmarks and favorite scene bookmarks are untouched. Returns the new scene
    /// bookmarks sorted by time.
    ///
    /// Times that are not finite or negative are skipped; a time less than 0.25 s after the
    /// previous kept one, or that close to a favorite scene, is dropped. The new bookmarks have
    /// no title. All in one transaction: readers see either the old or the new set.
    pub fn replace_scene_bookmarks(&self, media: &MediaId, times: &[f64]) -> Result<Vec<Bookmark>> {
        let times = scene_times(times);
        let now = now();
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        ensure_media(&tx, media, now)?;
        tx.execute(
            "DELETE FROM bookmark WHERE media = ?1 AND kind = ?2 AND favorite = 0",
            params![media.as_str(), kind_to_db(BookmarkKind::Scene)],
        )
        .map_err(db)?;
        let favorites: Vec<f64> = tx
            .prepare("SELECT time FROM bookmark WHERE media = ?1 AND kind = ?2")
            .and_then(|mut stmt| {
                stmt.query_map(
                    params![media.as_str(), kind_to_db(BookmarkKind::Scene)],
                    |row| row.get(0),
                )?
                .collect()
            })
            .map_err(db)?;
        let bookmarks = times
            .into_iter()
            .filter(|t| {
                favorites
                    .iter()
                    .all(|f| (t - f).abs() >= SCENE_MERGE_WINDOW)
            })
            .map(|time| insert_bookmark(&tx, media, time, None, BookmarkKind::Scene, now))
            .collect::<Result<Vec<_>>>()?;
        tx.commit().map_err(db)?;
        Ok(bookmarks)
    }

    /// Records that scene detection ran to the end on `media` (it is offered once per video).
    pub fn set_scenes_scanned(&self, media: &MediaId) -> Result<()> {
        let now = now();
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        ensure_media(&tx, media, now)?;
        tx.execute(
            "UPDATE media SET scenes_scanned_at = ?2 WHERE id = ?1",
            params![media.as_str(), now],
        )
        .map_err(db)?;
        tx.commit().map_err(db)
    }

    /// Whether scene detection already ran to the end on `media` (false for unknown media).
    pub fn scenes_scanned(&self, media: &MediaId) -> Result<bool> {
        let conn = self.lock();
        conn.query_row(
            "SELECT scenes_scanned_at IS NOT NULL FROM media WHERE id = ?1",
            [media.as_str()],
            |row| row.get::<_, bool>(0),
        )
        .optional()
        .map(|v| v.unwrap_or(false))
        .map_err(db)
    }

    /// The moment the user picked as this video's thumbnail ("use this frame as thumbnail").
    ///
    /// `None` clears the choice. Fails if the time is not finite.
    pub fn set_thumbnail_time(&self, media: &MediaId, time: Option<f64>) -> Result<()> {
        if let Some(time) = time {
            finite("thumbnail time", time)?;
        }
        let now = now();
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        if time.is_some() {
            ensure_media(&tx, media, now)?;
        }
        tx.execute(
            "UPDATE media SET thumb_time = ?2 WHERE id = ?1",
            params![media.as_str(), time],
        )
        .map_err(db)?;
        tx.commit().map_err(db)
    }

    /// `None` if none was picked or the media is unknown.
    pub fn thumbnail_time(&self, media: &MediaId) -> Result<Option<f64>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT thumb_time FROM media WHERE id = ?1",
            [media.as_str()],
            |row| row.get::<_, Option<f64>>(0),
        )
        .optional()
        .map(Option::flatten)
        .map_err(db)
    }

    /// Removes `media` from the watch history: its resume position is forgotten and it
    /// disappears from [`Library::history`], `search("")`, the start screen and the recent
    /// folders. Its paths are forgotten too, unless it is in a playlist or the favorites or
    /// marked not interested: then they are kept as only remembered, so it stays listed there
    /// (and recognized). Bookmarks, favorites, playlist membership, the not-interested mark and
    /// the thumbnail choice are kept (they reappear if the file is opened again).
    ///
    /// Unknown media is not an error.
    pub fn remove_from_history(&self, media: &MediaId) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        tx.execute(
            "UPDATE media_path SET watched = 0 WHERE media = ?1",
            [media.as_str()],
        )
        .map_err(db)?;
        forget_unused_paths(&tx, Some(media))?;
        tx.execute("DELETE FROM playback WHERE media = ?1", [media.as_str()])
            .map_err(db)?;
        tx.commit().map_err(db)
    }

    /// Clears the whole watch history in one transaction: the same as
    /// [`Library::remove_from_history`] for every media in [`Library::history`]. The resume
    /// positions of media in the history go, and every path except those of media in a
    /// playlist or the favorites or marked not interested (kept as only remembered); bookmarks,
    /// favorites, playlist membership, not-interested marks, the thumbnail choice and saved or
    /// hidden folders are kept.
    pub fn clear_history(&self) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        // Before the rows change: only media in the history lose their position.
        tx.execute(
            "DELETE FROM playback
             WHERE media IN (SELECT media FROM media_path WHERE watched = 1)",
            [],
        )
        .map_err(db)?;
        tx.execute("UPDATE media_path SET watched = 0 WHERE watched = 1", [])
            .map_err(db)?;
        forget_unused_paths(&tx, None)?;
        tx.commit().map_err(db)
    }

    /// A file was renamed or moved inside vuna: update the known path (all media rows that
    /// referenced `old`). Missing rows are not an error.
    ///
    /// If a media already knows `new` as well, the two entries are merged, keeping the newer
    /// `last_seen` and recency of the two; the merged path is watched if either was.
    pub fn rename_path(&self, old: &Path, new: &Path) -> Result<()> {
        let (old, new) = (path_to_db(old), path_to_db(new));
        if old == new {
            return Ok(());
        }
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        // Media that know both paths: fold the old entry into the new one, then drop it.
        tx.execute(
            "UPDATE media_path AS n SET
                 last_seen = MAX(n.last_seen, o.last_seen),
                 seq = MAX(n.seq, o.seq),
                 watched = MAX(n.watched, o.watched)
             FROM media_path AS o
             WHERE n.path = ?2 AND o.path = ?1 AND o.media = n.media",
            params![old, new],
        )
        .map_err(db)?;
        tx.execute(
            "DELETE FROM media_path
             WHERE path = ?1
               AND EXISTS (SELECT 1 FROM media_path AS n
                           WHERE n.media = media_path.media AND n.path = ?2)",
            params![old, new],
        )
        .map_err(db)?;
        tx.execute(
            "UPDATE media_path SET path = ?2 WHERE path = ?1",
            params![old, new],
        )
        .map_err(db)?;
        // A renamed file keeps its place in its folder's custom order (D-060). A move to
        // another folder just leaves the old folder's order.
        match (parent_dir(&old), parent_dir(&new)) {
            (Some(a), Some(b)) if a == b => {
                tx.execute(
                    "UPDATE OR REPLACE folder_order SET path = ?3 WHERE folder = ?1 AND path = ?2",
                    params![a, old, new],
                )
                .map_err(db)?;
            }
            _ => {
                tx.execute("DELETE FROM folder_order WHERE path = ?1", [&old])
                    .map_err(db)?;
            }
        }
        tx.commit().map_err(db)
    }

    /// The order the user gave the videos of `dir` in the player's side panel, first to last
    /// (D-060). Empty when the folder is in its automatic order. Files removed or renamed
    /// outside vuna may still be listed; the caller matches them against the folder.
    pub fn folder_order(&self, dir: &Path) -> Result<Vec<PathBuf>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT path FROM folder_order WHERE folder = ?1 ORDER BY position")
            .map_err(db)?;
        stmt.query_map([dir_to_db(dir)], |row| row.get::<_, String>(0))
            .map_err(db)?
            .map(|r| r.map(PathBuf::from).map_err(db))
            .collect()
    }

    /// Remembers `order` as the order of `dir`'s videos, replacing any earlier one. An empty
    /// list forgets the order. Idempotent; a path listed twice keeps its first place.
    pub fn set_folder_order(&self, dir: &Path, order: &[PathBuf]) -> Result<()> {
        let folder = dir_to_db(dir);
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        tx.execute("DELETE FROM folder_order WHERE folder = ?1", [&folder])
            .map_err(db)?;
        {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO folder_order (folder, path, position)
                     VALUES (?1, ?2, ?3)",
                )
                .map_err(db)?;
            for (position, path) in order.iter().enumerate() {
                stmt.execute(params![folder, path_to_db(path), position as i64])
                    .map_err(db)?;
            }
        }
        tx.commit().map_err(db)
    }

    /// Watch history, most recently opened first, `limit` items starting at `offset`
    /// (the History page pages through it). Same items as `search("", ..)`. Media that were
    /// only remembered ([`Library::remember_path`]) are not in it; `KnownMedia.path` is the
    /// most recently opened path.
    pub fn history(&self, limit: usize, offset: usize) -> Result<Vec<KnownMedia>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let offset = i64::try_from(offset).unwrap_or(i64::MAX);
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(concat!(
                known_media_select!(watched),
                "
                 ORDER BY p.seq DESC, m.id
                 LIMIT ?1 OFFSET ?2"
            ))
            .map_err(db)?;
        known_media(&mut stmt, params![limit, offset])
    }

    /// Folders that recently held opened videos, most recent first, excluding hidden ones.
    /// A folder's time is the latest `last_seen` of any watched path inside it (direct children
    /// only); paths that were only remembered do not count.
    ///
    /// Folders come from the stored path strings with both `/` and `\` as separators, so Windows
    /// paths group the same way on every OS. A folder has no trailing separator unless it is a
    /// root (`/`, `C:\`). Equal times go to the folder something was opened in most recently.
    pub fn recent_folders(&self, limit: usize) -> Result<Vec<FolderEntry>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT dir, MAX(last_seen) AS used, MAX(seq) AS recency
                 FROM (SELECT vuna_parent_dir(path) AS dir, last_seen, seq FROM media_path
                       WHERE watched = 1)
                 WHERE dir IS NOT NULL
                 GROUP BY dir
                 HAVING dir NOT IN (SELECT path FROM hidden_folder)
                 ORDER BY used DESC, recency DESC, dir
                 LIMIT ?1",
            )
            .map_err(db)?;
        folder_entries(&mut stmt, [limit])
    }

    /// Hidden from Home with [`Library::hide_folder`].
    pub fn is_folder_hidden(&self, dir: &Path) -> Result<bool> {
        let conn = self.lock();
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM hidden_folder WHERE path = ?1)",
            [dir_to_db(dir)],
            |row| row.get(0),
        )
        .map_err(db)
    }

    /// Hides a folder from the recent-folders list (x on Home). Opening a video there later does
    /// not bring it back; `unhide_folder` does.
    ///
    /// Only that exact folder is hidden, not its subfolders; a trailing separator is ignored.
    /// Idempotent.
    pub fn hide_folder(&self, dir: &Path) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO hidden_folder (path, hidden_at) VALUES (?1, ?2)
             ON CONFLICT (path) DO NOTHING",
            params![dir_to_db(dir), now()],
        )
        .map_err(db)?;
        Ok(())
    }

    /// A folder that is not hidden is not an error.
    pub fn unhide_folder(&self, dir: &Path) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM hidden_folder WHERE path = ?1",
            [dir_to_db(dir)],
        )
        .map_err(db)?;
        Ok(())
    }

    /// Folders the user added with "Open folder" (the future sidebar channels), in add order.
    ///
    /// `FolderEntry.last_used` is the add time (0 for folders registered before schema v3).
    pub fn saved_folders(&self) -> Result<Vec<FolderEntry>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT path, created_at FROM channel ORDER BY sort, id")
            .map_err(db)?;
        folder_entries(&mut stmt, [])
    }

    /// Adds (or re-adds, which also unhides) a folder; returns it.
    ///
    /// Re-adding a saved folder keeps its place in the list, its add time and its name. The
    /// path is normalized like [`Library::hide_folder`]'s.
    pub fn save_folder(&self, dir: &Path) -> Result<FolderEntry> {
        let dir = dir_to_db(dir);
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        tx.execute(
            "INSERT INTO channel (path, name, sort, created_at)
             VALUES (?1, ?2, (SELECT COALESCE(MAX(sort), 0) + 1 FROM channel), ?3)
             ON CONFLICT (path) DO NOTHING",
            params![dir, dir_name(&dir), now()],
        )
        .map_err(db)?;
        tx.execute("DELETE FROM hidden_folder WHERE path = ?1", [&dir])
            .map_err(db)?;
        let last_used = tx
            .query_row(
                "SELECT created_at FROM channel WHERE path = ?1",
                [&dir],
                |row| row.get(0),
            )
            .map_err(db)?;
        tx.commit().map_err(db)?;
        Ok(FolderEntry {
            path: PathBuf::from(dir),
            last_used,
        })
    }

    /// Forgets recorded paths whose file now has a different size than the media recorded
    /// for it (the file was replaced, or the path was attached to the wrong media). Missing
    /// files are kept: the drive may just be disconnected. Returns how many were removed.
    /// Watched and only remembered paths alike. Only database rows are touched.
    pub fn prune_mismatched_paths(&self) -> Result<usize> {
        let rows: Vec<(String, String)> = {
            let conn = self.lock();
            let mut stmt = conn
                .prepare("SELECT media, path FROM media_path")
                .map_err(db)?;
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(db)?
                .collect::<rusqlite::Result<_>>()
                .map_err(db)?
        };
        // Files are checked without holding the lock (a slow drive shouldn't block the app).
        let wrong: Vec<(String, String)> = rows
            .into_iter()
            .filter(|(media, path)| {
                let Ok(id) = media.parse::<MediaId>() else {
                    return false;
                };
                std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() != id.size())
            })
            .collect();
        let conn = self.lock();
        for (media, path) in &wrong {
            conn.execute(
                "DELETE FROM media_path WHERE media = ?1 AND path = ?2",
                [media, path],
            )
            .map_err(db)?;
        }
        Ok(wrong.len())
    }

    /// A folder that is not saved is not an error. Only the entry goes; files are untouched.
    pub fn remove_saved_folder(&self, dir: &Path) -> Result<()> {
        let conn = self.lock();
        conn.execute("DELETE FROM channel WHERE path = ?1", [dir_to_db(dir)])
            .map_err(db)?;
        Ok(())
    }

    /// The playback speed remembered for videos in `dir` (D-044), or `None` for normal speed.
    /// The folder is normalized like [`Library::hide_folder`]'s.
    pub fn folder_speed(&self, dir: &Path) -> Result<Option<f64>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT speed FROM folder_speed WHERE path = ?1",
            [dir_to_db(dir)],
            |row| row.get(0),
        )
        .optional()
        .map_err(db)
    }

    /// Remembers `speed` for `dir`. Normal speed (1.0), or anything that is not a positive
    /// finite number, forgets it. Idempotent.
    pub fn set_folder_speed(&self, dir: &Path, speed: f64) -> Result<()> {
        let conn = self.lock();
        if !speed.is_finite() || speed <= 0.0 || (speed - 1.0).abs() < 1e-6 {
            conn.execute("DELETE FROM folder_speed WHERE path = ?1", [dir_to_db(dir)])
                .map_err(db)?;
        } else {
            conn.execute(
                "INSERT INTO folder_speed (path, speed, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (path) DO UPDATE SET
                     speed = excluded.speed, updated_at = excluded.updated_at",
                params![dir_to_db(dir), speed, now()],
            )
            .map_err(db)?;
        }
        Ok(())
    }

    /// Every path of the videos watched to the end, or nearly (at least `min_fraction` of their
    /// length), with the unix time the position was last saved. Newest first, at most `limit`
    /// rows. A video known at several paths appears once per path.
    pub fn finished_paths(&self, min_fraction: f64, limit: usize) -> Result<Vec<(PathBuf, i64)>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT p.path, b.updated_at
                 FROM playback b JOIN media_path p ON p.media = b.media
                 WHERE b.duration > 0 AND b.position >= ?1 * b.duration
                 ORDER BY b.updated_at DESC, p.seq DESC
                 LIMIT ?2",
            )
            .map_err(db)?;
        let rows = stmt
            .query_map(params![min_fraction, limit], |row| {
                Ok((PathBuf::from(row.get::<_, String>(0)?), row.get(1)?))
            })
            .map_err(db)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db)
    }

    /// Paths `media` is known at (opened or remembered), most recently seen first.
    pub fn paths(&self, media: &MediaId) -> Result<Vec<PathBuf>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT path FROM media_path WHERE media = ?1 ORDER BY seq DESC")
            .map_err(db)?;
        stmt.query_map([media.as_str()], |row| {
            row.get::<_, String>(0).map(PathBuf::from)
        })
        .map_err(db)?
        .collect::<rusqlite::Result<_>>()
        .map_err(db)
    }

    /// Every path the library knows a media at (opened or remembered), each once, in no
    /// particular order. The duplicate finder starts from these (D-069).
    pub fn known_paths(&self) -> Result<Vec<PathBuf>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT DISTINCT path FROM media_path")
            .map_err(db)?;
        stmt.query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))
            .map_err(db)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db)
    }

    /// A poisoned lock only means another thread panicked mid-call; SQLite rolls back any
    /// transaction that was left open when its `Transaction` was dropped, so the connection is
    /// still usable.
    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Per-connection settings and the SQL functions `search` uses.
fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(BUSY_TIMEOUT).map_err(db)?;
    let mode: String = conn
        .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))
        .map_err(db)?;
    if !mode.eq_ignore_ascii_case("wal") {
        // E.g. some network file systems. Still correct, only less concurrent.
        tracing::warn!(%mode, "library database is not in WAL mode");
    }
    conn.pragma_update(None, "foreign_keys", true).map_err(db)?;
    conn.pragma_update(None, "synchronous", "NORMAL")
        .map_err(db)?;

    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    // vuna_contains(haystack, needle): the needle must already be lowercase. NULL never matches.
    conn.create_scalar_function("vuna_contains", 2, flags, |ctx| {
        let haystack: Option<String> = ctx.get(0)?;
        let needle: String = ctx.get(1)?;
        Ok(haystack.is_some_and(|h| h.to_lowercase().contains(&needle)))
    })
    .map_err(db)?;
    // vuna_file_name(path): the last component of a stored path, per this OS's path rules.
    conn.create_scalar_function("vuna_file_name", 1, flags, |ctx| {
        let path: Option<String> = ctx.get(0)?;
        Ok(path.and_then(|p| {
            Path::new(&p)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        }))
    })
    .map_err(db)?;
    // vuna_parent_dir(path): the folder of a stored path (see `parent_dir`), NULL if none.
    conn.create_scalar_function("vuna_parent_dir", 1, flags, |ctx| {
        let path: Option<String> = ctx.get(0)?;
        Ok(path.as_deref().and_then(parent_dir))
    })
    .map_err(db)?;
    Ok(())
}

/// Runs a [`known_media_select!`] query.
fn known_media(
    stmt: &mut rusqlite::Statement<'_>,
    params: impl rusqlite::Params,
) -> Result<Vec<KnownMedia>> {
    let rows = stmt
        .query_map(params, |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<f64>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, Option<f64>>(5)?,
            ))
        })
        .map_err(db)?;
    rows.map(|row| {
        let (id, title, duration, path, last_opened, thumbnail_time) = row.map_err(db)?;
        Ok(KnownMedia {
            media: parse_id(id)?,
            path: PathBuf::from(path),
            title,
            duration,
            last_opened,
            thumbnail_time,
        })
    })
    .collect()
}

/// Runs a query whose first two columns are a folder path and a unix time.
fn folder_entries(
    stmt: &mut rusqlite::Statement<'_>,
    params: impl rusqlite::Params,
) -> Result<Vec<FolderEntry>> {
    stmt.query_map(params, |row| {
        Ok(FolderEntry {
            path: PathBuf::from(row.get::<_, String>(0)?),
            last_used: row.get(1)?,
        })
    })
    .map_err(db)?
    .collect::<rusqlite::Result<_>>()
    .map_err(db)
}

/// Both separators count on every OS, so a library holding Windows paths reads the same anywhere.
fn is_separator(c: char) -> bool {
    c == '/' || c == '\\'
}

/// The stored form of a folder: trailing separators removed, except that a root keeps one
/// (`/`, `\`, `C:\`, `\\?\C:\`). Nothing else changes (no case folding, no `..` resolution).
fn normalize_dir(dir: &str) -> String {
    let trimmed = dir.trim_end_matches(is_separator);
    if trimmed.len() == dir.len() {
        return dir.to_owned();
    }
    let last = trimmed.rsplit(is_separator).next().unwrap_or(trimmed);
    let drive = last.len() == 2 && last.ends_with(':') && last.as_bytes()[0].is_ascii_alphabetic();
    if trimmed.is_empty() || drive {
        // Keep the first removed separator (ASCII, so one byte).
        dir[..=trimmed.len()].to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// The folder holding a stored file path, normalized like [`normalize_dir`]; `None` for a bare
/// file name.
fn parent_dir(path: &str) -> Option<String> {
    let end = path.rfind(is_separator)?;
    Some(normalize_dir(&path[..=end]))
}

/// Display name of a normalized folder: its last component, or the whole path for `/`.
fn dir_name(dir: &str) -> String {
    match dir
        .trim_end_matches(is_separator)
        .rsplit(is_separator)
        .next()
    {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => dir.to_owned(),
    }
}

/// Lossy like [`path_to_db`], then [`normalize_dir`].
fn dir_to_db(dir: &Path) -> String {
    normalize_dir(&path_to_db(dir))
}

/// Scene cuts closer than this (seconds) to the previous kept cut are dropped.
const SCENE_MERGE_WINDOW: f64 = 0.25;

/// Sorted finite non-negative times, none closer than [`SCENE_MERGE_WINDOW`] to the previous.
fn scene_times(times: &[f64]) -> Vec<f64> {
    let mut sorted: Vec<f64> = times
        .iter()
        .copied()
        .filter(|t| t.is_finite() && *t >= 0.0)
        .collect();
    sorted.sort_by(f64::total_cmp);
    let mut kept: Vec<f64> = Vec::with_capacity(sorted.len());
    for time in sorted {
        if kept
            .last()
            .is_none_or(|last| time - last >= SCENE_MERGE_WINDOW)
        {
            kept.push(time);
        }
    }
    kept
}

/// The caller has checked `time` and ensured the media row.
fn insert_bookmark(
    conn: &Connection,
    media: &MediaId,
    time: f64,
    title: Option<&str>,
    kind: BookmarkKind,
    now: i64,
) -> Result<Bookmark> {
    conn.execute(
        "INSERT INTO bookmark (media, time, title, created_at, kind) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![media.as_str(), time, title, now, kind_to_db(kind)],
    )
    .map_err(db)?;
    Ok(Bookmark {
        id: conn.last_insert_rowid(),
        media: media.clone(),
        time,
        title: title.map(str::to_owned),
        note: None,
        created_at: now,
        kind,
        favorite: false,
    })
}

fn kind_to_db(kind: BookmarkKind) -> &'static str {
    match kind {
        BookmarkKind::User => "user",
        BookmarkKind::Scene => "scene",
    }
}

fn kind_from_db(column: usize, kind: &str) -> rusqlite::Result<BookmarkKind> {
    match kind {
        "user" => Ok(BookmarkKind::User),
        "scene" => Ok(BookmarkKind::Scene),
        other => Err(rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            format!("unknown bookmark kind {other:?}").into(),
        )),
    }
}

/// Creates an untitled media row if `media` is unknown, so rows that reference it satisfy the
/// foreign key.
fn ensure_media(conn: &Connection, media: &MediaId, now: i64) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO media (id, first_seen) VALUES (?1, ?2)",
        params![media.as_str(), now],
    )
    .map_err(db)?;
    Ok(())
}

/// Forgets the only remembered paths (`watched = 0`) of media that are now in neither a
/// playlist nor the favorites and not marked not interested: of `media`, or of every media
/// when `None`. Such a path was kept only so those lists could show (or recognize) the video.
fn forget_unused_paths(conn: &Connection, media: Option<&MediaId>) -> Result<()> {
    conn.execute(
        "DELETE FROM media_path
         WHERE watched = 0
           AND (?1 IS NULL OR media = ?1)
           AND NOT EXISTS (SELECT 1 FROM favorite f WHERE f.media = media_path.media)
           AND NOT EXISTS (SELECT 1 FROM playlist_item i WHERE i.media = media_path.media)
           AND NOT EXISTS (SELECT 1 FROM not_interested n WHERE n.media = media_path.media)",
        [media.map(MediaId::as_str)],
    )
    .map_err(db)?;
    Ok(())
}

/// [`Error::NotFound`] if no playlist has this id.
fn playlist_exists(conn: &Connection, id: i64) -> Result<()> {
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM playlist WHERE id = ?1)",
            [id],
            |row| row.get(0),
        )
        .map_err(db)?;
    if exists { Ok(()) } else { Err(Error::NotFound) }
}

/// Marks a playlist as just changed (`Playlist::updated_at`).
fn touch_playlist(conn: &Connection, id: i64, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE playlist SET updated_at = ?2 WHERE id = ?1",
        params![id, now],
    )
    .map_err(db)?;
    Ok(())
}

/// The trimmed name; [`Error::InvalidInput`] if it is blank.
fn playlist_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() {
        Err(Error::InvalidInput("playlist name is empty".to_owned()))
    } else {
        Ok(name)
    }
}

fn finite(what: &str, value: f64) -> Result<()> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(Error::Db(format!(
            "{what} must be a finite number, got {value}"
        )))
    }
}

fn parse_id(id: String) -> Result<MediaId> {
    id.parse()
        .map_err(|e| Error::Db(format!("corrupt media id in database: {e}")))
}

/// Lossy for paths that are not valid UTF-8; see the crate docs.
fn path_to_db(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests;
