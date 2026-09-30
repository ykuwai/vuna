//! Tests for history edits.

use crate::common::*;

#[test]
fn remove_from_history_forgets_position_and_unused_paths() {
    let (_dir, lib) = open_temp();
    let (m, other, plain) = (id(1), id(2), id(3));
    lib.record_open(&m, Path::new("/v/a.mkv"), "Keep me", Some(600.0))
        .unwrap();
    lib.record_open(&m, Path::new("/nas/a.mkv"), "", None)
        .unwrap();
    lib.record_open(&other, Path::new("/v/b.mkv"), "Other", None)
        .unwrap();
    lib.record_open(&plain, Path::new("/w/c.mkv"), "Plain", None)
        .unwrap();
    lib.save_position(&m, 100.0, None, true).unwrap();
    lib.save_position(&other, 5.0, None, true).unwrap();
    lib.save_position(&plain, 9.0, None, true).unwrap();
    let bm = lib.add_bookmark(&m, 50.0, Some("chapter")).unwrap();
    lib.set_favorite(&m, true).unwrap();
    lib.set_thumbnail_time(&m, Some(42.0)).unwrap();

    lib.remove_from_history(&m).unwrap();
    lib.remove_from_history(&plain).unwrap();
    // Both leave the history, the recent folders and their resume position.
    assert_eq!(media_of(&lib.search("", 10).unwrap()), vec![other.clone()]);
    assert_eq!(media_of(&lib.history(10, 0).unwrap()), vec![other.clone()]);
    assert_eq!(folders(&lib.recent_folders(10).unwrap()), paths(&["/v"]));
    assert_eq!(lib.playback(&m).unwrap(), None);
    assert_eq!(lib.playback(&plain).unwrap(), None);
    // A media in neither a playlist nor the favorites keeps no path: it cannot be found.
    assert_eq!(lib.paths(&plain).unwrap(), Vec::<PathBuf>::new());
    assert_eq!(lib.search("plain", 10).unwrap(), vec![]);
    // A favorite keeps where it lives, so the favorites still list it and a search finds it.
    assert_eq!(lib.paths(&m).unwrap(), paths(&["/nas/a.mkv", "/v/a.mkv"]));
    assert_eq!(media_of(&lib.favorites(10, 0).unwrap()), vec![m.clone()]);
    assert_eq!(media_of(&lib.search("keep", 10).unwrap()), vec![m.clone()]);
    assert_eq!(
        media_of(&lib.search("chapter", 10).unwrap()),
        vec![m.clone()]
    );
    assert_eq!(lib.bookmarks(&m).unwrap(), vec![bm.clone()]);
    assert!(lib.is_favorite(&m).unwrap());
    assert_eq!(lib.thumbnail_time(&m).unwrap(), Some(42.0));
    // Other media are untouched.
    assert_eq!(lib.paths(&other).unwrap(), vec![PathBuf::from("/v/b.mkv")]);
    assert!(lib.playback(&other).unwrap().is_some());

    // Idempotent, and unknown media is fine.
    lib.remove_from_history(&m).unwrap();
    lib.remove_from_history(&id(9)).unwrap();
    assert_eq!(media_of(&lib.history(10, 0).unwrap()), vec![other.clone()]);

    // Opening it again brings it back with what was kept.
    lib.record_open(&m, Path::new("/v/a.mkv"), "", None)
        .unwrap();
    let hit = lib.search("", 10).unwrap().remove(0);
    assert_eq!(hit.media, m);
    assert_eq!(hit.path, PathBuf::from("/v/a.mkv"));
    assert_eq!(hit.title, "Keep me");
    assert_eq!(hit.duration, Some(600.0));
    assert_eq!(hit.thumbnail_time, Some(42.0));
    assert_eq!(lib.bookmarks(&m).unwrap(), vec![bm]);
    assert_eq!(lib.playback(&m).unwrap(), None);

    // Out of the history and no longer a favorite: nothing keeps its paths.
    lib.remove_from_history(&m).unwrap();
    lib.set_favorite(&m, false).unwrap();
    assert_eq!(lib.paths(&m).unwrap(), Vec::<PathBuf>::new());
    assert_eq!(lib.search("keep", 10).unwrap(), vec![]);
}

