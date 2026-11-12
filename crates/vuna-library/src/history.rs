//! What was watched: the history, resume positions, thumbnails and search.

use crate::paths::path_to_db;
use crate::paths::{forget_unused_paths, forget_unused_visual_paths};
use crate::{
    DbExt, KnownMedia, Library, Result, StoredKind, StoredKinds, ensure_media, finite, known_media,
    now, parse_id, query_rows, sql_int,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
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
        self.record_open_as(media, path, title, duration, None, true)
    }

    /// [`Library::record_open`] without the history: the title and duration are stored and the
    /// path remembered, but a media that was not watched stays out of the history, and one that
    /// was keeps its place. The app uses it until a video has been played long enough.
    pub fn remember_details(
        &self,
        media: &MediaId,
        path: &Path,
        title: &str,
        duration: Option<f64>,
    ) -> Result<()> {
        self.record_open_as(media, path, title, duration, None, false)
    }

    /// [`Library::remember_details`] for a media of a given kind: a new row gets `kind`, and an
    /// existing one is changed to it. The app calls it when a song is opened, so the file never
    /// becomes a video row (`remember_details` makes a new row a video).
    pub fn remember_details_kind(
        &self,
        kind: StoredKind,
        media: &MediaId,
        path: &Path,
        title: &str,
        duration: Option<f64>,
    ) -> Result<()> {
        self.record_open_as(media, path, title, duration, Some(kind), false)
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
        self.record_open_as(media, path, title, duration, Some(kind), true)
    }

    /// `kind` of `None` leaves an existing row's kind alone and makes a new row a video.
    fn record_open_as(
        &self,
        media: &MediaId,
        path: &Path,
        title: &str,
        duration: Option<f64>,
        kind: Option<StoredKind>,
        watched: bool,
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
                 VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(seq), 0) + 1 FROM media_path), ?4)
                 ON CONFLICT (media, path) DO UPDATE SET
                     last_seen = excluded.last_seen,
                     seq = CASE WHEN ?4 = 1 THEN excluded.seq ELSE media_path.seq END,
                     watched = MAX(media_path.watched, ?4)",
                params![media.as_str(), path_to_db(path), now, watched],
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
        self.write(|tx| remember_in(tx, media, path, kind, now))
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
                                 AND (vuna_contains(b.title, ?1) OR vuna_contains(b.note, ?1)))
                    OR EXISTS (SELECT 1 FROM favorite_scene f
                               WHERE f.media = m.id
                                 AND (vuna_contains(f.title, ?1) OR vuna_contains(f.note, ?1))))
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

    /// Which of `paths` are in the watch history, and the media each is watched as (a path
    /// holds more than one media only if the file was replaced). Nothing is read from disk: a
    /// path is in the history when a media was opened there since it last left the history.
    pub fn history_media_at(&self, paths: &[PathBuf]) -> Result<Vec<(PathBuf, MediaId)>> {
        let conn = self.lock();
        watched_media_at(&conn, paths)
    }

    /// [`Library::remove_from_history`] for many media in one transaction. Media that are not
    /// in the history are left alone (their resume position stays). What went is returned, so
    /// [`Library::restore_history`] can bring it back.
    pub fn remove_many_from_history(&self, media: &[MediaId]) -> Result<RemovedHistory> {
        self.write(|tx| remove_watched(tx, media))
    }

    /// [`Library::remove_many_from_history`] for the media opened at `paths`, found and removed
    /// in the same transaction (a card of a listing knows its path, not always its media).
    /// Every path of such a media leaves the history, as with the x on a card.
    pub fn remove_paths_from_history(&self, paths: &[PathBuf]) -> Result<RemovedHistory> {
        self.write(|tx| {
            let media: Vec<MediaId> = watched_media_at(tx, paths)?
                .into_iter()
                .map(|(_, m)| m)
                .collect();
            remove_watched(tx, &media)
        })
    }

    /// Puts back what a removal took, as it was: the paths with their recency (so the history
    /// order is the old one) and the resume position. A media opened again since keeps its newer
    /// recency and its newer position. Returns how many media came back into the history.
    pub fn restore_history(&self, removed: &RemovedHistory) -> Result<usize> {
        let now = now();
        self.write(|tx| {
            let mut back = 0;
            for m in &removed.media {
                ensure_media(tx, &m.media, now)?;
                let mut watched = false;
                for p in &m.paths {
                    tx.execute(
                        "INSERT INTO media_path (media, path, last_seen, seq, watched)
                         VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT (media, path) DO UPDATE SET
                             last_seen = MAX(media_path.last_seen, excluded.last_seen),
                             seq = MAX(media_path.seq, excluded.seq),
                             watched = MAX(media_path.watched, excluded.watched)",
                        params![
                            m.media.as_str(),
                            p.path,
                            p.last_seen,
                            p.seq,
                            i64::from(p.watched)
                        ],
                    )
                    .db()?;
                    watched |= p.watched;
                }
                if let Some(rec) = &m.playback {
                    tx.execute(
                        "INSERT OR IGNORE INTO playback
                             (media, position, duration, updated_at, play_count)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![
                            m.media.as_str(),
                            rec.position,
                            rec.duration,
                            rec.updated_at,
                            i64::from(rec.play_count)
                        ],
                    )
                    .db()?;
                }
                back += usize::from(watched);
            }
            Ok(back)
        })
    }

    /// Clears the whole watch history in one transaction: the same as
    /// [`Library::remove_from_history`] for every media of a visual kind in the history
    /// ([`Library::history_kinds`] with [`StoredKinds::ALL`]: the videos the History page lists,
    /// and the photos viewed). The resume positions of those media go, and every path of them
    /// except those of media in a playlist or the favorites or marked not interested (kept as
    /// only remembered); bookmarks, favorites, playlist membership, not-interested marks, the
    /// thumbnail choice and saved or hidden folders are kept.
    ///
    /// Songs and spoken audio are not on that page and are left alone: an audiobook keeps the
    /// place it was left at (D-083).
    pub fn clear_history(&self) -> Result<()> {
        self.write(|tx| {
            // Before the rows change: only media in the history lose their position.
            tx.execute(
                "DELETE FROM playback
                 WHERE media IN (SELECT p.media FROM media_path p JOIN media m ON m.id = p.media
                                 WHERE p.watched = 1 AND m.kind IN (0, 1))",
                [],
            )
            .db()?;
            tx.execute(
                "UPDATE media_path SET watched = 0
                 WHERE watched = 1 AND media IN (SELECT id FROM media WHERE kind IN (0, 1))",
                [],
            )
            .db()?;
            forget_unused_visual_paths(tx)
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
                 JOIN media m ON m.id = b.media
                 WHERE m.kind = 0 AND b.duration > 0 AND b.position >= ?1 * b.duration
                 ORDER BY b.updated_at DESC, p.seq DESC
                 LIMIT ?2",
            )
            .db()?;
        query_rows(&mut stmt, params![min_fraction, limit], |row| {
            Ok((PathBuf::from(row.get::<_, String>(0)?), row.get(1)?))
        })
    }
}

