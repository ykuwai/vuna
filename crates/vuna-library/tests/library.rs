//! The public `Library` API against a database in a temp directory. No real data directory, no
//! video files.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use vuna_core::{BookmarkKind, MediaId};
use vuna_library::{
    AddedWithin, Candidate, Error, Facts, FolderEntry, KnownMedia, Library, SearchFilter,
    SearchSort, WatchStates, select,
};

fn id(n: u128) -> MediaId {
    MediaId::v1(1000 + n as u64, n)
}

fn open_temp() -> (tempfile::TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::open(&dir.path().join("library.sqlite3")).unwrap();
    (dir, lib)
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn media_of(hits: &[KnownMedia]) -> Vec<MediaId> {
    hits.iter().map(|h| h.media.clone()).collect()
}

// --- playback ---------------------------------------------------------------------------------

#[test]
fn playback_unknown_is_none() {
    let (_dir, lib) = open_temp();
    assert_eq!(lib.playback(&id(1)).unwrap(), None);
}

#[test]
fn save_position_counts_sessions() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let before = now();
    lib.save_position(&m, 10.0, Some(3600.0), true).unwrap();
    lib.save_position(&m, 20.0, None, false).unwrap();
    lib.save_position(&m, 30.0, None, false).unwrap();
    let rec = lib.playback(&m).unwrap().unwrap();
    assert_eq!(rec.media, m);
    assert_eq!(rec.position, 30.0);
    assert_eq!(rec.duration, Some(3600.0), "None keeps the known duration");
    assert_eq!(rec.play_count, 1);
    assert!(rec.updated_at >= before && rec.updated_at <= now());

    lib.save_position(&m, 5.0, Some(3601.0), true).unwrap();
    let rec = lib.playback(&m).unwrap().unwrap();
    assert_eq!(
        (rec.position, rec.duration, rec.play_count),
        (5.0, Some(3601.0), 2)
    );
}

#[test]
fn first_save_without_new_session_counts_zero() {
    let (_dir, lib) = open_temp();
    lib.save_position(&id(1), 1.0, None, false).unwrap();
    let rec = lib.playback(&id(1)).unwrap().unwrap();
    assert_eq!((rec.play_count, rec.duration), (0, None));
}

#[test]
fn save_position_rejects_nan() {
    let (_dir, lib) = open_temp();
    assert!(matches!(
        lib.save_position(&id(1), f64::NAN, None, true),
        Err(Error::InvalidInput(_))
    ));
    assert_eq!(lib.playback(&id(1)).unwrap(), None);
}

// --- bookmarks --------------------------------------------------------------------------------

#[test]
fn bookmarks_are_sorted_by_time_and_per_media() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let before = now();
    let late = lib.add_bookmark(&m, 300.0, Some("late")).unwrap();
    let early = lib.add_bookmark(&m, 5.5, None).unwrap();
    let mid = lib.add_bookmark(&m, 60.0, Some("mid")).unwrap();
    lib.add_bookmark(&id(2), 1.0, Some("other media")).unwrap();

    assert_eq!(late.media, m);
    assert_eq!(late.time, 300.0);
    assert_eq!(late.title.as_deref(), Some("late"));
    assert_eq!(late.note, None);
    assert!(late.created_at >= before && late.created_at <= now());
    assert!(early.id != late.id && mid.id != late.id);

    assert_eq!(lib.bookmarks(&m).unwrap(), vec![early, mid, late]);
    assert_eq!(lib.bookmarks(&id(3)).unwrap(), vec![]);
}

#[test]
fn update_and_delete_bookmark() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let b = lib.add_bookmark(&m, 10.0, Some("t")).unwrap();

    lib.update_bookmark(b.id, Some("title"), Some("a note"))
        .unwrap();
    let got = &lib.bookmarks(&m).unwrap()[0];
    assert_eq!(got.title.as_deref(), Some("title"));
    assert_eq!(got.note.as_deref(), Some("a note"));
    assert_eq!(
        (got.id, got.time, got.created_at),
        (b.id, b.time, b.created_at)
    );

    lib.update_bookmark(b.id, None, None).unwrap();
    let got = &lib.bookmarks(&m).unwrap()[0];
    assert_eq!((got.title.as_deref(), got.note.as_deref()), (None, None));

    lib.delete_bookmark(b.id).unwrap();
    assert_eq!(lib.bookmarks(&m).unwrap(), vec![]);
}

#[test]
fn unknown_bookmark_ids_are_not_found() {
    let (_dir, lib) = open_temp();
    let b = lib.add_bookmark(&id(1), 1.0, None).unwrap();
    assert!(matches!(
        lib.update_bookmark(b.id + 1, Some("x"), None),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        lib.delete_bookmark(b.id + 1),
        Err(Error::NotFound)
    ));
    lib.delete_bookmark(b.id).unwrap();
    assert!(matches!(lib.delete_bookmark(b.id), Err(Error::NotFound)));
    assert!(matches!(
        lib.update_bookmark(b.id, None, None),
        Err(Error::NotFound)
    ));
}

#[test]
fn add_bookmark_rejects_infinite_time() {
    let (_dir, lib) = open_temp();
    assert!(lib.add_bookmark(&id(1), f64::INFINITY, None).is_err());
    assert_eq!(lib.bookmarks(&id(1)).unwrap(), vec![]);
}

// --- favorites --------------------------------------------------------------------------------

#[test]
fn favorites_toggle_idempotently() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    assert!(!lib.is_favorite(&m).unwrap());
    lib.set_favorite(&m, true).unwrap();
    lib.set_favorite(&m, true).unwrap();
    assert!(lib.is_favorite(&m).unwrap());
    assert!(!lib.is_favorite(&id(2)).unwrap());
    lib.set_favorite(&m, false).unwrap();
    lib.set_favorite(&m, false).unwrap();
    assert!(!lib.is_favorite(&m).unwrap());
}

// --- paths and record_open --------------------------------------------------------------------

