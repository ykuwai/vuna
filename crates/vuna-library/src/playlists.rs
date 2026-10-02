//! Playlists: ordered lists of media by fingerprint.

use crate::paths::forget_unused_paths;
use crate::{
    DbExt, Error, KnownMedia, Library, Result, StoredKinds, ensure_media, found, known_media, now,
    parse_id, query_rows,
};
use rusqlite::{Connection, params};
use vuna_core::MediaId;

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

impl Library {
    /// All playlists in the user's order (see [`Library::move_playlist`]); a new playlist
    /// starts at the top. `count` and `cover` take the videos only (a playlist of photos, an
    /// album, is listed with count 0); [`Library::playlists_kinds`] counts other kinds too.
    pub fn playlists(&self) -> Result<Vec<Playlist>> {
        self.playlists_kinds(StoredKinds::VIDEO)
    }

    /// [`Library::playlists`] with `count` and `cover` over the items of the given kinds.
    pub fn playlists_kinds(&self, kinds: StoredKinds) -> Result<Vec<Playlist>> {
        macro_rules! sql {
            ($kinds:literal) => {
                concat!(
                    "SELECT pl.id, pl.name, pl.updated_at,
                     (SELECT COUNT(*) FROM playlist_item i JOIN media m ON m.id = i.media
                      WHERE i.playlist = pl.id AND ",
                    $kinds,
                    "
                        AND EXISTS (SELECT 1 FROM media_path p WHERE p.media = i.media)),
                     (SELECT i.media FROM playlist_item i JOIN media m ON m.id = i.media
                      WHERE i.playlist = pl.id AND ",
                    $kinds,
                    "
                        AND EXISTS (SELECT 1 FROM media_path p WHERE p.media = i.media)
                      ORDER BY i.position, i.id LIMIT 1)
                 FROM playlist pl
                 ORDER BY pl.sort, pl.id DESC"
                )
            };
        }
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(by_kinds!(kinds, sql)).db()?;
        let rows = query_rows(&mut stmt, [], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })?;
        rows.into_iter()
            .map(|(id, name, updated_at, count, cover)| {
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
        .db()?;
        Ok(conn.last_insert_rowid())
    }

    /// Moves playlist `id` to `new_index` in the list [`Library::playlists`] returns (past the
    /// end means last). Its `updated_at` is left alone: the order is not a change to the list.
    /// [`Error::NotFound`] if no playlist has this id.
    pub fn move_playlist(&self, id: i64, new_index: usize) -> Result<()> {
        self.write(|tx| {
            let mut ids: Vec<i64> = {
                let mut stmt = tx
                    .prepare_cached("SELECT id FROM playlist ORDER BY sort, id DESC")
                    .db()?;
                query_rows(&mut stmt, [], |row| row.get(0))?
            };
            let from = ids.iter().position(|&p| p == id).ok_or(Error::NotFound)?;
            ids.remove(from);
            ids.insert(new_index.min(ids.len()), id);
            let mut stmt = tx
                .prepare_cached("UPDATE playlist SET sort = ?2 WHERE id = ?1")
                .db()?;
            for (sort, p) in ids.iter().enumerate() {
                stmt.execute(params![p, sort as f64]).db()?;
            }
            Ok(())
        })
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
            .db()?;
        found(changed)
    }

    /// Deletes the playlist and its item list; the videos themselves are untouched.
    /// [`Error::NotFound`] if no playlist has this id.
    pub fn delete_playlist(&self, id: i64) -> Result<()> {
        self.write(|tx| {
            let changed = tx
                .execute("DELETE FROM playlist WHERE id = ?1", [id])
                .db()?;
            found(changed)?;
            forget_unused_paths(tx, None)
        })
    }

    /// Appends `media` at the end. Already in the playlist: a no-op. [`Error::NotFound`] if no
    /// playlist has this id.
    pub fn add_to_playlist(&self, id: i64, media: &MediaId) -> Result<()> {
        let now = now();
        self.write(|tx| {
            playlist_exists(tx, id)?;
            ensure_media(tx, media, now)?;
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
                .db()?;
            if added > 0 {
                touch_playlist(tx, id, now)?;
            }
            Ok(())
        })
    }

    /// Appends each of `media` at the end, in the order given, in one transaction, and returns
    /// how many were new. One already in the playlist (or given twice) stays where it is and is
    /// not counted. [`Error::NotFound`] if no playlist has this id (then nothing is added).
    pub fn add_many_to_playlist(&self, id: i64, media: &[MediaId]) -> Result<usize> {
        let now = now();
        self.write(|tx| {
            playlist_exists(tx, id)?;
            let mut added = 0;
            for m in media {
                ensure_media(tx, m, now)?;
                added += tx
                    .execute(
                        "INSERT INTO playlist_item (playlist, media, position, added_at)
                         VALUES (?1, ?2,
                                 (SELECT COALESCE(MAX(position), -1) + 1 FROM playlist_item
                                  WHERE playlist = ?1),
                                 ?3)
                         ON CONFLICT (playlist, media) DO NOTHING",
                        params![id, m.as_str(), now],
                    )
                    .db()?;
            }
            if added > 0 {
                touch_playlist(tx, id, now)?;
            }
            Ok(added)
        })
    }

    /// A media that is not in the playlist is not an error. [`Error::NotFound`] if no playlist
    /// has this id.
    pub fn remove_from_playlist(&self, id: i64, media: &MediaId) -> Result<()> {
        self.write(|tx| {
            playlist_exists(tx, id)?;
            let removed = tx
                .execute(
                    "DELETE FROM playlist_item WHERE playlist = ?1 AND media = ?2",
                    params![id, media.as_str()],
                )
                .db()?;
            if removed > 0 {
                touch_playlist(tx, id, now())?;
                forget_unused_paths(tx, Some(media))?;
            }
            Ok(())
        })
    }

    /// Moves `media` to `new_index` in the list [`Library::playlist_items`] returns (past the end
    /// means last). Items without a known path are kept and keep their place as far as possible.
    /// [`Error::NotFound`] if the playlist does not exist or does not contain `media`.
    pub fn move_in_playlist(&self, id: i64, media: &MediaId, new_index: usize) -> Result<()> {
        self.write(|tx| {
            playlist_exists(tx, id)?;
            // (media, listed by `playlist_items`) in the current order.
            let mut items: Vec<(String, bool)> = {
                let mut stmt = tx
                    .prepare_cached(
                        "SELECT i.media, EXISTS (SELECT 1 FROM media_path p WHERE p.media = i.media)
                         FROM playlist_item i
                         WHERE i.playlist = ?1
                         ORDER BY i.position, i.id",
                    )
                    .db()?;
                query_rows(&mut stmt, [id], |row| Ok((row.get(0)?, row.get(1)?)))?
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
                    .db()?;
                for (position, (m, _)) in items.iter().enumerate() {
                    stmt.execute(params![id, m, position as f64]).db()?;
                }
            }
            touch_playlist(tx, id, now())
        })
    }

    /// The playlist's media in order, skipping media without a known path. `KnownMedia.path` is
    /// the most recently seen path, opened or remembered (see [`Library::remember_path`]), so a
    /// video added without being played is listed, and so is one removed from the watch
    /// history. Videos only: a photo in the playlist (an album item) is skipped, see
    /// [`Library::playlist_items_kinds`]. [`Error::NotFound`] if no playlist has this id.
    pub fn playlist_items(&self, id: i64) -> Result<Vec<KnownMedia>> {
        self.playlist_items_kinds(id, StoredKinds::VIDEO)
    }

    /// [`Library::playlist_items`] over items of the given kinds, in the playlist's order (a
    /// mixed playlist keeps one order for all kinds; `KnownMedia.kind` tells them apart).
    pub fn playlist_items_kinds(&self, id: i64, kinds: StoredKinds) -> Result<Vec<KnownMedia>> {
        macro_rules! sql {
            ($kinds:literal) => {
                concat!(
                    known_media_select!(kinds: $kinds),
                    "
                 JOIN playlist_item i ON i.media = m.id
                 WHERE i.playlist = ?1
                 ORDER BY i.position, i.id"
                )
            };
        }
        let conn = self.lock();
        playlist_exists(&conn, id)?;
        let mut stmt = conn.prepare_cached(by_kinds!(kinds, sql)).db()?;
        known_media(&mut stmt, [id])
    }

    /// Ids of the playlists that contain `media`, ascending (checkmarks in "Add to playlist").
    pub fn playlists_containing(&self, media: &MediaId) -> Result<Vec<i64>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT playlist FROM playlist_item WHERE media = ?1 ORDER BY playlist")
            .db()?;
        query_rows(&mut stmt, [media.as_str()], |row| row.get(0))
    }
}

/// [`Error::NotFound`] if no playlist has this id.
fn playlist_exists(conn: &Connection, id: i64) -> Result<()> {
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM playlist WHERE id = ?1)",
            [id],
            |row| row.get(0),
        )
        .db()?;
    if exists { Ok(()) } else { Err(Error::NotFound) }
}

/// Marks a playlist as just changed (`Playlist::updated_at`).
fn touch_playlist(conn: &Connection, id: i64, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE playlist SET updated_at = ?2 WHERE id = ?1",
        params![id, now],
    )
    .db()?;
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
