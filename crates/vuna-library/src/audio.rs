//! Music and spoken audio (D-083): the `audio_scan` table that lists songs, albums and artists
//! without reading the files.
//!
//! The library does not read tags and does not depend on `vuna-audio`. The app reads a file with
//! `vuna_audio::tags::read`, fills an [`AudioMeta`] and stores it with
//! [`Library::upsert_audio_scans`]. A row is valid only while `size` and `mtime_ns` match the
//! file: [`Library::audio_scan`] answers `None` otherwise, and [`Library::audio_in_folder`]
//! returns the size and time so the caller can compare them with its directory listing.
//!
//! Audio is a scope of its own. Nothing here creates a `media` row, so the plain queries and
//! [`crate::StoredKinds::ALL`] never list a song. The row carries the file's `v1` fingerprint
//! ([`AudioMeta::media`]): what a later page attaches to a song (its cover in the cache, its
//! position) is keyed by it.
//!
//! Albums and artists are grouped by the album artist, or the artist when there is none
//! ([`AudioEntry::group_artist`]). Spoken audio (podcasts, audiobooks) is listed apart from the
//! music: [`Library::songs`] takes which of the two, and albums and artists are music only.

use crate::paths::{dir_to_db, parent_dir, path_to_db};
use crate::{DbExt, Library, Result, now, parse_id, query_rows};
use rusqlite::{Connection, Row, params};
use std::path::{Path, PathBuf};
use vuna_core::MediaId;

/// What a scan of an audio file learned from its tags. Empty strings are stored as `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioMeta {
    /// The file's `v1` fingerprint.
    pub media: MediaId,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    /// 1-based, as the tags give them.
    pub track_no: Option<u32>,
    pub track_total: Option<u32>,
    pub disc_no: Option<u32>,
    pub disc_total: Option<u32>,
    pub year: Option<i32>,
    pub genre: Option<String>,
    /// Seconds.
    pub duration: Option<f64>,
    /// The file holds a picture (the app keeps a copy in its cache, keyed by `media`).
    pub has_embedded_cover: bool,
    /// The lyrics in the tags: plain text or synced LRC, as found.
    pub embedded_lyrics: Option<String>,
    /// A podcast or an audiobook: it resumes where it was left, music starts at 0.
    pub spoken: bool,
    /// What listening to the file found: `None` until the scan looked at it, then 0 unknown,
    /// 1 music, 2 speech, [`CONTENT_BY_TAGS`] (see `vuna_audio::content::Content`), or one of
    /// [`CONTENT_FAILED`] while it is to be listened to again.
    pub content: Option<u8>,
}

/// The `content` of a file whose tags settled whether it is spoken audio: it is not listened
/// to.
pub const CONTENT_BY_TAGS: u8 = 3;

/// The `content` of a file listening to which failed once, then twice (it did not decode, or
/// took too long: a sleeping disk, a busy machine). It is listened to again at the next passes
/// ([`Library::audio_unheard`]); a third failure makes it unknown (0) for good.
pub const CONTENT_FAILED: [u8; 2] = [4, 5];
// `audio_unheard` names them in its query.
const _: () = assert!(CONTENT_FAILED[0] == 4 && CONTENT_FAILED[1] == 5);

impl AudioMeta {
    /// A record with only the fingerprint, for a file whose tags say nothing.
    pub fn new(media: MediaId) -> Self {
        AudioMeta {
            media,
            title: None,
            artist: None,
            album: None,
            album_artist: None,
            track_no: None,
            track_total: None,
            disc_no: None,
            disc_total: None,
            year: None,
            genre: None,
            duration: None,
            has_embedded_cover: false,
            embedded_lyrics: None,
            spoken: false,
            content: None,
        }
    }

    /// What albums and artists are grouped by: the album artist, else the artist, else "".
    pub fn group_artist(&self) -> &str {
        self.album_artist
            .as_deref()
            .or(self.artist.as_deref())
            .unwrap_or("")
    }
}

/// One `audio_scan` row: a file as it was when it was scanned, and what the scan found.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioEntry {
    pub path: PathBuf,
    /// File size and modification time (ns since the epoch) at the scan.
    pub size: u64,
    pub mtime_ns: i64,
    pub meta: AudioMeta,
}

