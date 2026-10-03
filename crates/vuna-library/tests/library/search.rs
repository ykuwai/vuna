//! Tests for search.

use crate::common::*;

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
fn search_by_favorite_scene_title_and_note() {
    let (_dir, lib) = open_temp();
    let (a, b, _c) = sample(&lib);
    lib.add_favorite_scene(&b, 7.0, Some("The Dragon Appears"))
        .unwrap();
    let f = lib.add_favorite_scene(&a, 9.0, None).unwrap();
    lib.update_favorite_scene(f.id, None, Some("cheering crowd"))
        .unwrap();
    assert_eq!(media_of(&lib.search("dragon", 10).unwrap()), vec![b]);
    assert_eq!(media_of(&lib.search("crowd", 10).unwrap()), vec![a]);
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