#[test]
fn paths_most_recent_first() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    assert_eq!(lib.paths(&m).unwrap(), Vec::<PathBuf>::new());
    lib.record_open(&m, Path::new("/v/a.mkv"), "A", None)
        .unwrap();
    lib.record_open(&m, Path::new("/nas/copy/a.mkv"), "A", None)
        .unwrap();
    lib.record_open(&id(2), Path::new("/v/other.mkv"), "O", None)
        .unwrap();
    assert_eq!(
        lib.paths(&m).unwrap(),
        vec![PathBuf::from("/nas/copy/a.mkv"), PathBuf::from("/v/a.mkv")]
    );
    // Reopening an old path moves it to the front without duplicating it.
    lib.record_open(&m, Path::new("/v/a.mkv"), "A", None)
        .unwrap();
    assert_eq!(
        lib.paths(&m).unwrap(),
        vec![PathBuf::from("/v/a.mkv"), PathBuf::from("/nas/copy/a.mkv")]
    );
}

#[test]
fn record_open_updates_title_and_duration_only_when_provided() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let find = |lib: &Library| lib.search("", 10).unwrap().remove(0);

    lib.record_open(&m, Path::new("/v/a.mkv"), "First", Some(100.0))
        .unwrap();
    let hit = find(&lib);
    assert_eq!((hit.title.as_str(), hit.duration), ("First", Some(100.0)));

    lib.record_open(&m, Path::new("/v/a.mkv"), "", None)
        .unwrap();
    let hit = find(&lib);
    assert_eq!((hit.title.as_str(), hit.duration), ("First", Some(100.0)));

    lib.record_open(&m, Path::new("/v/a.mkv"), "Second", Some(101.5))
        .unwrap();
    let hit = find(&lib);
    assert_eq!((hit.title.as_str(), hit.duration), ("Second", Some(101.5)));
}

#[test]
fn record_open_after_placeholder_media() {
    // Bookmarks and positions may arrive before the first record_open.
    let (_dir, lib) = open_temp();
    let m = id(1);
    lib.add_bookmark(&m, 1.0, Some("early")).unwrap();
    lib.save_position(&m, 2.0, None, true).unwrap();
    lib.set_favorite(&m, true).unwrap();
    assert_eq!(
        lib.search("", 10).unwrap(),
        vec![],
        "no path yet, so not searchable"
    );

    lib.record_open(&m, Path::new("/v/a.mkv"), "Title", Some(60.0))
        .unwrap();
    let hits = lib.search("", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "Title");
    assert_eq!(lib.bookmarks(&m).unwrap().len(), 1);
    assert_eq!(lib.playback(&m).unwrap().unwrap().play_count, 1);
    assert!(lib.is_favorite(&m).unwrap());
}

// --- search -----------------------------------------------------------------------------------

/// a: "/videos/Holiday Trip.mkv" titled "Summer 2024"
/// b: "/videos/lecture-01.mp4" titled "Linear Algebra", bookmark note "eigenvalues"
/// c: "/videos/Ärger.webm" titled "" (opened last)
fn sample(lib: &Library) -> (MediaId, MediaId, MediaId) {
    let (a, b, c) = (id(1), id(2), id(3));
    lib.record_open(
        &a,
        Path::new("/videos/Holiday Trip.mkv"),
        "Summer 2024",
        Some(90.0),
    )
    .unwrap();
    lib.record_open(
        &b,
        Path::new("/videos/lecture-01.mp4"),
        "Linear Algebra",
        None,
    )
    .unwrap();
    let bm = lib.add_bookmark(&b, 42.0, None).unwrap();
    lib.update_bookmark(bm.id, None, Some("Eigenvalues explained"))
        .unwrap();
    // A bookmark with NULL title and note must not break matching.
    lib.add_bookmark(&a, 1.0, None).unwrap();
    lib.record_open(&c, Path::new("/videos/Ärger.webm"), "", None)
        .unwrap();
    (a, b, c)
}

#[test]
fn search_matches_file_name_title_and_bookmarks() {
    let (_dir, lib) = open_temp();
    let (a, b, c) = sample(&lib);

    assert_eq!(
        media_of(&lib.search("holiday", 10).unwrap()),
        vec![a.clone()]
    );
    assert_eq!(
        media_of(&lib.search("SUMMER", 10).unwrap()),
        vec![a.clone()]
    );
    assert_eq!(
        media_of(&lib.search("algebra", 10).unwrap()),
        vec![b.clone()]
    );
    assert_eq!(media_of(&lib.search("EIGEN", 10).unwrap()), vec![b.clone()]);
    assert_eq!(
        media_of(&lib.search("ärger", 10).unwrap()),
        vec![c.clone()],
        "Unicode case"
    );
    // ".m" hits both a.mkv and b.mp4; most recently opened first.
    assert_eq!(
        media_of(&lib.search(".m", 10).unwrap()),
        vec![b.clone(), a.clone()]
    );
    // Folder names do not match, only the last path component.
    assert_eq!(lib.search("videos", 10).unwrap(), vec![]);
    assert_eq!(lib.search("no such thing", 10).unwrap(), vec![]);
    // LIKE wildcards are plain characters here.
    assert_eq!(lib.search("%", 10).unwrap(), vec![]);
    assert_eq!(lib.search("_", 10).unwrap(), vec![]);
}

#[test]
fn search_by_bookmark_title() {
    let (_dir, lib) = open_temp();
    let (_a, b, _c) = sample(&lib);
    lib.add_bookmark(&b, 7.0, Some("Proof of the Theorem"))
        .unwrap();
    assert_eq!(media_of(&lib.search("theorem", 10).unwrap()), vec![b]);
}

#[test]
fn search_empty_query_lists_recent_with_limit() {
    let (_dir, lib) = open_temp();
    let (a, b, c) = sample(&lib);
    assert_eq!(
        media_of(&lib.search("", 10).unwrap()),
        vec![c.clone(), b.clone(), a.clone()]
    );
    assert_eq!(
        media_of(&lib.search("  ", 2).unwrap()),
        vec![c.clone(), b.clone()]
    );
    assert_eq!(lib.search("", 0).unwrap(), vec![]);
    assert_eq!(lib.search("", usize::MAX).unwrap().len(), 3);

    // Reopening moves a media to the front.
    lib.record_open(&a, Path::new("/videos/Holiday Trip.mkv"), "", None)
        .unwrap();
    assert_eq!(media_of(&lib.search("", 10).unwrap()), vec![a, c, b]);
}