impl AudioEntry {
    /// The title from the tags, else the file name without its extension.
    pub fn title(&self) -> String {
        match &self.meta.title {
            Some(t) => t.clone(),
            None => self
                .path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }

    /// See [`AudioMeta::group_artist`].
    pub fn group_artist(&self) -> &str {
        self.meta.group_artist()
    }
}

/// Music or spoken audio, for [`Library::songs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioScope {
    Music,
    Spoken,
    Both,
}

impl AudioScope {
    fn sql(self) -> &'static str {
        match self {
            AudioScope::Music => "spoken = 0",
            AudioScope::Spoken => "spoken = 1",
            AudioScope::Both => "1",
        }
    }
}

/// An album: the music rows that share a [`AudioEntry::group_artist`] and an album name.
#[derive(Debug, Clone, PartialEq)]
pub struct Album {
    /// The album artist, else the artist ("" when the tags name neither).
    pub artist: String,
    pub title: String,
    pub tracks: usize,
    /// The sum of the known durations, in seconds.
    pub duration: f64,
    /// The latest year a track gives.
    pub year: Option<i32>,
    /// The first track in album order: where its folder (and a folder cover) is.
    pub first_path: PathBuf,
    /// A track with an embedded picture, the first in album order: the album's cover.
    pub cover_media: Option<MediaId>,
}

/// An artist: the [`AudioEntry::group_artist`] of music rows.
#[derive(Debug, Clone, PartialEq)]
pub struct Artist {
    /// "" for the songs whose tags name no artist.
    pub name: String,
    /// Albums with a name (songs without one are counted in `songs` only).
    pub albums: usize,
    pub songs: usize,
}

const ENTRY_COLUMNS: &str = "path, size, mtime_ns, media, title, artist, album, album_artist,
    track_no, track_total, disc_no, disc_total, year, genre, duration, has_embedded_cover,
    embedded_lyrics, spoken, content";

/// The order of an album: disc, track, then title and path for the tracks without numbers.
const ALBUM_ORDER: &str = "COALESCE(disc_no, 0), COALESCE(track_no, 0),
    COALESCE(title, vuna_file_name(path)) COLLATE NOCASE, path";

fn entry_from_row(row: &Row<'_>) -> rusqlite::Result<AudioEntry> {
    let number = |i: usize| -> rusqlite::Result<Option<u32>> {
        Ok(row
            .get::<_, Option<i64>>(i)?
            .and_then(|n| u32::try_from(n).ok()))
    };
    let media: String = row.get(3)?;
    let media = parse_id(media).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(AudioEntry {
        path: PathBuf::from(row.get::<_, String>(0)?),
        size: u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
        mtime_ns: row.get(2)?,
        meta: AudioMeta {
            media,
            title: row.get(4)?,
            artist: row.get(5)?,
            album: row.get(6)?,
            album_artist: row.get(7)?,
            track_no: number(8)?,
            track_total: number(9)?,
            disc_no: number(10)?,
            disc_total: number(11)?,
            year: row
                .get::<_, Option<i64>>(12)?
                .and_then(|y| i32::try_from(y).ok()),
            genre: row.get(13)?,
            duration: row.get(14)?,
            has_embedded_cover: row.get::<_, i64>(15)? != 0,
            embedded_lyrics: row.get(16)?,
            spoken: row.get::<_, i64>(17)? != 0,
            content: row
                .get::<_, Option<i64>>(18)?
                .and_then(|c| u8::try_from(c).ok()),
        },
    })
}

/// `None` for a missing or blank text.
fn text(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn upsert(conn: &Connection, entry: &AudioEntry, now: i64) -> Result<()> {
    let meta = &entry.meta;
    let key = path_to_db(&entry.path);
    let folder = parent_dir(&key).unwrap_or_default();
    let (artist, album_artist) = (text(&meta.artist), text(&meta.album_artist));
    let group = album_artist.or(artist).unwrap_or("");
    conn.prepare_cached(
        "INSERT OR REPLACE INTO audio_scan
             (path, folder, size, mtime_ns, media, title, artist, album, album_artist,
              group_artist, track_no, track_total, disc_no, disc_total, year, genre, duration,
              has_embedded_cover, embedded_lyrics, spoken, scanned_at, content)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                 ?18, ?19, ?20, ?21, ?22)",
    )
    .db()?
    .execute(params![
        key,
        folder,
        i64::try_from(entry.size).unwrap_or(i64::MAX),
        entry.mtime_ns,
        meta.media.as_str(),
        text(&meta.title),
        artist,
        text(&meta.album),
        album_artist,
        group,
        meta.track_no,
        meta.track_total,
        meta.disc_no,
        meta.disc_total,
        meta.year,
        text(&meta.genre),
        meta.duration.filter(|d| d.is_finite() && *d >= 0.0),
        i64::from(meta.has_embedded_cover),
        meta.embedded_lyrics
            .as_deref()
            .filter(|l| !l.trim().is_empty()),
        i64::from(meta.spoken),
        now,
        meta.content.map(i64::from),
    ])
    .db()?;
    Ok(())
}

