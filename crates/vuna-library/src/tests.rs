//! Tests that need the connection itself. Behaviour through the public API is tested in
//! `tests/library/`. Temp directories only; never the real data directory.

use super::*;
use crate::paths::{dir_name, normalize_dir, parent_dir};
use crate::test_support::{db_at, id, media_ids, open_temp};
use vuna_core::BookmarkKind;

mod migrations;

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Library>();
};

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
    assert_eq!(schema::LATEST, 19);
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
fn scene_detection_replaces_scene_chapters_and_leaves_favorite_scenes() {
    let (_dir, lib) = open_temp();
    let media = id(1);
    let scenes = lib
        .replace_scene_bookmarks(&media, &[5.0, 10.0, 20.0])
        .unwrap();
    let star = lib.add_favorite_scene(&media, 10.0, Some("best")).unwrap();
    // Moving a scene chapter makes it the user's, so a new scan keeps it.
    lib.move_bookmark(scenes[2].id, 21.0).unwrap();
    let fresh = lib
        .replace_scene_bookmarks(&media, &[6.0, 10.1, 30.0])
        .unwrap();
    assert_eq!(
        fresh.iter().map(|b| b.time).collect::<Vec<_>>(),
        [6.0, 10.1, 30.0]
    );
    let all = lib.bookmarks(&media).unwrap();
    assert_eq!(
        all.iter().map(|b| (b.time, b.kind)).collect::<Vec<_>>(),
        [
            (6.0, BookmarkKind::Scene),
            (10.1, BookmarkKind::Scene),
            (21.0, BookmarkKind::User),
            (30.0, BookmarkKind::Scene),
        ]
    );
    assert!(all.iter().all(|b| !b.favorite));
    assert_eq!(lib.favorite_scenes(&media).unwrap(), [star]);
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
    // A scan with the current rules is not outdated; a media never scanned is not either.
    assert!(!lib.scenes_outdated(&a).unwrap());
    assert!(!lib.scenes_outdated(&b).unwrap());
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
fn a_renamed_file_keeps_everything_attached_to_it() {
    // The play page's rename: the place, the favorite, the memo, the tags and the playlists are
    // the media's (its fingerprint); only the path rows move, and the new path finds them all.
    let (_dir, lib) = open_temp();
    let media = id(7);
    let (old, new) = (Path::new("/v/ep1.mp4"), Path::new("/v/Summit.mp4"));
    lib.record_open(&media, old, "ep1", Some(600.0)).unwrap();
    lib.save_position(&media, 123.5, Some(600.0), false)
        .unwrap();
    lib.set_favorite(&media, true).unwrap();
    lib.set_memo(StoredKind::Video, &media, old, "1:12 Summit")
        .unwrap();
    lib.add_tag(StoredKind::Video, &media, old, "trip").unwrap();
    let list = lib.create_playlist("Mountains").unwrap();
    lib.add_to_playlist(list, &media).unwrap();

    lib.rename_path(old, new).unwrap();

    assert_eq!(lib.media_at(new).unwrap(), Some(media.clone()));
    assert_eq!(lib.media_at(old).unwrap(), None);
    assert_eq!(lib.playback(&media).unwrap().unwrap().position, 123.5);
    assert!(lib.is_favorite(&media).unwrap());
    assert_eq!(lib.memo(&media).unwrap().unwrap().text, "1:12 Summit");
    let tags: Vec<String> = lib
        .tags_of(&media)
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(tags, ["trip"]);
    let items = lib.playlist_items(list).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].path, new);
    // Watched on after the rename: the history is written under the new name (the player's
    // `Tab::state_file`), which stays the one the library lists.
    lib.record_open(&media, new, "ep1", Some(600.0)).unwrap();
    assert_eq!(lib.playlist_items(list).unwrap()[0].path, new);
    assert_eq!(lib.media_at(old).unwrap(), None);
    let tag = lib.tag_named("trip").unwrap().unwrap();
    let tagged = lib.files_with_tag(tag.id, StoredKinds::ALL, 10, 0).unwrap();
    assert_eq!(tagged.len(), 1);
    assert_eq!(tagged[0].known.path, new);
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
fn default_names_are_never_kept_as_titles() {
    let (_dir, lib) = open_temp();
    let media = id(1);
    // Accepting a rename field without a change hands back the shown default name.
    let a = lib
        .add_favorite_scene(&media, 10.0, Some("お気に入りシーン 2"))
        .unwrap();
    assert_eq!(a.title, None);
    let b = lib
        .add_favorite_scene(&media, 20.0, Some(" Mine "))
        .unwrap();
    assert_eq!(b.title.as_deref(), Some("Mine"));
    lib.update_favorite_scene(b.id, Some("お気に入りシーン 1"), None)
        .unwrap();
    let c = lib.add_bookmark(&media, 5.0, Some("チャプター 3")).unwrap();
    assert_eq!(c.title, None);
    lib.update_bookmark(c.id, Some("Intro"), None).unwrap();
    lib.update_bookmark(c.id, Some("チャプター 9"), None)
        .unwrap();
    assert_eq!(lib.bookmarks(&media).unwrap()[0].title, None);
    assert_eq!(lib.favorite_scenes(&media).unwrap()[1].title, None);
}

#[test]
fn default_names_saved_by_older_versions_read_as_unnamed() {
    let (_dir, lib) = open_temp();
    let media = id(1);
    let scene = lib.add_favorite_scene(&media, 10.0, Some("keep")).unwrap();
    let chapter = lib.add_bookmark(&media, 3.0, Some("keep")).unwrap();
    {
        let conn = lib.lock();
        conn.execute(
            "UPDATE favorite_scene SET title = 'お気に入りシーン 2' WHERE id = ?1",
            [scene.id],
        )
        .unwrap();
        conn.execute(
            "UPDATE bookmark SET title = 'チャプター 4' WHERE id = ?1",
            [chapter.id],
        )
        .unwrap();
    }
    assert_eq!(lib.favorite_scenes(&media).unwrap()[0].title, None);
    assert_eq!(lib.bookmarks(&media).unwrap()[0].title, None);
}

#[test]
fn remembered_details_stay_out_of_the_history_until_the_media_is_opened() {
    let (_dir, lib) = open_temp();
    let (a, b) = (id(1), id(2));
    let path_a = std::path::Path::new("/v/a.mp4");
    let path_b = std::path::Path::new("/v/b.mp4");
    lib.remember_details(&a, path_a, "a", Some(30.0)).unwrap();
    assert!(lib.history(10, 0).unwrap().is_empty());
    lib.record_open(&a, path_a, "a", Some(30.0)).unwrap();
    lib.record_open(&b, path_b, "b", None).unwrap();
    let order = |lib: &Library| -> Vec<String> {
        lib.history(10, 0)
            .unwrap()
            .into_iter()
            .map(|k| k.title)
            .collect()
    };
    assert_eq!(order(&lib), ["b", "a"]);
    // A media already in the history keeps its place when it is only looked at again.
    lib.remember_details(&a, path_a, "a", Some(30.0)).unwrap();
    assert_eq!(order(&lib), ["b", "a"]);
    // The title and the duration are still stored.
    lib.remember_details(&b, path_b, "bb", Some(9.0)).unwrap();
    let known = lib.history(10, 0).unwrap();
    assert_eq!(known[0].title, "bb");
}
