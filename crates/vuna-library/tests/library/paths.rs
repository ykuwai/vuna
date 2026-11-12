//! Tests for paths and record_open.

use crate::common::*;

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

#[test]
fn a_renamed_folder_takes_its_files_with_it() {
    let (_dir, lib) = open_temp();
    let (a, b) = (id(1), id(2));
    lib.record_open(&a, Path::new("/v/old/a.mkv"), "A", None)
        .unwrap();
    lib.record_open(&a, Path::new("/v/old/sub/a2.mkv"), "A", None)
        .unwrap();
    // A folder that merely starts with the same letters is not inside it.
    lib.record_open(&b, Path::new("/v/older/b.mkv"), "B", None)
        .unwrap();
    lib.rename_folder(Path::new("/v/old"), Path::new("/v/new"))
        .unwrap();
    let mut got = lib.paths(&a).unwrap();
    got.sort();
    assert_eq!(
        got,
        vec![
            PathBuf::from("/v/new/a.mkv"),
            PathBuf::from("/v/new/sub/a2.mkv")
        ]
    );
    assert_eq!(
        lib.paths(&b).unwrap(),
        vec![PathBuf::from("/v/older/b.mkv")]
    );
}
