//! Photos (D-109): the `image_scan` table that lists a folder of photos without reading them, and
//! the identity of a photo that was viewed but not fingerprinted yet.
//!
//! The library does not decode images and does not depend on `vuna-image`. The app reads a file
//! with `vuna_image::read_info`, fills an [`ImageMeta`] and stores it with
//! [`Library::upsert_image_scans`]. A row is valid only while `size` and `mtime_ns` match the
//! file: [`Library::image_scan`] answers `None` otherwise, and [`Library::images_in_folder`]
//! returns the size and time so the caller can compare them with its directory listing.
//!
//! GPS coordinates are never stored (D-105, D-109). [`ImageMeta::has_gps`] only says that the
//! file has some; the info panel reads the position from the file itself.
//!
//! # Identity before the fingerprint
//!
//! Viewing a photo must not read up to 3 MiB of it (the `v1` fingerprint). [`Library::record_view_image`]
//! therefore gives the photo a provisional [`MediaId`] built from its path, size and modification
//! time, flagged `media.provisional = 1`. Favorites, history and playlists attach to that id
//! like to any other. A background worker later reads [`Library::pending_fingerprints`],
//! computes the real fingerprint and calls [`Library::resolve_fingerprint`], which moves
//! everything attached to the provisional id onto the real one.

use crate::duplicates::mtime_ns;
use crate::paths::{dir_to_db, parent_dir, path_to_db};
use crate::{DbExt, Error, Library, Result, StoredKind, now, parse_id, query_rows, sql_int};
use rusqlite::{Connection, Row, params};
use std::path::{Path, PathBuf};
use vuna_core::MediaId;
use xxhash_rust::xxh3::Xxh3;

/// What a scan of a photo learned. `width` and `height` are the displayed size, after the
/// orientation is applied.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageMeta {
    /// Short format name (`jpeg`, `png`, `webp`, ...), whatever the app chooses.
    pub format: Option<String>,
    pub width: u32,
    pub height: u32,
    /// The EXIF orientation, 1 to 8 (1 is upright).
    pub orientation: u8,
    /// When it was taken, UTC seconds. A date without an offset counts as UTC.
    pub taken_unix: Option<i64>,
    /// The offset from UTC of the place it was taken, in minutes, when the file says.
    pub taken_offset_min: Option<i32>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    /// Opaque JSON for the info panel (exposure, aperture, ISO, focal length, colour space, ...).
    /// The library only stores it.
    pub exif_json: Option<String>,
    pub animated: bool,
    pub frame_count: Option<u32>,
    /// The file has a GPS position. The position itself is never stored.
    pub has_gps: bool,
    /// The Live Photo pairing identifier, if the file has one.
    pub content_identifier: Option<String>,
}

impl Default for ImageMeta {
    fn default() -> Self {
        ImageMeta {
            format: None,
            width: 0,
            height: 0,
            orientation: 1,
            taken_unix: None,
            taken_offset_min: None,
            make: None,
            model: None,
            lens: None,
            exif_json: None,
            animated: false,
            frame_count: None,
            has_gps: false,
            content_identifier: None,
        }
    }
}

/// One `image_scan` row: a file as it was when it was scanned, and what the scan found.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageEntry {
    pub path: PathBuf,
    /// File size and modification time (ns since the epoch) at the scan.
    pub size: u64,
    pub mtime_ns: i64,
    pub meta: ImageMeta,
    /// What the listings sort by: `taken_unix`, or the modification time in seconds without one.
    /// Ignored when writing, the library computes it.
    pub sort_key: i64,
}

/// The facts of a scanned photo that a folder listing shows or lays out by (see
/// [`Library::image_facts_in_folder`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ImageFacts {
    /// The file's name (the folder is the one asked for).
    pub name: String,
    pub size: u64,
    pub mtime_ns: i64,
    /// The size once the orientation is applied.
    pub width: u32,
    pub height: u32,
    pub taken_unix: Option<i64>,
    pub animated: bool,
}

/// The order of [`Library::images_in_folder`] and [`Library::search_images`] by date taken
/// (a photo without one counts by its modification time); ties go by path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageOrder {
    NewestFirst,
    OldestFirst,
}

