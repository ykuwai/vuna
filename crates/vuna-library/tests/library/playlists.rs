//! Tests for playlists.

use crate::common::*;

#[test]
fn playlist_create_rename_delete() {
    let (_dir, lib) = open_temp();
    assert_eq!(lib.playlists().unwrap(), vec![]);
    let before = now();
    let list = lib.create_playlist("  Watch later ").unwrap();
    let playlists = lib.playlists().unwrap();
    assert_eq!(playlists.len(), 1);
    let p = &playlists[0];
    assert_eq!(
        (p.id, p.name.as_str(), p.count, p.cover.as_ref()),
        (list, "Watch later", 0, None)
    );
    assert!(p.updated_at >= before && p.updated_at <= now());

    for blank in ["", "   ", "\t\n"] {
        assert!(matches!(
            lib.create_playlist(blank),
            Err(Error::InvalidInput(_))
        ));
        assert!(matches!(
            lib.rename_playlist(list, blank),
            Err(Error::InvalidInput(_))
        ));
    }
    assert_eq!(lib.playlists().unwrap().len(), 1);

    lib.rename_playlist(list, " Later ").unwrap();
    assert_eq!(lib.playlists().unwrap()[0].name, "Later");
    // Names need not be unique.
    let twin = lib.create_playlist("Later").unwrap();
    assert_ne!(twin, list);
    assert_eq!(lib.playlists().unwrap().len(), 2);

    lib.delete_playlist(list).unwrap();
    let ids: Vec<i64> = lib.playlists().unwrap().iter().map(|p| p.id).collect();
    assert_eq!(ids, vec![twin]);
    for result in [
        lib.delete_playlist(list),
        lib.rename_playlist(list, "x"),
        lib.add_to_playlist(list, &id(1)),
        lib.remove_from_playlist(list, &id(1)),
        lib.move_in_playlist(list, &id(1), 0),
    ] {
        assert!(matches!(result, Err(Error::NotFound)), "{result:?}");
    }
    assert!(matches!(lib.playlist_items(list), Err(Error::NotFound)));
}

#[test]
fn playlist_items_in_order_and_unique() {
    let (_dir, lib) = open_temp();
    let (a, b, c) = (id(1), id(2), id(3));
    open_all(&lib, &[&a, &b, &c]);
    let list = lib.create_playlist("P").unwrap();
    let other = lib.create_playlist("Q").unwrap();
    assert_eq!(lib.playlist_items(list).unwrap(), vec![]);
    for m in [&b, &a, &c, &a, &b] {
        lib.add_to_playlist(list, m).unwrap();
    }
    lib.add_to_playlist(other, &a).unwrap();

    let items = lib.playlist_items(list).unwrap();
    assert_eq!(media_of(&items), vec![b.clone(), a.clone(), c.clone()]);
    let history = lib.history(10, 0).unwrap();
    assert!(items.iter().all(|i| history.contains(i)));

    let p = lib
        .playlists()
        .unwrap()
        .into_iter()
        .find(|p| p.id == list)
        .unwrap();
    assert_eq!((p.count, p.cover), (3, Some(b.clone())));
    assert_eq!(lib.playlists_containing(&a).unwrap(), vec![list, other]);
    assert_eq!(lib.playlists_containing(&c).unwrap(), vec![list]);
    assert_eq!(lib.playlists_containing(&id(9)).unwrap(), Vec::<i64>::new());

    lib.remove_from_playlist(list, &a).unwrap();
    lib.remove_from_playlist(list, &a).unwrap(); // Not in it any more: fine.
    assert_eq!(
        media_of(&lib.playlist_items(list).unwrap()),
        vec![b.clone(), c.clone()]
    );
    assert_eq!(lib.playlists_containing(&a).unwrap(), vec![other]);

    // Re-adding appends at the end.
    lib.add_to_playlist(list, &a).unwrap();
    assert_eq!(media_of(&lib.playlist_items(list).unwrap()), vec![b, c, a]);
}

#[test]
fn adding_many_counts_only_the_new_ones_and_keeps_their_order() {
    let (_dir, lib) = open_temp();
    let (a, b, c, d) = (id(1), id(2), id(3), id(4));
    open_all(&lib, &[&a, &b, &c, &d]);
    let list = lib.create_playlist("P").unwrap();
    lib.add_to_playlist(list, &b).unwrap();
    // b is in already, and c is given twice: two new ones.
    let added = lib
        .add_many_to_playlist(list, &[a.clone(), b.clone(), c.clone(), c.clone()])
        .unwrap();
    assert_eq!(added, 2);
    assert_eq!(
        media_of(&lib.playlist_items(list).unwrap()),
        vec![b.clone(), a.clone(), c.clone()]
    );
    assert_eq!(
        lib.add_many_to_playlist(list, std::slice::from_ref(&a))
            .unwrap(),
        0
    );
    assert_eq!(lib.add_many_to_playlist(list, &[]).unwrap(), 0);
    // No such playlist: an error, and nothing is added anywhere.
    assert!(matches!(
        lib.add_many_to_playlist(list + 100, std::slice::from_ref(&d)),
        Err(Error::NotFound)
    ));
    assert_eq!(lib.playlists_containing(&d).unwrap(), Vec::<i64>::new());
}

