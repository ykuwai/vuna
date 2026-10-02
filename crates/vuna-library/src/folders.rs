//! Folders: recent, hidden and saved ones, each folder's speed and the order of its videos.

use crate::paths::{dir_name, dir_to_db, path_to_db};
use crate::{DbExt, Library, Result, StoredKinds, now, query_rows, sql_int};
use rusqlite::{OptionalExtension, Params, Statement, params};
use std::path::{Path, PathBuf};

/// A folder shown on Home or in the sidebar.
#[derive(Debug, Clone, PartialEq)]
pub struct FolderEntry {
    pub path: PathBuf,
    /// Unix seconds: last video opened there (recent folders) or when it was added (saved).
    pub last_used: i64,
}

impl Library {
    /// The order the user gave the videos of `dir` in the player's side panel, first to last
    /// (D-060). Empty when the folder is in its automatic order. Files removed or renamed
    /// outside vuna may still be listed; the caller matches them against the folder.
    pub fn folder_order(&self, dir: &Path) -> Result<Vec<PathBuf>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT path FROM folder_order WHERE folder = ?1 ORDER BY position")
            .db()?;
        query_rows(&mut stmt, [dir_to_db(dir)], |row| {
            row.get::<_, String>(0).map(PathBuf::from)
        })
    }

    /// Remembers `order` as the order of `dir`'s videos, replacing any earlier one. An empty
    /// list forgets the order. Idempotent; a path listed twice keeps its first place.
    pub fn set_folder_order(&self, dir: &Path, order: &[PathBuf]) -> Result<()> {
        let folder = dir_to_db(dir);
        self.write(|tx| {
            tx.execute("DELETE FROM folder_order WHERE folder = ?1", [&folder])
                .db()?;
            let mut stmt = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO folder_order (folder, path, position)
                     VALUES (?1, ?2, ?3)",
                )
                .db()?;
            for (position, path) in order.iter().enumerate() {
                stmt.execute(params![folder, path_to_db(path), sql_int(position)])
                    .db()?;
            }
            Ok(())
        })
    }

    /// Folders that recently held opened videos, most recent first, excluding hidden ones.
    /// A folder's time is the latest `last_seen` of any watched path inside it (direct children
    /// only); paths that were only remembered do not count.
    ///
    /// Folders come from the stored path strings with both `/` and `\` as separators, so Windows
    /// paths group the same way on every OS. A folder has no trailing separator unless it is a
    /// root (`/`, `C:\`). Equal times go to the folder something was opened in most recently.
    pub fn recent_folders(&self, limit: usize) -> Result<Vec<FolderEntry>> {
        self.recent_folders_kinds(StoredKinds::VIDEO, limit)
    }

    /// [`Library::recent_folders`] counting only watched paths of media of the given kinds
    /// (`recent_folders` is `StoredKinds::VIDEO`, so viewing a photo does not make its folder
    /// a recent video folder).
    pub fn recent_folders_kinds(
        &self,
        kinds: StoredKinds,
        limit: usize,
    ) -> Result<Vec<FolderEntry>> {
        let limit = sql_int(limit);
        macro_rules! sql {
            ($kinds:literal) => {
                concat!(
                    "SELECT dir, MAX(last_seen) AS used, MAX(seq) AS recency
                 FROM (SELECT vuna_parent_dir(p.path) AS dir, p.last_seen, p.seq
                       FROM media_path p JOIN media m ON m.id = p.media
                       WHERE p.watched = 1 AND ",
                    $kinds,
                    ")
                 WHERE dir IS NOT NULL
                 GROUP BY dir
                 HAVING dir NOT IN (SELECT path FROM hidden_folder)
                 ORDER BY used DESC, recency DESC, dir
                 LIMIT ?1"
                )
            };
        }
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(by_kinds!(kinds, sql)).db()?;
        folder_entries(&mut stmt, [limit])
    }

    /// Hidden from Home with [`Library::hide_folder`].
    pub fn is_folder_hidden(&self, dir: &Path) -> Result<bool> {
        let conn = self.lock();
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM hidden_folder WHERE path = ?1)",
            [dir_to_db(dir)],
            |row| row.get(0),
        )
        .db()
    }

    /// Hides a folder from the recent-folders list (x on Home). Opening a video there later does
    /// not bring it back; `unhide_folder` does.
    ///
    /// Only that exact folder is hidden, not its subfolders; a trailing separator is ignored.
    /// Idempotent.
    pub fn hide_folder(&self, dir: &Path) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO hidden_folder (path, hidden_at) VALUES (?1, ?2)
             ON CONFLICT (path) DO NOTHING",
            params![dir_to_db(dir), now()],
        )
        .db()?;
        Ok(())
    }

    /// A folder that is not hidden is not an error.
    pub fn unhide_folder(&self, dir: &Path) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM hidden_folder WHERE path = ?1",
            [dir_to_db(dir)],
        )
        .db()?;
        Ok(())
    }

    /// Folders the user added with "Open folder" (listed in the sidebar), in add order.
    ///
    /// `FolderEntry.last_used` is the add time (0 for folders registered before schema v3).
    pub fn saved_folders(&self) -> Result<Vec<FolderEntry>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached("SELECT path, created_at FROM channel ORDER BY sort, id")
            .db()?;
        folder_entries(&mut stmt, [])
    }

    /// Adds (or re-adds, which also unhides) a folder; returns it.
    ///
    /// Re-adding a saved folder keeps its place in the list, its add time and its name. The
    /// path is normalized like [`Library::hide_folder`]'s.
    pub fn save_folder(&self, dir: &Path) -> Result<FolderEntry> {
        let dir = dir_to_db(dir);
        self.write(|tx| {
            tx.execute(
                "INSERT INTO channel (path, name, sort, created_at)
                 VALUES (?1, ?2, (SELECT COALESCE(MAX(sort), 0) + 1 FROM channel), ?3)
                 ON CONFLICT (path) DO NOTHING",
                params![dir, dir_name(&dir), now()],
            )
            .db()?;
            tx.execute("DELETE FROM hidden_folder WHERE path = ?1", [&dir])
                .db()?;
            let last_used = tx
                .query_row(
                    "SELECT created_at FROM channel WHERE path = ?1",
                    [&dir],
                    |row| row.get(0),
                )
                .db()?;
            Ok(FolderEntry {
                path: PathBuf::from(&dir),
                last_used,
            })
        })
    }

    /// A folder that is not saved is not an error. Only the entry goes; files are untouched.
    pub fn remove_saved_folder(&self, dir: &Path) -> Result<()> {
        let conn = self.lock();
        conn.execute("DELETE FROM channel WHERE path = ?1", [dir_to_db(dir)])
            .db()?;
        Ok(())
    }

    /// The playback speed remembered for videos in `dir` (D-044), or `None` for normal speed.
    /// The folder is normalized like [`Library::hide_folder`]'s.
    pub fn folder_speed(&self, dir: &Path) -> Result<Option<f64>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT speed FROM folder_speed WHERE path = ?1",
            [dir_to_db(dir)],
            |row| row.get(0),
        )
        .optional()
        .db()
    }

    /// Remembers `speed` for `dir`. Normal speed (1.0), or anything that is not a positive
    /// finite number, forgets it. Idempotent.
    pub fn set_folder_speed(&self, dir: &Path, speed: f64) -> Result<()> {
        let conn = self.lock();
        if !speed.is_finite() || speed <= 0.0 || (speed - 1.0).abs() < 1e-6 {
            conn.execute("DELETE FROM folder_speed WHERE path = ?1", [dir_to_db(dir)])
                .db()?;
        } else {
            conn.execute(
                "INSERT INTO folder_speed (path, speed, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (path) DO UPDATE SET
                     speed = excluded.speed, updated_at = excluded.updated_at",
                params![dir_to_db(dir), speed, now()],
            )
            .db()?;
        }
        Ok(())
    }
}

/// Runs a query whose first two columns are a folder path and a unix time.
fn folder_entries(stmt: &mut Statement<'_>, params: impl Params) -> Result<Vec<FolderEntry>> {
    query_rows(stmt, params, |row| {
        Ok(FolderEntry {
            path: PathBuf::from(row.get::<_, String>(0)?),
            last_used: row.get(1)?,
        })
    })
}