/// A photo that has only a provisional id: the work list of the fingerprint worker.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingFingerprint {
    /// The provisional id to pass to [`Library::resolve_fingerprint`].
    pub media: MediaId,
    /// Where it was most recently seen.
    pub path: PathBuf,
}

const ENTRY_COLUMNS: &str = "path, size, mtime_ns, format, width, height, orientation, taken_unix,
    taken_offset_min, sort_key, make, model, lens, exif_json, animated, frame_count, has_gps,
    content_identifier";

fn entry_from_row(row: &Row<'_>) -> rusqlite::Result<ImageEntry> {
    Ok(ImageEntry {
        path: PathBuf::from(row.get::<_, String>(0)?),
        size: u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
        mtime_ns: row.get(2)?,
        sort_key: row.get(9)?,
        meta: ImageMeta {
            format: row.get(3)?,
            width: row.get::<_, i64>(4).map(clamp_u32)?,
            height: row.get::<_, i64>(5).map(clamp_u32)?,
            orientation: u8::try_from(row.get::<_, i64>(6)?).unwrap_or(1),
            taken_unix: row.get(7)?,
            taken_offset_min: row.get(8)?,
            make: row.get(10)?,
            model: row.get(11)?,
            lens: row.get(12)?,
            exif_json: row.get(13)?,
            animated: row.get::<_, i64>(14)? != 0,
            frame_count: row.get::<_, Option<i64>>(15)?.map(clamp_u32),
            has_gps: row.get::<_, i64>(16)? != 0,
            content_identifier: row.get(17)?,
        },
    })
}

fn facts_from_row(row: &Row<'_>) -> rusqlite::Result<ImageFacts> {
    let path = row.get::<_, String>(0)?;
    let name = Path::new(&path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(ImageFacts {
        name,
        size: u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
        mtime_ns: row.get(2)?,
        width: row.get::<_, i64>(3).map(clamp_u32)?,
        height: row.get::<_, i64>(4).map(clamp_u32)?,
        taken_unix: row.get(5)?,
        animated: row.get::<_, i64>(6)? != 0,
    })
}

fn clamp_u32(n: i64) -> u32 {
    u32::try_from(n.max(0)).unwrap_or(u32::MAX)
}

fn order_sql(order: ImageOrder) -> &'static str {
    match order {
        ImageOrder::NewestFirst => "sort_key DESC, path",
        ImageOrder::OldestFirst => "sort_key, path",
    }
}

/// Date taken, else the modification time in seconds.
fn sort_key(taken_unix: Option<i64>, mtime_ns: i64) -> i64 {
    taken_unix.unwrap_or_else(|| mtime_ns.div_euclid(1_000_000_000))
}

fn upsert(conn: &Connection, entry: &ImageEntry, now: i64) -> Result<()> {
    let meta = &entry.meta;
    if !(1..=8).contains(&meta.orientation) {
        return Err(Error::InvalidInput(format!(
            "orientation must be 1 to 8, got {}",
            meta.orientation
        )));
    }
    let key = path_to_db(&entry.path);
    let folder = parent_dir(&key).unwrap_or_default();
    conn.prepare_cached(
        "INSERT OR REPLACE INTO image_scan
             (path, folder, size, mtime_ns, format, width, height, orientation, taken_unix,
              taken_offset_min, sort_key, make, model, lens, exif_json, animated, frame_count,
              has_gps, content_identifier, scanned_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                 ?18, ?19, ?20)",
    )
    .db()?
    .execute(params![
        key,
        folder,
        i64::try_from(entry.size).unwrap_or(i64::MAX),
        entry.mtime_ns,
        meta.format,
        meta.width,
        meta.height,
        meta.orientation,
        meta.taken_unix,
        meta.taken_offset_min,
        sort_key(meta.taken_unix, entry.mtime_ns),
        meta.make,
        meta.model,
        meta.lens,
        meta.exif_json,
        i64::from(meta.animated),
        meta.frame_count,
        i64::from(meta.has_gps),
        meta.content_identifier,
        now,
    ])
    .db()?;
    Ok(())
}

impl Library {
    /// Records what a scan found for one file (see [`Library::upsert_image_scans`]).
    pub fn upsert_image_scan(&self, entry: &ImageEntry) -> Result<()> {
        self.upsert_image_scans(std::slice::from_ref(entry))
    }