#[test]
fn search_returns_most_recent_path_and_fields() {
    let (_dir, lib) = open_temp();
    let (a, _b, _c) = sample(&lib);
    let before = now();
    lib.record_open(&a, Path::new("/backup/renamed.mkv"), "", None)
        .unwrap();

    // Matched through the old file name, reported with the newest path.
    let hits = lib.search("holiday", 10).unwrap();
    assert_eq!(
        hits.len(),
        1,
        "one entry per media, even with several paths"
    );
    let hit = &hits[0];
    assert_eq!(hit.media, a);
    assert_eq!(hit.path, PathBuf::from("/backup/renamed.mkv"));
    assert_eq!(hit.title, "Summer 2024");
    assert_eq!(hit.duration, Some(90.0));
    assert!(hit.last_opened >= before && hit.last_opened <= now());
}

// --- concurrency ------------------------------------------------------------------------------

#[test]
fn concurrent_use_from_two_threads() {
    let (_dir, lib) = open_temp();
    let lib = Arc::new(lib);
    let m = id(1);
    lib.record_open(&m, Path::new("/v/a.mkv"), "A", Some(1000.0))
        .unwrap();

    let threads: Vec<_> = (0..2)
        .map(|t| {
            let lib = Arc::clone(&lib);
            let m = m.clone();
            std::thread::spawn(move || {
                for i in 0..200 {
                    lib.save_position(&m, i as f64, None, i % 4 == 0).unwrap();
                    lib.add_bookmark(&m, (t * 1000 + i) as f64, Some("x"))
                        .unwrap();
                    lib.search("a", 5).unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }

    assert_eq!(lib.bookmarks(&m).unwrap().len(), 400);
    let rec = lib.playback(&m).unwrap().unwrap();
    assert_eq!(rec.play_count, 2 * 50);
}

#[test]
fn two_handles_on_one_file() {
    // Two connections (like two processes) wait for each other's locks instead of failing.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.sqlite3");
    let libs = [
        Arc::new(Library::open(&path).unwrap()),
        Arc::new(Library::open(&path).unwrap()),
    ];
    let m = id(1);
    let threads: Vec<_> = libs
        .iter()
        .map(|lib| {
            let lib = Arc::clone(lib);
            let m = m.clone();
            std::thread::spawn(move || {
                for i in 0..100 {
                    lib.save_position(&m, i as f64, None, true).unwrap();
                    lib.add_bookmark(&m, i as f64, None).unwrap();
                    lib.record_open(&m, Path::new(&format!("/v/{i}.mkv")), "", None)
                        .unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(libs[0].bookmarks(&m).unwrap().len(), 200);
    assert_eq!(libs[1].playback(&m).unwrap().unwrap().play_count, 200);
    assert_eq!(libs[0].paths(&m).unwrap().len(), 100);
}

// --- bookmark kinds and scene bookmarks -------------------------------------------------------

fn times_and_kinds(lib: &Library, m: &MediaId) -> Vec<(f64, BookmarkKind)> {
    lib.bookmarks(m)
        .unwrap()
        .into_iter()
        .map(|b| (b.time, b.kind))
        .collect()
}

#[test]
fn bookmarks_carry_their_kind() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let user = lib.add_bookmark(&m, 10.0, Some("mine")).unwrap();
    assert_eq!(user.kind, BookmarkKind::User);
    let scene = lib
        .add_bookmark_kind(&m, 5.0, None, BookmarkKind::Scene)
        .unwrap();
    assert_eq!(scene.kind, BookmarkKind::Scene);
    assert_eq!(
        (scene.media.clone(), scene.time, scene.title.clone()),
        (m.clone(), 5.0, None)
    );
    let explicit_user = lib
        .add_bookmark_kind(&m, 20.0, Some("x"), BookmarkKind::User)
        .unwrap();
    assert_eq!(lib.bookmarks(&m).unwrap(), vec![scene, user, explicit_user]);
    assert!(
        lib.add_bookmark_kind(&m, f64::NAN, None, BookmarkKind::Scene)
            .is_err()
    );
}

#[test]
fn replace_scene_bookmarks_cleans_times() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let before = now();
    let got = lib
        .replace_scene_bookmarks(
            &m,
            &[
                30.0,
                f64::NAN,
                10.0,
                -1.0,
                10.1, // within 0.25 s of 10.0
                f64::INFINITY,
                0.0,
                10.4, // 0.4 s after the kept 10.0
                30.0, // exact duplicate
                f64::NEG_INFINITY,
                29.9, // sorted before 30.0, so 30.0 is the one dropped
            ],
        )
        .unwrap();
    let times: Vec<f64> = got.iter().map(|b| b.time).collect();
    assert_eq!(times, vec![0.0, 10.0, 10.4, 29.9]);
    for b in &got {
        assert_eq!(
            (b.kind, &b.title, &b.note),
            (BookmarkKind::Scene, &None, &None)
        );
        assert_eq!(b.media, m);
        assert!(b.created_at >= before && b.created_at <= now());
    }
    assert_eq!(lib.bookmarks(&m).unwrap(), got, "returned as stored");
}

#[test]
fn replace_scene_bookmarks_keeps_user_bookmarks() {
    let (_dir, lib) = open_temp();
    let (m, other) = (id(1), id(2));
    let user = lib.add_bookmark(&m, 15.0, None).unwrap();
    let other_scene = lib.replace_scene_bookmarks(&other, &[1.0]).unwrap();
    lib.replace_scene_bookmarks(&m, &[10.0, 20.0, 15.0])
        .unwrap();
    assert_eq!(
        times_and_kinds(&lib, &m),
        vec![
            (10.0, BookmarkKind::Scene),
            (15.0, BookmarkKind::User),
            (15.0, BookmarkKind::Scene),
            (20.0, BookmarkKind::Scene),
        ]
    );

    // A second run replaces only the scene bookmarks.
    let got = lib.replace_scene_bookmarks(&m, &[40.0]).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(
        times_and_kinds(&lib, &m),
        vec![(15.0, BookmarkKind::User), (40.0, BookmarkKind::Scene)]
    );
    assert_eq!(lib.bookmarks(&m).unwrap()[0], user);

    // No cuts: all scene bookmarks go, user ones stay; other media are untouched.
    assert_eq!(lib.replace_scene_bookmarks(&m, &[]).unwrap(), vec![]);
    assert_eq!(lib.bookmarks(&m).unwrap(), vec![user]);
    assert_eq!(lib.bookmarks(&other).unwrap(), other_scene);
}

#[test]
fn naming_a_scene_bookmark_makes_it_a_user_bookmark() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let scenes = lib
        .replace_scene_bookmarks(&m, &[10.0, 20.0, 30.0])
        .unwrap();

    // Blank titles and notes do not claim the bookmark.
    lib.update_bookmark(scenes[0].id, Some(""), None).unwrap();
    lib.update_bookmark(scenes[1].id, Some("   "), Some("just a note"))
        .unwrap();
    lib.update_bookmark(scenes[2].id, Some("Chorus"), None)
        .unwrap();
    assert_eq!(
        times_and_kinds(&lib, &m),
        vec![
            (10.0, BookmarkKind::Scene),
            (20.0, BookmarkKind::Scene),
            (30.0, BookmarkKind::User),
        ]
    );

    // Re-running detection keeps the named one.
    lib.replace_scene_bookmarks(&m, &[5.0]).unwrap();
    let got = lib.bookmarks(&m).unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!((got[0].time, got[0].kind), (5.0, BookmarkKind::Scene));
    assert_eq!(got[1].id, scenes[2].id);
    assert_eq!(got[1].title.as_deref(), Some("Chorus"));

    // Clearing the title later does not turn it back into a scene bookmark.
    lib.update_bookmark(got[1].id, None, None).unwrap();
    assert_eq!(lib.bookmarks(&m).unwrap()[1].kind, BookmarkKind::User);
}

// --- thumbnail time ---------------------------------------------------------------------------

#[test]
fn thumbnail_time_round_trip() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    assert_eq!(lib.thumbnail_time(&m).unwrap(), None, "unknown media");
    lib.set_thumbnail_time(&m, None).unwrap();
    assert_eq!(lib.thumbnail_time(&m).unwrap(), None);

    // Unknown media gets an untitled row.
    lib.set_thumbnail_time(&m, Some(12.5)).unwrap();
    assert_eq!(lib.thumbnail_time(&m).unwrap(), Some(12.5));
    assert_eq!(lib.search("", 10).unwrap(), vec![], "no path yet");

    lib.record_open(&m, Path::new("/v/a.mkv"), "A", Some(60.0))
        .unwrap();
    lib.record_open(&id(2), Path::new("/v/b.mkv"), "B", None)
        .unwrap();
    let hits = lib.search("", 10).unwrap();
    assert_eq!(
        hits.iter()
            .map(|h| (h.media.clone(), h.thumbnail_time))
            .collect::<Vec<_>>(),
        vec![(id(2), None), (m.clone(), Some(12.5))]
    );

    lib.set_thumbnail_time(&m, Some(3.0)).unwrap();
    assert_eq!(
        lib.search("a.mkv", 10).unwrap()[0].thumbnail_time,
        Some(3.0)
    );
    lib.set_thumbnail_time(&m, None).unwrap();
    assert_eq!(lib.thumbnail_time(&m).unwrap(), None);
    assert_eq!(lib.search("a.mkv", 10).unwrap()[0].thumbnail_time, None);

    assert!(matches!(
        lib.set_thumbnail_time(&m, Some(f64::NAN)),
        Err(Error::InvalidInput(_))
    ));
    assert_eq!(lib.thumbnail_time(&m).unwrap(), None);
}

// --- history edits ----------------------------------------------------------------------------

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

// --- history ----------------------------------------------------------------------------------

#[test]
fn history_matches_empty_search_and_pages() {
    let (_dir, lib) = open_temp();
    assert_eq!(lib.history(10, 0).unwrap(), vec![]);
    let (a, _b, _c) = sample(&lib);
    for n in 4..=8 {
        lib.record_open(&id(n), Path::new(&format!("/v/{n}.mkv")), "", None)
            .unwrap();
    }
    lib.set_thumbnail_time(&a, Some(7.5)).unwrap();
    // A second path for `a` and a reopen: one row per media, newest path, moved to the front.
    lib.record_open(&a, Path::new("/backup/trip.mkv"), "", None)
        .unwrap();
    // Media without a path are not history.
    lib.add_bookmark(&id(99), 1.0, None).unwrap();

    let all = lib.history(usize::MAX, 0).unwrap();
    assert_eq!(all.len(), 8);
    assert_eq!(all, lib.search("", 100).unwrap());
    assert_eq!(lib.history(3, 0).unwrap(), lib.search("", 3).unwrap());
    assert_eq!(all[0].media, a);
    assert_eq!(all[0].path, PathBuf::from("/backup/trip.mkv"));
    assert_eq!(all[0].thumbnail_time, Some(7.5));

    let paged: Vec<KnownMedia> = (0..3)
        .flat_map(|page| lib.history(3, page * 3).unwrap())
        .collect();
    assert_eq!(paged, all);
    assert_eq!(lib.history(3, 6).unwrap().len(), 2);
    assert_eq!(lib.history(3, 8).unwrap(), vec![]);
    assert_eq!(lib.history(0, 0).unwrap(), vec![]);
    assert_eq!(lib.history(usize::MAX, usize::MAX).unwrap(), vec![]);
}

// --- recent, hidden and saved folders ---------------------------------------------------------

fn folders(entries: &[FolderEntry]) -> Vec<PathBuf> {
    entries.iter().map(|e| e.path.clone()).collect()
}

fn paths(list: &[&str]) -> Vec<PathBuf> {
    list.iter().map(PathBuf::from).collect()
}

#[test]
fn recent_folders_group_by_parent_newest_first() {
    let (_dir, lib) = open_temp();
    assert_eq!(lib.recent_folders(10).unwrap(), vec![]);
    let before = now();
    lib.record_open(&id(1), Path::new("/v/a.mkv"), "", None)
        .unwrap();
    lib.record_open(&id(2), Path::new("/v/sub/b.mkv"), "", None)
        .unwrap();
    lib.record_open(&id(3), Path::new("/w/c.mkv"), "", None)
        .unwrap();
    lib.record_open(&id(4), Path::new("/v/d.mkv"), "", None)
        .unwrap();
    lib.record_open(&id(5), Path::new("/root.mkv"), "", None)
        .unwrap();

    let got = lib.recent_folders(10).unwrap();
    assert_eq!(folders(&got), paths(&["/", "/v", "/w", "/v/sub"]));
    assert!(
        got.iter()
            .all(|e| e.last_used >= before && e.last_used <= now())
    );
    assert_eq!(
        folders(&lib.recent_folders(2).unwrap()),
        paths(&["/", "/v"])
    );
    assert_eq!(lib.recent_folders(0).unwrap(), vec![]);

    // A folder is as recent as its newest path; forgotten media leave it.
    lib.record_open(&id(3), Path::new("/w/c.mkv"), "", None)
        .unwrap();
    assert_eq!(folders(&lib.recent_folders(1).unwrap()), paths(&["/w"]));
    lib.remove_from_history(&id(3)).unwrap();
    assert_eq!(
        folders(&lib.recent_folders(10).unwrap()),
        paths(&["/", "/v", "/v/sub"])
    );
}

#[test]
fn recent_folders_understand_windows_paths() {
    let (_dir, lib) = open_temp();
    for (n, path) in [
        r"C:\Users\me\Videos\a.mkv",
        r"C:\Users\me\Videos\b.mkv",
        r"D:\c.mkv",
        r"\\nas\share\anime\d.mkv",
        "E:/forward/e.mkv",
        r"C:\Users\me\Videos\Sub\f.mkv",
    ]
    .into_iter()
    .enumerate()
    {
        lib.record_open(&id(n as u128), Path::new(path), "", None)
            .unwrap();
    }
    assert_eq!(
        folders(&lib.recent_folders(10).unwrap()),
        paths(&[
            r"C:\Users\me\Videos\Sub",
            "E:/forward",
            r"\\nas\share\anime",
            r"D:\",
            r"C:\Users\me\Videos",
        ])
    );

    // Hiding matches the exact folder, with or without a trailing separator.
    lib.hide_folder(Path::new(r"C:\Users\me\Videos\")).unwrap();
    lib.hide_folder(Path::new(r"D:\")).unwrap();
    assert_eq!(
        folders(&lib.recent_folders(10).unwrap()),
        paths(&[
            r"C:\Users\me\Videos\Sub",
            "E:/forward",
            r"\\nas\share\anime"
        ])
    );
}

#[test]
fn hidden_folders_stay_hidden_until_unhidden() {
    let (_dir, lib) = open_temp();
    lib.record_open(&id(1), Path::new("/v/a.mkv"), "", None)
        .unwrap();
    lib.record_open(&id(2), Path::new("/v/sub/b.mkv"), "", None)
        .unwrap();
    lib.record_open(&id(3), Path::new("/w/c.mkv"), "", None)
        .unwrap();

    lib.hide_folder(Path::new("/v/")).unwrap();
    lib.hide_folder(Path::new("/v")).unwrap();
    assert_eq!(
        folders(&lib.recent_folders(10).unwrap()),
        paths(&["/w", "/v/sub"]),
        "subfolders are not hidden"
    );

    // Opening a video there again does not bring it back.
    lib.record_open(&id(4), Path::new("/v/new.mkv"), "", None)
        .unwrap();
    assert_eq!(
        folders(&lib.recent_folders(10).unwrap()),
        paths(&["/w", "/v/sub"])
    );
    // Hiding is not a history edit.
    assert_eq!(lib.history(10, 0).unwrap().len(), 4);

    lib.unhide_folder(Path::new("/v")).unwrap();
    assert_eq!(
        folders(&lib.recent_folders(10).unwrap()),
        paths(&["/v", "/w", "/v/sub"])
    );
    // Unknown and already-visible folders are fine; hiding a folder with no videos is too.
    lib.unhide_folder(Path::new("/v")).unwrap();
    lib.unhide_folder(Path::new("/nowhere")).unwrap();
    lib.hide_folder(Path::new("/nowhere")).unwrap();
    assert_eq!(lib.recent_folders(10).unwrap().len(), 3);
}

#[test]
fn saved_folders_in_add_order() {
    let (_dir, lib) = open_temp();
    assert_eq!(lib.saved_folders().unwrap(), vec![]);
    let before = now();
    let b = lib.save_folder(Path::new("/videos/b/")).unwrap();
    let a = lib.save_folder(Path::new("/videos/a")).unwrap();
    let win = lib.save_folder(Path::new(r"C:\Videos\")).unwrap();
    assert_eq!(b.path, PathBuf::from("/videos/b"), "stored normalized");
    assert_eq!(win.path, PathBuf::from(r"C:\Videos"));
    assert!(b.last_used >= before && b.last_used <= now());
    assert_eq!(
        lib.saved_folders().unwrap(),
        vec![b.clone(), a.clone(), win.clone()]
    );

    // Re-adding keeps the place and the add time.
    assert_eq!(lib.save_folder(Path::new("/videos/b")).unwrap(), b);
    assert_eq!(
        lib.saved_folders().unwrap(),
        vec![b.clone(), a.clone(), win.clone()]
    );

    lib.remove_saved_folder(Path::new("/videos/a/")).unwrap();
    assert_eq!(lib.saved_folders().unwrap(), vec![b.clone(), win.clone()]);
    lib.remove_saved_folder(Path::new("/videos/a")).unwrap();
    lib.remove_saved_folder(Path::new("/never/saved")).unwrap();

    // Removed then added again: goes to the end.
    let again = lib.save_folder(Path::new("/videos/a")).unwrap();
    assert_eq!(lib.saved_folders().unwrap(), vec![b, win, again]);
}

#[test]
fn saving_a_folder_unhides_it() {
    let (_dir, lib) = open_temp();
    lib.record_open(&id(1), Path::new("/v/a.mkv"), "", None)
        .unwrap();
    lib.hide_folder(Path::new("/v")).unwrap();
    assert_eq!(lib.recent_folders(10).unwrap(), vec![]);
    lib.save_folder(Path::new("/v/")).unwrap();
    assert_eq!(folders(&lib.recent_folders(10).unwrap()), paths(&["/v"]));

    // Saved and recent are independent lists otherwise.
    lib.hide_folder(Path::new("/v")).unwrap();
    assert_eq!(lib.recent_folders(10).unwrap(), vec![]);
    assert_eq!(folders(&lib.saved_folders().unwrap()), paths(&["/v"]));
    lib.remove_saved_folder(Path::new("/v")).unwrap();
    assert_eq!(lib.recent_folders(10).unwrap(), vec![], "still hidden");
}

// --- favorites list ---------------------------------------------------------------------------

fn open_all(lib: &Library, media: &[&MediaId]) {
    for m in media {
        lib.record_open(m, Path::new(&format!("/v/{}.mkv", m.as_str())), "", None)
            .unwrap();
    }
}

#[test]
fn favorites_newest_first_and_paged() {
    let (_dir, lib) = open_temp();
    let (a, b, c) = (id(1), id(2), id(3));
    open_all(&lib, &[&a, &b, &c]);
    assert_eq!(lib.favorites(10, 0).unwrap(), vec![]);
    lib.set_favorite(&a, true).unwrap();
    lib.set_favorite(&c, true).unwrap();
    lib.set_favorite(&b, true).unwrap();
    lib.set_favorite(&a, true).unwrap(); // Already a favorite: keeps its place.
    let all = lib.favorites(10, 0).unwrap();
    assert_eq!(media_of(&all), vec![b.clone(), c.clone(), a.clone()]);
    assert_eq!(all, lib.favorites(usize::MAX, 0).unwrap());
    let paged: Vec<KnownMedia> = (0..3)
        .flat_map(|page| lib.favorites(1, page).unwrap())
        .collect();
    assert_eq!(paged, all);
    assert_eq!(lib.favorites(10, 3).unwrap(), vec![]);

    // Fields are the same as in history.
    let history = lib.history(10, 0).unwrap();
    assert!(all.iter().all(|f| history.contains(f)));

    // Unfavorite and favorite again: back on top.
    lib.set_favorite(&a, false).unwrap();
    lib.set_favorite(&a, true).unwrap();
    assert_eq!(media_of(&lib.favorites(10, 0).unwrap()), vec![a, b, c]);
}

#[test]
fn favorites_use_the_latest_path_and_skip_pathless_media() {
    let (_dir, lib) = open_temp();
    let (a, never_opened) = (id(1), id(2));
    lib.record_open(&a, Path::new("/v/a.mkv"), "A", None)
        .unwrap();
    lib.record_open(&a, Path::new("/nas/a.mkv"), "", None)
        .unwrap();
    lib.set_favorite(&a, true).unwrap();
    lib.set_favorite(&never_opened, true).unwrap();
    let favorites = lib.favorites(10, 0).unwrap();
    assert_eq!(media_of(&favorites), vec![a.clone()]);
    assert_eq!(favorites[0].path, PathBuf::from("/nas/a.mkv"));

    // Forgotten from history: out of it, but still listed at the same path.
    lib.remove_from_history(&a).unwrap();
    assert_eq!(lib.history(10, 0).unwrap(), vec![]);
    let favorites = lib.favorites(10, 0).unwrap();
    assert_eq!(media_of(&favorites), vec![a.clone()]);
    assert_eq!(favorites[0].path, PathBuf::from("/nas/a.mkv"));
    // A path remembered without opening the file lists it too.
    lib.remember_path(&never_opened, Path::new("/v/b.mkv"))
        .unwrap();
    assert_eq!(
        media_of(&lib.favorites(10, 0).unwrap()),
        vec![never_opened, a]
    );
}

#[test]
fn toggle_favorite_returns_the_new_state() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    assert!(lib.toggle_favorite(&m).unwrap());
    assert!(lib.is_favorite(&m).unwrap());
    assert!(!lib.toggle_favorite(&m).unwrap());
    assert!(!lib.is_favorite(&m).unwrap());
    assert!(lib.toggle_favorite(&m).unwrap());
    assert!(lib.is_favorite(&m).unwrap());
}

// --- playlists --------------------------------------------------------------------------------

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

// --- not interested (D-034) -------------------------------------------------------------------

#[test]
fn not_interested_is_idempotent_and_listed() {
    let (_dir, lib) = open_temp();
    let (a, b) = (id(1), id(2));
    assert!(!lib.is_not_interested(&a).unwrap());
    assert_eq!(lib.not_interested().unwrap(), Vec::<MediaId>::new());

    lib.set_not_interested(&a, true).unwrap();
    lib.set_not_interested(&a, true).unwrap();
    lib.set_not_interested(&b, true).unwrap();
    assert!(lib.is_not_interested(&a).unwrap());
    let mut marked = lib.not_interested().unwrap();
    marked.sort_by(|x, y| x.as_str().cmp(y.as_str()));
    assert_eq!(marked, vec![a.clone(), b.clone()]);

    lib.set_not_interested(&a, false).unwrap();
    lib.set_not_interested(&a, false).unwrap();
    assert!(!lib.is_not_interested(&a).unwrap());
    assert_eq!(lib.not_interested().unwrap(), vec![b]);
    // Unknown media is not an error either way.
    lib.set_not_interested(&id(9), false).unwrap();
}

#[test]
fn not_interested_paths_cover_every_known_path() {
    let (_dir, lib) = open_temp();
    let (a, b) = (id(1), id(2));
    lib.record_open(&a, Path::new("/v/a.mkv"), "A", None)
        .unwrap();
    lib.record_open(&b, Path::new("/v/b.mkv"), "B", None)
        .unwrap();
    lib.remember_path(&a, Path::new("/dl/a copy.mkv")).unwrap();
    lib.set_not_interested(&a, true).unwrap();
    let mut found = lib.not_interested_paths().unwrap();
    found.sort();
    assert_eq!(found, paths(&["/dl/a copy.mkv", "/v/a.mkv"]));
    // The mark changes nothing else: the history still lists it.
    assert_eq!(media_of(&lib.history(10, 0).unwrap()), vec![b, a]);
}

#[test]
fn not_interested_keeps_its_remembered_path() {
    let (_dir, lib) = open_temp();
    let (a, b) = (id(1), id(2));
    // Marked from a folder page without ever being opened.
    lib.remember_path(&a, Path::new("/dl/a.mkv")).unwrap();
    lib.set_not_interested(&a, true).unwrap();
    // Watched, marked, then the history is cleared.
    lib.record_open(&b, Path::new("/v/b.mkv"), "B", None)
        .unwrap();
    lib.set_not_interested(&b, true).unwrap();
    lib.clear_history().unwrap();
    assert_eq!(lib.paths(&b).unwrap(), paths(&["/v/b.mkv"]));
    assert_eq!(lib.history(10, 0).unwrap(), vec![]);

    // Leaving the favorites does not drop the path while the mark holds it.
    lib.set_favorite(&a, true).unwrap();
    lib.set_favorite(&a, false).unwrap();
    assert_eq!(lib.paths(&a).unwrap(), paths(&["/dl/a.mkv"]));

    // Unmarked and in no list: the remembered path goes, like a favorite's would.
    lib.set_not_interested(&a, false).unwrap();
    assert_eq!(lib.paths(&a).unwrap(), Vec::<PathBuf>::new());
    assert_eq!(lib.not_interested_paths().unwrap(), paths(&["/v/b.mkv"]));
}

// --- search filters and sort orders (D-059) ---------------------------------------------------

/// A candidate with just the facts a test cares about.
fn cand(path: &str, duration: Option<f64>, position: Option<f64>) -> Candidate {
    Candidate {
        path: PathBuf::from(path),
        title: Path::new(path)
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        facts: Facts {
            duration,
            position,
            ..Facts::default()
        },
        ..Candidate::default()
    }
}

fn names(items: &[Candidate], picked: &[usize]) -> Vec<String> {
    picked.iter().map(|&i| items[i].title.clone()).collect()
}

const NOW: i64 = 1_800_000_000;

#[test]
fn length_filter_leaves_out_unknown_lengths() {
    let items = [
        cand("/v/a.mp4", Some(100.0), None),
        cand("/v/b.mp4", Some(600.0), None),
        cand("/v/c.mp4", Some(2400.0), None),
        cand("/v/d.mp4", None, None),
    ];
    let pick = |min, max| {
        let f = SearchFilter {
            min_secs: min,
            max_secs: max,
            ..SearchFilter::default()
        };
        names(&items, &select(&f, &items, NOW))
    };
    assert_eq!(pick(None, None), ["a", "b", "c", "d"]);
    // Both ends count as inside, and a video whose length is not known never passes.
    assert_eq!(pick(Some(600), None), ["b", "c"]);
    assert_eq!(pick(None, Some(600)), ["a", "b"]);
    assert_eq!(pick(Some(101), Some(2399)), ["b"]);
    // A range given the wrong way round is put right.
    let mut f = SearchFilter {
        min_secs: Some(2400),
        max_secs: Some(600),
        ..SearchFilter::default()
    };
    f.normalize();
    assert_eq!((f.min_secs, f.max_secs), (Some(600), Some(2400)));
    assert_eq!(names(&items, &select(&f, &items, NOW)), ["b", "c"]);
}

#[test]
fn watch_states_partition_the_videos() {
    // Never opened, barely started, in the middle, past the end of the resume range, and a
    // video of unknown length with a saved position.
    let items = [
        cand("/v/new.mp4", None, None),
        cand("/v/barely.mp4", Some(1000.0), Some(10.0)),
        cand("/v/half.mp4", Some(1000.0), Some(500.0)),
        cand("/v/edge.mp4", Some(1000.0), Some(950.0)),
        cand("/v/done.mp4", Some(1000.0), Some(990.0)),
        cand("/v/blind.mp4", None, Some(300.0)),
    ];
    let pick = |unwatched, partial, finished| {
        let f = SearchFilter {
            states: WatchStates {
                unwatched,
                partial,
                finished,
            },
            ..SearchFilter::default()
        };
        names(&items, &select(&f, &items, NOW))
    };
    assert_eq!(pick(true, false, false), ["new", "barely"]);
    assert_eq!(pick(false, true, false), ["half", "edge", "blind"]);
    assert_eq!(pick(false, false, true), ["done"]);
    // Several states are alternatives; none chosen means all.
    assert_eq!(pick(true, false, true), ["new", "barely", "done"]);
    assert_eq!(pick(false, false, false).len(), 6);
}

#[test]
fn conditions_combine_with_and() {
    let mut items = [
        cand("/lib/a/one.mp4", Some(900.0), None),
        cand("/lib/a/two.mp4", Some(900.0), None),
        cand("/lib/b/three.mp4", Some(900.0), None),
        cand("/lib/b/four.mp4", Some(60.0), None),
    ];
    items[0].facts.favorite = true;
    items[1].facts.bookmarks = 2;
    items[2].facts.favorite = true;
    items[2].facts.not_interested = true;
    let pick = |f: SearchFilter| names(&items, &select(&f, &items, NOW));

    let folder = |dirs: &[&str]| SearchFilter {
        folders: dirs.iter().map(PathBuf::from).collect(),
        ..SearchFilter::default()
    };
    // A folder includes what is below it; a name that merely starts alike does not count.
    assert_eq!(pick(folder(&["/lib/a"])), ["one", "two"]);
    assert_eq!(pick(folder(&["/lib"])).len(), 4);
    assert_eq!(pick(folder(&["/li"])).len(), 0);
    // Several folders are alternatives.
    assert_eq!(pick(folder(&["/lib/a", "/lib/b"])).len(), 4);

    let fav = SearchFilter {
        favorite: true,
        ..SearchFilter::default()
    };
    // The video marked not interested stays, last, unless it is left out.
    assert_eq!(pick(fav.clone()), ["one", "three"]);
    let fav_shown = SearchFilter {
        hide_not_interested: true,
        ..fav.clone()
    };
    assert_eq!(pick(fav_shown), ["one"]);
    let marks = SearchFilter {
        bookmarks: true,
        ..SearchFilter::default()
    };
    assert_eq!(pick(marks), ["two"]);
    // favorite AND in folder b AND long enough.
    let all = SearchFilter {
        favorite: true,
        folders: vec![PathBuf::from("/lib/b")],
        min_secs: Some(600),
        ..SearchFilter::default()
    };
    assert_eq!(pick(all), ["three"]);
    assert_eq!(fav.active_count(), 1);
    assert!(SearchFilter::default().is_default());
}

#[test]
fn added_within_uses_the_file_date() {
    let day = 24 * 3600;
    let mut items = [
        cand("/v/hour.mp4", None, None),
        cand("/v/week.mp4", None, None),
        cand("/v/old.mp4", None, None),
        cand("/v/unknown.mp4", None, None),
    ];
    items[0].modified = Some(NOW - 3600);
    items[1].modified = Some(NOW - 5 * day);
    items[2].modified = Some(NOW - 400 * day);
    let pick = |within| {
        let f = SearchFilter {
            added: Some(within),
            ..SearchFilter::default()
        };
        assert!(f.needs_file_meta());
        names(&items, &select(&f, &items, NOW))
    };
    assert_eq!(pick(AddedWithin::Today), ["hour"]);
    assert_eq!(pick(AddedWithin::Week), ["hour", "week"]);
    assert_eq!(pick(AddedWithin::Month), ["hour", "week"]);
    assert_eq!(pick(AddedWithin::Year), ["hour", "week"]);
}

#[test]
fn sort_orders_put_unknown_last_and_marked_last_of_all() {
    let mut items = [
        cand("/v/ep10.mp4", Some(300.0), None),
        cand("/v/ep2.mp4", Some(1200.0), None),
        cand("/v/Alpha.mp4", None, None),
        cand("/v/marked.mp4", Some(9999.0), None),
    ];
    items[0].facts.last_watched = Some(100);
    items[1].facts.last_watched = Some(200);
    items[0].modified = Some(50);
    items[2].modified = Some(70);
    items[1].size = Some(5);
    items[0].size = Some(9);
    items[3].facts.not_interested = true;
    let sorted = |sort| {
        let f = SearchFilter {
            sort,
            ..SearchFilter::default()
        };
        names(&items, &select(&f, &items, NOW))
    };
    assert_eq!(
        sorted(SearchSort::Relevance),
        ["ep10", "ep2", "Alpha", "marked"]
    );
    assert_eq!(
        sorted(SearchSort::LastWatched),
        ["ep2", "ep10", "Alpha", "marked"]
    );
    assert_eq!(
        sorted(SearchSort::Modified),
        ["Alpha", "ep10", "ep2", "marked"]
    );
    // Unknown length after the known ones, whichever way they are ordered.
    assert_eq!(
        sorted(SearchSort::Shortest),
        ["ep10", "ep2", "Alpha", "marked"]
    );
    assert_eq!(
        sorted(SearchSort::Longest),
        ["ep2", "ep10", "Alpha", "marked"]
    );
    // Numbers in a title compare as numbers, letters without regard to case.
    assert_eq!(
        sorted(SearchSort::Title),
        ["Alpha", "ep2", "ep10", "marked"]
    );
    assert_eq!(
        sorted(SearchSort::Largest),
        ["ep10", "ep2", "Alpha", "marked"]
    );
    for s in SearchSort::ALL {
        assert_eq!(SearchSort::from_name(s.name()), Some(s));
    }
    for a in AddedWithin::ALL {
        assert_eq!(AddedWithin::from_name(a.name()), Some(a));
    }
}

#[test]
fn path_facts_read_what_the_library_knows() {
    let (_dir, lib) = open_temp();
    let (a, b, c) = (id(1), id(2), id(3));
    let (pa, pb, pc) = (
        PathBuf::from("/v/a.mp4"),
        PathBuf::from("/v/b.mp4"),
        PathBuf::from("/v/c.mp4"),
    );
    lib.record_open(&a, &pa, "Title A", Some(600.0)).unwrap();
    lib.save_position(&a, 300.0, Some(600.0), true).unwrap();
    lib.set_favorite(&a, true).unwrap();
    lib.add_bookmark(&a, 10.0, None).unwrap();
    lib.add_bookmark(&a, 20.0, None).unwrap();
    // b: only remembered (never opened), marked not interested.
    lib.remember_path(&b, &pb).unwrap();
    lib.set_not_interested(&b, true).unwrap();
    lib.record_open(&c, &pc, "", None).unwrap();

    let facts = lib
        .path_facts(&[
            pa.clone(),
            pb.clone(),
            pc.clone(),
            PathBuf::from("/v/none.mp4"),
        ])
        .unwrap();
    assert_eq!(facts.len(), 3);
    let fa = &facts[&pa];
    assert_eq!(fa.media, Some(a));
    assert_eq!(fa.duration, Some(600.0));
    assert_eq!(fa.position, Some(300.0));
    assert!(fa.favorite && !fa.not_interested);
    assert_eq!(fa.bookmarks, 2);
    assert!(fa.last_watched.is_some());
    let fb = &facts[&pb];
    assert!(fb.not_interested);
    assert_eq!(fb.last_watched, None, "a remembered path was never watched");
    assert_eq!(facts[&pc].duration, None);
    assert!(lib.path_facts(&[]).unwrap().is_empty());
    // More paths than fit in one query.
    let many: Vec<PathBuf> = (0..1500)
        .map(|i| PathBuf::from(format!("/x/{i}")))
        .collect();
    assert!(lib.path_facts(&many).unwrap().is_empty());
}

#[test]
fn search_filtered_narrows_before_it_counts_and_reads_file_sizes() {
    let (dir, lib) = open_temp();
    let root = dir.path().join("clips");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    // 30 videos whose names match; every third is long. Sizes grow with the number.
    for n in 0..30u128 {
        let path = if n % 2 == 0 {
            root.join(format!("cat{n:02}.mp4"))
        } else {
            root.join("sub").join(format!("cat{n:02}.mp4"))
        };
        std::fs::write(&path, vec![0u8; 10 + n as usize]).unwrap();
        let long = n % 3 == 0;
        lib.record_open(
            &id(n + 1),
            &path,
            "",
            Some(if long { 1800.0 } else { 60.0 }),
        )
        .unwrap();
    }
    // The default filter is the plain search.
    let plain = lib.search("cat", 5).unwrap();
    assert_eq!(
        media_of(
            &lib.search_filtered("cat", &SearchFilter::default(), 5)
                .unwrap()
        ),
        media_of(&plain)
    );

    // The 10 long ones are found although the newest 5 videos are all short.
    let long = SearchFilter {
        min_secs: Some(600),
        ..SearchFilter::default()
    };
    let hits = lib.search_filtered("cat", &long, 100).unwrap();
    assert_eq!(hits.len(), 10);
    assert!(hits.iter().all(|h| h.duration == Some(1800.0)));

    // A folder condition, given as the folder itself.
    let in_sub = SearchFilter {
        folders: vec![root.join("sub")],
        ..SearchFilter::default()
    };
    let hits = lib.search_filtered("cat", &in_sub, 100).unwrap();
    assert_eq!(hits.len(), 15);
    assert!(hits.iter().all(|h| h.path.starts_with(root.join("sub"))));

    // By size, largest first, cut to the limit after ordering.
    let largest = SearchFilter {
        sort: SearchSort::Largest,
        ..SearchFilter::default()
    };
    let hits = lib.search_filtered("cat", &largest, 3).unwrap();
    let files: Vec<String> = hits
        .iter()
        .map(|h| h.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, ["cat29.mp4", "cat28.mp4", "cat27.mp4"]);

    // Files written just now are "today"; a file that is gone is not.
    let today = SearchFilter {
        added: Some(AddedWithin::Today),
        ..SearchFilter::default()
    };
    assert_eq!(lib.search_filtered("cat", &today, 100).unwrap().len(), 30);
    std::fs::remove_file(root.join("cat00.mp4")).unwrap();
    assert_eq!(lib.search_filtered("cat", &today, 100).unwrap().len(), 29);
}
