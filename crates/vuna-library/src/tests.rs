//! Tests that need the connection itself. Behaviour through the public API is tested in
//! `tests/library.rs`. Temp directories only; never the real data directory.

use super::*;

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Library>();
};

fn id(n: u128) -> MediaId {
    MediaId::v1(1000 + n as u64, n)
}

fn open_temp() -> (tempfile::TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::open(&dir.path().join(DB_FILE)).unwrap();
    (dir, lib)
}

fn pragma<T: rusqlite::types::FromSql>(lib: &Library, name: &str) -> T {
    lib.lock()
        .pragma_query_value(None, name, |row| row.get(0))
        .unwrap()
}

#[test]
fn connection_settings() {
    let (_dir, lib) = open_temp();
    assert_eq!(pragma::<String>(&lib, "journal_mode"), "wal");
    assert_eq!(pragma::<i64>(&lib, "foreign_keys"), 1);
    assert_eq!(pragma::<i64>(&lib, "busy_timeout"), 5000);
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    assert_eq!(schema::LATEST, 1);
}

#[test]
fn foreign_keys_are_enforced() {
    let (_dir, lib) = open_temp();
    let err = lib.lock().execute(
        "INSERT INTO bookmark (media, time, created_at) VALUES ('v1:1:x', 1.0, 0)",
        [],
    );
    assert!(err.is_err());
}

#[test]
fn reopen_keeps_data_and_version() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    {
        let lib = Library::open(&path).unwrap();
        lib.add_bookmark(&id(1), 12.0, Some("kept")).unwrap();
    }
    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), 1);
    assert_eq!(
        lib.bookmarks(&id(1)).unwrap()[0].title.as_deref(),
        Some("kept")
    );
}

#[test]
fn newer_schema_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    assert!(matches!(Library::open(&path), Err(Error::Db(_))));
}

#[test]
fn record_open_keeps_first_seen() {
    let (_dir, lib) = open_temp();
    let media = id(1);
    lib.record_open(&media, Path::new("/v/a.mkv"), "A", None)
        .unwrap();
    lib.lock()
        .execute("UPDATE media SET first_seen = 42", [])
        .unwrap();
    lib.record_open(&media, Path::new("/v/b.mkv"), "B", Some(10.0))
        .unwrap();
    let first_seen: i64 = lib
        .lock()
        .query_row("SELECT first_seen FROM media", [], |row| row.get(0))
        .unwrap();
    assert_eq!(first_seen, 42);
}

#[test]
fn channel_table_exists() {
    let (_dir, lib) = open_temp();
    lib.lock()
        .execute(
            "INSERT INTO channel (path, name, color, icon, sort) VALUES ('/v', 'V', '#f00', 'film', 1)",
            [],
        )
        .unwrap();
}
