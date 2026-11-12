//! Where media live: known paths, renames and the stored form of paths and folders.

use crate::{DbExt, Library, Result, query_rows};
use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};
use vuna_core::MediaId;

impl Library {
    /// A file was renamed or moved inside vuna: update the known path (all media rows that
    /// referenced `old`). Missing rows are not an error.
    ///
    /// If a media already knows `new` as well, the two entries are merged, keeping the newer
    /// `last_seen` and recency of the two; the merged path is watched if either was.
    pub fn rename_path(&self, old: &Path, new: &Path) -> Result<()> {
        let (old, new) = (path_to_db(old), path_to_db(new));
        if old == new {
            return Ok(());
        }
        self.write(|tx| {
            // Media that know both paths: fold the old entry into the new one, then drop it.
            tx.execute(
                "UPDATE media_path AS n SET
                     last_seen = MAX(n.last_seen, o.last_seen),
                     seq = MAX(n.seq, o.seq),
                     watched = MAX(n.watched, o.watched)
                 FROM media_path AS o
                 WHERE n.path = ?2 AND o.path = ?1 AND o.media = n.media",
                params![old, new],
            )
            .db()?;
            tx.execute(
                "DELETE FROM media_path
                 WHERE path = ?1
                   AND EXISTS (SELECT 1 FROM media_path AS n
                               WHERE n.media = media_path.media AND n.path = ?2)",
                params![old, new],
            )
            .db()?;
            tx.execute(
                "UPDATE media_path SET path = ?2 WHERE path = ?1",
                params![old, new],
            )
            .db()?;
            // The scan of a photo or a song follows its file (it is valid while size and time match).
            tx.execute(
                "UPDATE OR REPLACE image_scan SET path = ?2, folder = ?3 WHERE path = ?1",
                params![old, new, parent_dir(&new).unwrap_or_default()],
            )
            .db()?;
            tx.execute(
                "UPDATE OR REPLACE audio_scan SET path = ?2, folder = ?3 WHERE path = ?1",
                params![old, new, parent_dir(&new).unwrap_or_default()],
            )
            .db()?;
            // A renamed file keeps its place in its folder's custom order (D-060). A move to
            // another folder just leaves the old folder's order.
            match (parent_dir(&old), parent_dir(&new)) {
                (Some(a), Some(b)) if a == b => {
                    tx.execute(
                        "UPDATE OR REPLACE folder_order SET path = ?3 WHERE folder = ?1 AND path = ?2",
                        params![a, old, new],
                    )
                    .db()?;
                }
                _ => {
                    tx.execute("DELETE FROM folder_order WHERE path = ?1", [&old])
                        .db()?;
                }
            }
            Ok(())
        })
    }

    /// A folder was renamed inside vuna: everything the library knows under `old` (files of the
    /// media, photo and audio scans, the order of a folder's files, saved, hidden and speed-set folders)
    /// moves under `new`. Missing rows are not an error.
    pub fn rename_folder(&self, old: &Path, new: &Path) -> Result<()> {
        let (old, new) = (path_to_db(old), path_to_db(new));
        let old = old.trim_end_matches(is_separator).to_owned();
        let new = new.trim_end_matches(is_separator).to_owned();
        if old == new || old.is_empty() {
            return Ok(());
        }
        let len = old.chars().count() as i64;
        self.write(|tx| {
            for (table, column) in [
                ("media_path", "path"),
                ("image_scan", "path"),
                ("image_scan", "folder"),
                ("audio_scan", "path"),
                ("audio_scan", "folder"),
                ("file_scan", "path"),
                ("photo_hash", "path"),
                ("folder_order", "path"),
                ("folder_order", "folder"),
                ("channel", "path"),
                ("hidden_folder", "path"),
                ("folder_speed", "path"),
            ] {
                // Whole path or a path below it: the next character is a separator.
                let sql = format!(
                    "UPDATE OR REPLACE {table} SET {column} = ?2 || substr({column}, ?3 + 1)
                     WHERE substr({column}, 1, ?3) = ?1
                       AND (length({column}) = ?3 OR substr({column}, ?3 + 1, 1) IN ('/', char(92)))"
                );
                tx.execute(&sql, params![old, new, len]).db()?;
            }
            Ok(())
        })
    }

