//! Favorite scenes: moments of a video the user marked. They are not chapters (those are the
//! `bookmark` rows, see `bookmarks.rs`): they never split the seek bar and scene detection never
//! touches them.

use crate::{DbExt, Library, Result, ensure_media, finite, found, now, query_rows};
use rusqlite::params;
use vuna_core::{FavoriteScene, MediaId};

/// A favorite scene this close (seconds) to the time of a new one is the same moment.
const SAME_MOMENT: f64 = 1.0;

impl Library {
    /// The favorite scenes of `media`, sorted by time.
    pub fn favorite_scenes(&self, media: &MediaId) -> Result<Vec<FavoriteScene>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT id, time, title, note, created_at FROM favorite_scene
                 WHERE media = ?1 ORDER BY time, id",
            )
            .db()?;
        query_rows(&mut stmt, [media.as_str()], |row| {
            Ok(FavoriteScene {
                id: row.get(0)?,
                media: media.clone(),
                time: row.get(1)?,
                title: row.get(2)?,
                note: row.get(3)?,
                created_at: row.get(4)?,
            })
        })
    }

    /// Marks a moment as a favorite scene and returns it as stored. If one is already within a
    /// second of `time`, that one is returned and nothing is added. Fails if `time` is not
    /// finite or is negative.
    pub fn add_favorite_scene(
        &self,
        media: &MediaId,
        time: f64,
        title: Option<&str>,
    ) -> Result<FavoriteScene> {
        finite("time", time)?;
        let time = time.max(0.0);
        let now = now();
        self.write(|tx| {
            ensure_media(tx, media, now)?;
            if let Some(existing) = tx
                .prepare_cached(
                    "SELECT id, time, title, note, created_at FROM favorite_scene
                     WHERE media = ?1 AND abs(time - ?2) < ?3 ORDER BY abs(time - ?2) LIMIT 1",
                )
                .db()?
                .query_map(params![media.as_str(), time, SAME_MOMENT], |row| {
                    Ok(FavoriteScene {
                        id: row.get(0)?,
                        media: media.clone(),
                        time: row.get(1)?,
                        title: row.get(2)?,
                        note: row.get(3)?,
                        created_at: row.get(4)?,
                    })
                })
                .db()?
                .next()
            {
                return existing.db();
            }
            tx.execute(
                "INSERT INTO favorite_scene (media, time, title, created_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![media.as_str(), time, title, now],
            )
            .db()?;
            Ok(FavoriteScene {
                id: tx.last_insert_rowid(),
                media: media.clone(),
                time,
                title: title.map(str::to_owned),
                note: None,
                created_at: now,
            })
        })
    }

    /// Replaces both the title and the note: `None` clears the field. [`Error::NotFound`] if no
    /// favorite scene has this id.
    ///
    /// [`Error::NotFound`]: crate::Error::NotFound
    pub fn update_favorite_scene(
        &self,
        id: i64,
        title: Option<&str>,
        note: Option<&str>,
    ) -> Result<()> {
        let changed = self
            .lock()
            .execute(
                "UPDATE favorite_scene SET title = ?2, note = ?3 WHERE id = ?1",
                params![id, title, note],
            )
            .db()?;
        found(changed)
    }

    /// Unmarks a favorite scene. [`Error::NotFound`] if no favorite scene has this id.
    ///
    /// [`Error::NotFound`]: crate::Error::NotFound
    pub fn delete_favorite_scene(&self, id: i64) -> Result<()> {
        let changed = self
            .lock()
            .execute("DELETE FROM favorite_scene WHERE id = ?1", [id])
            .db()?;
        found(changed)
    }
}