/// What [`Library::remove_many_from_history`] took out of the history, kept so that
/// [`Library::restore_history`] can put it back (the app offers "undo" for a few seconds).
#[derive(Clone, Debug, Default)]
pub struct RemovedHistory {
    media: Vec<RemovedMedia>,
}

#[derive(Clone, Debug)]
struct RemovedMedia {
    media: MediaId,
    paths: Vec<RemovedPath>,
    playback: Option<PlaybackRecord>,
}

#[derive(Clone, Debug)]
struct RemovedPath {
    path: String,
    last_seen: i64,
    seq: i64,
    watched: bool,
}

impl RemovedHistory {
    /// How many history entries (media) were removed.
    pub fn len(&self) -> usize {
        self.media.len()
    }

    pub fn is_empty(&self) -> bool {
        self.media.is_empty()
    }
}

/// How many paths go into one `IN (...)` list.
const PATH_CHUNK: usize = 400;

/// The watched `(path, media)` pairs among `paths`, in the order of `paths`.
fn watched_media_at(conn: &Connection, paths: &[PathBuf]) -> Result<Vec<(PathBuf, MediaId)>> {
    let mut found = Vec::new();
    for chunk in paths.chunks(PATH_CHUNK) {
        let marks = vec!["?"; chunk.len()].join(",");
        let mut stmt = conn
            .prepare(&format!(
                "SELECT path, media FROM media_path WHERE watched = 1 AND path IN ({marks})"
            ))
            .db()?;
        let keys: Vec<String> = chunk.iter().map(|p| path_to_db(p)).collect();
        let rows = query_rows(&mut stmt, rusqlite::params_from_iter(&keys), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut by_path: HashMap<String, Vec<String>> = HashMap::new();
        for (path, media) in rows {
            by_path.entry(path).or_default().push(media);
        }
        for (p, key) in chunk.iter().zip(&keys) {
            for media in by_path.remove(key).unwrap_or_default() {
                found.push((p.clone(), parse_id(media)?));
            }
        }
    }
    Ok(found)
}

/// The body of [`Library::remove_many_from_history`], inside a transaction.
fn remove_watched(conn: &Connection, media: &[MediaId]) -> Result<RemovedHistory> {
    let mut removed = RemovedHistory::default();
    let mut seen = HashSet::new();
    for m in media {
        if !seen.insert(m.clone()) {
            continue;
        }
        let paths: Vec<RemovedPath> = {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT path, last_seen, seq, watched FROM media_path WHERE media = ?1",
                )
                .db()?;
            query_rows(&mut stmt, [m.as_str()], |row| {
                Ok(RemovedPath {
                    path: row.get(0)?,
                    last_seen: row.get(1)?,
                    seq: row.get(2)?,
                    watched: row.get::<_, i64>(3)? != 0,
                })
            })?
        };
        if !paths.iter().any(|p| p.watched) {
            continue;
        }
        let playback = conn
            .query_row(
                "SELECT position, duration, updated_at, play_count FROM playback WHERE media = ?1",
                [m.as_str()],
                |row| {
                    Ok(PlaybackRecord {
                        media: m.clone(),
                        position: row.get(0)?,
                        duration: row.get(1)?,
                        updated_at: row.get(2)?,
                        play_count: u32::try_from(row.get::<_, i64>(3)?.max(0)).unwrap_or(u32::MAX),
                    })
                },
            )
            .optional()
            .db()?;
        // The same three statements as `remove_from_history`.
        conn.execute(
            "UPDATE media_path SET watched = 0 WHERE media = ?1",
            [m.as_str()],
        )
        .db()?;
        forget_unused_paths(conn, Some(m))?;
        conn.execute("DELETE FROM playback WHERE media = ?1", [m.as_str()])
            .db()?;
        removed.media.push(RemovedMedia {
            media: m.clone(),
            paths,
            playback,
        });
    }
    Ok(removed)
}

/// [`Library::remember_path_kind`] inside a transaction (`kind` of `None` leaves the kind of an
/// existing row alone and makes a new row a video).
pub(crate) fn remember_in(
    conn: &Connection,
    media: &MediaId,
    path: &Path,
    kind: Option<StoredKind>,
    now: i64,
) -> Result<()> {
    ensure_media(conn, media, now)?;
    if let Some(kind) = kind {
        conn.execute(
            "UPDATE media SET kind = ?2 WHERE id = ?1",
            params![media.as_str(), kind.id()],
        )
        .db()?;
    }
    conn.execute(
        "INSERT INTO media_path (media, path, last_seen, seq, watched)
         VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(seq), 0) + 1 FROM media_path), 0)
         ON CONFLICT (media, path) DO NOTHING",
        params![media.as_str(), path_to_db(path), now],
    )
    .db()?;
    Ok(())
}
