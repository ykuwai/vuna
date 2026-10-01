//! Bookmarks: the user's, and the scene cuts scene detection finds.

use crate::{DbExt, Library, Result, ensure_media, finite, found, now, query_rows};
use rusqlite::{Connection, OptionalExtension, params};
use vuna_core::{Bookmark, BookmarkKind, MediaId};

impl Library {
    /// Sorted by time.
    pub fn bookmarks(&self, media: &MediaId) -> Result<Vec<Bookmark>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT id, time, title, note, created_at, kind, favorite FROM bookmark
                 WHERE media = ?1 ORDER BY time, id",
            )
            .db()?;
        query_rows(&mut stmt, [media.as_str()], |row| {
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
            .db()?;
        found(changed)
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
            .db()?;
        found(changed)
    }

    /// [`Error::NotFound`] if no bookmark has this id.
    pub fn delete_bookmark(&self, id: i64) -> Result<()> {
        let conn = self.lock();
        let changed = conn
            .execute("DELETE FROM bookmark WHERE id = ?1", [id])
            .db()?;
        found(changed)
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
        self.write(|tx| {
            ensure_media(tx, media, now)?;
            insert_bookmark(tx, media, time, title, kind, now)
        })
    }

    /// Replaces the `Scene` bookmarks of `media` with cuts at `times` (seconds, any order).
    /// User bookmarks and favorite scene bookmarks are untouched (a scene bookmark the user
    /// names becomes a user bookmark, so renamed chapters survive too). Returns the new scene
    /// bookmarks sorted by time.
    ///
    /// Times that are not finite or negative are skipped; a time less than 0.25 s after the
    /// previous kept one, or that close to a favorite scene, is dropped. The new bookmarks have
    /// no title. All in one transaction: readers see either the old or the new set.
    pub fn replace_scene_bookmarks(&self, media: &MediaId, times: &[f64]) -> Result<Vec<Bookmark>> {
        let times = scene_times(times);
        let now = now();
        self.write(|tx| {
            ensure_media(tx, media, now)?;
            tx.execute(
                "DELETE FROM bookmark WHERE media = ?1 AND kind = ?2 AND favorite = 0",
                params![media.as_str(), kind_to_db(BookmarkKind::Scene)],
            )
            .db()?;
            // What is left of the scene bookmarks is the favorites.
            let favorites: Vec<f64> = {
                let mut stmt = tx
                    .prepare(
                        "SELECT time FROM bookmark WHERE media = ?1 AND kind = ?2 AND favorite = 1",
                    )
                    .db()?;
                query_rows(
                    &mut stmt,
                    params![media.as_str(), kind_to_db(BookmarkKind::Scene)],
                    |row| row.get(0),
                )?
            };
            times
                .into_iter()
                .filter(|t| {
                    favorites
                        .iter()
                        .all(|f| (t - f).abs() >= SCENE_MERGE_WINDOW)
                })
                .map(|time| insert_bookmark(tx, media, time, None, BookmarkKind::Scene, now))
                .collect()
        })
    }

    /// Records that scene detection ran to the end on `media` (it is offered once per video),
    /// with the current rules ([`SCENES_ALGORITHM`]).
    pub fn set_scenes_scanned(&self, media: &MediaId) -> Result<()> {
        let now = now();
        self.write(|tx| {
            ensure_media(tx, media, now)?;
            tx.execute(
                "UPDATE media SET scenes_scanned_at = ?2, scenes_algo = ?3 WHERE id = ?1",
                params![media.as_str(), now, SCENES_ALGORITHM],
            )
            .db()?;
            Ok(())
        })
    }

    /// Whether `media` was scanned by an older version of the scene detection than this one, so
    /// that its scene bookmarks are worth making again (D-093). False when never scanned.
    pub fn scenes_outdated(&self, media: &MediaId) -> Result<bool> {
        let conn = self.lock();
        conn.query_row(
            "SELECT scenes_scanned_at IS NOT NULL AND scenes_algo < ?2 FROM media WHERE id = ?1",
            params![media.as_str(), SCENES_ALGORITHM],
            |row| row.get::<_, bool>(0),
        )
        .optional()
        .map(|v| v.unwrap_or(false))
        .db()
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
        .db()
    }
}

/// The version of the scene detection's chapter rules that [`Library::set_scenes_scanned`]
/// records: 1 keeps only the distinct changes of scene (D-093). Raise it when the rules change
/// so much that earlier scans should be redone.
const SCENES_ALGORITHM: i64 = 1;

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
    .db()?;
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
