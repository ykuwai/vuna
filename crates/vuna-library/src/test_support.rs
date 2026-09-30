//! Helpers the unit tests share. Temp directories only; never the real data directory.

use crate::{DB_FILE, KnownMedia, Library, schema};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use vuna_core::MediaId;

pub(crate) fn id(n: u128) -> MediaId {
    MediaId::v1(1000 + n as u64, n)
}

pub(crate) fn open_temp() -> (tempfile::TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::open(&dir.path().join(DB_FILE)).unwrap();
    (dir, lib)
}

pub(crate) fn media_ids(hits: &[KnownMedia]) -> Vec<MediaId> {
    hits.iter().map(|h| h.media.clone()).collect()
}

/// A database as the build of schema `version` left it: the frozen migrations up to it applied
/// and nothing else, so a test can insert old-format rows before [`Library::open`] migrates.
pub(crate) fn db_at(path: &Path, version: usize) -> Connection {
    let conn = Connection::open(path).unwrap();
    for step in &schema::MIGRATIONS[..version] {
        conn.execute_batch(step).unwrap();
    }
    conn.pragma_update(None, "user_version", version as i64)
        .unwrap();
    conn
}

/// Deterministic bytes; `seed` makes different files.
pub(crate) fn bytes(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| ((i.wrapping_mul(31).wrapping_add(7)) % 251) as u8 ^ seed)
        .collect()
}

/// Writes `data` to `path`, creating its folders.
pub(crate) fn write(path: &Path, data: &[u8]) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, data).unwrap();
    path.to_path_buf()
}
