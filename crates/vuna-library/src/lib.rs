//! vuna's local database (SQLite): what the app remembers about each video, keyed by the
//! content fingerprint [`MediaId`] so it survives moves, renames and other computers.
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
//! - Media have a kind (`media.kind`, [`StoredKind`]): video, photo or audio. The plain queries
//!   (`history`, `search`, `favorites`, `playlists`, `playlist_items`, `recent_folders`) list
//!   videos only; each has a `*_kinds` twin that takes a [`StoredKinds`]. Photos are listed by
//!   folder from the `image_scan` table (see [`ImageMeta`]) and are identified by a provisional
//!   id until a worker fingerprints them (see [`Library::record_view_image`]). Audio (music and
//!   spoken audio) is listed from the `audio_scan` table (see [`AudioMeta`]) and never by the
//!   plain queries, nor by [`StoredKinds::ALL`], which is the visual kinds.
//! - Chapters are the `bookmark` rows (a historical name). They have a kind: `user` (added,
//!   moved or named by the user) or `scene` (found by scene detection and replaced wholesale by
//!   [`Library::replace_scene_bookmarks`]). Favorite scenes are a separate list
//!   ([`Library::favorite_scenes`]) that scene detection never touches.
//! - The play page's memo and tags (`notes`) are per media like the favorites; see
//!   [`Library::set_memo`] and [`Library::add_tag`]. Chapters read from a memo are
//!   `vuna_core::memo`'s job.

use paths::parent_dir;
use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, Params, Row, Statement, Transaction, TransactionBehavior, params};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use vuna_core::MediaId;

pub use audio::{
    Album, Artist, AudioEntry, AudioMeta, AudioScope, CONTENT_BY_TAGS, CONTENT_FAILED,
};
pub use duplicates::{
    CleanupPlan, FileCopy, FileInfo, Group as DuplicateGroup, GroupKind as DuplicateKind,
    MIN_CONTRAST, Outcome as CleanupOutcome, Phase, PhotoScan, PhotoSig, Progress, Refusal, Scan,
    ScanContext, Similarity, Throttle, Trasher, execute_cleanup, mtime_ns, plan_cleanup, same_file,
};

pub use favorite_scenes::SceneMedia;
pub use filter::{
    AddedWithin, Candidate, Facts, SearchFilter, SearchSort, WatchState, WatchStates, select,
};
pub use fingerprint::fingerprint;
pub use folders::FolderEntry;
pub use history::RemovedHistory;
pub use images::{ImageEntry, ImageFacts, ImageMeta, ImageOrder, PendingFingerprint};
pub use kinds::{StoredKind, StoredKinds};
pub use notes::{
    Memo, PlayFacts, RelatedTag, TAG_NAME_MAX, Tag, TagKindCounts, TagOverview, TaggedFile,
    note_fold, tag_key, tag_name, tag_query,
};
pub use playlists::Playlist;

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

/// Turns a `rusqlite` error into [`Error`]. Kept private (and not a `From` impl) so `rusqlite`
/// does not become part of the public API.
trait DbExt<T> {
    fn db(self) -> Result<T>;
}

impl<T> DbExt<T> for rusqlite::Result<T> {
    fn db(self) -> Result<T> {
        self.map_err(|e| Error::Db(e.to_string()))
    }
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
    /// Video or photo. Only the `*_kinds` queries can return a photo.
    pub kind: StoredKind,
}

/// How long a writer waits for another connection's lock before giving up.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// File name inside the data directory.
const DB_FILE: &str = "library.sqlite3";

/// Every media with a known path, joined to its most recently seen path (opened or
/// remembered); the columns [`known_media`] reads. `known_media_select!(watched)` keeps only
/// the watch history: media opened at least once since they last left the history, joined to
/// the most recently opened path. A macro so the queries can `concat!` their `WHERE` /
/// `ORDER BY` onto it.
macro_rules! known_media_select {
    () => {
        known_media_select!(kinds: "1")
    };
    (watched) => {
        known_media_select!(watched, kinds: "1")
    };
    // `$kinds` is a SQL condition on `m.kind` (see `by_kinds!`).
    (kinds: $kinds:literal) => {
        concat!(
            "SELECT m.id, m.title, m.duration, p.path, p.last_seen, m.thumb_time, m.kind
             FROM media m
             JOIN media_path p ON p.rowid = (
                 SELECT rowid FROM media_path WHERE media = m.id ORDER BY seq DESC LIMIT 1)
                 AND ",
            $kinds
        )
    };
    (watched, kinds: $kinds:literal) => {
        concat!(
            "SELECT m.id, m.title, m.duration, p.path, p.last_seen, m.thumb_time, m.kind
             FROM media m
             JOIN media_path p ON p.rowid = (
                 SELECT rowid FROM media_path WHERE media = m.id AND watched = 1
                 ORDER BY seq DESC LIMIT 1)
                 AND ",
            $kinds
        )
    };
}

/// Picks the `&'static str` of a query for a set of kinds. `$sql` names a local `macro_rules!`
/// that takes the SQL condition literal and builds the query with
/// `known_media_select!(.., kinds: $cond)`, so a prepared statement exists per distinct set and
/// no SQL is built at run time.
macro_rules! by_kinds {
    ($kinds:expr, $sql:ident) => {
        match $kinds.mask() {
            0 => $sql!("0"),
            1 => $sql!("m.kind = 0"),
            2 => $sql!("m.kind = 1"),
            3 => $sql!("m.kind IN (0, 1)"),
            4 => $sql!("m.kind = 2"),
            5 => $sql!("m.kind IN (0, 2)"),
            6 => $sql!("m.kind IN (1, 2)"),
            _ => $sql!("m.kind IN (0, 1, 2)"),
        }
    };
}

