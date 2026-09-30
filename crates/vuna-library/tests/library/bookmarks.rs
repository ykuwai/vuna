//! Tests for bookmarks.

use crate::common::*;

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