    /// Forgets recorded paths whose file now has a different size than the media recorded
    /// for it (the file was replaced, or the path was attached to the wrong media). Missing
    /// files are kept: the drive may just be disconnected. Returns how many were removed.
    /// Watched and only remembered paths alike. Only database rows are touched.
    pub fn prune_mismatched_paths(&self) -> Result<usize> {
        let rows: Vec<(String, String)> = {
            let conn = self.lock();
            let mut stmt = conn.prepare("SELECT media, path FROM media_path").db()?;
            query_rows(&mut stmt, [], |row| Ok((row.get(0)?, row.get(1)?)))?
        };
        // Files are checked without holding the lock (a slow drive shouldn't block the app).
        let wrong: Vec<(String, String)> = rows
            .into_iter()
            .filter(|(media, path)| {
                let Ok(id) = media.parse::<MediaId>() else {
                    return false;
                };
                std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() != id.size())
            })
            .collect();
        self.write(|tx| {
            for (media, path) in &wrong {
                tx.execute(
                    "DELETE FROM media_path WHERE media = ?1 AND path = ?2",
                    [media, path],
                )
                .db()?;
            }
            Ok(wrong.len())
        })
    }

    /// Paths `media` is known at (opened or remembered), most recently seen first.
    pub fn paths(&self, media: &MediaId) -> Result<Vec<PathBuf>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT path FROM media_path WHERE media = ?1 ORDER BY seq DESC")
            .db()?;
        query_rows(&mut stmt, [media.as_str()], |row| {
            row.get::<_, String>(0).map(PathBuf::from)
        })
    }

    /// Every path the library knows a video or a photo at (opened or remembered), each once, in
    /// no particular order. The duplicate finder starts from these (D-069). Songs are not
    /// among them: audio is a scope of its own (D-083).
    pub fn known_paths(&self) -> Result<Vec<PathBuf>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT p.path FROM media_path p JOIN media m ON m.id = p.media
                 WHERE m.kind IN (0, 1)",
            )
            .db()?;
        query_rows(&mut stmt, [], |row| {
            row.get::<_, String>(0).map(PathBuf::from)
        })
    }
}

/// Both separators count on every OS, so a library holding Windows paths reads the same anywhere.
fn is_separator(c: char) -> bool {
    c == '/' || c == '\\'
}

/// The stored form of a folder: trailing separators removed, except that a root keeps one
/// (`/`, `\`, `C:\`, `\\?\C:\`). Nothing else changes (no case folding, no `..` resolution).
pub(crate) fn normalize_dir(dir: &str) -> String {
    let trimmed = dir.trim_end_matches(is_separator);
    if trimmed.len() == dir.len() {
        return dir.to_owned();
    }
    let last = trimmed.rsplit(is_separator).next().unwrap_or(trimmed);
    let drive = last.len() == 2 && last.ends_with(':') && last.as_bytes()[0].is_ascii_alphabetic();
    if trimmed.is_empty() || drive {
        // Keep the first removed separator (ASCII, so one byte).
        dir[..=trimmed.len()].to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// The folder holding a stored file path, normalized like [`normalize_dir`]; `None` for a bare
/// file name.
pub(crate) fn parent_dir(path: &str) -> Option<String> {
    let end = path.rfind(is_separator)?;
    Some(normalize_dir(&path[..=end]))
}

/// Display name of a normalized folder: its last component, or the whole path for `/`.
pub(crate) fn dir_name(dir: &str) -> String {
    match dir
        .trim_end_matches(is_separator)
        .rsplit(is_separator)
        .next()
    {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => dir.to_owned(),
    }
}

/// Lossy like [`path_to_db`], then [`normalize_dir`].
pub(crate) fn dir_to_db(dir: &Path) -> String {
    normalize_dir(&path_to_db(dir))
}

/// The statement of [`forget_unused_paths`], with `$filter` narrowing the rows.
macro_rules! forget_sql {
    ($filter:literal) => {
        concat!(
            "DELETE FROM media_path WHERE watched = 0 ",
            $filter,
            " AND NOT EXISTS (SELECT 1 FROM favorite f WHERE f.media = media_path.media)
              AND NOT EXISTS (SELECT 1 FROM playlist_item i WHERE i.media = media_path.media)
              AND NOT EXISTS (SELECT 1 FROM not_interested n WHERE n.media = media_path.media)
              AND NOT EXISTS (SELECT 1 FROM file_tag t WHERE t.media = media_path.media)
              AND NOT EXISTS (SELECT 1 FROM memo o WHERE o.media = media_path.media)"
        )
    };
}

/// Forgets the only remembered paths (`watched = 0`) of media that are now in neither a
/// playlist nor the favorites, not marked not interested, without tags and without a memo: of
/// `media`, or of every media when `None`. Such a path was kept only so those lists could show (or recognize) the video.
/// Two statements, so the per-media one can use the `media` index.
pub(crate) fn forget_unused_paths(conn: &Connection, media: Option<&MediaId>) -> Result<()> {
    match media {
        Some(media) => conn.execute(forget_sql!("AND media = ?1"), [media.as_str()]),
        None => conn.execute(forget_sql!(""), []),
    }
    .db()?;
    Ok(())
}

/// [`forget_unused_paths`] for every media of a visual kind (videos and photos), what the
/// History page's clear takes: songs and spoken audio keep their paths (D-083).
pub(crate) fn forget_unused_visual_paths(conn: &Connection) -> Result<()> {
    conn.execute(
        forget_sql!("AND media IN (SELECT id FROM media WHERE kind IN (0, 1))"),
        [],
    )
    .db()?;
    Ok(())
}

/// Lossy for paths that are not valid UTF-8; see the crate docs.
pub(crate) fn path_to_db(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `dir` in the form the library records paths in (real case, no symlinks in between), as far
/// as the file system tells; otherwise as given.
pub(crate) fn resolve_dir(dir: &Path) -> PathBuf {
    std::fs::canonicalize(dir)
        .map(|p| strip_verbatim(&p))
        .unwrap_or_else(|_| dir.to_path_buf())
}

/// Windows' `\\?\C:\...` form back to `C:\...` (the library stores the plain one).
fn strip_verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}