#[test]
fn move_in_playlist_reorders() {
    let (_dir, lib) = open_temp();
    let (a, b, c, d) = (id(1), id(2), id(3), id(4));
    open_all(&lib, &[&a, &b, &c, &d]);
    let list = lib.create_playlist("P").unwrap();
    for m in [&a, &b, &c, &d] {
        lib.add_to_playlist(list, m).unwrap();
    }
    let order = |lib: &Library| media_of(&lib.playlist_items(list).unwrap());

    lib.move_in_playlist(list, &d, 0).unwrap();
    assert_eq!(
        order(&lib),
        vec![d.clone(), a.clone(), b.clone(), c.clone()]
    );
    lib.move_in_playlist(list, &d, 2).unwrap();
    assert_eq!(
        order(&lib),
        vec![a.clone(), b.clone(), d.clone(), c.clone()]
    );
    lib.move_in_playlist(list, &a, 99).unwrap();
    assert_eq!(
        order(&lib),
        vec![b.clone(), d.clone(), c.clone(), a.clone()]
    );
    lib.move_in_playlist(list, &c, 2).unwrap();
    assert_eq!(
        order(&lib),
        vec![b.clone(), d.clone(), c.clone(), a.clone()]
    );

    // Adding after a move still appends.
    let e = id(5);
    open_all(&lib, &[&e]);
    lib.add_to_playlist(list, &e).unwrap();
    assert_eq!(order(&lib), vec![b, d, c, a, e]);

    assert!(matches!(
        lib.move_in_playlist(list, &id(9), 0),
        Err(Error::NotFound)
    ));
}

#[test]
fn playlist_hides_media_without_a_path() {
    let (_dir, lib) = open_temp();
    let (a, b, c) = (id(1), id(2), id(3));
    open_all(&lib, &[&c]);
    let list = lib.create_playlist("P").unwrap();
    for m in [&a, &b, &c] {
        lib.add_to_playlist(list, m).unwrap();
    }
    // Neither opened nor remembered: kept but not listed.
    let order = |lib: &Library| media_of(&lib.playlist_items(list).unwrap());
    assert_eq!(order(&lib), vec![c.clone()]);
    let p = lib.playlists().unwrap().remove(0);
    assert_eq!((p.count, p.cover), (1, Some(c.clone())));
    assert_eq!(lib.playlists_containing(&a).unwrap(), vec![list]);

    // Leaving the history does not hide a listed item.
    lib.remove_from_history(&c).unwrap();
    assert_eq!(lib.history(10, 0).unwrap(), vec![]);
    assert_eq!(order(&lib), vec![c.clone()]);

    let never_opened = id(4);
    lib.add_to_playlist(list, &never_opened).unwrap();
    assert_eq!(order(&lib), vec![c.clone()]);

    // Indexes refer to the listed items.
    lib.remember_path(&b, Path::new("/v/b2.mkv")).unwrap();
    assert_eq!(order(&lib), vec![b.clone(), c.clone()]);
    lib.move_in_playlist(list, &c, 0).unwrap();
    assert_eq!(order(&lib), vec![c.clone(), b.clone()]);
    lib.move_in_playlist(list, &c, 1).unwrap();
    assert_eq!(order(&lib), vec![b.clone(), c.clone()]);

    // Hidden items come back where they were.
    open_all(&lib, &[&a, &never_opened]);
    assert_eq!(order(&lib), vec![a, b, c, never_opened]);
}