    /// Records what scans found, in one transaction (a folder of thousands is one write). A row
    /// for the same path is replaced. [`Error::InvalidInput`], and nothing written, if an
    /// orientation is not 1 to 8.
    pub fn upsert_image_scans(&self, entries: &[ImageEntry]) -> Result<()> {
        let now = now();
        self.write(|tx| {
            for entry in entries {
                upsert(tx, entry, now)?;
            }
            Ok(())
        })
    }

    /// What the library knows about `path`, if it was scanned for a file of this size and
    /// modification time. A changed file answers `None`: read it again.
    pub fn image_scan(&self, path: &Path, size: u64, mtime_ns: i64) -> Result<Option<ImageMeta>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT {ENTRY_COLUMNS} FROM image_scan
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
        Ok(rows.into_iter().next().map(|e| e.meta))
    }

    /// The scanned photos directly in `dir`, by date taken. Every row is returned, valid or not:
    /// compare `size` and `mtime_ns` with the directory listing and read again the files that
    /// differ. Files nobody scanned yet are simply absent.
    pub fn images_in_folder(&self, dir: &Path, order: ImageOrder) -> Result<Vec<ImageEntry>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT {ENTRY_COLUMNS} FROM image_scan WHERE folder = ?1 ORDER BY {}",
                order_sql(order)
            ))
            .db()?;
        query_rows(&mut stmt, [dir_to_db(dir)], entry_from_row)
    }

    /// What a folder listing needs of the scanned photos directly in `dir`, without the strings
    /// of [`Library::images_in_folder`] and in no particular order (the listing sorts for
    /// itself): for a folder of a hundred thousand photos that is a fraction of the memory and
    /// no sort in the database.
    pub fn image_facts_in_folder(&self, dir: &Path) -> Result<Vec<ImageFacts>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT path, size, mtime_ns, width, height, taken_unix, animated
                 FROM image_scan WHERE folder = ?1",
            )
            .db()?;
        query_rows(&mut stmt, [dir_to_db(dir)], facts_from_row)
    }

    /// [`Library::image_facts_in_folder`] for just these files (as the library spells their
    /// paths), asked in one statement per few hundred: the head of a huge folder needs the rows
    /// of its few hundred files and not those of a hundred thousand.
    pub fn image_facts_of(&self, files: &[PathBuf]) -> Result<Vec<ImageFacts>> {
        let conn = self.lock();
        let mut out = Vec::with_capacity(files.len());
        for chunk in files.chunks(400) {
            let marks = vec!["?"; chunk.len()].join(",");
            let mut stmt = conn
                .prepare_cached(&format!(
                    "SELECT path, size, mtime_ns, width, height, taken_unix, animated
                     FROM image_scan WHERE path IN ({marks})"
                ))
                .db()?;
            let params: Vec<String> = chunk.iter().map(|p| path_to_db(p)).collect();
            out.extend(query_rows(
                &mut stmt,
                rusqlite::params_from_iter(params.iter()),
                facts_from_row,
            )?);
        }
        Ok(out)
    }

    /// How many scanned photos lie directly in `dir`: a count from the index, for a folder tile.
    /// Photos not scanned yet are not counted.
    pub fn image_count_in_folder(&self, dir: &Path) -> Result<usize> {
        let conn = self.lock();
        let n: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM image_scan WHERE folder = ?1")
            .db()?
            .query_row([dir_to_db(dir)], |r| r.get(0))
            .db()?;
        Ok(usize::try_from(n).unwrap_or(0))
    }

    /// The scanned photo count of every folder that has any, in no particular order.
    pub fn image_counts(&self) -> Result<Vec<(PathBuf, usize)>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT folder, COUNT(*) FROM image_scan GROUP BY folder")
            .db()?;
        query_rows(&mut stmt, [], |row| {
            Ok((
                PathBuf::from(row.get::<_, String>(0)?),
                usize::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
            ))
        })
    }

    /// Scanned photos whose file name contains `query`, case-insensitively (Unicode lowercase,
    /// like [`Library::search`]), by date taken. A blank query matches nothing. At most `limit`.
    pub fn search_images(
        &self,
        query: &str,
        order: ImageOrder,
        limit: usize,
    ) -> Result<Vec<ImageEntry>> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT {ENTRY_COLUMNS} FROM image_scan
                 WHERE vuna_contains(vuna_file_name(path), ?1)
                 ORDER BY {} LIMIT ?2",
                order_sql(order)
            ))
            .db()?;
        query_rows(&mut stmt, params![needle, sql_int(limit)], entry_from_row)
    }

    /// The scanned photos with this Live Photo identifier (the photo of a pair and, if it was
    /// scanned, nothing else: the movie is found by the app). Empty for a blank identifier.
    pub fn images_with_content_identifier(&self, identifier: &str) -> Result<Vec<ImageEntry>> {
        if identifier.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT {ENTRY_COLUMNS} FROM image_scan WHERE content_identifier = ?1
                 ORDER BY path"
            ))
            .db()?;
        query_rows(&mut stmt, [identifier], entry_from_row)
    }

    /// Forgets the scan of `path` (the file was trashed or is gone). Not an error if unknown.
    pub fn forget_image_scan(&self, path: &Path) -> Result<()> {
        self.lock()
            .execute("DELETE FROM image_scan WHERE path = ?1", [path_to_db(path)])
            .db()?;
        Ok(())
    }

    /// Drops the scans of files that no longer exist, and the provisional photo ids nothing
    /// refers to any more (no path, no favorite, no playlist, no not-interested mark). A file that cannot be inspected
    /// for another reason (a drive that is not mounted) is kept. Files are checked without
    /// holding the lock; only database rows change. Returns how many scans were removed.
    pub fn prune_image_scans(&self) -> Result<usize> {
        let paths: Vec<String> = {
            let conn = self.lock();
            let mut stmt = conn.prepare("SELECT path FROM image_scan").db()?;
            query_rows(&mut stmt, [], |r| r.get(0))?
        };
        let gone: Vec<&String> = paths
            .iter()
            .filter(|p| matches!(std::fs::metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound))
            .collect();
        self.write(|tx| {
            for p in &gone {
                tx.execute("DELETE FROM image_scan WHERE path = ?1", [p])
                    .db()?;
            }
            tx.execute(
                "DELETE FROM media
                 WHERE provisional = 1
                   AND NOT EXISTS (SELECT 1 FROM media_path p WHERE p.media = media.id)
                   AND NOT EXISTS (SELECT 1 FROM favorite f WHERE f.media = media.id)
                   AND NOT EXISTS (SELECT 1 FROM playlist_item i WHERE i.media = media.id)
                   AND NOT EXISTS (SELECT 1 FROM not_interested n WHERE n.media = media.id)",
                [],
            )
            .db()?;
            Ok(gone.len())
        })
    }

    /// Records that the photo at `path` was viewed, without reading it: it enters the watch
    /// history (as a photo, see [`Library::history_kinds`]) and the path becomes the most
    /// recent one. Call it after the viewing dwell the design asks for (2 seconds), not on every
    /// arrow key. Returns the id to attach favorites and playlists to.
    ///
    /// The file is only `stat`ed. If the path already has a photo row of the same size, that
    /// row's id is returned (a real fingerprint if a worker has resolved one). Otherwise the
    /// photo gets a provisional id (see the module documentation) and a path that was recorded
    /// for another content (a different size, or a provisional id of another modification time)
    /// is detached from that row. The size and dimensions of a valid `image_scan` row are
    /// copied to `media.width` and `media.height`.
    ///
    /// A provisional id depends on the modification time, so touching the file gives it a new
    /// one: what the user attached to the old provisional id (favorite, playlists) is moved to the
    /// new id in the same transaction.
    pub fn record_view_image(&self, path: &Path) -> Result<MediaId> {
        let meta = std::fs::metadata(path)?;
        if !meta.is_file() {
            return Err(Error::InvalidInput(format!(
                "{} is not a file",
                path.display()
            )));
        }
        let (size, mtime) = (meta.len(), mtime_ns(&meta));
        let key = path_to_db(path);
        let wanted = provisional_id(&key, size, mtime);
        let now = now();
        self.write(|tx| {
            let known: Vec<(String, bool)> = {
                let mut stmt = tx
                    .prepare_cached(
                        "SELECT m.id, m.provisional FROM media_path p
                         JOIN media m ON m.id = p.media
                         WHERE p.path = ?1 AND m.kind = ?2
                         ORDER BY p.seq DESC",
                    )
                    .db()?;
                query_rows(&mut stmt, params![key, StoredKind::Image.id()], |row| {
                    Ok((row.get(0)?, row.get::<_, i64>(1)? != 0))
                })?
            };
            let mut same = None;
            for (id, provisional) in &known {
                let id = parse_id(id.clone())?;
                if id.size() == size && (!provisional || id == wanted) {
                    same = Some(id);
                    break;
                }
            }
            let media = match same {
                Some(media) => media,
                None => {
                    tx.execute(
                        "INSERT OR IGNORE INTO media (id, first_seen, kind, provisional)
                         VALUES (?1, ?2, ?3, 1)",
                        params![wanted.as_str(), now, StoredKind::Image.id()],
                    )
                    .db()?;
                    for (id, provisional) in &known {
                        if *provisional && id != wanted.as_str() {
                            // The same photo under an older modification time: what the user
                            // attached to it follows to the new id.
                            move_attachments(tx, id, wanted.as_str())?;
                        } else {
                            tx.execute(
                                "DELETE FROM media_path WHERE media = ?1 AND path = ?2",
                                params![id, key],
                            )
                            .db()?;
                        }
                    }
                    wanted
                }
            };
            tx.execute(
                "INSERT INTO media_path (media, path, last_seen, seq, watched)
                 VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(seq), 0) + 1 FROM media_path), 1)
                 ON CONFLICT (media, path) DO UPDATE SET
                     last_seen = excluded.last_seen,
                     seq = excluded.seq,
                     watched = 1",
                params![media.as_str(), key, now],
            )
            .db()?;
            tx.execute(
                "UPDATE media SET width = s.width, height = s.height
                 FROM image_scan s
                 WHERE media.id = ?1 AND s.path = ?2 AND s.size = ?3 AND s.mtime_ns = ?4",
                params![
                    media.as_str(),
                    key,
                    i64::try_from(size).unwrap_or(i64::MAX),
                    mtime
                ],
            )
            .db()?;
            Ok(media)
        })
    }

    /// Whether `media` is a provisional photo id that still waits for its fingerprint.
    pub fn is_provisional(&self, media: &MediaId) -> Result<bool> {
        let conn = self.lock();
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM media WHERE id = ?1 AND provisional = 1)",
            [media.as_str()],
            |row| row.get(0),
        )
        .db()
    }

    /// The photos that wait for a fingerprint, most recently seen first, at most `limit`. A
    /// provisional photo without a known path is left out (nothing to read).
    pub fn pending_fingerprints(&self, limit: usize) -> Result<Vec<PendingFingerprint>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT m.id, p.path FROM media m
                 JOIN media_path p ON p.rowid = (
                     SELECT rowid FROM media_path WHERE media = m.id ORDER BY seq DESC LIMIT 1)
                 WHERE m.provisional = 1
                 ORDER BY p.seq DESC
                 LIMIT ?1",
            )
            .db()?;
        let rows = query_rows(&mut stmt, [sql_int(limit)], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.into_iter()
            .map(|(id, path)| {
                Ok(PendingFingerprint {
                    media: parse_id(id)?,
                    path: PathBuf::from(path),
                })
            })
            .collect()
    }

    /// Replaces the provisional id `provisional` by the real fingerprint `real`, moving
    /// everything attached to it: paths (keeping the newer recency and `watched`), favorite,
    /// not-interested mark, playlist membership (with its position, unless `real` is already in
    /// that playlist) and bookmarks. If `real` is already a known media (the same photo at
    /// another path, or one favorited before), the two are merged into it. Resume positions are
    /// not moved (photos have none).
    ///
    /// [`Error::NotFound`] if `provisional` is not a provisional photo (already resolved, or
    /// pruned meanwhile): a worker ignores that. Not idempotent otherwise: resolve each id once.
    pub fn resolve_fingerprint(&self, provisional: &MediaId, real: &MediaId) -> Result<()> {
        if provisional == real {
            return Err(Error::InvalidInput(
                "the real fingerprint equals the provisional id".to_owned(),
            ));
        }
        let (old, new) = (provisional.as_str(), real.as_str());
        self.write(|tx| {
            let provisional: bool = tx
                .query_row(
                    "SELECT provisional <> 0 FROM media WHERE id = ?1",
                    [old],
                    |row| row.get(0),
                )
                .map_err(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => Error::NotFound,
                    e => Error::Db(e.to_string()),
                })?;
            if !provisional {
                return Err(Error::NotFound);
            }
            tx.execute(
                "INSERT INTO media (id, title, duration, width, height, codec, first_seen, kind,
                                    provisional)
                 SELECT ?2, title, duration, width, height, codec, first_seen, kind, 0
                 FROM media WHERE id = ?1
                 ON CONFLICT (id) DO UPDATE SET
                     kind = excluded.kind,
                     title = CASE WHEN media.title = '' THEN excluded.title ELSE media.title END,
                     width = COALESCE(media.width, excluded.width),
                     height = COALESCE(media.height, excluded.height),
                     first_seen = MIN(media.first_seen, excluded.first_seen)",
                [old, new],
            )
            .db()?;
            move_attachments(tx, old, new)?;
            Ok(())
        })
    }

    /// Fingerprints up to `limit` pending photos and resolves them, returning how many were
    /// resolved. Reads up to 3 MiB per photo outside the database lock: call it from a worker
    /// thread, never from the UI. A photo that cannot be read (gone, or on an unmounted drive)
    /// stays pending.
    pub fn fill_pending_fingerprints(&self, limit: usize) -> Result<usize> {
        let mut done = 0;
        for pending in self.pending_fingerprints(limit)? {
            let Ok(real) = crate::fingerprint(&pending.path) else {
                continue;
            };
            match self.resolve_fingerprint(&pending.media, &real) {
                Ok(()) => done += 1,
                Err(Error::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(done)
    }
}

/// The provisional id of a photo: its real size, so size checks (`prune_mismatched_paths`) keep
/// working, and a hash of path, size and modification time. It cannot be told from a real `v1`
/// id by its shape, `media.provisional` says which it is.
fn provisional_id(path: &str, size: u64, mtime_ns: i64) -> MediaId {
    let mut hasher = Xxh3::new();
    hasher.update(b"vuna provisional photo id\0");
    hasher.update(path.as_bytes());
    hasher.update(&[0]);
    hasher.update(&size.to_le_bytes());
    hasher.update(&mtime_ns.to_le_bytes());
    MediaId::v1(size, hasher.digest128())
}

/// Moves everything attached to the media `old` onto `new` and deletes `old`: paths (keeping the
/// newer recency and `watched`), favorite, not-interested mark, playlist items and bookmarks.
/// What `new` already has stays as it is. Resume positions are not moved (photos have none).
fn move_attachments(conn: &Connection, old: &str, new: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO media_path (media, path, last_seen, seq, watched)
     SELECT ?2, path, last_seen, seq, watched FROM media_path WHERE media = ?1
     ON CONFLICT (media, path) DO UPDATE SET
         last_seen = MAX(media_path.last_seen, excluded.last_seen),
         seq = MAX(media_path.seq, excluded.seq),
         watched = MAX(media_path.watched, excluded.watched)",
        [old, new],
    )
    .db()?;
    conn.execute(
        "INSERT OR IGNORE INTO favorite (media, created_at)
     SELECT ?2, created_at FROM favorite WHERE media = ?1",
        [old, new],
    )
    .db()?;
    conn.execute(
        "INSERT OR IGNORE INTO not_interested (media, created_at)
     SELECT ?2, created_at FROM not_interested WHERE media = ?1",
        [old, new],
    )
    .db()?;
    conn.execute(
        "INSERT OR IGNORE INTO playlist_item (playlist, media, position, added_at)
     SELECT playlist, ?2, position, added_at FROM playlist_item WHERE media = ?1",
        [old, new],
    )
    .db()?;
    conn.execute(
        "UPDATE bookmark SET media = ?2 WHERE media = ?1",
        [old, new],
    )
    .db()?;
    conn.execute(
        "UPDATE favorite_scene SET media = ?2 WHERE media = ?1",
        [old, new],
    )
    .db()?;
    // The provisional row's paths, favorite and playlist items go with it.
    conn.execute("DELETE FROM media WHERE id = ?1", [old])
        .db()?;
    Ok(())
}