/// Everything `clear_history` may touch or must keep, for media 1..=6.
fn history_snapshot(lib: &Library) -> String {
    let mut out = String::new();
    for n in 1..=6 {
        let m = id(n);
        let playback = lib
            .playback(&m)
            .unwrap()
            .map(|p| (p.position, p.duration, p.play_count));
        let bookmarks: Vec<_> = lib
            .bookmarks(&m)
            .unwrap()
            .into_iter()
            .map(|b| (b.id, b.time, b.title, b.note, b.kind))
            .collect();
        out += &format!(
            "{n}: paths={:?} playback={playback:?} bookmarks={bookmarks:?} favorite={} \
             thumb={:?} playlists={:?}\n",
            lib.paths(&m).unwrap(),
            lib.is_favorite(&m).unwrap(),
            lib.thumbnail_time(&m).unwrap(),
            lib.playlists_containing(&m).unwrap(),
        );
    }
    let saved: Vec<_> = lib
        .saved_folders()
        .unwrap()
        .into_iter()
        .map(|f| f.path)
        .collect();
    out += &format!(
        "saved={saved:?} hidden={} history={:?} recent={:?}\n",
        lib.is_folder_hidden(Path::new("/hidden")).unwrap(),
        media_of(&lib.history(usize::MAX, 0).unwrap()),
        recent_paths(lib),
    );
    out
}

/// The recent folders without their times or order: two libraries filled the same way a
/// second apart differ in those (the test compared them and failed now and then).
fn recent_paths(lib: &Library) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = lib
        .recent_folders(10)
        .unwrap()
        .into_iter()
        .map(|f| f.path)
        .collect();
    paths.sort();
    paths
}

/// A library with a bit of everything: media with several paths, positions, bookmarks,
/// favorites, a playlist, a thumbnail choice, folders, a media with a position but no path, and
/// one watched media in neither a playlist nor the favorites.
fn populated() -> (tempfile::TempDir, Library) {
    let (dir, lib) = open_temp();
    lib.record_open(&id(6), Path::new("/x/f.mkv"), "F", None)
        .unwrap();
    lib.record_open(&id(1), Path::new("/v/a.mkv"), "A", Some(600.0))
        .unwrap();
    lib.record_open(&id(1), Path::new("/nas/a.mkv"), "", None)
        .unwrap();
    lib.record_open(&id(2), Path::new("/v/b.mkv"), "B", None)
        .unwrap();
    lib.record_open(&id(3), Path::new("/w/c.mkv"), "C", None)
        .unwrap();
    lib.save_position(&id(1), 100.0, None, true).unwrap();
    lib.save_position(&id(2), 5.0, Some(60.0), true).unwrap();
    // Never opened (no path), but has a position: not in the history, so it stays.
    lib.save_position(&id(4), 7.0, None, true).unwrap();
    lib.add_bookmark(&id(1), 50.0, Some("chapter")).unwrap();
    lib.add_bookmark(&id(5), 3.0, None).unwrap();
    lib.set_favorite(&id(2), true).unwrap();
    lib.set_favorite(&id(5), true).unwrap();
    lib.set_thumbnail_time(&id(3), Some(42.0)).unwrap();
    let list = lib.create_playlist("Mix").unwrap();
    lib.add_to_playlist(list, &id(1)).unwrap();
    lib.add_to_playlist(list, &id(3)).unwrap();
    lib.save_folder(Path::new("/v")).unwrap();
    lib.hide_folder(Path::new("/hidden")).unwrap();
    (dir, lib)
}

#[test]
fn clear_history_is_remove_from_history_for_every_item() {
    let (_a, cleared) = populated();
    let (_b, looped) = populated();
    let before = history_snapshot(&cleared);
    assert_eq!(before, history_snapshot(&looped));

    cleared.clear_history().unwrap();
    for hit in looped.history(usize::MAX, 0).unwrap() {
        looped.remove_from_history(&hit.media).unwrap();
    }
    let after = history_snapshot(&cleared);
    assert_eq!(after, history_snapshot(&looped));
    assert_ne!(after, before);

    // Spot checks of what went and what stayed.
    assert_eq!(cleared.history(10, 0).unwrap(), vec![]);
    assert_eq!(cleared.search("", 10).unwrap(), vec![]);
    assert_eq!(cleared.recent_folders(10).unwrap(), vec![]);
    assert_eq!(cleared.playback(&id(1)).unwrap(), None);
    assert_eq!(cleared.playback(&id(2)).unwrap(), None);
    assert_eq!(cleared.playback(&id(4)).unwrap().unwrap().position, 7.0);
    assert_eq!(cleared.bookmarks(&id(1)).unwrap().len(), 1);
    assert!(cleared.is_favorite(&id(2)).unwrap());
    assert_eq!(cleared.thumbnail_time(&id(3)).unwrap(), Some(42.0));
    assert_eq!(cleared.playlists_containing(&id(1)).unwrap().len(), 1);
    assert_eq!(cleared.saved_folders().unwrap().len(), 1);
    assert!(cleared.is_folder_hidden(Path::new("/hidden")).unwrap());
    // Media in a playlist or the favorites keep their paths and stay listed there; the rest
    // keep none.
    assert_eq!(
        cleared.paths(&id(1)).unwrap(),
        paths(&["/nas/a.mkv", "/v/a.mkv"])
    );
    assert_eq!(cleared.paths(&id(6)).unwrap(), Vec::<PathBuf>::new());
    assert_eq!(cleared.search("f.mkv", 10).unwrap(), vec![]);
    let list = cleared.playlists().unwrap()[0].id;
    assert_eq!(
        media_of(&cleared.playlist_items(list).unwrap()),
        vec![id(1), id(3)]
    );
    assert_eq!(media_of(&cleared.favorites(10, 0).unwrap()), vec![id(2)]);

    // Idempotent, also on an empty library.
    cleared.clear_history().unwrap();
    assert_eq!(history_snapshot(&cleared), after);
    let (_c, empty) = open_temp();
    empty.clear_history().unwrap();

    // Reopening brings a media back with what was kept, like after remove_from_history.
    cleared
        .record_open(&id(1), Path::new("/v/a.mkv"), "", None)
        .unwrap();
    let hit = cleared.history(10, 0).unwrap().remove(0);
    assert_eq!((hit.media, hit.title), (id(1), "A".to_owned()));
    assert_eq!(cleared.playback(&id(1)).unwrap(), None);
}

