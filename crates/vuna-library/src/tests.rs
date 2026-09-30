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
    assert_eq!(schema::LATEST, 12);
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
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);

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
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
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

#[test]
fn folder_normalization() {
    for (given, want) in [
        ("/v", "/v"),
        ("/v/", "/v"),
        ("/v//", "/v"),
        ("/", "/"),
        ("//", "/"),
        (r"C:\Videos", r"C:\Videos"),
        (r"C:\Videos\", r"C:\Videos"),
        (r"C:\", r"C:\"),
        ("C:/", "C:/"),
        ("C:", "C:"),
        (r"\\srv\share\", r"\\srv\share"),
        (r"\\?\C:\", r"\\?\C:\"),
        ("", ""),
    ] {
        assert_eq!(normalize_dir(given), want, "{given:?}");
    }
}

#[test]
fn parent_dir_handles_both_separators() {
    for (path, want) in [
        ("/a.mkv", Some("/")),
        ("/v/a.mkv", Some("/v")),
        ("/v//a.mkv", Some("/v")),
        (r"C:\a.mkv", Some(r"C:\")),
        (r"C:\Videos\a.mkv", Some(r"C:\Videos")),
        ("C:/Videos/a.mkv", Some("C:/Videos")),
        (r"D:\Mixed/dir\a.mkv", Some(r"D:\Mixed/dir")),
        (r"\\srv\share\a.mkv", Some(r"\\srv\share")),
        ("a.mkv", None),
        ("", None),
    ] {
        assert_eq!(parent_dir(path).as_deref(), want, "{path:?}");
    }
    for (dir, want) in [
        ("/v/Anime", "Anime"),
        (r"C:\Videos", "Videos"),
        (r"C:\", "C:"),
        ("/", "/"),
    ] {
        assert_eq!(dir_name(dir), want, "{dir:?}");
    }
}

#[test]
fn history_paging_is_stable_on_equal_seq() {
    let (_dir, lib) = open_temp();
    for n in 0..6 {
        lib.record_open(&id(n), Path::new(&format!("/v/{n}.mkv")), "", None)
            .unwrap();
    }
    // Rows copied from another database or written by an older build could share a `seq`.
    lib.lock()
        .execute("UPDATE media_path SET seq = 1", [])
        .unwrap();
    let all = lib.history(usize::MAX, 0).unwrap();
    assert_eq!(all.len(), 6);
    assert_eq!(all, lib.search("", 6).unwrap());
    let paged: Vec<KnownMedia> = (0..3)
        .flat_map(|page| lib.history(2, page * 2).unwrap())
        .collect();
    assert_eq!(paged, all);
}

#[test]
fn v2_database_migrates_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let a = id(1);
    {
        // A database as the v2 build left it: the frozen v1 + v2 schema.
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(schema::V1).unwrap();
        conn.execute_batch(schema::V2).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        conn.execute(
            "INSERT INTO media (id, title, duration, first_seen, thumb_time)
             VALUES (?1, 'Old', 120.0, 7, 30.0)",
            [a.as_str()],
        )
        .unwrap();
        conn.execute(
            r"INSERT INTO media_path (media, path, last_seen, seq) VALUES
                 (?1, '/v/old.mkv', 8, 1),
                 (?1, 'D:\anime\old.mkv', 9, 2)",
            [a.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel (path, name, color, sort) VALUES ('/v/pinned', 'Pinned', '#fff', 3)",
            [],
        )
        .unwrap();
    }

    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);

    let old = FolderEntry {
        path: PathBuf::from("/v/pinned"),
        last_used: 0,
    };
    assert_eq!(lib.saved_folders().unwrap(), vec![old.clone()]);
    let history = lib.history(10, 0).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(
        (history[0].path.as_path(), history[0].thumbnail_time),
        (Path::new(r"D:\anime\old.mkv"), Some(30.0))
    );
    assert_eq!(
        lib.recent_folders(10).unwrap(),
        vec![
            FolderEntry {
                path: PathBuf::from(r"D:\anime"),
                last_used: 9
            },
            FolderEntry {
                path: PathBuf::from("/v"),
                last_used: 8
            },
        ]
    );

    // The new table and column work on the migrated database.
    lib.hide_folder(Path::new("/v")).unwrap();
    assert_eq!(lib.recent_folders(10).unwrap().len(), 1);
    let added = lib.save_folder(Path::new("/v")).unwrap();
    assert!(added.last_used > 0);
    assert_eq!(lib.recent_folders(10).unwrap().len(), 2, "saving unhides");
    assert_eq!(lib.saved_folders().unwrap(), vec![old, added.clone()]);
    let (name, sort): (String, i64) = lib
        .lock()
        .query_row(
            "SELECT name, sort FROM channel WHERE path = '/v'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        (name.as_str(), sort),
        ("v", 4),
        "appended after the old sort"
    );

    // Reopening a migrated database is a no-op.
    drop(lib);
    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    assert_eq!(lib.saved_folders().unwrap().len(), 2);
}

#[test]
fn v3_database_migrates_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let (a, b) = (id(1), id(2));
    {
        // A database as the v3 build left it: the frozen v1 + v2 + v3 schema.
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(schema::V1).unwrap();
        conn.execute_batch(schema::V2).unwrap();
        conn.execute_batch(schema::V3).unwrap();
        conn.pragma_update(None, "user_version", 3).unwrap();
        for (media, title, file, seq) in [(&a, "A", "/v/a.mkv", 1), (&b, "B", "/v/b.mkv", 2)] {
            conn.execute(
                "INSERT INTO media (id, title, duration, first_seen, thumb_time)
                 VALUES (?1, ?2, 60.0, 7, 5.0)",
                params![media.as_str(), title],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO media_path (media, path, last_seen, seq) VALUES (?1, ?2, 8, ?3)",
                params![media.as_str(), file, seq],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO favorite (media, created_at) VALUES (?1, 10)",
            [a.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bookmark (media, time, title, created_at, kind)
             VALUES (?1, 12.0, 'kept', 11, 'scene')",
            [a.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO hidden_folder (path, hidden_at) VALUES ('/hidden', 12)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel (path, name, sort, created_at) VALUES ('/v', 'v', 1, 13)",
            [],
        )
        .unwrap();
    }

    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);

    // Old data is intact.
    assert_eq!(
        media_ids(&lib.history(10, 0).unwrap()),
        vec![b.clone(), a.clone()]
    );
    assert_eq!(media_ids(&lib.favorites(10, 0).unwrap()), vec![a.clone()]);
    let bookmarks = lib.bookmarks(&a).unwrap();
    assert_eq!(
        (bookmarks[0].title.as_deref(), bookmarks[0].kind),
        (Some("kept"), BookmarkKind::Scene)
    );
    assert_eq!(
        lib.saved_folders().unwrap(),
        vec![FolderEntry {
            path: PathBuf::from("/v"),
            last_used: 13
        }]
    );
    lib.save_folder(Path::new("/hidden")).unwrap();
    assert_eq!(lib.saved_folders().unwrap().len(), 2);

    // The new tables work on the migrated database.
    let list = lib.create_playlist("Mix").unwrap();
    lib.add_to_playlist(list, &b).unwrap();
    lib.add_to_playlist(list, &a).unwrap();
    assert_eq!(
        media_ids(&lib.playlist_items(list).unwrap()),
        vec![b.clone(), a.clone()]
    );
    assert_eq!(lib.playlists_containing(&a).unwrap(), vec![list]);

    // Reopening a migrated database is a no-op.
    drop(lib);
    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    assert_eq!(lib.playlist_items(list).unwrap().len(), 2);
}

fn media_ids(hits: &[KnownMedia]) -> Vec<MediaId> {
    hits.iter().map(|h| h.media.clone()).collect()
}

#[test]
fn playlists_keep_the_users_order() {
    let (_dir, lib) = open_temp();
    let (x, y, z) = (
        lib.create_playlist("X").unwrap(),
        lib.create_playlist("Y").unwrap(),
        lib.create_playlist("Z").unwrap(),
    );
    let order =
        |lib: &Library| -> Vec<i64> { lib.playlists().unwrap().iter().map(|p| p.id).collect() };
    // A new playlist goes to the top.
    assert_eq!(order(&lib), vec![z, y, x]);

    let age = |lib: &Library| {
        lib.lock()
            .execute("UPDATE playlist SET updated_at = 100 + id", [])
            .unwrap();
    };
    let updated_at = |lib: &Library, id: i64| -> i64 {
        lib.lock()
            .query_row("SELECT updated_at FROM playlist WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
    };
    let media = id(1);
    lib.record_open(&media, Path::new("/v/a.mkv"), "", None)
        .unwrap();

    // Changes mark the playlist as updated but leave it where the user put it.
    age(&lib);
    lib.add_to_playlist(x, &media).unwrap();
    assert!(updated_at(&lib, x) > 100 + x);
    age(&lib);
    lib.rename_playlist(y, "Why").unwrap();
    assert!(updated_at(&lib, y) > 100 + y);
    age(&lib);
    lib.add_to_playlist(z, &id(2)).unwrap();
    lib.move_in_playlist(z, &id(2), 0).unwrap();
    lib.remove_from_playlist(x, &media).unwrap();
    assert!(updated_at(&lib, x) > 100 + x);
    assert_eq!(order(&lib), vec![z, y, x]);

    // No-ops don't count as changes.
    age(&lib);
    lib.add_to_playlist(z, &id(2)).unwrap();
    lib.remove_from_playlist(x, &media).unwrap();
    assert_eq!(updated_at(&lib, z), 100 + z);
    assert_eq!(updated_at(&lib, x), 100 + x);

    // Moving: by index in the listed order, past the end means last. Not an update.
    lib.move_playlist(x, 0).unwrap();
    assert_eq!(order(&lib), vec![x, z, y]);
    lib.move_playlist(x, 1).unwrap();
    assert_eq!(order(&lib), vec![z, x, y]);
    lib.move_playlist(z, 99).unwrap();
    assert_eq!(order(&lib), vec![x, y, z]);
    assert_eq!(updated_at(&lib, x), 100 + x);
    // Still on top after moves, and deleting keeps the others' order.
    let w = lib.create_playlist("W").unwrap();
    assert_eq!(order(&lib), vec![w, x, y, z]);
    lib.delete_playlist(y).unwrap();
    assert_eq!(order(&lib), vec![w, x, z]);
    assert!(matches!(lib.move_playlist(y, 0), Err(Error::NotFound)));
}

#[test]
fn v5_database_migrates_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    {
        // A database as the v5 build left it, with playlists changed at different times.
        let conn = Connection::open(&path).unwrap();
        for step in [schema::V1, schema::V2, schema::V3, schema::V4, schema::V5] {
            conn.execute_batch(step).unwrap();
        }
        conn.pragma_update(None, "user_version", 5).unwrap();
        for (id, name, updated_at) in [
            (1, "old", 10),
            (2, "newest", 30),
            (3, "tie a", 20),
            (4, "tie b", 20),
        ] {
            conn.execute(
                "INSERT INTO playlist (id, name, created_at, updated_at) VALUES (?1, ?2, 1, ?3)",
                params![id, name, updated_at],
            )
            .unwrap();
        }
    }

    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    // The order shown before the upgrade (most recently changed first) is kept.
    let order =
        |lib: &Library| -> Vec<i64> { lib.playlists().unwrap().iter().map(|p| p.id).collect() };
    assert_eq!(order(&lib), vec![2, 4, 3, 1]);
    let new = lib.create_playlist("new").unwrap();
    assert_eq!(order(&lib), vec![new, 2, 4, 3, 1]);
    lib.move_playlist(1, 0).unwrap();
    assert_eq!(order(&lib), vec![1, new, 2, 4, 3]);

    drop(lib);
    let lib = Library::open(&path).unwrap();
    assert_eq!(order(&lib), vec![1, new, 2, 4, 3]);
}

#[test]
fn v6_database_migrates_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let (a, b) = (id(1), id(2));
    {
        // A database as the v6 build left it: every known path came from opening the file.
        let conn = Connection::open(&path).unwrap();
        for step in [
            schema::V1,
            schema::V2,
            schema::V3,
            schema::V4,
            schema::V5,
            schema::V6,
        ] {
            conn.execute_batch(step).unwrap();
        }
        conn.pragma_update(None, "user_version", 6).unwrap();
        for (m, title) in [(&a, "A"), (&b, "B")] {
            conn.execute(
                "INSERT INTO media (id, title, first_seen) VALUES (?1, ?2, 1)",
                params![m.as_str(), title],
            )
            .unwrap();
        }
        for (m, file, seen, seq) in [
            (&a, "/v/a.mkv", 10, 1),
            (&b, "/w/b.mkv", 20, 2),
            (&a, "/nas/a.mkv", 30, 3),
        ] {
            conn.execute(
                "INSERT INTO media_path (media, path, last_seen, seq) VALUES (?1, ?2, ?3, ?4)",
                params![m.as_str(), file, seen, seq],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO playlist (id, name, created_at, updated_at) VALUES (1, 'P', 1, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO playlist_item (playlist, media, position, added_at) VALUES (1, ?1, 0, 1)",
            [b.as_str()],
        )
        .unwrap();
    }

    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    let unwatched: i64 = lib
        .lock()
        .query_row(
            "SELECT COUNT(*) FROM media_path WHERE watched <> 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(unwatched, 0, "every existing path was opened");
    // The history and the recent folders read as before.
    let history = lib.history(10, 0).unwrap();
    assert_eq!(media_ids(&history), vec![a.clone(), b.clone()]);
    assert_eq!(history[0].path, PathBuf::from("/nas/a.mkv"));
    let folders: Vec<PathBuf> = lib
        .recent_folders(10)
        .unwrap()
        .into_iter()
        .map(|f| f.path)
        .collect();
    assert_eq!(
        folders,
        vec![
            PathBuf::from("/nas"),
            PathBuf::from("/w"),
            PathBuf::from("/v")
        ]
    );

    // A playlist item leaves the history but stays listed.
    lib.remove_from_history(&b).unwrap();
    assert_eq!(media_ids(&lib.history(10, 0).unwrap()), vec![a]);
    assert_eq!(media_ids(&lib.playlist_items(1).unwrap()), vec![b]);
}

#[test]
fn v7_database_migrates_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let a = id(1);
    {
        let conn = Connection::open(&path).unwrap();
        for step in [
            schema::V1,
            schema::V2,
            schema::V3,
            schema::V4,
            schema::V5,
            schema::V6,
            schema::V7,
        ] {
            conn.execute_batch(step).unwrap();
        }
        conn.pragma_update(None, "user_version", 7).unwrap();
        conn.execute(
            "INSERT INTO media (id, title, first_seen) VALUES (?1, 'A', 1)",
            [a.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO media_path (media, path, last_seen, seq) VALUES (?1, '/v/a.mkv', 1, 1)",
            [a.as_str()],
        )
        .unwrap();
    }

    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    // Nothing is marked after the upgrade; marking works and deleting the media drops it.
    assert_eq!(lib.not_interested().unwrap(), Vec::<MediaId>::new());
    lib.set_not_interested(&a, true).unwrap();
    assert_eq!(
        lib.not_interested_paths().unwrap(),
        [PathBuf::from("/v/a.mkv")]
    );
    lib.lock()
        .execute("DELETE FROM media WHERE id = ?1", [a.as_str()])
        .unwrap();
    assert!(!lib.is_not_interested(&a).unwrap());
}

#[test]
fn deleting_media_rows_cascades_to_playlists() {
    let (_dir, lib) = open_temp();
    let list = lib.create_playlist("P").unwrap();
    lib.add_to_playlist(list, &id(1)).unwrap();
    lib.add_to_playlist(list, &id(2)).unwrap();
    lib.lock()
        .execute("DELETE FROM media WHERE id = ?1", [id(1).as_str()])
        .unwrap();
    assert_eq!(lib.playlists_containing(&id(1)).unwrap(), Vec::<i64>::new());
    assert_eq!(lib.playlists_containing(&id(2)).unwrap(), vec![list]);
    lib.delete_playlist(list).unwrap();
    let items: i64 = lib
        .lock()
        .query_row("SELECT COUNT(*) FROM playlist_item", [], |row| row.get(0))
        .unwrap();
    assert_eq!(items, 0);
}

/// 50k known paths over 1,500 folders (a third Windows-style), 50 of them hidden.
/// `cargo test -p vuna-library --release recent_folders_scale -- --nocapture` prints the timing.
#[test]
fn recent_folders_scale() {
    const PATHS: usize = 50_000;
    const FOLDERS: usize = 1_500;
    const HIDDEN: usize = 50;
    let (_dir, lib) = open_temp();
    let folder = |f: usize| {
        if f.is_multiple_of(3) {
            format!(r"C:\Users\u\Videos\folder {f}")
        } else {
            format!("/home/u/videos/folder {f}")
        }
    };
    {
        let mut conn = lib.lock();
        let tx = conn.transaction().unwrap();
        {
            let mut media = tx
                .prepare("INSERT INTO media (id, first_seen) VALUES (?1, 0)")
                .unwrap();
            let mut path = tx
                .prepare(
                    "INSERT INTO media_path (media, path, last_seen, seq)
                     VALUES (?1, ?2, ?3, ?4)",
                )
                .unwrap();
            for i in 0..PATHS {
                let media_id = id(i as u128);
                let f = i % FOLDERS;
                let sep = if f.is_multiple_of(3) { '\\' } else { '/' };
                media.execute([media_id.as_str()]).unwrap();
                path.execute(params![
                    media_id.as_str(),
                    format!("{}{sep}video {i}.mkv", folder(f)),
                    1_000_000 + i as i64,
                    i as i64 + 1
                ])
                .unwrap();
            }
        }
        tx.commit().unwrap();
    }
    for f in 0..HIDDEN {
        lib.hide_folder(Path::new(&folder(FOLDERS - 1 - f)))
            .unwrap();
    }

    let start = std::time::Instant::now();
    let top = lib.recent_folders(20).unwrap();
    let first = start.elapsed();
    let start = std::time::Instant::now();
    let all = lib.recent_folders(usize::MAX).unwrap();
    let full = start.elapsed();
    eprintln!(
        "recent_folders over {PATHS} paths: top 20 in {first:?}, all {} in {full:?}",
        all.len()
    );

    assert_eq!(all.len(), FOLDERS - HIDDEN);
    // The newest path is i = PATHS - 1, in a folder that is not hidden.
    let newest = (PATHS - 1) % FOLDERS;
    assert!(newest < FOLDERS - HIDDEN);
    assert_eq!(top.len(), 20);
    assert_eq!(top[0].path, PathBuf::from(folder(newest)));
    assert_eq!(top[0].last_used, 1_000_000 + PATHS as i64 - 1);
    assert!(all.windows(2).all(|w| w[0].last_used > w[1].last_used));
    // Loose bound: only something far worse than a scan (e.g. quadratic) gets near it.
    assert!(full < Duration::from_secs(5), "took {full:?}");
}

#[test]
fn favorite_scenes_survive_detection() {
    let (_dir, lib) = open_temp();
    let media = id(1);
    let scenes = lib
        .replace_scene_bookmarks(&media, &[5.0, 10.0, 20.0])
        .unwrap();
    lib.set_bookmark_favorite(scenes[1].id, true).unwrap();
    // A new scan with a cut right next to the starred one keeps the star and drops the cut.
    let fresh = lib
        .replace_scene_bookmarks(&media, &[6.0, 10.1, 30.0])
        .unwrap();
    assert_eq!(
        fresh.iter().map(|b| b.time).collect::<Vec<_>>(),
        [6.0, 30.0]
    );
    let all = lib.bookmarks(&media).unwrap();
    assert_eq!(
        all.iter().map(|b| b.time).collect::<Vec<_>>(),
        [6.0, 10.0, 30.0]
    );
    assert!(all[1].favorite && all[1].kind == BookmarkKind::Scene);
    assert!(!all[0].favorite);
    lib.set_bookmark_favorite(scenes[1].id, false).unwrap();
    assert!(!lib.bookmarks(&media).unwrap()[1].favorite);
    assert!(matches!(
        lib.set_bookmark_favorite(9999, true),
        Err(crate::Error::NotFound)
    ));
}

#[test]
fn scene_scan_is_remembered_per_media() {
    let (_dir, lib) = open_temp();
    let (a, b) = (id(1), id(2));
    assert!(!lib.scenes_scanned(&a).unwrap());
    lib.set_scenes_scanned(&a).unwrap();
    assert!(lib.scenes_scanned(&a).unwrap());
    assert!(!lib.scenes_scanned(&b).unwrap());
    // Setting it again is fine.
    lib.set_scenes_scanned(&a).unwrap();
    assert!(lib.scenes_scanned(&a).unwrap());
}

#[test]
fn v8_database_counts_existing_scene_bookmarks_as_scanned() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let (a, b) = (id(1), id(2));
    {
        let conn = Connection::open(&path).unwrap();
        for step in [
            schema::V1,
            schema::V2,
            schema::V3,
            schema::V4,
            schema::V5,
            schema::V6,
            schema::V7,
            schema::V8,
        ] {
            conn.execute_batch(step).unwrap();
        }
        conn.pragma_update(None, "user_version", 8).unwrap();
        for m in [&a, &b] {
            conn.execute(
                "INSERT INTO media (id, title, first_seen) VALUES (?1, 'A', 1)",
                [m.as_str()],
            )
            .unwrap();
        }
        // `a` was scanned (a scene cut); `b` only has a bookmark of the user's.
        conn.execute(
            "INSERT INTO bookmark (media, time, created_at, kind) VALUES (?1, 5.0, 1, 'scene')",
            [a.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bookmark (media, time, created_at, kind) VALUES (?1, 5.0, 1, 'user')",
            [b.as_str()],
        )
        .unwrap();
    }

    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    assert!(lib.scenes_scanned(&a).unwrap());
    assert!(!lib.scenes_scanned(&b).unwrap());
}

#[test]
fn v10_database_gains_the_folder_order_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let a = id(1);
    {
        let conn = Connection::open(&path).unwrap();
        for step in [
            schema::V1,
            schema::V2,
            schema::V3,
            schema::V4,
            schema::V5,
            schema::V6,
            schema::V7,
            schema::V8,
            schema::V9,
            schema::V10,
        ] {
            conn.execute_batch(step).unwrap();
        }
        conn.pragma_update(None, "user_version", 10).unwrap();
        conn.execute(
            "INSERT INTO media (id, title, first_seen) VALUES (?1, 'Kept', 1)",
            [a.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO folder_speed (path, speed, updated_at) VALUES ('/v', 1.5, 1)",
            [],
        )
        .unwrap();
    }

    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    // Old data is untouched and the new table starts empty.
    assert_eq!(lib.folder_speed(Path::new("/v")).unwrap(), Some(1.5));
    assert!(lib.folder_order(Path::new("/v")).unwrap().is_empty());
    lib.set_folder_order(Path::new("/v"), &[PathBuf::from("/v/b.mp4")])
        .unwrap();
    assert_eq!(
        lib.folder_order(Path::new("/v")).unwrap(),
        [PathBuf::from("/v/b.mp4")]
    );
}

#[test]
fn folder_order_is_kept_per_folder_in_the_given_order() {
    let (_dir, lib) = open_temp();
    let (v, w) = (Path::new("/v"), Path::new("/w/"));
    let order: Vec<PathBuf> = ["c", "a", "b"]
        .iter()
        .map(|n| v.join(format!("{n}.mp4")))
        .collect();
    lib.set_folder_order(v, &order).unwrap();
    lib.set_folder_order(w, &[w.join("z.mp4")]).unwrap();
    assert_eq!(lib.folder_order(v).unwrap(), order);
    // A trailing separator names the same folder.
    assert_eq!(
        lib.folder_order(Path::new("/w")).unwrap(),
        [w.join("z.mp4")]
    );

    // Setting again replaces; a duplicate keeps its first place.
    let again = [v.join("b.mp4"), v.join("a.mp4"), v.join("b.mp4")];
    lib.set_folder_order(v, &again).unwrap();
    assert_eq!(
        lib.folder_order(v).unwrap(),
        [v.join("b.mp4"), v.join("a.mp4")]
    );

    // An empty list forgets the order and leaves other folders alone.
    lib.set_folder_order(v, &[]).unwrap();
    assert!(lib.folder_order(v).unwrap().is_empty());
    assert_eq!(lib.folder_order(w).unwrap().len(), 1);
}

#[test]
fn renaming_a_file_keeps_its_place_in_the_folder_order() {
    let (_dir, lib) = open_temp();
    let v = Path::new("/v");
    let order = [v.join("a.mp4"), v.join("b.mp4"), v.join("c.mp4")];
    lib.set_folder_order(v, &order).unwrap();
    lib.rename_path(&v.join("b.mp4"), &v.join("bb.mp4"))
        .unwrap();
    assert_eq!(
        lib.folder_order(v).unwrap(),
        [v.join("a.mp4"), v.join("bb.mp4"), v.join("c.mp4")]
    );
    // Moved to another folder: it leaves this folder's order.
    lib.rename_path(&v.join("c.mp4"), Path::new("/x/c.mp4"))
        .unwrap();
    assert_eq!(
        lib.folder_order(v).unwrap(),
        [v.join("a.mp4"), v.join("bb.mp4")]
    );
}

#[test]
fn v11_database_gains_the_file_scan_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let a = id(1);
    {
        let conn = Connection::open(&path).unwrap();
        for step in [
            schema::V1,
            schema::V2,
            schema::V3,
            schema::V4,
            schema::V5,
            schema::V6,
            schema::V7,
            schema::V8,
            schema::V9,
            schema::V10,
            schema::V11,
        ] {
            conn.execute_batch(step).unwrap();
        }
        conn.pragma_update(None, "user_version", 11).unwrap();
        conn.execute(
            "INSERT INTO media (id, title, first_seen) VALUES (?1, 'Kept', 1)",
            [a.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO media_path (media, path, last_seen, seq, watched) VALUES (?1, '/v/a.mp4', 1, 1, 1)",
            [a.as_str()],
        )
        .unwrap();
    }

    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    // Old data is untouched.
    assert_eq!(lib.paths(&a).unwrap(), [PathBuf::from("/v/a.mp4")]);
    // The new table starts empty and takes a row.
    let count = |lib: &Library| -> i64 {
        lib.lock()
            .query_row("SELECT COUNT(*) FROM file_scan", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(count(&lib), 0);
    lib.lock()
        .execute(
            "INSERT INTO file_scan (path, size, mtime_ns, quick, full, full_algo, scanned_at)
             VALUES ('/v/a.mp4', 10, 20, ?1, 'abc', 'blake3', 1)",
            [a.as_str()],
        )
        .unwrap();
    assert_eq!(count(&lib), 1);
    // Reopening is a no-op and keeps the row.
    drop(lib);
    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    assert_eq!(count(&lib), 1);
}
