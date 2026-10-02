//! What was watched: the history, resume positions, thumbnails and search.

use crate::paths::forget_unused_paths;
use crate::paths::path_to_db;
use crate::{
    DbExt, KnownMedia, Library, Result, StoredKind, StoredKinds, ensure_media, finite, known_media,
    now, query_rows, sql_int,
};
use rusqlite::{OptionalExtension, params};
use std::path::{Path, PathBuf};
use vuna_core::{MediaId, PlaybackRecord};

impl Library {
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
        self.record_open_as(media, path, title, duration, None)
    }

    /// [`Library::record_open`] for a media of a given kind: a new row gets `kind`, and an
    /// existing one is changed to it (a row made by a favorite or a playlist before the path was
    /// known starts as a video). Photos are normally recorded with
    /// [`Library::record_view_image`] instead, which does not read the file; this one is for a
    /// photo whose real fingerprint is already known.
    pub fn record_open_kind(
        &self,
        kind: StoredKind,
        media: &MediaId,
        path: &Path,
        title: &str,
        duration: Option<f64>,
    ) -> Result<()> {
        self.record_open_as(media, path, title, duration, Some(kind))
    }

    /// `kind` of `None` leaves an existing row's kind alone and makes a new row a video.
    fn record_open_as(
        &self,
        media: &MediaId,
        path: &Path,
        title: &str,
        duration: Option<f64>,
        kind: Option<StoredKind>,
    ) -> Result<()> {
        let duration = duration.filter(|d| d.is_finite());
        let now = now();
        let kind = kind.map(StoredKind::id);
        self.write(|tx| {
            tx.execute(
                "INSERT INTO media (id, title, duration, first_seen, kind)
                 VALUES (?1, ?2, ?3, ?4, COALESCE(?5, 0))
                 ON CONFLICT (id) DO UPDATE SET
                     title = CASE WHEN excluded.title <> '' THEN excluded.title ELSE media.title END,
                     duration = COALESCE(excluded.duration, media.duration),
                     kind = COALESCE(?5, media.kind)",
                params![media.as_str(), title, duration, now, kind],
            )
            .db()?;
            tx.execute(
                "INSERT INTO media_path (media, path, last_seen, seq, watched)
                 VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(seq), 0) + 1 FROM media_path), 1)
                 ON CONFLICT (media, path) DO UPDATE SET
                     last_seen = excluded.last_seen,
                     seq = excluded.seq,
                     watched = 1",
                params![media.as_str(), path_to_db(path), now],
            )
            .db()?;
            Ok(())
        })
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
        self.remember_path_as(media, path, None)
    }

    /// [`Library::remember_path`] that also sets the media's kind.
    pub fn remember_path_kind(&self, kind: StoredKind, media: &MediaId, path: &Path) -> Result<()> {
        self.remember_path_as(media, path, Some(kind))
    }

    fn remember_path_as(
        &self,
        media: &MediaId,
        path: &Path,
        kind: Option<StoredKind>,
    ) -> Result<()> {
        let now = now();
        self.write(|tx| {
            ensure_media(tx, media, now)?;
            if let Some(kind) = kind {
                tx.execute(
                    "UPDATE media SET kind = ?2 WHERE id = ?1",
                    params![media.as_str(), kind.id()],
                )
                .db()?;
            }
            tx.execute(
                "INSERT INTO media_path (media, path, last_seen, seq, watched)
                 VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(seq), 0) + 1 FROM media_path), 0)
                 ON CONFLICT (media, path) DO NOTHING",
                params![media.as_str(), path_to_db(path), now],
            )
            .db()?;
            Ok(())
        })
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
        .db()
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
        self.write(|tx| {
            ensure_media(tx, media, now)?;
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
            .db()?;
            Ok(())
        })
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
        self.search_kinds(query, StoredKinds::VIDEO, limit)
    }

    /// [`Library::search`] over media of the given kinds only (`search` is
    /// `StoredKinds::VIDEO`). The empty query is [`Library::history_kinds`].
    pub fn search_kinds(
        &self,
        query: &str,
        kinds: StoredKinds,
        limit: usize,
    ) -> Result<Vec<KnownMedia>> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return self.history_kinds(kinds, limit, 0);
        }
        let limit = sql_int(limit);
        macro_rules! sql {
            ($kinds:literal) => {
                concat!(
                    known_media_select!(kinds: $kinds),
                    "
                 WHERE (vuna_contains(m.title, ?1)
                    OR EXISTS (SELECT 1 FROM media_path q
                               WHERE q.media = m.id
                                 AND vuna_contains(vuna_file_name(q.path), ?1))
                    OR EXISTS (SELECT 1 FROM bookmark b
                               WHERE b.media = m.id
                                 AND (vuna_contains(b.title, ?1) OR vuna_contains(b.note, ?1))))
                 ORDER BY p.seq DESC, m.id
                 LIMIT ?2"
                )
            };
        }
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(by_kinds!(kinds, sql)).db()?;
        known_media(&mut stmt, params![needle, limit])
    }

    /// The moment the user picked as this video's thumbnail ("use this frame as thumbnail").
    ///
    /// `None` clears the choice. Fails if the time is not finite.
    pub fn set_thumbnail_time(&self, media: &MediaId, time: Option<f64>) -> Result<()> {
        if let Some(time) = time {
            finite("thumbnail time", time)?;
        }
        let now = now();
        self.write(|tx| {
            if time.is_some() {
                ensure_media(tx, media, now)?;
            }
            tx.execute(
                "UPDATE media SET thumb_time = ?2 WHERE id = ?1",
                params![media.as_str(), time],
            )
            .db()?;
            Ok(())
        })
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
        .db()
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
        self.write(|tx| {
            tx.execute(
                "UPDATE media_path SET watched = 0 WHERE media = ?1",
                [media.as_str()],
            )
            .db()?;
            forget_unused_paths(tx, Some(media))?;
            tx.execute("DELETE FROM playback WHERE media = ?1", [media.as_str()])
                .db()?;
            Ok(())
        })
    }

    /// Clears the whole watch history in one transaction: the same as
    /// [`Library::remove_from_history`] for every media in [`Library::history`]. The resume
    /// positions of media in the history go, and every path except those of media in a
    /// playlist or the favorites or marked not interested (kept as only remembered); bookmarks,
    /// favorites, playlist membership, not-interested marks, the thumbnail choice and saved or
    /// hidden folders are kept.
    pub fn clear_history(&self) -> Result<()> {
        self.write(|tx| {
            // Before the rows change: only media in the history lose their position.
            tx.execute(
                "DELETE FROM playback
                 WHERE media IN (SELECT media FROM media_path WHERE watched = 1)",
                [],
            )
            .db()?;
            tx.execute("UPDATE media_path SET watched = 0 WHERE watched = 1", [])
                .db()?;
            forget_unused_paths(tx, None)
        })
    }

    /// Watch history, most recently opened first, `limit` items starting at `offset`
    /// (the History page pages through it). Same items as `search("", ..)`. Media that were
    /// only remembered ([`Library::remember_path`]) are not in it; `KnownMedia.path` is the
    /// most recently opened path.
    pub fn history(&self, limit: usize, offset: usize) -> Result<Vec<KnownMedia>> {
        self.history_kinds(StoredKinds::VIDEO, limit, offset)
    }

    /// [`Library::history`] over media of the given kinds only (`history` is
    /// `StoredKinds::VIDEO`). A photo enters the history with [`Library::record_view_image`].
    pub fn history_kinds(
        &self,
        kinds: StoredKinds,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<KnownMedia>> {
        let (limit, offset) = (sql_int(limit), sql_int(offset));
        macro_rules! sql {
            ($kinds:literal) => {
                concat!(
                    known_media_select!(watched, kinds: $kinds),
                    "
                 ORDER BY p.seq DESC, m.id
                 LIMIT ?1 OFFSET ?2"
                )
            };
        }
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(by_kinds!(kinds, sql)).db()?;
        known_media(&mut stmt, params![limit, offset])
    }

    /// Every path of the videos watched to the end, or nearly (at least `min_fraction` of their
    /// length), with the unix time the position was last saved. Newest first, at most `limit`
    /// rows. A video known at several paths appears once per path.
    pub fn finished_paths(&self, min_fraction: f64, limit: usize) -> Result<Vec<(PathBuf, i64)>> {
        let limit = sql_int(limit);
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT p.path, b.updated_at
                 FROM playback b JOIN media_path p ON p.media = b.media
                 WHERE b.duration > 0 AND b.position >= ?1 * b.duration
                 ORDER BY b.updated_at DESC, p.seq DESC
                 LIMIT ?2",
            )
            .db()?;
        query_rows(&mut stmt, params![min_fraction, limit], |row| {
            Ok((PathBuf::from(row.get::<_, String>(0)?), row.get(1)?))
        })
    }
}
