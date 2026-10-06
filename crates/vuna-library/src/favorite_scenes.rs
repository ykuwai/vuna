//! Favorite scenes: moments of a video the user marked. They are not chapters (those are the
//! `bookmark` rows, see `bookmarks.rs`): they never split the seek bar and scene detection never
//! touches them.

use crate::{
    DbExt, KnownMedia, Library, Result, ensure_media, finite, found, known_media, now, parse_id,
    query_rows,
};
use rusqlite::params;
use std::collections::HashMap;
use vuna_core::names::{explicit_title, stored_title};
use vuna_core::{FavoriteScene, MediaId};

/// A video that has favorite scenes, with where they are.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneMedia {
    pub known: KnownMedia,
    /// Seconds, sorted.
    pub times: Vec<f64>,
    /// When the newest of its scenes was marked.
    pub newest: i64,
}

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
                title: stored_title(row.get(2)?),
                note: row.get(3)?,
                created_at: row.get(4)?,
            })
        })
    }

    /// The videos that have favorite scenes, the one marked most recently first, each with its
    /// scenes' times. A video with no known path is left out.
    pub fn favorite_scene_media(&self, limit: usize) -> Result<Vec<SceneMedia>> {
        let order: Vec<(String, i64)> = {
            let conn = self.lock();
            let mut stmt = conn
                .prepare_cached(
                    "SELECT media, MAX(created_at) AS newest FROM favorite_scene
                     WHERE media IN (SELECT p.media FROM media_path p
                                     JOIN media m ON m.id = p.media WHERE m.kind = 0)
                     GROUP BY media ORDER BY newest DESC, MAX(id) DESC LIMIT ?1",
                )
                .db()?;
            query_rows(&mut stmt, [crate::sql_int(limit)], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
        };
        let mut out = Vec::new();
        for (id, newest) in order {
            let media = parse_id(id)?;
            let known = {
                let conn = self.lock();
                let mut stmt = conn
                    .prepare_cached(concat!(
                        known_media_select!(kinds: "m.kind = 0"),
                        " WHERE m.id = ?1"
                    ))
                    .db()?;
                known_media(&mut stmt, [media.as_str()])?.into_iter().next()
            };
            let Some(known) = known else { continue };
            let times = self
                .favorite_scenes(&media)?
                .iter()
                .map(|s| s.time)
                .collect();
            out.push(SceneMedia {
                known,
                times,
                newest,
            });
        }
        Ok(out)
    }

    /// When each favorite was marked.
    pub fn favorite_times(&self) -> Result<HashMap<MediaId, i64>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT media, created_at FROM favorite")
            .db()?;
        query_rows(&mut stmt, [], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?
        .into_iter()
        .map(|(id, at)| Ok((parse_id(id)?, at)))
        .collect()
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
        let title = title.and_then(explicit_title);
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
                        title: stored_title(row.get(2)?),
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
        let title = title.and_then(explicit_title);
        let changed = self
            .lock()
            .execute(
                "UPDATE favorite_scene SET title = ?2, note = ?3 WHERE id = ?1",
                params![id, title, note],
            )
            .db()?;
        found(changed)
    }

    /// Moves a favorite scene to `time` (seconds, never below 0). Fails if `time` is not finite;
    /// [`Error::NotFound`] if no favorite scene has this id. The caller checks that no other
    /// scene is at the new place.
    ///
    /// [`Error::NotFound`]: crate::Error::NotFound
    pub fn move_favorite_scene(&self, id: i64, time: f64) -> Result<()> {
        finite("time", time)?;
        let changed = self
            .lock()
            .execute(
                "UPDATE favorite_scene SET time = ?2 WHERE id = ?1",
                params![id, time.max(0.0)],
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
