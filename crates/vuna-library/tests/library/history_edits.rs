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

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
}

#[test]
fn removing_many_is_remove_from_history_for_each_and_counts_what_was_in_it() {
    let (_a, many) = populated();
    let (_b, looped) = populated();
    // 1 has two paths (one entry), 2 and 3 are single, 4 has a position but was never opened
    // (not in the history), 9 is unknown.
    let removed = many
        .remove_many_from_history(&[id(1), id(2), id(1), id(4), id(9)])
        .unwrap();
    assert_eq!(
        removed.len(),
        2,
        "duplicates and non-history media are not counted"
    );
    for m in [id(1), id(2)] {
        looped.remove_from_history(&m).unwrap();
    }
    assert_eq!(history_snapshot(&many), history_snapshot(&looped));
    // Not in the history, so its position stays.
    assert_eq!(many.playback(&id(4)).unwrap().unwrap().position, 7.0);
    // The rest of the history is untouched.
    assert_eq!(media_of(&many.history(10, 0).unwrap()), vec![id(3), id(6)]);

    // Nothing to remove is an empty removal, not an error.
    let none = many.remove_many_from_history(&[id(1), id(9)]).unwrap();
    assert!(none.is_empty());
    assert!(many.remove_many_from_history(&[]).unwrap().is_empty());
}

#[test]
fn removing_by_path_finds_the_media_and_leaves_files_favorites_and_the_rest() {
    let (_dir, lib) = populated();
    let queried = [
        p("/nas/a.mkv"),
        p("/v/b.mkv"),
        p("/not/known.mkv"),
        p("/w/c.mkv"),
    ];
    let hits = lib.history_media_at(&queried).unwrap();
    assert_eq!(
        hits,
        vec![
            (p("/nas/a.mkv"), id(1)),
            (p("/v/b.mkv"), id(2)),
            (p("/w/c.mkv"), id(3)),
        ]
    );
    // A path only remembered (a favorite never opened here) is not in the history.
    lib.remember_path(&id(5), Path::new("/r/e.mkv")).unwrap();
    assert!(lib.history_media_at(&[p("/r/e.mkv")]).unwrap().is_empty());

    // The copy at /nas takes the whole entry with it: 1 is listed once, at its newest path.
    let removed = lib
        .remove_paths_from_history(&[p("/nas/a.mkv"), p("/v/a.mkv"), p("/not/known.mkv")])
        .unwrap();
    assert_eq!(removed.len(), 1);
    assert_eq!(
        media_of(&lib.history(10, 0).unwrap()),
        vec![id(3), id(2), id(6)]
    );
    assert!(lib.history_media_at(&[p("/v/a.mkv")]).unwrap().is_empty());
    assert_eq!(lib.playback(&id(1)).unwrap(), None);
    // Favorites, bookmarks, playlists and the thumbnail choice stay; the files are not touched.
    assert!(lib.is_favorite(&id(2)).unwrap());
    assert_eq!(lib.bookmarks(&id(1)).unwrap().len(), 1);
    assert_eq!(lib.playlists_containing(&id(1)).unwrap().len(), 1);
    assert_eq!(lib.thumbnail_time(&id(3)).unwrap(), Some(42.0));
    assert_eq!(
        lib.paths(&id(1)).unwrap(),
        vec![p("/nas/a.mkv"), p("/v/a.mkv")]
    );
}

#[test]
fn a_long_list_of_paths_is_asked_in_pieces() {
    let (_dir, lib) = open_temp();
    let mut all = Vec::new();
    for n in 0..1_000u128 {
        let path = p(&format!("/big/{n:04}.mkv"));
        // Every third one is in the history; the rest are only remembered.
        if n % 3 == 0 {
            lib.record_open(&id(n + 10), &path, "", None).unwrap();
        } else {
            lib.remember_path(&id(n + 10), &path).unwrap();
        }
        all.push(path);
    }
    let hits = lib.history_media_at(&all).unwrap();
    assert_eq!(hits.len(), 334);
    let removed = lib.remove_paths_from_history(&all).unwrap();
    assert_eq!(removed.len(), 334);
    assert!(lib.history_media_at(&all).unwrap().is_empty());
}

#[test]
fn a_photo_has_a_history_row_only_once_it_was_viewed() {
    let (dir, lib) = open_temp();
    let shot = dir.path().join("shot.jpg");
    std::fs::write(&shot, vec![7u8; 300]).unwrap();
    assert!(
        lib.history_media_at(std::slice::from_ref(&shot))
            .unwrap()
            .is_empty()
    );
    assert!(
        lib.remove_paths_from_history(std::slice::from_ref(&shot))
            .unwrap()
            .is_empty()
    );
    let photo = lib.record_view_image(&shot).unwrap();
    assert_eq!(
        lib.history_media_at(std::slice::from_ref(&shot)).unwrap(),
        vec![(shot.clone(), photo)]
    );
    assert_eq!(lib.remove_paths_from_history(&[shot]).unwrap().len(), 1);
}

#[test]
fn restoring_brings_back_the_order_the_position_and_the_paths() {
    let (_dir, lib) = populated();
    let before = history_snapshot(&lib);
    let order = media_of(&lib.history(10, 0).unwrap());
    let removed = lib
        .remove_many_from_history(&[id(1), id(3), id(6)])
        .unwrap();
    assert_eq!(removed.len(), 3);
    assert_eq!(media_of(&lib.history(10, 0).unwrap()), vec![id(2)]);
    assert_ne!(history_snapshot(&lib), before);

    assert_eq!(lib.restore_history(&removed).unwrap(), 3);
    assert_eq!(media_of(&lib.history(10, 0).unwrap()), order);
    assert_eq!(history_snapshot(&lib), before);
    // Twice is harmless.
    assert_eq!(lib.restore_history(&removed).unwrap(), 3);
    assert_eq!(history_snapshot(&lib), before);
}

#[test]
fn restoring_after_the_video_was_opened_again_keeps_the_newer_data() {
    let (_dir, lib) = populated();
    let removed = lib.remove_many_from_history(&[id(1), id(2)]).unwrap();
    // 1 is watched again and a new position is saved; 2 stays out.
    lib.record_open(&id(1), Path::new("/v/a.mkv"), "", None)
        .unwrap();
    lib.save_position(&id(1), 333.0, None, true).unwrap();
    lib.restore_history(&removed).unwrap();
    assert_eq!(lib.playback(&id(1)).unwrap().unwrap().position, 333.0);
    let order = media_of(&lib.history(10, 0).unwrap());
    assert_eq!(order[0], id(1), "the newer open stays on top");
    assert!(order.contains(&id(2)));
    assert_eq!(lib.playback(&id(2)).unwrap().unwrap().position, 5.0);
}