#[test]
fn remembered_media_are_listed_but_not_watched() {
    let (_dir, lib) = open_temp();
    let (x, watched) = (id(1), id(2));
    lib.record_open(&watched, Path::new("/v/w.mkv"), "W", None)
        .unwrap();
    // Added from a folder page without being opened.
    let list = lib.create_playlist("P").unwrap();
    lib.remember_path(&x, Path::new("/dl/clip.mkv")).unwrap();
    lib.add_to_playlist(list, &x).unwrap();
    lib.set_favorite(&x, true).unwrap();

    let items = lib.playlist_items(list).unwrap();
    assert_eq!(media_of(&items), vec![x.clone()]);
    assert_eq!(items[0].path, PathBuf::from("/dl/clip.mkv"));
    assert_eq!(items[0].title, "");
    let p = lib.playlists().unwrap().remove(0);
    assert_eq!((p.count, p.cover), (1, Some(x.clone())));
    assert_eq!(media_of(&lib.favorites(10, 0).unwrap()), vec![x.clone()]);
    // Not watched: not in the history, `search("")` or the recent folders...
    assert_eq!(
        media_of(&lib.history(10, 0).unwrap()),
        vec![watched.clone()]
    );
    assert_eq!(
        media_of(&lib.search("", 10).unwrap()),
        vec![watched.clone()]
    );
    assert_eq!(folders(&lib.recent_folders(10).unwrap()), paths(&["/v"]));
    // ...but part of the library, so a search finds it.
    assert_eq!(media_of(&lib.search("clip", 10).unwrap()), vec![x.clone()]);
    assert_eq!(lib.playback(&x).unwrap(), None);

    // Opening it puts it in the history.
    lib.record_open(&x, Path::new("/dl/clip.mkv"), "Clip", None)
        .unwrap();
    assert_eq!(media_of(&lib.history(10, 0).unwrap()), vec![x, watched]);
    assert_eq!(
        folders(&lib.recent_folders(10).unwrap()),
        paths(&["/dl", "/v"])
    );
}

#[test]
fn remember_path_leaves_known_paths_alone() {
    let (_dir, lib) = open_temp();
    let (a, b) = (id(1), id(2));
    lib.record_open(&a, Path::new("/v/a.mkv"), "A", None)
        .unwrap();
    lib.record_open(&b, Path::new("/v/b.mkv"), "B", None)
        .unwrap();
    let before = lib.history(10, 0).unwrap();
    assert_eq!(media_of(&before), vec![b.clone(), a.clone()]);

    // A path already opened stays watched and keeps its recency.
    lib.remember_path(&a, Path::new("/v/a.mkv")).unwrap();
    assert_eq!(lib.history(10, 0).unwrap(), before);

    // A new place (the file was moved outside vuna): the history keeps the opened path, while
    // the favorites show where the file was seen last.
    lib.remember_path(&a, Path::new("/moved/a.mkv")).unwrap();
    lib.set_favorite(&a, true).unwrap();
    assert_eq!(lib.history(10, 0).unwrap(), before);
    assert_eq!(
        lib.favorites(10, 0).unwrap()[0].path,
        PathBuf::from("/moved/a.mkv")
    );
    assert_eq!(lib.paths(&a).unwrap(), paths(&["/moved/a.mkv", "/v/a.mkv"]));
    assert_eq!(folders(&lib.recent_folders(10).unwrap()), paths(&["/v"]));

    // Remembering again changes nothing.
    lib.remember_path(&a, Path::new("/v/a.mkv")).unwrap();
    assert_eq!(lib.paths(&a).unwrap(), paths(&["/moved/a.mkv", "/v/a.mkv"]));
}

#[test]
fn remembered_paths_go_when_nothing_lists_the_media() {
    let (_dir, lib) = open_temp();
    let (x, y, z, w) = (id(1), id(2), id(3), id(4));
    let (list, other) = (
        lib.create_playlist("P").unwrap(),
        lib.create_playlist("Q").unwrap(),
    );
    for (m, path) in [(&x, "/dl/x.mkv"), (&y, "/dl/y.mkv"), (&z, "/dl/z.mkv")] {
        lib.remember_path(m, Path::new(path)).unwrap();
    }
    lib.add_to_playlist(list, &x).unwrap();
    lib.set_favorite(&x, true).unwrap();
    lib.add_to_playlist(other, &y).unwrap();
    assert!(lib.toggle_favorite(&z).unwrap());
    // Watched media keep their paths whatever the lists do.
    lib.record_open(&w, Path::new("/v/w.mkv"), "", None)
        .unwrap();
    lib.add_to_playlist(list, &w).unwrap();

    // Still a favorite: kept.
    lib.remove_from_playlist(list, &x).unwrap();
    assert_eq!(lib.paths(&x).unwrap(), paths(&["/dl/x.mkv"]));
    lib.set_favorite(&x, false).unwrap();
    assert_eq!(lib.paths(&x).unwrap(), Vec::<PathBuf>::new());
    assert_eq!(lib.search("x.mkv", 10).unwrap(), vec![]);

    lib.delete_playlist(other).unwrap();
    assert_eq!(lib.paths(&y).unwrap(), Vec::<PathBuf>::new());

    assert!(!lib.toggle_favorite(&z).unwrap());
    assert_eq!(lib.paths(&z).unwrap(), Vec::<PathBuf>::new());

    lib.remove_from_playlist(list, &w).unwrap();
    assert_eq!(lib.paths(&w).unwrap(), paths(&["/v/w.mkv"]));
    assert_eq!(media_of(&lib.history(10, 0).unwrap()), vec![w]);
}

