//! The public `Library` API against a database in a temp directory. No real data directory, no
//! video files.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use vuna_core::MediaId;
use vuna_library::{Error, KnownMedia, Library};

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
        Err(Error::Db(_))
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
