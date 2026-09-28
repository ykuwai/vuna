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
//! - Media rows are created on demand: saving a position, a bookmark or a favorite for a media
//!   that was never passed to [`Library::record_open`] creates an untitled media row without a
//!   path. Such media never appear in [`Library::search`].

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use vuna_core::{Bookmark, MediaId, PlaybackRecord};

pub mod fingerprint;
mod schema;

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
    /// Unix seconds.
    pub last_opened: i64,
    /// Chosen thumbnail moment, if the user picked one.
    pub thumbnail_time: Option<f64>,
}

/// How long a writer waits for another connection's lock before giving up.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// File name inside the data directory.
const DB_FILE: &str = "library.sqlite3";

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
    /// Marks `path` as the most recently opened one. `first_seen` is kept from the first call.
    /// An empty `title` or a `None` duration keeps what is already stored.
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
            "INSERT INTO media_path (media, path, last_seen, seq)
             VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(seq), 0) + 1 FROM media_path))
             ON CONFLICT (media, path) DO UPDATE SET
                 last_seen = excluded.last_seen,
                 seq = excluded.seq",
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
                "SELECT id, time, title, note, created_at FROM bookmark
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
                kind: vuna_core::BookmarkKind::User,
            })
        })
        .map_err(db)?
        .collect::<rusqlite::Result<_>>()
        .map_err(db)
    }

    /// Adds a bookmark and returns it as stored (with its id and `created_at`). Fails if `time`
    /// is not finite.
    pub fn add_bookmark(
        &self,
        media: &MediaId,
        time: f64,
        title: Option<&str>,
    ) -> Result<Bookmark> {
        finite("time", time)?;
        let now = now();
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        ensure_media(&tx, media, now)?;
        tx.execute(
            "INSERT INTO bookmark (media, time, title, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![media.as_str(), time, title, now],
        )
        .map_err(db)?;
        let id = tx.last_insert_rowid();
        tx.commit().map_err(db)?;
        Ok(Bookmark {
            id,
            media: media.clone(),
            time,
            title: title.map(str::to_owned),
            note: None,
            created_at: now,
            kind: vuna_core::BookmarkKind::User,
        })
    }

    /// Replaces both the title and the note: `None` clears the field. [`Error::NotFound`] if no
    /// bookmark has this id.
    pub fn update_bookmark(&self, id: i64, title: Option<&str>, note: Option<&str>) -> Result<()> {
        let conn = self.lock();
        let changed = conn
            .execute(
                "UPDATE bookmark SET title = ?2, note = ?3 WHERE id = ?1",
                params![id, title, note],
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

    /// Case-insensitive search over file names, titles and bookmark titles/notes of known media.
    /// Most recently opened first.
    ///
    /// "File name" is the last component of any path the media was seen at (folders do not
    /// match). Case folding is Unicode lowercase. An empty or blank query returns the most
    /// recently opened media. `KnownMedia.path` is the most recently opened path.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<KnownMedia>> {
        let needle = query.trim().to_lowercase();
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT m.id, m.title, m.duration, p.path, p.last_seen
                 FROM media m
                 JOIN media_path p ON p.rowid = (
                     SELECT rowid FROM media_path WHERE media = m.id ORDER BY seq DESC LIMIT 1)
                 WHERE ?1 = ''
                    OR vuna_contains(m.title, ?1)
                    OR EXISTS (SELECT 1 FROM media_path q
                               WHERE q.media = m.id
                                 AND vuna_contains(vuna_file_name(q.path), ?1))
                    OR EXISTS (SELECT 1 FROM bookmark b
                               WHERE b.media = m.id
                                 AND (vuna_contains(b.title, ?1) OR vuna_contains(b.note, ?1)))
                 ORDER BY p.seq DESC
                 LIMIT ?2",
            )
            .map_err(db)?;
        let rows = stmt
            .query_map(params![needle, limit], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<f64>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })
            .map_err(db)?;
        rows.map(|row| {
            let (id, title, duration, path, last_opened) = row.map_err(db)?;
            Ok(KnownMedia {
                media: parse_id(id)?,
                path: PathBuf::from(path),
                title,
                duration,
                last_opened,
                thumbnail_time: None,
            })
        })
        .collect()
    }

    /// Adds a bookmark of the given kind (`add_bookmark` adds `BookmarkKind::User`).
    pub fn add_bookmark_kind(
        &self,
        _media: &MediaId,
        _time: f64,
        _title: Option<&str>,
        _kind: vuna_core::BookmarkKind,
    ) -> Result<Bookmark> {
        todo!("schema v2")
    }

    /// Replaces all `Scene` bookmarks of `media` with cuts at `times` (seconds, any order).
    /// User bookmarks are untouched. Returns the new scene bookmarks sorted by time.
    pub fn replace_scene_bookmarks(
        &self,
        _media: &MediaId,
        _times: &[f64],
    ) -> Result<Vec<Bookmark>> {
        todo!("schema v2")
    }

    /// The moment the user picked as this video's thumbnail ("use this frame as thumbnail").
    pub fn set_thumbnail_time(&self, _media: &MediaId, _time: Option<f64>) -> Result<()> {
        todo!("schema v2")
    }

    pub fn thumbnail_time(&self, _media: &MediaId) -> Result<Option<f64>> {
        todo!("schema v2")
    }

    /// Removes `media` from the watch history: its paths and resume position are forgotten, so
    /// it disappears from `search` / the start screen. Bookmarks, favorites and the thumbnail
    /// choice are kept (they reappear if the file is opened again).
    pub fn remove_from_history(&self, _media: &MediaId) -> Result<()> {
        todo!("schema v2")
    }

    /// A file was renamed or moved inside vuna: update the known path (all media rows that
    /// referenced `old`). Missing rows are not an error.
    pub fn rename_path(&self, _old: &Path, _new: &Path) -> Result<()> {
        todo!("schema v2")
    }

    /// Paths `media` has been seen at, most recent first.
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
    Ok(())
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
