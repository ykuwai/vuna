//! The favorites and the "not interested" list (D-034).

use crate::paths::{forget_unused_paths, path_to_db};
use crate::{
    DbExt, KnownMedia, Library, Result, StoredKinds, ensure_media, known_media, now, parse_id,
    query_rows, sql_int,
};
use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};
use vuna_core::MediaId;

impl Library {
    /// Idempotent in both directions.
    pub fn set_favorite(&self, media: &MediaId, favorite: bool) -> Result<()> {
        let now = now();
        self.write(|tx| set_mark(tx, Mark::Favorite, media, favorite, now))
    }

    pub fn is_favorite(&self, media: &MediaId) -> Result<bool> {
        let conn = self.lock();
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM favorite WHERE media = ?1)",
            [media.as_str()],
            |row| row.get(0),
        )
        .db()
    }

    /// Flips the favorite flag and returns the new state.
    pub fn toggle_favorite(&self, media: &MediaId) -> Result<bool> {
        let now = now();
        self.write(|tx| {
            let on = !is_marked(tx, Mark::Favorite, media)?;
            set_mark(tx, Mark::Favorite, media, on, now)?;
            Ok(on)
        })
    }

    /// Every path (opened or remembered) of every favorite, of any kind: how a listing tells
    /// the starred files without fingerprinting them. The paths are as recorded (canonical).
    pub fn favorite_paths(&self) -> Result<Vec<PathBuf>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT p.path FROM media_path p
                 JOIN favorite f ON f.media = p.media
                 ORDER BY p.seq DESC",
            )
            .db()?;
        query_rows(&mut stmt, [], |row| {
            row.get::<_, String>(0).map(PathBuf::from)
        })
    }

    /// The favorites known at `path` (normally one), by id. Nothing is read from the file, so
    /// a photo can be unstarred without fingerprinting it.
    pub fn favorites_at(&self, path: &Path) -> Result<Vec<MediaId>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT f.media FROM favorite f
                 JOIN media_path p ON p.media = f.media
                 WHERE p.path = ?1
                 ORDER BY p.seq DESC",
            )
            .db()?;
        let ids: Vec<String> = query_rows(&mut stmt, [path_to_db(path)], |row| row.get(0))?;
        ids.into_iter().map(parse_id).collect()
    }

    /// The favorite photos with every path known for each, most recently starred first: the
    /// work list for finding a starred photo again after it was moved outside vuna.
    pub fn favorite_images(&self) -> Result<Vec<(MediaId, Vec<PathBuf>)>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT f.media, p.path FROM favorite f
                 JOIN media m ON m.id = f.media AND m.kind = 1
                 LEFT JOIN media_path p ON p.media = f.media
                 ORDER BY f.created_at DESC, f.rowid DESC, p.seq DESC",
            )
            .db()?;
        let rows: Vec<(String, Option<String>)> =
            query_rows(&mut stmt, [], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let mut out: Vec<(MediaId, Vec<PathBuf>)> = Vec::new();
        for (id, path) in rows {
            let id = parse_id(id)?;
            if out.last().is_none_or(|(last, _)| *last != id) {
                out.push((id, Vec::new()));
            }
            if let (Some(path), Some((_, paths))) = (path, out.last_mut()) {
                paths.push(PathBuf::from(path));
            }
        }
        Ok(out)
    }

    /// Marks `media` as "not interested" (D-034) or takes the mark away. Idempotent in both
    /// directions. Pair marking with [`Library::remember_path`], so the app can tell the file
    /// by its path in folder listings without fingerprinting every file.
    pub fn set_not_interested(&self, media: &MediaId, on: bool) -> Result<()> {
        let now = now();
        self.write(|tx| set_mark(tx, Mark::NotInterested, media, on, now))
    }

    pub fn is_not_interested(&self, media: &MediaId) -> Result<bool> {
        let conn = self.lock();
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM not_interested WHERE media = ?1)",
            [media.as_str()],
            |row| row.get(0),
        )
        .db()
    }

    /// Every media marked not interested, most recently marked first.
    pub fn not_interested(&self) -> Result<Vec<MediaId>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT media FROM not_interested ORDER BY created_at DESC, rowid DESC")
            .db()?;
        let ids: Vec<String> = query_rows(&mut stmt, [], |row| row.get(0))?;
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
            .db()?;
        query_rows(&mut stmt, [], |row| {
            row.get::<_, String>(0).map(PathBuf::from)
        })
    }

    /// Favorites, most recently favorited first, `limit` items starting at `offset`.
    /// `KnownMedia.path` is the most recently seen path, opened or remembered (see
    /// [`Library::remember_path`]); favorites without a known path are skipped. Removing a
    /// favorite from the watch history keeps it here.
    pub fn favorites(&self, limit: usize, offset: usize) -> Result<Vec<KnownMedia>> {
        self.favorites_kinds(StoredKinds::VIDEO, limit, offset)
    }

    /// [`Library::favorites`] over media of the given kinds only (`favorites` is
    /// `StoredKinds::VIDEO`). A photo is favorited like a video, through its media id (a
    /// provisional one works, see [`Library::record_view_image`]).
    pub fn favorites_kinds(
        &self,
        kinds: StoredKinds,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<KnownMedia>> {
        let (limit, offset) = (sql_int(limit), sql_int(offset));
        macro_rules! sql {
            ($kinds:literal) => {
                concat!(
                    known_media_select!(kinds: $kinds),
                    "
                 JOIN favorite f ON f.media = m.id
                 ORDER BY f.created_at DESC, f.rowid DESC, m.id
                 LIMIT ?1 OFFSET ?2"
                )
            };
        }
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(by_kinds!(kinds, sql)).db()?;
        known_media(&mut stmt, params![limit, offset])
    }
}

/// The lists a media can be put on by hand, one row per media.
#[derive(Clone, Copy)]
enum Mark {
    Favorite,
    NotInterested,
}

impl Mark {
    fn table(self) -> &'static str {
        match self {
            Mark::Favorite => "favorite",
            Mark::NotInterested => "not_interested",
        }
    }
}

fn is_marked(conn: &Connection, mark: Mark, media: &MediaId) -> Result<bool> {
    conn.query_row(
        &format!(
            "SELECT EXISTS (SELECT 1 FROM {} WHERE media = ?1)",
            mark.table()
        ),
        [media.as_str()],
        |row| row.get(0),
    )
    .db()
}

/// Puts `media` on the list, or takes it off (then forgets the paths nothing lists any more).
/// Idempotent in both directions.
fn set_mark(conn: &Connection, mark: Mark, media: &MediaId, on: bool, now: i64) -> Result<()> {
    let table = mark.table();
    if on {
        ensure_media(conn, media, now)?;
        conn.execute(
            &format!("INSERT OR IGNORE INTO {table} (media, created_at) VALUES (?1, ?2)"),
            params![media.as_str(), now],
        )
        .db()?;
    } else {
        conn.execute(
            &format!("DELETE FROM {table} WHERE media = ?1"),
            [media.as_str()],
        )
        .db()?;
        forget_unused_paths(conn, Some(media))?;
    }
    Ok(())
}