mod audio;
mod bookmarks;
mod duplicates;
mod favorite_scenes;
mod filter;
mod fingerprint;
mod folders;
mod history;
mod images;
mod kinds;
mod marks;
pub mod mixes;
mod notes;
mod paths;
mod playlists;
pub mod profile;
mod schema;

/// Thread-safe handle; cheap to share behind an `Arc`. Used from the UI thread and the MCP thread.
pub struct Library {
    conn: Mutex<Connection>,
}

impl Library {
    /// Opens (creating and migrating if needed) the database at `db_path`.
    pub fn open(db_path: &Path) -> Result<Self> {
        let mut conn = Connection::open(db_path).db()?;
        configure(&conn)?;
        schema::migrate(&mut conn)?;
        Ok(Library {
            conn: Mutex::new(conn),
        })
    }

    /// Opens the database in the OS data directory (`directories`), e.g.
    /// `~/.local/share/vuna/library.sqlite3`.
    pub fn open_default() -> Result<Self> {
        let profile = profile::profile().ok_or_else(|| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no home directory to put the library in",
            ))
        })?;
        let dir = profile.data;
        std::fs::create_dir_all(&dir)?;
        Self::open(&dir.join(DB_FILE))
    }

    /// Runs `f` in one immediate transaction (a write lock from the first statement, so two
    /// processes cannot interleave read-modify-write steps) and commits if it returns `Ok`.
    /// Dropping the transaction on `Err` rolls it back.
    fn write<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .db()?;
        let value = f(&tx)?;
        tx.commit().db()?;
        Ok(value)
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
    conn.busy_timeout(BUSY_TIMEOUT).db()?;
    let mode: String = conn
        .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))
        .db()?;
    if !mode.eq_ignore_ascii_case("wal") {
        // E.g. some network file systems. Still correct, only less concurrent.
        tracing::warn!(%mode, "library database is not in WAL mode");
    }
    conn.pragma_update(None, "foreign_keys", true).db()?;
    conn.pragma_update(None, "synchronous", "NORMAL").db()?;

    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    // vuna_contains(haystack, needle): the needle must already be lowercase. NULL never matches.
    conn.create_scalar_function("vuna_contains", 2, flags, |ctx| {
        let haystack: Option<String> = ctx.get(0)?;
        let needle: String = ctx.get(1)?;
        Ok(haystack.is_some_and(|h| h.to_lowercase().contains(&needle)))
    })
    .db()?;
    // vuna_folded_contains(haystack, needle): like vuna_contains, with the haystack's widths
    // folded as tag keys fold them (full-width ASCII, half-width katakana); the needle must
    // already be folded and lowercase (a `tag_key`). NULL never matches.
    conn.create_scalar_function("vuna_folded_contains", 2, flags, |ctx| {
        let haystack: Option<String> = ctx.get(0)?;
        let needle: String = ctx.get(1)?;
        Ok(haystack.is_some_and(|h| notes::note_fold(&h).contains(&needle)))
    })
    .db()?;
    // vuna_file_name(path): the last component of a stored path, per this OS's path rules.
    conn.create_scalar_function("vuna_file_name", 1, flags, |ctx| {
        let path: Option<String> = ctx.get(0)?;
        Ok(path.and_then(|p| {
            Path::new(&p)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        }))
    })
    .db()?;
    // vuna_parent_dir(path): the folder of a stored path (see `parent_dir`), NULL if none.
    conn.create_scalar_function("vuna_parent_dir", 1, flags, |ctx| {
        let path: Option<String> = ctx.get(0)?;
        Ok(path.as_deref().and_then(parent_dir))
    })
    .db()?;
    Ok(())
}

/// Runs a [`known_media_select!`] query.
fn known_media(stmt: &mut Statement<'_>, params: impl Params) -> Result<Vec<KnownMedia>> {
    let rows = query_rows(stmt, params, |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<f64>>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, Option<f64>>(5)?,
            row.get::<_, i64>(6)?,
        ))
    })?;
    rows.into_iter()
        .map(
            |(id, title, duration, path, last_opened, thumbnail_time, kind)| {
                Ok(KnownMedia {
                    media: parse_id(id)?,
                    path: PathBuf::from(path),
                    title,
                    duration,
                    last_opened,
                    thumbnail_time,
                    kind: StoredKind::from_id(kind).ok_or_else(|| {
                        Error::Db(format!("unknown media kind {kind} in database"))
                    })?,
                })
            },
        )
        .collect()
}

/// Runs a prepared query and maps every row.
fn query_rows<T>(
    stmt: &mut Statement<'_>,
    params: impl Params,
    map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    stmt.query_map(params, map)
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()
}

/// [`Error::NotFound`] if a statement that should have changed a row changed none.
fn found(changed: usize) -> Result<()> {
    if changed == 0 {
        Err(Error::NotFound)
    } else {
        Ok(())
    }
}

/// A count or offset as SQLite takes it.
fn sql_int(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Creates an untitled media row if `media` is unknown, so rows that reference it satisfy the
/// foreign key.
fn ensure_media(conn: &Connection, media: &MediaId, now: i64) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO media (id, first_seen) VALUES (?1, ?2)",
        params![media.as_str(), now],
    )
    .db()?;
    Ok(())
}

fn finite(what: &str, value: f64) -> Result<()> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(Error::InvalidInput(format!(
            "{what} must be a finite number, got {value}"
        )))
    }
}

fn parse_id(id: String) -> Result<MediaId> {
    id.parse()
        .map_err(|e| Error::Db(format!("corrupt media id in database: {e}")))
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod test_support;

#[cfg(test)]
mod tests;
