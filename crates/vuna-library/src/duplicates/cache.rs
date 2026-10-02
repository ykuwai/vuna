//! The `file_scan` table: what earlier scans learned about each file, valid while its size and
//! modification time still match.

use super::photos::PhotoSig;
use crate::paths::path_to_db;
use crate::{DbExt, Library, Result, query_rows};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

/// Name recorded next to a full-content hash, so another algorithm can be added later.
const FULL_ALGO: &str = "blake3";

#[derive(Debug, Clone, Default)]
pub(super) struct Row {
    pub(super) quick: Option<String>,
    pub(super) full: Option<String>,
    pub(super) width: Option<u32>,
    pub(super) height: Option<u32>,
    pub(super) codec: Option<String>,
    pub(super) duration: Option<f64>,
    pub(super) probed: bool,
}

impl Library {
    /// The cached facts about `path`, if they were recorded for a file of this size and
    /// modification time.
    pub(super) fn scan_row(&self, path: &Path, size: u64, mtime_ns: i64) -> Result<Option<Row>> {
        read_scan_row(&self.lock(), &path_to_db(path), size, mtime_ns)
    }

    /// Changes the cached row of `path`; a row for another size or modification time is
    /// replaced by a fresh one.
    pub(super) fn update_scan_row(
        &self,
        path: &Path,
        size: u64,
        mtime_ns: i64,
        change: impl FnOnce(&mut Row),
    ) -> Result<()> {
        let key = path_to_db(path);
        self.write(|tx| {
            let mut row = read_scan_row(tx, &key, size, mtime_ns)?.unwrap_or_default();
            change(&mut row);
            tx.execute(
                "INSERT OR REPLACE INTO file_scan
                     (path, size, mtime_ns, quick, full, full_algo, width, height, codec,
                      duration, probed, scanned_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    key,
                    size as i64,
                    mtime_ns,
                    row.quick,
                    row.full,
                    row.full.as_ref().map(|_| FULL_ALGO),
                    row.width,
                    row.height,
                    row.codec,
                    row.duration,
                    i64::from(row.probed),
                    crate::now(),
                ],
            )
            .db()?;
            Ok(())
        })
    }

    /// What an earlier probe of `path` found, if it was made for a file of the same size and
    /// modification time as the one on disk now: `None` when the file was never probed (or has
    /// changed since), `Some` with the facts (which may all be unknown) otherwise.
    pub fn probed_info(&self, path: &Path) -> Result<Option<crate::FileInfo>> {
        let Ok(meta) = std::fs::metadata(path) else {
            return Ok(None);
        };
        let row = self.scan_row(path, meta.len(), crate::mtime_ns(&meta))?;
        Ok(row.filter(|r| r.probed).map(|r| crate::FileInfo {
            width: r.width,
            height: r.height,
            codec: r.codec,
            duration: r.duration.filter(|d| d.is_finite() && *d > 0.0),
        }))
    }

    /// Records what a probe of `path` found, for the file as it is now (size and modification
    /// time are read here). A file that cannot be read is not recorded.
    pub fn record_probe(&self, path: &Path, info: &crate::FileInfo) -> Result<()> {
        let Ok(meta) = std::fs::metadata(path) else {
            return Ok(());
        };
        self.update_scan_row(path, meta.len(), crate::mtime_ns(&meta), |r| {
            r.width = info.width;
            r.height = info.height;
            r.codec = info.codec.clone();
            r.duration = info.duration;
            r.probed = true;
        })
    }

    /// The perceptual hash recorded for `path` by `algo`, if it was made for a file of this size
    /// and modification time: `None` when there is no such record, `Some(None)` when the file was
    /// tried and cannot be hashed.
    pub(super) fn photo_sig(
        &self,
        path: &Path,
        size: u64,
        mtime_ns: i64,
        algo: &str,
    ) -> Result<Option<Option<PhotoSig>>> {
        let row: Option<Option<Vec<u8>>> = self
            .lock()
            .query_row(
                "SELECT sig FROM photo_hash
                 WHERE path = ?1 AND size = ?2 AND mtime_ns = ?3 AND algo = ?4",
                params![path_to_db(path), size as i64, mtime_ns, algo],
                |r| r.get(0),
            )
            .optional()
            .db()?;
        Ok(row.map(|blob| blob.and_then(|b| PhotoSig::from_bytes(&b))))
    }

    /// Records the perceptual hash of `path` as it is now (`None`: it cannot be hashed).
    pub(super) fn put_photo_sig(
        &self,
        path: &Path,
        size: u64,
        mtime_ns: i64,
        algo: &str,
        sig: Option<&PhotoSig>,
    ) -> Result<()> {
        self.lock()
            .execute(
                "INSERT OR REPLACE INTO photo_hash (path, size, mtime_ns, algo, sig, scanned_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    path_to_db(path),
                    size as i64,
                    mtime_ns,
                    algo,
                    sig.map(|s| s.to_bytes().to_vec()),
                    crate::now()
                ],
            )
            .db()?;
        Ok(())
    }

    /// Forgets what was learned about `path` (it was trashed or is gone).
    pub(crate) fn forget_scan_path(&self, path: &Path) -> Result<()> {
        let conn = self.lock();
        let key = path_to_db(path);
        conn.execute("DELETE FROM file_scan WHERE path = ?1", [&key])
            .db()?;
        conn.execute("DELETE FROM photo_hash WHERE path = ?1", [&key])
            .db()?;
        Ok(())
    }

    /// Drops cached rows for files that no longer exist. Only database rows are touched.
    pub fn prune_scan_cache(&self) -> Result<usize> {
        let paths: Vec<String> = {
            let conn = self.lock();
            let mut stmt = conn
                .prepare("SELECT path FROM file_scan UNION SELECT path FROM photo_hash")
                .db()?;
            query_rows(&mut stmt, [], |r| r.get(0))?
        };
        let gone: Vec<&String> = paths
            .iter()
            .filter(|p| matches!(std::fs::metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound))
            .collect();
        self.write(|tx| {
            for p in &gone {
                tx.execute("DELETE FROM file_scan WHERE path = ?1", [p])
                    .db()?;
                tx.execute("DELETE FROM photo_hash WHERE path = ?1", [p])
                    .db()?;
            }
            Ok(gone.len())
        })
    }
}

/// The cached row of `key` (a stored path), if it was recorded for a file of this size and
/// modification time.
fn read_scan_row(conn: &Connection, key: &str, size: u64, mtime_ns: i64) -> Result<Option<Row>> {
    conn.query_row(
        "SELECT quick, full, width, height, codec, duration, probed
         FROM file_scan WHERE path = ?1 AND size = ?2 AND mtime_ns = ?3",
        params![key, size as i64, mtime_ns],
        |r| {
            Ok(Row {
                quick: r.get(0)?,
                full: r.get(1)?,
                width: r.get(2)?,
                height: r.get(3)?,
                codec: r.get(4)?,
                duration: r.get(5)?,
                probed: r.get::<_, i64>(6)? != 0,
            })
        },
    )
    .optional()
    .db()
}