#[test]
fn rename_merges_a_remembered_path_into_a_watched_one() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    lib.remember_path(&m, Path::new("/v/new.mkv")).unwrap();
    lib.set_favorite(&m, true).unwrap();
    lib.record_open(&m, Path::new("/v/old.mkv"), "M", None)
        .unwrap();
    lib.rename_path(Path::new("/v/old.mkv"), Path::new("/v/new.mkv"))
        .unwrap();
    assert_eq!(lib.paths(&m).unwrap(), paths(&["/v/new.mkv"]));
    let history = lib.history(10, 0).unwrap();
    assert_eq!(media_of(&history), vec![m]);
    assert_eq!(history[0].path, PathBuf::from("/v/new.mkv"));
}

#[test]
fn playlists_follow_renamed_files() {
    let (_dir, lib) = open_temp();
    let (a, b) = (id(1), id(2));
    lib.record_open(&a, Path::new("/v/a.mkv"), "A", None)
        .unwrap();
    lib.record_open(&b, Path::new("/v/b.mkv"), "B", None)
        .unwrap();
    let list = lib.create_playlist("P").unwrap();
    lib.add_to_playlist(list, &a).unwrap();
    lib.add_to_playlist(list, &b).unwrap();
    lib.set_favorite(&a, true).unwrap();

    lib.rename_path(Path::new("/v/a.mkv"), Path::new("/v/moved/a2.mkv"))
        .unwrap();
    let items = lib.playlist_items(list).unwrap();
    assert_eq!(media_of(&items), vec![a.clone(), b]);
    assert_eq!(items[0].path, PathBuf::from("/v/moved/a2.mkv"));
    assert_eq!(lib.playlists_containing(&a).unwrap(), vec![list]);
    assert_eq!(
        lib.favorites(10, 0).unwrap()[0].path,
        PathBuf::from("/v/moved/a2.mkv")
    );
}

#[test]
fn deleting_a_playlist_keeps_media_and_other_playlists() {
    let (_dir, lib) = open_temp();
    let a = id(1);
    open_all(&lib, &[&a]);
    let (gone, kept) = (
        lib.create_playlist("Gone").unwrap(),
        lib.create_playlist("Kept").unwrap(),
    );
    lib.add_to_playlist(gone, &a).unwrap();
    lib.add_to_playlist(kept, &a).unwrap();
    lib.delete_playlist(gone).unwrap();
    assert_eq!(lib.playlists_containing(&a).unwrap(), vec![kept]);
    assert_eq!(
        media_of(&lib.playlist_items(kept).unwrap()),
        vec![a.clone()]
    );
    assert_eq!(media_of(&lib.history(10, 0).unwrap()), vec![a]);
}

#[test]
fn prune_forgets_paths_with_the_wrong_size() {
    let (dir, lib) = open_temp();
    let small = dir.path().join("small.mp4");
    let big = dir.path().join("big.mp4");
    std::fs::write(&small, vec![0u8; 10]).unwrap();
    std::fs::write(&big, vec![0u8; 20]).unwrap();
    let a = MediaId::v1(10, 1);
    let b = MediaId::v1(20, 2);
    lib.record_open(&a, &small, "small", Some(1.0)).unwrap();
    lib.record_open(&b, &big, "big", Some(1.0)).unwrap();
    // A wrong association: b recorded at small's path.
    lib.record_open(&b, &small, "small", Some(1.0)).unwrap();
    // A file that isn't there (a disconnected drive) is kept.
    let gone = dir.path().join("gone.mp4");
    lib.record_open(&a, &gone, "gone", Some(1.0)).unwrap();

    assert_eq!(lib.prune_mismatched_paths().unwrap(), 1);
    assert_eq!(lib.paths(&b).unwrap(), vec![big]);
    let mut kept = lib.paths(&a).unwrap();
    kept.sort();
    let mut want = vec![gone, small];
    want.sort();
    assert_eq!(kept, want);
    assert_eq!(lib.prune_mismatched_paths().unwrap(), 0);
}

#[test]
fn is_folder_hidden_follows_hide_and_unhide() {
    let (_dir, lib) = open_temp();
    let dir = Path::new("/v/course");
    assert!(!lib.is_folder_hidden(dir).unwrap());
    lib.hide_folder(Path::new("/v/course/")).unwrap();
    assert!(lib.is_folder_hidden(dir).unwrap());
    lib.unhide_folder(dir).unwrap();
    assert!(!lib.is_folder_hidden(dir).unwrap());
}
