//! Databases as older builds left them, and what opening them does.

use super::*;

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
        let conn = db_at(&path, 1);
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
fn v2_database_migrates_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let a = id(1);
    {
        // A database as the v2 build left it: the frozen v1 + v2 schema.
        let conn = db_at(&path, 2);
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
        let conn = db_at(&path, 3);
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

#[test]
fn v5_database_migrates_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    {
        // A database as the v5 build left it, with playlists changed at different times.
        let conn = db_at(&path, 5);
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
        let conn = db_at(&path, 6);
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
        let conn = db_at(&path, 7);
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
fn v8_database_counts_existing_scene_bookmarks_as_scanned() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let (a, b) = (id(1), id(2));
    {
        let conn = db_at(&path, 8);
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
fn v12_database_marks_earlier_scene_scans_as_outdated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let (a, b) = (id(1), id(2));
    {
        let conn = db_at(&path, 12);
        for m in [&a, &b] {
            conn.execute(
                "INSERT INTO media (id, title, first_seen) VALUES (?1, 'A', 1)",
                [m.as_str()],
            )
            .unwrap();
        }
        conn.execute(
            "UPDATE media SET scenes_scanned_at = 5 WHERE id = ?1",
            [a.as_str()],
        )
        .unwrap();
    }

    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    assert!(lib.scenes_scanned(&a).unwrap());
    assert!(lib.scenes_outdated(&a).unwrap());
    // Never scanned: nothing to redo.
    assert!(!lib.scenes_outdated(&b).unwrap());
    // Scanning again with the current rules clears it.
    lib.set_scenes_scanned(&a).unwrap();
    assert!(!lib.scenes_outdated(&a).unwrap());
    assert!(lib.scenes_scanned(&a).unwrap());
}

#[test]
fn v10_database_gains_the_folder_order_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let a = id(1);
    {
        let conn = db_at(&path, 10);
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
fn v11_database_gains_the_file_scan_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let a = id(1);
    {
        let conn = db_at(&path, 11);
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
    // Every query on the table is by path, so the primary key is the only index it needs.
    let indexes: i64 = lib
        .lock()
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'index' AND tbl_name = 'file_scan' AND name NOT LIKE 'sqlite_autoindex%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(indexes, 0);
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

#[test]
fn v13_database_gains_photo_kinds_and_the_image_scan_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let (a, b) = (id(1), id(2));
    {
        let conn = db_at(&path, 13);
        for (m, p, t, seq) in [(&a, "/v/a.mp4", "A", 1), (&b, "/v/b.mkv", "B", 2)] {
            conn.execute(
                "INSERT INTO media (id, title, duration, first_seen) VALUES (?1, ?2, 60.0, 1)",
                rusqlite::params![m.as_str(), t],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO media_path (media, path, last_seen, seq, watched)
                 VALUES (?1, ?2, 2, ?3, 1)",
                rusqlite::params![m.as_str(), p, seq],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO favorite (media, created_at) VALUES (?1, 3)",
            [a.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO playback (media, position, duration, updated_at, play_count)
             VALUES (?1, 5.0, 60.0, 4, 2)",
            [b.as_str()],
        )
        .unwrap();
    }

    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    // Every old row is a video and none is provisional.
    let flags: Vec<(i64, i64)> = {
        let conn = lib.lock();
        let mut stmt = conn
            .prepare("SELECT kind, provisional FROM media ORDER BY id")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    assert_eq!(flags, [(0, 0), (0, 0)]);
    // The old queries answer as before.
    let hits = lib.history(10, 0).unwrap();
    assert_eq!(media_ids(&hits), [b.clone(), a.clone()]);
    assert!(hits.iter().all(|h| h.kind == StoredKind::Video));
    assert!(lib.is_favorite(&a).unwrap());
    assert_eq!(lib.playback(&b).unwrap().unwrap().play_count, 2);
    assert!(
        lib.history_kinds(StoredKinds::IMAGE, 10, 0)
            .unwrap()
            .is_empty()
    );
    assert_eq!(lib.history_kinds(StoredKinds::ALL, 10, 0).unwrap().len(), 2);

    // The new table starts empty, takes rows and has the folder index.
    let count = |lib: &Library| -> i64 {
        lib.lock()
            .query_row("SELECT COUNT(*) FROM image_scan", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(count(&lib), 0);
    let plan: String = lib
        .lock()
        .query_row(
            "EXPLAIN QUERY PLAN SELECT path FROM image_scan WHERE folder = '/p'
             ORDER BY sort_key DESC, path",
            [],
            |r| r.get(3),
        )
        .unwrap();
    assert!(plan.contains("image_scan_folder_sort"), "{plan}");
    lib.upsert_image_scan(&ImageEntry {
        path: PathBuf::from("/p/a.jpg"),
        size: 1,
        mtime_ns: 2,
        meta: ImageMeta::default(),
        sort_key: 0,
    })
    .unwrap();
    assert_eq!(count(&lib), 1);
    drop(lib);
    let lib = Library::open(&path).unwrap();
    assert_eq!(count(&lib), 1);
    assert_eq!(lib.history(10, 0).unwrap().len(), 2);
}

#[test]
fn v15_database_moves_starred_chapters_to_favorite_scenes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let (a, b) = (id(1), id(2));
    {
        let conn = db_at(&path, 15);
        for m in [&a, &b] {
            conn.execute(
                "INSERT INTO media (id, title, duration, first_seen) VALUES (?1, 'x', 60.0, 1)",
                [m.as_str()],
            )
            .unwrap();
        }
        // (media, time, title, note, kind, starred): chapters as the v15 build left them.
        for (m, time, title, note, kind, favorite) in [
            (&a, 5.0, None, None, "scene", 0),
            (&a, 10.0, None, None, "scene", 1),
            (&a, 20.0, Some("mine"), Some("a note"), "user", 1),
            (&a, 30.0, Some("plain"), None, "user", 0),
            (&b, 7.0, None, None, "scene", 1),
        ] {
            conn.execute(
                "INSERT INTO bookmark (media, time, title, note, created_at, kind, favorite)
                 VALUES (?1, ?2, ?3, ?4, 9, ?5, ?6)",
                params![m.as_str(), time, title, note, kind, favorite],
            )
            .unwrap();
        }
    }

    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    // Every chapter is still there, none is starred any more, and the starred scene is the
    // user's now (a new scan must not remove what was starred).
    let chapters: Vec<(f64, BookmarkKind, bool)> = lib
        .bookmarks(&a)
        .unwrap()
        .into_iter()
        .map(|c| (c.time, c.kind, c.favorite))
        .collect();
    assert_eq!(
        chapters,
        [
            (5.0, BookmarkKind::Scene, false),
            (10.0, BookmarkKind::User, false),
            (20.0, BookmarkKind::User, false),
            (30.0, BookmarkKind::User, false),
        ]
    );
    // Each starred chapter became a favorite scene of the same media, time, title and note.
    let favorites: Vec<_> = lib
        .favorite_scenes(&a)
        .unwrap()
        .into_iter()
        .map(|f| (f.time, f.title, f.note, f.created_at))
        .collect();
    assert_eq!(
        favorites,
        [
            (10.0, None, None, 9),
            (20.0, Some("mine".to_owned()), Some("a note".to_owned()), 9),
        ]
    );
    assert_eq!(lib.favorite_scenes(&b).unwrap().len(), 1);
    // A new scene scan replaces the plain scene chapter only.
    lib.replace_scene_bookmarks(&a, &[40.0]).unwrap();
    let times: Vec<f64> = lib.bookmarks(&a).unwrap().iter().map(|c| c.time).collect();
    assert_eq!(times, [10.0, 20.0, 30.0, 40.0]);
    assert_eq!(lib.favorite_scenes(&a).unwrap().len(), 2);
    // Opening it again changes nothing.
    drop(lib);
    let lib = Library::open(&path).unwrap();
    assert_eq!(lib.favorite_scenes(&a).unwrap().len(), 2);
}

#[test]
fn v16_database_gains_the_audio_scan_table_and_lists_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let (a, song) = (id(1), id(2));
    {
        let conn = db_at(&path, 16);
        conn.execute(
            "INSERT INTO media (id, title, duration, first_seen) VALUES (?1, 'A', 60.0, 1)",
            [a.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO media_path (media, path, last_seen, seq, watched)
             VALUES (?1, '/v/a.mp4', 2, 1, 1)",
            [a.as_str()],
        )
        .unwrap();
    }

    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    assert_eq!(
        media_ids(&lib.history(10, 0).unwrap()),
        std::slice::from_ref(&a)
    );
    let count = |lib: &Library| -> i64 {
        lib.lock()
            .query_row("SELECT COUNT(*) FROM audio_scan", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(count(&lib), 0);
    let plan: String = lib
        .lock()
        .query_row(
            "EXPLAIN QUERY PLAN SELECT path FROM audio_scan WHERE folder = '/m'",
            [],
            |r| r.get(3),
        )
        .unwrap();
    assert!(plan.contains("audio_scan_folder"), "{plan}");
    lib.upsert_audio_scans(&[AudioEntry {
        path: PathBuf::from("/m/a.mp3"),
        size: 1,
        mtime_ns: 2,
        meta: AudioMeta::new(song.clone()),
    }])
    .unwrap();
    assert_eq!(count(&lib), 1);
    // A scanned song is not a media row: the history and the "all" lists are as they were.
    assert_eq!(lib.history_kinds(StoredKinds::ALL, 10, 0).unwrap().len(), 1);
    drop(lib);
    let lib = Library::open(&path).unwrap();
    assert_eq!(count(&lib), 1);
    assert_eq!(
        lib.audio_of(&song).unwrap().unwrap().path,
        Path::new("/m/a.mp3")
    );
}

#[test]
fn v17_songs_keep_their_rows_and_are_listened_to_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let song = id(1);
    {
        // A database as the first music build left it: audio rows without `content`.
        let conn = db_at(&path, 17);
        conn.execute(
            "INSERT INTO audio_scan (path, folder, size, mtime_ns, media, title, spoken, scanned_at)
             VALUES ('/m/a.mp3', '/m', 10, 20, ?1, 'A', 1, 30)",
            [song.as_str()],
        )
        .unwrap();
    }
    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    let row = lib
        .audio_scan(std::path::Path::new("/m/a.mp3"), 10, 20)
        .unwrap()
        .expect("the row is still valid");
    assert_eq!(row.meta.title.as_deref(), Some("A"));
    assert!(row.meta.spoken);
    assert_eq!(row.meta.content, None);
    assert_eq!(lib.audio_unheard(None, 10).unwrap().len(), 1);
}

#[test]
fn v18_database_gains_memos_and_tags_and_keeps_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let (video, song) = (id(1), id(2));
    {
        // A database as the music build left it (schema 18): a played video with a favorite and
        // a resume position, and a scanned song without a media row.
        let conn = db_at(&path, 18);
        conn.execute(
            "INSERT INTO media (id, title, duration, first_seen) VALUES (?1, 'V', 60.0, 5)",
            [video.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO media_path (media, path, last_seen, seq, watched)
             VALUES (?1, '/v/a.mp4', 6, 1, 1)",
            [video.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO playback (media, position, duration, updated_at, play_count)
             VALUES (?1, 12.0, 60.0, 7, 3)",
            [video.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO favorite (media, created_at) VALUES (?1, 8)",
            [video.as_str()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO audio_scan (path, folder, size, mtime_ns, media, title, scanned_at, content)
             VALUES ('/m/s.mp3', '/m', 1, 2, ?1, 'S', 3, 1)",
            [song.as_str()],
        )
        .unwrap();
    }
    let lib = Library::open(&path).unwrap();
    assert_eq!(pragma::<i64>(&lib, "user_version"), schema::LATEST);
    assert_eq!(schema::LATEST, 19);

    // What was there is untouched, and the play page's facts read it.
    assert!(lib.is_favorite(&video).unwrap());
    let facts = lib.play_facts(&video).unwrap();
    assert_eq!((facts.play_count, facts.added_at), (3, Some(5)));
    assert_eq!(lib.memo(&video).unwrap(), None);
    assert!(lib.tags_of(&video).unwrap().is_empty());
    assert!(lib.tags().unwrap().is_empty());

    // The new tables work, for the video and for the song that had no media row.
    lib.set_memo(
        StoredKind::Video,
        &video,
        Path::new("/v/a.mp4"),
        "0:00 a\n0:30 b",
    )
    .unwrap();
    lib.add_tag(StoredKind::Audio, &song, Path::new("/m/s.mp3"), "#Song")
        .unwrap();
    drop(lib);
    let lib = Library::open(&path).unwrap();
    assert_eq!(lib.memo(&video).unwrap().unwrap().text, "0:00 a\n0:30 b");
    let tag = lib.tag_named("song").unwrap().unwrap();
    let files = lib
        .files_with_tag(tag.id, StoredKinds::AUDIO, 10, 0)
        .unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].known.path, Path::new("/m/s.mp3"));
    // The unique key is enforced by the database, not only by the code.
    let dup = lib.lock().execute(
        "INSERT INTO tag (name, norm, created_at) VALUES ('SONG', 'song', 0)",
        [],
    );
    assert!(dup.is_err());
}