#[test]
fn rename_path_updates_every_media_at_that_path() {
    let (_dir, lib) = open_temp();
    let (a, b, c) = (id(1), id(2), id(3));
    // Two media recorded at the same path (the file was replaced at some point).
    lib.record_open(&a, Path::new("/v/old.mkv"), "A", None)
        .unwrap();
    lib.record_open(&a, Path::new("/v/a-copy.mkv"), "", None)
        .unwrap();
    lib.record_open(&b, Path::new("/v/old.mkv"), "B", None)
        .unwrap();
    lib.record_open(&c, Path::new("/v/c.mkv"), "C", None)
        .unwrap();

    lib.rename_path(Path::new("/v/old.mkv"), Path::new("/w/Renamed.mkv"))
        .unwrap();
    assert_eq!(
        lib.paths(&a).unwrap(),
        vec![
            PathBuf::from("/v/a-copy.mkv"),
            PathBuf::from("/w/Renamed.mkv")
        ],
        "recency order is kept"
    );
    assert_eq!(
        lib.paths(&b).unwrap(),
        vec![PathBuf::from("/w/Renamed.mkv")]
    );
    assert_eq!(lib.paths(&c).unwrap(), vec![PathBuf::from("/v/c.mkv")]);
    assert_eq!(
        media_of(&lib.search("renamed", 10).unwrap()),
        vec![b.clone(), a.clone()]
    );
    assert_eq!(lib.search("old", 10).unwrap(), vec![]);
    assert_eq!(
        lib.search("", 10).unwrap()[1].path,
        PathBuf::from("/w/Renamed.mkv"),
        "b's newest path is the renamed one"
    );

    // Unknown paths and renaming to itself are no-ops.
    lib.rename_path(Path::new("/nope.mkv"), Path::new("/x.mkv"))
        .unwrap();
    lib.rename_path(Path::new("/v/c.mkv"), Path::new("/v/c.mkv"))
        .unwrap();
    assert_eq!(lib.paths(&c).unwrap(), vec![PathBuf::from("/v/c.mkv")]);
}

#[test]
fn rename_path_merges_into_an_existing_entry() {
    let (_dir, lib) = open_temp();
    let (m, other) = (id(1), id(2));
    // m knows both /v/new.mkv (older) and /v/old.mkv (newer); other knows only /v/old.mkv.
    lib.record_open(&m, Path::new("/v/new.mkv"), "M", None)
        .unwrap();
    lib.record_open(&other, Path::new("/v/x.mkv"), "O", None)
        .unwrap();
    lib.record_open(&m, Path::new("/v/old.mkv"), "", None)
        .unwrap();
    lib.record_open(&other, Path::new("/v/old.mkv"), "", None)
        .unwrap();
    lib.record_open(&m, Path::new("/v/third.mkv"), "", None)
        .unwrap();
    let last_seen = lib.search("", 10).unwrap()[0].last_opened;

    lib.rename_path(Path::new("/v/old.mkv"), Path::new("/v/new.mkv"))
        .unwrap();
    assert_eq!(
        lib.paths(&m).unwrap(),
        vec![PathBuf::from("/v/third.mkv"), PathBuf::from("/v/new.mkv")],
        "one entry, ranked where the newer of the two was"
    );
    assert_eq!(
        lib.paths(&other).unwrap(),
        vec![PathBuf::from("/v/new.mkv"), PathBuf::from("/v/x.mkv")]
    );

    // With the newest path gone, the merged entry is reported with the newer last_seen.
    lib.rename_path(Path::new("/v/third.mkv"), Path::new("/v/new.mkv"))
        .unwrap();
    assert_eq!(lib.paths(&m).unwrap(), vec![PathBuf::from("/v/new.mkv")]);
    let hit = lib
        .search("", 10)
        .unwrap()
        .into_iter()
        .find(|h| h.media == m)
        .unwrap();
    assert_eq!(hit.path, PathBuf::from("/v/new.mkv"));
    assert_eq!(hit.last_opened, last_seen);
}