impl Library {
    /// Records what scans found, in one transaction (a folder of thousands is one write). A row
    /// for the same path is replaced. Blank texts are stored as `None`.
    pub fn upsert_audio_scans(&self, entries: &[AudioEntry]) -> Result<()> {
        let now = now();
        self.write(|tx| {
            for entry in entries {
                upsert(tx, entry, now)?;
            }
            Ok(())
        })
    }

    /// Up to `limit` rows that were not listened to yet (`content` is NULL) or are to be listened
    /// to again ([`CONTENT_FAILED`]), in the order of their paths, from the first after `after`
    /// (from the start with `None`): a caller pages through them, past the rows it leaves for
    /// later.
    pub fn audio_unheard(&self, after: Option<&Path>, limit: usize) -> Result<Vec<AudioEntry>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT {ENTRY_COLUMNS} FROM audio_scan
                 WHERE (content IS NULL OR content IN (4, 5)) AND path > ?1
                 ORDER BY path LIMIT ?2"
            ))
            .db()?;
        query_rows(
            &mut stmt,
            params![
                after.map(path_to_db).unwrap_or_default(),
                i64::try_from(limit).unwrap_or(i64::MAX)
            ],
            entry_from_row,
        )
    }

    /// Records what listening found: for each row, its `content` and the `spoken` that follows.
    /// A row counts only while it is the file that was listened to (same path, size and time):
    /// a file rewritten meanwhile keeps its new row, to be listened to again. Returns how many
    /// rows changed their `spoken`.
    pub fn set_audio_content(&self, heard: &[(AudioEntry, u8, bool)]) -> Result<usize> {
        let mut flipped = 0;
        self.write(|tx| {
            for (entry, content, spoken) in heard {
                let key = path_to_db(&entry.path);
                let size = i64::try_from(entry.size).unwrap_or(i64::MAX);
                let before: Option<i64> = tx
                    .prepare_cached(
                        "SELECT spoken FROM audio_scan
                         WHERE path = ?1 AND size = ?2 AND mtime_ns = ?3",
                    )
                    .db()?
                    .query_row(params![key, size, entry.mtime_ns], |r| r.get(0))
                    .ok();
                let Some(before) = before else { continue };
                tx.prepare_cached(
                    "UPDATE audio_scan SET content = ?4, spoken = ?5
                     WHERE path = ?1 AND size = ?2 AND mtime_ns = ?3",
                )
                .db()?
                .execute(params![
                    key,
                    size,
                    entry.mtime_ns,
                    i64::from(*content),
                    i64::from(*spoken)
                ])
                .db()?;
                if (before != 0) != *spoken {
                    flipped += 1;
                }
            }
            Ok(())
        })?;
        Ok(flipped)
    }

    /// What the library knows about `path`, if it was scanned for a file of this size and
    /// modification time. A changed file answers `None`: read it again.
    pub fn audio_scan(&self, path: &Path, size: u64, mtime_ns: i64) -> Result<Option<AudioEntry>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT {ENTRY_COLUMNS} FROM audio_scan
                 WHERE path = ?1 AND size = ?2 AND mtime_ns = ?3"
            ))
            .db()?;
        let rows = query_rows(
            &mut stmt,
            params![
                path_to_db(path),
                i64::try_from(size).unwrap_or(i64::MAX),
                mtime_ns
            ],
            entry_from_row,
        )?;
        Ok(rows.into_iter().next())
    }

    /// The scanned file with the content `media`, the most recently scanned when it lies in
    /// several places. Its size and time may be stale: the file can have changed since.
    pub fn audio_of(&self, media: &MediaId) -> Result<Option<AudioEntry>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT {ENTRY_COLUMNS} FROM audio_scan WHERE media = ?1
                 ORDER BY scanned_at DESC, path LIMIT 1"
            ))
            .db()?;
        Ok(query_rows(&mut stmt, [media.as_str()], entry_from_row)?
            .into_iter()
            .next())
    }

    /// The scanned audio files directly in `dir`, in album order. Every row is returned, valid
    /// or not: compare `size` and `mtime_ns` with the directory listing and read again the files
    /// that differ.
    pub fn audio_in_folder(&self, dir: &Path) -> Result<Vec<AudioEntry>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT {ENTRY_COLUMNS} FROM audio_scan WHERE folder = ?1 ORDER BY {ALBUM_ORDER}"
            ))
            .db()?;
        query_rows(&mut stmt, [dir_to_db(dir)], entry_from_row)
    }

    /// Every scanned song of `scope`, by artist, album and track (titles without an album
    /// last within their artist).
    pub fn songs(&self, scope: AudioScope) -> Result<Vec<AudioEntry>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT {ENTRY_COLUMNS} FROM audio_scan WHERE {}
                 ORDER BY group_artist COLLATE NOCASE, album IS NULL,
                          album COLLATE NOCASE, {ALBUM_ORDER}",
                scope.sql()
            ))
            .db()?;
        query_rows(&mut stmt, [], entry_from_row)
    }

    /// The scanned songs of `scope` whose title, artist, album, album artist or file name
    /// contains `query` (case is ignored), in the order of [`Library::songs`], `limit` at most.
    /// A blank query lists the first `limit` songs of the scope.
    pub fn search_songs(
        &self,
        query: &str,
        scope: AudioScope,
        limit: usize,
    ) -> Result<Vec<AudioEntry>> {
        let needle = query.trim().to_lowercase();
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT {ENTRY_COLUMNS} FROM audio_scan WHERE {}
                   AND (?1 = ''
                        OR vuna_contains(title, ?1) OR vuna_contains(artist, ?1)
                        OR vuna_contains(album, ?1) OR vuna_contains(album_artist, ?1)
                        OR vuna_contains(vuna_file_name(path), ?1))
                 ORDER BY group_artist COLLATE NOCASE, album IS NULL,
                          album COLLATE NOCASE, {ALBUM_ORDER}
                 LIMIT ?2",
                scope.sql()
            ))
            .db()?;
        query_rows(&mut stmt, params![needle, limit], entry_from_row)
    }

    /// Where each scanned spoken file (podcast, audiobook) was left, in one query: the files
    /// never opened are not in it.
    pub fn spoken_positions(&self) -> Result<std::collections::HashMap<MediaId, f64>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT media, position FROM playback
                 WHERE media IN (SELECT media FROM audio_scan WHERE spoken = 1)",
            )
            .db()?;
        let rows: Vec<(String, f64)> = query_rows(&mut stmt, [], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.into_iter()
            .map(|(media, at)| Ok((parse_id(media)?, at)))
            .collect()
    }

    /// The tracks of one album (music), in album order. `artist` is [`Album::artist`].
    pub fn album_songs(&self, artist: &str, album: &str) -> Result<Vec<AudioEntry>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT {ENTRY_COLUMNS} FROM audio_scan
                 WHERE spoken = 0 AND group_artist = ?1 AND album = ?2
                 ORDER BY {ALBUM_ORDER}"
            ))
            .db()?;
        query_rows(&mut stmt, [artist, album], entry_from_row)
    }

    /// The songs (music) of one artist, as [`Artist::name`] names it: albums by name, each in
    /// album order, then the songs without an album.
    pub fn artist_songs(&self, artist: &str) -> Result<Vec<AudioEntry>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT {ENTRY_COLUMNS} FROM audio_scan
                 WHERE spoken = 0 AND group_artist = ?1
                 ORDER BY album IS NULL, album COLLATE NOCASE, {ALBUM_ORDER}"
            ))
            .db()?;
        query_rows(&mut stmt, [artist], entry_from_row)
    }

    /// The albums of the music, by artist then title. Songs without an album name are in no
    /// album.
    pub fn albums(&self) -> Result<Vec<Album>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT group_artist, album, COUNT(*), COALESCE(SUM(duration), 0), MAX(year),
                    (SELECT path FROM audio_scan t
                     WHERE t.spoken = 0 AND t.group_artist = a.group_artist AND t.album = a.album
                     ORDER BY {ALBUM_ORDER} LIMIT 1),
                    (SELECT media FROM audio_scan t
                     WHERE t.spoken = 0 AND t.group_artist = a.group_artist AND t.album = a.album
                       AND t.has_embedded_cover = 1
                     ORDER BY {ALBUM_ORDER} LIMIT 1)
                 FROM audio_scan a
                 WHERE spoken = 0 AND album IS NOT NULL
                 GROUP BY group_artist, album
                 ORDER BY group_artist COLLATE NOCASE, album COLLATE NOCASE"
            ))
            .db()?;
        let rows = query_rows(&mut stmt, [], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, f64>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
            ))
        })?;
        rows.into_iter()
            .map(|(artist, title, tracks, duration, year, first, cover)| {
                Ok(Album {
                    artist,
                    title,
                    tracks: usize::try_from(tracks).unwrap_or(0),
                    duration,
                    year: year.and_then(|y| i32::try_from(y).ok()),
                    first_path: PathBuf::from(first),
                    cover_media: cover.map(parse_id).transpose()?,
                })
            })
            .collect()
    }

    /// The artists of the music, by name ("", the songs whose tags name nobody, first).
    pub fn artists(&self) -> Result<Vec<Artist>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT group_artist, COUNT(DISTINCT album), COUNT(*) FROM audio_scan
                 WHERE spoken = 0
                 GROUP BY group_artist
                 ORDER BY group_artist COLLATE NOCASE",
            )
            .db()?;
        query_rows(&mut stmt, [], |row| {
            Ok(Artist {
                name: row.get(0)?,
                albums: usize::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                songs: usize::try_from(row.get::<_, i64>(2)?).unwrap_or(0),
            })
        })
    }

    /// Drops the scans of files below one of `roots` that no longer exist. Files are checked
    /// without holding the lock; `pace` is called before each one (to wait or slow down), and
    /// `still_there(root)` says whether a root may be looked at, before its files are checked
    /// and again just before their rows are deleted (a drive ejected meanwhile keeps them).
    ///
    /// A file counts as gone only when the nearest folder above it that exists (the root at
    /// most) has something in it. An unplugged drive's songs are not found either, and the
    /// folder it was mounted on is left empty (Linux) or goes (macOS): its rows must stay until
    /// it is back. The price: a folder emptied on purpose keeps the rows of its last files until
    /// the folder itself goes. A file that cannot be inspected for another reason is kept.
    /// Returns how many scans were removed.
    pub fn prune_audio_scans(
        &self,
        roots: &[PathBuf],
        pace: impl FnMut(),
        still_there: impl Fn(&Path) -> bool,
    ) -> Result<usize> {
        self.prune_audio_scans_where(roots, |_| true, pace, still_there)
    }

    /// [`Library::prune_audio_scans`] for the scans at or below `at` only: files and folders the
    /// file watcher saw go, so that the files of the rest of the library are not looked at. A
    /// folder in `at` takes the scans of everything below it. The same rule says when a missing
    /// file counts as gone.
    pub fn prune_audio_scans_at(
        &self,
        roots: &[PathBuf],
        at: &[PathBuf],
        still_there: impl Fn(&Path) -> bool,
    ) -> Result<usize> {
        if at.is_empty() {
            return Ok(0);
        }
        let at: Vec<String> = at.iter().map(|p| path_to_db(p)).collect();
        let wanted = |p: &str| at.iter().any(|a| p == a || below(p, a));
        self.prune_audio_scans_where(roots, wanted, || {}, still_there)
    }

    fn prune_audio_scans_where(
        &self,
        roots: &[PathBuf],
        wanted: impl Fn(&str) -> bool,
        mut pace: impl FnMut(),
        still_there: impl Fn(&Path) -> bool,
    ) -> Result<usize> {
        let paths: Vec<String> = self
            .audio_scan_paths()?
            .into_iter()
            .filter(|p| wanted(p))
            .collect();
        let mut taken = vec![false; paths.len()];
        let mut gone: Vec<&String> = Vec::new();
        // Whether a folder that exists has anything in it, by folder.
        let mut filled: std::collections::HashMap<PathBuf, bool> = Default::default();
        for root in roots {
            if !still_there(root) || !has_entries(root) {
                continue;
            }
            let root_db = dir_to_db(root);
            let root_path = Path::new(root_db.trim_end_matches(['/', '\\']));
            let mut found: Vec<&String> = Vec::new();
            for (i, p) in paths.iter().enumerate() {
                if taken[i] || !below(p, &root_db) {
                    continue;
                }
                taken[i] = true;
                pace();
                let missing = matches!(
                    std::fs::metadata(p),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound
                );
                if missing && nearest_folder_has_entries(Path::new(p), root_path, &mut filled) {
                    found.push(p);
                }
            }
            if !found.is_empty() && still_there(root) && has_entries(root) {
                gone.extend(found);
            }
        }
        self.delete_audio_scans(&gone)
    }

    /// Drops the scans of every file that lies below none of `roots` (the saved folders, as
    /// saved and as resolved): what a folder removed from the sidebar held. Nothing is looked
    /// at on the disk, so a drive's songs go too when its folder was removed. With no roots,
    /// every scan goes. Returns how many were removed.
    pub fn drop_audio_scans_outside(&self, roots: &[PathBuf]) -> Result<usize> {
        let roots: Vec<String> = roots.iter().map(|r| dir_to_db(r)).collect();
        let paths = self.audio_scan_paths()?;
        let outside: Vec<&String> = paths
            .iter()
            .filter(|p| !roots.iter().any(|r| below(p, r)))
            .collect();
        self.delete_audio_scans(&outside)
    }

    /// The `v1` ids of every scanned file (what the cover cache is keyed by), each once.
    pub fn audio_scan_media(&self) -> Result<Vec<MediaId>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT DISTINCT media FROM audio_scan ORDER BY media")
            .db()?;
        let ids: Vec<String> = query_rows(&mut stmt, [], |r| r.get(0))?;
        ids.into_iter().map(parse_id).collect()
    }

    /// The song at `path` was edited in place (its tags), so its content, and with it its
    /// fingerprint, went from `old` to `new`. What the user attached to it goes with it: the
    /// favorite, the not-interested mark, the playlists, the resume position and play count,
    /// the bookmarks and favorite scenes, the tags and the memo; and the path and the scan row
    /// are the new content's. What `new` already has stays as it is. When `old` still lives
    /// somewhere else (a copy at another path known to the history or the scan, which is still
    /// there with the old content's size), it keeps all of it too; otherwise it is dropped, with
    /// the rows of paths where it no longer is. Looks at those paths on disk.
    pub fn carry_edited_audio(&self, old: &MediaId, new: &MediaId, path: &Path) -> Result<()> {
        if old == new {
            return Ok(());
        }
        let old_size = old.size();
        let edited = path.to_path_buf();
        let (old, new, path) = (old.as_str(), new.as_str(), path_to_db(path));
        self.write(|tx| {
            let known: bool = tx
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM media WHERE id = ?1)",
                    [old],
                    |r| r.get(0),
                )
                .db()?;
            if known {
                tx.execute(
                    "INSERT OR IGNORE INTO media (id, title, duration, width, height, codec,
                                                  first_seen, kind)
                     SELECT ?2, title, duration, width, height, codec, first_seen, kind
                     FROM media WHERE id = ?1",
                    [old, new],
                )
                .db()?;
                for sql in [
                    "INSERT OR IGNORE INTO favorite (media, created_at)
                     SELECT ?2, created_at FROM favorite WHERE media = ?1",
                    "INSERT OR IGNORE INTO not_interested (media, created_at)
                     SELECT ?2, created_at FROM not_interested WHERE media = ?1",
                    "INSERT OR IGNORE INTO playlist_item (playlist, media, position, added_at)
                     SELECT playlist, ?2, position, added_at FROM playlist_item WHERE media = ?1",
                    "INSERT OR IGNORE INTO playback (media, position, duration, updated_at,
                                                     play_count)
                     SELECT ?2, position, duration, updated_at, play_count FROM playback
                     WHERE media = ?1",
                    "INSERT OR IGNORE INTO file_tag (media, tag, added_at)
                     SELECT ?2, tag, added_at FROM file_tag WHERE media = ?1",
                    "INSERT OR IGNORE INTO memo (media, text, updated_at)
                     SELECT ?2, text, updated_at FROM memo WHERE media = ?1",
                    "INSERT INTO bookmark (media, time, title, note, created_at, kind, favorite)
                     SELECT ?2, time, title, note, created_at, kind, favorite FROM bookmark
                     WHERE media = ?1 AND NOT EXISTS (SELECT 1 FROM bookmark WHERE media = ?2)",
                    "INSERT INTO favorite_scene (media, time, title, note, created_at)
                     SELECT ?2, time, title, note, created_at FROM favorite_scene
                     WHERE media = ?1
                       AND NOT EXISTS (SELECT 1 FROM favorite_scene WHERE media = ?2)",
                ] {
                    tx.execute(sql, [old, new]).db()?;
                }
                // This path holds the new content now.
                tx.execute(
                    "INSERT INTO media_path (media, path, last_seen, seq, watched)
                     SELECT ?2, path, last_seen, seq, watched FROM media_path
                     WHERE media = ?1 AND path = ?3
                     ON CONFLICT (media, path) DO UPDATE SET
                         last_seen = MAX(media_path.last_seen, excluded.last_seen),
                         seq = MAX(media_path.seq, excluded.seq),
                         watched = MAX(media_path.watched, excluded.watched)",
                    params![old, new, path],
                )
                .db()?;
                tx.execute(
                    "DELETE FROM media_path WHERE media = ?1 AND path = ?2",
                    params![old, path],
                )
                .db()?;
                // The file was not known at this path (it was moved in the file manager since
                // it was played): the new content is known here now.
                tx.execute(
                    "INSERT INTO media_path (media, path, last_seen, seq, watched)
                     SELECT ?1, ?2, CAST(strftime('%s', 'now') AS INTEGER),
                            COALESCE((SELECT MAX(seq) FROM media_path), 0) + 1, 0
                     WHERE NOT EXISTS (SELECT 1 FROM media_path WHERE media = ?1 AND path = ?2)",
                    params![new, path],
                )
                .db()?;
            }
            tx.execute(
                "UPDATE audio_scan SET media = ?2 WHERE path = ?3",
                params![old, new, path],
            )
            .db()?;
            // Another copy of the old content still on disk keeps what was attached to it. A row
            // of a path where it no longer is (moved, deleted, or edited elsewhere) does not
            // count: the file there is gone or is something else.
            let mut stmt = tx
                .prepare(
                    "SELECT path FROM media_path WHERE media = ?1
                     UNION SELECT path FROM audio_scan WHERE media = ?1",
                )
                .db()?;
            let others: Vec<String> = query_rows(&mut stmt, [old], |r| r.get(0))?;
            drop(stmt);
            let elsewhere = others.iter().map(PathBuf::from).any(|p| {
                p != edited
                    && std::fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() == old_size)
            });
            if known && !elsewhere {
                tx.execute("DELETE FROM media WHERE id = ?1", [old]).db()?;
            }
            Ok(())
        })
    }

    fn audio_scan_paths(&self) -> Result<Vec<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT path FROM audio_scan").db()?;
        query_rows(&mut stmt, [], |r| r.get(0))
    }

    fn delete_audio_scans(&self, paths: &[&String]) -> Result<usize> {
        if paths.is_empty() {
            return Ok(0);
        }
        self.write(|tx| {
            for p in paths {
                tx.execute("DELETE FROM audio_scan WHERE path = ?1", [p])
                    .db()?;
            }
            Ok(paths.len())
        })
    }
}

