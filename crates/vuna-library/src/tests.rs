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
    assert_eq!(schema::LATEST, 2);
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
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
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
fn next_schema_version_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", schema::LATEST + 1)
        .unwrap();
    assert!(matches!(Library::open(&path), Err(Error::Db(_))));
}

#[test]
fn v1_database_migrates_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let (a, b) = (id(1), id(2));
    {
        // A database as the v1 build left it: the frozen v1 schema, rows without the new columns.
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(schema::V1).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute(
            "INSERT INTO media (id, title, duration, first_seen) VALUES (?1, 'Old', 120.0, 7)",
            [a.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO media_path (media, path, last_seen, seq) VALUES (?1, '/v/old.mkv', 8, 1)",
            [a.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO playback (media, position, duration, updated_at, play_count)
             VALUES (?1, 33.5, 120.0, 9, 4)",
            [a.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO favorite (media, created_at) VALUES (?1, 10)",
            [a.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bookmark (media, time, title, note, created_at)
             VALUES (?1, 12.0, 'kept', 'a note', 11)",
            [a.as_str()],
        )
        .unwrap();
    }

    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), 2);

    let hits = lib.search("", 10).unwrap();
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert_eq!(
        (&hit.media, hit.path.as_path(), hit.title.as_str()),
        (&a, Path::new("/v/old.mkv"), "Old")
    );
    assert_eq!(
        (hit.duration, hit.last_opened, hit.thumbnail_time),
        (Some(120.0), 8, None)
    );
    let rec = lib.playback(&a).unwrap().unwrap();
    assert_eq!((rec.position, rec.play_count), (33.5, 4));
    assert!(lib.is_favorite(&a).unwrap());
    let old = lib.bookmarks(&a).unwrap();
    assert_eq!(old.len(), 1);
    assert_eq!(
        (
            old[0].title.as_deref(),
            old[0].note.as_deref(),
            old[0].created_at
        ),
        (Some("kept"), Some("a note"), 11)
    );
    assert_eq!(
        old[0].kind,
        BookmarkKind::User,
        "v1 bookmarks are user ones"
    );

    // The new columns work on migrated rows and on new ones.
    assert_eq!(lib.thumbnail_time(&a).unwrap(), None);
    lib.set_thumbnail_time(&a, Some(40.0)).unwrap();
    assert_eq!(lib.search("", 10).unwrap()[0].thumbnail_time, Some(40.0));
    let scenes = lib.replace_scene_bookmarks(&a, &[5.0, 50.0]).unwrap();
    assert_eq!(scenes.len(), 2);
    lib.add_bookmark_kind(&b, 1.0, None, BookmarkKind::Scene)
        .unwrap();
    assert_eq!(lib.bookmarks(&b).unwrap()[0].kind, BookmarkKind::Scene);
    assert_eq!(lib.bookmarks(&a).unwrap().len(), 3);

    // Reopening a migrated database is a no-op.
    drop(lib);
    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), 2);
    assert_eq!(lib.thumbnail_time(&a).unwrap(), Some(40.0));
}

#[test]
fn bookmark_kind_is_constrained() {
    let (_dir, lib) = open_temp();
    lib.add_bookmark(&id(1), 1.0, None).unwrap();
    let err = lib.lock().execute(
        "INSERT INTO bookmark (media, time, created_at, kind) VALUES (?1, 2.0, 0, 'chapter')",
        [id(1).as_str()],
    );
    assert!(err.is_err());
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

#[test]
fn rename_path_merge_keeps_newer_last_seen() {
    let (_dir, lib) = open_temp();
    let (a, b) = (id(1), id(2));
    for (media, path) in [
        (&a, "/v/old.mkv"),
        (&a, "/v/new.mkv"),
        (&b, "/v/old.mkv"),
        (&b, "/v/new.mkv"),
    ] {
        lib.record_open(media, Path::new(path), "", None).unwrap();
    }
    let set = |media: &MediaId, path: &str, last_seen: i64| {
        lib.lock()
            .execute(
                "UPDATE media_path SET last_seen = ?3 WHERE media = ?1 AND path = ?2",
                params![media.as_str(), path, last_seen],
            )
            .unwrap();
    };
    // a: the old path was seen later; b: the new path was.
    set(&a, "/v/old.mkv", 500);
    set(&a, "/v/new.mkv", 100);
    set(&b, "/v/old.mkv", 100);
    set(&b, "/v/new.mkv", 500);

    lib.rename_path(Path::new("/v/old.mkv"), Path::new("/v/new.mkv"))
        .unwrap();
    let rows: Vec<(String, String, i64)> = lib
        .lock()
        .prepare("SELECT media, path, last_seen FROM media_path ORDER BY media")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (a.as_str().to_owned(), "/v/new.mkv".to_owned(), 500),
            (b.as_str().to_owned(), "/v/new.mkv".to_owned(), 500),
        ]
    );
}