/// The stored path `p` lies below the stored folder `root` (on a separator).
fn below(p: &str, root: &str) -> bool {
    p.strip_prefix(root.trim_end_matches(['/', '\\']))
        .is_some_and(|rest| rest.starts_with(['/', '\\']))
}

/// `dir` can be listed and holds at least one entry.
fn has_entries(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some())
}

/// For the missing file `file` below `root`: whether the nearest folder above it that exists
/// has anything in it (then the file was really removed). `false` when that folder cannot be
/// inspected, or when nothing exists up to the root. Answers are kept by folder in `filled`.
fn nearest_folder_has_entries(
    file: &Path,
    root: &Path,
    filled: &mut std::collections::HashMap<PathBuf, bool>,
) -> bool {
    let mut missing: Vec<&Path> = Vec::new();
    let mut dir = file.parent();
    let verdict = loop {
        let Some(d) = dir.filter(|d| d.starts_with(root)) else {
            break false;
        };
        if let Some(known) = filled.get(d) {
            break *known;
        }
        match std::fs::metadata(d) {
            Ok(m) if m.is_dir() => {
                let v = has_entries(d);
                filled.insert(d.to_path_buf(), v);
                break v;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                missing.push(d);
                dir = d.parent();
            }
            _ => break false,
        }
    };
    for d in missing {
        filled.insert(d.to_path_buf(), verdict);
    }
    verdict
}
